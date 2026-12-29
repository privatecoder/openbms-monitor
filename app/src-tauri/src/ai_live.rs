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
use openbms_read::live::{Bank, Generation};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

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
            ..Default::default()
        };
        token
    }

    /// A pack's answers of one poll (None: that read failed), from the link `link` and, for a poller, its polling set's
    /// token (`poll`; None for a feed, which has no polling set).
    #[allow(clippy::too_many_arguments)]
    pub fn pack(&self, link: u64, poll: Option<u64>, kind: &'static str, address: u8, telemetry: Option<&Telemetry>, status: Option<&Status>, source_time: Option<i64>, at: Instant) {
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
        pipe_exchange(file, read_until, &stop, |write_until| {
            let _ = tx.send(write_until);
            if rate_full(&recent) { "{\"error\":\"busy\"}".to_string() } else { response(&cache, &data) }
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
fn pipe_exchange(mut f: impl std::io::Read + std::io::Write, read_until: Instant, abort: &std::sync::atomic::AtomicBool, body: impl FnOnce(Instant) -> String) {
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
    if !open(read_until) || buf.strip_suffix(b"\n") != Some(openbms_read::live::REQUEST.as_bytes()) {
        return;
    }
    let write_until = Instant::now() + std::time::Duration::from_secs(2);
    let response = body(write_until);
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
    if buf.strip_suffix(b"\n").unwrap_or(&buf) != openbms_read::live::REQUEST.as_bytes() {
        return Ok(());
    }
    let limited = rate_full(recent);
    let body = if limited { "{\"error\":\"busy\"}".to_string() } else { response(cache, data) };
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

/// The response for the policy now: an error word when access is off, else the snapshot.
pub fn response(cache: &Cache, data: &std::path::Path) -> String {
    let root = openbms_read::db::DataRoot::at(data);
    let off = || "{\"error\":\"not_enabled\"}".to_string();
    let Ok(p) = openbms_read::policy::load(root.as_ref()) else { return off() };
    cache.sync_labels(data);
    let g = cache.copy();
    let body = openbms_read::live::snapshot(&g, &p, Instant::now()).to_string();
    // the policy read again before sending: switched off or narrowed meanwhile, the snapshot is built again under it
    let body = match openbms_read::policy::load(root.as_ref()) {
        Err(_) => return off(),
        Ok(q) if q.scope.covers(&p.scope) => body,
        Ok(q) => openbms_read::live::snapshot(&g, &q, Instant::now()).to_string(),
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
                let line = format!("{}\n", openbms_read::live::REQUEST);
                buf[..line.len()].copy_from_slice(line.as_bytes());
                Ok(line.len())
            }
        }
        impl std::io::Write for SlowRequest {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> { panic!("late write") }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        pipe_exchange(SlowRequest, Instant::now() + Duration::from_millis(3), &Default::default(), |_| panic!("late response"));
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

    #[test]
    fn first_poll_of_a_rostered_pack_keeps_the_verdict_even_if_silent() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), None);
        let policy = Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        for bank in [Bank::Confirmed, Bank::Unverifiable, Bank::Foreign] {
            let poll = c.roster(1, &[0, 1]);
            let (_, rev) = c.packs_of(1).unwrap();
            c.set_bank(1, rev, bank);
            c.pack(1, Some(poll), "can", 0, Some(&telemetry(1.0)), None, None, Instant::now());
            c.pack(1, Some(poll), "can", 1, None, None, None, Instant::now());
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
        c.pack(1, Some(old), "rs485", 1, Some(&telemetry(9.0)), None, None, Instant::now());
        assert!(c.copy().packs.is_empty(), "the stopped poller's in-flight answer");
        c.pack(1, Some(new), "rs485", 1, Some(&telemetry(9.0)), None, None, Instant::now());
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
        c.pack(1, None, "rs485", 1, Some(&telemetry(9.0)), None, None, Instant::now());
        let g = c.copy();
        assert_eq!((g.link, g.installation.as_deref()), (2, Some("b")));
        assert!(g.packs.is_empty());
        // and an old polling set's pack outside the new roster too
        c.roster(2, &[3]);
        c.pack(2, None, "rs485", 1, Some(&telemetry(9.0)), None, None, Instant::now());
        assert!(c.copy().packs.is_empty());
    }

    #[test]
    fn the_endpoint_answers_only_while_access_is_on_and_only_sanitized() {
        let c = Cache::default();
        c.begin(1, Some("a".into()), Some(1));
        c.roster(1, &[1, 2]);
        c.pack(1, None, "rs485", 1, Some(&telemetry(5.0)), None, None, Instant::now());
        let off = dir("off", &Policy::default());
        assert_eq!(response(&c, &off), "{\"error\":\"not_enabled\"}");
        let on = dir("on", &Policy { enabled: true, ..Policy::default() });
        let v: serde_json::Value = serde_json::from_str(&response(&c, &on)).unwrap();
        assert_eq!(v["installation_label"], "Installation 1");
        assert_eq!(v["packs"][1]["state"], "waiting");
        assert_eq!(v["packs"][0]["alarm_coverage"], "unknown", "the status read failed");
        let only_b = dir("only-b", &Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["b".to_string()].into() }, ..Policy::default() });
        let v: serde_json::Value = serde_json::from_str(&response(&c, &only_b)).unwrap();
        assert_eq!(v["live"], "out_of_scope");
        assert!(v.get("packs").is_none());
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
            cache.pack(1, None, "rs485", 1, Some(&telemetry(i as f64)), None, None, Instant::now());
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
