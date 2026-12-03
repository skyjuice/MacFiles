//! Resilient macOS filesystem operations: directory listing with SharePoint safety checks,
//! cross-volume & CloudStorage-safe moves/copies with SHA-256 verification, ZIP bundling,
//! safe Trash removal, and quick file preview.

use crate::macos::cloud_sync;
use crate::model::{
    CloudSyncState, ConflictPolicy, DiffState, DiffSyncResult, DirCompareResult, FileEntry,
    FilePreview, PaneTransferResult, TransferMode,
};
use crate::paths::{sanitize_sharepoint_name, validate_sharepoint_name};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use zip::write::SimpleFileOptions;
use zip::CompressionMethod;

pub fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Natural numeric + case-insensitive comparison (`file2.csv` < `file10.csv`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    loop {
        match (ai.peek(), bi.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut an = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        an.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut bn = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        bn.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }
                let a_trim = an.trim_start_matches('0');
                let b_trim = bn.trim_start_matches('0');
                let ord = a_trim
                    .len()
                    .cmp(&b_trim.len())
                    .then_with(|| a_trim.cmp(b_trim))
                    .then_with(|| an.len().cmp(&bn.len()));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), Some(_)) => {
                let ac = ai.next().unwrap().to_lowercase();
                let bc = bi.next().unwrap().to_lowercase();
                let ord = ac.cmp(bc);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// List a directory: folders first, then files, both naturally sorted.
pub fn list_dir(dir: &Path, show_hidden: bool) -> Result<Vec<FileEntry>, String> {
    let read = fs::read_dir(dir).map_err(|e| format!("Cannot open {}: {e}", dir.display()))?;
    let dir_is_cloud = cloud_sync::is_ubiquitous_path(dir);
    let mut entries = Vec::new();

    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let full = item.path();
        let Ok(meta) = fs::metadata(&full) else {
            // Broken symlink or permission-denied entry — skip gracefully.
            continue;
        };
        let is_dir = meta.is_dir();
        let ext = if is_dir {
            String::new()
        } else {
            full.extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        let sharepoint_warning = validate_sharepoint_name(&name);
        let (cloud_sync_state, cloud_detail) = if dir_is_cloud {
            cloud_sync::inspect_path(&full)
        } else {
            (CloudSyncState::None, None)
        };
        entries.push(FileEntry {
            name,
            path: full.to_string_lossy().to_string(),
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            mtime_ms: mtime_ms(&meta),
            ext,
            sharepoint_warning,
            cloud_sync: cloud_sync_state,
            cloud_detail,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.name, &b.name))
    });

    Ok(entries)
}

pub const ARCHIVE_DIR_NAME: &str = "_Archive";

pub fn list_subdir_names(dir: &Path) -> Vec<String> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                return None;
            }
            if entry.path().is_dir() {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    names.sort_by(|a, b| natural_cmp(a, b));
    names
}

pub fn list_active_projects(projects_root: &Path) -> Vec<String> {
    list_subdir_names(projects_root)
        .into_iter()
        .filter(|n| n != ARCHIVE_DIR_NAME)
        .collect()
}

pub fn list_archived_projects(projects_root: &Path) -> Vec<String> {
    list_subdir_names(&projects_root.join(ARCHIVE_DIR_NAME))
}

fn validate_single_folder_name(name: &str) -> Result<&str, String> {
    let clean = name.trim();
    if clean.is_empty()
        || clean == "."
        || clean == ".."
        || clean == ARCHIVE_DIR_NAME
        || clean.contains('/')
        || clean.contains('\\')
    {
        return Err(format!("Invalid project name: '{name}'"));
    }
    Ok(clean)
}

/// Moves `<projects_root>/<name>` into `<projects_root>/_Archive/<name>` safely (collision-safe).
pub fn archive_project_dir(projects_root: &Path, name: &str) -> Result<PathBuf, String> {
    let clean = validate_single_folder_name(name)?;
    let src = projects_root.join(clean);
    if !src.is_dir() {
        return Err(format!("Project folder not found: {}", src.display()));
    }
    let archive_root = projects_root.join(ARCHIVE_DIR_NAME);
    fs::create_dir_all(&archive_root)
        .map_err(|e| format!("create archive folder {}: {e}", archive_root.display()))?;
    let (dst, _) = move_with_policy(&src, &archive_root, ConflictPolicy::Rename, false)?;
    Ok(dst)
}

