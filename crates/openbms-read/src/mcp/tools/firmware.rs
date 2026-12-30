//! `firmware_state`: per place what is known of the firmware of its current board, each kind of evidence with its own
//! time and source: what the app saw it running (`firmware_seen`), the CAN protocol, the patch a parameter read was
//! taken under, a version proof, a hard stop it showed, an open bootloader record, the last flash log. Evidence of an
//! earlier or unclear board is kept apart. Logs are never taken for running firmware.

use super::Out;
use crate::catalog::{self, BuildRefs};
use crate::error::{Code, Fail, Res};
use crate::mcp::ctx::{str_arg, Ctx};
use crate::mcp::out::{self, Budget};
use crate::sanitize;
use crate::store::{self, Board, Seen};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const MAX_PLACES: usize = 16;
pub const MAX_EARLIER: usize = 4;

/// The EXT half of a stored row as the identity view gives it (D4).
fn ext_of(s: &Seen, refs: &mut BuildRefs) -> Value {
    let Some(state) = s.ext_state else { return Value::Null };
    let mut v = json!({ "state": state });
    if let Some(e) = &s.ext {
        let fmt5 = e.format == 5;
        let hit = match (e.base, &e.build_id) {
            // the one matcher of every view (the flash crate's tuple); the reported revision stays apart below
            ([Some(a), Some(b), Some(c)], Some(id)) => catalog::listed(e.format, [a, b, c], e.patch, id),
            _ => None,
        };
        let o = v.as_object_mut().expect("an object");
        o.insert("format".into(), e.format.into());
        o.insert("base_major".into(), json!(e.base[0]));
        o.insert("base_minor".into(), json!(e.base[1]));
        o.insert("base_rev".into(), json!(e.base[2]));
        o.insert("patch_major".into(), e.patch[0].into());
        o.insert("patch_minor".into(), e.patch[1].into());
        o.insert("patch_rev".into(), json!(e.patch_rev.filter(|_| fmt5)));
        o.insert("image_flags".into(), json!(e.image_flags));
        o.insert("read_caps".into(), json!(e.read_caps.filter(|_| fmt5)));
        o.insert("release".into(), json!(hit.map(|b| b.name)));
        o.insert("build_id".into(), json!(hit.map(|b| b.build_id)));
        // an unlisted build: a neutral reference of this result, never its ID
        let unlisted = hit.is_none().then(|| {
            let mut id = [0u8; 8];
            if let Some(b) = &e.build_id {
                for (i, x) in id.iter_mut().enumerate() {
                    *x = u8::from_str_radix(&b[2 * i..2 * i + 2], 16).unwrap_or(0);
                }
            }
            let info = openbms_proto::ExtInfo {
                format: e.format, base: [e.base[0].unwrap_or(0), e.base[1].unwrap_or(0), e.base[2].unwrap_or(0xFF)], patch: e.patch, patch_rev: e.patch_rev.unwrap_or(0), build_id: id,
                hard_stop: None, power_rtc: false, pack_cutoff: false, uart0: false, reserved_flags: 0, read_caps: 0,
            };
            refs.of(&info)
        });
        o.insert("build_ref".into(), json!(unlisted));
        o.insert("catalog_flags".into(), json!(hit.map(|b| b.flags)));
        o.insert("catalog_read_caps".into(), json!(hit.filter(|b| b.format == 5).map(|b| b.read_caps)));
    }
    v["t"] = out::t_opt(s.ext_at);
    v["t_ms"] = json!(s.ext_at);
    v["source"] = json!(s.ext_source);
    v
}

fn observed(s: &Seen, refs: &mut BuildRefs) -> Value {
    json!({
        "oem": s.oem.map(|(a, b)| json!({ "version": catalog::oem_text(a, b), "t": out::t_opt(s.oem_at), "t_ms": s.oem_at, "source": s.oem_source })),
        "ext": ext_of(s, refs),
    })
}

fn can_of(s: Option<&Seen>) -> Value {
    match s.filter(|s| s.can_at.is_some()) {
        Some(s) => match s.can_code.and_then(|c| catalog::can_label(c).map(|l| (c, l))) {
            Some((c, l)) => json!({ "code": c, "label": l, "t": out::t_opt(s.can_at) }),
            None => json!({ "code": null, "label": "unknown", "t": out::t_opt(s.can_at) }),
        },
        None => Value::Null,
    }
}

/// The newest of a row's two halves.
fn seen_at(s: &Seen) -> i64 {
    s.oem_at.max(s.ext_at).unwrap_or(0)
}

