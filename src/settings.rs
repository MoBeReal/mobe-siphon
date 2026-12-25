//! Options chosen in the Options menu. Saved between runs by eframe.

use eframe::egui::ThemePreference;
use serde::{Deserialize, Serialize};

use crate::suction::{Category, Duplicates, Filters, Options, default_categories};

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
    /// See `Options::each_subfolder`.
    pub each_subfolder: bool,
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
    pub filter_enabled: bool,
    pub filters: Filters,
    /// Show what a run would do, and wait for the user, before doing it.
    pub preview: bool,
    pub profiles: Vec<Profile>,
    /// Name of the profile picked last; the options may have changed since.
    pub profile: String,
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
            each_subfolder: false,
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
            filter_enabled: false,
            filters: Filters::default(),
            preview: false,
            profiles: Vec::new(),
            profile: String::new(),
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
            each_subfolder: self.each_subfolder,
            remove_empty_dirs: self.remove_empty_dirs,
            duplicates: self.duplicates,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            sort: self.sort_enabled.then(|| self.categories.clone()),
            filters: self.filter_enabled.then(|| self.filters.clone()),
            approved: None,
        }
    }

    /// The options a profile remembers, as they are set now.
    pub fn rules(&self) -> Rules {
        Rules {
            each_subfolder: self.each_subfolder,
            remove_empty_dirs: self.remove_empty_dirs,
            use_recycle_bin: self.use_recycle_bin,
            duplicates: self.duplicates,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            sort_enabled: self.sort_enabled,
            categories: self.categories.clone(),
            filter_enabled: self.filter_enabled,
            filters: self.filters.clone(),
            preview: self.preview,
        }
    }

    pub fn use_profile(&mut self, name: &str) {
        let Some(p) = self.profiles.iter().find(|p| p.name == name) else {
            return;
        };
        let r = p.rules.clone();
        self.profile = p.name.clone();
        self.each_subfolder = r.each_subfolder;
        self.remove_empty_dirs = r.remove_empty_dirs;
        self.use_recycle_bin = r.use_recycle_bin;
        self.duplicates = r.duplicates;
        self.prefix = r.prefix;
        self.suffix = r.suffix;
        self.sort_enabled = r.sort_enabled;
        self.categories = r.categories;
        self.filter_enabled = r.filter_enabled;
        self.filters = r.filters;
        self.preview = r.preview;
    }

    /// Saves the current options under this name, replacing a profile that
    /// already has it.
    pub fn save_profile(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let rules = self.rules();
        match self.find_profile(name) {
            Some(i) => {
                self.profiles[i].rules = rules;
                self.profile = self.profiles[i].name.clone();
            }
            None => {
                self.profiles.push(Profile {
                    name: name.into(),
                    rules,
                });
                self.profiles.sort_by_key(|p| p.name.to_lowercase());
                self.profile = name.into();
            }
        }
    }

    pub fn find_profile(&self, name: &str) -> Option<usize> {
        let name = name.trim().to_lowercase();
        self.profiles
            .iter()
            .position(|p| p.name.to_lowercase() == name)
    }

    /// The profile picked last, and whether the options were changed since.
    pub fn current_profile(&self) -> Option<(&str, bool)> {
        let p = self.profiles.iter().find(|p| p.name == self.profile)?;
        Some((&p.name, p.rules != self.rules()))
    }
}

/// A named set of options, picked from the toolbar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub rules: Rules,
}

/// The options that decide what happens to files. Things like the theme or the
/// log are not part of a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub each_subfolder: bool,
    pub remove_empty_dirs: bool,
    pub use_recycle_bin: bool,
    pub duplicates: Duplicates,
    pub prefix: String,
    pub suffix: String,
    pub sort_enabled: bool,
    pub categories: Vec<Category>,
    pub filter_enabled: bool,
    pub filters: Filters,
    pub preview: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Settings::default().rules()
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
    fn profiles_are_saved_picked_and_replaced() {
        let mut s = Settings {
            sort_enabled: true,
            prefix: "{n} ".into(),
            ..Default::default()
        };
        s.save_profile(" Photos ");
        assert_eq!(s.current_profile(), Some(("Photos", false)));
        s.sort_enabled = false;
        assert_eq!(s.current_profile(), Some(("Photos", true)));
        s.save_profile("Downloads");
        s.use_profile("Photos");
        assert!(s.sort_enabled && s.current_profile() == Some(("Photos", false)));
        s.prefix.clear();
        s.save_profile("photos"); // same name: replaced, not added
        assert_eq!(s.profiles.len(), 2);
        assert_eq!(s.current_profile(), Some(("Photos", false)));

        // Kept between runs; options added by a later version get their default.
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.profiles[1].rules, s.rules());
        let old: Profile = serde_json::from_str(r#"{"name":"x","rules":{"prefix":"a"}}"#).unwrap();
        assert!(old.rules.use_recycle_bin && !old.rules.preview);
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
