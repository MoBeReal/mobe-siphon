//! "Check for updates": asks GitHub for the latest release of the project and
//! compares its version with this one. "Update now" downloads the new .exe,
//! checks it, puts it in place of this one and starts it. That only happens
//! when the user chooses it.
//!
//! GitHub only answers without signing in for public repositories, so the
//! repository must be public for this to work.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const REPO: &str = "MoBeReal/mobe-siphon";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Tells the new version that it was started by an update.
pub const UPDATED_ARG: &str = "--updated";

/// The .exe of a release, with what is needed to check the download.
#[derive(Debug, Clone, PartialEq)]
pub struct Installable {
    pub url: String,
    pub size: u64,
    /// SHA-256 of the file, as 64 lowercase hex digits.
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct Release {
    /// "0.5.0" (without the "v").
    pub version: String,
    pub title: String,
    pub notes: String,
    /// The release page on github.com.
    pub page_url: String,
    /// The .exe attached to the release, if there is one.
    pub download_url: Option<String>,
    /// Set if the app can install it by itself.
    pub installable: Option<Installable>,
}

#[derive(Debug)]
pub enum Outcome {
    Newer(Release),
    UpToDate { latest: String },
    NoReleases,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    /// "sha256:..."
    digest: Option<String>,
}

impl GhAsset {
    fn installable(&self) -> Option<Installable> {
        let sha256 = self.digest.as_deref()?.strip_prefix("sha256:")?;
        let ours = format!("https://github.com/{REPO}/releases/download/");
        (self.browser_download_url.starts_with(&ours)
            && self.size > 0
            && sha256.len() == 64
            && sha256.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Installable {
            url: self.browser_download_url.clone(),
            size: self.size,
            sha256: sha256.to_lowercase(),
        })
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    // Windows' own TLS and certificate store (no extra C libraries to build).
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .build(),
    )
}

/// Asks GitHub for the latest release. Blocks for up to ~15 seconds, so it
/// runs on a background thread.
pub fn check() -> Result<Outcome, String> {
    let agent = agent(Duration::from_secs(15));
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut response = agent
        .get(&url)
        .header("User-Agent", &format!("MoBeSiphon/{CURRENT}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("could not reach GitHub: {e}"))?;

    match response.status().as_u16() {
        200 => {}
        404 => return Ok(Outcome::NoReleases),
        403 | 429 => {
            return Err("GitHub is limiting requests right now; try again in an hour.".into());
        }
        code => return Err(format!("GitHub answered with error {code}.")),
    }
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("could not read GitHub's answer: {e}"))?;
    outcome_from_json(&text, CURRENT)
}

fn outcome_from_json(json: &str, current: &str) -> Result<Outcome, String> {
    let gh: GhRelease =
        serde_json::from_str(json).map_err(|e| format!("unexpected answer from GitHub: {e}"))?;
    let version = gh.tag_name.trim_start_matches(['v', 'V']).to_string();
    if !is_newer(&version, current) {
        return Ok(Outcome::UpToDate { latest: version });
    }
    let exe = gh
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().ends_with(".exe"));
    let installable = exe.and_then(GhAsset::installable);
    let download_url = exe
        .map(|a| a.browser_download_url.clone())
        .filter(|u| is_github_url(u));
    Ok(Outcome::Newer(Release {
        title: gh
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| gh.tag_name.clone()),
        notes: gh.body.unwrap_or_default(),
        page_url: if is_github_url(&gh.html_url) {
            gh.html_url
        } else {
            format!("https://github.com/{REPO}/releases")
        },
        download_url,
        installable,
        version,
    }))
}

/// "mobe_siphon.exe" -> "mobe_siphon.exe.new", in the same folder.
fn beside(exe: &Path, ending: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

/// Downloads the new version next to `exe` and checks that it is exactly the
/// file GitHub has. Returns where it is.
pub fn download(
    new: &Installable,
    exe: &Path,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let to = beside(exe, ".new");
    // First, so that a folder that can't be written to is noticed right away.
    let file = File::create(&to).map_err(|e| {
        format!(
            "the folder of the app can't be written to ({e}). Download the new version instead."
        )
    })?;
    let result = (|| {
        let response = agent(Duration::from_secs(30 * 60))
            .get(&new.url)
            .header("User-Agent", &format!("MoBeSiphon/{CURRENT}"))
            .call()
            .map_err(|e| format!("could not reach GitHub: {e}"))?;
        if response.status().as_u16() != 200 {
            return Err(format!(
                "GitHub answered with error {}.",
                response.status().as_u16()
            ));
        }
        save_checked(response.into_body().into_reader(), file, new, done, cancel)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&to);
    }
    result.map(|()| to)
}

fn save_checked(
    from: impl Read,
    mut to: File,
    expected: &Installable,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut from = from.take(expected.size + 1);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("canceled".into());
        }
        let n = from
            .read(&mut buf)
            .map_err(|e| format!("the download stopped: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        to.write_all(&buf[..n])
            .map_err(|e| format!("could not save the download: {e}"))?;
        size += n as u64;
        done.store(size, Ordering::Relaxed);
    }
    let hash: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if size != expected.size || hash != expected.sha256 {
        return Err("the download is damaged or incomplete. Nothing was changed.".into());
    }
    to.sync_all()
        .map_err(|e| format!("could not save the download: {e}"))
}

/// Puts the downloaded version in place of `exe` and starts it with `start`. A
/// running .exe can't be overwritten on Windows, but it can be renamed. If
/// anything goes wrong, the old version is put back.
pub fn install(
    exe: &Path,
    new: &Path,
    start: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let old = beside(exe, ".old");
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).map_err(|e| format!("could not replace the old version: {e}"))?;
    let result = fs::rename(new, exe)
        .map_err(|e| format!("could not put the new version in place: {e}"))
        .and_then(|()| start(exe).map_err(|e| format!("could not start the new version: {e}")));
    if result.is_err() {
        let _ = fs::remove_file(exe);
        fs::rename(&old, exe).map_err(|e| {
            format!(
                "the update failed and the old version could not be put back ({e}). It is here: {}",
                old.display()
            )
        })?;
        let _ = fs::remove_file(new);
    }
    result
}