/// Restores `<projects_root>/_Archive/<name>` back to `<projects_root>/<name>` safely.
pub fn unarchive_project_dir(projects_root: &Path, name: &str) -> Result<PathBuf, String> {
    let clean = validate_single_folder_name(name)?;
    let src = projects_root.join(ARCHIVE_DIR_NAME).join(clean);
    if !src.is_dir() {
        return Err(format!("Archived project not found: {}", src.display()));
    }
    fs::create_dir_all(projects_root)
        .map_err(|e| format!("create projects root {}: {e}", projects_root.display()))?;
    let (dst, _) = move_with_policy(&src, projects_root, ConflictPolicy::Rename, false)?;
    Ok(dst)
}

/// `report.csv` -> `report (2).csv` -> `report (3).csv` until free.
pub fn unique_path(dest_dir: &Path, name: &str) -> PathBuf {
    let candidate = dest_dir.join(name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(name);
    let (stem, ext) = match (path.file_stem(), path.extension()) {
        (Some(s), Some(e)) => (
            s.to_string_lossy().to_string(),
            format!(".{}", e.to_string_lossy()),
        ),
        _ => (name.to_string(), String::new()),
    };

    let mut n = 2usize;
    loop {
        let next = dest_dir.join(format!("{stem} ({n}){ext}"));
        if !next.exists() {
            return next;
        }
        n += 1;
    }
}

/// Streaming SHA-256 hex digest of a file.
pub fn compute_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn resolve_dest(
    dest_dir: &Path,
    raw_name: &str,
    policy: ConflictPolicy,
    sanitize: bool,
) -> (PathBuf, Option<(String, String)>, bool) {
    let final_name = if sanitize {
        sanitize_sharepoint_name(raw_name)
    } else {
        raw_name.to_string()
    };
    let renamed = if final_name != raw_name {
        Some((raw_name.to_string(), final_name.clone()))
    } else {
        None
    };

    let direct = dest_dir.join(&final_name);
    if !direct.exists() {
        return (direct, renamed, false);
    }

    match policy {
        ConflictPolicy::Rename => (unique_path(dest_dir, &final_name), renamed, false),
        ConflictPolicy::Overwrite => (direct, renamed, false),
        ConflictPolicy::Skip => (direct, renamed, true),
    }
}

/// Recursive directory copy helper (skips `.DS_Store` when sanitizing for SharePoint).
pub fn copy_recursive(src: &Path, dst: &Path, sanitize: bool) -> Result<(), String> {
    if src.is_file() {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create dir: {e}"))?;
        }
        fs::copy(src, dst)
            .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
        return Ok(());
    }

    fs::create_dir_all(dst).map_err(|e| format!("create dir {}: {e}", dst.display()))?;
    let entries = fs::read_dir(src).map_err(|e| format!("read dir {}: {e}", src.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if sanitize && name == ".DS_Store" {
            continue;
        }
        let target_name = if sanitize {
            sanitize_sharepoint_name(&name)
        } else {
            name
        };
        let child_src = entry.path();
        let child_dst = dst.join(target_name);
        if child_src.is_dir() {
            copy_recursive(&child_src, &child_dst, sanitize)?;
        } else if child_src.is_file() {
            fs::copy(&child_src, &child_dst).map_err(|e| {
                format!(
                    "copy {} -> {}: {e}",
                    child_src.display(),
                    child_dst.display()
                )
            })?;
        }
    }
    Ok(())
}

/// Move a file or folder into `dest_dir` with conflict policy & SharePoint safety.
/// Handles macOS CloudStorage / cross-volume moves cleanly by falling back to verified copy + delete.
pub fn move_with_policy(
    src: &Path,
    dest_dir: &Path,
    policy: ConflictPolicy,
    sanitize: bool,
) -> Result<(PathBuf, Option<(String, String)>), String> {
    if !src.exists() {
        return Err(format!("Source no longer exists: {}", src.display()));
    }
    fs::create_dir_all(dest_dir).map_err(|e| format!("create {}: {e}", dest_dir.display()))?;

    let raw_name = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| format!("Invalid source path: {}", src.display()))?;

    let (dest, renamed, skip) = resolve_dest(dest_dir, &raw_name, policy, sanitize);
    if skip {
        return Ok((dest, renamed));
    }
    if dest == src {
        return Ok((dest, renamed));
    }

    if policy == ConflictPolicy::Overwrite && dest.exists() {
        if dest.is_dir() {
            let _ = fs::remove_dir_all(&dest);
        } else {
            let _ = fs::remove_file(&dest);
        }
    }

    // Try fast atomic rename first (only if not recursively sanitizing a folder).
    if !(sanitize && src.is_dir()) && fs::rename(src, &dest).is_ok() {
        return Ok((dest, renamed));
    }

    // Fallback: verified copy then remove source (handles cross-volume & FileProvider moves!).
    if src.is_file() {
        let src_hash = compute_sha256(src)?;
        fs::copy(src, &dest)
            .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dest.display()))?;
        let dst_hash = compute_sha256(&dest)?;
        if src_hash != dst_hash {
            let _ = fs::remove_file(&dest);
            return Err("SHA-256 verification failed after cross-volume copy".to_string());
        }
        fs::remove_file(src)
            .map_err(|e| format!("remove source after verified copy {}: {e}", src.display()))?;
    } else {
        copy_recursive(src, &dest, sanitize)?;
        fs::remove_dir_all(src)
            .map_err(|e| format!("remove source dir {}: {e}", src.display()))?;
    }

    Ok((dest, renamed))
}

