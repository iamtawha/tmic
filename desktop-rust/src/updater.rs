//! Lightweight GitHub Releases in-place self-updater (zero extra HTTP crate deps).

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
    Downloading(String),
    ReadyToRestart(String),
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

/// Downloads the new `.exe` to `%TEMP%\airmic-update.exe` (call from background thread).
pub fn download_update_exe(url: &str) -> Result<String, String> {
    let tmp_path = std::env::temp_dir().join("airmic-update.exe");
    let tmp_str = tmp_path.to_string_lossy().to_string();
    let status = Command::new("curl.exe")
        .args(["-sL", "--fail", "--max-time", "60", "-o", &tmp_str, url])
        .status()
        .map_err(|e| format!("Download failed: {e}"))?;

    if !status.success() {
        return Err("Download failed".to_string());
    }
    Ok(tmp_str)
}

/// Replaces the current `.exe` in-place after processes exit, then relaunches AirMic.
pub fn apply_update_and_restart(staged_exe: &str) -> Result<(), String> {
    let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = current_exe.to_string_lossy().to_string();
    let s_escaped = staged_exe.replace('\'', "''");
    let t_escaped = target.replace('\'', "''");
    let script = format!(
        "$t='{t_escaped}'; $s='{s_escaped}'; \
         Start-Sleep -Milliseconds 600; \
         Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -eq $t }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}; \
         Stop-Process -Name 'airmic-desktop' -Force -ErrorAction SilentlyContinue; \
         for ($i=0; $i -lt 15; $i++) {{ \
           try {{ Move-Item -LiteralPath $s -Destination $t -Force -ErrorAction Stop; break }} \
           catch {{ Start-Sleep -Milliseconds 400 }} \
         }}; \
         Start-Sleep -Milliseconds 300; \
         Start-Process -FilePath $t"
    );
    Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .spawn()
        .map_err(|e| format!("Failed to launch updater: {e}"))?;
    Ok(())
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
