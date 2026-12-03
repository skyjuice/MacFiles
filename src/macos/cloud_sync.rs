//! Native macOS FileProvider / CloudStorage sync-status inspection using Apple's
//! official `NSURL` ubiquitous resource keys (`NSURLIsUbiquitousItemKey`,
//! `NSURLUbiquitousItemIsUploadedKey`, `NSURLUbiquitousItemIsUploadingKey`,
//! `NSURLUbiquitousItemUploadingErrorKey`, `NSURLUbiquitousItemDownloadingStatusKey`,
//! `NSURLUbiquitousItemIsDownloadingKey`, `NSURLUbiquitousItemDownloadingErrorKey`).
//!
//! Works transparently with OneDrive, SharePoint, iCloud Drive, Google Drive, and Dropbox
//! FileProvider domains without touching private databases or requiring elevated privileges.

use crate::model::CloudSyncState;
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_foundation::NSString;
use std::ffi::CStr;
use std::fs;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};

/// If an outbound cloud transfer stays pending (not actively uploading, not yet uploaded)
/// longer than this threshold, surface a stall warning so a hung OneDrive is caught immediately.
pub const STALL_THRESHOLD_MS: u64 = 90_000;

const MAX_INSPECT_ITEMS: usize = 500;
const MAX_INSPECT_DEPTH: usize = 8;

