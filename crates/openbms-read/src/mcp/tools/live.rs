//! `live_state` and `pack_diagnostics`: requests to the running app's endpoint. The app sanitizes and scopes each answer
//! itself; here it is checked for the protocol and app version (and a section answer for the address and section asked)
//! and passed under the policy this call was admitted under.

use super::Out;
use crate::error::{Fail, Res};
use crate::live::Request;
use crate::mcp::ctx::{pack_arg, str_arg, Ctx};
use serde_json::Value;

/// The app's answer under the policy of admission: hidden stays hidden, a visible one must pass the rule here too, and is
/// narrowed (`publish` checks it once more under the policy then).
fn passed(ctx: &Ctx, v: Value) -> Out {
    if v["live"] != "ok" || !crate::live::visible(&v, &ctx.policy) {
        return Out { value: crate::live::hidden(), insts: vec![], live: false };
    }
    let insts = v.get("installation").and_then(Value::as_str).map(|s| vec![s.to_string()]).unwrap_or_default();
    let mut v = v;
    crate::live::narrow(&mut v, &ctx.policy);
    Out { value: v, insts, live: true }
}

pub fn live_state(ctx: &Ctx, _: &Value) -> Res<Out> {
    let v = crate::live::fetch(ctx.live.clone(), &ctx.deadline)?;
    Ok(passed(ctx, v))
}

/// One cached diagnostic section of one pack, as the user's own last read on this connection gave it; never a request to
/// the pack.
pub fn pack_diagnostics(ctx: &Ctx, args: &Value) -> Res<Out> {
    let address = pack_arg(args, "pack")?;
    let section = crate::diag::Section::parse(str_arg(args, "section")?).ok_or(Fail::arg("section"))?;
    let v = crate::live::fetch_request(ctx.live.clone(), &ctx.deadline, Request::Pack { address, section })?;
    Ok(passed(ctx, v))
}
