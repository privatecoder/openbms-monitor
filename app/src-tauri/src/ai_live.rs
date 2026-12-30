//! Live values for the MCP server: the cache the poll thread and the MQTT worker write where they already emit `pack`
//! and `system`, and the user-only local endpoint that hands out a sanitized, scoped copy (types and sanitizer from
//! `openbms_read::live`). Design `docs/superpowers/specs/2026-12-29-mcp-server-design.md`, "Live values".
//!
//! The cache holds one `Generation` per link: every link change (`new_link`: connect, disconnect, MQTT take-over and
//! boot, installation switch) and every new polling set replaces it. A write carries its producer's link generation and
//! is applied only while that is still the cache's, checked under the write lock, so a late answer of an old link is
//! dropped. The endpoint handler holds only the cache and the data folder (for the policy): it cannot cause a request,
//! change polling or read anything else, and no identity read is ever made for it.

use openbms_proto::{Status, SystemValues, Telemetry};
use openbms_read::catalog::ExtSeen;
pub use openbms_read::diag::{Diag, DiagObs, Section};
pub use openbms_read::live::{FailKind, Gates, MarkerFacts, MasterProfile, ObsSource, Slot, Ticket};
use openbms_read::live::{Bank, BoardRev, Generation, Groups, Obs, PackMeta};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

/// A serial observation applied together with the bank decision it caused.
pub(crate) struct BoardChange {
    pub address: u8,
    pub first: bool,
    pub token: Option<u64>,
}

#[derive(Default)]
pub struct Cache {
    gen: RwLock<Generation>,
    /// counts `relabel` calls: a lookup started before one is not stored
    labels: std::sync::atomic::AtomicU64,
    label_stamp: Mutex<Option<std::time::SystemTime>>,
}

