//! The browser simulator's backend facts (`app/src/sim/`, design `docs/superpowers/specs/2026-12-29-simulated-test-environment.md`):
//! the builds, image classifications, identity views, pure rules, error strings and waits as this backend has them,
//! written to `app/src/generated/sim.vectors.json`. The simulator looks these up or checks its mirrors against them, so
//! a change here fails its tests instead of drifting. A change of the backend fails `sim_vectors_are_current` until the
//! file is written again: `UPDATE_SIM=1 cargo test -p openbms-monitor sim_vectors_are_current`.

use crate::firmware::{self, sim_rules};
use crate::flash_check::{self, Charge, Side};
use crate::maint::{self, MaintError};
use crate::maint_store::{Board, Pending};
use crate::marker::{self, Found};
use crate::profile::{self, Profile};
use openbms_flash::known::{self, ImageKind, PatchBuild};
use openbms_flash::maint::dialog::{PackAnswer, Probe};
use openbms_flash::maint::policy::{Master, PackFinding};
use openbms_flash::session::{PackState, Progress};
use openbms_flash::{Error as FlashError, Lang};
use openbms_proto::{ExtInfo, MaintState, Parameters, SerialValue};
use openbms_transport::Bus;
use serde_json::{json, Value};

const OFF: u32 = 0xFFFF_FFFF;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

/// The 64/03 INFO a listed build answers (as `PatchBuild::info` builds it).
fn identity_bytes(b: &PatchBuild) -> Vec<u8> {
    let ext = b.ext_format == 5;
    let mut v = if ext { b"EXT".to_vec() } else { b"MNT".to_vec() };
    v.push(b.ext_format);
    v.extend_from_slice(&b.base);
    v.extend_from_slice(&b.patch);
    if ext {
        v.push(b.patch_rev);
    }
    v.extend(unhex(b.build_id));
    v.push(b.flags);
    if ext {
        v.extend_from_slice(&b.read_caps.to_be_bytes());
    }
    v
}

/// The simulator's firmware id of a listed build: `ext-full-1.6.8`, `ext-light-1.5.4`, TEMP(maint-1.6): `maint-1.6`.
fn build_id_of(b: &PatchBuild) -> String {
    if b.ext_format == 3 {
        return "maint-1.6".into();
    }
    let v = b.name.trim_start_matches("EMU1101-EXT ").to_lowercase().replace(' ', "-");
    format!("ext-{v}")
}

/// A synthetic image size for the listed builds and releases (the real files are not in the repository).
const SYN_BYTES: usize = 58_008;
fn blocks_of(bytes: usize) -> usize {
    (256 + bytes + 4).div_ceil(256)
}

/// A structurally valid `.ehex` (header for `device`, `len` bytes of code filled from `seed`), as the flash tests build them.
fn ehex_file(device: &str, len: usize, seed: u8) -> Vec<u8> {
    fn record(kind: u8, addr: u16, data: &[u8], header: bool) -> String {
        let mut b = vec![data.len() as u8, (addr >> 8) as u8, addr as u8, kind];
        b.extend_from_slice(data);
        let sum = if header { 0xaa } else { 0u8.wrapping_sub(b.iter().fold(0u8, |s, x| s.wrapping_add(*x))) };
        b.push(sum);
        format!(":{}", hex(&b))
    }
    let mut lines = Vec::new();
    for text in ["SWM181RCT6_64_M0", device, "RS485Y19200N9600"] {
        let mut t = text.as_bytes().to_vec();
        t.resize(16, 0);
        lines.push(record(0, 0, &t, true));
    }
    for _ in 3..16 {
        lines.push(record(0, 0, &[0x55; 16], true));
    }
    let mut code: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect();
    code[0..4].copy_from_slice(&0x2000_1000u32.to_le_bytes());
    code[4..8].copy_from_slice(&0x0000_00c1u32.to_le_bytes());
    for (i, chunk) in code.chunks(16).enumerate() {
        lines.push(record(0, (i * 16) as u16, chunk, false));
    }
    lines.push(record(5, 0, &[0, 0, 0, 0xc1], false));
    lines.push(record(1, 0, &[], false));
    lines.join("\n").into_bytes()
}

fn result_json<T: serde::Serialize>(r: Result<T, (String, String)>) -> Value {
    match r {
        Ok(v) => json!({ "ok": v }),
        Err((de, en)) => json!({ "error": { "de": de, "en": en } }),
    }
}

/// Every simulated image file, as `firmware_check_image` classifies it without and with „Eigene Firmware zulassen“.
fn images(dir: &std::path::Path) -> (Value, Vec<(String, Option<firmware::ImageInfo>)>) {
    let mut out = serde_json::Map::new();
    let mut infos = Vec::new();
    let by_hash = |name: &str, sha: &str| {
        let one = |custom: bool| {
            let blocks = blocks_of(SYN_BYTES);
            firmware::image_info_of(sha, "EMU1101_10D_HW16", SYN_BYTES, blocks, custom).map_err(|e| (firmware::flash_error(&e), firmware::flash_error(&e)))
        };
        (format!("{name}.ehex"), one(false), one(true))
    };
    let mut listed: Vec<_> = known::RELEASES.iter().map(|r| by_hash(r.name, r.code_sha256)).collect();
    listed.extend(known::PATCH_BUILDS.iter().map(|b| by_hash(b.name, b.code_sha256)));
    for (file, strict, custom) in listed {
        infos.push((file.clone(), custom.clone().ok()));
        out.insert(file, json!({ "strict": result_json(strict), "custom": result_json(custom) }));
    }
    // files the simulator offers that go through the real file checks
    let files: [(&str, Vec<u8>); 5] = [
        ("unknown-oem-16.06.14.ehex", ehex_file("EMU1101_10D_HW16", 57_600, 7)),
        ("custom-ext-dev.ehex", ehex_file("EMU1101_10D_HW16", 57_600, 91)),
        ("broken.ehex", b"this is not an image\n".to_vec()),
        ("wrong-device.ehex", ehex_file("EMU1101_10C_HW15", 1_024, 3)),
        ("notes.txt", b"not an image\n".to_vec()),
    ];
    for (name, bytes) in files {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let p = path.to_str().unwrap();
        let one = |custom: bool| match (firmware::read_image(p, custom, Lang::De), firmware::read_image(p, custom, Lang::En)) {
            (Ok((_, i)), _) => Ok(i),
            // the path is the local temp file: only the file checks' own texts are kept
            (Err(de), Err(en)) => Err((de.replace(p, name), en.replace(p, name))),
            (Err(_), Ok(_)) => unreachable!(),
        };
        let (strict, custom) = (one(false), one(true));
        infos.push((name.to_string(), custom.clone().ok()));
        out.insert(name.into(), json!({ "strict": result_json(strict), "custom": result_json(custom) }));
    }
    (Value::Object(out), infos)
}