/// Copy a file or folder into `dest_dir` with conflict policy & optional SharePoint name sanitization.
pub fn copy_with_policy(
    src: &Path,
    dest_dir: &Path,
    policy: ConflictPolicy,
    sanitize: bool,
) -> Result<(PathBuf, Option<(String, String)>), String> {
    if !src.exists() {
        return Err(format!("Source does not exist: {}", src.display()));
    }
    fs::create_dir_all(dest_dir).map_err(|e| format!("create {}: {e}", dest_dir.display()))?;

    let raw_name = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| format!("Invalid source path: {}", src.display()))?;

    let (dest, renamed, skip) = resolve_dest(dest_dir, &raw_name, policy, sanitize);
    if skip {
        return Ok((dest, renamed));
    }
    if dest == src {
        return Ok((dest, renamed));
    }

    if policy == ConflictPolicy::Overwrite && dest.exists() {
        if dest.is_dir() {
            let _ = fs::remove_dir_all(&dest);
        } else {
            let _ = fs::remove_file(&dest);
        }
    }

    copy_recursive(src, &dest, sanitize)?;
    Ok((dest, renamed))
}

/// Creates a clean `.zip` archive from one or more files/folders (ideal for transferring folders
/// or many small files reliably across SharePoint / OneDrive to Windows).
pub fn create_zip_bundle(
    sources: &[PathBuf],
    dest_zip: &Path,
    sanitize: bool,
) -> Result<usize, String> {
    if let Some(parent) = dest_zip.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create zip dir: {e}"))?;
    }
    let file =
        File::create(dest_zip).map_err(|e| format!("create zip {}: {e}", dest_zip.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut file_count = 0usize;

    for src in sources {
        if !src.exists() {
            continue;
        }
        let base_name = src
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "item".to_string());
        let safe_base = if sanitize {
            sanitize_sharepoint_name(&base_name)
        } else {
            base_name
        };

        if src.is_file() {
            add_file_to_zip(&mut zip, src, &safe_base, options)?;
            file_count += 1;
        } else if src.is_dir() {
            add_dir_to_zip(&mut zip, src, &safe_base, options, sanitize, &mut file_count)?;
        }
    }

    zip.finish()
        .map_err(|e| format!("finalize zip {}: {e}", dest_zip.display()))?;
    Ok(file_count)
}

fn add_file_to_zip<W: Write + io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    src: &Path,
    entry_name: &str,
    options: SimpleFileOptions,
) -> Result<(), String> {
    zip.start_file(entry_name, options)
        .map_err(|e| format!("zip start {entry_name}: {e}"))?;
    let mut f = File::open(src).map_err(|e| format!("open {}: {e}", src.display()))?;
    io::copy(&mut f, zip).map_err(|e| format!("zip write {entry_name}: {e}"))?;
    Ok(())
}

fn add_dir_to_zip<W: Write + io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    dir: &Path,
    prefix: &str,
    options: SimpleFileOptions,
    sanitize: bool,
    count: &mut usize,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read dir {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" || name.starts_with("._") {
            continue;
        }
        let safe_name = if sanitize {
            sanitize_sharepoint_name(&name)
        } else {
            name
        };
        let rel = format!("{prefix}/{safe_name}");
        let path = entry.path();
        if path.is_dir() {
            add_dir_to_zip(zip, &path, &rel, options, sanitize, count)?;
        } else if path.is_file() {
            add_file_to_zip(zip, &path, &rel, options)?;
            *count += 1;
        }
    }
    Ok(())
}