impl Cache {
    /// A copy of the generation (the endpoint's only access, under a short read lock).
    pub fn copy(&self) -> Generation {
        self.gen.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// A new link: everything before it is gone.
    pub fn begin(&self, link: u64, installation: Option<String>, label: Option<usize>) {
        if let Ok(mut g) = self.gen.write() {
            *g = Generation { token: g.token + 1, rev: g.rev + 1, link, installation, label, ..Default::default() };
        }
    }

    /// The installation of link `link` while its label has not been looked up yet (once per link, found or not).
    pub fn needs_label(&self, link: u64) -> Option<(String, u64)> {
        let rev = self.labels.load(std::sync::atomic::Ordering::SeqCst);
        let g = self.gen.read().ok()?;
        if g.link != link || g.labelled {
            return None;
        }
        g.installation.clone().map(|i| (i, rev))
    }

    /// The label number of link `link`'s installation (None: not found); not looked up again on this link.
    pub fn begin_label(&self, link: u64, rev: u64, label: Option<usize>) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link && rev == self.labels.load(std::sync::atomic::Ordering::SeqCst) {
                g.label = label;
                g.labelled = true;
            }
        }
    }

    /// Installations were deleted, merged or imported: positions changed, so the label is dropped and looked up again
    /// with the next answer (none is shown meanwhile).
    pub fn relabel(&self) {
        self.labels.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut g) = self.gen.write() {
            g.label = None;
            g.labelled = false;
        }
    }

    /// Other GUI processes can also change the order. The endpoint only needs file metadata,
    /// never a database connection. A later poll fills the new label in as usual.
    pub(crate) fn sync_labels(&self, data: &std::path::Path) {
        let stamp = std::fs::metadata(data.join(crate::ai_access::LOCK_FILE)).and_then(|m| m.modified()).ok();
        let mut last = self.label_stamp.lock().unwrap_or_else(|e| e.into_inner());
        if *last != stamp {
            *last = stamp;
            self.relabel();
        }
    }

    /// The roster of link `link` and the packs seen (the bank verdict needs them).
    pub fn packs_of(&self, link: u64) -> Option<(Vec<u8>, u64)> {
        let g = self.gen.read().ok()?;
        (g.link == link).then(|| (if g.roster.is_empty() { g.packs.keys().copied().collect() } else { g.roster.clone() }, g.rev))
    }

    /// The bank verdict of link `link`, computed for the packs of revision `rev`; a verdict of an older revision is
    /// dropped (the set changed meanwhile, a newer refresh follows).
    #[cfg(test)]
    pub fn set_bank(&self, link: u64, rev: u64, bank: Bank) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link && g.rev == rev {
                g.bank = bank;
            }
        }
    }

    /// A new polling set on the same link: the roster is seeded, so a silent pack shows as waiting; the system values
    /// read so far stay (the initial read before polling). Returns the set's token, which its answers must carry.
    pub fn roster(&self, link: u64, addresses: &[u8]) -> u64 {
        let Ok(mut g) = self.gen.write() else { return 0 };
        if g.link != link {
            return 0;
        }
        let token = g.token + 1;
        let next = g.seq + 1;
        let edit = Instant::now();
        g.advance_pairs(edit);
        let kept = std::mem::take(&mut *g);
        *g = Generation {
            token,
            rev: kept.rev + 1,
            poll: token,
            link,
            installation: kept.installation,
            label: kept.label,
            labelled: kept.labelled,
            source_kind: kept.source_kind,
            bank: Bank::Unconfirmed,
            roster: addresses.to_vec(),
            system: kept.system,
            // the master's facts stay while address 0 stays in the set
            master: if addresses.contains(&0) { kept.master } else { Default::default() },
            // what was observed about an address that stays in the set stays; an address that leaves keeps only its
            // board revision, moved on (a ticket taken before can never be accepted again) and unbound
            meta: kept
                .meta
                .into_iter()
                .map(|(a, mut m)| {
                    if addresses.contains(&a) {
                        // the roster's coverage changed: the access decisions were made under the old one
                        mark_stale(&mut m, Section::Access, openbms_read::diag::stale::INPUTS_CHANGED, next);
                        (a, m)
                    } else {
                        (a, PackMeta { board: BoardRev { rev: m.board.rev + 1, bound: None, changed: true, token: m.board.token }, identified: m.identified, ..Default::default() })
                    }
                })
                .collect(),
            seq: kept.seq,
            recording: kept.recording,
            oem_asked: kept.oem_asked,
            oem_aliases: kept.oem_aliases,
            // the link's own facts stay: its installation's open bootloader records and the notification switch it
            // uses (the bank's part is published again for the new set)
            pending: kept.pending,
            notify: openbms_read::live::NotifyLive { enabled: kept.notify.enabled, ..Default::default() },
            feed: kept.feed,
            layout: kept.layout,
            // the answers of the packs that stay; one that left takes its pairs' results along
            pairs: {
                let mut p = kept.pairs;
                let gone: Vec<u8> = p.samples.keys().copied().filter(|a| !addresses.contains(a)).collect();
                for a in gone {
                    p.samples.remove(&a);
                    p.last.retain(|c| c.plus != a && c.minus != a);
                }
                p.last.retain(|c| addresses.contains(&c.plus) && addresses.contains(&c.minus));
                p
            },
            ..Default::default()
        };
        g.advance_pairs(edit);
        token
    }

    /// A ticket for an observation of `address` on link `link`, taken before the exchange (None: another link). `poll`:
    /// the polling set the producer belongs to, if any.
    pub fn ticket(&self, link: u64, poll: Option<u64>, address: u8) -> Option<Ticket> {
        let mut g = self.gen.write().ok()?;
        if g.link != link || poll.is_some_and(|p| p != g.poll) {
            return None;
        }
        g.seq += 1;
        let seq = g.seq;
        // the address is known from here on, so a later change of its board moves this revision on
        let board_rev = g.meta.entry(address).or_default().board.rev;
        Some(Ticket { link, poll, address, board_rev, seq })
    }

    /// A producer's exchange: the ticket first, then the exchange exactly once, then its result offered to `observe`
    /// (applied only while the ticket is still accepted). The exchange is the producer's own: nothing is asked for the
    /// cache.
    pub fn observed<R>(&self, link: u64, address: u8, exchange: impl FnOnce() -> R, observe: impl FnOnce(&Self, &Ticket, &R)) -> R {
        self.observed_in(link, address, None, exchange, observe)
    }

    /// A nested probe shares the current command's order so its identity fence admits that command's own
    /// result. After serial discovery the probe needs a new revision. Never promote the earlier data ticket.
    pub fn observed_in<R>(&self, link: u64, address: u8, parent: Option<Ticket>, exchange: impl FnOnce() -> R, observe: impl FnOnce(&Self, &Ticket, &R)) -> R {
        let t = parent.filter(|t| t.link == link && t.address == address && self.gen.read().is_ok_and(|g| g.accepts(t)))
            .or_else(|| self.ticket(link, None, address));
        let r = exchange();
        if let Some(t) = t {
            observe(self, &t, &r);
        }
        r
    }

    /// Apply `f` to the address's metadata if `t` is still accepted (link, poll, board); true when applied.
    fn observe(&self, t: &Ticket, f: impl FnOnce(&mut PackMeta)) -> bool {
        let Ok(mut g) = self.gen.write() else { return false };
        if !g.accepts(t) {
            return false;
        }
        f(g.meta.entry(t.address).or_default());
        true
    }

    /// A 0x51 answer: the OEM version (None: not in the strict form) and the CAN protocol through the catalog (its text
    /// never enters the cache). Each part only replaces an older observation.
    pub fn device(&self, t: &Ticket, oem: Option<(u8, u8)>, can: Option<Option<u8>>, source: ObsSource, at: Instant, at_ms: i64) -> bool {
        self.observe(t, |m| {
            let fw = &mut m.firmware;
            if let Some(v) = oem.filter(|_| newer(fw.oem.as_ref(), t)) {
                fw.oem = Some(Obs::new(v, *t, source, at, at_ms));
            }
            if let Some(c) = can.filter(|_| newer(fw.can.as_ref(), t)) {
                fw.can = Some(Obs::new(c, *t, source, at, at_ms));
            }
        })
    }

    /// The CAN protocol code alone (the 0xA6 read-back after setting it).
    pub fn can_code(&self, t: &Ticket, code: Option<u8>, at: Instant, at_ms: i64) -> bool {
        self.device(t, None, Some(code), ObsSource::Setting, at, at_ms)
    }

    /// A 64/03 finding. Another build tuple, other capabilities or a negative/undecided state after a proven one ends
    /// every build-keyed observation of the address, and fences their slots: a result begun before this finding (under
    /// the old build) can never land afterwards, also in a slot emptied here.
    pub fn identity(&self, t: &Ticket, seen: ExtSeen, source: ObsSource, at: Instant, at_ms: i64) -> bool {
        self.observe(t, |m| {
            if newer(m.firmware.ext.as_ref(), t) {
                let before = m.firmware.ext.as_ref().and_then(|o| o.value.ok());
                let now = proven(&seen);
                let drop = |s: &Section, d: &DiagObs| match before {
                    Some(b) => b != seen && s.build_keyed(),
                    // the first identity on this board: only what was read under another build goes
                    None => s.build_keyed() && d.build.is_some_and(|b| Some(b) != now),
                };
                let gone: Vec<Section> = m.diag.iter().filter(|(s, d)| drop(s, d)).map(|(s, _)| *s).collect();
                for s in gone {
                    m.diag.remove(&s);
                }
                if let Some(view) = m.diag.get_mut(&Section::Access) {
                    check_access_identity(view, &seen);
                }
                let changed = before.is_some_and(|b| b != seen);
                if changed {
                    for s in Section::ALL.into_iter().filter(|s| s.build_keyed()) {
                        fence(m, Some(s), t.seq);
                    }
                }
                let groups_other = m.groups.as_ref().and_then(|g| g.value.as_ref().ok()).is_some_and(|g| g.build.is_some_and(|b| Some(b) != now));
                if changed || groups_other {
                    m.groups = None;
                    fence(m, None, t.seq);
                }
                m.firmware.ext = Some(Obs::new(seen, *t, source, at, at_ms));
            }
        })
    }

    /// Apply `f` to the metadata of a diagnostic slot's address if `t` is still accepted. Unlike a firmware observation,
    /// a result begun before the first real String 2 at the address still counts once that String 2 identified the
    /// board (the session itself may have read it): it stays live only, like the 0x51 numbers seen then.
    fn observe_diag(&self, t: &Ticket, f: impl FnOnce(&mut PackMeta, u64)) -> bool {
        let Ok(mut g) = self.gen.write() else { return false };
        let first_era = t.link == g.link
            && t.poll.is_none_or(|p| p == g.poll)
            && g.meta.get(&t.address).is_some_and(|m| m.first_rev == Some(m.board.rev) && t.board_rev + 1 == m.board.rev);
        if !g.accepts(t) && !first_era {
            return false;
        }
        let next = g.seq + 1;
        f(g.meta.entry(t.address).or_default(), next);
        true
    }

    /// A diagnostic section's observation `d` (D1/D2): applied only while its ticket is accepted, newer than the one in
    /// the slot and not begun before the slot was last invalidated (`fence`). A lighter snapshot keeps the detail of an
    /// earlier session of the same board and build, and the section turns stale when the new snapshot's evaluated mode
    /// contradicts that detail's setting.
    pub fn diag(&self, section: Section, mut d: DiagObs) -> bool {
        let t = d.obs.ticket;
        let mut applied = false;
        self.observe_diag(&t, |m, _| {
            if fenced(m, Some(section), &t) {
                return;
            }
            let ext = m.firmware.ext.as_ref().and_then(|o| o.value.ok().map(|s| (s, o.ticket.seq)));
            // a result read under a build that a newer identity of the address contradicts (one applied after this read
            // began) never lands
            if section.build_keyed() && d.build.is_some() && ext.is_some_and(|(s, seq)| seq > t.seq && proven(&s) != d.build) {
                return;
            }
            // a read that names no build of its own was made under the identity known then
            if d.build.is_none() && d.obs.value.is_ok() {
                d.build = ext.and_then(|(s, _)| proven(&s));
            }
            let old = m.diag.get(&section).filter(|o| o.build == d.build);
            if let (Ok(Diag::SocSnapshot(new)), Some(old)) = (&mut d.obs.value, old) {
                if let (None, Ok(Diag::SocSnapshot(prev))) = (&new.detail, &old.obs.value) {
                    if prev.detail.is_some() {
                        new.detail = prev.detail.clone();
                        // the detail keeps the provenance of the read it came from
                        d.since = old.since.or(Some(old.obs.ticket));
                        if new.detail.as_ref().and_then(|x| x.policy.as_ref()).is_some_and(|p| openbms_read::diag::contradicts(&new.snapshot, p)) {
                            d.add_stale(openbms_read::diag::stale::NEWER_SNAPSHOT);
                        }
                    }
                }
            }
            if let Some((s, _)) = ext {
                check_access_identity(&mut d, &s);
            }
            m.diag.insert(section, d);
            applied = true;
        });
        applied
    }

    /// A command's result for its section under `t` (taken before its session): a value through `ok` (dropping serials and
    /// raw records), a failure by its fixed refusal word (`fail_of`); an error that read nothing (a link error, the
    /// reservation) changes nothing.
    pub fn capture<T>(&self, t: Option<Ticket>, section: Section, r: &Result<T, String>, ok: impl FnOnce(&T) -> (Diag, Option<openbms_proto::ExtInfo>)) {
        self.capture_at(t, section, r, |v| {
            let (d, b) = ok(v);
            (d, b, None)
        })
    }

    /// `capture`, with the value's own time where the session gives it (a sample taken before later reads of it).
    pub fn capture_at<T>(&self, t: Option<Ticket>, section: Section, r: &Result<T, String>, ok: impl FnOnce(&T) -> (Diag, Option<openbms_proto::ExtInfo>, Option<(Instant, i64)>)) {
        let Some(t) = t else { return };
        match r {
            Ok(v) => {
                let (d, build, at) = ok(v);
                let mut o = obs(t, Ok(d), build, None, ObsSource::Read);
                if let Some((at, at_ms)) = at {
                    (o.obs.at, o.obs.at_ms) = (at, at_ms);
                }
                self.diag(section, o);
            }
            Err(e) => {
                if let Some((k, reason)) = fail_of(e) {
                    self.diag(section, obs(t, Err(k), None, reason, ObsSource::Read));
                }
            }
        }
    }

    /// The kind of source of link `link` from its start (the feed before its first sample: what it carries and what not).
    pub fn source(&self, link: u64, kind: &'static str) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link {
                g.source_kind = Some(kind);
            }
        }
    }

    /// The source withdrew the section's value on link `link` (the feed's master step gone in the same boot).
    pub fn withdraw(&self, link: u64, address: u8, section: Section) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link {
                let next = g.seq + 1;
                if let Some(m) = g.meta.get_mut(&address) {
                    m.diag.remove(&section);
                    fence(m, Some(section), next);
                }
            }
        }
    }

    /// The bus of the connection cannot carry the section's read (`reason`), decided before anything was sent.
    pub fn unsupported(&self, t: Option<Ticket>, section: Section, reason: &'static str) {
        if let Some(t) = t {
            self.diag(section, obs(t, Err(FailKind::Unsupported), None, Some(reason), ObsSource::Read));
        }
    }

    /// A write under `t` may have applied but was not verified: the section's value stays, marked stale, and no result
    /// begun before the write lands any more (also in an empty slot).
    pub fn diag_unverified(&self, t: &Ticket, section: Section) -> bool {
        self.observe_diag(t, |m, _| {
            // a result begun after the write and already landed is newer than its open outcome
            if m.diag.get(&section).is_some_and(|d| d.obs.ticket.seq > t.seq) {
                return;
            }
            mark_stale(m, section, openbms_read::diag::stale::WRITE_UNVERIFIED, t.seq);
        })
    }

    /// A write's verified read-back under `t`: `update` changes the reread fields of the section's value; a section never
    /// read (or failed) gets `fresh`, under the identity known now. Only the write's own open outcome is cleared: a section
    /// stale for another reason (its inputs changed) stays so until it is read again.
    pub fn diag_written(&self, t: &Ticket, section: Section, update: impl FnOnce(&mut Diag), fresh: impl FnOnce() -> Option<Diag>, at: Instant, at_ms: i64) -> bool {
        self.observe_diag(t, |m, _| {
            if fenced(m, Some(section), t) {
                return;
            }
            match m.diag.get_mut(&section) {
                Some(d) if d.obs.value.is_ok() => {
                    if let Ok(v) = d.obs.value.as_mut() {
                        update(v);
                    }
                    // the fields not reread keep the provenance of the read they came from
                    d.since = d.since.or(Some(d.obs.ticket));
                    (d.obs.ticket, d.obs.at, d.obs.at_ms, d.obs.source) = (*t, at, at_ms, ObsSource::ReadBack);
                    d.stale.retain(|s| *s != openbms_read::diag::stale::WRITE_UNVERIFIED);
                }
                _ => {
                    if let Some(v) = fresh() {
                        let build = m.firmware.ext.as_ref().and_then(|o| o.value.as_ref().ok()).and_then(proven);
                        m.diag.insert(section, DiagObs { obs: Obs::new(v, *t, ObsSource::ReadBack, at, at_ms), build, reason: None, stale: vec![], since: None });
                    }
                }
            }
        })
    }

    /// Group0/Group7 of a parameter read or a write's read-back under `t`. The access decisions and the full detection
    /// read of the address were made under the groups before: a change marks them stale, fenced where it is applied
    /// (a view begun before this moment gathered the old groups, whatever its ticket).
    /// The build is the identity the cache has for the address then: an identity of another build later drops them.
    pub fn groups(&self, t: &Ticket, group0: u8, group7: Option<u8>, source: ObsSource) -> bool {
        let (at, at_ms) = (Instant::now(), wall_ms());
        self.observe_diag(t, |m, next| {
            if fenced(m, None, t) || !newer(m.groups.as_ref(), t) {
                return;
            }
            let build = m.firmware.ext.as_ref().and_then(|o| o.value.as_ref().ok()).and_then(proven);
            let before = m.groups.as_ref().and_then(|g| g.value.as_ref().ok()).map(|g| (g.group0, g.group7));
            m.groups = Some(Obs::new(Groups { group0, group7, build, stale: false }, *t, source, at, at_ms));
            if before != Some((group0, group7)) {
                mark_stale(m, Section::Access, openbms_read::diag::stale::INPUTS_CHANGED, next);
            }
            // the full detection read names its Group0: another one now supersedes it
            let fd_g0 = m.diag.get(&Section::FullDetection).and_then(|d| match &d.obs.value {
                Ok(Diag::FullDetection(f)) => f.group0,
                _ => None,
            });
            if fd_g0.is_some_and(|g| g != group0) {
                mark_stale(m, Section::FullDetection, openbms_read::diag::stale::GROUP0_WRITE, next);
            }
        })
    }

    /// A group write under `t` whose outcome is open: the groups read before may be old, and what depends on them
    /// (fenced where it is applied). A groups read that began after the write and already landed is newer: nothing.
    pub fn groups_unverified(&self, t: &Ticket) -> bool {
        self.observe_diag(t, |m, next| {
            if m.groups.as_ref().is_some_and(|g| g.ticket.seq > t.seq) {
                return;
            }
            if let Some(Ok(g)) = m.groups.as_mut().map(|o| o.value.as_mut()) {
                g.stale = true;
            }
            fence(m, None, t.seq);
            mark_stale(m, Section::Access, openbms_read::diag::stale::GROUP0_WRITE, next);
            mark_stale(m, Section::FullDetection, openbms_read::diag::stale::GROUP0_WRITE, next);
        })
    }

    /// The poll thread saw the hard-stop behaviour in a fresh status of `address`, under the ticket it took before that
    /// status was asked: a board changed meanwhile keeps nothing of it, the first String 2 included (strict revision).
    pub fn hard_stop_seen(&self, t: &Ticket, at_ms: i64) -> bool {
        self.observe(t, |m| {
            if m.hard_stop_seen.as_ref().is_none_or(|o| o.ticket.seq < t.seq) {
                m.hard_stop_seen = Some(Obs::new((), *t, ObsSource::Poll, Instant::now(), at_ms));
            }
        })
    }

    /// An input of the address's access decisions changed outside the cache (a version proof confirmed or revoked):
    /// they turn stale, and no view begun before lands.
    pub fn access_inputs_changed(&self, link: u64, address: u8) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link {
                let next = g.seq + 1;
                mark_stale(g.meta.entry(address).or_default(), Section::Access, openbms_read::diag::stale::INPUTS_CHANGED, next);
            }
        }
    }

    /// The master's profile (address 0 only) under `t`. Its gates are an input of every access decision.
    pub fn master_profile(&self, t: &Ticket, p: MasterProfile, source: ObsSource, at: Instant, at_ms: i64) -> bool {
        self.master_fact(t, |g| {
            if newer(g.master.profile.as_ref(), t) {
                g.master.profile = Some(Obs::new(p, *t, source, at, at_ms));
            }
        })
    }

    /// The master's marker (a 64/02 at address 0 only) under `t`; `Err(WriteUnverified)`: a set or clear whose outcome
    /// is open (nothing read after it).
    pub fn master_marker(&self, t: &Ticket, f: Result<MarkerFacts, FailKind>, source: ObsSource, at: Instant, at_ms: i64) -> bool {
        self.master_fact(t, |g| {
            if newer(g.master.marker.as_ref(), t) {
                g.master.marker = Some(Obs { value: f, ticket: *t, at, at_ms, source, stored_seq: None });
            }
        })
    }

    fn master_fact(&self, t: &Ticket, f: impl FnOnce(&mut Generation)) -> bool {
        let Ok(mut g) = self.gen.write() else { return false };
        if t.address != 0 || !g.accepts(t) {
            return false;
        }
        let before = g.master.clone();
        let next = g.seq + 1;
        f(&mut g);
        // fenced where the change is applied: a view begun before it gathered the old master facts
        if g.master != before {
            for m in g.meta.values_mut() {
                mark_stale(m, Section::Access, openbms_read::diag::stale::INPUTS_CHANGED, next);
            }
        }
        true
    }

    /// The board at `address` changed on link `link` (another, blank or unreadable String 2 after a real one, or a
    /// flash of it begins): every observation of the old board goes, and for the master its system values too; nothing
    /// is bound until this link's serial read binds the new board, and under a restricted scope nothing of the address
    /// is shown meanwhile. `first`: the first real String 2 at an address nothing happened to yet on this link; its 0x51
    /// numbers and diagnostic reads seen before stay, unbound (live only, never stored); its 64/03 goes, as the bank
    /// drops its finding. The master's facts go with its board, and every access decision made with them turns stale.
    pub fn board_changed(&self, link: u64, address: u8, first: bool, token: Option<u64>) {
        let Ok(mut g) = self.gen.write() else { return };
        if g.link != link {
            return;
        }
        Self::invalidate_board(&mut g, BoardChange { address, first, token });
    }

    fn invalidate_board(g: &mut Generation, BoardChange { address, first, token }: BoardChange) {
        // A standalone invalidation (flash), or a roster superseding a publication, must also fail closed.
        g.boards.remove(&address);
        // the old board's answers are no pair figures of the new one's
        let edit = Instant::now();
        g.advance_pairs(edit);
        g.forget_pair_member(address);
        g.advance_pairs(edit);
        if g.bank == Bank::Confirmed && g.roster.contains(&address) {
            g.bank = Bank::Unconfirmed;
        }
        let next = g.seq + 1;
        let m = g.meta.entry(address).or_default();
        // the first real identification of the address on this link (a roster removal moves the revision, but
        // identifies nothing)
        let first = first && !m.identified;
        m.identified = true;
        m.board = BoardRev { rev: m.board.rev + 1, bound: None, changed: !first, token };
        if first {
            // the poll's hard-stop sighting is asked again of the identified board
            m.firmware.ext = None;
            m.hard_stop_seen = None;
            m.first_rev = Some(m.board.rev);
        } else {
            m.clear_board();
            m.first_rev = None;
        }
        if address == 0 && !first {
            g.system = Default::default();
        }
        if address == 0 {
            let had = g.master != Default::default();
            g.master = Default::default();
            if had {
                for (a, m) in g.meta.iter_mut() {
                    if *a != 0 {
                        mark_stale(m, Section::Access, openbms_read::diag::stale::INPUTS_CHANGED, next);
                    }
                }
            }
        }
    }

    /// This link's serial read matched the place's board (`Seen::Known`; on the CAN socket from canonical bytes):
    /// observations from here on are bound to it, but only while the board the bank saw last at the address is still
    /// the one of that read (`token`); true when bound.
    pub fn bound(&self, link: u64, address: u8, token: u64) -> bool {
        let Ok(mut g) = self.gen.write() else { return false };
        if g.link != link {
            return false;
        }
        let m = g.meta.entry(address).or_default();
        if m.board.token != Some(token) {
            return false;
        }
        m.board.bound = Some(m.board.rev);
        m.board.changed = false;
        true
    }

    /// The bank read the same board again (no change): its token is known again where a flash start or leaving the
    /// polling set had dropped it.
    pub fn board_known(&self, link: u64, address: u8, token: u64) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link {
                let m = g.meta.entry(address).or_default();
                m.board.token.get_or_insert(token);
            }
        }
    }

    /// The bank no longer takes the pack for the place's board (unconfirmed, foreign, no serial): nothing of it is
    /// stored any more until a serial read binds it again.
    pub fn unbound(&self, link: u64, address: u8) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link {
                if let Some(m) = g.meta.get_mut(&address) {
                    m.board.bound = None;
                }
            }
        }
    }

    /// Whether the slot's observation `seq` is still the bound one of revision `rev` on link `link`: checked by the
    /// store's transaction before it writes, so a binding lost while waiting for the store writes nothing.
    pub fn still_bound(&self, link: u64, address: u8, rev: u64, slot: Slot, seq: u64) -> bool {
        let Ok(g) = self.gen.read() else { return false };
        let Some(m) = g.meta.get(&address).filter(|_| g.link == link) else { return false };
        let ticket = match slot {
            Slot::Oem => m.firmware.oem.as_ref().map(|o| o.ticket),
            Slot::Can => m.firmware.can.as_ref().map(|o| o.ticket),
            Slot::Ext => m.firmware.ext.as_ref().map(|o| o.ticket),
        };
        m.board.rev == rev && m.board.bound == Some(rev) && ticket.is_some_and(|t| t.seq == seq && m.board.checked(&t))
    }

    /// Keep a verified rename on the same reservation key, including an in-flight claim that
    /// might still be released as unsent. Board revisions and observation tickets stay separate.
    pub fn oem_renamed(&self, link: u64, address: u8, old: u64, new: u64) {
        let Ok(mut g) = self.gen.write() else { return };
        if g.link == link && old != new {
            let original = g.oem_aliases.get(&(address, old)).copied().unwrap_or(old);
            g.oem_aliases.insert((address, new), original);
        }
    }

    /// The app reads 0x51 once per board on this link after it was bound (the OEM version for `firmware_seen`): a
    /// ticket of the current polling set for the bound revision, reserved for that board (by its token; a board leaving
    /// and coming back is not asked again, another board at the address is), and only while nothing of 0x51 was seen
    /// on it yet. None: nothing to ask.
    pub fn claim_oem_read(&self, link: u64, poll: u64, address: u8) -> Option<(Ticket, u64)> {
        let mut g = self.gen.write().ok()?;
        if g.link != link || g.poll != poll {
            return None;
        }
        let m = g.meta.get(&address)?;
        let (rev, token) = (m.board.rev, m.board.token?);
        let token = g.oem_aliases.get(&(address, token)).copied().unwrap_or(token);
        let seen = m.firmware.oem.as_ref().is_some_and(|o| m.board.checked(&o.ticket));
        if m.board.bound != Some(rev) || m.board.changed || seen || g.oem_asked.contains(&(address, token)) {
            return None;
        }
        g.oem_asked.insert((address, token));
        g.seq += 1;
        Some((Ticket { link, poll: Some(poll), address, board_rev: rev, seq: g.seq }, token))
    }

    /// The claim still holds (same link, polling set and bound board): checked under the connection lock right before
    /// the 0x51 is sent.
    pub fn oem_read_holds(&self, t: &Ticket) -> bool {
        self.gen.read().is_ok_and(|g| g.accepts(t) && g.meta.get(&t.address).is_some_and(|m| m.board.bound == Some(t.board_rev) && !m.board.changed))
    }

    /// The claimed 0x51 was not sent (the bus held, the claim no longer held): the reservation of that board goes, so
    /// it is asked in a later round.
    pub fn release_oem_read(&self, link: u64, address: u8, token: u64) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link {
                g.oem_asked.remove(&(address, token));
            }
        }
    }

    #[cfg(test)]
    fn meta_clear_oem(&self, address: u8) {
        if let Ok(mut g) = self.gen.write() {
            if let Some(m) = g.meta.get_mut(&address) {
                m.firmware.oem = None;
            }
        }
    }

    /// The whole 0x51 read of a pack: the claim, the exchange (`send` gets the check to run under the connection lock
    /// right before sending, and reports whether it sent), the answer applied only while the ticket is accepted. True
    /// when a request went out.
    pub fn oem_read(&self, link: u64, poll: u64, address: u8, send: impl FnOnce(&dyn Fn() -> bool) -> Sent<Option<openbms_proto::DeviceInfo>>) -> bool {
        let Some((t, token)) = self.claim_oem_read(link, poll, address) else { return false };
        match send(&|| self.oem_read_holds(&t)) {
            Sent::Sent(info) => {
                if let Some(info) = info {
                    let (oem, can) = device_of(&info);
                    self.device(&t, oem, can, ObsSource::Scan, Instant::now(), wall_ms());
                }
                true
            }
            Sent::NotSent => {
                self.release_oem_read(link, address, token);
                false
            }
        }
    }

    /// The recorder's state now (`history.rs`, on every row and every change of target, hold, start, stop and
    /// connection); the snapshot shows it only for its own link and installation.
    pub fn recording(&self, view: openbms_read::live::Recording) {
        if let Ok(mut g) = self.gen.write() {
            g.recording = Some(view);
        }
    }

    /// The notification switch the connection of `installation` uses now (at its begin and on every change).
    pub fn notify_enabled(&self, link: Option<u64>, installation: &str, enabled: bool) {
        if let Ok(mut g) = self.gen.write() {
            if link.is_none_or(|l| l == g.link) && g.installation.as_deref() == Some(installation) {
                g.notify.enabled = Some(enabled);
            }
        }
    }

    /// What the bank decided for link `link`'s polling set `rev`, in one write: its verdict, the notification status
    /// (`can_unchecked`, `none_confirmed`) and the board states, so no snapshot sees them from different moments.
    pub(crate) fn bank_publish(&self, link: u64, rev: u64, change: Option<BoardChange>, bank: Bank, notify: (bool, bool), boards: std::collections::BTreeMap<u8, openbms_read::live::BoardLive>) {
        if let Ok(mut g) = self.gen.write() {
            if g.link != link {
                return;
            }
            // A roster change supersedes the verdict, never the serial observation on this link.
            if let Some(change) = change {
                Self::invalidate_board(&mut g, change);
            }
            if g.rev == rev {
                g.bank = bank;
                g.notify.can_unchecked = Some(notify.0);
                g.notify.none_confirmed = Some(notify.1);
                g.boards = boards;
            }
        }
    }

    /// The feed's health of link `link` as its latest view gives it; the state's time stays while the state does.
    pub fn feed(&self, link: u64, mut f: openbms_read::live::FeedLive, now: Instant) {
        if let Ok(mut g) = self.gen.write() {
            if g.link != link {
                return;
            }
            let old = g.feed.take();
            f.since = match &old {
                Some(o) if o.state == f.state => o.since,
                _ => Some(now),
            };
            // a link begun by a boot change keeps saying so
            f.boot_changed |= old.is_some_and(|o| o.boot_changed);
            g.feed = Some(f);
        }
    }

    /// The answer times of link `link` as its poll thread measured them (after each round).
    pub fn timing(&self, link: u64, poll: u64, t: openbms_read::live::LinkTiming) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link && g.poll == poll {
                g.timing = Some(t);
            }
        }
    }

    /// The groups and pairs of link `link`'s installation `inst` as the store holds them now (read under the store lock
    /// at the link's begin and after every layout write, so a later copy never lands before an earlier one).
    pub fn layout(&self, link: u64, inst: &str, groups: Vec<Vec<u8>>, pairs: Vec<(u8, u8)>) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link && g.installation.as_deref() == Some(inst) {
                let edit = Instant::now();
                g.advance_pairs(edit);
                // a pair taken out loses its last result: set up again later, it starts without the old note
                g.pairs.last.retain(|c| pairs.contains(&(c.plus, c.minus)));
                g.layout = Some(openbms_read::live::Layout { installation: inst.to_string(), groups, pairs });
                g.advance_pairs(edit);
            }
        }
    }

    /// The link and its installation now, for a producer that reads the store for it.
    pub fn link_installation(&self) -> (u64, Option<String>) {
        self.gen.read().map(|g| (g.link, g.installation.clone())).unwrap_or_default()
    }

    /// The open bootloader records of link `link`'s installation `inst`, as the store gives them now (read under the
    /// store lock, so a later refresh never lands before an earlier one).
    pub fn pending(&self, link: u64, inst: &str, list: Vec<openbms_read::live::PendingLive>) {
        if let Ok(mut g) = self.gen.write() {
            if g.link == link && g.installation.as_deref() == Some(inst) {
                g.pending = Some((inst.to_string(), list));
            }
        }
    }

    /// The store kept the observation `seq` of that slot: acknowledged only when it is still the one in the cache.
    pub fn stored(&self, link: u64, address: u8, slot: Slot, seq: u64) {
        let Ok(mut g) = self.gen.write() else { return };
        if g.link != link {
            return;
        }
        let Some(fw) = g.meta.get_mut(&address).map(|m| &mut m.firmware) else { return };
        let acked = match slot {
            Slot::Oem => fw.oem.as_mut().map(|o| (o.ticket.seq, &mut o.stored_seq)),
            Slot::Can => fw.can.as_mut().map(|o| (o.ticket.seq, &mut o.stored_seq)),
            Slot::Ext => fw.ext.as_mut().map(|o| (o.ticket.seq, &mut o.stored_seq)),
        };
        if let Some((s, stored)) = acked.filter(|(s, _)| *s == seq) {
            *stored = Some(s);
        }
    }

    /// A pack's answers of one poll (None: that read failed), from the link `link` and, for a poller, its polling set's
    /// token (`poll`; None for a feed, which has no polling set).
    #[allow(clippy::too_many_arguments)]
    pub fn pack(&self, link: u64, poll: Option<u64>, kind: &'static str, address: u8, telemetry: Option<&Telemetry>, status: Option<&Status>, read_at: Option<i64>, source_time: Option<i64>, at: Instant) {
        let Ok(mut g) = self.gen.write() else { return };
        if g.link != link || poll.is_some_and(|p| p != g.poll) || (!g.roster.is_empty() && !g.roster.contains(&address)) {
            return;
        }
        g.source_kind = Some(kind);
        if g.roster.is_empty() && !g.packs.contains_key(&address) {
            // a pack the verdict did not cover yet (a feed): the verdict must be computed again
            g.rev += 1;
            g.bank = Bank::Unconfirmed;
        }
        let p = g.packs.entry(address).or_default();
        if telemetry.is_some() {
            p.learn(at);
        }
        p.telemetry.attempt(at, telemetry.cloned());
        p.status.attempt(at, status.cloned());
        if source_time.is_some() {
            p.source_time = source_time;
        }
        // the pair check at the telemetry's read time (the receive time for a source that sends none)
        if let Some(t) = telemetry {
            g.pair_answer(address, t, read_at.unwrap_or_else(wall_ms), source_time, at);
        }
    }

    pub fn system(&self, link: u64, poll: Option<u64>, kind: &'static str, values: Option<&SystemValues>, at: Instant) {
        let Ok(mut g) = self.gen.write() else { return };
        if g.link != link || poll.is_some_and(|p| p != g.poll) {
            return;
        }
        g.source_kind = Some(kind);
        g.system.attempt(at, values.cloned());
    }
}

