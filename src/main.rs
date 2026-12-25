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
    /// Receives later launches (see `single_instance`).
    pub listener: Option<interprocess::local_socket::Listener>,
    /// What was carried over from the old name, for the log.
    pub notes: Vec<String>,
}

fn main() -> eframe::Result {
    let mut args = StartArgs {
        start_hidden: false,
        folders: Vec::new(),
        listener: None,
        notes: Vec::new(),
    };
    for a in std::env::args_os().skip(1) {
        if a == "--tray" {
            args.start_hidden = true;
        } else {
            args.folders.push(folder_argument(a));
        }
    }

    // If the app is already running, give it our folders and stop here.
    match single_instance::start(&args.folders, !args.start_hidden) {
        single_instance::Start::Handed => return Ok(()),
        single_instance::Start::First(listener) => args.listener = listener,
    }
    args.notes = migrate::carry_over_from_old_name();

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
