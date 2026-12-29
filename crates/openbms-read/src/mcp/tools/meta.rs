//! Compiled-in knowledge: the data guide, help pages, cell datasheets.

use super::Out;
use crate::cells;
use crate::error::{Code, Fail, Res};
use crate::mcp::ctx::{opt_str, str_arg, Ctx};
use serde_json::{json, Value};

pub const GUIDE: &str = include_str!("../guide.md");

pub fn guide(_: &Ctx, _: &Value) -> Res<Out> {
    Ok(Out::new(json!({ "guide": GUIDE })))
}

pub fn help_topic(_: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "id")?;
    let lang = crate::catalog::lang(opt_str(args, "lang")?);
    let page = crate::catalog::page(lang, id).ok_or(Fail::new(Code::NotFound, 70))?;
    Ok(Out::new(json!({ "id": id, "lang": lang, "page": page })))
}

/// Bundled models (catalog strings) and user models (numbers only, `User model <n>`); under a restricted scope only the
/// user models a granted installation's cell types refer to.
pub fn cell_datasheet(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = opt_str(args, "id")?;
    let query = opt_str(args, "query")?.map(str::to_lowercase);
    let user = cells::user(ctx.root.as_ref());
    let referenced: Option<Vec<String>> = if ctx.policy.scope.restricted() {
        let m = ctx.maint()?;
        let mut ids = vec![];
        for inst in ctx.in_scope(&m)? {
            ids.extend(crate::store::cell_types(&m.conn, &inst.id)?.into_iter().map(|c| c.1));
        }
        Some(ids)
    } else {
        None
    };
    let mut out = vec![];
    for c in cells::bundled() {
        let cid = c["id"].as_str().unwrap_or_default();
        let text = format!("{} {} {} {}", cid, c["manufacturer"].as_str().unwrap_or(""), c["model"].as_str().unwrap_or(""), c["variant"].as_str().unwrap_or("")).to_lowercase();
        if id.is_some_and(|i| i != cid) || query.as_ref().is_some_and(|q| !text.contains(q.as_str())) {
            continue;
        }
        let mut s = cells::sheet(&c);
        for k in ["manufacturer", "model", "variant", "chemistry", "form_factor"] {
            s[k] = c[k].clone();
        }
        s["id"] = json!(cid);
        s["source"] = json!("bundled");
        out.push(s);
    }
    let mut users = vec![];
    for (i, c) in user.iter().enumerate() {
        let label = crate::sanitize::user_model_label(i + 1);
        let raw_id = c["id"].as_str().unwrap_or_default();
        if referenced.as_ref().is_some_and(|r| !r.iter().any(|x| x == raw_id)) {
            continue;
        }
        if id.is_some_and(|x| x != label) || query.as_ref().is_some_and(|q| !label.to_lowercase().contains(q.as_str())) {
            continue;
        }
        let mut s = cells::sheet(c);
        s["id"] = json!(label);
        s["source"] = json!("user");
        users.push(s);
    }
    // the user's own first: they are what the installations use
    users.extend(out);
    let mut out = users;
    let total = out.len();
    out.truncate(20);
    Ok(Out::new(json!({ "models": out, "total": total, "truncated": total > 20 })))
}