/// The identity fixtures: every listed build, an unlisted build, one below the minimum, another format, none.
/// One identity fixture: its id, the INFO bytes (None: no identity), what the CAN socket and RS485-1/2 read of it.
type Fixture = (String, Option<Vec<u8>>, Option<Probe>, PackAnswer);

fn fixtures() -> Vec<Fixture> {
    let mut v: Vec<_> = known::PATCH_BUILDS.iter().map(|b| {
        let bytes = identity_bytes(b);
        let info = ExtInfo::parse(&bytes).unwrap();
        (build_id_of(b), Some(bytes), Some(Probe::Info(info)), PackAnswer::Info(info))
    }).collect();
    let full168 = known::PATCH_BUILDS.iter().find(|b| b.name == "EMU1101-EXT Full 1.6.8").unwrap();
    let mut unlisted = identity_bytes(full168);
    unlisted[10..18].copy_from_slice(&unhex("0123456789abcdef"));
    // Full 1.6.3: below the lowest supported patch (`EXT_MIN` / `ExtInfo::supported`)
    let old = unhex("4558540510060D0106031111111111111111FE000F");
    for (id, bytes) in [("ext-unlisted", unlisted), ("ext-old", old)] {
        let info = ExtInfo::parse(&bytes).unwrap();
        v.push((id.into(), Some(bytes), Some(Probe::Info(info)), PackAnswer::Info(info)));
    }
    // EXT format 06: an identity the app does not decode
    v.push(("ext-other-format".into(), Some(unhex("455854061006")), Some(Probe::OtherPatch), PackAnswer::OtherIdentity));
    // an original: RTN 04 on the CAN socket; on RS485-1/2 an error RTN says nothing
    v.push(("none".into(), None, Some(Probe::No0x64), PackAnswer::Undecided));
    v.push(("silent".into(), None, Some(Probe::Failed), PackAnswer::Undecided));
    v
}

fn state(marker_word: u32, slaves: u8) -> Option<MaintState> {
    Some(MaintState { marker_word, effective_slaves: slaves })
}

fn identities() -> Value {
    let mut out = serde_json::Map::new();
    for (id, bytes, probe, answer) in fixtures() {
        let base = Master::of(probe);
        let profile = |m: Master, group0: Option<u8>| Profile { endpoint: "tcp:192.0.2.10:4196".into(), bus: Bus::CanSocketBus, master: m, group0, gates_stale: false, at: 0 };
        let gates: serde_json::Map<String, Value> = [0u8, 1, 4, 5, 8, 9, 12, 13].iter()
            .map(|g| (g.to_string(), json!(profile::view(0, &profile(base, Some(*g))).gates))).collect();
        let off = base.with_state(state(OFF, 3));
        let on = base.with_state(state(0, 0));
        // RS485-1/2: the state where the build shows it there (its own `02`), marker off and slaves 0 on a slave
        let (kind, info) = marker::rs485_kind(answer);
        let pack_state = if kind == "patched" { state(OFF, 0) } else { None };
        let pack = Found { kind, info, state: pack_state, trusted: kind == "patched", master: Master::of(info.map(Probe::Info)).with_state(pack_state) };
        let pack_on = Found { state: (kind == "patched").then_some(MaintState { marker_word: 0, effective_slaves: 0 }), ..pack };
        let caps = match base {
            Master::Patched { patch, .. } => json!(profile::caps_of_info(patch.caps, &patch.info)),
            _ => Value::Null,
        };
        let ext = match answer {
            PackAnswer::Info(i) => json!({ "version": i.version(), "build_id": i.build_id_hex(), "flags": i.image_flags(), "read_caps": i.read_caps, "uart0": i.uart0, "supported": i.supported(), "base": i.base_text(), "patch": i.patch }),
            _ => Value::Null,
        };
        out.insert(id, json!({
            "hex": bytes.as_deref().map(hex),
            "info": ext,
            "master": maint::master_view(&off),
            "master_marker_on": maint::master_view(&on),
            "master_unread": maint::master_view(&base),
            "profile": profile::view(0, &profile(off, base.caps().map(|_| 0x05))),
            "probe": profile::probe_view(0, 0, &PackFinding::of(answer)),
            "marker_can": marker::view(0, 0, true, &marker::of_master(&off)),
            "marker_can_on": marker::view(0, 0, true, &marker::of_master(&on)),
            "marker_pack": marker::view(0, 0, false, &pack),
            "marker_pack_on": marker::view(0, 0, false, &pack_on),
            "caps": caps,
            "gates": gates,
        }));
    }
    Value::Object(out)
}

