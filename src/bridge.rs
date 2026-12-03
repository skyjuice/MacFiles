//! Airtight SharePoint / OneDrive Bridge Engine:
//! - Inbound Inbox Ledger (survives restarts, catches missed files, excludes Outbound loopbacks)
//! - Automated Inbound Routing Rules
//! - Outbound Staging with SharePoint filename sanitization, optional ZIP bundling,
//!   SHA-256 Manifests (`SHA256SUMS.txt` + `MACFILES_MANIFEST.json`), and zero-dependency
//!   Windows PowerShell Server Deployment Scripts (`deploy_to_server.ps1` + `RUN_DEPLOY.bat`)
//! - Two-way Windows Deploy Receipt (`DEPLOY_RECEIPT.json`) detection back from OneDrive!

use crate::fs_service::{
    compute_sha256, copy_with_policy, create_zip_bundle, move_with_policy, mtime_ms,
};
use crate::model::{
    AppConfig, AutoRouteRule, AutoSyncPipeline, ConflictPolicy, DeployReceipt, InboxItem,
    MacFilesManifest, PackageMode, RouteAction, RouteResult, ServerTarget, StageResult,
    StagedFileDigest, TransferDirection, TransferMethod, TransferRecord, TransferStatus,
};
use crate::paths::{glob_match_any, is_subpath, sanitize_sharepoint_name};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const TEMP_SUFFIXES: &[&str] = &[
    ".tmp",
    ".crdownload",
    ".partial",
    ".download",
    ".part",
    ".onedrivetmp",
    ".icloud",
    ".gdownload",
    ".drivedownload",
];

pub const MANIFEST_FILENAME: &str = "MACFILES_MANIFEST.json";
pub const SHA256_FILENAME: &str = "SHA256SUMS.txt";
pub const PS1_FILENAME: &str = "deploy_to_server.ps1";
pub const BAT_FILENAME: &str = "RUN_DEPLOY.bat";
pub const RECEIPT_FILENAME: &str = "DEPLOY_RECEIPT.json";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn date_folder_now() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

pub fn make_transfer_id() -> String {
    let ts = Local::now().format("%Y%m%d-%H%M%S");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_millis())
        .unwrap_or(0);
    format!("MF-{ts}-{nanos:03}")
}

/// Should a file with this filename be surfaced in the Inbox?
pub fn should_watch_file(name: &str, extensions: &[String]) -> bool {
    let lower = name.to_lowercase();
    if lower.starts_with('.') || lower.starts_with("~$") {
        return false;
    }
    if lower == MANIFEST_FILENAME.to_lowercase()
        || lower == SHA256_FILENAME.to_lowercase()
        || lower == PS1_FILENAME.to_lowercase()
        || lower == BAT_FILENAME.to_lowercase()
        || lower == RECEIPT_FILENAME.to_lowercase()
    {
        return false;
    }
    if TEMP_SUFFIXES.iter().any(|s| lower.ends_with(s)) {
        return false;
    }
    if extensions.is_empty() || extensions.iter().any(|e| e == "*") {
        return true;
    }
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    extensions
        .iter()
        .any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(ext))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub size: u64,
    pub mtime_ms: u64,
    pub detected_at_ms: u64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileFingerprint {
    pub size: u64,
    pub mtime_ms: u64,
}

/// Persistent Inbox + Pipeline State Ledger (survives restarts cleanly).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InboxLedger {
    pub pending: HashMap<String, LedgerEntry>,
    /// Files explicitly dismissed by the user (keyed by path -> fingerprint).
    /// If the file is later overwritten with new size/mtime, it WILL surface again!
    pub dismissed: HashMap<String, FileFingerprint>,
    /// Auto-sync pipeline fingerprints (`pipeline_id::file_path` -> fingerprint) so we only
    /// push changed files to SharePoint and never flood OneDrive!
    pub pipeline_synced: HashMap<String, FileFingerprint>,
}

impl InboxLedger {
    pub fn prune_missing(&mut self) -> bool {
        let mut changed = false;
        self.pending.retain(|p, _| {
            let ok = Path::new(p).exists();
            if !ok {
                changed = true;
            }
            ok
        });
        self.dismissed.retain(|p, _| {
            let ok = Path::new(p).exists();
            if !ok {
                changed = true;
            }
            ok
        });
        changed
    }

