//! Lightweight GitHub Releases update checker (zero extra HTTP crate dependencies).

use std::process::Command;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_API: &str = "https://api.github.com/repos/iamtawha/tmic/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/iamtawha/tmic/releases";

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available { tag: String, url: String },
    Error(String),
}

/// Checks GitHub Releases API synchronously (call from a background thread).
pub fn check_latest_release() -> UpdateStatus {
    let output = Command::new("curl.exe")
        .args([
            "-sL",
            "--max-time",
            "8",
            "-H",
            "User-Agent: AirMic-Desktop",
            "-H",
            "Accept: application/vnd.github+json",
            RELEASES_API,
        ])
        .output();

    let Ok(out) = output else {
        return UpdateStatus::Error("curl.exe unavailable".to_string());
    };
    if !out.status.success() {
        return UpdateStatus::Error("Network error".to_string());
    }

    let body = String::from_utf8_lossy(&out.stdout);
    let Some(tag) = extract_json_string(&body, "tag_name") else {
        if body.contains("Not Found") {
            return UpdateStatus::UpToDate;
        }
        return UpdateStatus::Error("No release found".to_string());
    };

    let clean_tag = tag.trim_start_matches('v');
    if clean_tag == CURRENT_VERSION {
        return UpdateStatus::UpToDate;
    }

    let url = find_exe_download_url(&body)
        .or_else(|| extract_json_string(&body, "html_url"))
        .unwrap_or_else(|| RELEASES_PAGE.to_string());

    UpdateStatus::Available { tag, url }
}

fn find_exe_download_url(json: &str) -> Option<String> {
    let needle = "\"browser_download_url\"";
    let mut slice = json;
    while let Some(idx) = slice.find(needle) {
        let rest = &slice[idx + needle.len()..];
        if let Some(colon) = rest.find(':') {
            let after = rest[colon + 1..].trim_start();
            if let Some(stripped) = after.strip_prefix('"') {
                if let Some(end) = stripped.find('"') {
                    let url = &stripped[..end];
                    if url.ends_with(".exe") {
                        return Some(url.to_string());
                    }
                }
            }
        }
        slice = rest;
    }
    None
}

pub fn open_url(url: &str) {
    let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let content = &after_colon[1..];
    let end = content.find('"')?;
    Some(content[..end].to_string())
}