/// Whether a producer's optional request went out (`Cache::oem_read`).
pub enum Sent<R> {
    Sent(R),
    NotSent,
}

/// What a 0x51 answer gives the cache: the OEM version in its strict form and the CAN protocol's code through the
/// catalog (None inside: a text it does not offer); no text of the answer.
pub fn device_of(info: &openbms_proto::DeviceInfo) -> (Option<(u8, u8)>, Option<Option<u8>>) {
    (openbms_read::catalog::oem_version(&info.firmware_version), Some(openbms_read::catalog::can_protocol(&info.can_protocol).map(|p| p.0)))
}

/// A pack's own 64/03 finding as the cache keeps it.
pub fn seen_of(f: &openbms_flash::maint::policy::PackFinding) -> ExtSeen {
    use openbms_flash::maint::policy::PackFinding as F;
    match f {
        F::Proven { info, .. } => ExtSeen::Proven(*info),
        F::Negative(i) => ExtSeen::Negative(*i),
        F::Undecided => ExtSeen::Undecided,
    }
}

/// The CAN socket master's profile as the cache keeps it: a supported patch is proven; another patch, RTN 05 or no
/// 0x64 negative; no valid answer undecided.
pub fn master_seen(m: &openbms_flash::maint::policy::Master) -> ExtSeen {
    use openbms_flash::maint::policy::Master as M;
    match m {
        M::Patched { patch, .. } => ExtSeen::Proven(patch.info),
        M::UnknownPatch(i) => ExtSeen::Negative(*i),
        M::No0x64 => ExtSeen::Negative(None),
        M::Unknown => ExtSeen::Undecided,
    }
}

/// A 64/03 identity read elsewhere (the feed, the read-back after a flash): proven for a supported build, else negative
/// with its numbers.
pub fn info_seen(i: &openbms_proto::ExtInfo) -> ExtSeen {
    if openbms_flash::known::caps_of(i).is_some() { ExtSeen::Proven(*i) } else { ExtSeen::Negative(Some(*i)) }
}

pub fn wall_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// An observation under `t` is newer than the one in its slot (a late read-back with an older seq is dropped).
fn newer<T>(old: Option<&Obs<T>>, t: &Ticket) -> bool {
    old.is_none_or(|o| o.ticket.seq < t.seq)
}

/// A section with a value turns stale (`why`); one without a value stays as it is.
/// A section with a value turns stale (`why`); one without a value stays as it is. Either way the slot is fenced at
/// `seq`: no result begun before it lands any more.
fn mark_stale(m: &mut PackMeta, section: Section, why: &'static str, seq: u64) {
    if let Some(d) = m.diag.get_mut(&section).filter(|d| d.obs.value.is_ok()) {
        d.add_stale(why);
    }
    fence(m, Some(section), seq);
}

/// The first identity and a view based on stored proof can arrive in either order. Never attribute a
/// contradictory view to the build that disproved it.
fn check_access_identity(d: &mut DiagObs, seen: &ExtSeen) {
    if matches!(&d.obs.value, Ok(Diag::Access(a)) if !facts_match(&a.facts, seen)) {
        d.build = None;
        d.add_stale(openbms_read::diag::stale::INPUTS_CHANGED);
    }
}

/// Whether access facts were made from the identity the cache observed: the same patch, and the same image flags and
/// capabilities where the facts know them; a negative identity against a patch version is another identity. An
/// undecided one decides nothing.
fn facts_match(f: &openbms_proto::access::Facts, seen: &ExtSeen) -> bool {
    use openbms_proto::access::Patch;
    match seen {
        ExtSeen::Proven(i) => f.patch == Patch::Version(i.patch) && f.flags.is_none_or(|x| x == i.image_flags()) && f.caps.is_none_or(|c| c == i.read_caps),
        ExtSeen::Negative(_) => !matches!(f.patch, Patch::Version(_)),
        ExtSeen::Undecided => true,
    }
}

/// Refuse every result in the slot (a section, or the groups as None) whose ticket is older than `seq`. Kept with the
/// address's metadata, so it holds also after the slot was emptied.
fn fence(m: &mut PackMeta, slot: Option<Section>, seq: u64) {
    let f = m.fences.entry(slot).or_default();
    *f = (*f).max(seq);
}

/// A result under `t` must not land in the slot: begun before its fence, or not newer than what it holds.
fn fenced(m: &PackMeta, slot: Option<Section>, t: &Ticket) -> bool {
    let held = match slot {
        Some(s) => m.diag.get(&s).map(|d| d.obs.ticket.seq),
        None => m.groups.as_ref().map(|g| g.ticket.seq),
    };
    m.fences.get(&slot).is_some_and(|f| t.seq < *f) || held.is_some_and(|s| s >= t.seq)
}

/// The fixed refusal word of a command's error (`{"kind":"uart1","error":<word>}`, built where the command decides),
/// as the section's failure: the capability absent (or no supported identity) is `unsupported`, silence `silent`, an
/// RTN `refused`, an undecodable answer `malformed`. Any other error read nothing: None. No text of it is kept.
pub fn fail_of(err: &str) -> Option<(FailKind, Option<&'static str>)> {
    let word = refusal_word(err)?;
    let unsupported = Some((FailKind::Unsupported, Some(openbms_read::diag::reason::CAPABILITY)));
    match word.as_str() {
        "fd-no-cap" | "ccl-no-cap" | "fd-id-refused" | "fd-id-unknown" | "no-cap" => unsupported,
        "fd-silent" | "fd-no-answer" | "ccl-silent" | "ccl-no-answer" | "no-answer" => Some((FailKind::Silent, None)),
        "fd-read-refused" | "ccl-read-refused" | "refused" => Some((FailKind::Refused, None)),
        "fd-malformed" | "ccl-malformed" | "malformed" => Some((FailKind::Malformed, None)),
        _ => None,
    }
}

/// A transport error of a read as the section's failure, typed before it becomes a text: silence (timeout, cut off),
/// a refusal (RTN), an undecodable answer. A link error or a refused bus read nothing: None.
pub fn fail_kind(e: &openbms_transport::Error) -> Option<FailKind> {
    use openbms_transport::Error as E;
    match e {
        E::Timeout(_) | E::Incomplete => Some(FailKind::Silent),
        E::Proto(openbms_proto::Error::Rtn(_)) => Some(FailKind::Refused),
        E::Proto(_) => Some(FailKind::Malformed),
        _ => None,
    }
}

/// Whether a write's error is one of `words`: those where the set may have applied and nothing verified it.
pub fn unverified(err: &str, words: &[&str]) -> bool {
    refusal_word(err).is_some_and(|w| words.contains(&w.as_str()))
}

fn refusal_word(err: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(err).ok()?;
    (v["kind"] == "uart1").then(|| v["error"].as_str().map(str::to_string)).flatten()
}

/// The identity of a proven build, which a section read under it names.
pub fn proven(seen: &ExtSeen) -> Option<openbms_proto::ExtInfo> {
    match seen {
        ExtSeen::Proven(i) => Some(*i),
        _ => None,
    }
}

/// A section's observation from a producer: its ticket (taken before the exchange), the value or its failure, the build
/// it was read under and why it is unsupported.
pub fn obs(t: Ticket, value: Result<Diag, FailKind>, build: Option<openbms_proto::ExtInfo>, reason: Option<&'static str>, source: ObsSource) -> DiagObs {
    DiagObs { obs: Obs { value, ticket: t, at: Instant::now(), at_ms: wall_ms(), source, stored_seq: None }, build, reason, stale: vec![], since: None }
}

/// A connection's answer times as the live cache keeps them (the same classes `link_timing` shows the UI).
pub fn timing_of(l: &openbms_transport::timing::Latency) -> openbms_read::live::LinkTiming {
    use openbms_transport::timing::Class;
    let classes = l
        .view(openbms_transport::timing::normal_floor)
        .into_iter()
        .map(|c| openbms_read::live::TimingClass {
            class: match c.class {
                Class::Ascii => "ascii",
                Class::Modbus => "modbus",
                Class::Binary => "binary",
            },
            samples: c.samples,
            p90_ms: c.p90_ms,
            max_ms: c.max_ms,
            budget_ms: c.budget_ms,
        })
        .collect();
    openbms_read::live::LinkTiming { adaptive: l.adaptive(), classes }
}

/// The words a bus gives the source.
pub fn kind_of(bus: openbms_transport::Bus) -> &'static str {
    match bus {
        openbms_transport::Bus::CanSocketBus => "can",
        _ => "rs485",
    }
}

// ---------------------------------------------------------------------------------------------
// endpoint (macOS and other Unix: a socket in a private per-user folder)

#[cfg(unix)]
struct Running {
    stop: Arc<std::sync::atomic::AtomicBool>,
    dir: PathBuf,
    inode: u64,
    // the owner lock, held while serving
    _lock: std::fs::File,
}

#[cfg(windows)]
struct Running {
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// the loop ended by itself (an instance could not be created): the next policy check starts it again
    ended: Arc<std::sync::atomic::AtomicBool>,
    active: Arc<std::sync::atomic::AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    #[cfg(windows)]
    fn alive(&self) -> bool {
        !self.ended.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(windows))]
    fn alive(&self) -> bool {
        true
    }
}

#[cfg(not(any(unix, windows)))]
struct Running;

static SERVER: Mutex<Option<Running>> = Mutex::new(None);
const MAX_CLIENTS: usize = 4;
const MAX_PER_SECOND: usize = 4;

/// Reconcile under the same lock as start/stop so concurrent checks cannot apply an older policy.
pub fn serve_while(cache: Arc<Cache>, data: PathBuf) {
    let mut s = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let on = crate::ai_access::current(&data).enabled;
    cache.sync_labels(&data);
    reconcile(&mut s, on, Running::alive, stop, || start(cache, data, openbms_read::live::endpoint_dir()));
}

/// Used on Check too, so a failed instance creation does not require another settings change.
fn reconcile<T>(slot: &mut Option<T>, on: bool, alive: impl FnOnce(&T) -> bool, stop: impl FnOnce(T), start: impl FnOnce() -> Result<T, String>) {
    if slot.as_ref().is_some_and(|r| !on || !alive(r)) {
        if let Some(r) = slot.take() {
            stop(r);
        }
    }
    if on && slot.is_none() {
        match start() {
            Ok(r) => *slot = Some(r),
            Err(e) => eprintln!("ai live: not serving ({e})"),
        }
    }
}

#[cfg(unix)]
fn start(cache: Arc<Cache>, data: PathBuf, dir: Option<PathBuf>) -> Result<Running, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    let dir = dir.ok_or("no endpoint folder")?;
    if !dir.exists() {
        std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| e.to_string())?;
    }
    if !openbms_read::live::dir_ok(&dir) {
        return Err("endpoint folder not private".into());
    }
    // one serving app at a time: an exclusive lock for the listener's lifetime
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(dir.join(openbms_read::live::LOCK)).map_err(|e| e.to_string())?;
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a valid open descriptor; LOCK_NB never blocks
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("another app serves".into());
        }
    }
    let path = dir.join(openbms_read::live::SOCKET);
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        // only our own stale socket is removed: a socket of this user that refuses connections (nothing listens); a
        // listener that answers means another app serves; anything else at the path is left alone and nothing serves
        use std::os::unix::fs::FileTypeExt;
        // SAFETY: geteuid has no preconditions
        if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
            return Err("unexpected file at the endpoint".into());
        }
        match UnixStream::connect(&path) {
            Ok(_) => return Err("another app serves".into()),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
            Err(_) => return Err("endpoint state unclear".into()),
        }
        // the same file still (no swap in between), then away
        if std::fs::symlink_metadata(&path).map(|m| m.ino()).ok() != Some(meta.ino()) {
            return Err("endpoint changed".into());
        }
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    let inode = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?.ino();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || accept_loop(listener, cache, data, flag));
    Ok(Running { stop, dir, inode, _lock: lock })
}

#[cfg(not(any(unix, windows)))]
fn start(_cache: Arc<Cache>, _data: PathBuf, _dir: Option<PathBuf>) -> Result<Running, String> {
    Err("no live endpoint on this platform".into())
}

/// Windows: a named pipe instance with a DACL for this user only, remote clients rejected; the first with
/// FILE_FLAG_FIRST_PIPE_INSTANCE, so a second app (or a squatter) cannot serve under the same name.
#[cfg(windows)]
fn pipe_instance(first: bool) -> Result<windows_sys::Win32::Foundation::HANDLE, String> {
    use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT};
    let sid = openbms_read::live_win::user_sid().ok_or("no user SID")?;
    let name = openbms_read::live_win::wide(&openbms_read::live_win::pipe_name().ok_or("no pipe name")?);
    // protected DACL: generic all for this user, nobody else
    let sddl = openbms_read::live_win::wide(&format!("D:P(A;;GA;;;{sid})"));
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: a NUL-terminated SDDL string and an out pointer; freed with LocalFree below
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return Err("security descriptor".into());
    }
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
    let open = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: valid name and attributes for the duration of the call
    let h = unsafe {
        CreateNamedPipeW(name.as_ptr(), open, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, openbms_read::live::MAX_RESPONSE as u32, 4096, 0, &sa)
    };
    // SAFETY: allocated by the conversion above
    unsafe { LocalFree(sd) };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err("another app serves".into());
    }
    Ok(h)
}

