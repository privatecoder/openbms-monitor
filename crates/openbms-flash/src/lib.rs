//! Firmware updater for the Seplos BMS V2.0 (10C/10E, module EMU1101).
//!
//! Speaks to the vendor bootloader on the pack bus (RS485-1/2, UART0, 19200 baud), the same way the
//! vendor's `FirmwareUpdate.exe` does: an ASCII restart (CID2 0x45 type 6) opens a window of about
//! 0.65 s in which the bootloader answers binary frames (`::::` R/W F L/E/D/G … `\r\r\r\r`).
//!
//! Unlike the monitor, this crate **writes** to the BMS. The CLI accepts known vendor `.ehex`
//! code hashes by default; `--allow-custom-firmware` permits structurally valid images with an
//! unknown code hash. Library callers must apply their own image authorization policy.

pub mod boot;
pub mod ehex;
pub mod known;
pub mod link;
pub mod maint;
pub mod session;
pub mod sim;

use std::time::Duration;

/// Language of user-facing texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    De,
    En,
}

impl Lang {
    pub fn pick<'a>(self, de: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::De => de,
            Lang::En => en,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("transport: {0}")]
    Transport(String),
    #[error("image: {0}")]
    Image(ImageError),
    #[error("protocol: {0}")]
    Proto(String),
    #[error("pack {0} does not answer (check address, wiring, baud rate and bus activity)")]
    NoAnswer(u8),
    #[error("the bus is not quiet ({0} bytes from other devices); stop other transmitters before updating")]
    BusBusy(usize),
    #[error("the master (address 0) does not answer 0x47 here: not RS485-1/2, or the master is not quiet")]
    MasterSilent,
    #[error("pack {0} answers 0x51 but not 0x47: not connected to RS485-1/2 (pack bus)")]
    NotPackBus(u8),
    #[error("the bootloader did not answer within {0:?}")]
    NoBootloader(Duration),
    #[error("the pack refused the restart (RTN {0:02X}: e.g. the SOC could not be saved first); nothing was flashed, the restart is not repeated")]
    ResetRefused(u8),
    #[error("bootloader reports packet size {0}; only 256 is supported")]
    PacketSize(u32),
    #[error("bootloader rejected the frame (R F N)")]
    Rejected,
    #[error("unexpected bootloader answer: {0}")]
    Unexpected(Unexpected),
    #[error("no answer to {what} within {after:?}")]
    Timeout { what: Wait, after: Duration },
    #[error("address {0} is not a single pack (0..=15)")]
    Address(u8),
    #[error("cancelled")]
    Cancelled,
    /// The bus rule of the application refused before anything left (`openbms_transport::gate`): its key.
    #[error("send refused: {0}")]
    Refused(String),
}

impl From<openbms_transport::Error> for Error {
    fn from(e: openbms_transport::Error) -> Self {
        match e {
            openbms_transport::Error::Refused(k) => Error::Refused(k),
            e => Error::Transport(e.to_string()),
        }
    }
}

impl From<openbms_proto::Error> for Error {
    fn from(e: openbms_proto::Error) -> Self {
        Error::Proto(e.to_string())
    }
}

