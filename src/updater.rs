use std::fs::{self, File};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_API_URL: &str =
    "https://api.github.com/repos/devjoshi0/VIAmbience/releases?per_page=8";
const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/devjoshi0/VIAmbience/releases/download/";
const ASSET_NAME: &str = "VIAmbience.exe";
const MIN_EXE_BYTES: u64 = 100_000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub download_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SemVer {
    major: u32,
    minor: u32,
    patch: u32,
    /// `None` for stable releases (ranked higher than any prerelease).
    pre_beta: Option<u32>,
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;

    let pre_beta = if let Some(p) = pre {
        // Extract trailing number for prereleases like `beta.2`, `alpha.1`, `rc.1`.
        let num = p
            .rsplit('.')
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        Some(num)
    } else {
        None
    };

    Some(SemVer {
        major,
        minor,
        patch,
        pre_beta,
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    if (cand.major, cand.minor, cand.patch) != (cur.major, cur.minor, cur.patch) {
        return (cand.major, cand.minor, cand.patch) > (cur.major, cur.minor, cur.patch);
    }
    match (cur.pre_beta, cand.pre_beta) {
        (Some(_), None) => true,  // stable beats prerelease
        (None, Some(_)) => false, // prerelease never beats stable
        (Some(c), Some(n)) => n > c,
        (None, None) => false,
    }
}

pub fn is_allowed_download_url(url: &str) -> bool {
    url.starts_with(ALLOWED_DOWNLOAD_PREFIX) && url.ends_with(ASSET_NAME)
}

/// Extract a JSON string value for `"key": "value"` starting from `haystack[start..]`.
/// Handles simple GitHub Releases API strings without pulling `serde_json`.
fn find_json_string_after(haystack: &str, key: &str) -> Option<(String, usize)> {
    let needle = format!("\"{key}\"");
    let pos = haystack.find(&needle)?;
    let rest = &haystack[pos + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let val_start = 1;
    let mut end = val_start;
    let bytes = after_colon.as_bytes();
    while end < bytes.len() {
        if bytes[end] == b'\\' {
            end += 2;
            continue;
        }
        if bytes[end] == b'"' {
            let val = &after_colon[val_start..end];
            let consumed = pos + needle.len() + colon + 1
                + (rest[colon + 1..].len() - after_colon.len())
                + end
                + 1;
            return Some((val.replace("\\/", "/"), consumed));
        }
        end += 1;
    }
    None
}

/// Parse GitHub `/releases` JSON and return the highest valid release containing `VIAmbience.exe`
/// that is newer than `current_version`.
pub fn parse_latest_update_from_json(json: &str, current_version: &str) -> Option<UpdateInfo> {
    let mut best: Option<UpdateInfo> = None;
    let mut cursor = 0usize;

    while let Some((tag, consumed)) = find_json_string_after(&json[cursor..], "tag_name") {
        // Locate the start of this `"tag_name"` key so we never bleed `"draft":true`
        // from the preceding release object into this one.
        let key_rel = json[cursor..].find("\"tag_name\"").unwrap_or(0);
        let obj_start = cursor + key_rel;
        cursor += consumed;
        let next_tag_rel = json[cursor..]
            .find("\"tag_name\"")
            .unwrap_or(json.len() - cursor);
        let block = &json[obj_start..cursor + next_tag_rel];

        // Skip draft releases.
        if block.contains("\"draft\":true") || block.contains("\"draft\": true") {
            continue;
        }

        let version = tag.trim_start_matches('v').trim_start_matches('V').to_string();
        if !is_newer_version(current_version, &version) {
            continue;
        }

        // Find the `browser_download_url` matching `VIAmbience.exe`.
        let mut url_cursor = 0usize;
        let mut matched_url = None;
        while let Some((url, u_consumed)) =
            find_json_string_after(&block[url_cursor..], "browser_download_url")
        {
            url_cursor += u_consumed;
            if is_allowed_download_url(&url) {
                matched_url = Some(url);
                break;
            }
        }
        let Some(download_url) = matched_url else {
            continue;
        };

        let replace = match &best {
            None => true,
            Some(prev) => is_newer_version(&prev.version, &version),
        };
        if replace {
            best = Some(UpdateInfo {
                version,
                tag,
                download_url,
            });
        }
    }

    best
}

pub fn check_for_update() -> Result<Option<UpdateInfo>, String> {
    let output = Command::new("curl.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: VIAmbience-Updater",
            RELEASES_API_URL,
        ])
        .output()
        .map_err(|e| format!("Update check failed to launch curl: {e}"))?;

    if !output.status.success() {
        return Err(format!("Update check failed (status {})", output.status));
    }

    let body = String::from_utf8_lossy(&output.stdout);
    Ok(parse_latest_update_from_json(&body, CURRENT_VERSION))
}

pub fn is_valid_pe_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() < MIN_EXE_BYTES {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).is_ok() && &magic == b"MZ"
}

fn old_exe_path(exe_path: &Path) -> PathBuf {
    let mut p = exe_path.to_path_buf();
    p.set_extension("exe.old");
    p
}

fn new_exe_path(exe_path: &Path) -> PathBuf {
    let mut p = exe_path.to_path_buf();
    p.set_extension("exe.new");
    p
}

/// Remove any leftover `*.exe.old` / `*.exe.new` from a previous self-update.
pub fn cleanup_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(old_exe_path(&exe));
        let _ = fs::remove_file(new_exe_path(&exe));
    }
}