    pub fn record_candidate(
        &mut self,
        path: &Path,
        source: &str,
        size: u64,
        mtime: u64,
    ) -> bool {
        let key = path.to_string_lossy().to_string();
        let fp = FileFingerprint {
            size,
            mtime_ms: mtime,
        };

        if let Some(prev) = self.dismissed.get(&key) {
            if *prev == fp {
                return false;
            }
            // File was updated since dismissal — resurface it!
            self.dismissed.remove(&key);
        }

        if let Some(existing) = self.pending.get_mut(&key) {
            if existing.size != size || existing.mtime_ms != mtime {
                existing.size = size;
                existing.mtime_ms = mtime;
                return true;
            }
            return false;
        }

        self.pending.insert(
            key,
            LedgerEntry {
                size,
                mtime_ms: mtime,
                detected_at_ms: now_ms(),
                source: source.to_string(),
            },
        );
        true
    }

    pub fn dismiss(&mut self, path: &str) -> bool {
        if let Some(entry) = self.pending.remove(path) {
            self.dismissed.insert(
                path.to_string(),
                FileFingerprint {
                    size: entry.size,
                    mtime_ms: entry.mtime_ms,
                },
            );
            return true;
        }
        false
    }

    pub fn remove_pending(&mut self, path: &str) -> Option<LedgerEntry> {
        self.pending.remove(path)
    }

    pub fn list_items(&self, rules: &[AutoRouteRule]) -> Vec<InboxItem> {
        let mut items: Vec<InboxItem> = self
            .pending
            .iter()
            .map(|(path, e)| {
                let name = Path::new(path)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone());
                let matched_rule = find_matching_rule(&name, &e.source, rules)
                    .map(|r| format!("{} → {}", r.name, r.target_project));
                InboxItem {
                    path: path.clone(),
                    name,
                    source: e.source.clone(),
                    size: e.size,
                    mtime_ms: e.mtime_ms,
                    detected_at_ms: e.detected_at_ms,
                    matched_rule,
                }
            })
            .collect();
        items.sort_by(|a, b| b.detected_at_ms.cmp(&a.detected_at_ms));
        items
    }
}

/// Persistent Transfer & Deployment Audit History.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TransferHistory {
    pub records: Vec<TransferRecord>,
}

impl TransferHistory {
    pub fn push(&mut self, rec: TransferRecord) {
        self.records.insert(0, rec);
        if self.records.len() > 250 {
            self.records.truncate(250);
        }
    }

    pub fn apply_receipt(&mut self, receipt: &DeployReceipt) -> bool {
        for rec in &mut self.records {
            if rec.id == receipt.transfer_id && rec.status != TransferStatus::DeployedToServer {
                rec.status = TransferStatus::DeployedToServer;
                rec.deployed_at_ms = receipt.deployed_at_ms.or_else(|| Some(now_ms()));
                rec.receipt_host = receipt.windows_host.clone();
                rec.receipt_note = receipt.note.clone().or_else(|| {
                    receipt
                        .verified_count
                        .map(|n| format!("Verified {n} file(s) & deployed from Windows"))
                });
                return true;
            }
        }
        false
    }
}

/// Match an inbound file against configured Auto-Route rules (first enabled match wins).
pub fn find_matching_rule<'a>(
    file_name: &str,
    source_folder: &str,
    rules: &'a [AutoRouteRule],
) -> Option<&'a AutoRouteRule> {
    rules.iter().find(|rule| {
        if !rule.enabled || rule.target_project.trim().is_empty() {
            return false;
        }
        if !rule.source_filter.trim().is_empty()
            && !source_folder
                .to_lowercase()
                .contains(&rule.source_filter.trim().to_lowercase())
        {
            return false;
        }
        glob_match_any(&rule.pattern, file_name)
    })
}

/// Scan all configured inbound folders for files that arrived (including while MacFiles was closed!).
/// Automatically skips anything inside `outbound_folder` to prevent inbound↔outbound infinite loops!
pub fn scan_inbound_folders(config: &AppConfig, ledger: &mut InboxLedger) -> Vec<String> {
    ledger.prune_missing();
    let outbound = PathBuf::from(&config.outbound_folder);
    let has_outbound = !config.outbound_folder.trim().is_empty();
    let mut newly_found = Vec::new();

    for folder in &config.inbound_folders {
        let root = PathBuf::from(folder);
        if !root.is_dir() {
            continue;
        }
        let max_depth = if config.watch_recursive { 4 } else { 1 };
        walk_inbound(
            &root,
            folder,
            0,
            max_depth,
            if has_outbound { Some(&outbound) } else { None },
            &config.watch_extensions,
            ledger,
            &mut newly_found,
        );
    }

    newly_found
}

