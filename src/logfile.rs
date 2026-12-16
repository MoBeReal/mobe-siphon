//! Writes chosen log lines to a file per day, e.g. `2026-12-14.log`, in
//! %LOCALAPPDATA%\MoBeSiphon\logs on Windows.

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;

fn data_base() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Where the app keeps its log files and undo history.
pub fn data_dir() -> PathBuf {
    data_base().join("MoBeSiphon")
}

/// The same folder from before the app was renamed (version 0.5 and earlier).
pub fn old_data_dir() -> PathBuf {
    data_base().join("MoBeFileManager")
}

pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

#[derive(Default)]
pub struct LogFile {
    open: Option<(String, BufWriter<File>)>,
}

impl LogFile {
    /// Appends one line (already time-stamped). Errors are ignored: the log
    /// file must never stop the app from working.
    pub fn write(&mut self, line: &str) {
        let day = chrono::Local::now().format("%Y-%m-%d").to_string();
        if self.open.as_ref().is_none_or(|(d, _)| *d != day) {
            self.open = None;
            let dir = log_dir();
            let _ = fs::create_dir_all(&dir);
            if let Ok(f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(format!("{day}.log")))
            {
                self.open = Some((day, BufWriter::new(f)));
            }
        }
        if let Some((_, w)) = &mut self.open {
            let _ = writeln!(w, "{line}");
        }
    }

    pub fn flush(&mut self) {
        if let Some((_, w)) = &mut self.open {
            let _ = w.flush();
        }
    }
}

/// Opens a folder in Explorer (or the file manager elsewhere).
pub fn open_folder(dir: &std::path::Path) {
    let _ = fs::create_dir_all(dir);
    open(dir.as_os_str());
}

/// Opens a web page in the default browser.
pub fn open_url(url: &str) {
    open(std::ffi::OsStr::new(url));
}

fn open(target: &std::ffi::OsStr) {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    let _ = std::process::Command::new(program).arg(target).spawn();
}