/// Download `info.download_url`, verify PE magic + size, swap into place via rename,
/// and return the path of the freshly installed executable ready to relaunch.
pub fn download_and_replace(info: &UpdateInfo) -> Result<PathBuf, String> {
    if !is_allowed_download_url(&info.download_url) {
        return Err("Refused untrusted update URL.".to_string());
    }
    let current_exe =
        std::env::current_exe().map_err(|e| format!("Failed to locate current exe: {e}"))?;
    let old_path = old_exe_path(&current_exe);
    let new_path = new_exe_path(&current_exe);

    let _ = fs::remove_file(&new_path);

    let status = Command::new("curl.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-fsSL",
            "--max-time",
            "60",
            "-H",
            "User-Agent: VIAmbience-Updater",
            "-o",
        ])
        .arg(&new_path)
        .arg(&info.download_url)
        .status()
        .map_err(|e| format!("Failed to start download: {e}"))?;

    if !status.success() {
        let _ = fs::remove_file(&new_path);
        return Err(format!("Download failed (status {status})."));
    }

    if !is_valid_pe_file(&new_path) {
        let _ = fs::remove_file(&new_path);
        return Err("Downloaded file was incomplete or invalid.".to_string());
    }

    let _ = fs::remove_file(&old_path);
    fs::rename(&current_exe, &old_path)
        .map_err(|e| format!("Failed to stage running executable: {e}"))?;

    if let Err(e) = fs::rename(&new_path, &current_exe) {
        // Roll back immediately so the user is never left without an exe.
        let _ = fs::rename(&old_path, &current_exe);
        let _ = fs::remove_file(&new_path);
        return Err(format!("Failed to install update: {e}"));
    }

    Ok(current_exe)
}

pub fn spawn_relaunched(exe_path: &Path) -> Result<(), String> {
    Command::new(exe_path)
        .args(["--show", "--after-update"])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Updated, please relaunch manually: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering_handles_beta_and_stable() {
        assert!(is_newer_version("0.1.0-beta.1", "0.1.0-beta.2"));
        assert!(is_newer_version("0.1.0-beta.2", "0.1.0-beta.10"));
        assert!(is_newer_version("0.1.0-beta.2", "0.1.0"));
        assert!(is_newer_version("0.1.0", "0.1.1-beta.1"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(!is_newer_version("0.1.0-beta.2", "0.1.0-beta.2"));
        assert!(!is_newer_version("0.1.0-beta.2", "0.1.0-beta.1"));
        assert!(!is_newer_version("0.1.0", "0.1.0-beta.9"));
    }

    #[test]
    fn parses_github_releases_json_and_picks_newest_valid_asset() {
        let json = r#"[
          {"tag_name":"v0.1.0-beta.4","draft":true,"assets":[{"browser_download_url":"https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.4/VIAmbience.exe"}]},
          {"tag_name":"v0.1.0-beta.3","draft":false,"assets":[
            {"browser_download_url":"https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.3/viambience-probe.exe"},
            {"browser_download_url":"https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.3/VIAmbience.exe"}
          ]},
          {"tag_name":"v0.1.0-beta.1","draft":false,"assets":[{"browser_download_url":"https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.1/VIAmbience.exe"}]}
        ]"#;

        let upd = parse_latest_update_from_json(json, "0.1.0-beta.2").expect("update expected");
        assert_eq!(upd.tag, "v0.1.0-beta.3");
        assert_eq!(upd.version, "0.1.0-beta.3");
        assert_eq!(
            upd.download_url,
            "https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.3/VIAmbience.exe"
        );
        assert!(parse_latest_update_from_json(json, "0.1.0-beta.3").is_none());
    }

    #[test]
    fn allowlist_rejects_untrusted_urls() {
        assert!(is_allowed_download_url(
            "https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.2/VIAmbience.exe"
        ));
        assert!(!is_allowed_download_url("https://evil.example/VIAmbience.exe"));
        assert!(!is_allowed_download_url(
            "https://github.com/devjoshi0/VIAmbience/releases/download/v0.1.0-beta.2/other.exe"
        ));
    }
}