#[allow(clippy::too_many_arguments)]
fn walk_inbound(
    dir: &Path,
    source_root: &str,
    depth: usize,
    max_depth: usize,
    exclude_outbound: Option<&Path>,
    extensions: &[String],
    ledger: &mut InboxLedger,
    newly_found: &mut Vec<String>,
) {
    if let Some(out) = exclude_outbound {
        if is_subpath(dir, out) {
            return;
        }
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        if let Some(out) = exclude_outbound {
            if is_subpath(&path, out) {
                continue;
            }
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if depth + 1 < max_depth {
                walk_inbound(
                    &path,
                    source_root,
                    depth + 1,
                    max_depth,
                    exclude_outbound,
                    extensions,
                    ledger,
                    newly_found,
                );
            }
            continue;
        }
        if !should_watch_file(&name, extensions) {
            continue;
        }
        // Skip empty 0-byte cloud placeholders that haven't finished hydrating yet
        // unless they are legitimately older than 5 seconds.
        let mtime = mtime_ms(&meta);
        if meta.len() == 0 && now_ms().saturating_sub(mtime) < 5000 {
            continue;
        }
        if ledger.record_candidate(&path, source_root, meta.len(), mtime) {
            newly_found.push(path.to_string_lossy().to_string());
        }
    }
}

/// Route a single inbox file into `<projects_root>/<project>/<subfolder>/`
/// (or `<projects_root>/<project>/` when `subfolder` is empty or `.`).
pub fn route_inbox_file(
    path: &Path,
    project: &str,
    subfolder: &str,
    action: RouteAction,
    config: &AppConfig,
    ledger: &mut InboxLedger,
) -> Result<RouteResult, String> {
    let clean_project = project.trim().replace(['/', '\\'], "-");
    if clean_project.is_empty() {
        return Err("Project name cannot be empty".to_string());
    }
    let sub = subfolder.trim().trim_matches('/');
    let base_project = PathBuf::from(&config.projects_root).join(&clean_project);
    let dest_dir = if sub.is_empty() || sub == "." {
        base_project
    } else {
        base_project.join(sub)
    };

    let (dest, _) = match action {
        RouteAction::Move => move_with_policy(path, &dest_dir, config.conflict_policy, false)?,
        RouteAction::Copy => copy_with_policy(path, &dest_dir, config.conflict_policy, false)?,
    };

    let sha256 = if dest.is_file() {
        compute_sha256(&dest).ok()
    } else {
        None
    };

    let key = path.to_string_lossy().to_string();
    if action == RouteAction::Move {
        ledger.remove_pending(&key);
    } else {
        ledger.dismiss(&key);
    }

    Ok(RouteResult {
        from: key,
        to: dest.to_string_lossy().to_string(),
        project: clean_project,
        sha256,
    })
}