fn builds() -> Value {
    let releases: Vec<_> = known::RELEASES.iter().map(|r| json!({ "name": r.name, "code_sha256": r.code_sha256, "file": format!("{}.ehex", r.name) })).collect();
    let patch: Vec<_> = known::PATCH_BUILDS.iter().map(|b| {
        let i = b.info();
        json!({
            "id": build_id_of(b), "name": b.name, "file": format!("{}.ehex", b.name), "base": i.base_text(), "patch": b.patch, "revision": b.patch_rev,
            "format": b.ext_format, "flags": b.flags, "read_caps": b.read_caps, "build_id": b.build_id, "code_sha256": b.code_sha256,
            "ehex_sha256": b.ehex_sha256, "power_rtc": b.power_rtc(), "pack_cutoff": b.pack_cutoff(), "positive": i.positive(),
            "uart0": i.uart0, "identity_hex": hex(&identity_bytes(b)),
        })
    }).collect();
    json!({ "releases": releases, "patch": patch, "min_patch": known::MIN_PATCH })
}

fn rule(args: &[&str], cases: Vec<(Value, Value)>) -> Value {
    json!({ "args": args, "cases": cases.into_iter().map(|(i, o)| json!({ "in": i, "out": o })).collect::<Vec<_>>() })
}

fn err_json(e: MaintError) -> Value {
    json!(serde_json::to_string(&e).unwrap())
}

fn kind_name(k: ImageKind) -> &'static str {
    match k {
        ImageKind::Original => "original",
        ImageKind::Maintenance => "maintenance",
        ImageKind::Custom => "custom",
    }
}

const KINDS: [ImageKind; 3] = [ImageKind::Original, ImageKind::Maintenance, ImageKind::Custom];

/// A synthetic 0x47 INFO (as `flash_check`'s tests): P10 as given, the switches as given.
fn params(p10: u16, switches: [u8; 8]) -> Parameters {
    let mut b = vec![0, 0x3C];
    for i in 0..60u16 {
        b.extend(if i == 10 { p10 } else { 1000 + i }.to_be_bytes());
    }
    b.push(0x1B);
    b.extend(60..87u8);
    b.push(0x08);
    b.extend(switches);
    b.extend(b"SYN-TEST  ");
    Parameters::parse(&b).unwrap()
}

fn progress(name: Option<&str>) -> Option<Progress> {
    name.map(|n| match n {
        "preflight" => Progress::Preflight,
        "bootloader" => Progress::Bootloader,
        "erase" => Progress::Erase,
        "block" => Progress::Block { index: 3, total: 228 },
        "finalize" => Progress::Finalize,
        "app_restart" => Progress::AppRestart,
        _ => Progress::PostCheck,
    })
}

