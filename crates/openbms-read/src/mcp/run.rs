//! Admission and one call's life: at most 2 calls run and 4 wait (a full queue answers `busy`); each call has one
//! absolute deadline from admission; a client cancellation or the deadline interrupts its SQLite work; the permit is
//! held by the blocking worker until it has dropped its connections. The policy is read at admission and again before
//! the result is published.

use crate::db::{DataRoot, Deadline};
use crate::error::{Code, Fail, Res};
use crate::mcp::ctx::Ctx;
use crate::mcp::tools::{Out, Tool};
use crate::policy::{self, Policy};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio_util_lite::CancelFlag;

pub const RUNNING: usize = 2;
pub const WAITING: usize = 4;

/// Shared by all calls of one server.
pub struct Gate {
    permits: Arc<Semaphore>,
    queued: AtomicUsize,
}

impl Default for Gate {
    fn default() -> Self {
        Gate { permits: Arc::new(Semaphore::new(RUNNING)), queued: AtomicUsize::new(0) }
    }
}

/// Where the data and the live endpoint are.
#[derive(Clone, Debug)]
pub struct Env {
    pub root: Option<DataRoot>,
    pub live: Option<PathBuf>,
}

impl Env {
    pub fn policy(&self) -> Res<Policy> {
        policy::load(self.root.as_ref())
    }
}