#[link(name = "Foundation", kind = "framework")]
extern "C" {
    static NSURLIsUbiquitousItemKey: *const AnyObject;
    static NSURLUbiquitousItemIsUploadedKey: *const AnyObject;
    static NSURLUbiquitousItemIsUploadingKey: *const AnyObject;
    static NSURLUbiquitousItemUploadingErrorKey: *const AnyObject;
    static NSURLUbiquitousItemDownloadingStatusKey: *const AnyObject;
    static NSURLUbiquitousItemIsDownloadingKey: *const AnyObject;
    static NSURLUbiquitousItemDownloadingErrorKey: *const AnyObject;
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawCloudStatus {
    pub is_ubiquitous: bool,
    pub is_uploaded: Option<bool>,
    pub is_uploading: bool,
    pub upload_error: Option<String>,
    pub is_downloading: bool,
    pub is_cloud_only: bool,
    pub download_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferCloudSummary {
    pub state: CloudSyncState,
    pub synced_count: usize,
    pub total_count: usize,
    pub error: Option<String>,
}

unsafe fn nsstring_to_rust(obj: *mut AnyObject) -> Option<String> {
    if obj.is_null() {
        return None;
    }
    let ptr: *const c_char = msg_send![obj, UTF8String];
    if ptr.is_null() {
        return None;
    }
    Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
}

unsafe fn get_resource_obj(url: *mut AnyObject, key: *const AnyObject) -> *mut AnyObject {
    if url.is_null() || key.is_null() {
        return std::ptr::null_mut();
    }
    let mut val: *mut AnyObject = std::ptr::null_mut();
    let mut err: *mut AnyObject = std::ptr::null_mut();
    let ok: Bool = msg_send![url, getResourceValue: &mut val, forKey: key, error: &mut err];
    if ok.as_bool() {
        val
    } else {
        std::ptr::null_mut()
    }
}

unsafe fn get_resource_bool(url: *mut AnyObject, key: *const AnyObject) -> Option<bool> {
    let val = get_resource_obj(url, key);
    if val.is_null() {
        return None;
    }
    let b: Bool = msg_send![val, boolValue];
    Some(b.as_bool())
}

unsafe fn get_resource_error_desc(url: *mut AnyObject, key: *const AnyObject) -> Option<String> {
    let err_obj = get_resource_obj(url, key);
    if err_obj.is_null() {
        return None;
    }
    let desc: *mut AnyObject = msg_send![err_obj, localizedDescription];
    nsstring_to_rust(desc).or_else(|| Some("Cloud sync error".to_string()))
}

unsafe fn file_url_for_path(path: &Path) -> *mut AnyObject {
    let s = path.to_string_lossy();
    let ns_path = NSString::from_str(&s);
    msg_send![class!(NSURL), fileURLWithPath: &*ns_path]
}

/// Fast single-key check: is this path inside an active macOS FileProvider / CloudStorage domain?
pub fn is_ubiquitous_path(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    autoreleasepool(|_| unsafe {
        let url = file_url_for_path(path);
        get_resource_bool(url, NSURLIsUbiquitousItemKey).unwrap_or(false)
    })
}

/// Query Apple's live `NSURL` FileProvider resource values for a single file or directory.
pub fn query_raw_cloud_status(path: &Path) -> RawCloudStatus {
    if !path.exists() {
        return RawCloudStatus::default();
    }
    autoreleasepool(|_| unsafe {
        let url = file_url_for_path(path);
        if url.is_null() {
            return RawCloudStatus::default();
        }
        let is_ubiquitous = get_resource_bool(url, NSURLIsUbiquitousItemKey).unwrap_or(false);
        if !is_ubiquitous {
            return RawCloudStatus::default();
        }

        let is_uploaded = get_resource_bool(url, NSURLUbiquitousItemIsUploadedKey);
        let is_uploading = get_resource_bool(url, NSURLUbiquitousItemIsUploadingKey).unwrap_or(false);
        let upload_error = get_resource_error_desc(url, NSURLUbiquitousItemUploadingErrorKey);
        let is_downloading =
            get_resource_bool(url, NSURLUbiquitousItemIsDownloadingKey).unwrap_or(false);
        let download_error = get_resource_error_desc(url, NSURLUbiquitousItemDownloadingErrorKey);

        let dl_status_obj = get_resource_obj(url, NSURLUbiquitousItemDownloadingStatusKey);
        let dl_status = nsstring_to_rust(dl_status_obj);
        let is_cloud_only = dl_status
            .as_deref()
            .map(|s| s.contains("NotDownloaded"))
            .unwrap_or(false);

        RawCloudStatus {
            is_ubiquitous,
            is_uploaded,
            is_uploading,
            upload_error,
            is_downloading,
            is_cloud_only,
            download_error,
        }
    })
}

/// Pure classifier mapping raw macOS `NSURL` ubiquitous metadata to `CloudSyncState`.
pub fn classify_item_status(raw: &RawCloudStatus) -> (CloudSyncState, Option<String>) {
    if !raw.is_ubiquitous {
        return (CloudSyncState::None, None);
    }
    if let Some(err) = &raw.upload_error {
        return (CloudSyncState::Error, Some(format!("Upload error: {err}")));
    }
    if let Some(err) = &raw.download_error {
        return (CloudSyncState::Error, Some(format!("Download error: {err}")));
    }
    if raw.is_uploading {
        return (
            CloudSyncState::Uploading,
            Some("Uploading to OneDrive / SharePoint…".to_string()),
        );
    }
    if raw.is_uploaded == Some(false) {
        return (
            CloudSyncState::PendingUpload,
            Some("Copied locally — waiting for OneDrive to upload".to_string()),
        );
    }
    if raw.is_downloading {
        return (
            CloudSyncState::Downloading,
            Some("Downloading from cloud…".to_string()),
        );
    }
    if raw.is_cloud_only {
        return (
            CloudSyncState::CloudOnly,
            Some("Online-only in cloud (not downloaded to Mac)".to_string()),
        );
    }
    (
        CloudSyncState::Synced,
        Some("Synced to OneDrive / SharePoint".to_string()),
    )
}

/// Inspect a single file or folder's live macOS cloud sync status.
pub fn inspect_path(path: &Path) -> (CloudSyncState, Option<String>) {
    let raw = query_raw_cloud_status(path);
    classify_item_status(&raw)
}

/// Pure aggregation across all files belonging to an outbound cloud transfer.
pub fn summarize_item_states(
    items: &[RawCloudStatus],
    created_at_ms: u64,
    now_ms: u64,
) -> TransferCloudSummary {
    if items.is_empty() {
        return TransferCloudSummary {
            state: CloudSyncState::None,
            synced_count: 0,
            total_count: 0,
            error: None,
        };
    }

    let total = items.len();
    let any_ubiquitous = items.iter().any(|r| r.is_ubiquitous);
    if !any_ubiquitous {
        return TransferCloudSummary {
            state: CloudSyncState::LocalOnly,
            synced_count: 0,
            total_count: total,
            error: Some(
                "Destination folder is not managed by OneDrive / macOS FileProvider".to_string(),
            ),
        };
    }

    let mut synced = 0usize;
    let mut uploading = 0usize;
    let mut pending = 0usize;
    let mut first_error: Option<String> = None;

    for r in items {
        if let Some(err) = r.upload_error.as_ref().or(r.download_error.as_ref()) {
            if first_error.is_none() {
                first_error = Some(err.clone());
            }
            continue;
        }
        if r.is_uploading {
            uploading += 1;
        } else if r.is_ubiquitous && r.is_uploaded == Some(false) {
            pending += 1;
        } else if r.is_ubiquitous {
            // `is_uploaded == Some(true)` (or `None` with no pending/uploading/error flags)
            synced += 1;
        } else {
            pending += 1;
        }
    }

    if let Some(err) = first_error {
        return TransferCloudSummary {
            state: CloudSyncState::Error,
            synced_count: synced,
            total_count: total,
            error: Some(err),
        };
    }

    if synced == total {
        return TransferCloudSummary {
            state: CloudSyncState::Synced,
            synced_count: synced,
            total_count: total,
            error: None,
        };
    }

    if uploading > 0 {
        return TransferCloudSummary {
            state: CloudSyncState::Uploading,
            synced_count: synced,
            total_count: total,
            error: None,
        };
    }

    if pending > 0 && now_ms.saturating_sub(created_at_ms) >= STALL_THRESHOLD_MS {
        return TransferCloudSummary {
            state: CloudSyncState::Stalled,
            synced_count: synced,
            total_count: total,
            error: Some(
                "OneDrive has not uploaded these files yet — check OneDrive in the menu bar"
                    .to_string(),
            ),
        };
    }

    TransferCloudSummary {
        state: CloudSyncState::PendingUpload,
        synced_count: synced,
        total_count: total,
        error: None,
    }
}

fn collect_transfer_leaf_paths(path: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if out.len() >= MAX_INSPECT_ITEMS {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        out.push(path.to_path_buf());
        return;
    }

    let before = out.len();
    if depth < MAX_INSPECT_DEPTH {
        if let Ok(read) = fs::read_dir(path) {
            for entry in read.flatten() {
                if out.len() >= MAX_INSPECT_ITEMS {
                    break;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                collect_transfer_leaf_paths(&entry.path(), depth + 1, out);
            }
        }
    }
    // Empty directory: inspect the directory itself.
    if out.len() == before {
        out.push(path.to_path_buf());
    }
}

/// Inspect the real macOS FileProvider cloud-sync progress for a `TransferRecord`'s files.
/// Returns `None` if none of the transfer's files currently exist on disk (e.g. deleted later),
/// so callers can preserve a previously confirmed `Synced` state.
pub fn inspect_transfer_sync(
    files: &[String],
    dest_dir: &str,
    created_at_ms: u64,
    now_ms: u64,
) -> Option<TransferCloudSummary> {
    let mut leaves = Vec::new();
    let mut dir_roots = Vec::new();
    for f in files {
        let p = Path::new(f);
        if p.exists() {
            if p.is_dir() {
                dir_roots.push(p.to_path_buf());
            }
            collect_transfer_leaf_paths(p, 0, &mut leaves);
        }
    }

    if leaves.is_empty() {
        // Fallback: if `files` was empty (legacy record) and `dest_dir` exists, check `dest_dir`.
        if files.is_empty() && !dest_dir.is_empty() {
            let dp = Path::new(dest_dir);
            if dp.exists() {
                let raw = query_raw_cloud_status(dp);
                return Some(summarize_item_states(&[raw], created_at_ms, now_ms));
            }
        }
        return None;
    }

    let mut statuses: Vec<RawCloudStatus> =
        leaves.iter().map(|p| query_raw_cloud_status(p)).collect();

    // If a transferred directory itself has an explicit upload error or is still pending/uploading,
    // make sure we don't report `Synced` until the directory wrapper is synced too.
    for dir in &dir_roots {
        let dir_raw = query_raw_cloud_status(dir);
        if dir_raw.is_ubiquitous
            && (dir_raw.is_uploading
                || dir_raw.is_uploaded == Some(false)
                || dir_raw.upload_error.is_some())
        {
            statuses.push(dir_raw);
        }
    }

    Some(summarize_item_states(&statuses, created_at_ms, now_ms))
}
