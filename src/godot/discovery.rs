use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use regex::Regex;
use serde::Serialize;
use tokio::process::Command;

use crate::validation::normalize_host_path;

/// Metadata about a discovered and verified Godot Engine installation.
#[derive(Debug, Clone, Serialize)]
pub struct GodotInfo {
    pub executable: PathBuf,
    pub version: String,
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GodotInfo {
    /// Returns `true` when the engine supports Godot 4.4+ `.uid` resource files.
    pub fn supports_uids(&self) -> bool {
        self.major > 4 || (self.major == 4 && self.minor >= 4)
    }
}

/// Resolves a candidate path that may point directly to an executable or to a
/// Godot installation folder (such as Steam's `Godot Engine` folder).
pub fn resolve_godot_candidate(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![normalize_host_path(path.to_path_buf())];
    }
    if !path.is_dir() {
        return Vec::new();
    }

    let mut preferred = Vec::new();
    let mut others = Vec::new();

    // Common exact names first
    for exact in [
        "godot.windows.opt.tools.64.exe",
        "godot.exe",
        "Godot.exe",
        "godot4.exe",
        "godot",
        "godot4",
    ] {
        let candidate = path.join(exact);
        if candidate.is_file() {
            preferred.push(normalize_host_path(candidate));
        }
    }

    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if !entry_path.is_file() {
                continue;
            }
            let Some(name) = entry_path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            let is_godot_bin = lower.starts_with("godot")
                && (lower.ends_with(".exe")
                    || !lower.contains('.')
                    || lower.ends_with(".x86_64")
                    || lower.ends_with(".arm64"));
            if !is_godot_bin {
                continue;
            }

            let normalized = normalize_host_path(entry_path);
            if preferred.contains(&normalized) {
                continue;
            }

            // Prefer primary GUI/tools binaries over *_console.exe wrappers unless needed
            if lower.contains("console") {
                others.push(normalized);
            } else {
                preferred.push(normalized);
            }
        }
    }

    preferred.extend(others);
    preferred
}

/// Parses `major.minor.patch` from the first line of `godot --version`.
pub fn parse_godot_version(raw: &str) -> Option<(String, u32, u32, u32)> {
    let trimmed = raw.lines().next()?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let re = Regex::new(r"^(\d+)\.(\d+)(?:\.(\d+))?").ok()?;
    let caps = re.captures(trimmed)?;
    let major: u32 = caps.get(1)?.as_str().parse().ok()?;
    let minor: u32 = caps.get(2)?.as_str().parse().ok()?;
    let patch: u32 = caps
        .get(3)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0);
    Some((trimmed.to_string(), major, minor, patch))
}

async fn probe_godot_binary(exe: &Path) -> Option<GodotInfo> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .ok()?
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let (version, major, minor, patch) = parse_godot_version(&stdout)?;
    Some(GodotInfo {
        executable: normalize_host_path(exe.to_path_buf()),
        version,
        major,
        minor,
        patch,
    })
}