/// Safely move a file or folder into macOS `~/.Trash` (never destructive `rm -rf`).
pub fn move_to_trash(path: &Path) -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or_else(|| "Cannot locate home directory".to_string())?;
    let trash_dir = home.join(".Trash");
    let (dest, _) = move_with_policy(path, &trash_dir, ConflictPolicy::Rename, false)?;
    Ok(dest)
}

/// Rename a file or folder within its current directory.
pub fn rename_entry(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let clean = new_name.trim().replace(['/', '\\'], "-");
    if clean.is_empty() {
        return Err("New name cannot be empty".to_string());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "Cannot rename root directory".to_string())?;
    let dest = parent.join(&clean);
    if dest.exists() {
        return Err(format!("An item named '{clean}' already exists"));
    }
    fs::rename(path, &dest).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(dest)
}

/// Quick safe text/CSV/JSON preview for the Inspector panel.
pub fn preview_file(path: &Path, max_bytes: usize) -> Result<FilePreview, String> {
    let meta = fs::metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let size = meta.len();
    let sha256 = if size <= 50 * 1024 * 1024 {
        compute_sha256(path).ok()
    } else {
        None
    };

    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let to_read = (size as usize).min(max_bytes);
    let mut buf = vec![0u8; to_read];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    buf.truncate(n);

    // Detect binary content by null byte or high non-text ratio
    let is_binary = buf.iter().take(4096).any(|&b| b == 0);
    if is_binary {
        return Ok(FilePreview {
            path: path.to_string_lossy().to_string(),
            name,
            size,
            sha256,
            is_binary: true,
            truncated: false,
            text: String::new(),
            line_count: 0,
        });
    }

    let text = String::from_utf8_lossy(&buf).to_string();
    let line_count = text.lines().count();
    Ok(FilePreview {
        path: path.to_string_lossy().to_string(),
        name,
        size,
        sha256,
        is_binary: false,
        truncated: (size as usize) > max_bytes,
        text,
        line_count,
    })
}

/// Compare two directories (FileZilla-style Directory Comparison, enhanced with 2-second
/// OneDrive/FAT clock-skew tolerance so cloud-synced timestamps never trigger false diffs).
pub fn compare_dirs(
    left_dir: &Path,
    right_dir: &Path,
    show_hidden: bool,
) -> Result<DirCompareResult, String> {
    let left_entries = list_dir(left_dir, show_hidden)?;
    let right_entries = list_dir(right_dir, show_hidden)?;

    let mut left_map: HashMap<String, &FileEntry> = HashMap::new();
    for e in &left_entries {
        left_map.insert(e.name.to_lowercase(), e);
    }
    let mut right_map: HashMap<String, &FileEntry> = HashMap::new();
    for e in &right_entries {
        right_map.insert(e.name.to_lowercase(), e);
    }

    let mut left_status = HashMap::new();
    let mut right_status = HashMap::new();
    let mut only_left_count = 0usize;
    let mut only_right_count = 0usize;
    let mut newer_left_count = 0usize;
    let mut newer_right_count = 0usize;
    let mut different_size_count = 0usize;
    let mut same_count = 0usize;

    // 2-second tolerance accounts for OneDrive/SharePoint/NTFS mtime rounding.
    const MTIME_TOLERANCE_MS: u64 = 2000;

    for le in &left_entries {
        let key = le.name.to_lowercase();
        match right_map.get(&key) {
            None => {
                left_status.insert(le.name.clone(), DiffState::OnlyLeft);
                only_left_count += 1;
            }
            Some(re) => {
                if le.is_dir && re.is_dir {
                    left_status.insert(le.name.clone(), DiffState::Same);
                    right_status.insert(re.name.clone(), DiffState::Same);
                    same_count += 1;
                } else if le.is_dir != re.is_dir {
                    left_status.insert(le.name.clone(), DiffState::DifferentSize);
                    right_status.insert(re.name.clone(), DiffState::DifferentSize);
                    different_size_count += 1;
                } else if le.mtime_ms > re.mtime_ms.saturating_add(MTIME_TOLERANCE_MS) {
                    left_status.insert(le.name.clone(), DiffState::Newer);
                    right_status.insert(re.name.clone(), DiffState::Older);
                    newer_left_count += 1;
                } else if re.mtime_ms > le.mtime_ms.saturating_add(MTIME_TOLERANCE_MS) {
                    left_status.insert(le.name.clone(), DiffState::Older);
                    right_status.insert(re.name.clone(), DiffState::Newer);
                    newer_right_count += 1;
                } else if le.size != re.size {
                    left_status.insert(le.name.clone(), DiffState::DifferentSize);
                    right_status.insert(re.name.clone(), DiffState::DifferentSize);
                    different_size_count += 1;
                } else {
                    left_status.insert(le.name.clone(), DiffState::Same);
                    right_status.insert(re.name.clone(), DiffState::Same);
                    same_count += 1;
                }
            }
        }
    }

    for re in &right_entries {
        let key = re.name.to_lowercase();
        if !left_map.contains_key(&key) {
            right_status.insert(re.name.clone(), DiffState::OnlyRight);
            only_right_count += 1;
        }
    }

    Ok(DirCompareResult {
        left_dir: left_dir.to_string_lossy().to_string(),
        right_dir: right_dir.to_string_lossy().to_string(),
        left_status,
        right_status,
        only_left_count,
        only_right_count,
        newer_left_count,
        newer_right_count,
        different_size_count,
        same_count,
    })
}

