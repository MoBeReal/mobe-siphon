//! Options chosen in the Options menu. Saved between runs by eframe.

use serde::{Deserialize, Serialize};

use crate::suction::{Category, Options, default_categories};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub always_on_top: bool,
    pub remove_empty_dirs: bool,
    pub use_recycle_bin: bool,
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
            always_on_top: true,
            remove_empty_dirs: true,
            use_recycle_bin: true,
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
    pub fn options(&self) -> Options {
        Options {
            remove_empty_dirs: self.remove_empty_dirs,
            remove_duplicates: self.remove_duplicates,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            sort: self.sort_enabled.then(|| self.categories.clone()),
        }
    }
}