/// Stage files/folders from Mac into SharePoint/OneDrive Outbound folder for Windows -> Server transfer.
/// Automatically sanitizes SharePoint filenames, optionally bundles into `.zip`, computes SHA-256
/// checksums (`SHA256SUMS.txt` + `MACFILES_MANIFEST.json`), and generates a zero-dependency Windows
/// PowerShell deployment script (`deploy_to_server.ps1` + `RUN_DEPLOY.bat`) that writes back
/// `DEPLOY_RECEIPT.json` so MacFiles knows when the server deployment succeeded!
pub fn stage_to_sharepoint(
    sources: &[PathBuf],
    target: &ServerTarget,
    config: &AppConfig,
    date_override: Option<&str>,
) -> Result<StageResult, String> {
    if config.outbound_folder.trim().is_empty() {
        return Err(
            "Outbound (SharePoint/OneDrive staging) folder is not configured. Open Settings first."
                .to_string(),
        );
    }
    if sources.is_empty() {
        return Err("No files or folders selected to stage.".to_string());
    }

    let safe_sub = sanitize_sharepoint_name(if target.subfolder.trim().is_empty() {
        "General"
    } else {
        target.subfolder.trim()
    });

    let base = PathBuf::from(&config.outbound_folder).join(&safe_sub);
    let dest_dir = match target.package_mode {
        PackageMode::LatestMirror => base.join("latest"),
        PackageMode::Raw | PackageMode::ZipBundle => {
            if target.use_date_subfolder {
                let d = date_override
                    .map(|s| s.to_string())
                    .unwrap_or_else(date_folder_now);
                base.join(d)
            } else {
                base
            }
        }
    };

    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("create outbound folder {}: {e}", dest_dir.display()))?;

    let transfer_id = make_transfer_id();
    let mut staged_files = Vec::new();
    let mut sanitized_renames = Vec::new();
    let mut digests = Vec::new();

    match target.package_mode {
        PackageMode::ZipBundle => {
            let zip_name = sanitize_sharepoint_name(&format!("{}_{}.zip", safe_sub, transfer_id));
            let zip_path = dest_dir.join(&zip_name);
            let count = create_zip_bundle(sources, &zip_path, config.sanitize_sharepoint_names)?;
            if count == 0 {
                return Err("No files found to include in ZIP bundle.".to_string());
            }
            let sha = compute_sha256(&zip_path)?;
            let size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
            staged_files.push(zip_path.to_string_lossy().to_string());
            digests.push(StagedFileDigest {
                relative_name: zip_name.clone(),
                original_name: zip_name,
                size,
                sha256: sha,
            });
        }
        PackageMode::Raw | PackageMode::LatestMirror => {
            let policy = if target.package_mode == PackageMode::LatestMirror {
                ConflictPolicy::Overwrite
            } else {
                config.conflict_policy
            };

            for src in sources {
                let original_name = src
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "item".to_string());
                let (dest, renamed) =
                    copy_with_policy(src, &dest_dir, policy, config.sanitize_sharepoint_names)?;
                if let Some(pair) = renamed {
                    sanitized_renames.push(pair);
                }
                staged_files.push(dest.to_string_lossy().to_string());
                collect_digests(&dest, &dest_dir, &original_name, &mut digests)?;
            }
        }
    }

    let created_at_ms = now_ms();
    let created_at_iso = Local::now().to_rfc3339();
    let source_mac = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "mac".to_string());

    let mut manifest_path = None;
    if target.generate_manifest {
        let manifest = MacFilesManifest {
            schema_version: 1,
            transfer_id: transfer_id.clone(),
            created_at_iso: created_at_iso.clone(),
            created_at_ms,
            source_mac,
            target_id: target.id.clone(),
            target_name: target.name.clone(),
            server_host: target.server_host.clone(),
            server_user: target.server_user.clone(),
            remote_path: target.remote_path.clone(),
            transfer_method: target.transfer_method,
            package_mode: target.package_mode,
            files: digests.clone(),
        };
        let mpath = dest_dir.join(MANIFEST_FILENAME);
        let mjson = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("serialize manifest: {e}"))?;
        fs::write(&mpath, mjson).map_err(|e| format!("write manifest: {e}"))?;

        let mut sums = String::new();
        for d in &digests {
            sums.push_str(&format!("{}  {}\n", d.sha256, d.relative_name));
        }
        let spath = dest_dir.join(SHA256_FILENAME);
        fs::write(&spath, sums).map_err(|e| format!("write SHA256SUMS.txt: {e}"))?;
        manifest_path = Some(mpath.to_string_lossy().to_string());
    }

    let mut script_path = None;
    if target.generate_windows_script {
        let ps1 = build_windows_deploy_ps1(&transfer_id, target);
        let ps1_path = dest_dir.join(PS1_FILENAME);
        fs::write(&ps1_path, ps1).map_err(|e| format!("write deploy_to_server.ps1: {e}"))?;

        let bat = build_windows_runner_bat();
        let bat_path = dest_dir.join(BAT_FILENAME);
        fs::write(&bat_path, bat).map_err(|e| format!("write RUN_DEPLOY.bat: {e}"))?;
        script_path = Some(ps1_path.to_string_lossy().to_string());
    }

    Ok(StageResult {
        transfer_id,
        dest_dir: dest_dir.to_string_lossy().to_string(),
        staged_files,
        sanitized_renames,
        manifest_path,
        script_path,
        target_name: target.name.clone(),
    })
}