pub fn firmware_state(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let m = ctx.maint()?;
    let inst = ctx.resolve(&m, id)?;
    let boards = store::boards(&m.conn, &inst.id)?;
    let seen = store::firmware_seen(&m.conn, &inst.id)?;
    let proofs = store::proofs(&m.conn, &inst.id)?;
    let stops = store::hard_stops(&m.conn, &inst.id)?;
    let pending = store::pending(&m.conn, &inst.id)?;
    let shown = store::latest_per_place(&m.conn, &inst.id, &boards)?;
    let master = store::master_read(&m.conn, &inst.id)?;
    let master_board = boards.iter().find(|b| b.address == 0 && b.current).map(|b| b.id);
    let expected = store::expected_slaves(&m.conn, &inst.id, master_board)?;
    let addresses: BTreeSet<u8> = boards
        .iter()
        .map(|b| b.address)
        .chain(seen.iter().map(|s| s.address))
        .chain(proofs.iter().map(|p| p.address))
        .chain(pending.iter().map(|p| p.pack))
        .chain(stops.iter().map(|h| h.address))
        .collect();
    if addresses.len() > MAX_PLACES {
        return Err(Fail::new(Code::RangeTooLarge, 141));
    }
    let mut refs = BuildRefs::default();
    let mut places = vec![];
    let mut budget = Budget::new(2048);
    for a in addresses {
        m.deadline.check()?;
        let current: Option<&Board> = boards.iter().find(|b| b.address == a && b.current);
        let mine = |board: i64| current.is_some_and(|c| c.id == board);
        let obs = seen.iter().find(|s| s.address == a && mine(s.board));
        // the proof, a parameter read and a hard stop, each resolved to the current board by its row or String 2/alias
        let proof = proofs.iter().find(|p| p.address == a);
        let proof_board = match proof {
            Some(p) => store::board_of(&m.conn, &inst.id, Some(&p.bms_serial), current)?,
            None => "unclear",
        };
        let snap = shown.iter().map(|x| &x.0).find(|s| s.address == a);
        let snap_board = match snap {
            Some(s) => store::board_of(&m.conn, &inst.id, s.bms_serial.as_deref(), current)?,
            None => "unclear",
        };
        let read_under = match snap.filter(|_| snap_board == "current") {
            Some(s) => store::snapshot_patch(&m.conn, &inst.id, s.id)?.map(|r| (r, s.at)),
            None => None,
        };
        let log = store::last_log(&m.conn, &inst.id, a)?;
        // the last time the board's image may have changed: the recorded boundary (a flash or recovery of it began or
        // ended), and for history from before that boundary existed the newest flash or recovery log of the place, of
        // any result (an erase may have run); a read before it no longer tells what runs
        let image_at = obs.and_then(|s| s.image_at).max(log.as_ref().map(|l| l.at));
        let after_image = |t: i64| image_at.is_none_or(|i| t > i);
        // the proof a flash or recovery writes carries the boundary's own time: inclusive, as the writers count
        let proof_after_image = |t: i64| image_at.is_none_or(|i| t >= i);
        let read_now = read_under.as_ref().filter(|(_, at)| after_image(*at));
        let stop = stops.iter().find(|h| h.address == a);
        let stop_current = match stop {
            Some(h) => h.board.is_some_and(mine) || store::board_of(&m.conn, &inst.id, h.bms_serial.as_deref(), current)? == "current",
            None => false,
        };
        let pend = pending.iter().find(|p| p.pack == a);
        let pend_board = match pend.and_then(|p| p.bms_serial.as_deref()) {
            Some(s) => store::board_of(&m.conn, &inst.id, Some(s), current)?,
            None => "unclear",
        };

        let obs_ext = obs.and_then(|s| s.ext_state.map(|st| (st, s)));
        let obs_release = obs.map(|s| ext_of(s, &mut BuildRefs::default())).and_then(|v| v["release"].as_str().map(String::from));
        let proof_here = proof.filter(|p| proof_board == "current" && proof_after_image(p.at));
        // `profile.rs` precedence: what the board itself showed (a negative overrides a stored proof), then the patch a
        // read was taken under, then the proof, each only from after the last change of the image; a log never
        let (release, basis, t) = match (obs_ext, read_now, proof_here) {
            (Some(("proven", s)), _, _) => (obs_release.clone(), "observed", s.ext_at),
            (Some((_, s)), _, _) => (None, "observed", s.ext_at),
            (None, Some((r, at)), _) => (Some(r.release.to_string()), "parameter_read", Some(*at)),
            (None, None, Some(p)) => (Some(p.release.to_string()), "proof", Some(p.at)),
            _ => (None, if obs.and_then(|s| s.oem).is_some() { "observed" } else { "none" }, obs.and_then(|s| s.oem_at)),
        };
        let oem_version = obs.and_then(|s| s.oem).map(|(a, b)| catalog::oem_text(a, b));
        let mut conflicts = vec![];
        if let (Some((state, _)), Some(p)) = (obs_ext, proof_here) {
            // a negative, or another (or an unlisted) build than the proof names
            if state == "negative" || (p.release != "ext_min_1.5.4" && obs_release.as_deref() != Some(p.release)) {
                conflicts.push("observed_vs_proof");
            }
        }
        if let (Some(l), Some((_, s))) = (&log, obs_ext) {
            let rel = catalog::release(l.release.as_deref());
            let flashed_ext = rel.starts_with("EMU1101-EXT");
            if l.result.as_deref() == Some("ok") && s.ext_at.is_some_and(|t| t > l.at) && (flashed_ext != (s.ext_state == Some("proven")) || (flashed_ext && obs_release.as_deref().is_some_and(|r| r != rel))) {
                conflicts.push("flash_log_vs_observed");
            }
        }
        if let (Some((r, _)), Some((_, s))) = (read_now, obs_ext) {
            if s.ext.as_ref().is_some_and(|e| e.patch != r.patch_version) || s.ext_state == Some("negative") {
                conflicts.push("parameter_read_vs_observed");
            }
        }
        if read_under.is_some() && read_now.is_none() {
            conflicts.push("parameter_read_before_flash");
        }
        let mut earlier: Vec<&Seen> = seen.iter().filter(|s| s.address == a && !mine(s.board) && (s.oem.is_some() || s.ext_state.is_some())).collect();
        earlier.sort_by_key(|s| std::cmp::Reverse(seen_at(s)));
        let more = earlier.len() > MAX_EARLIER;
        let earlier: Vec<Value> = earlier.iter().take(MAX_EARLIER).map(|s| {
            let mut v = observed(s, &mut refs);
            v["board"] = json!(if boards.iter().any(|b| b.id == s.board) { "previous" } else { "unclear" });
            v
        }).collect();
        let place = json!({
            "address": a,
            "board": current.map(|b| json!({ "bms_serial": ctx.serial(&b.bms_serial), "first_seen_t": out::t(b.first_seen) })),
            "observed": obs.filter(|s| s.oem.is_some() || s.ext_state.is_some() || s.can_at.is_some()).map(|s| observed(s, &mut refs)),
            "can_protocol": can_of(obs),
            "parameter_read": read_under.as_ref().map(|(r, at)| json!({ "source": r.source, "role": r.role, "release": r.release, "patch_version": format!("{}.{}", r.patch_version[0], r.patch_version[1]),
                "image_flags": r.image_flags, "read_caps": r.read_caps, "t": out::t(*at), "before_image_change": !after_image(*at) })),
            "image_changed_t": out::t_opt(image_at),
            "parameter_read_board": snap.map(|_| snap_board),
            "proof": proof.map(|p| json!({ "release": p.release, "source": p.source, "t": out::t(p.at), "board": proof_board, "before_image_change": !proof_after_image(p.at) })),
            "hard_stop_seen": stop.filter(|_| stop_current).map(|h| json!({ "t": out::t(h.at) })),
            "bootloader_pending": pend.map(|p| json!({ "release": p.release, "since_t": out::t(p.since), "board": pend_board })),
            "flash_logs": log.as_ref().map(|l| json!({ "last_release": catalog::release(l.release.as_deref()), "last_result": catalog::known(l.result.as_deref(), catalog::LOG_RESULTS), "t": out::t(l.at) })),
            "summary": { "release": release, "oem_version": oem_version, "basis": basis, "t": out::t_opt(t) },
            "conflicts": conflicts,
            "earlier_boards": earlier,
            "earlier_boards_more": more,
        });
        if !budget.take(&place) {
            return Err(Fail::new(Code::RangeTooLarge, 142));
        }
        places.push(place);
    }
    let master = master.map(|r| {
        json!({ "kind": r.kind, "release": r.release, "marker": r.marker, "marker_retained": r.marker_retained, "slaves": r.slaves, "polling": r.polling, "t": out::t(r.at),
            "expected_slaves": expected })
    });
    Ok(Out::of(
        json!({ "installation": inst.id, "label": sanitize::installation_label(inst.n), "places": places, "master": master, "help_id": "topic.firmwareProfile",
            "note": "observed = what this computer saw the board report; a flash log is never taken for running firmware; Group0 bits 3..7 depend on the firmware" }),
        vec![inst.id],
    ))
}