fn rules(infos: &[(String, Option<firmware::ImageInfo>)]) -> Value {
    let mut r = serde_json::Map::new();
    let typed = ["FLASH 2", " FLASH 2 ", "flash 2", "FLASH 02", "FLASH  2", "FLASH CUSTOM 2", "FLASH 0", "FLASH CUSTOM 0", "FLASH 15", "FLASH CUSTOM 15", "", "FLASH 2 PACKS"];
    let mut cases = vec![];
    for a in [0u8, 2, 15] {
        for custom in [false, true] {
            for t in typed {
                cases.push((json!([a, custom, t]), json!(firmware::confirmation_ok(a, custom, t))));
            }
        }
    }
    r.insert("confirmation_ok".into(), rule(&["address", "custom", "typed"], cases));

    let typed = ["FLASH 3 PACKS", "FLASH 3 packs", " FLASH 3 PACKS ", "FLASH CUSTOM 3 PACKS", "FLASH 2 PACKS", "FLASH 3", "FLASH 03 PACKS", "FLASH 16 PACKS", "FLASH CUSTOM 16 PACKS"];
    let mut cases = vec![];
    for n in [2usize, 3, 16] {
        for custom in [false, true] {
            for t in typed {
                cases.push((json!([n, custom, t]), json!(firmware::series_confirmation_ok(n, custom, t))));
            }
        }
    }
    r.insert("series_confirmation_ok".into(), rule(&["count", "custom", "typed"], cases));
    let mut cases = vec![];
    for n in [2usize, 3, 16] {
        for custom in [false, true] {
            cases.push((json!([n, custom]), json!(firmware::series_phrase(n, custom))));
        }
    }
    r.insert("series_phrase".into(), rule(&["count", "custom"], cases));

    let mut cases = vec![];
    for custom in [false, true] {
        for t in ["RECOVER", " RECOVER ", "recover", "RECOVER CUSTOM", "RECOVER 0", "FLASH 0"] {
            cases.push((json!([custom, t]), json!(firmware::recovery_confirmation_ok(custom, t))));
        }
    }
    r.insert("recovery_confirmation_ok".into(), rule(&["custom", "typed"], cases));

    let lists: [&[u8]; 9] = [&[0, 1, 2, 3], &[3, 1, 0, 2], &[2, 1], &[0], &[], &[1, 1, 2], &[0, 16], &[15, 0, 7], &[5, 4]];
    r.insert("series_order".into(), rule(&["addresses"], lists.iter().map(|l| (json!([l]), json!(firmware::series_order(l)))).collect()));

    // image_answered: kind, the listed build (id, answers 64/03 on RS485-1/2), what answered after (a fixture id), other
    let fx = fixtures();
    let info_of = |id: &str| fx.iter().find(|f| f.0 == id).and_then(|f| match f.3 { PackAnswer::Info(i) => Some(i), _ => None });
    let afters = ["ext-full-1.6.8", "ext-full-1.6.7", "ext-light-1.5.4", "maint-1.6", "ext-unlisted"];
    let mut cases = vec![];
    for kind in ["original", "maintenance", "custom"] {
        let builds: Vec<Option<(&str, bool)>> = vec![None, Some(("dfec541bb319d039", true)), Some(("be2ecc75", false))];
        for build in &builds {
            for after in afters.iter().map(Some).chain([None]) {
                for other in [false, true] {
                    let a = after.and_then(|id| info_of(id));
                    cases.push((json!([kind, build.map(|(b, u)| json!([b, u])), after, other]), json!(firmware::image_answered(kind, *build, a.as_ref(), other))));
                }
            }
        }
    }
    r.insert("image_answered".into(), rule(&["kind", "build", "after_identity", "other"], cases));

    // version_fits / image_result / series_clean / log_result over the images that classify with custom allowed
    let usable: Vec<_> = infos.iter().filter_map(|(f, i)| i.as_ref().map(|i| (f.as_str(), i))).collect();
    let reports = ["16.06", "16.07", "16.05", "15.06"];
    let mut cases = vec![];
    for (file, info) in &usable {
        for rep in reports {
            cases.push((json!([rep, file]), json!(sim_rules::version_fits(rep, info))));
        }
    }
    r.insert("version_fits".into(), rule(&["reported", "image"], cases));

    let found_of = |id: Option<&str>, kind: &'static str| {
        let info = id.and_then(info_of);
        Found { kind, info, state: None, trusted: false, master: Master::No0x64 }
    };
    let mut cases = vec![];
    for (file, info) in &usable {
        for rep in [Some("16.06"), Some("16.07"), None] {
            for (after, kind) in [(Some("ext-full-1.6.8"), "patched"), (Some("ext-light-1.5.7"), "patched"), (Some("maint-1.6"), "no-uart0"), (Some("ext-unlisted"), "patched"), (None, "unknown"), (None, "unknown-patch")] {
                let (key, mismatch) = sim_rules::image_result(info, rep, &found_of(after, kind));
                cases.push((json!([file, rep, after, kind]), json!({ "result": key, "mismatch": mismatch })));
            }
        }
    }
    r.insert("image_result".into(), rule(&["image", "reported", "after_identity", "found_kind"], cases));

    let mut cases = vec![];
    for (file, info) in usable.iter().filter(|(f, _)| ["16.06.13.ehex", "16.06.05 SP80.ehex", "EMU1101-EXT Full 1.6.8.ehex", "16.06.13 MAINT 1.6.ehex", "custom-ext-dev.ehex"].contains(f)) {
        for (ok, pending) in [(true, false), (false, false), (true, true)] {
            for verdict in [Some("same"), Some("differs"), Some("incomplete"), None] {
                for after in [Some("16.06"), Some("16.07"), None] {
                    cases.push((json!([ok, pending, verdict, after, file]), json!(firmware::series_clean(ok, pending, verdict, after, info))));
                }
            }
        }
    }
    r.insert("series_clean".into(), rule(&["ok", "pending", "verdict", "after_version", "image"], cases));

    let mut cases = vec![];
    for (file, info) in usable.iter().filter(|(f, _)| ["16.06.13.ehex", "EMU1101-EXT Full 1.6.8.ehex", "custom-ext-dev.ehex"].contains(f)) {
        for (ok, pending) in [(true, false), (false, false), (false, true)] {
            for evidence_error in [None, Some("disk full")] {
                for proof in ["none", "stored", "failed", "absent"] {
                    for mismatch in [None, Some("EMU1101-EXT Full 1.6.7 (f445666c205184a8)")] {
                        for recovery in [false, true] {
                            for verdict in [Some("same"), Some("differs"), Some("incomplete"), None] {
                                for after in [Some("16.06"), Some("16.07"), None] {
                                    // a smaller grid: the rarer inputs only on a run that finished with a stored proof
                                    let rare = evidence_error.is_some() || mismatch.is_some() || recovery;
                                    if (rare && !(ok && proof == "stored" && verdict == Some("same"))) || (!ok && (proof != "none" || verdict.is_some() || after.is_some())) {
                                        continue;
                                    }
                                    let out = sim_rules::log_result(ok, pending, evidence_error, proof, mismatch, recovery, verdict, after, info);
                                    cases.push((json!([ok, pending, evidence_error, proof, mismatch, recovery, verdict, after, file]), json!(out)));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    r.insert("log_result".into(), rule(&["ok", "pending", "evidence_error", "proof", "mismatch", "recovery", "verdict", "after_version", "image"], cases));

    // master_marker_check: address, image kind, the fresh master (fixture id + marker "off"|"on"|null, or null: no read), last on
    let masters: Vec<(Value, Option<Master>)> = {
        let mut v = vec![(Value::Null, None)];
        for id in ["ext-full-1.6.8", "ext-light-1.5.4", "maint-1.6", "ext-old", "ext-other-format", "none", "silent"] {
            let f = fx.iter().find(|f| f.0 == id).unwrap();
            let m = Master::of(f.2);
            v.push((json!([id, Value::Null]), Some(m)));
            if m.caps().is_some() {
                v.push((json!([id, "off"]), Some(m.with_state(state(OFF, 3)))));
                v.push((json!([id, "on"]), Some(m.with_state(state(0, 0)))));
                v.push((json!([id, "foreign"]), Some(m.with_state(state(0x1234, 3)))));
            }
        }
        v
    };
    let mut cases = vec![];
    for a in [0u8, 2] {
        for k in KINDS {
            for (mj, m) in &masters {
                for last_on in [false, true] {
                    let out = match firmware::master_marker_check(a, k, m.as_ref(), last_on) {
                        Ok(v) => json!({ "ok": v }),
                        Err(e) => json!({ "err": e }),
                    };
                    cases.push((json!([a, kind_name(k), mj, last_on]), out));
                }
            }
        }
    }
    r.insert("master_marker_check".into(), rule(&["address", "image_kind", "fresh", "last_on"], cases));

    let mut cases = vec![];
    for m in ["checked", "unchecked", "released", "latent"] {
        for last_on in [false, true] {
            for k in KINDS {
                let out = match firmware::u0_marker(m, last_on, k) {
                    Ok(v) => json!({ "ok": v }),
                    Err(e) => json!({ "err": e }),
                };
                cases.push((json!([m, last_on, kind_name(k)]), out));
            }
        }
    }
    r.insert("u0_marker".into(), rule(&["marker", "last_on", "image_kind"], cases));

    // marker_step: the found board (trusted, marker), the image kind, what the clear returns
    let mut cases = vec![];
    for trusted in [false, true] {
        for marker in [None, Some(OFF), Some(0u32), Some(0x1234)] {
            for k in KINDS {
                for clear in [json!({ "ok": 0 }), json!({ "ok": 2 }), json!({ "ok": null }), json!({ "err": "timeout" })] {
                    let f = Found { kind: if trusted { "patched" } else { "unknown" }, info: None, state: marker.map(|w| MaintState { marker_word: w, effective_slaves: 0 }), trusted, master: Master::No0x64 };
                    let c = clear.clone();
                    let out = match crate::bench::marker_step(&f, k, move || match c.get("ok") {
                        Some(v) => Ok(v.as_u64().map(|n| n as u8)),
                        None => Err("timeout".to_string()),
                    }) {
                        Ok(v) => json!({ "ok": v }),
                        Err(e) => json!({ "err": serde_json::to_string(&e).unwrap() }),
                    };
                    let mj = marker.map(|w| maint::marker_name(openbms_proto::MarkerWord::from_raw(w)));
                    cases.push((json!([trusted, mj, kind_name(k), clear]), out));
                }
            }
        }
    }
    r.insert("marker_step".into(), rule(&["trusted", "marker", "image_kind", "clear"], cases));

    let mut cases = vec![];
    for e in [None, Some("SIM-BMS-0001")] {
        for rd in [None, Some("SIM-BMS-0001"), Some("SIM-BMS-0002")] {
            let out = match crate::bench::chosen_board(e, rd) { Ok(()) => Value::Null, Err(x) => err_json(x) };
            cases.push((json!([e, rd]), out));
        }
    }
    r.insert("chosen_board".into(), rule(&["expected", "read"], cases));

    let rec = |pack: u8, endpoint: &str, serial: Option<&str>| Pending { id: 1, endpoint: endpoint.into(), pack, release: "16.06.13".into(), since: 0, bms_serial: serial.map(String::from) };
    let key = "serial:/dev/cu.sim-rs485";
    let other = "tcp:192.0.2.11:4196";
    let sets: Vec<(Value, Vec<Pending>)> = vec![
        (json!([]), vec![]),
        (json!([[2, key, "SIM-BMS-0003"]]), vec![rec(2, key, Some("SIM-BMS-0003"))]),
        (json!([[2, key, null]]), vec![rec(2, key, None)]),
        (json!([[2, other, "SIM-BMS-0003"]]), vec![rec(2, other, Some("SIM-BMS-0003"))]),
        (json!([[255, key, null]]), vec![rec(255, key, None)]),
    ];
    let mut pr = vec![];
    let mut ps = vec![];
    let mut sp = vec![];
    for (pj, p) in &sets {
        for a in [0u8, 2] {
            let out = match maint::pending_refusal(p, key, a) { Ok(()) => Value::Null, Err(e) => err_json(e) };
            pr.push((json!([pj, key, a]), out));
            for rd in [None, Some("SIM-BMS-0003"), Some("SIM-BMS-0004")] {
                let out = match maint::pending_same_board(p, key, a, rd) { Ok(()) => Value::Null, Err(e) => err_json(e) };
                ps.push((json!([pj, key, a, rd]), out));
            }
        }
        let out = match firmware::series_pending_refusal(p) { Ok(()) => Value::Null, Err(e) => err_json(e) };
        sp.push((json!([pj]), out));
    }
    r.insert("pending_refusal".into(), rule(&["pending [pack, endpoint, bms_serial]", "key", "address"], pr));
    r.insert("pending_same_board".into(), rule(&["pending [pack, endpoint, bms_serial]", "key", "address", "read"], ps));
    r.insert("series_pending_refusal".into(), rule(&["pending [pack, endpoint, bms_serial]"], sp));

    let stages = [None, Some("preflight"), Some("bootloader"), Some("erase"), Some("block"), Some("finalize"), Some("app_restart"), Some("post_check")];
    let mut cases = vec![];
    for ok in [true, false] {
        for st in stages {
            for answers in [false, true] {
                let out = match maint::after_flash(ok, progress(st), || answers) {
                    maint::AfterFlash::Clear(how) => json!({ "clear": how }),
                    maint::AfterFlash::Keep => json!("keep"),
                };
                cases.push((json!([ok, st, answers]), out));
            }
        }
    }
    r.insert("after_flash".into(), rule(&["ok", "last_stage", "answers"], cases));
    r.insert("written".into(), rule(&["last_stage"], stages.iter().map(|s| (json!([s]), json!(firmware::written(progress(*s))))).collect()));
    let mut cases = vec![];
    for answers in [false, true] {
        for stored in [None, Some("SIM-BMS-0001")] {
            for rd in [None, Some("SIM-BMS-0001"), Some("SIM-BMS-0002")] {
                cases.push((json!([answers, stored, rd]), json!(maint::answered_same(answers, stored, || rd.map(String::from)))));
            }
        }
    }
    r.insert("answered_same".into(), rule(&["answers", "stored", "read"], cases));

    let ser = |s: &[(u8, Option<&str>)]| s.iter().map(|(a, v)| (*a, v.map(String::from))).collect::<Vec<_>>();
    type SerialCase<'a> = (Vec<u8>, Vec<(u8, Option<&'a str>)>, Vec<u8>);
    let cases_in: Vec<SerialCase> = vec![
        (vec![0, 1, 2, 3], vec![(0, Some("SIM-BMS-0001")), (1, None), (2, Some("SIM-BMS-0003")), (3, Some("SIM-BMS-0003"))], vec![]),
        (vec![0, 1, 2], vec![(0, Some("SIM-BMS-0001")), (1, Some("SIM-BMS-0002"))], vec![]),
        (vec![0, 1, 2], vec![(0, Some("SIM-BMS-0001")), (1, Some("SIM-BMS-0002")), (2, Some("SIM-BMS-0003"))], vec![2]),
        (vec![], vec![], vec![]),
    ];
    r.insert("serial_states".into(), rule(&["found", "read [address, serial]", "unread"], cases_in.iter().map(|(f, rd, u)| {
        (json!([f, rd, u]), json!(maint::serial_states(f, &ser(rd), u)))
    }).collect()));

    // flash_check::compare: serial, P10 raw, Group0 and the charge of each side (null: not read)
    let ch = |soc: f64, full: f64, cycles: u16| Some(Charge { soc, remaining_ah: soc * full / 100.0, full_ah: full, cycles });
    type SideIn = (Option<&'static str>, Option<u16>, u8, Option<Charge>);
    let pairs: Vec<(SideIn, SideIn)> = vec![
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(79.1, 280.0, 7)), (Some("SIM-BMS-0001"), Some(3500), 0x18, ch(78.0, 280.0, 7))),
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(79.1, 280.0, 7)), (Some("SIM-BMS-0001"), Some(3500), 0x18, ch(26.8, 280.0, 7))),
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(50.0, 280.0, 7)), (Some("SIM-BMS-0001"), Some(3400), 0x38, ch(50.0, 280.0, 7))),
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(50.0, 280.0, 7)), (Some("SIM-BMS-0002"), Some(3500), 0x18, ch(50.0, 280.0, 7))),
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(50.0, 280.0, 7)), (None, None, 0x18, None)),
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(50.0, 280.0, 7)), (Some("SIM-BMS-0001"), Some(3500), 0x18, None)),
        ((Some("SIM-BMS-0001"), Some(3500), 0x18, ch(50.0, 280.0, 7)), (Some("SIM-BMS-0001"), Some(3500), 0x18, ch(50.0, 270.0, 8))),
    ];
    let side = |s: &SideIn| -> (Side, PackState) {
        let st = PackState { parameters: s.1.map(|p| params(p, [s.2, 0, 0, 0, 0, 0, 0, 0])), telemetry: None };
        (Side { serial: s.0.map(String::from), build: None, positive: None, switches: s.1.map(|_| [s.2, 0, 0, 0, 0, 0, 0, 0]), charge: s.3.clone() }, st)
    };
    let sj = |s: &SideIn| json!({ "serial": s.0, "p10": s.1, "group0": s.2, "charge": s.3 });
    r.insert("flash_check_compare".into(), rule(&["before {serial, p10 raw (others 1000+i, P60.. = i), group0, charge}", "after"], pairs.iter().map(|(b, a)| {
        let ((sb, pb), (sa, pa)) = (side(b), side(a));
        (json!([sj(b), sj(a)]), json!(flash_check::compare(sb, sa, &pb, &pa)))
    }).collect()));

    let g0s = [0u8, 0x05, 0x20, 0x25, 0x10, 0x30, 0xFF];
    let mut cases = vec![];
    for b in g0s {
        for f in g0s {
            cases.push((json!([b, f]), json!(profile::lock_changed(b, f))));
        }
    }
    r.insert("lock_changed".into(), rule(&["base_group0", "fresh_group0"], cases));
    let mut cases = vec![];
    for e in [None, Some(false), Some(true)] {
        for g in g0s {
            cases.push((json!([e, g]), json!(profile::extended_changed(e, g))));
        }
    }
    r.insert("extended_changed".into(), rule(&["expect", "group0"], cases));

    let mut cases = vec![];
    for caps in [false, true] {
        for block in [None, Some((0x00u8, 0x00u8)), Some((0x04, 0x00)), Some((0x04, 0x20)), Some((0x00, 0x20))] {
            let c = caps.then_some(known::PROOF_CAPS);
            let b = block.map(|(g0, g7)| {
                let mut b = vec![0u8; profile::GROUP7 + 1];
                b[profile::GROUP0] = g0;
                b[profile::GROUP7] = g7;
                b
            });
            cases.push((json!([caps, block.map(|(a, b)| json!([a, b]))]), json!(profile::start_refusal(c, b.as_deref()))));
        }
    }
    r.insert("start_refusal".into(), rule(&["caps (a supported master)", "block [group0, group7] or null"], cases));

    let set = |s: &str| SerialValue::Set { value: s.into(), truncated: false };
    let reads: Vec<(Value, SerialValue)> = vec![
        (json!({ "kind": "set", "value": "SIM-BMS-0001" }), set("SIM-BMS-0001")),
        (json!({ "kind": "set", "value": "SIM-BMS-0099" }), set("SIM-BMS-0099")),
        (json!({ "kind": "placeholder" }), SerialValue::Placeholder { value: "EMU110110S-XXXX-20000101-00000".into() }),
        (json!({ "kind": "empty" }), SerialValue::Empty),
        (json!({ "kind": "no_answer" }), SerialValue::NoAnswer),
    ];
    let mut cases = vec![];
    for stored in [None, Some("SIM-BMS-0001")] {
        for (rj, rd) in &reads {
            cases.push((json!([stored, rj]), json!(maint::bank_view(&maint::bank_check(stored, rd)))));
        }
    }
    r.insert("bank_check".into(), rule(&["stored_master_serial", "read"], cases));
    let board = Board { id: 1, bms_serial: "SIM-BMS-0001".into(), battery_serial: None, first_seen: 0, last_seen: 0, aliases: vec!["SIM-BMS-OLD1".into()] };
    let mut cases = vec![];
    for cur in [None, Some(&board)] {
        for (rj, rd) in reads.iter().chain([(json!({ "kind": "set", "value": "SIM-BMS-OLD1" }), set("SIM-BMS-OLD1"))].iter()) {
            let out = match maint::target_check(cur, rd) { Ok(()) => Value::Null, Err(e) => err_json(e) };
            cases.push((json!([cur.map(|b| json!({ "bms_serial": b.bms_serial, "aliases": b.aliases })), rj]), out));
        }
    }
    r.insert("target_check".into(), rule(&["current_board", "read"], cases));
    let mut cases = vec![];
    for (rj, rd) in &reads {
        let out = match maint::master_check("SIM-BMS-0001", Some(rd)) { Ok(()) => Value::Null, Err(e) => err_json(e) };
        cases.push((json!(["SIM-BMS-0001", rj]), out));
    }
    let out = match maint::master_check("SIM-BMS-0001", None) { Ok(()) => Value::Null, Err(e) => err_json(e) };
    cases.push((json!(["SIM-BMS-0001", null]), out));
    r.insert("master_check".into(), rule(&["stored", "read (null: failed)"], cases));

    let mut cases = vec![];
    for kept in [None, Some(0u8), Some(3)] {
        for confirmed in [None, Some(2u8)] {
            for dip_off in [false, true] {
                cases.push((json!([kept, confirmed, dip_off]), json!(maint::release_target(kept, maint::Release { confirmed, dip_off }))));
            }
        }
    }
    r.insert("release_target".into(), rule(&["kept", "confirmed", "dip_off"], cases));
    r.insert("polling_after_release".into(), rule(&["expected"], [0u8, 1, 3].iter().map(|n| (json!([n]), json!(maint::polling_after_release(*n)))).collect()));
    let mut cases = vec![];
    for now in [None, Some("serial:/dev/cu.sim-rs485"), Some("tcp:192.0.2.11:4196")] {
        cases.push((json!([now, "serial:/dev/cu.sim-rs485"]), json!(firmware::recheck_port(now, "serial:/dev/cu.sim-rs485"))));
    }
    r.insert("recheck_port".into(), rule(&["now", "check"], cases));
    let mut cases = vec![];
    for a in [false, true] {
        for b in [false, true] {
            for c in [false, true] {
                cases.push((json!([a, b, c]), json!(firmware::proof_state(a, b, c))));
            }
        }
    }
    r.insert("proof_state".into(), rule(&["required", "stored", "failed"], cases));
    let mut cases = vec![];
    for before in [None, Some("SIM-BMS-0001")] {
        for after in [None, Some("SIM-BMS-0001"), Some("SIM-BMS-0002")] {
            cases.push((json!([before, after]), json!(firmware::proof_serial(before, after.map(String::from)))));
        }
    }
    r.insert("proof_serial".into(), rule(&["before", "after"], cases));
    Value::Object(r)
}

