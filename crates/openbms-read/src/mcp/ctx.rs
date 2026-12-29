//! One tool call's context: data root, the policy at admission, the deadline, and the serials the result shows (so a
//! result can be re-masked when full serials were switched off during the call). Argument helpers give
//! `invalid_argument` with the parameter's name, never its value.

use crate::db::{self, DataRoot, DbFile, Deadline, ReadTxn};
use crate::error::{Code, Fail, Res};
use crate::policy::Policy;
use crate::store::{self, Inst};
use serde_json::Value;
use std::cell::RefCell;
use std::path::PathBuf;

pub struct Ctx {
    pub root: Option<DataRoot>,
    pub policy: Policy,
    pub deadline: Deadline,
    /// full serials shown in this result (raw → shown)
    pub shown: RefCell<Vec<String>>,
    /// the live endpoint (tests point it elsewhere)
    pub live: Option<PathBuf>,
    /// every connection this call opened, with its own deadline: the watchdog interrupts it on cancellation or expiry
    pub interrupts: Interrupts,
    /// a connection of this call was still open after its own deadline (`ReadTxn::overran`)
    pub overran: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The interrupt handles of a call's open connections and their deadlines.
pub type Interrupts = std::sync::Arc<std::sync::Mutex<Vec<(rusqlite::InterruptHandle, std::time::Instant)>>>;

impl Ctx {
    /// A serial as this call may show it; full ones are remembered for re-masking.
    pub fn serial(&self, s: &str) -> String {
        if self.policy.full_serials {
            self.shown.borrow_mut().push(s.to_string());
        }
        crate::sanitize::serial_out(s, self.policy.full_serials)
    }

    /// `maintenance.sqlite` for this call: never longer than the maintenance budget.
    pub fn maint(&self) -> Res<ReadTxn> {
        self.watched(db::open(self.root.as_ref(), DbFile::Maintenance, &self.deadline.within(db::MAINT_BUDGET), |_| Ok(()))?)
    }

    pub fn history(&self) -> Res<ReadTxn> {
        self.watched(db::open(self.root.as_ref(), DbFile::History, &self.deadline, |_| Ok(()))?)
    }

    /// A connection opened elsewhere (the SQL tool's), watched like the others.
    pub fn watched(&self, mut t: ReadTxn) -> Res<ReadTxn> {
        if let Ok(mut v) = self.interrupts.lock() {
            v.push((t.interrupt_handle(), t.deadline.at));
        }
        t.overran = Some(self.overran.clone());
        Ok(t)
    }

    /// The installations in scope (archived ones too), each with its label number.
    pub fn in_scope(&self, m: &ReadTxn) -> Res<Vec<Inst>> {
        Ok(store::installations(&m.conn)?.into_iter().filter(|i| self.policy.scope.allows(&i.id)).collect())
    }

    /// An installation id of the arguments: it must exist and be in scope; excluded and unknown give the same error.
    pub fn resolve(&self, m: &ReadTxn, id: &str) -> Res<Inst> {
        self.in_scope(m)?.into_iter().find(|i| i.id == id).ok_or(Fail::new(Code::UnknownInstallation, 60))
    }
}

pub fn str_arg<'a>(args: &'a Value, key: &'static str) -> Res<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 256).ok_or(Fail::arg(key))
}

pub fn opt_str<'a>(args: &'a Value, key: &'static str) -> Res<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.len() <= 4096 => Ok(Some(s)),
        _ => Err(Fail::arg(key)),
    }
}

pub fn opt_u64(args: &Value, key: &'static str, default: u64, max: u64) -> Res<u64> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_u64().filter(|n| *n >= 1 && *n <= max).ok_or(Fail::arg(key)),
    }
}

pub fn opt_bool(args: &Value, key: &'static str, default: bool) -> Res<bool> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_bool().ok_or(Fail::arg(key)),
    }
}

pub fn pack_arg(args: &Value, key: &'static str) -> Res<u8> {
    args.get(key).and_then(Value::as_u64).filter(|p| *p <= openbms_proto::address::DIP_MAX as u64).map(|p| p as u8).ok_or(Fail::arg(key))
}

pub fn opt_pack(args: &Value, key: &'static str) -> Res<Option<u8>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        _ => pack_arg(args, key).map(Some),
    }
}

/// A list of pack addresses (≤ 16, each 0..=15, no repeats), or None.
pub fn packs_arg(args: &Value, key: &'static str) -> Res<Option<Vec<u8>>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) if a.len() <= 16 => {
            let mut out = vec![];
            for v in a {
                let p = v.as_u64().filter(|p| *p <= openbms_proto::address::DIP_MAX as u64).ok_or(Fail::arg(key))? as u8;
                if !out.contains(&p) {
                    out.push(p);
                }
            }
            out.sort();
            Ok(Some(out))
        }
        _ => Err(Fail::arg(key)),
    }
}

/// `from` / `to` as given (None when omitted), for a continuation: the moving defaults are resolved on page one only.
pub fn explicit(args: &Value) -> Res<crate::mcp::cursor::Explicit> {
    let t = |key: &'static str| -> Res<Option<i64>> {
        match opt_str(args, key)? {
            None => Ok(None),
            Some(s) => crate::mcp::out::parse_t(s).map(Some).ok_or(Fail::arg(key)),
        }
    };
    Ok(crate::mcp::cursor::Explicit { from: t("from")?, to: t("to")?, packs: packs_arg(args, "packs")? })
}

/// `from` / `to` as RFC 3339; `to` after `from`.
pub fn range(args: &Value, default_days: Option<i64>) -> Res<(i64, i64)> {
    let now = chrono::Utc::now().timestamp_millis();
    let parse = |key: &'static str| -> Res<Option<i64>> {
        match opt_str(args, key)? {
            None => Ok(None),
            Some(s) => crate::mcp::out::parse_t(s).map(Some).ok_or(Fail::arg(key)),
        }
    };
    let (from, to) = (parse("from")?, parse("to")?);
    let (from, to) = match (from, to, default_days) {
        (Some(f), Some(t), _) => (f, t),
        (f, t, Some(d)) => {
            let to = t.unwrap_or(now);
            (f.unwrap_or(to - d * 86_400_000), to)
        }
        (None, _, None) => return Err(Fail::arg("from")),
        (_, None, None) => return Err(Fail::arg("to")),
    };
    if to <= from {
        return Err(Fail::arg("to"));
    }
    Ok((from, to))
}
