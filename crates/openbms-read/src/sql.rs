//! The expert SQL tool: one numeric SELECT on the recording, through a positive manifest.
//!
//! The manifest drives three things: the temp views created in the trusted setup (every column `CAST(… AS INTEGER)`,
//! no text column at all), the authorizer (base columns readable only from inside a view that lists them, view columns,
//! an allow list of numeric functions, nothing else) and `sql_schema`. Results must be numbers or NULL only. So text in
//! the files (names, endpoints, keys) cannot reach a result, directly or encoded. Only with the SQL switch on and the
//! unrestricted scope; `maintenance.sqlite` is never reachable.

use crate::db::{self, DbFile};
use crate::error::{Code, Fail, OrFail, Res};
use crate::mcp::ctx::{opt_u64, str_arg, Ctx};
use crate::mcp::out;
use crate::mcp::tools::Out;
use rusqlite::functions::FunctionFlags;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde_json::{json, Value};

/// A view column: name, its expression over the base table, unit and scaling.
pub struct Col {
    pub name: &'static str,
    pub expr: &'static str,
    pub unit: &'static str,
}

pub struct View {
    pub name: &'static str,
    pub from: &'static str,
    /// the database, base table and base columns the view reads (the authorizer allows exactly these, from this view);
    /// all numeric or numeric blobs: text columns are mapped to numbers in temp tables of the setup, so even a CTE
    /// named like a view reads no text
    pub base: &'static [(&'static str, &'static str, &'static [&'static str])],
    pub cols: &'static [Col],
}

const fn c(name: &'static str, expr: &'static str, unit: &'static str) -> Col {
    Col { name, expr, unit }
}

/// The views. Scaling as `history.rs` `insert_pack` / `insert_system` store it.
pub const MANIFEST: &[View] = &[
    View {
        name: "v_pack",
        from: "main.pack",
        base: &[("main", "pack", &["site", "pack", "t", "n", "current", "soc", "voltage", "remaining", "cycles", "cell_max", "cell_min", "temp_max", "temp_min", "ambient", "mosfet", "spread_lo", "spread_hi", "i_lo", "i_hi", "balancing", "bal_rows", "bal_n", "cells", "temps",
            "res", "sw_n", "sw_dis", "sw_chg", "sw_lim", "sw_heat", "st_n", "st_dis", "st_chg", "st_standby", "st_off", "port_sum", "port_n", "full_last", "soh_last", "e_chg_last", "e_dis_last", "full_t", "soh_t", "e_chg_t", "e_dis_t"])],
        cols: &[
            c("site", "CAST(site AS INTEGER)", "site key (bound as :site)"),
            c("pack", "CAST(pack AS INTEGER)", "address 0..15"),
            c("t", "CAST(t AS INTEGER)", "Unix ms"),
            c("n", "CAST(n AS INTEGER)", "answers merged (1 = raw)"),
            c("current_ma", "CAST(current AS INTEGER)", "mA, charge positive"),
            c("soc_permille", "CAST(soc AS INTEGER)", "‰ (0.1 %)"),
            c("voltage_10mv", "CAST(voltage AS INTEGER)", "10 mV"),
            c("remaining_10mah", "CAST(remaining AS INTEGER)", "10 mAh"),
            c("cycles", "CAST(cycles AS INTEGER)", "count"),
            c("cell_max_mv", "CAST(cell_max AS INTEGER)", "mV"),
            c("cell_min_mv", "CAST(cell_min AS INTEGER)", "mV"),
            c("temp_max_dc", "CAST(temp_max AS INTEGER)", "0.1 °C"),
            c("temp_min_dc", "CAST(temp_min AS INTEGER)", "0.1 °C"),
            c("ambient_dc", "CAST(ambient AS INTEGER)", "0.1 °C"),
            c("mosfet_dc", "CAST(mosfet AS INTEGER)", "0.1 °C"),
            c("spread_lo_mv", "CAST(spread_lo AS INTEGER)", "mV, minute rows: least spread"),
            c("spread_hi_mv", "CAST(spread_hi AS INTEGER)", "mV, minute rows: largest simultaneous spread"),
            c("i_lo_ma", "CAST(i_lo AS INTEGER)", "mA"),
            c("i_hi_ma", "CAST(i_hi AS INTEGER)", "mA"),
            c("balancing", "CAST(balancing AS INTEGER)", "bit n = cell n+1 (minute rows: OR)"),
            c("bal_rows", "CAST(bal_rows AS INTEGER)", "rows with a bit set"),
            c("bal_n", "CAST(bal_n AS INTEGER)", "rows with a status"),
            c("raw", "CAST(COALESCE(res = 0, (n = 1 AND IFNULL(bal_n, 0) <= 1 AND spread_lo IS spread_hi AND i_lo IS i_hi)) AS INTEGER)", "1 = single answer (the stored resolution where set, else by the row's contents)"),
            // history step 5: NULL for rows from before it
            c("res", "CAST(res AS INTEGER)", "0 single answer, 1 minute row, NULL unknown"),
            c("sw_n", "CAST(sw_n AS INTEGER)", "rows with a status"),
            c("sw_dis", "CAST(sw_dis AS INTEGER)", "of them with the discharge MOSFET on"),
            c("sw_chg", "CAST(sw_chg AS INTEGER)", "of them with the charge MOSFET on"),
            c("sw_lim", "CAST(sw_lim AS INTEGER)", "of them with the current limiter on"),
            c("sw_heat", "CAST(sw_heat AS INTEGER)", "of them with the heater on"),
            c("st_n", "CAST(st_n AS INTEGER)", "rows with an operating state"),
            c("st_dis", "CAST(st_dis AS INTEGER)", "of them discharging"),
            c("st_chg", "CAST(st_chg AS INTEGER)", "of them charging"),
            c("st_standby", "CAST(st_standby AS INTEGER)", "of them standby"),
            c("st_off", "CAST(st_off AS INTEGER)", "of them off"),
            c("port_sum_10mv", "CAST(port_sum AS INTEGER)", "10 mV, sum of the output voltages of port_n answers"),
            c("port_10mv", "CAST(ROUND(CAST(port_sum AS REAL) / NULLIF(port_n, 0)) AS INTEGER)", "10 mV, mean output voltage"),
            c("port_n", "CAST(port_n AS INTEGER)", "answers with an output voltage"),
            c("full_last_10mah", "CAST(full_last AS INTEGER)", "10 mAh, last full capacity in the row"),
            c("soh_last_permille", "CAST(soh_last AS INTEGER)", "‰ (0.1 %), last SOH in the row"),
            c("e_chg_last_100wh", "CAST(e_chg_last AS INTEGER)", "0.1 kWh, last charged energy counter in the row"),
            c("e_dis_last_100wh", "CAST(e_dis_last AS INTEGER)", "0.1 kWh, last discharged energy counter in the row"),
            c("full_t", "CAST(full_t AS INTEGER)", "Unix ms of full_last"),
            c("soh_t", "CAST(soh_t AS INTEGER)", "Unix ms of soh_last"),
            c("e_chg_t", "CAST(e_chg_t AS INTEGER)", "Unix ms of e_chg_last"),
            c("e_dis_t", "CAST(e_dis_t AS INTEGER)", "Unix ms of e_dis_last"),
            c("cells", "CASE WHEN typeof(cells) = 'blob' THEN cells END", "blob: use cell_mv(cells, i), cell_count(cells)"),
            c("temps", "CASE WHEN typeof(temps) = 'blob' THEN temps END", "blob: use temp_dc(temps, i)"),
        ],
    },
    View {
        name: "v_system",
        from: "main.system",
        base: &[("main", "system", &["site", "t", "n", "current", "soc", "voltage", "ccl", "dcl", "cvl", "cell_max", "cell_min", "res", "dvl_sum", "dvl_n", "sf_n", "sf_chg_ok", "sf_dis_ok", "sf_fault"])],
        cols: &[
            c("site", "CAST(site AS INTEGER)", "site key (bound as :site)"),
            c("t", "CAST(t AS INTEGER)", "Unix ms"),
            c("n", "CAST(n AS INTEGER)", "answers merged"),
            c("current_ma", "CAST(current AS INTEGER)", "mA"),
            c("soc_permille", "CAST(soc AS INTEGER)", "‰"),
            c("voltage_10mv", "CAST(voltage AS INTEGER)", "10 mV"),
            c("ccl_ma", "CAST(ccl AS INTEGER)", "mA"),
            c("dcl_ma", "CAST(dcl AS INTEGER)", "mA"),
            c("cvl_10mv", "CAST(cvl AS INTEGER)", "10 mV"),
            c("cell_max_mv", "CAST(cell_max AS INTEGER)", "mV"),
            c("cell_min_mv", "CAST(cell_min AS INTEGER)", "mV"),
            // history step 5: NULL for rows from before it
            c("res", "CAST(res AS INTEGER)", "0 single answer, 1 minute row, NULL unknown"),
            c("dvl_sum_10mv", "CAST(dvl_sum AS INTEGER)", "10 mV, sum of the discharge voltage limits of dvl_n answers"),
            c("dvl_10mv", "CAST(ROUND(CAST(dvl_sum AS REAL) / NULLIF(dvl_n, 0)) AS INTEGER)", "10 mV, mean discharge voltage limit"),
            c("dvl_n", "CAST(dvl_n AS INTEGER)", "answers with a DVL"),
            c("sf_n", "CAST(sf_n AS INTEGER)", "rows with the master's flags"),
            c("sf_chg_ok", "CAST(sf_chg_ok AS INTEGER)", "of them with charging allowed"),
            c("sf_dis_ok", "CAST(sf_dis_ok AS INTEGER)", "of them with discharging allowed"),
            c("sf_fault", "CAST(sf_fault AS INTEGER)", "of them with a pack communication fault"),
        ],
    },
    View {
        name: "v_events",
        from: "temp.ev",
        base: &[("temp", "ev", &["site", "id", "pack", "alarm_id", "severity_id", "start", "end"])],
        cols: &[
            c("site", "CAST(site AS INTEGER)", "site key"),
            c("id", "CAST(id AS INTEGER)", "event id"),
            c("pack", "CAST(pack AS INTEGER)", "address"),
            c("alarm_id", "CAST(alarm_id AS INTEGER)", "index into sql_schema alarm_ids, -1 = unknown"),
            c("severity_id", "CAST(severity_id AS INTEGER)", "0 info, 1 warning, 2 protection, 3 fault, -1 unknown"),
            c("start", "CAST(start AS INTEGER)", "Unix ms"),
            c("end", "CAST(\"end\" AS INTEGER)", "Unix ms, NULL = still open"),
        ],
    },
    View {
        name: "v_sessions",
        from: "temp.ses",
        base: &[("temp", "ses", &["site", "id", "first", "last"])],
        cols: &[
            c("site", "CAST(site AS INTEGER)", "site key"),
            c("id", "CAST(id AS INTEGER)", "session id"),
            c("first", "CAST(first AS INTEGER)", "Unix ms"),
            c("last", "CAST(last AS INTEGER)", "Unix ms"),
        ],
    },
];

const FUNCTIONS: &[&str] = &["count", "sum", "total", "avg", "min", "max", "abs", "round", "coalesce", "ifnull", "nullif", "iif", "unixepoch", "julianday", "cell_mv", "temp_dc", "cell_count", "bal", "typeof"];
/// What the views' own definitions need; never offered to the caller (typeof is used only inside them).
const VIEW_ONLY: &[&str] = &["typeof"];

fn alarm_ids() -> Vec<&'static str> {
    crate::catalog::ids().filter(|i| i.starts_with("alarm.")).collect()
}