pub fn start_updated(exe: &Path) -> std::io::Result<()> {
    std::process::Command::new(exe)
        .arg(UPDATED_ARG)
        .spawn()
        .map(drop)
}

/// Removes the old version after an update, once it has closed.
pub fn clean_up() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let old = beside(&exe, ".old");
    if old.exists() {
        std::thread::spawn(move || {
            for _ in 0..20 {
                if fs::remove_file(&old).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
}

/// Only links to GitHub are ever opened.
pub fn is_github_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
}

/// "0.10.1" > "0.9.3"; anything that isn't a version is never newer.
pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse(remote), parse(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

fn parse(v: &str) -> Option<(u64, u64, u64)> {
    // Ignore anything after the numbers, e.g. "1.2.3-beta".
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let major = parts.next()??;
    let minor = parts.next().unwrap_or(Some(0))?;
    let patch = parts.next().unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.4.1", "0.4.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.4.0", "0.4.0"));
        assert!(!is_newer("0.3.9", "0.4.0"));
        assert!(!is_newer("nightly", "0.4.0"));
        assert!(is_newer("0.5.0-beta", "0.4.0"));
    }

    #[test]
    fn only_checkable_files_of_this_project_are_installed() {
        let asset = |url: &str, digest: Option<String>| GhAsset {
            name: "x.exe".into(),
            browser_download_url: url.into(),
            size: 5,
            digest,
        };
        let ours = "https://github.com/MoBeReal/mobe-siphon/releases/download/v1/x.exe";
        let good = || Some(format!("sha256:{}", "A".repeat(64)));
        assert_eq!(
            asset(ours, good()).installable().unwrap().sha256,
            "a".repeat(64)
        );
        assert!(asset(ours, None).installable().is_none());
        assert!(
            asset(ours, Some("sha256:12".into()))
                .installable()
                .is_none()
        );
        let other = "https://github.com/someone/else/releases/download/v1/x.exe";
        assert!(asset(other, good()).installable().is_none());
    }

    #[test]
    fn downloads_are_checked_and_replace_the_old_version() {
        let dir = std::env::temp_dir().join(format!("mobe_update_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("app.exe");
        let new = beside(&exe, ".new");
        let expected = Installable {
            url: String::new(),
            size: 5,
            sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into(),
        };
        let save = |text: &str| {
            let (done, cancel) = (AtomicU64::new(0), AtomicBool::new(false));
            let to = File::create(&new).unwrap();
            save_checked(text.as_bytes(), to, &expected, &done, &cancel)
        };
        assert!(save("hell").is_err() && save("hellO").is_err() && save("hello!").is_err());
        let read = |p: &Path| fs::read_to_string(p).unwrap();

        // The new version doesn't start: the old one comes back.
        fs::write(&exe, "old").unwrap();
        save("hello").unwrap();
        assert!(install(&exe, &new, |_| Err(std::io::Error::other("no"))).is_err());
        assert_eq!(read(&exe), "old");
        assert!(!new.exists());

        // Nothing to install: same.
        assert!(install(&exe, &new, |_| Ok(())).is_err());
        assert_eq!(read(&exe), "old");

        save("hello").unwrap();
        install(&exe, &new, |_| Ok(())).unwrap();
        assert_eq!(read(&exe), "hello");
        assert_eq!(read(&beside(&exe, ".old")), "old");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Downloads the latest release for real: `cargo test real_download -- --ignored`
    #[test]
    #[ignore = "needs the internet"]
    fn real_download() {
        let agent = agent(Duration::from_secs(15));
        let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
        let json = agent.get(&url).header("User-Agent", "MoBeSiphon").call();
        let json = json.unwrap().body_mut().read_to_string().unwrap();
        let Outcome::Newer(release) = outcome_from_json(&json, "0.0.1").unwrap() else {
            panic!("no release");
        };
        let new = release.installable.expect("can be installed");
        let dir = std::env::temp_dir().join(format!("mobe_download_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (done, cancel) = (AtomicU64::new(0), AtomicBool::new(false));
        let file = download(&new, &dir.join("app.exe"), &done, &cancel).unwrap();
        assert!(fs::read(&file).unwrap().starts_with(b"MZ"));
        assert_eq!(done.load(Ordering::Relaxed), new.size);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_github_answer() {
        let json = r#"{"tag_name":"v0.5.0","name":"","body":"Fixes","html_url":"https://github.com/MoBeReal/mobe-siphon/releases/tag/v0.5.0",
            "assets":[{"name":"notes.txt","browser_download_url":"https://github.com/x/notes.txt"},
                      {"name":"MoBeSiphon-v0.5.0-windows-x64.exe","browser_download_url":"https://github.com/MoBeReal/mobe-siphon/releases/download/v0.5.0/MoBeSiphon-v0.5.0-windows-x64.exe"}]}"#;
        match outcome_from_json(json, "0.4.0").unwrap() {
            Outcome::Newer(r) => {
                assert_eq!(r.version, "0.5.0");
                assert_eq!(r.title, "v0.5.0");
                assert!(r.download_url.unwrap().ends_with("windows-x64.exe"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            outcome_from_json(json, "0.5.0").unwrap(),
            Outcome::UpToDate { .. }
        ));
    }
}
