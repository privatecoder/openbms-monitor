//! The fixed error vocabulary of the reader and the MCP server. Nothing else ever leaves the process as an error:
//! no SQLite message, path, SQL text or payload, on stdout or stderr (clients may show stderr). Internally a failure
//! carries a numeric reason id for stderr only.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NotEnabled,
    UnknownInstallation,
    NotFound,
    InvalidArgument,
    Busy,
    NeedsAppStart,
    LayoutOlder,
    LayoutNewer,
    LayoutUnknown,
    NoRecording,
    NoData,
    AppNotRunning,
    RestartRequired,
    Deadline,
    Cancelled,
    RangeTooLarge,
    DataChanged,
    SqlRejected,
    Internal,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::NotEnabled => "not_enabled",
            Code::UnknownInstallation => "unknown_installation",
            Code::NotFound => "not_found",
            Code::InvalidArgument => "invalid_argument",
            Code::Busy => "busy",
            Code::NeedsAppStart => "needs_app_start",
            Code::LayoutOlder => "layout_older",
            Code::LayoutNewer => "layout_newer",
            Code::LayoutUnknown => "layout_unknown",
            Code::NoRecording => "no_recording",
            Code::NoData => "no_data",
            Code::AppNotRunning => "app_not_running",
            Code::RestartRequired => "restart_required",
            Code::Deadline => "deadline",
            Code::Cancelled => "cancelled",
            Code::RangeTooLarge => "range_too_large",
            Code::DataChanged => "data_changed",
            Code::SqlRejected => "sql_rejected",
            Code::Internal => "internal",
        }
    }

    /// The one sentence shown for the code.
    pub fn message(self) -> &'static str {
        match self {
            Code::NotEnabled => "AI access is off or this tool is not allowed: switch it on in OpenBMS Monitor (Settings, AI access).",
            Code::UnknownInstallation => "No such installation, or it is not shared with the AI.",
            Code::NotFound => "No such item in this installation.",
            Code::InvalidArgument => "An argument is missing or invalid.",
            Code::Busy => "The app is writing; try again shortly.",
            Code::NeedsAppStart => "Start OpenBMS Monitor once, then try again.",
            Code::LayoutOlder => "Start OpenBMS Monitor once to update the data.",
            Code::LayoutNewer => "OpenBMS Monitor was updated: restart the MCP client.",
            Code::LayoutUnknown => "The data file has a layout this reader does not know.",
            Code::NoRecording => "There is no recording yet.",
            Code::NoData => "No data of OpenBMS Monitor was found.",
            Code::AppNotRunning => "OpenBMS Monitor is not running, or AI access is off there.",
            Code::RestartRequired => "OpenBMS Monitor was updated: restart the MCP client.",
            Code::Deadline => "The request took too long: ask for a shorter range or fewer packs.",
            Code::Cancelled => "The request was cancelled.",
            Code::RangeTooLarge => "The answer would be too large: ask for a shorter range, or fewer packs or metrics.",
            Code::DataChanged => "The stored data changed since the first page: start again without a cursor.",
            Code::SqlRejected => "The query was rejected: only one numeric SELECT on the documented views is allowed.",
            Code::Internal => "An internal error occurred.",
        }
    }
}

/// A failure inside the reader: the code shown, a numeric reason for stderr, and for `invalid_argument` the name of
/// the argument (one of the tool's own parameter names, never a value).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fail {
    pub code: Code,
    pub reason: u16,
    pub field: Option<&'static str>,
}

impl Fail {
    pub fn new(code: Code, reason: u16) -> Self {
        Fail { code, reason, field: None }
    }
    pub fn arg(field: &'static str) -> Self {
        Fail { code: Code::InvalidArgument, reason: 1, field: Some(field) }
    }
}

impl From<Code> for Fail {
    fn from(code: Code) -> Self {
        Fail::new(code, 0)
    }
}

pub type Res<T> = Result<T, Fail>;

/// SQLite failures mapped to codes by their result code alone (never their text).
pub fn sqlite(e: &rusqlite::Error) -> Fail {
    use rusqlite::ffi;
    match e {
        rusqlite::Error::SqliteFailure(f, _) => {
            let code = match f.extended_code {
                ffi::SQLITE_READONLY_ROLLBACK | ffi::SQLITE_READONLY_RECOVERY | ffi::SQLITE_READONLY_CANTINIT => Code::NeedsAppStart,
                _ => match f.code {
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => Code::Busy,
                    rusqlite::ErrorCode::OperationInterrupted => Code::Deadline,
                    rusqlite::ErrorCode::OutOfMemory | rusqlite::ErrorCode::TooBig => Code::RangeTooLarge,
                    rusqlite::ErrorCode::NotADatabase => Code::LayoutUnknown,
                    rusqlite::ErrorCode::CannotOpen => Code::NoData,
                    _ => Code::Internal,
                },
            };
            Fail::new(code, (f.extended_code & 0xffff) as u16)
        }
        // a missing column or table of an unexpected layout
        rusqlite::Error::SqlInputError { .. } => Fail::new(Code::LayoutUnknown, 2),
        _ => Fail::new(Code::Internal, 3),
    }
}

/// `?` on rusqlite results inside the reader.
pub trait OrFail<T> {
    fn or_fail(self) -> Res<T>;
}

impl<T> OrFail<T> for rusqlite::Result<T> {
    fn or_fail(self) -> Res<T> {
        self.map_err(|e| sqlite(&e))
    }
}
