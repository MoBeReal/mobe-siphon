//! Only one copy of the app runs at a time. A second launch (for example from
//! the Explorer right-click menu) hands its folders to the copy that is
//! already running and exits, so there is one tray icon, one history and one
//! set of options.
//!
//! The copies talk over a local socket (a named pipe on Windows).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Duration;

use interprocess::local_socket::{
    GenericNamespaced, Listener, ListenerOptions, Stream, prelude::*,
};
use serde::{Deserialize, Serialize};

/// What a second launch asks the running copy to do.
#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    /// Folders to pull up. Empty means "just show the window".
    pub folders: Vec<String>,
    pub show: bool,
    /// Use this saved profile for the folders instead of the current options.
    #[serde(default)]
    pub profile: Option<String>,
}

pub enum Start {
    /// This is the only copy; it listens for later launches (if it could).
    First(Option<Listener>),
    /// Another copy got the request; this one should exit.
    Handed,
}

fn socket_name() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    format!("MoBeSiphon-{user}.sock")
}

/// Decides whether this launch is the first copy.
pub fn start(folders: &[PathBuf], show: bool, profile: Option<String>) -> Start {
    // Folders must travel as text; in the rare case one can't, run on our own.
    let Some(folders) = folders
        .iter()
        .map(|f| f.to_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()
    else {
        return Start::First(None);
    };
    let request = Request {
        folders,
        show,
        profile,
    };
    let Ok(name) = socket_name().to_ns_name::<GenericNamespaced>() else {
        return Start::First(None);
    };

    // Several copies can start at once (Explorer starts one per selected
    // folder), so try a few times: hand over, or become the listener.
    for _ in 0..20 {
        if send(&name, &request).is_ok() {
            return Start::Handed;
        }
        match ListenerOptions::new().name(name.clone()).create_sync() {
            Ok(listener) => return Start::First(Some(listener)),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    Start::First(None)
}

/// After an update: waits for the old version to close and takes its place.
/// (Handing over to it, as `start` does, would close the new version instead.)
pub fn take_over() -> Start {
    if let Ok(name) = socket_name().to_ns_name::<GenericNamespaced>() {
        for _ in 0..300 {
            match ListenerOptions::new().name(name.clone()).create_sync() {
                Ok(listener) => return Start::First(Some(listener)),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
    Start::First(None)
}

fn send(name: &interprocess::local_socket::Name<'_>, request: &Request) -> std::io::Result<()> {
    let mut conn = BufReader::new(Stream::connect(name.borrow())?);
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    conn.get_mut().write_all(line.as_bytes())?;
    // Wait for the answer, so we only exit once the request was received.
    let mut answer = String::new();
    conn.read_line(&mut answer)?;
    if answer.trim() == "ok" {
        Ok(())
    } else {
        Err(std::io::Error::other("no answer"))
    }
}

/// Handles later launches on a background thread for as long as the app runs.
pub fn serve(listener: Listener, on_request: impl Fn(Request) + Send + 'static) {
    std::thread::spawn(move || {
        for conn in listener.incoming().filter_map(Result::ok) {
            let mut conn = BufReader::new(conn);
            let mut line = String::new();
            if conn.read_line(&mut line).is_err() {
                continue;
            }
            if let Ok(request) = serde_json::from_str::<Request>(&line) {
                let _ = conn.get_mut().write_all(b"ok\n");
                on_request(request);
            }
        }
    });
}