impl Error {
    /// The message in the user's language (Display is English, for logs).
    pub fn text(&self, lang: Lang) -> String {
        if lang == Lang::En && !matches!(self, Error::Refused(_)) {
            return self.to_string();
        }
        match self {
            Error::Io(e) => format!("Ein-/Ausgabe: {e}"),
            Error::Transport(e) => format!("Verbindung: {e}"),
            Error::Image(e) => format!("Image: {e}"),
            Error::Proto(e) => format!("Protokoll: {e}"),
            Error::NoAnswer(a) => format!("Pack {a} antwortet nicht (Adresse, Verkabelung, Baudrate und Busaktivität prüfen)"),
            Error::BusBusy(n) => format!("Der Bus ist nicht still ({n} Byte von anderen Geräten); andere Sender vor dem Update anhalten"),
            Error::MasterSilent => "Der Master (Adresse 0) antwortet hier nicht auf 0x47: nicht RS485-1/2, oder der Master ist nicht still".into(),
            Error::NotPackBus(a) => format!("Pack {a} antwortet auf 0x51, aber nicht auf 0x47: nicht an RS485-1/2 (Pack-Bus) angeschlossen"),
            Error::NoBootloader(d) => format!("Der Bootloader hat nicht innerhalb von {d:?} geantwortet"),
            Error::ResetRefused(r) => format!("Das Pack hat den Neustart abgelehnt (RTN {r:02X}: z. B. SOC nicht sicherbar); nichts geflasht, der Neustart wird nicht wiederholt"),
            Error::PacketSize(n) => format!("Der Bootloader meldet Paketgröße {n}; unterstützt ist nur 256"),
            Error::Rejected => "Der Bootloader hat den Rahmen abgelehnt (R F N)".into(),
            Error::Unexpected(s) => format!("Unerwartete Antwort des Bootloaders: {s}"),
            Error::Timeout { what, after } => format!("Keine Antwort auf {what} innerhalb von {after:?}"),
            Error::Address(a) => format!("Adresse {a} ist kein einzelnes Pack (0–15)"),
            Error::Cancelled => "Abgebrochen".into(),
            // the application explains its own refusal in its language (`{"kind":"bus-refused"}`)
            Error::Refused(reason) => format!(r#"{{"kind":"bus-refused","reason":"{reason}"}}"#),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Why an image file was refused. Display is English (logs, CLI); the app words it from [`Error::code`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("line {0}: odd number of hex digits")]
    OddHex(usize),
    #[error("line {0}: not hex")]
    NotHex(usize),
    #[error("line {0}: does not start with ':'")]
    NoColon(usize),
    #[error("line {0}: length does not match the byte count")]
    Length(usize),
    #[error("file is not ASCII")]
    NotAscii,
    #[error("file is too short")]
    TooShort,
    #[error("line {0}: invalid vendor header record")]
    Header(usize),
    #[error("image header is not for the supported EMU1101 bootloader")]
    OtherBootloader,
    #[error("line {0}: bad Intel HEX checksum")]
    Checksum(usize),
    #[error("line {0}: record after EOF")]
    AfterEof(usize),
    #[error("line {0}: image address gap or overlap")]
    Gap(usize),
    #[error("image exceeds 64 KiB")]
    TooLarge,
    #[error("line {0}: unsupported record type or order")]
    Record(usize),
    #[error("missing EOF or application vector table")]
    NoEof,
    #[error("unsupported start address record")]
    StartAddress,
    #[error("unknown or unsupported vendor code SHA-256 {0}")]
    UnknownCode(String),
    #[error("too many blocks for 16-bit address")]
    TooManyBlocks,
    #[error("expected a .ehex file")]
    NotEhex,
}

/// What a timeout waited for (Display: the English subject for logs and the CLI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// the answer to an ASCII command (its CID2)
    Ascii(u8),
    Bootloader,
    /// the application after the image was started
    Restart,
}

impl std::fmt::Display for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Wait::Ascii(c) => write!(f, "ASCII 0x{c:02X}"),
            Wait::Bootloader => write!(f, "bootloader"),
            Wait::Restart => write!(f, "application restart"),
        }
    }
}

/// The step of a flash after which the board may be left in update mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Erase,
    Block(usize),
    Go,
    Restart,
    Post42,
    Post44,
}

impl std::fmt::Display for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stage::Erase => write!(f, "W F E"),
            Stage::Block(i) => write!(f, "W F D block {i}"),
            Stage::Go => write!(f, "W F G"),
            Stage::Restart => write!(f, "application restart"),
            Stage::Post42 => write!(f, "0x42 post-check"),
            Stage::Post44 => write!(f, "0x44 post-check"),
        }
    }
}

/// An answer the bootloader exchange did not expect. Display is English (logs, CLI).
#[derive(Debug, thiserror::Error)]
pub enum Unexpected {
    /// another frame than the one expected (its CID as text)
    #[error("{0}")]
    Answer(String),
    #[error("R F L did not return a two-byte packet size")]
    PacketSizeField,
    #[error("{stage}: {error}; the board may be in update mode; do not retry a block blindly")]
    Uncertain { stage: Stage, error: Box<Error> },
    #[error("{0} bytes before the bootloader answer: more than one board on the line?")]
    BytesBefore(usize),
    #[error("bytes without a bootloader answer: more than one board or traffic on the line?")]
    Traffic,
    #[error("{0} is no bootloader answer")]
    NotBootAnswer(String),
    #[error("{0} more bytes after the bootloader answer: more than one board on the line?")]
    BytesAfter(usize),
    #[error("{error}; log write failed: {log}")]
    LogFailed { error: Box<Unexpected>, log: String },
}

