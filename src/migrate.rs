//! The app was called "MoBe File Manager" up to version 0.5. On the first
//! start under the new name, its settings and its undo history and logs are
//! carried over, so nothing is lost. (The Explorer menu is moved by
//! `context_menu::move_from_old_name`.)

use std::fs;
use std::path::Path;

use crate::APP_NAME;
use crate::logfile::{data_dir, old_data_dir};

const OLD_APP_NAME: &str = "MoBe File Manager";

/// Returns a line for the log for each thing carried over.
pub fn carry_over_from_old_name() -> Vec<String> {
    let mut notes = Vec::new();
    if let (Some(old), Some(new)) = (
        eframe::storage_dir(OLD_APP_NAME),
        eframe::storage_dir(APP_NAME),
    ) {
        notes.extend(carry_over_settings(&old, &new));
    }
    notes.extend(carry_over_data(&old_data_dir(), &data_dir()));
    notes
}

/// Copies the saved options (window size, Options menu, rename and sort
/// settings), unless the new name already has its own.
fn carry_over_settings(old: &Path, new: &Path) -> Option<String> {
    let (from, to) = (old.join("app.ron"), new.join("app.ron"));
    if !from.is_file() || to.exists() {
        return None;
    }
    fs::create_dir_all(new).ok()?;
    fs::copy(&from, &to).ok()?;
    Some("Settings carried over from MoBe File Manager.".into())
}

/// Moves the undo history and log files to the new folder.
fn carry_over_data(old: &Path, new: &Path) -> Option<String> {
    if !old.is_dir() || new.exists() {
        return None;
    }
    if fs::rename(old, new).is_ok() {
        return Some("Undo history and logs carried over from MoBe File Manager.".into());
    }
    // Couldn't move the folder (e.g. a log file is open): copy the history at least.
    fs::create_dir_all(new).ok()?;
    fs::copy(old.join("history.json"), new.join("history.json")).ok()?;
    Some("Undo history carried over from MoBe File Manager.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carries_over_once_and_never_overwrites() {
        let base = std::env::temp_dir().join(format!("mobe_migrate_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (old_s, new_s) = (base.join("old_settings"), base.join("new_settings"));
        let (old_d, new_d) = (base.join("MoBeFileManager"), base.join("MoBeSiphon"));
        fs::create_dir_all(&old_s).unwrap();
        fs::write(old_s.join("app.ron"), "old settings").unwrap();
        fs::create_dir_all(old_d.join("logs")).unwrap();
        fs::write(old_d.join("history.json"), "[]").unwrap();
        fs::write(old_d.join("logs/2026-12-15.log"), "x").unwrap();

        assert!(carry_over_settings(&old_s, &new_s).is_some());
        assert!(carry_over_data(&old_d, &new_d).is_some());
        assert_eq!(
            fs::read_to_string(new_s.join("app.ron")).unwrap(),
            "old settings"
        );
        assert!(
            new_d.join("history.json").is_file() && new_d.join("logs/2026-12-15.log").is_file()
        );
        assert!(!old_d.exists());

        // Second start: nothing to do, and the new settings are kept.
        fs::write(new_s.join("app.ron"), "new settings").unwrap();
        assert!(carry_over_settings(&old_s, &new_s).is_none());
        assert!(carry_over_data(&old_d, &new_d).is_none());
        assert_eq!(
            fs::read_to_string(new_s.join("app.ron")).unwrap(),
            "new settings"
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
