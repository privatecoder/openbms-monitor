//! `live_state`: the one request to the running app's endpoint. The app sanitizes and scopes the snapshot itself; here it
//! is checked for the protocol and app version and returned as it came.

use super::Out;
use crate::error::Res;
use crate::mcp::ctx::Ctx;
use serde_json::Value;

pub fn live_state(ctx: &Ctx, _: &Value) -> Res<Out> {
    let v = crate::live::fetch(ctx.live.clone(), &ctx.deadline)?;
    let insts = v.get("installation").and_then(Value::as_str).map(|s| vec![s.to_string()]).unwrap_or_default();
    Ok(Out { value: v, insts })
}