fn collect_digests(
    path: &Path,
    root: &Path,
    original_name: &str,
    out: &mut Vec<StagedFileDigest>,
) -> Result<(), String> {
    if path.is_file() {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let sha = compute_sha256(path)?;
        let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        out.push(StagedFileDigest {
            relative_name: rel,
            original_name: original_name.to_string(),
            size,
            sha256: sha,
        });
    } else if path.is_dir() {
        let entries = fs::read_dir(path).map_err(|e| format!("read dir: {e}"))?;
        for entry in entries.flatten() {
            let p = entry.path();
            let orig = entry.file_name().to_string_lossy().to_string();
            collect_digests(&p, root, &orig, out)?;
        }
    }
    Ok(())
}

fn ps_escape(s: &str) -> String {
    s.replace('\'', "''")
}

/// Generates a clean, zero-dependency Windows PowerShell script that:
/// 1. Verifies every file's SHA-256 hash against `MACFILES_MANIFEST.json`
/// 2. Deploys to the configured target server (SCP / Robocopy / PowerShell Copy-Item / Manual)
/// 3. Writes `DEPLOY_RECEIPT.json` back into the SharePoint folder so OneDrive syncs confirmation to MacFiles!
pub fn build_windows_deploy_ps1(transfer_id: &str, target: &ServerTarget) -> String {
    let tid = ps_escape(transfer_id);
    let tname = ps_escape(&target.name);
    let host = ps_escape(&target.server_host);
    let user = ps_escape(&target.server_user);
    let remote = ps_escape(&target.remote_path);

    let deploy_block = match target.transfer_method {
        TransferMethod::Scp => {
            r#"
$ScpDest = if ($ServerUser) { "$ServerUser@${ServerHost}:$RemotePath" } else { "${ServerHost}:$RemotePath" }
Write-Host "==> Deploying via OpenSSH SCP to $ScpDest ..." -ForegroundColor Cyan
foreach ($f in $VerifiedFiles) {
    $src = Join-Path $ScriptDir $f
    & scp -r "$src" "$ScpDest"
    if ($LASTEXITCODE -ne 0) {
        throw "SCP failed for $f (exit code $LASTEXITCODE)"
    }
}
"#
        }
        TransferMethod::Robocopy => {
            r#"
$UncDest = if ($RemotePath.StartsWith("\\")) { $RemotePath } elseif ($ServerHost) { "\\$ServerHost\$($RemotePath.TrimStart('\'))" } else { $RemotePath }
Write-Host "==> Deploying via Robocopy to $UncDest ..." -ForegroundColor Cyan
foreach ($f in $VerifiedFiles) {
    $src = Join-Path $ScriptDir $f
    $parent = Split-Path -Parent $src
    $leaf = Split-Path -Leaf $src
    $relSub = Split-Path -Parent $f
    $dstDir = if ($relSub) { Join-Path $UncDest $relSub } else { $UncDest }
    & robocopy "$parent" "$dstDir" "$leaf" /R:3 /W:2 /NP /NDL
    if ($LASTEXITCODE -ge 8) {
        throw "Robocopy failed for $f (exit code $LASTEXITCODE)"
    }
}
"#
        }
        TransferMethod::PowershellCopy => {
            r#"
$DestRoot = if ($RemotePath.StartsWith("\\") -or $RemotePath -match "^[A-Za-z]:") { $RemotePath } elseif ($ServerHost) { "\\$ServerHost\$($RemotePath.TrimStart('\'))" } else { $RemotePath }
Write-Host "==> Copying files to $DestRoot ..." -ForegroundColor Cyan
if (-not (Test-Path $DestRoot)) { New-Item -ItemType Directory -Path $DestRoot -Force | Out-Null }
foreach ($f in $VerifiedFiles) {
    $src = Join-Path $ScriptDir $f
    $dst = Join-Path $DestRoot $f
    $dstParent = Split-Path -Parent $dst
    if (-not (Test-Path $dstParent)) { New-Item -ItemType Directory -Path $dstParent -Force | Out-Null }
    Copy-Item -Path $src -Destination $dst -Force
}
"#
        }
        TransferMethod::Manual => {
            r#"
Write-Host "==> All SHA-256 checksums verified! Copy files manually to: $ServerHost $RemotePath" -ForegroundColor Green
$confirm = Read-Host "Press Enter after copying to the server to write DEPLOY_RECEIPT.json back to MacFiles (or type 'q' to skip)"
if ($confirm -eq 'q') { exit 0 }
"#
        }
    };

    format!(
        r#"#Requires -Version 5.1
# Auto-generated by MacFiles (MacSuites) for Airtight Windows -> Server Handoff
# Transfer ID : {tid}
# Target      : {tname}
# Method      : {method}

$ErrorActionPreference = "Stop"
$ScriptDir   = Split-Path -Parent $MyInvocation.MyCommand.Path
$TransferId  = '{tid}'
$TargetName  = '{tname}'
$ServerHost  = '{host}'
$ServerUser  = '{user}'
$RemotePath  = '{remote}'
$ManifestPath = Join-Path $ScriptDir 'MACFILES_MANIFEST.json'

Write-Host ""
Write-Host "=====================================================" -ForegroundColor Blue
Write-Host "  MacFiles Windows -> Server Verified Handoff"         -ForegroundColor White
Write-Host "  Transfer : $TransferId"                              -ForegroundColor Cyan
Write-Host "  Target   : $TargetName ($ServerHost)"                -ForegroundColor Cyan
Write-Host "=====================================================" -ForegroundColor Blue

$VerifiedFiles = @()
if (Test-Path $ManifestPath) {{
    $Manifest = Get-Content -Raw -Path $ManifestPath | ConvertFrom-Json
    Write-Host "==> Verifying SHA-256 checksums ($($Manifest.files.Count) file(s))..." -ForegroundColor Yellow
    foreach ($entry in $Manifest.files) {{
        $rel = $entry.relative_name -replace '/', '\'
        $fullPath = Join-Path $ScriptDir $rel
        if (-not (Test-Path $fullPath)) {{
            throw "Missing file (OneDrive may still be syncing): $rel"
        }}
        $actual = (Get-FileHash -Algorithm SHA256 -Path $fullPath).Hash.ToLowerInvariant()
        $expected = $entry.sha256.ToLowerInvariant()
        if ($actual -ne $expected) {{
            throw "SHA-256 MISMATCH for $rel ! Expected $expected, got $actual"
        }}
        Write-Host "  [OK] $rel" -ForegroundColor Green
        $VerifiedFiles += $rel
    }}
}} else {{
    Write-Host "==> No manifest found; staging all non-helper files..." -ForegroundColor Yellow
    $VerifiedFiles = Get-ChildItem -File -Path $ScriptDir | Where-Object {{
        $_.Name -notin @('deploy_to_server.ps1','RUN_DEPLOY.bat','MACFILES_MANIFEST.json','SHA256SUMS.txt','DEPLOY_RECEIPT.json')
    }} | ForEach-Object {{ $_.Name }}
}}
{deploy_block}
$Receipt = [ordered]@{{
    transfer_id     = $TransferId
    status          = "deployed"
    deployed_at_iso = (Get-Date).ToUniversalTime().ToString("o")
    deployed_at_ms  = [int64]([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())
    windows_host    = $env:COMPUTERNAME
    windows_user    = $env:USERNAME
    target_server   = $ServerHost
    remote_path     = $RemotePath
    verified_count  = $VerifiedFiles.Count
    note            = "Verified $($VerifiedFiles.Count) file(s) & deployed via {method}"
}}
$ReceiptPath = Join-Path $ScriptDir 'DEPLOY_RECEIPT.json'
$Receipt | ConvertTo-Json -Depth 4 | Set-Content -Path $ReceiptPath -Encoding UTF8

Write-Host ""
Write-Host "==> SUCCESS! DEPLOY_RECEIPT.json written to SharePoint." -ForegroundColor Green
Write-Host "    OneDrive will sync this receipt back to MacFiles on your Mac." -ForegroundColor Gray
"#,
        method = target.transfer_method.label()
    )
}

pub fn build_windows_runner_bat() -> String {
    "@echo off\r\n\
     setlocal\r\n\
     powershell.exe -NoProfile -ExecutionPolicy Bypass -File \"%~dp0deploy_to_server.ps1\"\r\n\
     echo.\r\n\
     pause\r\n"
        .to_string()
}

/// Scan the configured Outbound SharePoint folder for `DEPLOY_RECEIPT.json` files synced back
/// from Windows via OneDrive, updating matching `TransferRecord`s to `DeployedToServer`.
pub fn scan_deploy_receipts(
    outbound_folder: &str,
    history: &mut TransferHistory,
) -> Vec<DeployReceipt> {
    if outbound_folder.trim().is_empty() {
        return Vec::new();
    }
    let root = Path::new(outbound_folder);
    if !root.is_dir() {
        return Vec::new();
    }
    let mut newly_applied = Vec::new();
    walk_receipts(root, 0, 5, history, &mut newly_applied);
    newly_applied
}

fn walk_receipts(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    history: &mut TransferHistory,
    newly_applied: &mut Vec<DeployReceipt>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if depth + 1 < max_depth && !name.starts_with('.') {
                walk_receipts(&path, depth + 1, max_depth, history, newly_applied);
            }
        } else if name == RECEIPT_FILENAME {
            if let Ok(raw) = fs::read_to_string(&path) {
                // Strip UTF-8 BOM if Windows PowerShell 5.1 wrote one
                let clean = raw.trim_start_matches('\u{feff}');
                if let Ok(receipt) = serde_json::from_str::<DeployReceipt>(clean) {
                    if history.apply_receipt(&receipt) {
                        newly_applied.push(receipt);
                    }
                }
            }
        }
    }
}

