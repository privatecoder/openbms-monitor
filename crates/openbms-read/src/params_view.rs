//! The decoded projection of a 169-byte parameter block, as `parameter_snapshot` shows a stored one and the feed's
//! `parameters` section shows the add-on's: the values P0..P86 with units and raw, the function switches by group and
//! bit (Group0 bits 3..7 raw, marked firmware dependent). The device name (bytes 159..168) is never part of it.

use openbms_proto::params::Parameter;
use serde_json::{json, Value};

/// The block without its device name: what may leave the app.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub parameters: Vec<Parameter>,
    pub switches: [u8; 8],
}

impl View {
    pub fn of(p: &openbms_proto::Parameters) -> View {
        View { parameters: p.parameters.clone(), switches: p.function_switches }
    }
}

/// The values with units and raw; with `before`, its value and whether the raw one changed.
pub fn parameters(v: &View, before: Option<&View>) -> Vec<Value> {
    v.parameters
        .iter()
        .map(|x| {
            let mut j = json!({ "key": x.key, "value": crate::mcp::out::f(Some(x.value), 4), "unit": x.unit, "raw": x.raw });
            if let Some(b) = before.and_then(|q| q.parameters.get(x.index)) {
                j["before"] = crate::mcp::out::f(Some(b.value), 4);
                j["changed"] = json!(b.raw != x.raw);
            }
            j
        })
        .collect()
}

/// Every switch bit by group and bit with its name and help (Group0 bits 3..7: firmware dependent, no name); with
/// `before`, its state and whether it changed.
pub fn switches(v: &View, before: Option<&View>) -> Vec<Value> {
    let mut out = vec![];
    for g in 0..8 {
        for b in 0..8 {
            let state = v.switches[g] >> b & 1 == 1;
            let help_id = format!("switch.{g}.{b}");
            let mut j = json!({ "group": g, "bit": b, "state": state });
            if g == 0 && b >= 3 {
                j["meaning"] = json!("firmware_dependent");
                j["help_id"] = json!("topic.switches");
            } else if let Some(t) = crate::catalog::title("en", &help_id) {
                j["name"] = json!(t);
                j["help_id"] = json!(help_id);
            } else {
                j["name"] = Value::Null;
            }
            if let Some(q) = before {
                let was = q.switches[g] >> b & 1 == 1;
                j["before"] = json!(was);
                j["changed"] = json!(was != state);
            }
            out.push(j);
        }
    }
    out
}

/// The note every decoded block carries.
pub const NOTE: &str = "Group0 bits 3..7 depend on the firmware the block was read under; no name is given for them.";