impl Error {
    /// The error as a stable code and its values: the app words it in the UI's language (`fw.err.<code>`), so no
    /// English text of this crate reaches a German screen. Details that only the OS or the transport know (an I/O
    /// error, a closed port) travel as `detail`.
    pub fn code(&self) -> (String, Vec<(&'static str, String)>) {
        let one = |c: &str, k: &'static str, v: String| (c.to_string(), vec![(k, v)]);
        let none = |c: &str| (c.to_string(), vec![]);
        match self {
            Error::Io(e) => one("io", "detail", e.to_string()),
            Error::Transport(e) => one("transport", "detail", e.clone()),
            Error::Proto(e) => one("proto", "detail", e.clone()),
            Error::Image(i) => {
                use ImageError::*;
                match i {
                    OddHex(l) => one("image.odd-hex", "line", l.to_string()),
                    NotHex(l) => one("image.not-hex", "line", l.to_string()),
                    NoColon(l) => one("image.no-colon", "line", l.to_string()),
                    Length(l) => one("image.length", "line", l.to_string()),
                    Header(l) => one("image.header", "line", l.to_string()),
                    Checksum(l) => one("image.checksum", "line", l.to_string()),
                    AfterEof(l) => one("image.after-eof", "line", l.to_string()),
                    Gap(l) => one("image.gap", "line", l.to_string()),
                    Record(l) => one("image.record", "line", l.to_string()),
                    NotAscii => none("image.not-ascii"),
                    TooShort => none("image.too-short"),
                    OtherBootloader => none("image.other-bootloader"),
                    TooLarge => none("image.too-large"),
                    NoEof => none("image.no-eof"),
                    StartAddress => none("image.start-address"),
                    UnknownCode(sha) => one("image.unknown-code", "sha", sha.clone()),
                    TooManyBlocks => none("image.too-many-blocks"),
                    NotEhex => none("image.not-ehex"),
                }
            }
            Error::NoAnswer(a) => one("no-answer", "pack", format!("{a:02}")),
            Error::BusBusy(n) => one("bus-busy", "bytes", n.to_string()),
            Error::MasterSilent => none("master-silent"),
            Error::NotPackBus(a) => one("not-pack-bus", "pack", format!("{a:02}")),
            Error::NoBootloader(d) => one("no-bootloader", "ms", d.as_millis().to_string()),
            Error::ResetRefused(r) => one("reset-refused", "rtn", format!("{r:02X}")),
            Error::PacketSize(n) => one("packet-size", "size", n.to_string()),
            Error::Rejected => none("rejected"),
            Error::Unexpected(u) => u.code(),
            Error::Timeout { what, after } => {
                let mut p = match what {
                    Wait::Ascii(c) => vec![("what", "ascii".to_string()), ("cmd", format!("{c:02X}"))],
                    Wait::Bootloader => vec![("what", "bootloader".to_string())],
                    Wait::Restart => vec![("what", "restart".to_string())],
                };
                p.push(("ms", after.as_millis().to_string()));
                ("timeout".into(), p)
            }
            Error::Address(a) => one("address", "address", a.to_string()),
            Error::Cancelled => none("cancelled"),
            Error::Refused(reason) => one("bus-refused", "reason", reason.clone()),
        }
    }
}

impl Unexpected {
    fn code(&self) -> (String, Vec<(&'static str, String)>) {
        match self {
            Unexpected::Answer(cid) => ("unexpected.answer".into(), vec![("cid", cid.clone())]),
            Unexpected::PacketSizeField => ("unexpected.packet-size".into(), vec![]),
            Unexpected::Uncertain { stage, error } => {
                let (inner, mut params) = error.code();
                let (s, block) = match stage {
                    Stage::Erase => ("erase", None),
                    Stage::Block(i) => ("block", Some(*i)),
                    Stage::Go => ("go", None),
                    Stage::Restart => ("restart", None),
                    Stage::Post42 => ("post42", None),
                    Stage::Post44 => ("post44", None),
                };
                params.push(("stage", s.into()));
                if let Some(b) = block {
                    params.push(("block", (b + 1).to_string()));
                }
                params.push(("inner", inner));
                ("unexpected.uncertain".into(), params)
            }
            Unexpected::BytesBefore(n) => ("unexpected.bytes-before".into(), vec![("bytes", n.to_string())]),
            Unexpected::Traffic => ("unexpected.traffic".into(), vec![]),
            Unexpected::NotBootAnswer(cid) => ("unexpected.not-boot".into(), vec![("cid", cid.clone())]),
            Unexpected::BytesAfter(n) => ("unexpected.bytes-after".into(), vec![("bytes", n.to_string())]),
            Unexpected::LogFailed { error, log } => {
                let (c, mut p) = error.code();
                p.push(("log", log.clone()));
                (c, p)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_carry_a_code_and_their_values_not_english_text() {
        assert_eq!(Error::Image(ImageError::NoColon(1)).code(), ("image.no-colon".into(), vec![("line", "1".into())]));
        assert_eq!(Error::Unexpected(Unexpected::Traffic).code(), ("unexpected.traffic".into(), vec![]));
        assert_eq!(Error::NoAnswer(2).code(), ("no-answer".into(), vec![("pack", "02".into())]));
        let deep = Error::Unexpected(Unexpected::Uncertain { stage: Stage::Block(2), error: Box::new(Error::Rejected) });
        assert_eq!(deep.code(), ("unexpected.uncertain".into(), vec![("stage", "block".into()), ("block", "3".into()), ("inner", "rejected".into())]));
        // a timeout's subject is a code too, the command of an ASCII wait as hex
        let t = Error::Timeout { what: Wait::Ascii(0x47), after: Duration::from_millis(500) };
        assert_eq!(t.code(), ("timeout".into(), vec![("what", "ascii".into()), ("cmd", "47".into()), ("ms", "500".into())]));
        assert_eq!(Error::Timeout { what: Wait::Restart, after: Duration::from_secs(1) }.code().1[0], ("what", "restart".into()));
        // the English text stays for logs and the CLI
        assert!(deep.to_string().contains("W F D block 2"));
    }
}