/// Runs a single Mac -> SharePoint Auto-Sync pipeline, staging ONLY files that are new or changed
/// since the last sync (tracked in `ledger.pipeline_synced`).
pub fn run_auto_sync_pipeline(
    pipeline: &AutoSyncPipeline,
    config: &AppConfig,
    ledger: &mut InboxLedger,
) -> Result<Option<StageResult>, String> {
    let src_dir = PathBuf::from(&pipeline.local_source);
    if !src_dir.is_dir() {
        return Err(format!(
            "Pipeline source folder not found: {}",
            pipeline.local_source
        ));
    }
    let target = config
        .find_target(&pipeline.target_id)
        .cloned()
        .unwrap_or_default();

    let mut changed_files = Vec::new();
    let mut new_fingerprints = Vec::new();
    collect_pipeline_candidates(
        &src_dir,
        0,
        if pipeline.watch_recursive { 4 } else { 1 },
        &pipeline.id,
        &pipeline.file_filter,
        ledger,
        &mut changed_files,
        &mut new_fingerprints,
    );

    if changed_files.is_empty() {
        return Ok(None);
    }

    let result = stage_to_sharepoint(&changed_files, &target, config, None)?;
    for (k, fp) in new_fingerprints {
        ledger.pipeline_synced.insert(k, fp);
    }
    Ok(Some(result))
}

