//! "Check for updates": asks GitHub for the latest release of the project and
//! compares its version with this one. Nothing is downloaded or installed;
//! the app only offers to open the download in the browser.
//!
//! GitHub only answers without signing in for public repositories, so the
//! repository must be public for this to work.

use std::time::Duration;

use serde::Deserialize;

pub const REPO: &str = "MoBeReal/mobe-file-manager";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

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
}

/// Asks GitHub for the latest release. Blocks for up to ~15 seconds, so it
/// runs on a background thread.
pub fn check() -> Result<Outcome, String> {
    // Windows' own TLS and certificate store (no extra C libraries to build).
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build(),
    );
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut response = agent
        .get(&url)
        .header("User-Agent", &format!("MoBeFileManager/{CURRENT}"))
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
    let download_url = gh
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().ends_with(".exe"))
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
        version,
    }))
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
    fn reads_github_answer() {
        let json = r#"{"tag_name":"v0.5.0","name":"","body":"Fixes","html_url":"https://github.com/MoBeReal/mobe-file-manager/releases/tag/v0.5.0",
            "assets":[{"name":"notes.txt","browser_download_url":"https://github.com/x/notes.txt"},
                      {"name":"MoBeFileManager-v0.5.0-windows-x64.exe","browser_download_url":"https://github.com/MoBeReal/mobe-file-manager/releases/download/v0.5.0/MoBeFileManager-v0.5.0-windows-x64.exe"}]}"#;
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
