//! The list of past runs, saved to `history.json` next to the logs so Undo
//! still works after the app is closed and opened again.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::journal;
use crate::logfile::data_dir;
use crate::suction::{self, Report};

/// Older runs are dropped beyond this many.
const MAX_ENTRIES: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub when: String,
    pub report: Report,
    /// Tells runs apart while the app is open (0 for the ones from the file).
    #[serde(skip)]
    pub id: u64,
}

impl HistoryEntry {
    pub fn new(report: Report) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: COUNT.fetch_add(1, Ordering::Relaxed),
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
            if r.undoing {
                return format!("{}  {}  (Undo was interrupted)", self.when, name);
            }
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
        if r.undoing {
            what += ", Undo was interrupted";
        } else if r.interrupted {
            what += ", interrupted";
        }
        if r.canceled {
            what += ", canceled";
        }
        format!("{}  {}  ({what})", self.when, name)
    }
}

/// The history as it was found at startup.
#[derive(Default)]
pub struct Loaded {
    pub entries: Vec<HistoryEntry>,
    /// Things the user should know, for the log.
    pub notes: Vec<String>,
    pub problems: Vec<String>,
}

/// Where running jobs keep their undo record (see `journal`).
pub fn journal_dir() -> PathBuf {
    data_dir().join("running")
}

/// Reads the history. `only_copy`: no other copy of the app can be running, so
/// records of unfinished runs are from a crash and are added to the history.
pub fn load(only_copy: bool) -> Loaded {
    load_from(&data_dir(), only_copy)
}

fn load_from(dir: &Path, only_copy: bool) -> Loaded {
    let mut loaded = Loaded::default();
    let file = dir.join("history.json");
    let text = fs::read(&file);
    match text.map(|t| serde_json::from_slice(&t)) {
        Ok(Ok(entries)) => loaded.entries = entries,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        bad => {
            let why = match bad {
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
                Ok(Ok(_)) => unreachable!(),
            };
            // Keep it: the next save would write over it.
            let kept = dir.join("history-damaged.json");
            let _ = fs::rename(&file, &kept);
            loaded.problems.push(format!(
                "the undo history could not be read ({why}). It was kept as {}.",
                suction::display(&kept)
            ));
        }
    }
    for e in loaded.entries.iter().filter(|e| e.report.undoing) {
        loaded.notes.push(format!(
            "The last Undo in {} was interrupted. Undo it again to put the rest back.",
            suction::display(&e.report.root)
        ));
    }
    if !only_copy {
        return loaded;
    }

    let left = journal::left_behind(&dir.join("running"));
    let mut added = false;
    for entry in left.iter().filter_map(|(_, e)| e.as_ref()) {
        let (new, r) = (&entry.report, &loaded.entries);
        // The app can also stop just after the run was saved.
        if r.iter().any(|e| {
            e.report.root == new.root
                && e.report.moves == new.moves
                && e.report.duplicates == new.duplicates
                && e.report.removed_dirs == new.removed_dirs
        }) {
            continue;
        }
        loaded.notes.push(format!(
            "The last run in {} was interrupted. What it did is in the history and can be undone.",
            suction::display(&new.root)
        ));
        loaded.entries.push(entry.clone());
        added = true;
    }
    loaded.entries.sort_by(|a, b| a.when.cmp(&b.when));
    if added && let Err(e) = save_to(dir, &mut loaded.entries, None) {
        loaded
            .problems
            .push(format!("could not save the undo history: {e}"));
        return loaded; // the records stay for next time
    }
    for (path, _) in left {
        let _ = fs::remove_file(path);
    }
    loaded
}

/// Saves the history (keeping the newest entries). `undoing` is a run that is
/// being undone now: it stays in the file until that is finished.
pub fn save(entries: &mut Vec<HistoryEntry>, undoing: Option<&HistoryEntry>) -> Result<(), String> {
    save_to(&data_dir(), entries, undoing)
}

/// Written to a temporary file first, so a crash can't leave half a file behind.
fn save_to(
    dir: &Path,
    entries: &mut Vec<HistoryEntry>,
    undoing: Option<&HistoryEntry>,
) -> Result<(), String> {
    if entries.len() > MAX_ENTRIES {
        entries.drain(..entries.len() - MAX_ENTRIES);
    }
    let mut all: Vec<&HistoryEntry> = entries.iter().chain(undoing).collect();
    all.sort_by(|a, b| a.when.cmp(&b.when));
    let json = serde_json::to_string(&all).map_err(|e| e.to_string())?;
    let file = dir.join("history.json");
    let tmp = dir.join("history.json.tmp");
    let write = || {
        fs::create_dir_all(dir)?;
        let mut f = File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?; // on the disk before it replaces the old one
        drop(f);
        fs::rename(&tmp, &file)
    };
    write().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{Journal, Step};
    use crate::suction::Move;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mobe_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn unfinished_runs_are_added_to_the_history_once() {
        let dir = temp_dir("unfinished");
        let running = dir.join("running");
        let mut j = Journal::start(&running, Path::new("root"), false).unwrap();
        j.note(&Step::Move(Move {
            from: "root/s/a".into(),
            to: "root/a".into(),
        }))
        .unwrap();
        let record = fs::read(j.path()).unwrap();
        let path = j.path().to_path_buf();
        drop(j);

        // Another copy of the app may still be working on it.
        assert!(load_from(&dir, false).entries.is_empty() && path.exists());

        let loaded = load_from(&dir, true);
        assert_eq!((loaded.entries.len(), loaded.notes.len()), (1, 1));
        assert!(loaded.entries[0].label().contains("1 moved, interrupted"));
        assert!(!path.exists());

        // Stopped after saving, before the record was deleted: not added twice.
        fs::write(&path, record).unwrap();
        assert_eq!(load_from(&dir, true).entries.len(), 1);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_being_undone_stays_in_the_file() {
        let dir = temp_dir("undoing");
        let mut entry = HistoryEntry::new(Report::default());
        entry.report.undoing = true;
        save_to(&dir, &mut Vec::new(), Some(&entry)).unwrap();
        let loaded = load_from(&dir, true);
        assert_eq!((loaded.entries.len(), loaded.notes.len()), (1, 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_history_is_kept_aside() {
        let dir = temp_dir("damaged");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("history.json"), "[{\"when").unwrap();
        let loaded = load_from(&dir, true);
        assert!(loaded.entries.is_empty() && loaded.problems.len() == 1);
        assert!(dir.join("history-damaged.json").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