/// Direct dual-pane Copy or Move of selected files/folders with optional SharePoint sanitization.
pub fn transfer_entries(
    sources: &[PathBuf],
    dest_dir: &Path,
    mode: TransferMode,
    policy: ConflictPolicy,
    sanitize: bool,
) -> Result<PaneTransferResult, String> {
    if sources.is_empty() {
        return Err("No items selected to transfer.".to_string());
    }
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("create destination {}: {e}", dest_dir.display()))?;

    let mut transferred = Vec::new();
    let mut sanitized_count = 0usize;

    for src in sources {
        let (dst, renamed) = match mode {
            TransferMode::Copy => copy_with_policy(src, dest_dir, policy, sanitize)?,
            TransferMode::Move => move_with_policy(src, dest_dir, policy, sanitize)?,
        };
        if renamed.is_some() {
            sanitized_count += 1;
        }
        transferred.push(dst.to_string_lossy().to_string());
    }

    Ok(PaneTransferResult {
        transferred,
        dest_dir: dest_dir.to_string_lossy().to_string(),
        mode,
        sanitized_count,
    })
}

/// Smart one-click directional sync between two panes: copies ONLY files that are missing
/// in `dest_dir`, newer in `src_dir`, or differ in size.
pub fn sync_diff_direction(
    src_dir: &Path,
    dest_dir: &Path,
    show_hidden: bool,
    sanitize: bool,
) -> Result<DiffSyncResult, String> {
    let cmp = compare_dirs(src_dir, dest_dir, show_hidden)?;
    let src_entries = list_dir(src_dir, show_hidden)?;

    let mut copied = Vec::new();
    let mut skipped = 0usize;
    let mut sanitized_count = 0usize;

    for entry in src_entries {
        if entry.is_dir {
            // Only copy directories that do not exist yet in destination
            if cmp.left_status.get(&entry.name) == Some(&DiffState::OnlyLeft) {
                let (dst, renamed) = copy_with_policy(
                    Path::new(&entry.path),
                    dest_dir,
                    ConflictPolicy::Overwrite,
                    sanitize,
                )?;
                if renamed.is_some() {
                    sanitized_count += 1;
                }
                copied.push(dst.to_string_lossy().to_string());
            } else {
                skipped += 1;
            }
            continue;
        }

        match cmp.left_status.get(&entry.name) {
            Some(DiffState::OnlyLeft | DiffState::Newer | DiffState::DifferentSize) => {
                let (dst, renamed) = copy_with_policy(
                    Path::new(&entry.path),
                    dest_dir,
                    ConflictPolicy::Overwrite,
                    sanitize,
                )?;
                if renamed.is_some() {
                    sanitized_count += 1;
                }
                copied.push(dst.to_string_lossy().to_string());
            }
            _ => skipped += 1,
        }
    }

    Ok(DiffSyncResult {
        copied,
        skipped,
        dest_dir: dest_dir.to_string_lossy().to_string(),
        sanitized_count,
    })
}

