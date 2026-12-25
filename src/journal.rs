//! Keeps Undo safe when a run is cut short by a crash or a power cut.
//!
//! The history is only written when a run is over, so while it is going each
//! step is added to a small file of its own, just *before* it is done. The file
//! is deleted once the run is in the history. If one is still there when the
//! app starts, that run never finished, and it is put in the history from here.
//!
//! The last steps in the file may not have happened. `suction::undo` finds out
//! by looking at where the files are (see [`Report::interrupted`]).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::history::HistoryEntry;
use crate::suction::{Duplicate, Move, Report};

/// How often the file is forced onto the disk. Doing that for every file would
/// make big runs crawl; a crash of only the app loses nothing either way.
const SYNC_EVERY: Duration = Duration::from_millis(200);

/// The first line of the file.
#[derive(Serialize, Deserialize)]
struct Header {
    when: String,
    root: PathBuf,
    #[serde(default)]
    each_subfolder: bool,
}

/// Something a run is about to do.
#[derive(Debug, Serialize, Deserialize)]
pub enum Step {
    Move(Move),
    RemoveDuplicate(Duplicate),
    RemoveFolder(PathBuf),
    CreateFolder(PathBuf),
    /// The step before this one didn't work.
    Failed,
}

pub struct Journal {
    path: PathBuf,
    file: File,
    synced: Option<Instant>,
}

impl Journal {
    /// Starts the file for a run on `root`, in the folder `dir`.
    pub fn start(dir: &Path, root: &Path, each_subfolder: bool) -> std::io::Result<Self> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        fs::create_dir_all(dir)?;
        let now = chrono::Local::now();
        let path = dir.join(format!(
            "run-{}-{}.jsonl",
            now.format("%Y%m%d-%H%M%S-%3f"),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let mut journal = Self {
            path,
            file,
            synced: None,
        };
        journal.line(&Header {
            when: now.format("%Y-%m-%d %H:%M").to_string(),
            root: root.to_path_buf(),
            each_subfolder,
        })?;
        Ok(journal)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn line(&mut self, value: &impl Serialize) -> std::io::Result<()> {
        let mut line = serde_json::to_string(value)?;
        line.push('\n');
        self.file.write_all(line.as_bytes())
    }

    pub fn note(&mut self, step: &Step) -> std::io::Result<()> {
        self.line(step)?;
        if self.synced.is_none_or(|t| t.elapsed() >= SYNC_EVERY) {
            self.file.sync_data()?;
            self.synced = Some(Instant::now());
        }
        Ok(())
    }
}

/// Reads what an interrupted run did. None if the file holds nothing useful.
fn read(text: &str) -> Option<HistoryEntry> {
    let mut lines = text.lines();
    let header: Header = serde_json::from_str(lines.next()?).ok()?;
    let mut steps: Vec<Step> = Vec::new();
    // The last line can be cut off: stop at the first one that isn't whole.
    for step in lines.map_while(|l| serde_json::from_str(l).ok()) {
        match step {
            Step::Failed => drop(steps.pop()),
            step => steps.push(step),
        }
    }
    let mut report = Report {
        root: header.root,
        each_subfolder: header.each_subfolder,
        interrupted: true,
        ..Default::default()
    };
    for step in steps {
        match step {
            Step::Move(m) => report.moves.push(m),
            Step::RemoveDuplicate(d) => report.duplicates.push(d),
            Step::RemoveFolder(d) => report.removed_dirs.push(d),
            Step::CreateFolder(d) => report.created_dirs.push(d),
            Step::Failed => {}
        }
    }
    report.count_moves();
    report.changed_anything().then_some(HistoryEntry {
        when: header.when,
        report,
        id: 0,
    })
}

/// Files left behind by runs that never finished, with what they did. Delete
/// each file once its run is saved in the history.
pub fn left_behind(dir: &Path) -> Vec<(PathBuf, Option<HistoryEntry>)> {
    let Ok(items) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = items
        .filter_map(|i| i.ok().map(|i| i.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|p| {
            let bytes = fs::read(&p).ok()?;
            let entry = read(&String::from_utf8_lossy(&bytes));
            Some((p, entry))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_off_file_is_read_up_to_the_last_whole_line() {
        let header = r#"{"when":"2026-12-24 10:00","root":"r"}"#;
        let a = r#"{"Move":{"from":"r/s/a","to":"r/a"}}"#;
        let b = r#"{"Move":{"from":"r/s/b","to":"r/b"}}"#;
        let moves = |text: String| read(&text).map(|e| e.report.moves.len());
        assert_eq!(moves(format!("{header}\n{a}\n{b}\n")), Some(2));
        assert_eq!(moves(format!("{header}\n{a}\n{}", &b[..20])), Some(1));
        assert_eq!(moves(format!("{header}\n{a}\n\0\0\0\0")), Some(1));
        assert_eq!(moves(format!("{header}\n{a}\n\"Failed\"\n{b}\n")), Some(1));
        assert_eq!(moves(format!("{header}\n{a}\n\"Failed\"\n")), None);
        assert_eq!(moves(String::new()), None);
    }
}
