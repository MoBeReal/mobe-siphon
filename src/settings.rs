//! Options chosen in the Options menu. Saved between runs by eframe.

use eframe::egui::ThemePreference;
use serde::{Deserialize, Serialize};

use crate::suction::{Category, Duplicates, Options, default_categories};

/// The colors of the window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl From<Theme> for ThemePreference {
    fn from(theme: Theme) -> Self {
        match theme {
            Theme::System => Self::System,
            Theme::Light => Self::Light,
            Theme::Dark => Self::Dark,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Light, dark, or whatever Windows is set to.
    pub theme: Theme,
    pub always_on_top: bool,
    pub remove_empty_dirs: bool,
    pub use_recycle_bin: bool,
    /// What to do with files whose content is the same as one already there.
    pub duplicates: Duplicates,
    /// Setting from version 0.4 and earlier, read once and turned into
    /// `duplicates` by [`Settings::upgrade`].
    #[serde(skip_serializing)]
    pub remove_duplicates: bool,
    pub enable_undo: bool,
    pub exit_when_finished: bool,
    /// Ask before pulling up more than `confirm_over` files.
    pub confirm_large: bool,
    pub confirm_over: usize,
    pub log_moves: bool,
    pub log_errors: bool,
    pub prefix: String,
    pub suffix: String,
    pub sort_enabled: bool,
    pub categories: Vec<Category>,
    /// Look for a new version on GitHub when the app starts (once a day).
    pub check_updates: bool,
    /// Day of the last automatic check, "YYYY-MM-DD".
    pub last_update_check: String,
    /// A version the user chose to skip; not announced again.
    pub skipped_version: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            always_on_top: true,
            remove_empty_dirs: true,
            use_recycle_bin: true,
            duplicates: Duplicates::Keep,
            remove_duplicates: false,
            enable_undo: true,
            exit_when_finished: false,
            confirm_large: true,
            confirm_over: 200,
            log_moves: false,
            log_errors: true,
            prefix: String::new(),
            suffix: String::new(),
            sort_enabled: false,
            categories: default_categories(),
            check_updates: true,
            last_update_check: String::new(),
            skipped_version: String::new(),
        }
    }
}

impl Settings {
    /// Brings settings saved by an older version up to date.
    pub fn upgrade(mut self) -> Self {
        if std::mem::take(&mut self.remove_duplicates) && self.duplicates == Duplicates::Keep {
            self.duplicates = Duplicates::Remove;
        }
        self
    }

    pub fn options(&self) -> Options {
        Options {
            remove_empty_dirs: self.remove_empty_dirs,
            duplicates: self.duplicates,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            sort: self.sort_enabled.then(|| self.categories.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_is_saved_and_defaults_to_system() {
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.theme, Theme::System);
        let dark = Settings {
            theme: Theme::Dark,
            ..Default::default()
        };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&dark).unwrap()).unwrap();
        assert_eq!(back.theme, Theme::Dark);
    }

    #[test]
    fn old_remove_duplicates_setting_is_carried_over() {
        let old: Settings = serde_json::from_str(r#"{"remove_duplicates": true}"#).unwrap();
        let s = old.upgrade();
        assert_eq!(s.duplicates, Duplicates::Remove);
        assert!(
            !serde_json::to_string(&s)
                .unwrap()
                .contains("remove_duplicates")
        );
        let new: Settings = serde_json::from_str(r#"{"duplicates": "Mark"}"#).unwrap();
        assert_eq!(new.upgrade().duplicates, Duplicates::Mark);
    }
}