#[cfg(windows)]
fn start(cache: Arc<Cache>, data: PathBuf, _dir: Option<PathBuf>) -> Result<Running, String> {
    // an instance of the run before may still be closing (stop waits for it, a crash does not): try for 3 s
    let mut first = pipe_instance(true);
    for _ in 0..30 {
        if first.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        first = pipe_instance(true);
    }
    let first = first? as usize;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (flag, end, act) = (stop.clone(), ended.clone(), active.clone());
    let thread = std::thread::spawn(move || {
        pipe_loop(first, cache, data, flag, act);
        end.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    Ok(Running { stop, ended, active, thread: Some(thread) })
}

/// Stop and wait until the loop and every handler have closed their instances, so a start right after can create
/// the first instance again.
#[cfg(windows)]
fn stop(mut r: Running) {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    r.stop.store(true, Ordering::SeqCst);
    let until = Instant::now() + Duration::from_secs(3);
    if let Some(t) = r.thread.take() {
        // wake the pending instance (again, until the loop has seen the flag: a stop between an accept and the next
        // instance is not missed)
        while !t.is_finished() && Instant::now() < until {
            let _ = openbms_read::live_win::connect_raw();
            std::thread::sleep(Duration::from_millis(20));
        }
        if t.is_finished() {
            let _ = t.join();
        }
    }
    let until = Instant::now() + Duration::from_secs(4);
    while r.active.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One instance pending at all times: connect, hand the connected instance to a handler, create the next.
#[cfg(windows)]
fn pipe_loop(mut pending: usize, cache: Arc<Cache>, data: PathBuf, stop: Arc<std::sync::atomic::AtomicBool>, active: Arc<std::sync::atomic::AtomicUsize>) {
    use std::os::windows::io::FromRawHandle;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, GetNamedPipeClientProcessId};
    let recent: Arc<Mutex<std::collections::VecDeque<Instant>>> = Default::default();
    loop {
        let h = pending as windows_sys::Win32::Foundation::HANDLE;
        if stop.load(Ordering::SeqCst) {
            // SAFETY: ours
            unsafe { CloseHandle(h) };
            return;
        }
        // SAFETY: a pipe instance we own; blocks until a client connects
        let ok = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        if stop.load(Ordering::SeqCst) {
            // SAFETY: ours
            unsafe { CloseHandle(h) };
            return;
        }
        let read_until = Instant::now() + std::time::Duration::from_secs(1);
        // the next instance before this one is served, so one is always pending
        let next = match pipe_instance(false) {
            Ok(n) => n as usize,
            Err(_) => {
                // SAFETY: ours
                unsafe { CloseHandle(h) };
                return;
            }
        };
        let mut pid = 0u32;
        // SAFETY: a connected instance and an out pointer
        let peer_ok = ok && unsafe { GetNamedPipeClientProcessId(h, &mut pid) } != 0 && openbms_read::live_win::same_user(pid);
        if !peer_ok || active.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            if peer_ok {
                active.fetch_sub(1, Ordering::SeqCst);
            }
            // SAFETY: ours
            unsafe { CloseHandle(h) };
        } else {
            // SAFETY: the connected instance, owned by the file from here on (closed with it)
            let file = unsafe { std::fs::File::from_raw_handle(h) };
            let (cache, data, active, recent) = (cache.clone(), data.clone(), active.clone(), recent.clone());
            std::thread::spawn(move || {
                serve_pipe(file, &cache, &data, &recent, read_until);
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
        pending = next;
    }
}

/// Cancel the worker's blocking pipe I/O until it has ended (an operation started after one cancellation is cancelled
/// by the next), then join it: its instance is closed when this returns.
#[cfg(windows)]
pub(crate) fn cancel_and_join(worker: std::thread::JoinHandle<()>, abort: &std::sync::atomic::AtomicBool) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    abort.store(true, std::sync::atomic::Ordering::SeqCst);
    while !worker.is_finished() {
        // SAFETY: the worker thread's handle, alive while it is not joined
        unsafe { CancelSynchronousIo(worker.as_raw_handle() as _) };
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = worker.join();
}

/// One request on a connected pipe, with the socket's phase limits: the request line within 1 s, the answer within
/// 2 s more. Pipe I/O has no timeouts: the supervisor cancels the worker's I/O when a phase runs out, and the worker
/// starts no I/O once aborted (a request completed after its second is not answered).
#[cfg(windows)]
fn serve_pipe(file: std::fs::File, cache: &Arc<Cache>, data: &std::path::Path, recent: &Arc<Mutex<std::collections::VecDeque<Instant>>>, read_until: Instant) {
    use std::sync::atomic::AtomicBool;
    let (cache, data, recent) = (cache.clone(), data.to_path_buf(), recent.clone());
    let abort = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<Instant>();
    let stop = abort.clone();
    let worker = std::thread::spawn(move || {
        pipe_exchange(file, read_until, &stop, |write_until, line| {
            let _ = tx.send(write_until);
            answer_line(&cache, &data, &recent, line)
        });
    });
    // The channel closes when the worker exits. The worker supplies the absolute end of
    // the write phase, so a late supervisor never grants another two seconds.
    if let Ok(end) = rx.recv_timeout(read_until.saturating_duration_since(Instant::now())) {
        let _ = rx.recv_timeout(end.saturating_duration_since(Instant::now()));
    }
    cancel_and_join(worker, &abort);
}

/// The worker checks the same absolute phase ends even when the supervisor has not run.
#[cfg(any(windows, test))]
fn pipe_exchange(mut f: impl std::io::Read + std::io::Write, read_until: Instant, abort: &std::sync::atomic::AtomicBool, body: impl FnOnce(Instant, &[u8]) -> Option<String>) {
    let open = |end: Instant| !abort.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < end;
    let mut buf = vec![];
    let mut chunk = [0u8; 64];
    while !buf.contains(&b'\n') && buf.len() <= openbms_read::live::MAX_REQUEST {
        if !open(read_until) {
            return;
        }
        match f.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let Some(line) = buf.strip_suffix(b"\n").filter(|_| open(read_until)) else { return };
    let write_until = Instant::now() + std::time::Duration::from_secs(2);
    let Some(response) = body(write_until, line) else { return };
    let mut rest = response.as_bytes();
    while !rest.is_empty() && open(write_until) {
        match f.write(rest) {
            Ok(0) | Err(_) => return,
            Ok(n) => rest = &rest[n..],
        }
    }
}

#[cfg(unix)]
fn stop(r: Running) {
    use std::os::unix::fs::MetadataExt;
    r.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let path = r.dir.join(openbms_read::live::SOCKET);
    // wake the accept loop, then remove only the socket this run created
    let _ = std::os::unix::net::UnixStream::connect(&path);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.ino() == r.inode) {
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(not(any(unix, windows)))]
fn stop(_r: Running) {}

/// More than MAX_PER_SECOND requests in the last second (then the answer is `busy`); counts this one otherwise.
fn rate_full(recent: &Mutex<std::collections::VecDeque<Instant>>) -> bool {
    let mut r = recent.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    while r.front().is_some_and(|t| now.duration_since(*t) > std::time::Duration::from_secs(1)) {
        r.pop_front();
    }
    let full = r.len() >= MAX_PER_SECOND;
    if !full {
        r.push_back(now);
    }
    full
}

#[cfg(unix)]
fn accept_loop(listener: std::os::unix::net::UnixListener, cache: Arc<Cache>, data: PathBuf, stop: Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let active = Arc::new(AtomicUsize::new(0));
    let recent: Arc<Mutex<std::collections::VecDeque<Instant>>> = Default::default();
    for conn in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(conn) = conn else { continue };
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            active.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (cache, data, active, recent) = (cache.clone(), data.clone(), active.clone(), recent.clone());
        std::thread::spawn(move || {
            let _ = handle(conn, &cache, &data, &recent);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// One request: peer check, one line, the rate limit, then the snapshot (copied under the read lock, sanitized and
/// serialized after releasing it).
#[cfg(unix)]
fn handle(mut conn: std::os::unix::net::UnixStream, cache: &Cache, data: &std::path::Path, recent: &Mutex<std::collections::VecDeque<Instant>>) -> std::io::Result<()> {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::time::Duration;
    if !openbms_read::live::peer_is_me(conn.as_raw_fd()) {
        return Ok(());
    }
    // one absolute second for the whole request line, two for the whole answer: a slow client cannot hold a slot
    let read_until = Instant::now() + Duration::from_secs(1);
    let mut buf = Vec::with_capacity(64);
    let mut chunk = [0u8; 64];
    loop {
        let left = read_until.saturating_duration_since(Instant::now());
        if left.is_zero() || buf.len() > openbms_read::live::MAX_REQUEST {
            return Ok(());
        }
        // (macOS refuses a timeout once the peer closed; the read then ends)
        let _ = conn.set_read_timeout(Some(left));
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.contains(&b'\n') {
            break;
        }
    }
    let Some(body) = answer_line(cache, data, recent, buf.strip_suffix(b"\n").unwrap_or(&buf)) else { return Ok(()) };
    let write_until = Instant::now() + Duration::from_secs(2);
    let mut rest = body.as_bytes();
    while !rest.is_empty() {
        let left = write_until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        let _ = conn.set_write_timeout(Some(left));
        let n = conn.write(rest)?;
        if n == 0 {
            return Ok(());
        }
        rest = &rest[n..];
    }
    Ok(())
}

/// The answer to one request line (None: no answer, the connection closes): the legacy line of protocol 1 gets the
/// version alone, so its client says `restart_required`; a valid request of protocol 2 its answer, or `busy` above the
/// rate; anything else nothing.
fn answer_line(cache: &Cache, data: &std::path::Path, recent: &Mutex<std::collections::VecDeque<Instant>>, line: &[u8]) -> Option<String> {
    match openbms_read::live::Request::classify(line) {
        openbms_read::live::Line::Legacy => Some(openbms_read::live::legacy_answer()),
        openbms_read::live::Line::Request(r) => Some(if rate_full(recent) { "{\"error\":\"busy\"}".to_string() } else { response(cache, data, r) }),
        openbms_read::live::Line::Invalid => None,
    }
}

/// The response for the policy now: an error word when access is off, else the snapshot or the section asked for.
pub fn response(cache: &Cache, data: &std::path::Path, req: openbms_read::live::Request) -> String {
    let root = openbms_read::db::DataRoot::at(data);
    respond(cache, req, || {
        let p = openbms_read::policy::load(root.as_ref());
        if p.is_ok() {
            cache.sync_labels(data);
        }
        p
    })
}

/// `response` with the policy reads given: once before the copy, once before sending. The scope applies before anything
/// of an address or section is looked up (`live::section`).
fn respond(cache: &Cache, req: openbms_read::live::Request, mut policy: impl FnMut() -> openbms_read::error::Res<openbms_read::policy::Policy>) -> String {
    use openbms_read::live::Request;
    let off = || "{\"error\":\"not_enabled\"}".to_string();
    let Ok(p) = policy() else { return off() };
    let g = cache.copy();
    let build = |p: &openbms_read::policy::Policy| match req {
        Request::Snapshot => openbms_read::live::snapshot(&g, p, Instant::now()).to_string(),
        Request::Pack { address, section } => openbms_read::live::section(&g, p, Instant::now(), address, section).to_string(),
    };
    let body = build(&p);
    // the policy read again before sending: switched off or narrowed meanwhile, the answer is built again under it
    let body = match policy() {
        Err(_) => return off(),
        Ok(q) if q.scope.covers(&p.scope) => body,
        Ok(q) => build(&q),
    };

    if body.len() > openbms_read::live::MAX_RESPONSE { "{\"error\":\"too_large\"}".to_string() } else { body }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbms_read::policy::Policy;
    use std::time::Duration;

    fn telemetry(current: f64) -> Telemetry {
        Telemetry {
            address: 1,
            cell_voltages: vec![3.30, 3.31],
            cell_temperatures: vec![20.0],
            ambient_temperature: 21.0,
            power_temperature: 22.0,
            current,
            pack_voltage: 53.2,
            remaining_capacity_ah: 100.0,
            full_capacity_ah: 200.0,
            soc: 50.0,
            rated_capacity_ah: 200.0,
            cycles: 10,
            soh: 100.0,
            port_voltage: 53.2,
            current_offset_ma: None,
            idle_current_ma: None,
            energy_charged_kwh: None,
            energy_discharged_kwh: None,
        }
    }

    fn dir(name: &str, policy: &Policy) -> PathBuf {
        let d = std::env::temp_dir().join(format!("openbms-ai-live-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("ai-access.json"), policy.to_json()).unwrap();
        d
    }

    /// A regression aid next to the type boundary: the endpoint side reaches nothing of the app's state, connection,
    /// recorder or maintenance code.
    #[test]
    fn the_live_module_reaches_no_app_state() {
        let src = include_str!("ai_live.rs");
        let code = &src[..src.find("#[cfg(test)]\nmod tests").unwrap()];
        for word in [concat!("App", "State"), concat!("crate::", "control"), concat!("crate::", "bms_memory"), concat!("crate::", "firmware"), concat!("crate::", "ccl"), concat!("crate::", "maint"), concat!("crate::", "history"), concat!("with_", "conn")] {
            assert!(!code.contains(word), "{word}");
        }
    }

    #[test]
    fn check_replaces_an_exited_listener_and_retries_a_failed_start() {
        let mut slot = Some(false);
        reconcile(&mut slot, true, |r| *r, |r| assert!(!r), || Err("instance unavailable".into()));
        assert!(slot.is_none());
        reconcile(&mut slot, true, |r| *r, |_| unreachable!(), || Ok(true));
        assert_eq!(slot, Some(true));
    }

    #[test]
    fn pipe_worker_refuses_a_late_request_without_supervisor_intervention() {
        struct SlowRequest;
        impl std::io::Read for SlowRequest {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(10));
                let line = format!("{}\n", openbms_read::live::Request::Snapshot.line());
                buf[..line.len()].copy_from_slice(line.as_bytes());
                Ok(line.len())
            }
        }
        impl std::io::Write for SlowRequest {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> { panic!("late write") }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        pipe_exchange(SlowRequest, Instant::now() + Duration::from_millis(3), &Default::default(), |_, _| panic!("late response"));
    }

    #[test]
    fn another_process_changing_positions_invalidates_the_cached_label() {
        let dir = openbms_read::fixture::temp_dir("live-positions");
        let c = Cache::default();
        let stamp = dir.join(crate::ai_access::LOCK_FILE);
        let lock = std::fs::File::create_new(stamp).unwrap();
        lock.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(10)).unwrap();
        drop(lock);
        c.sync_labels(&dir);
        c.begin(1, Some("b".into()), Some(2));
        let other = crate::ai_access::hold_dir(&dir).unwrap();
        other.positions_changed(&Cache::default());
        drop(other);
        c.sync_labels(&dir);
        assert_eq!(c.copy().label, None);
        assert!(c.needs_label(1).is_some());
    }

    /// The layout is the link installation's: copied at the begin, replaced by an edit on the same link (removed members
    /// gone), kept over a new polling set, never taken for another installation, gone with the link.
    #[test]
    fn the_layout_follows_the_installations_edits_on_the_same_link() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.layout(1, "a", vec![vec![0, 1], vec![2]], vec![(0, 1)]);
        c.roster(1, &[0, 1, 2]);
        assert_eq!(c.copy().layout.map(|l| (l.groups, l.pairs)), Some((vec![vec![0, 1], vec![2]], vec![(0, 1)])));
        c.layout(1, "a", vec![vec![0]], vec![]);
        assert_eq!(c.copy().layout.map(|l| (l.groups, l.pairs)), Some((vec![vec![0]], vec![])));
        c.layout(1, "b", vec![vec![5]], vec![(5, 6)]);
        c.layout(2, "a", vec![vec![5]], vec![(5, 6)]);
        assert_eq!(c.copy().layout.map(|l| l.groups), Some(vec![vec![0]]), "another installation's or link's layout is not taken");
        c.begin(2, Some("a".into()), Some(1));
        assert_eq!(c.copy().layout, None);
    }

    /// A pack that leaves the polling set or whose board changes takes its answers and its pairs' results along: the
    /// pair does not come back from old answers, nor does a new board inherit the old one's note (review C8).
    #[test]
    fn a_pair_member_leaving_or_replaced_starts_fresh() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.layout(1, "a", vec![], vec![(1, 2)]);
        let feed = |c: &Cache, poll: u64| {
            for k in 0..4u64 {
                let at = Instant::now();
                c.pack(1, Some(poll), "rs485", 1, Some(&telemetry(-40.0)), None, Some(1_000_000 + 5_000 * k as i64), None, at);
                c.pack(1, Some(poll), "rs485", 2, Some(&telemetry(-25.0)), None, Some(1_000_500 + 5_000 * k as i64), None, at);
            }
        };
        let poll = c.roster(1, &[1, 2]);
        feed(&c, poll);
        assert_eq!(c.copy().pairs.last.len(), 1);
        c.roster(1, &[1]);
        let poll = c.roster(1, &[1, 2]);
        let g = c.copy();
        assert!(!g.pairs.samples.contains_key(&2) && g.pairs.last.is_empty(), "nothing of pack 2 from before");
        feed(&c, poll);
        c.board_changed(1, 2, false, Some(9));
        let g = c.copy();
        assert!(!g.pairs.samples.contains_key(&2) && g.pairs.last.is_empty(), "a new board starts without the old one's answers");
    }

    #[test]
    fn layout_starts_at_edit_time() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        let poll = c.roster(1, &[1, 2]);
        let t0 = Instant::now() - Duration::from_secs(71);
        for (k, minus) in [40.0, 16.0, 29.0, 29.0, 29.0].into_iter().enumerate() {
            for (a, i) in [(1, -40.0), (2, -minus)] {
                c.pack(1, Some(poll), "rs485", a, Some(&telemetry(i)), None, Some(1_000_000 + k as i64 * 10_000), None, t0 + Duration::from_secs(k as u64 * 10));
            }
        }
        c.layout(1, "a", vec![], vec![(1, 2)]);
        let result = openbms_read::live::snapshot(&c.copy(), &all(), Instant::now());
        assert_eq!(result["pairs"][0]["share_pct"], 72.5);
        assert!(result["pairs"][0]["weak"].is_null());
    }

    /// Every pack answer feeds the pair check at its read time; a pair taken out of the layout loses its last result
    /// (a pair set up again starts without the old note), and a new link starts empty.
    #[test]
    fn pack_answers_feed_the_pair_check_and_a_removed_pair_starts_fresh() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.layout(1, "a", vec![], vec![(1, 2)]);
        let poll = c.roster(1, &[1, 2]);
        let t0 = Instant::now();
        for k in 0..4u64 {
            let at = t0 + Duration::from_secs(5 * k);
            c.pack(1, Some(poll), "rs485", 1, Some(&telemetry(-40.0)), None, Some(1_000_000 + 5_000 * k as i64), None, at);
            c.pack(1, Some(poll), "rs485", 2, Some(&telemetry(-25.0)), None, Some(1_000_500 + 5_000 * k as i64), None, at);
        }
        let g = c.copy();
        assert_eq!(g.pairs.samples.get(&1).map(Vec::len), Some(4));
        assert_eq!(g.pairs.last.iter().map(|x| (x.plus, x.weak)).collect::<Vec<_>>(), vec![(1, Some(2))]);
        c.layout(1, "a", vec![], vec![]);
        assert!(c.copy().pairs.last.is_empty(), "a removed pair's result is cleared");
        c.begin(2, Some("a".into()), Some(1));
        assert_eq!(c.copy().pairs, openbms_read::live::PairLive::default());
    }

    #[test]
    fn first_poll_of_a_rostered_pack_keeps_the_verdict_even_if_silent() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), None);
        let policy = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        for bank in [Bank::Confirmed, Bank::Unverifiable, Bank::Foreign] {
            let poll = c.roster(1, &[0, 1]);
            let (_, rev) = c.packs_of(1).unwrap();
            c.set_bank(1, rev, bank);
            c.pack(1, Some(poll), "can", 0, Some(&telemetry(1.0)), None, None, None, Instant::now());
            c.pack(1, Some(poll), "can", 1, None, None, None, None, Instant::now());
            let g = c.copy();
            assert_eq!((g.bank, g.rev), (bank, rev));
            assert_eq!(openbms_read::live::snapshot(&g, &policy, Instant::now())["live"] == "ok", bank != Bank::Foreign);
        }
    }

    #[test]
    fn a_replaced_poller_of_the_same_link_writes_nothing_and_the_first_system_read_stays() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        // the master's values read once right after connecting, before polling starts
        c.system(1, None, "can", None, Instant::now());
        let old = c.roster(1, &[1]);
        let new = c.roster(1, &[1]);
        assert_ne!(old, new);
        c.pack(1, Some(old), "rs485", 1, Some(&telemetry(9.0)), None, None, None, Instant::now());
        assert!(c.copy().packs.is_empty(), "the stopped poller's in-flight answer");
        c.pack(1, Some(new), "rs485", 1, Some(&telemetry(9.0)), None, None, None, Instant::now());
        assert_eq!(c.copy().packs.len(), 1);
        assert!(c.copy().system.attempted.is_some(), "the initial system read survives the new polling set");
    }

    #[test]
    fn a_lifecycle_change_drops_the_label_until_it_is_looked_up_again() {
        let c = Cache::default();
        c.begin(1, Some("b".into()), None);
        let (inst, rev) = c.needs_label(1).unwrap();
        assert_eq!(inst, "b");
        c.begin_label(1, rev, Some(2));
        assert_eq!(c.needs_label(1), None, "once per link");
        c.relabel();
        assert_eq!(c.copy().label, None, "no stale number shown");
        let (_, rev2) = c.needs_label(1).unwrap();
        // a lookup started before another lifecycle change is not stored
        c.relabel();
        c.begin_label(1, rev2, Some(9));
        assert_eq!(c.copy().label, None);
    }

    #[test]
    fn a_late_answer_of_the_old_link_is_dropped() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.roster(1, &[1]);
        c.begin(2, Some("b".into()), Some(2));
        // the poll thread of link 1 still delivers bank A's answer
        c.pack(1, None, "rs485", 1, Some(&telemetry(9.0)), None, None, None, Instant::now());
        let g = c.copy();
        assert_eq!((g.link, g.installation.as_deref()), (2, Some("b")));
        assert!(g.packs.is_empty());
        // and an old polling set's pack outside the new roster too
        c.roster(2, &[3]);
        c.pack(2, None, "rs485", 1, Some(&telemetry(9.0)), None, None, None, Instant::now());
        assert!(c.copy().packs.is_empty());
    }

    const FULL_168: [u8; 21] = [0x45, 0x58, 0x54, 0x05, 0x10, 0x06, 0x0D, 0x01, 0x06, 0x08, 0xDF, 0xEC, 0x54, 0x1B, 0xB3, 0x19, 0xD0, 0x39, 0xFE, 0x00, 0x7F];

    fn proven() -> ExtSeen {
        ExtSeen::Proven(openbms_proto::ExtInfo::parse(&FULL_168).unwrap())
    }

    fn linked(c: &Cache, roster: &[u8]) -> u64 {
        c.begin(1, Some("a".into()), Some(1));
        c.roster(1, roster)
    }

    #[test]
    fn invalidation_alone_revokes_roster_confirmation() {
        for token in [Some(8), None] {
            let c = Cache::default();
            let poll = linked(&c, &[2]);
            c.board_changed(1, 2, true, Some(7));
            assert!(c.bound(1, 2, 7));
            c.set_bank(1, c.copy().rev, Bank::Confirmed);
            c.board_changed(1, 2, false, token);
            // The endpoint takes only the cache lock. Even before a separate refresh it must see no confirmation.
            c.pack(1, Some(poll), "rs485", 2, None, None, None, None, Instant::now());
            let g = c.copy();
            assert_eq!(g.bank, Bank::Unconfirmed);
            let only = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Default::default() };
            assert_eq!(openbms_read::live::snapshot(&g, &only, Instant::now())["live"], "out_of_scope");
        }
    }

    #[test]
    fn an_observation_of_an_old_polling_set_or_link_is_dropped() {
        let c = Cache::default();
        let old = linked(&c, &[1]);
        let t = c.ticket(1, Some(old), 1).unwrap();
        let new = c.roster(1, &[1]);
        assert_ne!(old, new);
        assert!(!c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0), "the old poll token");
        assert!(c.ticket(1, Some(old), 1).is_none());
        let t = c.ticket(1, Some(new), 1).unwrap();
        c.begin(2, Some("a".into()), Some(1));
        assert!(!c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0), "the old link");
        assert!(c.copy().meta.is_empty(), "a new link starts empty");
    }

    #[test]
    fn a_late_result_of_the_old_board_is_dropped_even_with_the_same_build() {
        let c = Cache::default();
        linked(&c, &[2]);
        // the probe starts on board A, the board is swapped (same build) before the answer lands
        let t = c.ticket(1, None, 2).unwrap();
        c.board_changed(1, 2, false, Some(7));
        assert!(!c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0));
        assert!(c.copy().meta[&2].firmware.ext.is_none());
        // the new board's own probe lands
        let t = c.ticket(1, None, 2).unwrap();
        assert!(c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0));
    }

    #[test]
    fn a_blank_string2_then_the_returning_board_needs_a_new_binding() {
        let c = Cache::default();
        linked(&c, &[3]);
        c.board_changed(1, 3, true, Some(7));
        c.bound(1, 3, 7);
        let t = c.ticket(1, None, 3).unwrap();
        c.device(&t, Some((16, 6)), Some(Some(3)), ObsSource::Scan, Instant::now(), 0);
        let m = c.copy().meta[&3].clone();
        assert!(m.board.checked(&m.firmware.oem.as_ref().unwrap().ticket));
        // a blank String 2 after a real one: everything of the board goes
        c.board_changed(1, 3, false, Some(7));
        let m = c.copy().meta[&3].clone();
        assert_eq!((m.firmware.oem.is_none(), m.board.bound), (true, None));
        // the board returns: another revision, unbound until its serial read binds it again
        c.board_changed(1, 3, false, Some(7));
        let t = c.ticket(1, None, 3).unwrap();
        c.device(&t, Some((16, 6)), None, ObsSource::Scan, Instant::now(), 0);
        let m = c.copy().meta[&3].clone();
        assert!(!m.board.checked(&t));
        c.bound(1, 3, 7);
        let m = c.copy().meta[&3].clone();
        assert!(m.board.checked(&t), "bound at the same revision");
    }

    #[test]
    fn a_scan_before_the_first_serial_stays_unbound() {
        let c = Cache::default();
        linked(&c, &[0]);
        let t = c.ticket(1, None, 0).unwrap();
        c.device(&t, Some((16, 6)), Some(None), ObsSource::Scan, Instant::now(), 0);
        // the first real String 2, then the bank binds it
        c.board_changed(1, 0, true, Some(7));
        c.bound(1, 0, 7);
        let m = c.copy().meta[&0].clone();
        let oem = m.firmware.oem.as_ref().expect("kept, live only");
        assert!(!m.board.checked(&oem.ticket), "board_checked stays false");
    }

    #[test]
    fn metadata_of_a_foreign_address_changes_no_answer_fact() {
        let c = Cache::default();
        let poll = linked(&c, &[1]);
        c.pack(1, Some(poll), "rs485", 1, Some(&telemetry(1.0)), None, None, None, Instant::now());
        let policy = Policy { enabled: true, ..Policy::default() };
        let before = openbms_read::live::snapshot(&c.copy(), &policy, Instant::now());
        // a scan found address 9, outside the roster
        let t = c.ticket(1, None, 9).unwrap();
        c.device(&t, Some((16, 6)), None, ObsSource::Scan, Instant::now(), 0);
        let g = c.copy();
        assert!(g.meta.contains_key(&9) && !g.packs.contains_key(&9));
        let after = openbms_read::live::snapshot(&g, &policy, Instant::now());
        for k in ["connected", "roster", "all_fresh_for_comparison", "packs"] {
            assert_eq!(before[k], after[k], "{k}");
        }
    }

    #[test]
    fn a_late_read_back_with_an_older_seq_is_dropped() {
        let c = Cache::default();
        linked(&c, &[1]);
        let early = c.ticket(1, None, 1).unwrap();
        let late = c.ticket(1, None, 1).unwrap();
        assert!(c.can_code(&late, Some(3), Instant::now(), 0));
        c.can_code(&early, Some(5), Instant::now(), 0);
        assert_eq!(c.copy().meta[&1].firmware.can.as_ref().unwrap().value, Ok(Some(3)));
    }

    #[test]
    fn the_masters_board_change_drops_its_system_values() {
        let c = Cache::default();
        linked(&c, &[0, 1]);
        c.system(1, None, "can", None, Instant::now());
        c.board_changed(1, 1, false, Some(7));
        assert!(c.copy().system.attempted.is_some(), "a slave's change leaves the master's values");
        c.board_changed(1, 0, false, Some(7));
        assert!(c.copy().system.attempted.is_none());
    }

    /// The producer spy: the ticket is taken before the producer's own exchange, which runs exactly once (the cache asks
    /// nothing); a board change during the exchange drops its answer.
    #[test]
    fn a_producer_runs_its_exchange_once_with_the_ticket_taken_before() {
        let c = Cache::default();
        linked(&c, &[4]);
        let mut calls = 0;
        let r = c.observed(1, 4, || {
            calls += 1;
            // the board is swapped while the answer is on its way
            c.board_changed(1, 4, false, Some(7));
            "answer"
        }, |cache, t, _| {
            assert!(!cache.identity(t, proven(), ObsSource::PackProbe, Instant::now(), 0));
        });
        assert_eq!((r, calls), ("answer", 1));
        assert!(c.copy().meta[&4].firmware.ext.is_none());
        let mut calls = 0;
        c.observed(1, 4, || calls += 1, |cache, t, _| assert!(cache.identity(t, proven(), ObsSource::PackProbe, Instant::now(), 0)));
        assert_eq!(calls, 1);
        // on another link nothing is observed, and the exchange still runs once
        let mut calls = 0;
        c.observed(9, 4, || calls += 1, |_, _, _| panic!("no ticket on another link"));
        assert_eq!(calls, 1);
    }

    #[test]
    fn the_answers_text_never_enters_the_cache() {
        let info = openbms_proto::DeviceInfo { device_name: "PRIVNAME01".into(), firmware_version: "16.06".into(), can_protocol: "CAN:Victron".into() };
        assert_eq!(device_of(&info), (Some((16, 6)), Some(Some(3))));
        let odd = openbms_proto::DeviceInfo { device_name: "x".into(), firmware_version: "16.6".into(), can_protocol: "CAN:MUST".into() };
        assert_eq!(device_of(&odd), (None, Some(None)));
        assert_eq!(master_seen(&openbms_flash::maint::policy::Master::No0x64), ExtSeen::Negative(None));
        assert_eq!(master_seen(&openbms_flash::maint::policy::Master::Unknown), ExtSeen::Undecided);
        let i = openbms_proto::ExtInfo::parse(&FULL_168).unwrap();
        assert_eq!(info_seen(&i), ExtSeen::Proven(i));
    }

    /// The first real String 2 keeps the 0x51 numbers seen before it unbound, but not the 64/03 (the bank drops its
    /// finding too).
    #[test]
    fn the_first_binding_drops_the_identity_seen_before_it() {
        let c = Cache::default();
        linked(&c, &[0]);
        let t = c.ticket(1, None, 0).unwrap();
        c.device(&t, Some((16, 6)), None, ObsSource::Scan, Instant::now(), 0);
        c.identity(&t, proven(), ObsSource::MasterProfile, Instant::now(), 0);
        c.board_changed(1, 0, true, Some(7));
        let m = c.copy().meta[&0].clone();
        assert_eq!((m.firmware.oem.is_some(), m.firmware.ext.is_none(), m.board.changed), (true, true, false));
    }

    /// Leaving the polling set moves the address's revision on: a ticket from before (also without a polling set) is
    /// never accepted again, and the address comes back unbound.
    #[test]
    fn an_address_that_leaves_the_polling_set_keeps_a_growing_revision() {
        let c = Cache::default();
        linked(&c, &[1, 2]);
        c.bound(1, 2, 7);
        let t = c.ticket(1, None, 2).unwrap();
        let p = c.roster(1, &[1]);
        assert!(!c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0));
        c.roster(1, &[1, 2]);
        assert!(!c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0), "not after it came back either");
        let m = c.copy().meta[&2].clone();
        assert_eq!((m.board.rev, m.board.bound, m.board.changed), (1, None, true));
        let _ = p;
        // a scan ticket of an address never polled is moved on the same way
        let scan = c.ticket(1, None, 9).unwrap();
        c.roster(1, &[1]);
        assert!(!c.device(&scan, Some((16, 6)), None, ObsSource::Scan, Instant::now(), 0));
    }

    /// Each slot is acknowledged by its own seq only; a store write is checked against the binding it was copied under.
    #[test]
    fn slots_are_acknowledged_alone_and_a_lost_binding_is_seen() {
        let c = Cache::default();
        linked(&c, &[3]);
        c.board_changed(1, 3, true, Some(7));
        c.bound(1, 3, 7);
        let scan = c.ticket(1, None, 3).unwrap();
        c.device(&scan, Some((16, 6)), Some(Some(1)), ObsSource::Scan, Instant::now(), 0);
        let setting = c.ticket(1, None, 3).unwrap();
        c.can_code(&setting, Some(3), Instant::now(), 0);
        c.stored(1, 3, Slot::Can, setting.seq);
        let fw = c.copy().meta[&3].firmware.clone();
        assert_eq!((fw.oem.as_ref().unwrap().stored_seq, fw.can.as_ref().unwrap().stored_seq), (None, Some(setting.seq)));
        c.stored(1, 3, Slot::Oem, setting.seq);
        assert_eq!(c.copy().meta[&3].firmware.oem.as_ref().unwrap().stored_seq, None, "another slot's seq acknowledges nothing");
        let rev = c.copy().meta[&3].board.rev;
        assert!(c.still_bound(1, 3, rev, Slot::Oem, scan.seq));
        assert!(!c.still_bound(1, 3, rev, Slot::Can, scan.seq), "superseded");
        c.unbound(1, 3);
        assert!(!c.still_bound(1, 3, rev, Slot::Oem, scan.seq));
    }

    /// The app's 0x51 read for the OEM version: once per pack and connection, only on a bound board.
    #[test]
    fn the_oem_read_is_asked_once_per_board_and_link() {
        let c = Cache::default();
        let mut poll = linked(&c, &[5]);
        let info = openbms_proto::DeviceInfo { device_name: "x".into(), firmware_version: "16.06".into(), can_protocol: "CAN:Victron".into() };
        let sent = std::cell::Cell::new(0);
        // a fake exchange: counts each request that actually goes out (the check passed)
        let send = |go: &dyn Fn() -> bool| if go() { sent.set(sent.get() + 1); Sent::Sent(Some(info.clone())) } else { Sent::NotSent };
        assert!(!c.oem_read(1, poll, 5, send), "not before a binding");
        c.board_changed(1, 5, true, Some(7));
        c.bound(1, 5, 7);
        assert!(c.oem_read(1, poll, 5, send));
        assert_eq!(c.copy().meta[&5].firmware.oem.as_ref().unwrap().value, Ok((16, 6)));
        assert!(!c.oem_read(1, poll, 5, send), "once");
        // the address leaves the polling set and comes back, bound again with the same board: not asked again
        c.roster(1, &[]);
        poll = c.roster(1, &[5]);
        c.bound(1, 5, 7);
        c.meta_clear_oem(5);
        assert!(!c.oem_read(1, poll, 5, send));
        // another board at the address on the same link: asked
        c.board_changed(1, 5, false, Some(8));
        c.bound(1, 5, 8);
        assert!(c.oem_read(1, poll, 5, send));
        assert_eq!(sent.get(), 2, "one physical request per board");
        assert!(!c.oem_read(2, poll, 5, send), "another link");
    }

    /// The claim is checked again right before sending (under the connection lock in production): a stop, a new
    /// polling set or a blank board between the claim and the request sends nothing, and the board is asked later.
    #[test]
    fn an_oem_read_whose_claim_no_longer_holds_is_not_sent() {
        let c = Cache::default();
        let poll = linked(&c, &[5]);
        c.board_changed(1, 5, true, Some(7));
        c.bound(1, 5, 7);
        let sent = std::cell::Cell::new(0);
        // a new polling set meanwhile
        assert!(!c.oem_read(1, poll, 5, |go| {
            c.roster(1, &[5]);
            if go() { sent.set(sent.get() + 1); Sent::Sent(None) } else { Sent::NotSent }
        }));
        let poll = c.copy().poll;
        c.bound(1, 5, 7);
        // a blank board meanwhile
        assert!(!c.oem_read(1, poll, 5, |go| {
            c.board_changed(1, 5, false, None);
            if go() { sent.set(sent.get() + 1); Sent::Sent(None) } else { Sent::NotSent }
        }));
        assert_eq!(sent.get(), 0);
        // the board returns and is bound again: its reservation was released, so it is asked
        c.board_changed(1, 5, false, Some(7));
        c.bound(1, 5, 7);
        assert!(c.oem_read(1, poll, 5, |go| { assert!(go()); sent.set(sent.get() + 1); Sent::Sent(None) }));
        assert_eq!(sent.get(), 1);
    }

    /// Under a restricted scope only addresses the bank verdict covers are shown, and none whose board changed until a
    /// serial read binds the new one; the same rule applies to a received snapshot narrowed before publication.
    /// The production order of a direct connection: pending list and notification switch at connect, then the polling
    /// sets: both survive every roster change of the link and go with a new link.
    #[test]
    fn the_pending_list_and_the_switch_survive_the_polling_sets() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.pending(1, "a", vec![openbms_read::live::PendingLive { address: 3, release: "16.06.13", since: 5 }]);
        c.notify_enabled(Some(1), "a", true);
        for roster in [&[1u8][..], &[1, 2]] {
            c.roster(1, roster);
            let g = c.copy();
            assert_eq!((g.pending.as_ref().map(|p| p.1.len()), g.notify.enabled), (Some(1), Some(true)), "{roster:?}");
        }
        c.begin(2, Some("a".into()), Some(1));
        let g = c.copy();
        assert_eq!((g.pending.is_none(), g.notify.enabled), (true, None));
    }

    /// Before the bank published its part, eligibility is unknown, not true.
    #[test]
    fn eligibility_is_unknown_until_the_bank_spoke() {
        let c = Cache::default();
        linked(&c, &[1]);
        c.notify_enabled(Some(1), "a", true);
        let all = Policy { enabled: true, ..Policy::default() };
        let n = |c: &Cache| openbms_read::live::snapshot(&c.copy(), &all, Instant::now())["notifications"].clone();
        assert_eq!((n(&c)["eligible"].clone(), n(&c)["can_unchecked"].clone()), (serde_json::Value::Null, serde_json::Value::Null));
        let (_, rev) = c.packs_of(1).unwrap();
        c.bank_publish(1, rev, None, Bank::Confirmed, (false, false), Default::default());
        assert_eq!(n(&c)["eligible"], true);
    }

    /// The bank's verdict, notification status and board states land in one write: an older polling set's changes none.
    #[test]
    fn the_banks_publication_is_one_write() {
        let c = Cache::default();
        linked(&c, &[1]);
        let (_, rev) = c.packs_of(1).unwrap();
        let boards: std::collections::BTreeMap<u8, openbms_read::live::BoardLive> = [(1, openbms_read::live::BoardLive { verdict: "known", why: None, serial_state: "real", canonical: None })].into();
        c.bank_publish(1, rev + 1, None, Bank::Confirmed, (false, false), boards.clone());
        let g = c.copy();
        assert_eq!((g.bank, g.notify.none_confirmed, g.boards.len()), (Bank::Unconfirmed, None, 0));
        c.bank_publish(1, rev, None, Bank::Confirmed, (false, true), boards);
        let g = c.copy();
        assert_eq!((g.bank, g.notify.none_confirmed, g.boards.len()), (Bank::Confirmed, Some(true), 1));
    }

    /// A retired polling set's answer times never land on the next one.
    #[test]
    fn a_retired_polls_timing_is_dropped() {
        let c = Cache::default();
        let old = linked(&c, &[1]);
        let new = c.roster(1, &[1, 2]);
        let l = openbms_transport::timing::Latency::new(true);
        c.timing(1, old, timing_of(&l));
        assert!(c.copy().timing.is_none());
        c.timing(1, new, timing_of(&l));
        assert!(c.copy().timing.is_some());
    }

    /// The poll thread's answer times are this link's only and carry no text.
    #[test]
    fn the_link_timing_is_the_links_own() {
        let c = Cache::default();
        linked(&c, &[1]);
        let all = Policy { enabled: true, ..Policy::default() };
        let snap = |c: &Cache| openbms_read::live::snapshot(&c.copy(), &all, Instant::now());
        assert!(snap(&c)["link_timing"].is_null());
        let mut l = openbms_transport::timing::Latency::new(true);
        for ms in [40, 50, 60, 70, 80, 90] {
            l.record(openbms_transport::timing::Class::Ascii, std::time::Duration::from_millis(ms));
        }
        let poll = c.copy().poll;
        c.timing(2, poll, timing_of(&l));
        assert!(snap(&c)["link_timing"].is_null(), "another link's");
        c.timing(1, poll, timing_of(&l));
        let t = snap(&c)["link_timing"].clone();
        assert_eq!(t["adaptive"], true);
        let ascii = t["classes"].as_array().unwrap().iter().find(|x| x["class"] == "ascii").unwrap().clone();
        assert_eq!((ascii["samples"].as_u64(), ascii["max_ms"].as_u64()), (Some(6), Some(90)));
        assert!(ascii["budget_ms"].is_u64());
    }

    /// Notifications are eligible only with the switch on and the bank's checks passed, for this link alone; a link
    /// without an installation says nothing.
    #[test]
    fn the_notification_status_is_the_links_own() {
        let c = Cache::default();
        linked(&c, &[1]);
        let (_, rev) = c.packs_of(1).unwrap();
        c.set_bank(1, rev, Bank::Confirmed);
        let all = Policy { enabled: true, ..Policy::default() };
        let n = |c: &Cache| openbms_read::live::snapshot(&c.copy(), &all, Instant::now())["notifications"].clone();
        assert_eq!((n(&c)["enabled"].clone(), n(&c)["eligible"].clone()), (serde_json::Value::Null, serde_json::Value::Null), "not given yet");
        c.notify_enabled(Some(1), "a", true);
        c.bank_publish(1, rev, None, Bank::Confirmed, (false, false), Default::default());
        assert_eq!(n(&c)["eligible"], true);
        c.bank_publish(1, rev, None, Bank::Confirmed, (false, true), Default::default());
        assert_eq!((n(&c)["none_confirmed"].as_bool(), n(&c)["eligible"].as_bool()), (Some(true), Some(false)));
        // another link's, an older polling set's or another installation's change is dropped
        c.bank_publish(2, rev, None, Bank::Confirmed, (false, false), Default::default());
        c.bank_publish(1, rev + 7, None, Bank::Confirmed, (false, false), Default::default());
        c.notify_enabled(Some(1), "b", false);
        assert_eq!((n(&c)["none_confirmed"].as_bool(), n(&c)["enabled"].as_bool()), (Some(true), Some(true)));
        // the switch changed in the settings (no link given: the running connection of that installation)
        c.notify_enabled(None, "a", false);
        assert_eq!(n(&c)["enabled"], false);
        c.begin(2, None, None);
        assert!(n(&c).is_null(), "„Nur ansehen“ notifies nothing");
    }

    /// The open bootloader records are this link's installation's only: a refresh for another link or installation is
    /// dropped, a later one replaces the list (a clear removes it), and a hidden link shows nothing of them.
    #[test]
    fn the_open_bootloader_records_are_shown_for_their_own_link_and_installation() {
        let c = Cache::default();
        linked(&c, &[1]);
        let (_, rev) = c.packs_of(1).unwrap();
        c.set_bank(1, rev, Bank::Confirmed);
        let all = Policy { enabled: true, ..Policy::default() };
        let snap = |c: &Cache, p: &Policy| openbms_read::live::snapshot(&c.copy(), p, Instant::now());
        assert!(snap(&c, &all)["pending_bootloader"].is_null(), "unknown until the store gave them");
        let rec = |a: u8| openbms_read::live::PendingLive { address: a, release: "16.06.13", since: 5 };
        c.pending(2, "a", vec![rec(3)]);
        c.pending(1, "b", vec![rec(3)]);
        assert!(snap(&c, &all)["pending_bootloader"].is_null(), "another link's or installation's");
        c.pending(1, "a", vec![rec(3), rec(4)]);
        let addresses = |v: &serde_json::Value| v["pending_bootloader"].as_array().unwrap().iter().map(|p| p["address"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(addresses(&snap(&c, &all)), vec![3, 4]);
        assert_eq!(snap(&c, &all)["pending_bootloader"][0]["release"], "16.06.13");
        c.pending(1, "a", vec![rec(4)]);
        assert_eq!(addresses(&snap(&c, &all)), vec![4], "a cleared record is gone");
        let other = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["b".into()].into() }, ..Policy::default() };
        assert!(snap(&c, &other).get("pending_bootloader").is_none(), "a hidden link says nothing");
        c.begin(2, Some("a".into()), Some(1));
        assert!(snap(&c, &all)["pending_bootloader"].is_null(), "a new link starts unknown");
    }

    #[test]
    fn restricted_scope_shows_firmware_only_of_covered_addresses() {
        let c = Cache::default();
        let poll = linked(&c, &[1]);
        let (_, rev) = c.packs_of(1).unwrap();
        c.set_bank(1, rev, Bank::Confirmed);
        c.pack(1, Some(poll), "rs485", 1, Some(&telemetry(1.0)), None, None, None, Instant::now());
        for a in [1, 9] {
            let t = c.ticket(1, None, a).unwrap();
            c.device(&t, Some((16, 6)), None, ObsSource::Scan, Instant::now(), 0);
        }
        let only_a = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        let all = Policy { enabled: true, ..Policy::default() };
        let addresses = |v: &serde_json::Value| v["firmware"].as_array().unwrap().iter().map(|e| e["address"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(addresses(&openbms_read::live::snapshot(&c.copy(), &all, Instant::now())), vec![1, 9]);
        assert_eq!(addresses(&openbms_read::live::snapshot(&c.copy(), &only_a, Instant::now())), vec![1], "outside the verdict");
        // the board at 1 is swapped: hidden at once, before any reclassification
        c.board_changed(1, 1, false, Some(7));
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0);
        assert_eq!(openbms_read::live::snapshot(&c.copy(), &only_a, Instant::now())["live"], "out_of_scope");
        // Even when the bank itself is visible (CAN), the swapped board still needs a binding.
        c.set_bank(1, rev, Bank::Unverifiable);
        assert!(addresses(&openbms_read::live::snapshot(&c.copy(), &only_a, Instant::now())).is_empty());
        // a full-scope body narrowed before it is sent or published
        let mut v = openbms_read::live::snapshot(&c.copy(), &all, Instant::now());
        openbms_read::live::narrow(&mut v, &only_a);
        assert!(addresses(&v).is_empty());
        let mut reads = vec![only_a.clone(), all.clone()];
        let body: serde_json::Value = serde_json::from_str(&respond(&c, openbms_read::live::Request::Snapshot, || Ok(reads.pop().unwrap()))).unwrap();
        assert!(addresses(&body).is_empty(), "narrowed between copy and send");
        c.bound(1, 1, 7);
        assert_eq!(addresses(&openbms_read::live::snapshot(&c.copy(), &only_a, Instant::now())), vec![1]);
    }

    #[test]
    fn a_hidden_answer_is_the_same_whatever_the_cache_holds() {
        let c = Cache::default();
        linked(&c, &[1]);
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0);
        let only_b = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["b".to_string()].into() }, ..Policy::default() };
        let full = openbms_read::live::snapshot(&c.copy(), &only_b, Instant::now());
        let empty = openbms_read::live::snapshot(&Generation::default(), &only_b, Instant::now());
        assert_eq!(full, empty);
        assert_eq!(full, openbms_read::live::hidden());
    }

    #[test]
    fn a_policy_narrowed_between_copy_and_send_rebuilds_the_body() {
        let c = Cache::default();
        linked(&c, &[1]);
        let all = Policy { enabled: true, ..Policy::default() };
        let only_b = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["b".to_string()].into() }, ..Policy::default() };
        let mut reads = vec![only_b, all].into_iter().rev().collect::<Vec<_>>();
        let body = respond(&c, openbms_read::live::Request::Snapshot, || Ok(reads.pop().unwrap()));
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["live"], "out_of_scope");
        let mut reads = vec![Policy { enabled: true, ..Policy::default() }];
        let mut first = true;
        let off = respond(&c, openbms_read::live::Request::Snapshot, || if std::mem::take(&mut first) { Ok(reads.pop().unwrap()) } else { Err(openbms_read::error::Fail::new(openbms_read::error::Code::NotEnabled, 0)) });
        assert_eq!(off, "{\"error\":\"not_enabled\"}", "switched off meanwhile");
    }

    #[test]
    fn the_endpoint_answers_only_while_access_is_on_and_only_sanitized() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.roster(1, &[1, 2]);
        c.pack(1, None, "rs485", 1, Some(&telemetry(5.0)), None, None, None, Instant::now());
        let off = dir("off", &Policy::default());
        assert_eq!(response(&c, &off, openbms_read::live::Request::Snapshot), "{\"error\":\"not_enabled\"}");
        let on = dir("on", &Policy { enabled: true, ..Policy::default() });
        let v: serde_json::Value = serde_json::from_str(&response(&c, &on, openbms_read::live::Request::Snapshot)).unwrap();
        assert_eq!(v["installation_label"], "Installation 1");
        assert_eq!(v["packs"][1]["state"], "waiting");
        assert_eq!(v["packs"][0]["alarm_coverage"], "unknown", "the status read failed");
        let only_b = dir("only-b", &Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["b".to_string()].into() }, ..Policy::default() });
        let v: serde_json::Value = serde_json::from_str(&response(&c, &only_b, openbms_read::live::Request::Snapshot)).unwrap();
        assert_eq!(v["live"], "out_of_scope");
        assert!(v.get("packs").is_none());
    }

    /// The reader's `live_state` through the real endpoint: the app builds the body under its policy file (all
    /// installations), the MCP call was admitted under a restricted one, and the tool narrows what it received.
    #[cfg(unix)]
    #[test]
    fn the_readers_live_state_narrows_what_the_endpoint_sent() {
        let data = dir("narrow", &Policy { enabled: true, ..Policy::default() });
        let ep = std::env::temp_dir().join(format!("oai-n-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ep);
        let cache = Arc::new(Cache::default());
        cache.begin(1, Some("a".into()), Some(1));
        let poll = cache.roster(1, &[1]);
        let (_, rev) = cache.packs_of(1).unwrap();
        cache.set_bank(1, rev, Bank::Confirmed);
        cache.pack(1, Some(poll), "rs485", 1, Some(&telemetry(1.0)), None, None, None, Instant::now());
        for a in [1, 9] {
            let t = cache.ticket(1, None, a).unwrap();
            cache.device(&t, Some((16, 6)), None, ObsSource::Scan, Instant::now(), 0);
        }
        let r = start(cache.clone(), data.clone(), Some(ep.clone())).unwrap();
        let ctx = |policy: Policy| openbms_read::mcp::ctx::Ctx {
            root: openbms_read::db::DataRoot::at(&data), policy, deadline: openbms_read::db::Deadline::after(Duration::from_secs(2)), shown: Default::default(),
            live: Some(ep.clone()), interrupts: Default::default(), overran: Default::default(),
        };
        let addresses = |v: &serde_json::Value| v["firmware"].as_array().unwrap().iter().map(|e| e["address"].as_u64().unwrap()).collect::<Vec<_>>();
        let full = openbms_read::mcp::tools::live::live_state(&ctx(Policy { enabled: true, ..Policy::default() }), &serde_json::json!({})).unwrap();
        assert_eq!(addresses(&full.value), vec![1, 9]);
        let only_a = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        let narrowed = openbms_read::mcp::tools::live::live_state(&ctx(only_a), &serde_json::json!({})).unwrap();
        assert_eq!(addresses(&narrowed.value), vec![1]);
        stop(r);
    }

    const LIGHT_157: [u8; 21] = [0x45, 0x58, 0x54, 0x05, 0x10, 0x06, 0x0D, 0x01, 0x05, 0x07, 0xB0, 0xB2, 0x89, 0x16, 0x22, 0xF8, 0xDB, 0x39, 0x3A, 0x00, 0x2F];

    fn all() -> Policy {
        Policy { enabled: true, ..Policy::default() }
    }

    fn master_profile(kind: &'static str) -> MasterProfile {
        MasterProfile { kind, info: Some(openbms_proto::ExtInfo::parse(&FULL_168).unwrap()), gates: Some(Gates { write: Some(true), start: Some(false), power: None }), gates_stale: false }
    }

    /// The master's step at address 0 stands on its own (no system values needed); a slave's read is no master fact; a
    /// master's board change drops it with the profile and the marker; the default 1 is never put in.
    #[test]
    fn the_masters_facts_live_at_address_0_only() {
        let c = Cache::default();
        let poll = linked(&c, &[0, 1]);
        let snap = || openbms_read::live::snapshot(&c.copy(), &all(), Instant::now());
        assert!(snap()["master"].is_null());
        let t = c.ticket(1, None, 0).unwrap();
        c.diag(Section::CclStep, obs(t, Ok(Diag::CclStep(openbms_proto::CclStep { down: 4, up: 1, min: 1, max: 20 })), None, None, ObsSource::Read));
        assert_eq!(snap()["master"]["ccl"], serde_json::json!({ "status": "ok", "down_a": 4, "age_s": 0 }), "without any system sample");
        assert!(c.copy().system.attempted.is_none());
        // a marker read at a slave address is not the master's
        let slave = c.ticket(1, None, 1).unwrap();
        assert!(!c.master_marker(&slave, Ok(MarkerFacts { marker: Some("on"), slaves: Some(0), polling: None }), ObsSource::MarkerRead, Instant::now(), 0));
        // the profile, then a newer marker read: each with its own source and age
        let early = c.ticket(1, None, 0).unwrap();
        let late = c.ticket(1, None, 0).unwrap();
        assert!(c.master_marker(&late, Ok(MarkerFacts { marker: Some("off"), slaves: Some(2), polling: None }), ObsSource::MarkerRead, Instant::now(), 0));
        c.master_profile(&early, master_profile("patched"), ObsSource::MasterProfile, Instant::now(), 0);
        assert!(c.master_marker(&early, Ok(MarkerFacts { marker: Some("on"), slaves: Some(0), polling: None }), ObsSource::MasterProfile, Instant::now(), 0), "accepted, but older");
        let m = snap()["master"].clone();
        assert_eq!((m["kind"].as_str(), m["release"].as_str(), m["marker"].as_str(), m["slaves"].as_u64(), m["marker_source"].as_str()), (Some("patched"), Some("EMU1101-EXT Full 1.6.8"), Some("off"), Some(2), Some("marker_read")));
        assert_eq!((m["gates"]["write"].as_bool(), m["gates"]["power"].is_null(), m["marker_retained"].as_bool()), (Some(true), true, Some(false)));
        // a failed read of the step: its own status, no value; the master's board changes: everything of it goes
        let t = c.ticket(1, None, 0).unwrap();
        c.diag(Section::CclStep, obs(t, Err(FailKind::Silent), None, None, ObsSource::Read));
        assert_eq!(snap()["master"]["ccl"], serde_json::json!({ "status": "read_failed", "down_a": null, "age_s": 0 }));
        c.pack(1, Some(poll), "can", 0, Some(&telemetry(1.0)), None, None, None, Instant::now());
        c.board_changed(1, 0, false, Some(9));
        assert!(snap()["master"].is_null());
        // the step at a slave address is no section
        let v = openbms_read::live::section(&c.copy(), &all(), Instant::now(), 1, Section::CclStep);
        assert_eq!((v["status"].as_str(), v["reason"].as_str()), (Some("unsupported"), Some("master_only")));
    }

    /// The hard stop by the build: fixed by the image flag without Group0; configurable only with a Group0 read under
    /// the same build (inherited or explicit); a failed group write leaves it open; groups of another build go.
    #[test]
    fn the_hard_stop_follows_the_build_and_its_group0() {
        let c = Cache::default();
        let poll = linked(&c, &[1, 2]);
        let fw = |a: u64| openbms_read::live::snapshot(&c.copy(), &all(), Instant::now())["firmware"].as_array().unwrap().iter().find(|e| e["address"] == a).cloned().unwrap();
        let light = ExtSeen::Proven(openbms_proto::ExtInfo::parse(&LIGHT_157).unwrap());
        let t = c.ticket(1, None, 2).unwrap();
        c.identity(&t, light, ObsSource::PackProbe, Instant::now(), 0);
        assert_eq!((fw(2)["hard_stop"]["fixed_by_build"].as_bool(), fw(2)["hard_stop"]["effective"].as_bool()), (Some(true), Some(false)));
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0);
        assert_eq!(fw(1)["hard_stop"]["effective"], "unknown", "configurable, no Group0 yet");
        // Group0 with bit 7 (inherit): the build's default (Full 1.6.8: off)
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x80, Some(0), ObsSource::Read);
        let h = fw(1)["hard_stop"].clone();
        assert_eq!((h["choice"]["inherited"].as_bool(), h["effective"].as_bool(), h["build_default"].as_bool()), (Some(true), Some(false), Some(false)));
        // an explicit choice
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x40, Some(0), ObsSource::ReadBack);
        assert_eq!((fw(1)["hard_stop"]["choice"]["inherited"].as_bool(), fw(1)["hard_stop"]["effective"].as_bool()), (Some(false), Some(true)));
        // a group write whose outcome is open
        let t = c.ticket(1, None, 1).unwrap();
        c.groups_unverified(&t);
        assert_eq!(fw(1)["hard_stop"]["effective"], "unknown");
        // read again, then another build: the groups go with it
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x40, Some(0), ObsSource::Read);
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, ExtSeen::Proven(openbms_proto::ExtInfo::parse(&LIGHT_157).unwrap()), ObsSource::PackProbe, Instant::now(), 0);
        assert!(c.copy().meta[&1].groups.is_none());
        // the poll's own sighting, of this polling set only
        let t = c.ticket(1, Some(poll), 1).unwrap();
        assert!(c.hard_stop_seen(&t, 42));
        // a board swapped after the status came and before it was published keeps nothing of it
        let t = c.ticket(1, Some(poll), 2).unwrap();
        c.board_changed(1, 2, false, Some(5));
        assert!(!c.hard_stop_seen(&t, 43));
        assert_eq!((fw(1)["hard_stop"]["observed_on_link_t_ms"].as_i64(), c.copy().meta[&2].hard_stop_seen.is_none()), (Some(42), true));
    }

    fn access_obs(c: &Cache, address: u8) {
        let facts = openbms_proto::access::Facts { patch: openbms_proto::access::Patch::Version([1, 6]), flags: Some(0xFE), caps: Some(0x7F), group0: None, group7: None, address, installation: true, marker: None, base: None, slaves: None };
        let a = openbms_read::diag::Access { channel: Some("uart1"), decisions: openbms_proto::access::view(&facts), group0_known: false, group7_known: false, proof: "live", facts };
        let t = c.ticket(1, None, address).unwrap();
        c.diag(Section::Access, obs(t, Ok(Diag::Access(a)), None, None, ObsSource::Read));
    }

    /// The access decisions turn stale when one of their inputs changes: the address's groups, the master's marker or
    /// gates, the roster; another proof (identity) ends them.
    #[test]
    fn the_access_section_turns_stale_with_its_inputs() {
        let c = Cache::default();
        linked(&c, &[0, 1]);
        let status = |a: u8| openbms_read::live::section(&c.copy(), &all(), Instant::now(), a, Section::Access)["status"].as_str().map(String::from).unwrap();
        access_obs(&c, 1);
        assert_eq!(status(1), "ok");
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x01, Some(0), ObsSource::Read);
        assert_eq!(status(1), "stale");
        access_obs(&c, 1);
        let t = c.ticket(1, None, 0).unwrap();
        c.master_marker(&t, Ok(MarkerFacts { marker: Some("on"), slaves: Some(0), polling: None }), ObsSource::MarkerRead, Instant::now(), 0);
        assert_eq!(status(1), "stale", "the master's marker");
        access_obs(&c, 1);
        let t = c.ticket(1, None, 0).unwrap();
        c.master_profile(&t, master_profile("patched"), ObsSource::MasterProfile, Instant::now(), 0);
        assert_eq!(status(1), "stale", "the master's gates");
        access_obs(&c, 1);
        c.roster(1, &[0, 1, 2]);
        assert_eq!(status(1), "stale", "the roster's coverage");
        access_obs(&c, 1);
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0);
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, ExtSeen::Negative(None), ObsSource::PackProbe, Instant::now(), 0);
        assert_eq!(status(1), "not_read", "another proof");
    }

    fn clock_obs(c: &Cache, t: Ticket, year: u16) -> bool {
        c.diag(Section::Clock, obs(t, Ok(Diag::Clock(openbms_read::diag::Clock { time: openbms_proto::BmsTime { year, month: 1, day: 1, hour: 1, minute: 1, second: 1 } })), None, None, ObsSource::Read))
    }

    fn status_of(c: &Cache, a: u8, s: Section) -> String {
        openbms_read::live::section(&c.copy(), &all(), Instant::now(), a, s)["status"].as_str().unwrap().to_string()
    }

    /// One fence per slot (C3/A5): a result begun before the slot was invalidated, marked or emptied never lands, also
    /// in an empty slot; a newer good result first leaves no room for an older one.
    #[test]
    fn results_begun_before_an_invalidation_never_land() {
        let c = Cache::default();
        linked(&c, &[1, 2]);
        // the access view gathers its facts, the groups change meanwhile, then the view lands
        let view = c.ticket(1, None, 1).unwrap();
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x01, Some(0), ObsSource::Read);
        let facts = openbms_proto::access::Facts { patch: openbms_proto::access::Patch::Unknown, flags: None, caps: None, group0: None, group7: None, address: 1, installation: true, marker: None, base: None, slaves: None };
        let a = openbms_read::diag::Access { channel: Some("uart0"), decisions: openbms_proto::access::view(&facts), group0_known: false, group7_known: false, proof: "none", facts };
        assert!(!c.diag(Section::Access, obs(view, Ok(Diag::Access(a)), None, None, ObsSource::Read)), "begun before the groups changed");
        assert_eq!(status_of(&c, 1, Section::Access), "not_read");
        // a clock read started before a set whose read-back failed: the stale mark stays
        let read = c.ticket(1, None, 1).unwrap();
        assert!(clock_obs(&c, c.ticket(1, None, 1).unwrap(), 2030));
        let set = c.ticket(1, None, 1).unwrap();
        c.diag_unverified(&set, Section::Clock);
        assert!(!clock_obs(&c, read, 2031));
        assert_eq!(status_of(&c, 1, Section::Clock), "stale");
        // an unverified set of a slot never read fences it too
        let late = c.ticket(1, None, 2).unwrap();
        c.diag_unverified(&c.ticket(1, None, 2).unwrap(), Section::Clock);
        assert!(!clock_obs(&c, late, 2032), "an empty slot keeps its fence");
        // another build empties the build-keyed slots: a result begun under the old one never comes back
        let t = c.ticket(1, None, 2).unwrap();
        c.identity(&t, proven(), ObsSource::PackProbe, Instant::now(), 0);
        let before = c.ticket(1, None, 2).unwrap();
        let t = c.ticket(1, None, 2).unwrap();
        c.identity(&t, ExtSeen::Proven(openbms_proto::ExtInfo::parse(&LIGHT_157).unwrap()), ObsSource::PackProbe, Instant::now(), 0);
        assert!(!c.diag(Section::Memory, obs(before, Err(FailKind::Silent), None, None, ObsSource::Read)));
        // a newer good result first: the older one, finishing later, is refused
        let old = c.ticket(1, None, 2).unwrap();
        let new = c.ticket(1, None, 2).unwrap();
        assert!(c.diag(Section::Memory, obs(new, Err(FailKind::Refused), None, None, ObsSource::Read)));
        assert!(!c.diag(Section::Memory, obs(old, Err(FailKind::Silent), None, None, ObsSource::Read)));
        assert_eq!(openbms_read::live::section(&c.copy(), &all(), Instant::now(), 2, Section::Memory)["fail"], "refused");
    }

    /// A read whose session reads the first real String 2 at the address (C8/A2): its ticket, taken before, still counts
    /// for its section and groups; a later board change does not.
    #[test]
    fn a_read_that_finds_the_first_string2_keeps_its_result() {
        let c = Cache::default();
        linked(&c, &[1]);
        let t = c.ticket(1, None, 1).unwrap();
        c.board_changed(1, 1, true, Some(7));
        assert!(clock_obs(&c, t, 2030), "the session's own first sighting");
        assert!(c.groups(&t, 0x40, Some(0), ObsSource::Read));
        let t = c.ticket(1, None, 1).unwrap();
        c.board_changed(1, 1, false, Some(8));
        assert!(!clock_obs(&c, t, 2031), "another board");
        assert_eq!(status_of(&c, 1, Section::Clock), "not_read");
    }

    /// A verified Group0 change supersedes the full detection read made under the old one (C7), and a later write's
    /// read-back of the setting alone does not make it current again.
    #[test]
    fn a_verified_group0_change_leaves_the_full_detection_read_stale() {
        let c = Cache::default();
        linked(&c, &[1]);
        let p = openbms_proto::full_detect::Policy { setting: openbms_proto::full_detect::Setting::OEM, effective: openbms_proto::full_detect::Effective::Oem };
        let fd = Diag::FullDetection(openbms_read::diag::FullDetection { channel: "uart0", policy: p, limits: None, group0: Some(0x01), violations: vec![] });
        let t = c.ticket(1, None, 1).unwrap();
        c.diag(Section::FullDetection, obs(t, Ok(fd), None, None, ObsSource::Read));
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x01, Some(0), ObsSource::Read);
        assert_eq!(status_of(&c, 1, Section::FullDetection), "ok", "the same Group0");
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x03, Some(0), ObsSource::ReadBack);
        assert_eq!(status_of(&c, 1, Section::FullDetection), "stale");
        let t = c.ticket(1, None, 1).unwrap();
        c.diag_written(&t, Section::FullDetection, |_| {}, || None, Instant::now(), 0);
        assert_eq!(status_of(&c, 1, Section::FullDetection), "stale", "the policy's read-back names no Group0");
    }

    fn view_obs(t: Ticket) -> DiagObs {
        let facts = openbms_proto::access::Facts { patch: openbms_proto::access::Patch::Version([1, 6]), flags: Some(0xFE), caps: Some(0x7F), group0: None, group7: None, address: t.address, installation: true, marker: None, base: None, slaves: None };
        let a = openbms_read::diag::Access { channel: Some("uart1"), decisions: openbms_proto::access::view(&facts), group0_known: false, group7_known: false, proof: "live", facts };
        obs(t, Ok(Diag::Access(a)), None, None, ObsSource::Read)
    }

    #[test]
    fn r3_access_and_first_identity_in_either_order() {
        for first in [false, true] {
            let c = Cache::default();
            linked(&c, &[1]);
            let identify = || {
                let t = c.ticket(1, None, 1).unwrap();
                c.identity(&t, ExtSeen::Proven(openbms_proto::ExtInfo::parse(&LIGHT_157).unwrap()), ObsSource::PackProbe, Instant::now(), 0);
            };
            if first {
                identify();
            }
            let mut view = view_obs(c.ticket(1, None, 1).unwrap());
            if let Ok(Diag::Access(a)) = &mut view.obs.value {
                a.proof = "stored";
                a.facts.flags = None;
                a.facts.caps = None;
                a.decisions = openbms_proto::access::view(&a.facts);
            }
            assert!(c.diag(Section::Access, view));
            if !first {
                identify();
            }
            assert_eq!(status_of(&c, 1, Section::Access), "stale");
            assert!(c.copy().meta[&1].diag[&Section::Access].build.is_none());
        }
    }

    #[test]
    fn r3_groups_survive_their_own_identity_retry_only() {
        for nested in [true, false] {
            let c = Cache::default();
            linked(&c, &[1]);
            c.board_changed(1, 1, true, Some(7));
            c.bound(1, 1, 7);
            let old = c.ticket(1, None, 1).unwrap();
            c.identity(&old, ExtSeen::Undecided, ObsSource::PackProbe, Instant::now(), 0);
            let read = c.ticket(1, None, 1).unwrap();
            c.observed_in(1, 1, nested.then_some(read), proven, |cache, t, seen| {
                cache.identity(t, *seen, ObsSource::PackProbe, Instant::now(), 1);
            });
            c.groups(&read, 0x40, Some(0), ObsSource::Read);
            let g = c.copy();
            let groups = g.meta[&1].groups.as_ref();
            assert_eq!(groups.is_some(), nested);
            if let Some(o) = groups {
                assert_eq!(o.ticket, read);
                assert_eq!(o.value.unwrap().build, proven().info().copied());
            }
        }
    }

    /// Round 2, C2: access decisions computed from another identity than the one the cache observed for the address
    /// are never shown as current.
    #[test]
    fn r2_access_decisions_of_another_identity_are_stale() {
        let c = Cache::default();
        linked(&c, &[1]);
        let t = c.ticket(1, None, 1).unwrap();
        c.identity(&t, ExtSeen::Proven(openbms_proto::ExtInfo::parse(&LIGHT_157).unwrap()), ObsSource::PackProbe, Instant::now(), 0);
        let full = openbms_proto::access::Facts { patch: openbms_proto::access::Patch::Version([1, 6]), flags: Some(0xFE), caps: Some(0x7F), group0: None, group7: None, address: 1, installation: true, marker: None, base: None, slaves: None };
        let a = openbms_read::diag::Access { channel: Some("uart1"), decisions: openbms_proto::access::view(&full), group0_known: false, group7_known: false, proof: "live", facts: full };
        c.diag(Section::Access, obs(c.ticket(1, None, 1).unwrap(), Ok(Diag::Access(a)), None, None, ObsSource::Read));
        assert_eq!(status_of(&c, 1, Section::Access), "stale");
        let light = openbms_proto::access::Facts { patch: openbms_proto::access::Patch::Version([1, 5]), flags: Some(0x3A), caps: Some(0x2F), ..full };
        let a = openbms_read::diag::Access { channel: Some("uart1"), decisions: openbms_proto::access::view(&light), group0_known: false, group7_known: false, proof: "live", facts: light };
        c.diag(Section::Access, obs(c.ticket(1, None, 1).unwrap(), Ok(Diag::Access(a)), None, None, ObsSource::Read));
        assert_eq!(status_of(&c, 1, Section::Access), "ok");
    }

    /// Round 2, C3/N1: an input's effect starts when it is applied. A view that gathered its facts before the groups or
    /// the master's marker were applied never lands, whatever the order of the tickets.
    #[test]
    fn r2_a_view_begun_before_an_input_was_applied_never_lands() {
        let c = Cache::default();
        linked(&c, &[0, 1]);
        let groups = c.ticket(1, None, 1).unwrap();
        let view = c.ticket(1, None, 1).unwrap();
        c.groups(&groups, 0x01, Some(0), ObsSource::Read);
        assert!(!c.diag(Section::Access, view_obs(view)), "the groups' ticket is older, but they were applied after the view began");
        let marker = c.ticket(1, None, 0).unwrap();
        let view = c.ticket(1, None, 1).unwrap();
        c.master_marker(&marker, Ok(MarkerFacts { marker: Some("on"), slaves: Some(0), polling: None }), ObsSource::MarkerRead, Instant::now(), 0);
        assert!(!c.diag(Section::Access, view_obs(view)), "the master's marker");
        // the input's own section is unaffected: a view begun after it lands
        assert!(c.diag(Section::Access, view_obs(c.ticket(1, None, 1).unwrap())));
    }

    /// Round 2, C3: an open outcome never marks a newer result that already landed (both orders).
    #[test]
    fn r2_an_unverified_write_never_marks_a_newer_result() {
        let c = Cache::default();
        linked(&c, &[1]);
        let set = c.ticket(1, None, 1).unwrap();
        assert!(clock_obs(&c, c.ticket(1, None, 1).unwrap(), 2030));
        c.diag_unverified(&set, Section::Clock);
        assert_eq!(status_of(&c, 1, Section::Clock), "ok", "the read after the set stays current");
        let write = c.ticket(1, None, 1).unwrap();
        let t = c.ticket(1, None, 1).unwrap();
        c.groups(&t, 0x40, Some(0), ObsSource::Read);
        c.groups_unverified(&write);
        assert!(!c.copy().meta[&1].groups.as_ref().unwrap().value.unwrap().stale, "a newer groups read");
    }

    /// Round 2, C4/N2: a sighting asked before the first String 2 never lands after it (strict revision).
    #[test]
    fn r2_a_sighting_asked_before_the_first_serial_never_lands() {
        let c = Cache::default();
        let poll = linked(&c, &[1]);
        let t = c.ticket(1, Some(poll), 1).unwrap();
        c.board_changed(1, 1, true, Some(7));
        assert!(!c.hard_stop_seen(&t, 5));
    }

    /// Round 2, C8: an address that left and came back before its first real String 2 still counts that String 2 as
    /// its first identification, so the read that found it keeps its groups.
    #[test]
    fn r2_the_first_identification_after_a_roster_return() {
        let c = Cache::default();
        let _ = linked(&c, &[1]);
        c.ticket(1, None, 1);
        c.roster(1, &[]);
        c.roster(1, &[1]);
        let t = c.ticket(1, None, 1).unwrap();
        c.board_changed(1, 1, true, Some(7));
        assert!(c.groups(&t, 0x40, Some(0), ObsSource::Read));
        // a ticket from before the return is never one of the first identification
        let c = Cache::default();
        linked(&c, &[1]);
        let old = c.ticket(1, None, 1).unwrap();
        c.roster(1, &[]);
        c.roster(1, &[1]);
        c.board_changed(1, 1, true, Some(7));
        assert!(!c.groups(&old, 0x40, Some(0), ObsSource::Read));
    }

    /// Round 2, C12: fields kept from a read before the binding keep their provenance: the row is not board-checked.
    #[test]
    fn r2_kept_fields_keep_their_provenance() {
        let c = Cache::default();
        linked(&c, &[1]);
        let snap = |detail: bool| {
            let s = openbms_proto::soc_snapshot::parse(&(0..64).step_by(2).map(|i| u8::from_str_radix(&"01100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000"[i..i + 2], 16).unwrap()).collect::<Vec<_>>(), false).unwrap();
            let p = openbms_proto::full_detect::Policy { setting: openbms_proto::full_detect::Setting::OEM, effective: openbms_proto::full_detect::Effective::Oem };
            Diag::SocSnapshot(openbms_read::diag::Snapshot { snapshot: s, detail: detail.then_some(openbms_read::diag::Detail { policy: Some(p), limits: None, at_ms: 1 }) })
        };
        let checked = |c: &Cache| openbms_read::live::snapshot(&c.copy(), &all(), Instant::now())["firmware"][0]["board_checked"].as_bool();
        let t = c.ticket(1, None, 1).unwrap();
        c.diag(Section::SocSnapshot, obs(t, Ok(snap(true)), None, None, ObsSource::Read));
        c.board_changed(1, 1, true, Some(7));
        c.bound(1, 1, 7);
        c.diag(Section::SocSnapshot, obs(c.ticket(1, None, 1).unwrap(), Ok(snap(false)), None, None, ObsSource::Read));
        assert_eq!(checked(&c), Some(false), "the detail is from before the binding");
        c.diag(Section::SocSnapshot, obs(c.ticket(1, None, 1).unwrap(), Ok(snap(true)), None, None, ObsSource::Read));
        assert_eq!(checked(&c), Some(true), "read again with its detail");
        // a read-back of the setting alone keeps the limits and Group0 of the read before
        let p = openbms_proto::full_detect::Policy { setting: openbms_proto::full_detect::Setting::OEM, effective: openbms_proto::full_detect::Effective::Oem };
        let c = Cache::default();
        linked(&c, &[1]);
        let fd = Diag::FullDetection(openbms_read::diag::FullDetection { channel: "uart0", policy: p, limits: None, group0: Some(1), violations: vec![] });
        c.diag(Section::FullDetection, obs(c.ticket(1, None, 1).unwrap(), Ok(fd), None, None, ObsSource::Read));
        c.board_changed(1, 1, true, Some(7));
        c.bound(1, 1, 7);
        c.diag_written(&c.ticket(1, None, 1).unwrap(), Section::FullDetection, |_| {}, || None, Instant::now(), 0);
        assert_eq!(checked(&c), Some(false));
    }

    /// Round 2, C7: independent stale causes: a verified retry clears its own open outcome, never the Group0 change.
    #[test]
    fn r2_stale_causes_are_kept_apart() {
        let c = Cache::default();
        linked(&c, &[1]);
        let p = openbms_proto::full_detect::Policy { setting: openbms_proto::full_detect::Setting::OEM, effective: openbms_proto::full_detect::Effective::Oem };
        let fd = Diag::FullDetection(openbms_read::diag::FullDetection { channel: "uart0", policy: p, limits: None, group0: Some(0x01), violations: vec![] });
        c.diag(Section::FullDetection, obs(c.ticket(1, None, 1).unwrap(), Ok(fd), None, None, ObsSource::Read));
        c.groups(&c.ticket(1, None, 1).unwrap(), 0x03, Some(0), ObsSource::ReadBack);
        c.diag_unverified(&c.ticket(1, None, 1).unwrap(), Section::FullDetection);
        c.diag_written(&c.ticket(1, None, 1).unwrap(), Section::FullDetection, |_| {}, || None, Instant::now(), 0);
        assert_eq!(status_of(&c, 1, Section::FullDetection), "stale", "the Group0 change still holds");
    }

    /// Round 2, N3: a first identity of another build, applied before an older session's result, keeps that result out.
    #[test]
    fn r2_a_result_under_a_build_a_newer_identity_contradicts_never_lands() {
        let c = Cache::default();
        linked(&c, &[1]);
        let session = c.ticket(1, None, 1).unwrap();
        let probe = c.ticket(1, None, 1).unwrap();
        c.identity(&probe, ExtSeen::Proven(openbms_proto::ExtInfo::parse(&LIGHT_157).unwrap()), ObsSource::PackProbe, Instant::now(), 0);
        let full = openbms_proto::ExtInfo::parse(&FULL_168).unwrap();
        assert!(!c.diag(Section::Memory, obs(session, Err(FailKind::Silent), Some(full), None, ObsSource::Read)));
        assert_eq!(status_of(&c, 1, Section::Memory), "not_read");
        let mut d = obs(session, Ok(Diag::CclStep(openbms_proto::CclStep { down: 1, up: 1, min: 1, max: 20 })), Some(full), None, ObsSource::Read);
        d.obs.ticket.address = 1;
        assert!(!c.diag(Section::CclStep, d), "read under Full, the pack says Light");
    }

    /// A proof confirmed or revoked, and the master's board gone, leave the access decisions stale without another view
    /// (C5).
    #[test]
    fn proofs_and_the_master_are_inputs_of_the_access_decisions() {
        let c = Cache::default();
        linked(&c, &[0, 1]);
        access_obs(&c, 1);
        c.access_inputs_changed(1, 1);
        assert_eq!(status_of(&c, 1, Section::Access), "stale");
        access_obs(&c, 1);
        let t = c.ticket(1, None, 0).unwrap();
        c.master_profile(&t, master_profile("patched"), ObsSource::MasterProfile, Instant::now(), 0);
        access_obs(&c, 1);
        c.board_changed(1, 0, false, Some(9));
        assert_eq!(status_of(&c, 1, Section::Access), "stale", "the master's facts went");
    }

    /// The feed's source is known from its start (C6): before any sample a section it cannot carry says so.
    #[test]
    fn a_feed_is_a_feed_before_its_first_sample() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.source(1, "mqtt");
        let v = openbms_read::live::section(&c.copy(), &all(), Instant::now(), 1, Section::Memory);
        assert_eq!((v["status"].as_str(), v["reason"].as_str()), (Some("unsupported"), Some("feed_v1")));
        c.source(2, "rs485");
        assert_eq!(c.copy().source_kind, Some("mqtt"), "another link");
    }

    /// A hard-stop sighting of the board before the first serial is asked again of the identified one (C4).
    #[test]
    fn the_first_serial_drops_an_earlier_sighting() {
        let c = Cache::default();
        let poll = linked(&c, &[1]);
        let t = c.ticket(1, Some(poll), 1).unwrap();
        c.hard_stop_seen(&t, 5);
        c.board_changed(1, 1, true, Some(7));
        assert!(c.copy().meta[&1].hard_stop_seen.is_none());
    }

    /// The section answer, narrowed between copy and send: a restricted policy then answers like a section never read.
    #[test]
    fn a_section_answer_narrowed_between_copy_and_send() {
        let c = Cache::default();
        linked(&c, &[1]);
        let (_, rev) = c.packs_of(1).unwrap();
        c.set_bank(1, rev, Bank::Confirmed);
        let t = c.ticket(1, None, 9).unwrap();
        c.diag(Section::Clock, obs(t, Ok(Diag::Clock(openbms_read::diag::Clock { time: openbms_proto::BmsTime { year: 2030, month: 1, day: 1, hour: 1, minute: 1, second: 1 } })), None, None, ObsSource::Read));
        let only_a = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        let req = openbms_read::live::Request::Pack { address: 9, section: Section::Clock };
        let full: serde_json::Value = serde_json::from_str(&respond(&c, req, || Ok(all()))).unwrap();
        assert_eq!(full["status"], "ok");
        let mut reads = vec![only_a, all()];
        let body: serde_json::Value = serde_json::from_str(&respond(&c, req, || Ok(reads.pop().unwrap()))).unwrap();
        assert_eq!((body["status"].as_str(), body.get("values").is_none()), (Some("not_read"), true));
    }

    /// Protocol 2 through the real socket handler: the legacy line gets the version alone, a section request its answer
    /// (changing nothing: no exchange, no new token), a line outside the grammar no byte at all.
    #[cfg(unix)]
    #[test]
    fn the_endpoint_speaks_protocol_2_and_answers_the_legacy_line_with_its_version() {
        use std::io::{Read, Write};
        let data = dir("proto2", &Policy { enabled: true, ..Policy::default() });
        let ep = std::env::temp_dir().join(format!("oai-p2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ep);
        let cache = Arc::new(Cache::default());
        cache.begin(1, Some("a".into()), Some(1));
        cache.roster(1, &[0, 1]);
        let r = start(cache.clone(), data.clone(), Some(ep.clone())).unwrap();
        let raw = |line: &str| {
            let mut s = std::os::unix::net::UnixStream::connect(ep.join("live.sock")).unwrap();
            s.write_all(line.as_bytes()).unwrap();
            let mut out = vec![];
            s.read_to_end(&mut out).unwrap();
            out
        };
        let legacy: serde_json::Value = serde_json::from_slice(&raw(&format!("{}\n", openbms_read::live::LEGACY_REQUEST))).unwrap();
        assert_eq!(legacy, serde_json::json!({ "app_version": openbms_read::live::APP_VERSION, "protocol": 2 }));
        assert!(raw("{\"v\":2,\"get\":\"pack\",\"address\":1}\n").is_empty(), "outside the grammar: closed");
        let before = cache.copy();
        let d = || openbms_read::db::Deadline::after(Duration::from_secs(2));
        for s in Section::ALL {
            // within the endpoint's rate (4 a second)
            std::thread::sleep(Duration::from_millis(260));
            let v = openbms_read::live::fetch_request(Some(ep.clone()), &d(), openbms_read::live::Request::Pack { address: 1, section: s }).unwrap();
            assert_eq!((v["address"].as_u64(), v["section"].as_str(), v["installation"].as_str()), (Some(1), Some(s.as_str()), Some("a")));
        }
        let after = cache.copy();
        assert_eq!((before.token, before.seq, before.meta.len()), (after.token, after.seq, after.meta.len()), "a request takes no ticket and asks nothing");
        stop(r);
    }

    /// The endpoint never holds the cache lock while it writes: a stalled reader does not delay the poll thread.
    #[cfg(unix)]
    #[test]
    fn a_stalled_reader_does_not_block_the_writer_and_a_request_changes_nothing() {
        let data = dir("serve", &Policy { enabled: true, ..Policy::default() });
        let ep = std::env::temp_dir().join(format!("oai-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ep);
        let cache = Arc::new(Cache::default());
        cache.begin(1, Some("a".into()), Some(1));
        cache.roster(1, &[1]);
        let r = start(cache.clone(), data.clone(), Some(ep.clone())).unwrap();
        // a second start in the same folder does not serve
        assert!(start(cache.clone(), data.clone(), Some(ep.clone())).is_err());
        // a reader that connects and never sends
        let stalled = std::os::unix::net::UnixStream::connect(ep.join("live.sock")).unwrap();
        let t0 = Instant::now();
        for i in 0..200 {
            cache.pack(1, None, "rs485", 1, Some(&telemetry(i as f64)), None, None, None, Instant::now());
        }
        assert!(t0.elapsed() < Duration::from_millis(500));
        let before = cache.copy().token;
        let v = openbms_read::live::fetch(Some(ep.clone()), &openbms_read::db::Deadline::after(Duration::from_secs(2))).unwrap();
        assert_eq!(v["packs"][0]["values"]["current_a"], 199.0);
        assert_eq!(cache.copy().token, before, "a snapshot request changes nothing");
        drop(stalled);
        stop(r);
        assert!(!ep.join("live.sock").exists(), "its own socket removed on stop");
        // a stale socket of a crashed run is replaced
        let _stale = std::os::unix::net::UnixListener::bind(ep.join("live.sock")).map(drop);
        let r = start(cache.clone(), data.clone(), Some(ep.clone())).unwrap();
        // a dripping client is cut off after one second for its whole request line
        use std::io::{Read, Write};
        let mut slow = std::os::unix::net::UnixStream::connect(ep.join("live.sock")).unwrap();
        let t0 = Instant::now();
        for b in b"{\"v\":1" {
            if slow.write_all(&[*b]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        let mut rest = vec![];
        let _ = slow.read_to_end(&mut rest);
        assert!(t0.elapsed() < Duration::from_secs(4) && rest.is_empty(), "closed without an answer");
        // more than 4 requests a second: the fifth answers busy
        let codes: Vec<_> = (0..6).map(|_| openbms_read::live::fetch(Some(ep.clone()), &openbms_read::db::Deadline::after(Duration::from_secs(2))).err().map(|f| f.code)).collect();
        assert!(codes.contains(&Some(openbms_read::error::Code::Busy)), "{codes:?}");
        stop(r);
        // anything else at the endpoint path is left alone and nothing serves
        std::fs::write(ep.join("live.sock"), b"not a socket").unwrap();
        assert!(start(cache, data, Some(ep.clone())).is_err());
        assert_eq!(std::fs::read(ep.join("live.sock")).unwrap(), b"not a socket");
    }
}
