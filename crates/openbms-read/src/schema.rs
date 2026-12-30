//! Layout constants of the app's databases that the readers check before reading. The app's writers import these
//! counts, and an app test asserts they equal the length of their migration lists, so a new migration cannot ship
//! without the reader knowing its layout.

/// `history.sqlite`: `user_version` stays 1 (older builds must not move the file aside); migrations count in
/// `meta.migration`.
pub const HISTORY_USER_VERSION: i32 = 1;
pub const HISTORY_MIGRATIONS: usize = 4;
/// `maintenance.sqlite`: migrations count in `user_version`.
pub const MAINT_USER_VERSION: i64 = 16;

/// Fixed file names below the data root.
pub const HISTORY_FILE: &str = "history.sqlite";
pub const MAINT_FILE: &str = "maintenance.sqlite";
pub const USER_CELLS_FILE: &str = "cells.user.json";
pub const POLICY_FILE: &str = "ai-access.json";

/// The app's bundle identifier (`tauri.conf.json`), the name of its data folder.
pub const IDENTIFIER: &str = "io.github.privatecoder.openbms-monitor";

#[cfg(test)]
mod tests {
    #[test]
    fn the_identifier_is_the_apps() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../../../app/src-tauri/tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], super::IDENTIFIER);
    }
}
