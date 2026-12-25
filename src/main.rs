// No console window behind the app in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! MoBe Siphon (called MoBe File Manager up to version 0.5).
//!
//! Drop a folder on the window (or pick one) and every file in its subfolders
//! is pulled up into it. Closing the window hides it to the system tray
//! (Windows); use the tray icon's "Exit" to quit.
//!
//! Command line:
//!   mobe_siphon.exe                 open the window (with tray icon)
//!   mobe_siphon.exe --tray          start hidden in the tray
//!   mobe_siphon.exe "C:\Some\Folder" pull that folder up right away
//!                                          (used by the Explorer right-click menu)
//!
//! Only one copy runs: a second launch hands its folders to the first one.

mod app;
mod history;
mod journal;
mod logfile;
mod migrate;
mod preview;
mod settings;
mod single_instance;
mod suction;
mod update;

#[cfg(windows)]
mod context_menu;
#[cfg(windows)]
mod tray;

use std::ffi::OsString;
use std::path::PathBuf;

use eframe::egui;

pub const APP_NAME: &str = "MoBe Siphon";
pub const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/icon_256.png");
pub const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/icon_32.png");

/// What the program was started with.
pub struct StartArgs {
    pub start_hidden: bool,
    /// Folders to pull up at once (from the Explorer right-click menu).
    pub folders: Vec<PathBuf>,
    /// The saved profile to use for these folders.
    pub profile: Option<String>,
    /// Receives later launches (see `single_instance`).
    pub listener: Option<interprocess::local_socket::Listener>,
    /// What was carried over from the old name, for the log.
    pub notes: Vec<String>,
}

fn main() -> eframe::Result {
    let mut args = StartArgs {
        start_hidden: false,
        folders: Vec::new(),
        profile: None,
        listener: None,
        notes: Vec::new(),
    };
    let mut updated = false;
    for a in std::env::args_os().skip(1) {
        if a == "--tray" {
            args.start_hidden = true;
        } else if a == update::UPDATED_ARG {
            updated = true;
        } else if let Some(name) = a.to_str().and_then(|a| a.strip_prefix(PROFILE_ARG)) {
            args.profile = Some(decode_argument(name));
        } else {
            args.folders.push(folder_argument(a));
        }
    }

    // If the app is already running, give it our folders and stop here.
    let start = if updated {
        single_instance::take_over()
    } else {
        single_instance::start(&args.folders, !args.start_hidden, args.profile.clone())
    };
    match start {
        single_instance::Start::Handed => return Ok(()),
        single_instance::Start::First(listener) => args.listener = listener,
    }
    args.notes = migrate::carry_over_from_old_name();
    if updated {
        args.notes
            .push(format!("Updated to version {}.", update::CURRENT));
    }
    update::clean_up();

    let (rgba, width, height) = decode_png(WINDOW_ICON_PNG);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([1000.0, 560.0])
            .with_min_inner_size([640.0, 380.0])
            .with_icon(egui::IconData {
                rgba,
                width,
                height,
            }),
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, args)))),
    )
}

/// Decodes one of the embedded PNG icons to RGBA pixels.
pub fn decode_png(png: &[u8]) -> (Vec<u8>, u32, u32) {
    let img = image::load_from_memory(png)
        .expect("embedded icon is a valid PNG")
        .to_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
}

/// Comes before the name of a profile on the command line.
pub const PROFILE_ARG: &str = "--profile=";

/// Writes text so that nothing in it means something to Windows or Explorer in
/// a command: "Big photos" becomes "Big=20photos".
#[cfg_attr(not(windows), allow(dead_code))]
pub fn encode_argument(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("={b:02X}"),
        })
        .collect()
}

/// The opposite of [`encode_argument`]. Text that isn't encoded stays as it is.
fn decode_argument(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let code = tail
            .get(..2)
            .filter(|_| b == b'=')
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match code {
            Some(byte) => {
                out.push(byte);
                rest = &tail[2..];
            }
            None => {
                out.push(b);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A folder from the command line. For the root of a drive, the Explorer menu passes
/// `"D:\"`, where the backslash turns the closing quote into part of the text: `D:"`.
fn folder_argument(arg: OsString) -> PathBuf {
    match arg.to_str().and_then(|s| s.strip_suffix('"')) {
        Some(drive) => format!("{drive}\\").into(),
        None => arg.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names_survive_the_command_line() {
        for name in ["Photos", "Big photos", "100% \"Été\" & more\\", "a=20b"] {
            let encoded = encode_argument(name);
            assert!(
                encoded
                    .bytes()
                    .all(|b| b == b'=' || b.is_ascii_alphanumeric())
            );
            assert_eq!(decode_argument(&encoded), name);
        }
        assert_eq!(decode_argument("My photos="), "My photos=");
    }

    /// The release notes come from there, so a release without them would fail.
    #[test]
    fn this_version_is_in_the_changelog() {
        let heading = format!("## {}", env!("CARGO_PKG_VERSION"));
        assert!(
            include_str!("../CHANGELOG.md")
                .lines()
                .any(|l| l.trim_end() == heading),
            "add \"{heading}\" to CHANGELOG.md"
        );
    }

    #[test]
    fn drive_roots_from_explorer() {
        for (arg, folder) in [
            ("D:\"", "D:\\"),
            ("D:\\", "D:\\"),
            ("C:\\Été 2026", "C:\\Été 2026"),
        ] {
            assert_eq!(folder_argument(arg.into()), PathBuf::from(folder));
        }
    }
}