fn alarm_case() -> String {
    let whens: String = alarm_ids().iter().enumerate().map(|(i, k)| format!(" WHEN '{k}' THEN {i}")).collect();
    format!("CASE e.key{whens} ELSE -1 END")
}

/// The inner view that does the casting: its name carries the call's secret `nonce`, so no statement can name a CTE
/// after it. Only while SQLite expands it may base columns be read; a CTE named like the outer view gets nothing.
fn inner(v: &View, nonce: &str) -> String {
    format!("_{}_{nonce}", v.name)
}

fn view_sql(v: &View, nonce: &str) -> String {
    let cols: Vec<String> = v.cols.iter().map(|c| format!("{} AS \"{}\"", c.expr, c.name)).collect();
    let names: Vec<String> = v.cols.iter().map(|c| format!("\"{}\"", c.name)).collect();
    format!(
        "CREATE TEMP VIEW {inner} AS SELECT {} FROM {}; CREATE TEMP VIEW {} AS SELECT {} FROM temp.{inner};",
        cols.join(", "),
        v.from,
        v.name,
        names.join(", "),
        inner = inner(v, nonce)
    )
}

/// A fresh secret per call (the process's random hasher keys), for the inner view names.
pub fn nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    format!("{:016x}", h.finish())
}

/// The text columns of events and sessions as numbers, copied once per call into memory (temp schema): the site key,
/// the alarm index and the severity index. No view ever reads a text column.
fn numeric_copies(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(&format!(
        "CREATE TEMP TABLE ev AS SELECT CAST((SELECT s.id FROM main.sites s JOIN main.sessions x ON x.site = s.site WHERE x.id = e.session) AS INTEGER) AS site,
           CAST(e.id AS INTEGER) AS id, CAST(e.pack AS INTEGER) AS pack, CAST({} AS INTEGER) AS alarm_id,
           CAST(CASE e.severity WHEN 'info' THEN 0 WHEN 'warning' THEN 1 WHEN 'protection' THEN 2 WHEN 'fault' THEN 3 ELSE -1 END AS INTEGER) AS severity_id,
           CAST(e.start AS INTEGER) AS start, CAST(e.end AS INTEGER) AS \"end\" FROM main.events e;
         CREATE TEMP TABLE ses AS SELECT CAST((SELECT s.id FROM main.sites s WHERE s.site = x.site) AS INTEGER) AS site, CAST(x.id AS INTEGER) AS id,
           CAST(x.first AS INTEGER) AS first, CAST(x.last AS INTEGER) AS last FROM main.sessions x;",
        alarm_case()
    ))
}

