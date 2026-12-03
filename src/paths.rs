//! Pure path utilities, OneDrive/SharePoint library detection, glob matching,
//! and SharePoint/Windows filename validation & sanitization.

use crate::model::{
    CloudProvider, CloudStorageItem, CustomCloudStorage, OneDriveKind, OneDriveLibrary,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const SHAREPOINT_ILLEGAL_CHARS: &[char] = &['"', '*', ':', '<', '>', '?', '/', '\\', '|'];

/// Expand a leading `~` or `~/` to the given home directory.
pub fn expand_home(input: &str, home: &Path) -> PathBuf {
    if input == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(input)
}

/// Normalize user-pasted address bar paths:
/// strips surrounding quotes, decodes `file://` and `file://localhost/` URLs,
/// unescapes Terminal drag-and-drop `\ ` spaces, normalizes `..`/`.` segments, and expands `~`.
pub fn normalize_input_path(input: &str, home: &Path) -> PathBuf {
    let mut s = input.trim().to_string();
    if s.is_empty() {
        return home.to_path_buf();
    }

    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s = s[1..s.len() - 1].to_string();
    }

    if let Some(rest) = s.strip_prefix("file://") {
        let trimmed = rest.strip_prefix("localhost").unwrap_or(rest);
        s = percent_decode(trimmed);
    }

    s = s.replace("\\ ", " ");

    // Normalize stray backslashes if someone pastes a slash-mixed path (only when no POSIX slash exists)
    if !s.contains('/') && s.contains('\\') {
        s = s.replace('\\', "/");
    }

    let expanded = expand_home(&s, home);
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        home.join(expanded)
    };
    lexical_clean(&abs)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Pure lexical path cleaning (resolves `.` and `..` without touching the filesystem).
pub fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        out
    }
}

/// Single-quote a path safely for POSIX shells (`zsh`, `bash`, `sh`).
pub fn quote_for_shell(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

pub fn cd_command(path: &str) -> String {
    format!("cd {}", quote_for_shell(path))
}

pub fn parent_dir(path: &str) -> String {
    let p = Path::new(path);
    match p.parent() {
        Some(par) if !par.as_os_str().is_empty() => par.to_string_lossy().to_string(),
        _ => "/".to_string(),
    }
}

/// Returns `true` if `candidate` is equal to or strictly inside `ancestor`.
/// Critical for preventing the Inbound watcher from re-ingesting files written into Outbound!
pub fn is_subpath(candidate: &Path, ancestor: &Path) -> bool {
    if ancestor.as_os_str().is_empty() {
        return false;
    }
    let c = lexical_clean(candidate);
    let a = lexical_clean(ancestor);
    c == a || c.starts_with(&a)
}

/// Checks whether a filename violates OneDrive / SharePoint / Windows naming constraints.
pub fn validate_sharepoint_name(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("Empty filename".to_string());
    }
    if name.starts_with(' ') || name.ends_with(' ') {
        return Some("Leading or trailing space breaks SharePoint sync".to_string());
    }
    if name.ends_with('.') {
        return Some("Trailing period is illegal on Windows/SharePoint".to_string());
    }
    if name.starts_with("~$") {
        return Some("Office lock prefix (~$) is skipped by OneDrive".to_string());
    }
    for ch in SHAREPOINT_ILLEGAL_CHARS {
        if name.contains(*ch) {
            return Some(format!(
                "Contains '{ch}' which is illegal on SharePoint/Windows"
            ));
        }
    }
    if name.chars().any(|c| (c as u32) < 32) {
        return Some("Contains control character illegal on Windows".to_string());
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if RESERVED_WINDOWS_NAMES.contains(&stem.as_str()) {
        return Some(format!("'{stem}' is a reserved Windows device name"));
    }
    if name.chars().count() > 220 {
        return Some("Filename exceeds safe SharePoint length (220 chars)".to_string());
    }
    None
}

/// Sanitizes a filename so OneDrive & SharePoint on macOS and Windows will ALWAYS sync it cleanly.
pub fn sanitize_sharepoint_name(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| {
            if SHAREPOINT_ILLEGAL_CHARS.contains(&c) || (c as u32) < 32 {
                '_'
            } else {
                c
            }
        })
        .collect();

    cleaned = cleaned.trim().to_string();
    while cleaned.ends_with('.') || cleaned.ends_with(' ') {
        cleaned.pop();
    }
    if cleaned.starts_with("~$") {
        cleaned = format!("doc_{}", &cleaned[2..]);
    }
    if cleaned.is_empty() {
        cleaned = "untitled".to_string();
    }

    // Check reserved Windows device names (e.g. CON.txt -> _CON.txt)
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or(&cleaned)
        .to_ascii_uppercase();
    if RESERVED_WINDOWS_NAMES.contains(&stem.as_str()) {
        cleaned = format!("_{cleaned}");
    }

    // Truncate preserving extension if > 220 chars
    if cleaned.chars().count() > 220 {
        if let Some(dot) = cleaned.rfind('.') {
            let ext = &cleaned[dot..];
            let max_stem = 220usize.saturating_sub(ext.chars().count());
            let stem_part: String = cleaned[..dot].chars().take(max_stem).collect();
            cleaned = format!("{stem_part}{ext}");
        } else {
            cleaned = cleaned.chars().take(220).collect();
        }
    }

    cleaned
}