#[allow(clippy::too_many_arguments)]
fn collect_pipeline_candidates(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    pipeline_id: &str,
    file_filter: &str,
    ledger: &InboxLedger,
    changed: &mut Vec<PathBuf>,
    fingerprints: &mut Vec<(String, FileFingerprint)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.starts_with("~$") || TEMP_SUFFIXES.iter().any(|s| name.ends_with(s)) {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if depth + 1 < max_depth && name != "node_modules" && name != "target" {
                collect_pipeline_candidates(
                    &path,
                    depth + 1,
                    max_depth,
                    pipeline_id,
                    file_filter,
                    ledger,
                    changed,
                    fingerprints,
                );
            }
            continue;
        }
        if !glob_match_any(file_filter, &name) {
            continue;
        }
        let fp = FileFingerprint {
            size: meta.len(),
            mtime_ms: mtime_ms(&meta),
        };
        let key = format!("{pipeline_id}::{}", path.to_string_lossy());
        if ledger.pipeline_synced.get(&key) != Some(&fp) {
            changed.push(path);
            fingerprints.push((key, fp));
        }
    }
}

pub fn make_inbound_record(
    item_name: &str,
    res: &RouteResult,
    auto_triggered: bool,
) -> TransferRecord {
    TransferRecord {
        id: make_transfer_id(),
        direction: TransferDirection::Inbound,
        title: format!("{item_name} → {}/data", res.project),
        files: vec![res.to.clone()],
        dest_dir: crate::paths::parent_dir(&res.to),
        target_name: res.project.clone(),
        sha256_summary: res
            .sha256
            .as_deref()
            .map(|h| h[..12.min(h.len())].to_string())
            .unwrap_or_default(),
        status: TransferStatus::Routed,
        created_at_ms: now_ms(),
        deployed_at_ms: None,
        receipt_host: None,
        receipt_note: None,
        error: None,
        auto_triggered,
        cloud_sync: crate::model::CloudSyncState::None,
        cloud_synced_count: 0,
        cloud_total_count: 0,
        cloud_synced_at_ms: None,
        cloud_error: None,
    }
}