/// The names that are real tables (main and temp schema, and SQLite's own): a table-level read of one of them (as
/// `count(*)` gives) is refused; other names there are the statement's own CTEs.
fn tables(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut out: Vec<String> = c
        .prepare("SELECT name FROM main.sqlite_master WHERE type IN ('table', 'view') UNION SELECT name FROM temp.sqlite_master WHERE type IN ('table', 'view')")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    out.extend(["sqlite_master", "sqlite_schema", "sqlite_temp_master", "sqlite_temp_schema", "sqlite_sequence", "sqlite_stat1", "sqlite_stat4", "sqlite_dbpage", "dbstat"].map(String::from));
    Ok(out)
}

/// The trusted setup: numeric copies, the views (temp schema, in memory) and the helpers.
pub fn setup(c: &Connection, nonce: &str) -> rusqlite::Result<()> {
    numeric_copies(c)?;
    for v in MANIFEST {
        c.execute_batch(&view_sql(v, nonce))?;
    }
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    let blob_u16 = |ctx: &rusqlite::functions::Context, signed: bool| -> rusqlite::Result<Option<i64>> {
        let ValueRef::Blob(b) = ctx.get_raw(0) else { return Ok(None) };
        let i: i64 = ctx.get(1)?;
        if i < 1 || (i as usize) * 2 > b.len() {
            return Ok(None);
        }
        let k = (i as usize - 1) * 2;
        let raw = [b[k], b[k + 1]];
        Ok(Some(if signed { i16::from_le_bytes(raw) as i64 } else { u16::from_le_bytes(raw) as i64 }))
    };
    c.create_scalar_function("cell_mv", 2, flags, move |ctx| blob_u16(ctx, false))?;
    c.create_scalar_function("temp_dc", 2, flags, move |ctx| blob_u16(ctx, true))?;
    c.create_scalar_function("cell_count", 1, flags, |ctx| Ok(match ctx.get_raw(0) {
        ValueRef::Blob(b) => Some((b.len() / 2) as i64),
        _ => None,
    }))?;
    c.create_scalar_function("bal", 2, flags, |ctx| {
        let (m, i): (Option<i64>, i64) = (ctx.get(0)?, ctx.get(1)?);
        Ok(m.filter(|_| (1..=48).contains(&i)).map(|m| m >> (i - 1) & 1))
    })?;
    Ok(())
}