fn collect_candidate_paths(explicit_path: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    let push_path = |p: PathBuf, seen: &mut HashSet<PathBuf>, candidates: &mut Vec<PathBuf>| {
        for resolved in resolve_godot_candidate(&p) {
            if seen.insert(resolved.clone()) {
                candidates.push(resolved);
            }
        }
    };

    // 1. Explicit CLI flag
    if let Some(p) = explicit_path {
        push_path(p.to_path_buf(), &mut seen, &mut candidates);
    }

    // 2. GODOT_PATH environment variable
    if let Some(env_path) = std::env::var_os("GODOT_PATH") {
        let p = PathBuf::from(env_path);
        if p.exists() {
            push_path(p, &mut seen, &mut candidates);
        } else if seen.insert(p.clone()) {
            candidates.push(p);
        }
    }

    // 3. PATH search
    if let Some(path_env) = std::env::var_os("PATH") {
        let bin_names: &[&str] = if cfg!(windows) {
            &[
                "godot.exe",
                "godot4.exe",
                "godot.windows.opt.tools.64.exe",
                "Godot.exe",
            ]
        } else {
            &["godot", "godot4"]
        };
        for dir in std::env::split_paths(&path_env) {
            for bin in bin_names {
                let candidate = dir.join(bin);
                if candidate.is_file() {
                    push_path(candidate, &mut seen, &mut candidates);
                }
            }
        }
    }

    // 4. Platform-specific common install & Steam locations
    #[cfg(windows)]
    {
        let lib_re = Regex::new(r#""path"\s+"([^"]+)""#).ok();
        for steam_root in [
            r"C:\Program Files (x86)\Steam",
            r"C:\Program Files\Steam",
            r"D:\Steam",
            r"E:\Steam",
        ] {
            let vdf = Path::new(steam_root)
                .join("steamapps")
                .join("libraryfolders.vdf");
            if let Some(re) = &lib_re
                && let Ok(content) = std::fs::read_to_string(&vdf)
            {
                for caps in re.captures_iter(&content) {
                    let lib_path = caps[1].replace(r"\\", r"\");
                    push_path(
                        PathBuf::from(lib_path)
                            .join("steamapps")
                            .join("common")
                            .join("Godot Engine"),
                        &mut seen,
                        &mut candidates,
                    );
                }
            }
        }

        // Fallback check across drive letters for SteamLibrary / Steam
        for letter in b'C'..=b'Z' {
            let drive = format!("{}:\\", letter as char);
            let drive_path = Path::new(&drive);
            if !drive_path.exists() {
                continue;
            }
            for suffix in [
                r"SteamLibrary\steamapps\common\Godot Engine",
                r"Steam\steamapps\common\Godot Engine",
                r"Program Files\Godot",
                r"Program Files\Godot_4",
                r"Program Files (x86)\Godot",
                r"Program Files (x86)\Godot_4",
            ] {
                let candidate_dir = drive_path.join(suffix);
                if candidate_dir.exists() {
                    push_path(candidate_dir, &mut seen, &mut candidates);
                }
            }
        }

        if let Some(userprofile) = std::env::var_os("USERPROFILE") {
            let home = PathBuf::from(userprofile);
            push_path(home.join("Godot"), &mut seen, &mut candidates);
            push_path(
                home.join("scoop").join("shims").join("godot.exe"),
                &mut seen,
                &mut candidates,
            );
        }
        if let Some(localappdata) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(localappdata);
            push_path(
                local.join("Programs").join("Godot"),
                &mut seen,
                &mut candidates,
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        for p in [
            "/Applications/Godot.app/Contents/MacOS/Godot",
            "/Applications/Godot_4.app/Contents/MacOS/Godot",
            "/opt/homebrew/bin/godot",
            "/usr/local/bin/godot",
        ] {
            push_path(PathBuf::from(p), &mut seen, &mut candidates);
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            push_path(
                home.join("Applications/Godot.app/Contents/MacOS/Godot"),
                &mut seen,
                &mut candidates,
            );
            push_path(
                home.join("Applications/Godot_4.app/Contents/MacOS/Godot"),
                &mut seen,
                &mut candidates,
            );
            push_path(
                home.join("Library/Application Support/Steam/steamapps/common/Godot Engine/Godot.app/Contents/MacOS/Godot"),
                &mut seen,
                &mut candidates,
            );
        }
    }

    #[cfg(target_os = "linux")]
    {
        for p in ["/usr/bin/godot", "/usr/local/bin/godot", "/snap/bin/godot"] {
            push_path(PathBuf::from(p), &mut seen, &mut candidates);
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            push_path(home.join(".local/bin/godot"), &mut seen, &mut candidates);
            push_path(
                home.join(".local/share/Steam/steamapps/common/Godot Engine"),
                &mut seen,
                &mut candidates,
            );
        }
    }

    candidates
}

/// Detects and validates a working Godot Engine executable.
pub async fn detect_godot(explicit_path: Option<&Path>) -> Result<GodotInfo, String> {
    let candidates = collect_candidate_paths(explicit_path);
    if candidates.is_empty() {
        return Err(
            "Could not find a Godot executable in PATH, GODOT_PATH, Steam libraries, or standard install folders. Set GODOT_PATH or pass --godot-path."
                .to_string(),
        );
    }

    for candidate in &candidates {
        tracing::debug!(candidate = %candidate.display(), "Probing Godot candidate");
        if let Some(info) = probe_godot_binary(candidate).await {
            tracing::info!(
                executable = %info.executable.display(),
                version = %info.version,
                "Detected Godot Engine"
            );
            return Ok(info);
        }
    }

    Err(format!(
        "Checked {} Godot candidate path(s) without finding a working executable (checked: {}). Set GODOT_PATH to your Godot 4 executable.",
        candidates.len(),
        candidates
            .iter()
            .take(5)
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_and_standard_godot_versions() {
        let (ver, maj, min, pat) = parse_godot_version("4.7.2.stable.steam.ed1daf0bf\n").unwrap();
        assert_eq!(ver, "4.7.2.stable.steam.ed1daf0bf");
        assert_eq!((maj, min, pat), (4, 7, 2));

        let (ver2, maj2, min2, pat2) = parse_godot_version("4.3.stable.official").unwrap();
        assert_eq!(ver2, "4.3.stable.official");
        assert_eq!((maj2, min2, pat2), (4, 3, 0));
    }
}