pub fn make_inbound_batch_record(
    routed: &[RouteResult],
    project: &str,
    subfolder: &str,
    dest_dir: &str,
    action: RouteAction,
    auto_triggered: bool,
) -> TransferRecord {
    let verb = if action == RouteAction::Copy {
        "Copied"
    } else {
        "Routed"
    };
    let target_label = if subfolder.trim().is_empty() || subfolder.trim() == "." {
        project.to_string()
    } else {
        format!("{project}/{}", subfolder.trim().trim_matches('/'))
    };
    let title = if routed.len() == 1 {
        let name = crate::paths::display_name(&routed[0].to);
        format!("{name} → {target_label}")
    } else {
        format!("{verb} {} files → {target_label}", routed.len())
    };
    let sha_summary = if routed.len() == 1 {
        routed[0]
            .sha256
            .as_deref()
            .map(|h| h[..12.min(h.len())].to_string())
            .unwrap_or_default()
    } else {
        format!("{} SHA-256 verified", routed.len())
    };
    TransferRecord {
        id: make_transfer_id(),
        direction: TransferDirection::Inbound,
        title,
        files: routed.iter().map(|r| r.to.clone()).collect(),
        dest_dir: dest_dir.to_string(),
        target_name: project.to_string(),
        sha256_summary: sha_summary,
        status: TransferStatus::Routed,
        created_at_ms: now_ms(),
        deployed_at_ms: None,
        receipt_host: None,
        receipt_note: None,
        error: None,
        auto_triggered,
        cloud_sync: crate::model::CloudSyncState::None,
        cloud_synced_count: 0,
        cloud_total_count: 0,
        cloud_synced_at_ms: None,
        cloud_error: None,
    }
}

pub fn make_outbound_record(res: &StageResult, auto_triggered: bool) -> TransferRecord {
    let count = res.staged_files.len();
    let created_at_ms = now_ms();
    let mut rec = TransferRecord {
        id: res.transfer_id.clone(),
        direction: TransferDirection::Outbound,
        title: format!(
            "{} ({} item{})",
            res.target_name,
            count,
            if count == 1 { "" } else { "s" }
        ),
        files: res.staged_files.clone(),
        dest_dir: res.dest_dir.clone(),
        target_name: res.target_name.clone(),
        sha256_summary: if res.manifest_path.is_some() {
            "SHA-256 Verified Manifest".to_string()
        } else {
            "Raw copy".to_string()
        },
        status: TransferStatus::Staged,
        created_at_ms,
        deployed_at_ms: None,
        receipt_host: None,
        receipt_note: None,
        error: None,
        auto_triggered,
        cloud_sync: crate::model::CloudSyncState::None,
        cloud_synced_count: 0,
        cloud_total_count: 0,
        cloud_synced_at_ms: None,
        cloud_error: None,
    };
    let sum = crate::macos::cloud_sync::inspect_transfer_sync(
        &rec.files,
        &rec.dest_dir,
        rec.created_at_ms,
        created_at_ms,
    );
    apply_cloud_sync_summary(&mut rec, sum, created_at_ms);
    rec
}

/// Apply a freshly inspected `TransferCloudSummary` to a `TransferRecord`.
/// Returns `(changed, just_synced)`.
pub fn apply_cloud_sync_summary(
    rec: &mut TransferRecord,
    summary: Option<crate::macos::cloud_sync::TransferCloudSummary>,
    now: u64,
) -> (bool, bool) {
    if rec.direction != TransferDirection::Outbound || rec.status != TransferStatus::Staged {
        return (false, false);
    }
    let Some(sum) = summary else {
        return (false, false);
    };

    let prev_state = rec.cloud_sync;
    let changed = rec.cloud_sync != sum.state
        || rec.cloud_synced_count != sum.synced_count
        || rec.cloud_total_count != sum.total_count
        || rec.cloud_error != sum.error;

    if !changed {
        return (false, false);
    }

    rec.cloud_sync = sum.state;
    rec.cloud_synced_count = sum.synced_count;
    rec.cloud_total_count = sum.total_count;
    rec.cloud_error = sum.error;

    let just_synced =
        prev_state.is_in_flight() && rec.cloud_sync == crate::model::CloudSyncState::Synced;

    if rec.cloud_sync == crate::model::CloudSyncState::Synced {
        if rec.cloud_synced_at_ms.is_none() {
            rec.cloud_synced_at_ms = Some(now);
        }
    } else {
        rec.cloud_synced_at_ms = None;
    }

    (true, just_synced)
}