fn authorize(ctx: AuthContext<'_>, real: &[String], nonce: &str) -> Authorization {
    let outer = |n: &str| MANIFEST.iter().find(|v| v.name == n);
    let inner_of = |n: &str| MANIFEST.iter().find(|v| inner(v, nonce) == n);
    match ctx.action {
        AuthAction::Select | AuthAction::Recursive => Authorization::Allow,
        AuthAction::Function { function_name } => {
            let f = function_name.to_ascii_lowercase();
            // typeof only inside the casting views themselves
            let allowed = FUNCTIONS.contains(&f.as_str()) && (!VIEW_ONLY.contains(&f.as_str()) || ctx.accessor.is_some_and(|a| inner_of(a).is_some()));
            if allowed { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::Read { table_name, column_name } => {
            let in_temp = ctx.database_name.is_none_or(|d| d == "temp");
            // a view's own (cast) columns, and count(*) on it
            if let Some(v) = outer(table_name).or_else(|| inner_of(table_name)).filter(|_| in_temp) {
                return if column_name.is_empty() || v.cols.iter().any(|c| c.name == column_name) { Authorization::Allow } else { Authorization::Deny };
            }
            // count(*) on the statement's own CTE (a name that is no table)
            if column_name.is_empty() && ctx.database_name.is_none() && !real.iter().any(|t| t.eq_ignore_ascii_case(table_name)) {
                return Authorization::Allow;
            }
            // a base column, only while the secret casting view is expanded and only if it lists it; whatever name a
            // CTE takes, it never is that view
            let Some(v) = ctx.accessor.and_then(inner_of) else { return Authorization::Deny };
            match v.base.iter().find(|(d, t, _)| ctx.database_name == Some(*d) && *t == table_name) {
                Some((_, _, cols)) if cols.contains(&column_name) => Authorization::Allow,
                _ => Authorization::Deny,
            }
        }
        _ => Authorization::Deny,
    }
}

/// Starts with SELECT or WITH after comments and whitespace.
fn starts_with_select(sql: &str) -> bool {
    let mut s = sql.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |x| x.1).trim_start();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |x| x.1).trim_start();
        } else {
            break;
        }
    }
    let head: String = s.chars().take(6).collect::<String>().to_ascii_uppercase();
    head.starts_with("SELECT") || head.starts_with("WITH")
}