/// Run `tool` with `args`: admission, deadline, the blocking worker, the check before publishing.
pub async fn call(gate: &Gate, env: &Env, tool: Tool, args: Value, cancel: CancelFlag) -> Res<Value> {
    let policy = env.policy()?;
    if tool.expert && !policy.sql_allowed() {
        return Err(Fail::new(Code::NotEnabled, 130));
    }
    // admission: a place among the running or waiting calls, or busy
    if gate.queued.fetch_add(1, Ordering::SeqCst) >= RUNNING + WAITING {
        gate.queued.fetch_sub(1, Ordering::SeqCst);
        return Err(Fail::new(Code::Busy, 131));
    }
    let deadline = Deadline::after(tool.class.budget());
    let acquired = tokio::select! {
        p = gate.permits.clone().acquire_owned() => p.ok(),
        _ = tokio::time::sleep(deadline.remaining()) => None,
        _ = cancel.cancelled() => None,
    };
    let Some(permit) = acquired else {
        gate.queued.fetch_sub(1, Ordering::SeqCst);
        return Err(Fail::new(if cancel.is_cancelled() { Code::Cancelled } else { Code::Busy }, 132));
    };
    let interrupts: crate::mcp::ctx::Interrupts = Default::default();
    let overran: std::sync::Arc<std::sync::atomic::AtomicBool> = Default::default();
    let ctx = Ctx {
        root: env.root.clone(),
        policy: policy.clone(),
        deadline: deadline.clone(),
        shown: Default::default(),
        live: env.live.clone(),
        interrupts: interrupts.clone(),
        overran: overran.clone(),
    };
    let flag = deadline.cancelled.clone();
    let run = tool.run;
    let worker = tokio::task::spawn_blocking(move || {
        // the permit lives as long as this worker: it is released only after the tool dropped its connections
        let _permit = permit;
        let r = run(&ctx, &args);
        (r, ctx.shown.into_inner())
    });
    // the watchdog: a cancellation or the call's deadline interrupts every open connection, a connection's own deadline
    // (the maintenance budget) interrupts it alone
    let watcher = {
        let (flag, cancel, interrupts, at) = (flag.clone(), cancel.clone(), interrupts.clone(), deadline.at);
        tokio::spawn(async move {
            loop {
                // the flag stands for a cancellation only; expiry is told by the clock (the stop reasons stay apart)
                let cancelled = cancel.is_cancelled();
                if cancelled {
                    flag.store(true, Ordering::Relaxed);
                }
                let stop = cancelled || std::time::Instant::now() >= at;
                if let Ok(v) = interrupts.lock() {
                    for (h, own) in v.iter() {
                        if stop || std::time::Instant::now() >= *own {
                            h.interrupt();
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
    };
    let joined = worker.await;
    watcher.abort();
    gate.queued.fetch_sub(1, Ordering::SeqCst);
    let (result, shown) = joined.map_err(|_| Fail::new(Code::Internal, 133))?;
    // the stop reason first, whatever the tool reported: a cancellation, then an expired call or an overrun
    // maintenance budget; only then the tool's own result
    if cancel.is_cancelled() {
        return Err(Fail::new(Code::Cancelled, 135));
    }
    if std::time::Instant::now() >= deadline.at || overran.load(Ordering::SeqCst) {
        return Err(Fail::new(Code::Deadline, 137));
    }
    let out: Out = result?;
    finish(&cancel, &deadline, || publish(env, &policy, out, &shown, tool.expert))
}

/// Re-reading consent, masking and measuring the reply are part of the call budget.
fn finish(cancel: &CancelFlag, deadline: &Deadline, build: impl FnOnce() -> Res<Value>) -> Res<Value> {
    let result = build();
    if cancel.is_cancelled() {
        return Err(Fail::new(Code::Cancelled, 135));
    }
    deadline.check()?;
    result
}

/// The policy read again: switched off or narrowed meanwhile discards the result; full serials switched off meanwhile
/// masks the ones the result shows.
fn publish(env: &Env, before: &Policy, out: Out, shown: &[String], expert: bool) -> Res<Value> {
    let now = env.policy();
    let ids: Vec<&str> = out.insts.iter().map(String::as_str).collect();
    policy::still_allows(before, &now, &ids, expert).map_err(|c| Fail::new(c, 134))?;
    let now = now.expect("checked");
    let mut v = out.value;
    // a live snapshot passes the rule under the policy now as well
    if out.live && !crate::live::visible(&v, &now) {
        v = crate::live::hidden();
    }
    if out.live {
        crate::live::narrow(&mut v, &now);
        crate::live::published(&mut v);
    }
    if before.full_serials && !now.full_serials {
        remask(&mut v, shown);
    }
    // both caps, whatever the tool did
    let (bytes, numbers) = crate::mcp::out::cost(&v);
    if bytes > crate::mcp::out::MAX_BYTES || numbers > crate::mcp::out::MAX_NUMBERS {
        return Err(Fail::new(Code::RangeTooLarge, 136));
    }
    Ok(v)
}

fn remask(v: &mut Value, shown: &[String]) {
    match v {
        Value::String(s) if shown.contains(s) => *s = crate::sanitize::serial_out(s, false),
        Value::Array(a) => a.iter_mut().for_each(|x| remask(x, shown)),
        Value::Object(o) => o.values_mut().for_each(|x| remask(x, shown)),
        _ => {}
    }
}

/// A cancellation signal without extra dependencies: set once, awaited by the call.
pub mod tokio_util_lite {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[derive(Clone, Default)]
    pub struct CancelFlag {
        set: Arc<AtomicBool>,
        notify: Arc<Notify>,
    }

    impl CancelFlag {
        pub fn cancel(&self) {
            self.set.store(true, Ordering::SeqCst);
            self.notify.notify_waiters();
        }
        pub fn is_cancelled(&self) -> bool {
            self.set.load(Ordering::SeqCst)
        }
        pub async fn cancelled(&self) {
            loop {
                let n = self.notify.notified();
                if self.is_cancelled() {
                    return;
                }
                n.await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::{Class, Out};
    use crate::policy::Scope;
    use std::time::{Duration, Instant};

    #[test]
    fn cancellation_and_expiry_during_publication_discard_the_reply() {
        let c = CancelFlag::default();
        let d = Deadline::after(Duration::from_millis(1));
        let result = finish(&c, &d, || {
            std::thread::sleep(Duration::from_millis(5));
            Ok(Value::Null)
        });
        assert_eq!(result.unwrap_err().code, Code::Deadline);
        let result = finish(&c, &Deadline::after(Duration::from_secs(3)), || {
            c.cancel();
            Ok(Value::Null)
        });
        assert_eq!(result.unwrap_err().code, Code::Cancelled);
    }

    fn env(name: &str, p: &Policy) -> Env {
        let dir = crate::fixture::temp_dir(name);
        std::fs::write(dir.join("ai-access.json"), p.to_json()).unwrap();
        Env { root: DataRoot::at(&dir), live: None }
    }
    fn on() -> Policy {
        Policy { enabled: true, ..Policy::default() }
    }
    fn tool(run: crate::mcp::tools::Run) -> Tool {
        Tool { name: "t", description: "", input: Value::Null, required: &[], class: Class::Small, expert: false, run }
    }

    fn sleeper(ctx: &Ctx, _: &Value) -> Res<Out> {
        while ctx.deadline.check().is_ok() {
            std::thread::sleep(Duration::from_millis(5));
        }
        ctx.deadline.check()?;
        Ok(Out::new(Value::Null))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_run_four_wait_and_the_next_is_busy() {
        let e = env("run-queue", &on());
        let gate = Arc::new(Gate::default());
        let flags: Vec<CancelFlag> = (0..6).map(|_| CancelFlag::default()).collect();
        let mut calls = vec![];
        for f in &flags {
            let (gate, e, f) = (gate.clone(), e.clone(), f.clone());
            calls.push(tokio::spawn(async move { call(&gate, &e, tool(sleeper), Value::Null, f).await }));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = call(&gate, &e, tool(sleeper), Value::Null, CancelFlag::default()).await;
        assert_eq!(r.unwrap_err().code, Code::Busy, "2 running + 4 waiting");
        for f in &flags {
            f.cancel();
        }
        for c in calls {
            assert_eq!(c.await.unwrap().unwrap_err().code, Code::Cancelled);
        }
    }

    /// The permit is released only once the worker has finished (and dropped what it opened).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_cancelled_call_holds_its_permit_until_the_worker_ends() {
        static DONE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        fn stubborn(_: &Ctx, _: &Value) -> Res<Out> {
            // ignores the flag for a while, like a statement between progress checks
            std::thread::sleep(Duration::from_millis(300));
            *DONE.lock().unwrap() = Some(Instant::now());
            Err(Fail::new(Code::Cancelled, 0))
        }
        let e = env("run-permit", &on());
        let gate = Gate::default();
        let f = CancelFlag::default();
        let started = Instant::now();
        let (r, _) = tokio::join!(call(&gate, &e, tool(stubborn), Value::Null, f.clone()), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            f.cancel();
        });
        assert!(r.is_err());
        assert!(started.elapsed() >= Duration::from_millis(300), "the call waited for its worker");
        assert_eq!(gate.permits.available_permits(), RUNNING);
        assert!(DONE.lock().unwrap().is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn access_switched_off_or_narrowed_during_a_call_discards_the_result() {
        fn switch_off(ctx: &Ctx, _: &Value) -> Res<Out> {
            let dir = ctx.root.as_ref().unwrap().path();
            std::fs::write(dir.join("ai-access.json"), Policy::default().to_json()).unwrap();
            Ok(Out { value: Value::Bool(true), insts: vec!["a".into()], live: false })
        }
        fn narrow(ctx: &Ctx, _: &Value) -> Res<Out> {
            let p = Policy { enabled: true, scope: Scope::Only { installations: ["b".to_string()].into() }, ..Policy::default() };
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), p.to_json()).unwrap();
            Ok(Out { value: Value::Bool(true), insts: vec!["a".into()], live: false })
        }
        fn unmask(ctx: &Ctx, _: &Value) -> Res<Out> {
            let shown = ctx.serial("SYN123456789");
            let p = Policy { enabled: true, ..Policy::default() };
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), p.to_json()).unwrap();
            Ok(Out { value: serde_json::json!({ "s": shown }), insts: vec![], live: false })
        }
        let gate = Gate::default();
        let e = env("run-off", &on());
        assert_eq!(call(&gate, &e, tool(switch_off), Value::Null, CancelFlag::default()).await.unwrap_err().code, Code::NotEnabled);
        let e = env("run-narrow", &on());
        assert_eq!(call(&gate, &e, tool(narrow), Value::Null, CancelFlag::default()).await.unwrap_err().code, Code::UnknownInstallation);
        // a result naming no installation (user datasheets, „Nur ansehen“ live data) after all -> none
        fn narrow_unnamed(ctx: &Ctx, _: &Value) -> Res<Out> {
            let p = Policy { enabled: true, scope: Scope::Only { installations: Default::default() }, ..Policy::default() };
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), p.to_json()).unwrap();
            Ok(Out::new(Value::Bool(true)))
        }
        let e = env("run-narrow-unnamed", &on());
        assert_eq!(call(&gate, &e, tool(narrow_unnamed), Value::Null, CancelFlag::default()).await.unwrap_err().code, Code::UnknownInstallation);
        let e = env("run-mask", &Policy { full_serials: true, ..on() });
        assert_eq!(call(&gate, &e, tool(unmask), Value::Null, CancelFlag::default()).await.unwrap(), serde_json::json!({ "s": "…6789" }));
    }

    /// restricted → all → restricted during a call: a view-only or foreign snapshot fetched in between is hidden.
    #[tokio::test]
    async fn a_live_snapshot_passes_the_rule_under_the_policy_at_publication() {
        fn view_only(_: &Ctx, _: &Value) -> Res<Out> {
            Ok(Out { value: serde_json::json!({ "live": "ok", "installation": null, "bank": "unconfirmed", "packs": [1] }), insts: vec![], live: true })
        }
        fn foreign_a(_: &Ctx, _: &Value) -> Res<Out> {
            Ok(Out { value: serde_json::json!({ "live": "ok", "installation": "a", "bank": "foreign", "packs": [1] }), insts: vec!["a".into()], live: true })
        }
        let gate = Gate::default();
        let e = env("run-live", &Policy { scope: Scope::Only { installations: ["a".to_string()].into() }, ..on() });
        for t in [view_only as crate::mcp::tools::Run, foreign_a] {
            let v = call(&gate, &e, tool(t), Value::Null, CancelFlag::default()).await.unwrap();
            assert_eq!(v["live"], "out_of_scope");
            assert!(v.get("packs").is_none());
        }
    }

    /// A maintenance read held past its 2 s budget (outside any statement) discards the result inside a longer call.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_maintenance_read_past_its_budget_fails_the_call() {
        fn slow_store(ctx: &Ctx, _: &Value) -> Res<Out> {
            let m = ctx.maint()?;
            std::thread::sleep(crate::db::MAINT_BUDGET + Duration::from_millis(200));
            drop(m);
            Ok(Out::new(Value::Bool(true)))
        }
        let e = env("run-maint", &on());
        drop(crate::fixture::maintenance(&e.root.as_ref().unwrap().path().join("maintenance.sqlite")));
        let mut t = tool(slow_store);
        t.class = Class::Heavy;
        assert_eq!(call(&Gate::default(), &e, t, Value::Null, CancelFlag::default()).await.unwrap_err().code, Code::Deadline);
    }

    /// Cancellation during SQL answers `cancelled`, an expired call `deadline`, whatever the tool's own error says.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_stop_reason_decides_the_answer() {
        fn sql_loop(ctx: &Ctx, _: &Value) -> Res<Out> {
            let h = ctx.history()?;
            h.conn.query_row("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT count(*) FROM n", [], |r| r.get::<_, i64>(0)).map_err(|e| crate::error::sqlite(&e))?;
            Ok(Out::new(Value::Null))
        }
        let e = env("run-reason", &on());
        drop(crate::fixture::history(&e.root.as_ref().unwrap().path().join("history.sqlite")));
        let f = CancelFlag::default();
        let gate = Gate::default();
        let mut t = tool(sql_loop);
        t.class = Class::Heavy;
        let (r, _) = tokio::join!(call(&gate, &e, t, Value::Null, f.clone()), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            f.cancel();
        });
        assert_eq!(r.unwrap_err().code, Code::Cancelled, "not deadline");
        let t = tool(sql_loop);
        assert_eq!(call(&gate, &e, t, Value::Null, CancelFlag::default()).await.unwrap_err().code, Code::Deadline, "the 3 s class expired");
    }

    /// A tool that does its work in Rust and ignores the flag still publishes nothing after a cancellation.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_result_finished_after_a_cancellation_is_not_published() {
        fn busy(_: &Ctx, _: &Value) -> Res<Out> {
            std::thread::sleep(Duration::from_millis(200));
            Ok(Out::new(Value::Bool(true)))
        }
        let e = env("run-late", &on());
        let gate = Gate::default();
        let f = CancelFlag::default();
        let (r, _) = tokio::join!(call(&gate, &e, tool(busy), Value::Null, f.clone()), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            f.cancel();
        });
        assert_eq!(r.unwrap_err().code, Code::Cancelled);
    }

    /// A live answer built under the full scope is narrowed at publication: under a restricted policy then, no address
    /// outside the bank verdict (or whose board just changed) is published.
    #[tokio::test]
    async fn a_live_answer_is_narrowed_at_publication() {
        fn full_scope_body(_: &Ctx, _: &Value) -> Res<Out> {
            Ok(Out {
                value: serde_json::json!({ "live": "ok", "installation": "a", "bank": "confirmed",
                    "firmware": [{ "address": 0, "covered": false, "ext": { "build_ref": "unlisted-1" } }, { "address": 1, "covered": true, "ext": { "build_ref": "unlisted-2" } }] }),
                insts: vec!["a".into()],
                live: true,
            })
        }
        let e = env("run-live-narrow", &Policy { scope: Scope::Only { installations: ["a".to_string()].into() }, ..on() });
        let v = call(&Gate::default(), &e, tool(full_scope_body), Value::Null, CancelFlag::default()).await.unwrap();
        assert_eq!(v["firmware"], serde_json::json!([{ "address": 1, "covered": true, "ext": { "build_ref": "unlisted-1" } }]));
    }

    fn worst_env(name: &str, p: &Policy) -> Env {
        let dir = crate::mcp::tools::tests::firmware_state::worst(name, &p.to_json());
        Env { root: DataRoot::at(&dir), live: None }
    }

    /// The worst firmware result through publication in both masking modes: within the caps, serials as the policy
    /// says.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_worst_firmware_state_is_published_within_the_caps_in_both_masking_modes() {
        let gate = Gate::default();
        for full in [false, true] {
            let e = worst_env(&format!("run-fw-worst-{full}"), &Policy { full_serials: full, ..on() });
            let v = call(&gate, &e, crate::mcp::tools::find("firmware_state").unwrap(), serde_json::json!({ "installation": "inst-a" }), CancelFlag::default()).await.unwrap();
            crate::mcp::size::assert_fits("firmware_state", &v);
            let serial = v["places"][3]["board"]["bms_serial"].as_str().unwrap();
            assert_eq!(serial, if full { "SYN-WORST-03-0000" } else { "…0000" });
            assert!(v["places"][3]["bootloader_pending"].is_object());
        }
    }

    /// The policy changes after the installation was resolved and before the firmware result (a pending record, a
    /// serial) is published: narrowed, nothing is published; full serials switched off, the serial is masked again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_policy_change_before_publishing_a_firmware_result() {
        fn narrowed(ctx: &Ctx, args: &Value) -> Res<Out> {
            let out = crate::mcp::tools::firmware::firmware_state(ctx, args)?;
            let p = Policy { enabled: true, scope: Scope::Only { installations: ["inst-b".to_string()].into() }, ..Policy::default() };
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), p.to_json()).unwrap();
            Ok(out)
        }
        fn masked(ctx: &Ctx, args: &Value) -> Res<Out> {
            let out = crate::mcp::tools::firmware::firmware_state(ctx, args)?;
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), Policy { enabled: true, ..Policy::default() }.to_json()).unwrap();
            Ok(out)
        }
        let gate = Gate::default();
        let args = serde_json::json!({ "installation": "inst-a" });
        let e = worst_env("run-fw-narrow", &on());
        assert_eq!(call(&gate, &e, tool(narrowed), args.clone(), CancelFlag::default()).await.unwrap_err().code, Code::UnknownInstallation);
        let e = worst_env("run-fw-mask", &Policy { full_serials: true, ..on() });
        let v = call(&gate, &e, tool(masked), args, CancelFlag::default()).await.unwrap();
        assert_eq!(v["places"][3]["board"]["bms_serial"], "…0000");
        assert!(!v.to_string().contains("SYN-WORST"));
    }

    /// The overview's serials (with the new board fields beside them) are masked again when full serials are switched
    /// off during the call, and a call admitted with them off never shows them in full.
    #[tokio::test]
    async fn the_overviews_serials_follow_the_policy_at_publication() {
        fn off(ctx: &Ctx, args: &Value) -> Res<Out> {
            let out = crate::mcp::tools::inst::installation_overview(ctx, args)?;
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), Policy { enabled: true, ..Policy::default() }.to_json()).unwrap();
            Ok(out)
        }
        fn full(ctx: &Ctx, args: &Value) -> Res<Out> {
            let out = crate::mcp::tools::inst::installation_overview(ctx, args)?;
            std::fs::write(ctx.root.as_ref().unwrap().path().join("ai-access.json"), Policy { enabled: true, full_serials: true, ..Policy::default() }.to_json()).unwrap();
            Ok(out)
        }
        let gate = Gate::default();
        let args = serde_json::json!({ "installation": "inst-a" });
        let e = worst_env("run-ov-mask", &Policy { full_serials: true, ..on() });
        let v = call(&gate, &e, tool(off), args.clone(), CancelFlag::default()).await.unwrap();
        assert!(v["places"][0]["boards"][0]["board_ref"].is_string());
        assert!(!v.to_string().contains("SYN-WORST"), "on, then off: masked again");
        let e = worst_env("run-ov-unmask", &on());
        let v = call(&gate, &e, tool(full), args, CancelFlag::default()).await.unwrap();
        assert!(!v.to_string().contains("SYN-WORST"), "off, then on: never unmasked");
    }

    #[tokio::test]
    async fn an_expert_tool_needs_the_switch_and_the_full_scope() {
        let gate = Gate::default();
        let mut t = tool(|_, _| Ok(Out::new(Value::Null)));
        t.expert = true;
        let e = env("run-expert", &Policy { sql: true, scope: Scope::Only { installations: ["a".to_string()].into() }, ..on() });
        assert_eq!(call(&gate, &e, t, Value::Null, CancelFlag::default()).await.unwrap_err().code, Code::NotEnabled);
    }
}