/// Case-insensitive glob matcher supporting `*`, `?`, and comma/semicolon-separated patterns.
/// Empty pattern or `*` matches everything.
pub fn glob_match_any(patterns: &str, text: &str) -> bool {
    let trimmed = patterns.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return true;
    }
    let text_lower = text.to_lowercase();
    for raw_pat in trimmed.split([',', ';']) {
        let pat = raw_pat.trim().to_lowercase();
        if pat.is_empty() {
            continue;
        }
        if glob_match_single(&pat, &text_lower) {
            return true;
        }
    }
    false
}

fn glob_match_single(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Detect OneDrive & SharePoint libraries on macOS:
/// - `~/Library/CloudStorage/OneDrive-<Org>` (personal)
/// - `~/Library/CloudStorage/OneDrive-SharedLibraries-<Org>/<Site> - <Library>` (shared SharePoint)
/// - Legacy `~/OneDrive*` folders if present and not duplicates.
pub fn detect_onedrive_libraries(home: &Path) -> Vec<OneDriveLibrary> {
    let cloud_dir = home.join("Library").join("CloudStorage");
    let mut libs = detect_onedrive_in_cloud_storage(&cloud_dir);

    // Also inspect legacy ~/OneDrive* folders if not already represented.
    if let Ok(entries) = fs::read_dir(home) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("OneDrive") && entry.path().is_dir() {
                let full = entry.path().to_string_lossy().to_string();
                let canonical = fs::canonicalize(entry.path())
                    .unwrap_or_else(|_| entry.path())
                    .to_string_lossy()
                    .to_string();
                let dup = libs.iter().any(|l| {
                    let lc = fs::canonicalize(&l.path)
                        .unwrap_or_else(|_| PathBuf::from(&l.path))
                        .to_string_lossy()
                        .to_string();
                    lc == canonical || l.path == full
                });
                if !dup {
                    let display = name
                        .strip_prefix("OneDrive - ")
                        .or_else(|| name.strip_prefix("OneDrive-"))
                        .filter(|s| !s.is_empty())
                        .unwrap_or("OneDrive")
                        .to_string();
                    libs.push(OneDriveLibrary {
                        name: display,
                        path: full,
                        kind: OneDriveKind::Personal,
                    });
                }
            }
        }
    }

    libs.sort_by(|a, b| {
        let kind_ord = (a.kind != OneDriveKind::Shared).cmp(&(b.kind != OneDriveKind::Shared));
        kind_ord.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    libs
}

pub fn detect_onedrive_in_cloud_storage(cloud_storage_dir: &Path) -> Vec<OneDriveLibrary> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(cloud_storage_dir) else {
        return out;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("OneDrive-SharedLibraries-") {
            if let Ok(sites) = fs::read_dir(&path) {
                for site in sites.flatten() {
                    let sp = site.path();
                    if sp.is_dir() {
                        let sname = site.file_name().to_string_lossy().to_string();
                        if !sname.starts_with('.') {
                            out.push(OneDriveLibrary {
                                name: sname,
                                path: sp.to_string_lossy().to_string(),
                                kind: OneDriveKind::Shared,
                            });
                        }
                    }
                }
            }
        } else if name.starts_with("OneDrive-") || name == "OneDrive" {
            let clean = name
                .strip_prefix("OneDrive-")
                .filter(|s| !s.is_empty())
                .unwrap_or("OneDrive")
                .to_string();
            out.push(OneDriveLibrary {
                name: clean,
                path: path.to_string_lossy().to_string(),
                kind: OneDriveKind::Personal,
            });
        }
    }

    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Dynamically detects ALL cloud/online storage mounts inside a macOS `CloudStorage` directory:
/// OneDrive, SharePoint Shared Libraries, Google Drive (expanding `My Drive` / `Shared drives`),
/// Dropbox, Box, Nextcloud, pCloud, Proton Drive, MEGA, Synology Drive, and any other FileProvider.
pub fn detect_cloud_in_cloud_storage_dir(cloud_storage_dir: &Path) -> Vec<CloudStorageItem> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(cloud_storage_dir) else {
        return out;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let lower = name.to_ascii_lowercase();

        if name.starts_with("OneDrive-SharedLibraries-") {
            if let Ok(sites) = fs::read_dir(&path) {
                for site in sites.flatten() {
                    let sp = site.path();
                    if sp.is_dir() {
                        let sname = site.file_name().to_string_lossy().to_string();
                        if !sname.starts_with('.') {
                            let full = sp.to_string_lossy().to_string();
                            out.push(CloudStorageItem {
                                id: format!("auto:sp:{full}"),
                                name: sname,
                                path: full,
                                provider: CloudProvider::SharePoint,
                                badge: "SP".to_string(),
                                is_custom: false,
                                is_shared: true,
                                exists: true,
                            });
                        }
                    }
                }
            }
        } else if name.starts_with("OneDrive-") || name == "OneDrive" {
            let clean = name
                .strip_prefix("OneDrive-")
                .filter(|s| !s.is_empty())
                .unwrap_or("OneDrive")
                .to_string();
            let full = path.to_string_lossy().to_string();
            out.push(CloudStorageItem {
                id: format!("auto:od:{full}"),
                name: clean,
                path: full,
                provider: CloudProvider::OneDrive,
                badge: "OD".to_string(),
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        } else if lower.starts_with("googledrive") || lower.starts_with("google drive") {
            let acct = name
                .strip_prefix("GoogleDrive-")
                .or_else(|| name.strip_prefix("Google Drive - "))
                .or_else(|| name.strip_prefix("Google Drive-"))
                .filter(|s| !s.is_empty())
                .unwrap_or("Google Drive");

            let my_drive = path.join("My Drive");
            let shared_drives = path.join("Shared drives");
            let mut added_sub = false;

            if my_drive.is_dir() {
                let full = my_drive.to_string_lossy().to_string();
                let label = if acct == "Google Drive" {
                    "Google Drive · My Drive".to_string()
                } else {
                    format!("Google Drive ({acct})")
                };
                out.push(CloudStorageItem {
                    id: format!("auto:gd:{full}"),
                    name: label,
                    path: full,
                    provider: CloudProvider::GoogleDrive,
                    badge: "GD".to_string(),
                    is_custom: false,
                    is_shared: false,
                    exists: true,
                });
                added_sub = true;
            }
            if shared_drives.is_dir() {
                let full = shared_drives.to_string_lossy().to_string();
                out.push(CloudStorageItem {
                    id: format!("auto:gd-shared:{full}"),
                    name: format!("Shared Drives ({acct})"),
                    path: full,
                    provider: CloudProvider::GoogleDrive,
                    badge: "GD".to_string(),
                    is_custom: false,
                    is_shared: true,
                    exists: true,
                });
                added_sub = true;
            }
            if !added_sub {
                let full = path.to_string_lossy().to_string();
                out.push(CloudStorageItem {
                    id: format!("auto:gd:{full}"),
                    name: format!("Google Drive ({acct})"),
                    path: full,
                    provider: CloudProvider::GoogleDrive,
                    badge: "GD".to_string(),
                    is_custom: false,
                    is_shared: false,
                    exists: true,
                });
            }
        } else if lower.starts_with("dropbox") {
            let full = path.to_string_lossy().to_string();
            out.push(CloudStorageItem {
                id: format!("auto:db:{full}"),
                name: name.replace("Dropbox-", "Dropbox · "),
                path: full,
                provider: CloudProvider::Dropbox,
                badge: "DB".to_string(),
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        } else if lower == "box-box" || lower.starts_with("box-") || lower == "box" {
            let full = path.to_string_lossy().to_string();
            let clean = if lower == "box-box" {
                "Box".to_string()
            } else {
                name
            };
            out.push(CloudStorageItem {
                id: format!("auto:bx:{full}"),
                name: clean,
                path: full,
                provider: CloudProvider::Box,
                badge: "BX".to_string(),
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        } else if lower.contains("nextcloud") || lower.contains("owncloud") {
            let full = path.to_string_lossy().to_string();
            out.push(CloudStorageItem {
                id: format!("auto:nc:{full}"),
                name,
                path: full,
                provider: CloudProvider::Nextcloud,
                badge: "NC".to_string(),
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        } else if lower.contains("icloud") {
            let full = path.to_string_lossy().to_string();
            out.push(CloudStorageItem {
                id: format!("auto:ic:{full}"),
                name: "iCloud Drive".to_string(),
                path: full,
                provider: CloudProvider::ICloud,
                badge: "IC".to_string(),
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        } else {
            // Any other macOS FileProvider domain (Proton Drive, pCloud, MEGA, Synology Drive, etc.)
            let full = path.to_string_lossy().to_string();
            let badge = derive_short_badge(&name);
            out.push(CloudStorageItem {
                id: format!("auto:fp:{full}"),
                name,
                path: full,
                provider: CloudProvider::Custom,
                badge,
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        }
    }

    out
}

fn derive_short_badge(name: &str) -> String {
    let letters: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(2)
        .collect();
    if letters.is_empty() {
        "CL".to_string()
    } else {
        letters.to_ascii_uppercase()
    }
}

/// Full dynamic cloud/online storage discovery combining:
/// 1. All macOS `~/Library/CloudStorage/*` FileProvider domains (SharePoint, OneDrive, Google Drive, Dropbox, Box, Nextcloud, Proton, etc.)
/// 2. macOS iCloud Drive (`~/Library/Mobile Documents/com~apple~CloudDocs`)
/// 3. Legacy desktop sync folders (`~/Google Drive`, `~/Dropbox`, `~/OneDrive*`, `~/Box`, `~/Nextcloud`, `~/pCloud Drive`, `~/MEGA`)
/// 4. User-defined `custom_cloud_storages` (any custom folder, Google Drive Shared Drive, rclone mount, NAS/WebDAV/SMB mount!)
pub fn detect_cloud_storages(
    home: &Path,
    custom_storages: &[CustomCloudStorage],
    hidden_paths: &[String],
) -> Vec<CloudStorageItem> {
    let hidden: HashSet<String> = hidden_paths
        .iter()
        .map(|p| lexical_clean(Path::new(p)).to_string_lossy().to_string())
        .collect();

    let mut seen_canon: HashSet<String> = HashSet::new();
    let mut items: Vec<CloudStorageItem> = Vec::new();

    let mut push_unique = |item: CloudStorageItem| {
        let clean_key = lexical_clean(Path::new(&item.path))
            .to_string_lossy()
            .to_string();
        if !item.is_custom && hidden.contains(&clean_key) {
            return;
        }
        let canon = fs::canonicalize(&item.path)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| clean_key);
        if seen_canon.insert(canon) {
            items.push(item);
        }
    };

    // 1. User-defined custom storages take precedence (so users can customize names/badges for any folder!)
    for c in custom_storages {
        if !c.enabled || c.path.trim().is_empty() {
            continue;
        }
        let expanded = normalize_input_path(&c.path, home);
        let full = expanded.to_string_lossy().to_string();
        let badge = if c.badge.trim().is_empty() {
            c.provider.default_badge().to_string()
        } else {
            c.badge.trim().chars().take(4).collect::<String>().to_ascii_uppercase()
        };
        let label = if c.name.trim().is_empty() {
            display_name(&full)
        } else {
            c.name.trim().to_string()
        };
        push_unique(CloudStorageItem {
            id: c.id.clone(),
            name: label,
            path: full,
            provider: c.provider,
            badge,
            is_custom: true,
            is_shared: c.provider == CloudProvider::SharePoint,
            exists: expanded.is_dir(),
        });
    }

    // 2. macOS ~/Library/CloudStorage/* (FileProvider domains)
    let cloud_dir = home.join("Library").join("CloudStorage");
    for item in detect_cloud_in_cloud_storage_dir(&cloud_dir) {
        push_unique(item);
    }

    // 3. macOS iCloud Drive
    let icloud_docs = home
        .join("Library")
        .join("Mobile Documents")
        .join("com~apple~CloudDocs");
    if icloud_docs.is_dir() {
        let full = icloud_docs.to_string_lossy().to_string();
        push_unique(CloudStorageItem {
            id: format!("auto:ic:{full}"),
            name: "iCloud Drive".to_string(),
            path: full,
            provider: CloudProvider::ICloud,
            badge: "IC".to_string(),
            is_custom: false,
            is_shared: false,
            exists: true,
        });
    }

    // 4. Legacy home-directory sync folders
    let legacy_checks: &[(&str, CloudProvider, &str)] = &[
        ("Google Drive", CloudProvider::GoogleDrive, "GD"),
        ("Dropbox", CloudProvider::Dropbox, "DB"),
        ("Box", CloudProvider::Box, "BX"),
        ("Nextcloud", CloudProvider::Nextcloud, "NC"),
        ("pCloud Drive", CloudProvider::Custom, "PC"),
        ("MEGA", CloudProvider::Custom, "MG"),
    ];
    for (folder, provider, badge) in legacy_checks {
        let p = home.join(folder);
        if p.is_dir() {
            let full = p.to_string_lossy().to_string();
            push_unique(CloudStorageItem {
                id: format!("auto:leg:{full}"),
                name: (*folder).to_string(),
                path: full,
                provider: *provider,
                badge: (*badge).to_string(),
                is_custom: false,
                is_shared: false,
                exists: true,
            });
        }
    }

    // Legacy ~/OneDrive* folders
    if let Ok(entries) = fs::read_dir(home) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("OneDrive") && entry.path().is_dir() {
                let full = entry.path().to_string_lossy().to_string();
                let display = name
                    .strip_prefix("OneDrive - ")
                    .or_else(|| name.strip_prefix("OneDrive-"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or("OneDrive")
                    .to_string();
                push_unique(CloudStorageItem {
                    id: format!("auto:od-leg:{full}"),
                    name: display,
                    path: full,
                    provider: CloudProvider::OneDrive,
                    badge: "OD".to_string(),
                    is_custom: false,
                    is_shared: false,
                    exists: true,
                });
            }
        }
    }

    items.sort_by(|a, b| {
        // Custom user storages first, then shared libraries, then alphabetical
        b.is_custom
            .cmp(&a.is_custom)
            .then_with(|| b.is_shared.cmp(&a.is_shared))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    items
}

pub fn display_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}