fn errors() -> Value {
    let maint_errors = [
        ("connection", MaintError::Connection { message: "connection refused".into() }),
        ("unsupported", MaintError::Unsupported),
        ("no-answer", MaintError::NoAnswer),
        ("rejected", MaintError::Rejected { rtn: 5 }),
        ("start-refused", MaintError::StartRefused { reason: "start-not-allowed".into() }),
        ("timeout", MaintError::Timeout { marker: "on", slaves: 3 }),
        ("busy", MaintError::Busy),
        ("store", MaintError::Store { message: "database or disk is full".into() }),
        ("other-bank", MaintError::OtherBank { serial: "SIM-BMS-0099".into() }),
        ("bootloader-pending", MaintError::BootloaderPending { pack: 2, endpoint: "serial:/dev/cu.sim-rs485".into() }),
    ];
    let maint_map: serde_json::Map<String, Value> = maint_errors.into_iter().map(|(k, e)| (k.to_string(), err_json(e))).collect();
    let reasons = ["bench-board-changed", "bench-dip-on", "control-master-unverified", "control-on-pack-bus", "expected-slaves-needed", "master-serial-unreadable",
        "monitor", "mqtt-source", "no-control-channel", "no-port", "no-serial", "not-latent", "other-master", "other-pack", "pending-other-pack", "pending-unverified",
        "release-master-first", "release-master-first-unread", "series-not-confirmed", "series-target-changed", "series-busy", "series-needs-scan", "series-open", "release-series-open", "flash-admitted"];
    let refused: serde_json::Map<String, Value> = reasons.iter().map(|r| (r.to_string(), err_json(maint::refused(r)))).collect();
    let both = |e: FlashError| { let s = firmware::flash_error(&e); json!({ "de": s, "en": s }) };
    let t = openbms_transport::timing::BOOT_ACK;
    let flash = json!({
        "cancelled": both(FlashError::Cancelled),
        "address": both(FlashError::Address(16)),
        "bootloader_timeout": both(FlashError::NoBootloader(t)),
        "recovery_none": both(FlashError::NoBootloader(t.min(openbms_transport::timing::FLASH_ASCII))),
        "recovery_two": both(FlashError::Unexpected(openbms_flash::Unexpected::Traffic)),
        // a block the bootloader rejects and an application that does not come back: wrapped as the backend does
        "block_rejected": both(FlashError::Unexpected(openbms_flash::Unexpected::Uncertain { stage: openbms_flash::Stage::Block(30), error: Box::new(FlashError::Rejected) })),
        "restart_timeout": both(FlashError::Unexpected(openbms_flash::Unexpected::Uncertain { stage: openbms_flash::Stage::Restart, error: Box::new(FlashError::Timeout { what: openbms_flash::Wait::Restart, after: openbms_flash::session::Options::default().post_timeout }) })),
        "reset_refused_rtn08": both(FlashError::ResetRefused(8)),
        "bus_busy": both(FlashError::BusBusy(42)),
        "no_answer": both(FlashError::NoAnswer(2)),
        "not_pack_bus": both(FlashError::NotPackBus(0)),
        "port_busy": { "de": "Der Port wird bereits verwendet", "en": "the port is busy with another operation" },
        "already_running": { "de": "Ein Firmware-Update läuft bereits", "en": "a firmware update is already running" },
        "image_changed": { "de": "Firmware-Datei wurde seit der Prüfung geändert; bitte erneut auswählen", "en": "firmware image changed since validation; choose it again" },
        "flashing": "a firmware update is running",
    });
    let u = crate::bms_memory::uart1_refusal;
    let proto = |code: u8| json!(crate::bms_memory::uart1_error(openbms_transport::Error::Proto(openbms_proto::Error::Uart1(code))));
    let uart1 = json!({
        "no-answer": u("no-answer"), "protocol-81": proto(0x81), "protocol-83": proto(0x83), "protocol-87": proto(0x87),
        "pending": u("pending"), "other-master": u("other-master"), "readback": u("readback"), "no-identity": u("no-identity"), "unchecked": u("unchecked"),
        "changed": u("changed"), "board-changed": u("board-changed"), "duplicate": u("duplicate"), "elsewhere": u("elsewhere"),
        "power-unsupported": u("power-unsupported"), "power-locked": u("power-locked"), "rtc-failed": u("rtc-failed"), "power-no-answer": u("power-no-answer"),
        "power-lost": u("power-lost"), "no-board": u("no-board"), "cutoff-changed": u("cutoff-changed"),
    });
    let fdkeys = ["fd-bad-value", "fd-no-answer", "fd-silent", "fd-malformed", "fd-no-cap", "fd-id-unknown", "fd-build-changed", "fd-no-limits", "fd-stale"];
    let mut fd: serde_json::Map<String, Value> = fdkeys.iter().map(|k| (k.to_string(), json!(u(k)))).collect();
    for k in ["fd-denied", "fd-invalid-fw", "fd-persist", "fd-unknown", "fd-readback-differs", "fd-readback-failed", "fd-invalid"] {
        fd.insert(k.into(), json!(crate::full_detect::refusal(k, None, &[])));
    }
    fd.insert("fd-id-refused".into(), json!(serde_json::json!({ "kind": "uart1", "error": "fd-id-refused", "code": 4 }).to_string()));
    fd.insert("fd-read-refused".into(), json!(serde_json::json!({ "kind": "uart1", "error": "fd-read-refused", "code": 4 }).to_string()));
    json!({
        "maint": maint_map, "refused": refused, "flash": flash, "uart1": uart1, "fd": fd,
        "link_changed": crate::LINK_CHANGED,
        "note": "fd-* with a read after the attempt carry `now` (the policy read, else null) and `violations`; keys are sorted",
    })
}