fn rejected(reason: u16) -> Fail {
    Fail::new(Code::SqlRejected, reason)
}

/// Run `sql` for `site` on an open transaction with the views (authorizer and limits installed here).
pub fn run(c: &Connection, nonce: &str, sql: &str, site: i64, params: &[f64], max_rows: usize) -> Res<Value> {
    if sql.len() > 4096 || !starts_with_select(sql) {
        return Err(rejected(110));
    }
    for (limit, v) in [(Limit::SQLITE_LIMIT_SQL_LENGTH, 4096), (Limit::SQLITE_LIMIT_COLUMN, 64), (Limit::SQLITE_LIMIT_EXPR_DEPTH, 50), (Limit::SQLITE_LIMIT_COMPOUND_SELECT, 4),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 17), (Limit::SQLITE_LIMIT_FUNCTION_ARG, 4), (Limit::SQLITE_LIMIT_LENGTH, 1_000_000), (Limit::SQLITE_LIMIT_ATTACHED, 0)] {
        c.set_limit(limit, v).or_fail()?;
    }
    let real = tables(c).or_fail()?;
    let nonce = nonce.to_string();
    c.authorizer(Some(move |ctx: AuthContext<'_>| authorize(ctx, &real, &nonce))).or_fail()?;
    let result = (|| {
        let mut st = c.prepare(sql).map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted => Fail::new(Code::Deadline, 111),
            _ => rejected(112),
        })?;
        if !st.readonly() {
            return Err(rejected(113));
        }
        let mut positional = 0usize;
        for i in 1..=st.parameter_count() {
            match st.parameter_name(i) {
                Some(":site") => st.raw_bind_parameter(i, site).map_err(|_| rejected(114))?,
                None => {
                    let v = *params.get(positional).ok_or_else(|| rejected(115))?;
                    positional += 1;
                    st.raw_bind_parameter(i, v).map_err(|_| rejected(116))?;
                }
                Some(_) => return Err(rejected(117)),
            }
        }
        let columns: Vec<String> = st.column_names().iter().map(|c| c.chars().take(64).collect()).collect();
        let n = columns.len();
        let mut rows = st.raw_query();
        let mut out = vec![];
        let mut truncated = false;
        // a step refused by the authorizer (a pragma table function, …) is a rejected query, not a server error
        let step = |e: rusqlite::Error| match crate::error::sqlite(&e).code {
            Code::Deadline | Code::Cancelled | Code::RangeTooLarge | Code::Busy => crate::error::sqlite(&e),
            _ => rejected(121),
        };
        while let Some(r) = rows.next().map_err(step)? {
            if out.len() == max_rows {
                truncated = true;
                break;
            }
            let mut row = Vec::with_capacity(n);
            for i in 0..n {
                row.push(match r.get_ref(i).or_fail()? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(x) => json!(x),
                    ValueRef::Real(x) => out::f(Some(x), 6),
                    // text or blob anywhere rejects the whole result, without echoing anything
                    _ => return Err(rejected(118)),
                });
            }
            out.push(Value::Array(row));
        }
        // column names are the caller's own aliases or view column names; anything else is not shown
        let names: Vec<Value> = columns.iter().map(|c| if c.chars().all(|x| x.is_ascii_alphanumeric() || x == '_') { json!(c) } else { Value::Null }).collect();
        Ok(json!({ "columns": names, "rows": out, "truncated": truncated }))
    })();
    c.authorizer(None::<fn(AuthContext<'_>) -> Authorization>).or_fail()?;
    let v = result?;
    let (bytes, numbers) = out::cost(&v);
    if bytes > out::MAX_BYTES || numbers > out::MAX_NUMBERS {
        return Err(Fail::new(Code::RangeTooLarge, 119));
    }
    Ok(v)
}

fn allowed(ctx: &Ctx) -> Res<()> {
    if !ctx.policy.sql_allowed() {
        return Err(Fail::new(Code::NotEnabled, 120));
    }
    Ok(())
}

pub fn schema_tool(ctx: &Ctx, _: &Value) -> Res<Out> {
    allowed(ctx)?;
    let views: Vec<Value> = MANIFEST
        .iter()
        .map(|v| json!({ "view": v.name, "columns": v.cols.iter().map(|c| json!({ "name": c.name, "type": if c.name == "cells" || c.name == "temps" { "blob" } else { "integer" }, "unit": c.unit })).collect::<Vec<_>>() }))
        .collect();
    Ok(Out::new(json!({
        "views": views,
        "functions": FUNCTIONS.iter().filter(|f| !VIEW_ONLY.contains(f)).collect::<Vec<_>>(),
        "helpers": { "cell_mv(cells, i)": "cell i (1-based) in mV, unsigned", "temp_dc(temps, i)": "sensor i (1-based) in 0.1 °C, signed", "cell_count(cells)": "number of cells", "bal(balancing, i)": "1 if cell i balanced" },
        "alarm_ids": alarm_ids(), "severity_ids": ["info", "warning", "protection", "fault"],
        "binding": "the views hold every installation: add WHERE site = :site (the given installation's key) for its rows only; up to 16 numbers as ? parameters",
        "rules": "one SELECT or WITH statement; numeric results only (text or blobs reject the result); at most 1000 rows",
    })))
}

pub fn query_tool(ctx: &Ctx, args: &Value) -> Res<Out> {
    allowed(ctx)?;
    let id = str_arg(args, "installation")?;
    let sql = args.get("sql").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 4096).ok_or(Fail::arg("sql"))?;
    let params: Vec<f64> = match args.get("params") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) if a.len() <= 16 => a.iter().map(|v| v.as_f64().ok_or(Fail::arg("params"))).collect::<Res<_>>()?,
        _ => return Err(Fail::arg("params")),
    };
    let max_rows = opt_u64(args, "max_rows", 100, 1000)? as usize;
    let inst = {
        let m = ctx.maint()?;
        ctx.resolve(&m, id)?
    };
    let n = nonce();
    let h = ctx.watched(db::open(ctx.root.as_ref(), DbFile::History, &ctx.deadline, |c| setup(c, &n))?)?;
    let site: i64 = rusqlite::OptionalExtension::optional(h.conn.query_row("SELECT id FROM sites WHERE site = ?1", [&inst.id], |r| r.get(0))).or_fail()?.unwrap_or(-1);
    let v = run(&h.conn, &n, sql, site, &params, max_rows)?;
    Ok(Out { value: v, insts: vec![inst.id], live: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{DataRoot, Deadline};
    use std::time::Duration;

    /// A recording with private text in every text field and a numeric column holding text.
    fn fixture(name: &str) -> DataRoot {
        let dir = crate::fixture::temp_dir(name);
        let c = crate::fixture::history(&dir.join("history.sqlite"));
        c.execute_batch(
            "INSERT INTO sites(id, site) VALUES(1, 'inst-a'), (2, 'gw.example:4196');
             INSERT INTO sessions(id, site, bus, source, first, last) VALUES(1, 'inst-a', 'Private bus text', 'private-file.jsonl', 0, 100000);
             INSERT INTO pack(site, pack, t, session, n, current, soc, cells, temps) VALUES(1, 1, 1000, 1, 1, 5000, 500, x'e40cee0c', x'c800');
             INSERT INTO pack(site, pack, t, session, n, current, soc) VALUES(1, 1, 2000, 1, 1, 'Private text in a number', 510);
             INSERT INTO events(session, pack, key, severity, start, end) VALUES(1, 1, 'alarm.ev1.b0', 'fault', 1000, 2000), (1, 1, 'Private event key', 'x', 1500, NULL);",
        )
        .unwrap();
        DataRoot::at(&dir).unwrap()
    }

    fn q(root: &DataRoot, sql: &str) -> Res<Value> {
        let h = db::open(Some(root), DbFile::History, &Deadline::after(Duration::from_secs(10)), |c| setup(c, "t1"))?;
        run(&h.conn, "t1", sql, 1, &[1.0], 100)
    }

    #[test]
    fn numeric_selects_on_the_views_work() {
        let r = fixture("sql-ok");
        let v = q(&r, "SELECT t, current_ma, cell_mv(cells, 2), cell_count(cells), temp_dc(temps, 1) FROM v_pack WHERE site = :site ORDER BY t").unwrap();
        assert_eq!(v["rows"][0], json!([1000, 5000, 3310, 2, 200]));
        assert_eq!(v["rows"][1][1], json!(0), "text in a numeric column comes back as its cast number");
        let v = q(&r, "WITH x AS (SELECT pack, COUNT(*) AS n FROM v_pack WHERE site = :site GROUP BY pack) SELECT pack, n FROM x").unwrap();
        assert_eq!(v["rows"], json!([[1, 2]]));
        let v = q(&r, "SELECT alarm_id >= 0, severity_id FROM v_events WHERE site = :site ORDER BY start").unwrap();
        assert_eq!(v["rows"], json!([[1, 3], [0, -1]]), "unknown keys and severities are -1");
        let v = q(&r, "SELECT count(*) FROM v_sessions s JOIN v_pack p ON p.site = s.site WHERE s.site = :site AND p.pack = ?").unwrap();
        assert_eq!(v["rows"], json!([[2]]), "a join, an alias and a parameter");
    }

    /// The history step 5 columns are in the views, numbers only; the stored resolution decides `raw` where it is set.
    #[test]
    fn the_state_columns_are_in_the_views() {
        let r = fixture("sql-state");
        let c = rusqlite::Connection::open(r.path().join("history.sqlite")).unwrap();
        c.execute_batch("UPDATE pack SET res = 1, sw_n = 2, sw_chg = 1, st_n = 2, st_off = 1, port_sum = 10620, port_n = 2, full_last = 28050, soh_last = 995, e_chg_last = 12345 WHERE t = 1000;
             INSERT INTO system(site, t, session, n, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault) VALUES(1, 1000, 1, 1, 0, 4480, 1, 1, 1, 0, 0);").unwrap();
        let v = q(&r, "SELECT raw, res, sw_n, sw_chg, st_off, port_10mv, port_n, full_last_10mah, soh_last_permille, e_chg_last_100wh FROM v_pack WHERE site = :site ORDER BY t").unwrap();
        assert_eq!(v["rows"][0], json!([0, 1, 2, 1, 1, 5310, 2, 28050, 995, 12345]));
        assert_eq!(v["rows"][1][0], json!(1), "a row from before: by its contents");
        let v = q(&r, "SELECT res, dvl_10mv, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault FROM v_system WHERE site = :site").unwrap();
        assert_eq!(v["rows"], json!([[0, 4480, 1, 1, 1, 0, 0]]));
    }

    #[test]
    fn everything_else_is_rejected_without_echo() {
        let r = fixture("sql-no");
        for sql in [
            "SELECT 1; SELECT 2",
            "PRAGMA user_version",
            "ATTACH 'x.sqlite' AS x",
            "SELECT * FROM pack",
            "SELECT count(*) FROM pack",
            "SELECT site FROM sites",
            "SELECT bus FROM sessions",
            "SELECT key FROM events",
            "SELECT substr('a', 1)",
            "SELECT hex(cells) FROM v_pack",
            "SELECT length(cells) FROM v_pack",
            "SELECT typeof(cells) FROM v_pack",
            "SELECT cells FROM v_pack",
            "SELECT * FROM v_pack",
            "SELECT 'text'",
            "SELECT x'00'",
            "INSERT INTO meta(key, value) VALUES('a', 'b')",
            "WITH x AS (SELECT site FROM sites) SELECT * FROM x",
            "SELECT * FROM sqlite_master",
            "SELECT count(*) FROM pragma_table_list",
            "SELECT name FROM pragma_table_info('pack')",
            "SELECT count(*) FROM pragma_function_list",
            "SELECT count(*) FROM pragma_database_list",
            "SELECT * FROM temp.sqlite_master",
            "SELECT value FROM meta",
            "SELECT v_pack.t, sites.site FROM v_pack JOIN sites ON sites.id = v_pack.site",
        ] {
            let e = q(&r, sql).unwrap_err();
            assert_eq!(e.code, Code::SqlRejected, "{sql}");
        }
    }

    #[test]
    fn a_column_outside_the_manifest_stays_unreadable() {
        let r = fixture("sql-newcol");
        let c = Connection::open(r.path().join("history.sqlite")).unwrap();
        c.execute_batch("ALTER TABLE pack ADD COLUMN secret TEXT; UPDATE pack SET secret = 'Private';").unwrap();
        drop(c);
        assert_eq!(q(&r, "SELECT secret FROM v_pack").unwrap_err().code, Code::SqlRejected);
        assert_eq!(q(&r, "SELECT secret FROM pack").unwrap_err().code, Code::SqlRejected);
    }

    #[test]
    fn every_manifest_column_exists() {
        let r = fixture("sql-manifest");
        let h = db::open(Some(&r), DbFile::History, &Deadline::after(Duration::from_secs(10)), |c| setup(c, "t1")).unwrap();
        for v in MANIFEST {
            for (db, table, cols) in v.base {
                let have: Vec<String> =
                    h.conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}', '{db}')")).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
                for col in *cols {
                    assert!(have.iter().any(|h| h == col), "{db}.{table}.{col}");
                }
            }
            for c in v.cols {
                h.conn.prepare(&format!("SELECT \"{}\" FROM {}", c.name, v.name)).unwrap();
            }
        }
    }

    /// A CTE named like a view gets the view's base columns, which are all numbers: no text is reachable that way.
    #[test]
    fn a_cte_named_like_a_view_reads_no_text() {
        let r = fixture("sql-shadow");
        for sql in [
            "WITH v_events AS (SELECT key AS k FROM events) SELECT k > 'm' FROM v_events",
            "WITH v_sessions AS (SELECT site AS s FROM sites) SELECT s >= 'gw' FROM v_sessions",
            "WITH v_sessions AS (SELECT bus AS s FROM sessions) SELECT s = 'x' FROM v_sessions",
            "WITH v_pack AS (SELECT site AS s FROM sites) SELECT s > 'a' FROM v_pack",
            // the fixture keeps text in pack.current: a shadowing CTE must not see it uncast
            "WITH v_pack AS (SELECT current AS c FROM pack) SELECT c > 'P' FROM v_pack",
            "WITH v_pack AS (SELECT current FROM pack) SELECT sum(current) FROM v_pack",
            "WITH v_pack AS (SELECT typeof(current) = 'text' AS c FROM pack) SELECT c FROM v_pack",
            "WITH v_events AS (SELECT site FROM ev) SELECT site FROM v_events",
        ] {
            assert_eq!(q(&r, sql).unwrap_err().code, Code::SqlRejected, "{sql}");
        }
        // through the real view the text is its cast number: comparisons see only that
        let v = q(&r, "SELECT current_ma > 'P', current_ma FROM v_pack WHERE site = :site ORDER BY t").unwrap();
        assert_eq!(v["rows"], json!([[0, 5000], [0, 0]]));
    }

    #[test]
    fn rows_and_time_are_bounded() {
        let r = fixture("sql-bounds");
        let h = db::open(Some(&r), DbFile::History, &Deadline::after(Duration::from_secs(10)), |c| setup(c, "t1")).unwrap();
        let v = run(&h.conn, "t1", "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 5000) SELECT x FROM n", 1, &[], 10).unwrap();
        assert_eq!((v["rows"].as_array().unwrap().len(), v["truncated"].clone()), (10, json!(true)));
        let h = db::open(Some(&r), DbFile::History, &Deadline::after(Duration::from_millis(200)), |c| setup(c, "t1")).unwrap();
        let e = run(&h.conn, "t1", "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT count(*) FROM n", 1, &[], 10).unwrap_err();
        assert_eq!(e.code, Code::Deadline);
        assert_eq!(q(&r, &format!("SELECT 1 {}", " ".repeat(5000))).unwrap_err().code, Code::SqlRejected);
    }
}
