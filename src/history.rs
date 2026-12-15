//! The list of past runs, saved to `history.json` next to the logs so Undo
//! still works after the app is closed and opened again.

use std::fs;

use serde::{Deserialize, Serialize};

use crate::logfile::data_dir;
use crate::suction::{self, Report};

/// Older runs are dropped beyond this many.
const MAX_ENTRIES: usize = 50;

#[derive(Serialize, Deserialize)]
pub struct HistoryEntry {
    pub when: String,
    pub report: Report,
}

impl HistoryEntry {
    pub fn new(report: Report) -> Self {
        Self {
            when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            report,
        }
    }

    pub fn label(&self) -> String {
        let r = &self.report;
        if r.partial {
            let name = r
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let n = r.moves.len() + r.duplicates.len();
            return format!("{}  {}  ({n} item(s) not put back yet)", self.when, name);
        }
        let name = r
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| suction::display(&r.root));
        let mut what = format!("{} moved", r.pulled());
        if !r.duplicates.is_empty() {
            what += &format!(", {} duplicate(s) removed", r.duplicates.len());
        }
        if r.marked > 0 {
            what += &format!(", {} marked {}", r.marked, suction::DUPLICATE_TAG);
        }
        if r.canceled {
            what += ", canceled";
        }
        format!("{}  {}  ({what})", self.when, name)
    }
}

fn path() -> std::path::PathBuf {
    data_dir().join("history.json")
}

pub fn load() -> Vec<HistoryEntry> {
    fs::read_to_string(path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Saves the history (keeping the newest entries). Written to a temporary
/// file first, so a crash can't leave half a file behind.
pub fn save(entries: &mut Vec<HistoryEntry>) -> Result<(), String> {
    if entries.len() > MAX_ENTRIES {
        entries.drain(..entries.len() - MAX_ENTRIES);
    }
    let file = path();
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = file.with_extension("json.tmp");
    let json = serde_json::to_string(entries).map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &file).map_err(|e| e.to_string())
}
