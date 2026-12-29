//! Windows: the live endpoint is a local named pipe, `\\.\pipe\openbms-monitor-ai-<16 hex of the user SID>`. The app
//! creates every instance with a DACL for the current user only and rejects remote clients; the client here checks that
//! the serving process runs as the same user (`GetNamedPipeServerProcessId` → its token's SID), so a squatter of another
//! user is refused.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};

/// A wide, NUL-terminated string.
pub fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// The TOKEN_USER of a process (owned buffer; the SID points into it).
struct TokenUserBuf(Vec<u8>);

impl TokenUserBuf {
    fn sid(&self) -> *mut c_void {
        // SAFETY: the buffer holds a TOKEN_USER written by GetTokenInformation
        unsafe { (*(self.0.as_ptr() as *const TOKEN_USER)).User.Sid }
    }
}

fn token_user(process: HANDLE) -> Option<TokenUserBuf> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid process handle and an out pointer
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut len = 0u32;
    // SAFETY: a size query with no buffer
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    let mut buf = vec![0u8; len.max(64) as usize];
    // SAFETY: the buffer is `len` bytes long
    let ok = unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut len) } != 0;
    // SAFETY: the token handle was opened above
    unsafe { CloseHandle(token) };
    ok.then_some(TokenUserBuf(buf))
}

fn own_user() -> Option<TokenUserBuf> {
    // SAFETY: the pseudo handle of this process needs no closing
    token_user(unsafe { GetCurrentProcess() })
}

/// This user's SID as text (`S-1-5-21-…`).
pub fn user_sid() -> Option<String> {
    let t = own_user()?;
    let mut out: *mut u16 = std::ptr::null_mut();
    // SAFETY: a valid SID and an out pointer; the string is freed with LocalFree
    if unsafe { ConvertSidToStringSidW(t.sid(), &mut out) } == 0 || out.is_null() {
        return None;
    }
    // SAFETY: a NUL-terminated wide string from the call above
    let s = unsafe {
        let len = (0..).take_while(|i| *out.add(*i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(out, len))
    };
    // SAFETY: allocated by ConvertSidToStringSidW
    unsafe { LocalFree(out as *mut c_void) };
    Some(s)
}

/// The pipe's name for this user.
pub fn pipe_name() -> Option<String> {
    Some(format!(r"\\.\pipe\openbms-monitor-ai-{:016x}", crate::policy::fnv(user_sid()?.as_bytes())))
}

/// Whether the process `pid` runs as this user.
pub fn same_user(pid: u32) -> bool {
    // SAFETY: OpenProcess with a query right; the handle is closed below
    let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if p.is_null() {
        return false;
    }
    let theirs = token_user(p);
    // SAFETY: opened above
    unsafe { CloseHandle(p) };
    let (Some(theirs), Some(mine)) = (theirs, own_user()) else { return false };
    // SAFETY: two valid SIDs inside their buffers
    unsafe { EqualSid(theirs.sid(), mine.sid()) != 0 }
}

/// Cancel a thread's blocking pipe I/O until it has ended, then join it.
pub fn cancel_and_join(worker: std::thread::JoinHandle<()>) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    while !worker.is_finished() {
        // SAFETY: the worker thread's handle, alive while it is not joined
        unsafe { CancelSynchronousIo(worker.as_raw_handle() as _) };
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = worker.join();
}

/// Open the pipe without checks (the app's own stop wakes its pending instance with it).
pub fn connect_raw() -> std::io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};
    let name = wide(&pipe_name().ok_or(std::io::ErrorKind::NotFound)?);
    // SAFETY: a NUL-terminated name; identification level only
    let h = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a handle we own from here on
    Ok(unsafe { std::fs::File::from_raw_handle(h) })
}

/// Open the pipe as a client and check the server's user; the file reads and writes the request.
pub fn connect() -> crate::error::Res<std::fs::File> {
    use crate::error::{Code, Fail};
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    // identification level only, so the server cannot act as this user
    let file = connect_raw().map_err(|e| {
        if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) {
            Fail::new(Code::Busy, 109)
        } else {
            Fail::new(Code::AppNotRunning, 100)
        }
    })?;
    let h = file.as_raw_handle() as HANDLE;
    let mut pid = 0u32;
    // SAFETY: a valid pipe handle and an out pointer
    if unsafe { GetNamedPipeServerProcessId(h, &mut pid) } == 0 || !same_user(pid) {
        return Err(Fail::new(Code::AppNotRunning, 101));
    }
    Ok(file)
}