#[test]
fn sim_vectors_are_current() {
    let dir = std::env::temp_dir().join(format!("openbms-sim-vectors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (imgs, infos) = images(&dir);
    let value = json!({
        "comment": "generated by app/src-tauri/src/sim_vectors.rs; do not edit: UPDATE_SIM=1 cargo test -p openbms-monitor sim_vectors_are_current",
        "builds": builds(),
        "images": imgs,
        "identities": identities(),
        "rules": rules(&infos),
        "errors": errors(),
        "timing": {
            "bus_listen_ms": openbms_transport::timing::BUS_LISTEN.as_millis() as u64,
            "recovery_ms": openbms_transport::timing::RECOVERY.as_millis() as u64,
            "comeback_limit_ms": openbms_transport::timing::COMEBACK_LIMIT.as_millis() as u64,
            "restart_answer_ms": openbms_transport::timing::RESTART_ANSWER.as_millis() as u64,
            "maint_change_ms": openbms_transport::timing::MAINT_CHANGE.as_millis() as u64,
            "zero_slaves_settle_ms": openbms_transport::timing::ZERO_SLAVES_SETTLE.as_millis() as u64,
            "flash_settle_ms": openbms_transport::timing::FLASH_SETTLE.as_millis() as u64,
            "boot_comeback_ms": openbms_transport::timing::BOOT_COMEBACK.as_millis() as u64,
            "block_bytes": 256,
        },
    });
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!("{}\n", serde_json::to_string(&value).unwrap());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/generated/sim.vectors.json");
    if std::env::var_os("UPDATE_SIM").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let now = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(now == text, "app/src/generated/sim.vectors.json is stale: UPDATE_SIM=1 cargo test -p openbms-monitor sim_vectors_are_current");
}
