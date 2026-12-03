//! Comprehensive unit & integration tests for MacFiles core engines,
//! SharePoint/OneDrive bridge automation, Windows deploy handoff scripts,
//! receipt tracking, and Kotak bug regressions.

use macfiles::bridge::{
    apply_cloud_sync_summary, build_windows_deploy_ps1, find_matching_rule,
    make_inbound_batch_record, make_outbound_record, route_inbox_file, run_auto_sync_pipeline,
    scan_deploy_receipts, scan_inbound_folders, should_watch_file, stage_to_sharepoint,
    InboxLedger, TransferHistory, BAT_FILENAME, MANIFEST_FILENAME, PS1_FILENAME, RECEIPT_FILENAME,
    SHA256_FILENAME,
};
use macfiles::fs_service::{
    archive_project_dir, compare_dirs, compute_sha256, create_zip_bundle, list_active_projects,
    list_archived_projects, list_dir, move_with_policy, preview_file, rename_entry,
    sync_diff_direction, transfer_entries, unarchive_project_dir, unique_path, ARCHIVE_DIR_NAME,
};
use macfiles::macos::cloud_sync::{
    classify_item_status, inspect_path, inspect_transfer_sync, summarize_item_states,
    RawCloudStatus, STALL_THRESHOLD_MS,
};
use macfiles::macos::launcher::{
    build_ai_cli_command, build_terminal_script, default_ai_tools, escape_applescript,
    shell_command_for,
};
use macfiles::model::{
    AiTool, AiToolKind, AppConfig, AutoRouteRule, AutoSyncPipeline, CloudProvider, CloudSyncState,
    ConflictPolicy, CustomCloudStorage, CustomProject, DeployReceipt, DiffState, MacFilesManifest,
    OneDriveKind, PackageMode, ProjectCategory, RouteAction, ServerTarget, TerminalApp,
    TransferDirection, TransferMethod, TransferMode, TransferRecord, TransferStatus,
};
use macfiles::paths::{
    detect_cloud_in_cloud_storage_dir, detect_cloud_storages, detect_onedrive_in_cloud_storage,
    glob_match_any, is_subpath, normalize_input_path, quote_for_shell, sanitize_sharepoint_name,
    validate_sharepoint_name,
};
use macfiles::storage::JsonStore;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn normalize_paths_handles_tilde_quotes_file_urls_and_escapes() {
    let home = Path::new("/Users/kimi");
    assert_eq!(normalize_input_path("~", home), Path::new("/Users/kimi"));
    assert_eq!(
        normalize_input_path("~/Downloads/report.csv", home),
        Path::new("/Users/kimi/Downloads/report.csv")
    );
    assert_eq!(
        normalize_input_path(r#""/Users/kimi/My Folder""#, home),
        Path::new("/Users/kimi/My Folder")
    );
    assert_eq!(
        normalize_input_path("file://localhost/Users/kimi/My%20Data/q1.csv", home),
        Path::new("/Users/kimi/My Data/q1.csv")
    );
    assert_eq!(
        normalize_input_path(r"/Users/kimi/OneDrive\ -\ Corp/Staging", home),
        Path::new("/Users/kimi/OneDrive - Corp/Staging")
    );
    assert_eq!(
        normalize_input_path("/Users/kimi/a/../b/./c", home),
        Path::new("/Users/kimi/b/c")
    );
}

#[test]
fn sharepoint_name_validation_and_sanitization() {
    assert!(validate_sharepoint_name("quarterly_sales.csv").is_none());
    assert!(validate_sharepoint_name("report:2026*.csv").is_some());
    assert!(validate_sharepoint_name("CON.txt").is_some());
    assert!(validate_sharepoint_name("trailing.").is_some());
    assert!(validate_sharepoint_name(" leading.csv").is_some());

    assert_eq!(sanitize_sharepoint_name("report:2026*.csv"), "report_2026_.csv");
    assert_eq!(sanitize_sharepoint_name("CON.txt"), "_CON.txt");
    assert_eq!(sanitize_sharepoint_name("  hello...  "), "hello");
    assert_eq!(sanitize_sharepoint_name("~$budget.xlsx"), "doc_budget.xlsx");
}

#[test]
fn glob_matcher_supports_wildcards_and_lists() {
    assert!(glob_match_any("*", "anything.bin"));
    assert!(glob_match_any("sales_*.csv,*.xlsx", "SALES_2026.CSV"));
    assert!(glob_match_any("sales_*.csv,*.xlsx", "Q4.xlsx"));
    assert!(!glob_match_any("sales_*.csv,*.xlsx", "notes.txt"));
    assert!(glob_match_any("log_??.txt", "log_01.txt"));
    assert!(!glob_match_any("log_??.txt", "log_100.txt"));
}

#[test]
fn onedrive_library_detection_finds_personal_and_shared() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("OneDrive-AcmeCorp")).unwrap();
    fs::create_dir_all(
        tmp.path()
            .join("OneDrive-SharedLibraries-AcmeCorp")
            .join("Finance - Staging"),
    )
    .unwrap();
    fs::create_dir_all(tmp.path().join("iCloudDrive")).unwrap();

    let libs = detect_onedrive_in_cloud_storage(tmp.path());
    assert_eq!(libs.len(), 2);
    assert!(libs
        .iter()
        .any(|l| l.kind == OneDriveKind::Personal && l.name == "AcmeCorp"));
    assert!(libs
        .iter()
        .any(|l| l.kind == OneDriveKind::Shared && l.name == "Finance - Staging"));
}

#[test]
fn list_dir_sorts_folders_first_naturally_and_flags_sharepoint_warnings() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir(tmp.path().join("z_dir")).unwrap();
    fs::create_dir(tmp.path().join("a_dir")).unwrap();
    fs::write(tmp.path().join("file10.csv"), "a").unwrap();
    fs::write(tmp.path().join("file2.csv"), "b").unwrap();
    fs::write(tmp.path().join(".hidden"), "c").unwrap();
    fs::write(tmp.path().join("CON.txt"), "d").unwrap();

    let entries = list_dir(tmp.path(), false).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["a_dir", "z_dir", "CON.txt", "file2.csv", "file10.csv"]);

    let con = entries.iter().find(|e| e.name == "CON.txt").unwrap();
    assert!(con.sharepoint_warning.is_some());

    let with_hidden = list_dir(tmp.path(), true).unwrap();
    assert!(with_hidden.iter().any(|e| e.name == ".hidden"));
}

#[test]
fn watch_filter_ignores_temp_and_bridge_helper_files() {
    let exts = vec!["csv".into(), "xlsx".into(), "json".into()];
    assert!(should_watch_file("export.csv", &exts));
    assert!(should_watch_file("REPORT.XLSX", &exts));
    assert!(!should_watch_file(".hidden.csv", &exts));
    assert!(!should_watch_file("~$lock.xlsx", &exts));
    assert!(!should_watch_file("export.csv.crdownload", &exts));
    assert!(!should_watch_file("export.csv.onedrivetmp", &exts));
    assert!(!should_watch_file(MANIFEST_FILENAME, &exts));
    assert!(!should_watch_file(RECEIPT_FILENAME, &exts));
    assert!(!should_watch_file(PS1_FILENAME, &exts));
}

#[test]
fn inbound_scan_excludes_nested_outbound_to_prevent_feedback_loop() {
    let tmp = TempDir::new().unwrap();
    let staging = tmp.path().join("SharePointStaging");
    let outbound = staging.join("Outbound");
    fs::create_dir_all(&outbound).unwrap();

    // Inbound file at SharePoint root
    let inbound_file = staging.join("query_export.csv");
    fs::write(&inbound_file, "col1,col2\n1,2\n").unwrap();

    // Outbound file inside SharePoint/Outbound/Prod/2026-12-03/
    let out_sub = outbound.join("Prod").join("2026-12-03");
    fs::create_dir_all(&out_sub).unwrap();
    fs::write(out_sub.join("deploy_result.csv"), "a,b\n3,4\n").unwrap();

    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.inbound_folders = vec![staging.to_string_lossy().to_string()];
    cfg.outbound_folder = outbound.to_string_lossy().to_string();
    cfg.watch_recursive = true;

    assert!(is_subpath(&out_sub, &outbound));

    let mut ledger = InboxLedger::default();
    let found = scan_inbound_folders(&cfg, &mut ledger);
    assert_eq!(found.len(), 1);
    assert_eq!(ledger.pending.len(), 1);
    assert!(ledger
        .pending
        .contains_key(&inbound_file.to_string_lossy().to_string()));
}

#[test]
fn inbox_dismiss_persists_until_file_changes() {
    let tmp = TempDir::new().unwrap();
    let inbox_dir = tmp.path().join("Downloads");
    fs::create_dir_all(&inbox_dir).unwrap();
    let file = inbox_dir.join("daily.csv");
    fs::write(&file, "a,b\n1,2\n").unwrap();

    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.inbound_folders = vec![inbox_dir.to_string_lossy().to_string()];

    let mut ledger = InboxLedger::default();
    assert_eq!(scan_inbound_folders(&cfg, &mut ledger).len(), 1);

    let key = file.to_string_lossy().to_string();
    assert!(ledger.dismiss(&key));
    assert!(ledger.pending.is_empty());

    // Rescanning unchanged dismissed file must NOT re-surface it
    assert_eq!(scan_inbound_folders(&cfg, &mut ledger).len(), 0);
    assert!(ledger.pending.is_empty());

    // Modifying the file (new content size) MUST re-surface it!
    fs::write(&file, "a,b\n1,2\n3,4\n5,6\n").unwrap();
    assert_eq!(scan_inbound_folders(&cfg, &mut ledger).len(), 1);
    assert_eq!(ledger.pending.len(), 1);
}

#[test]
fn auto_route_rule_matching_and_routing() {
    let tmp = TempDir::new().unwrap();
    let inbox_dir = tmp.path().join("Inbound");
    let projects_root = tmp.path().join("Projects");
    fs::create_dir_all(&inbox_dir).unwrap();
    fs::create_dir_all(&projects_root).unwrap();

    let src = inbox_dir.join("finance_q4.csv");
    fs::write(&src, "rev,cost\n100,40\n").unwrap();

    let rules = vec![AutoRouteRule {
        id: "r1".into(),
        name: "Finance Exports".into(),
        enabled: true,
        pattern: "finance_*.csv".into(),
        source_filter: String::new(),
        target_project: "Finance".into(),
        target_subfolder: "data".into(),
        action: RouteAction::Move,
        open_claude: false,
        launch_ai_tool: String::new(),
        notify: false,
    }];

    let matched = find_matching_rule("finance_q4.csv", &inbox_dir.to_string_lossy(), &rules);
    assert!(matched.is_some());
    assert_eq!(matched.unwrap().target_project, "Finance");

    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.projects_root = projects_root.to_string_lossy().to_string();
    let mut ledger = InboxLedger::default();
    ledger.record_candidate(&src, &inbox_dir.to_string_lossy(), 16, 123);

    let routed = route_inbox_file(&src, "Finance", "data", RouteAction::Move, &cfg, &mut ledger)
        .expect("route should succeed");
    assert!(!src.exists());
    assert!(Path::new(&routed.to).exists());
    assert!(routed.sha256.is_some());
    assert!(ledger.pending.is_empty());
}

#[test]
fn outbound_staging_generates_manifest_checksums_windows_script_and_tracks_receipt() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("build_out");
    let outbound = tmp.path().join("SharePoint").join("Outbound");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&outbound).unwrap();

    // Include a filename that requires SharePoint sanitization (`report:v1.csv`)
    let f1 = src_dir.join("app_release.sql");
    let f2 = src_dir.join("report:v1.csv");
    fs::write(&f1, "SELECT * FROM prod;\n").unwrap();
    fs::write(&f2, "k,v\nok,1\n").unwrap();

    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.outbound_folder = outbound.to_string_lossy().to_string();
    cfg.sanitize_sharepoint_names = true;

    let target = ServerTarget {
        id: "prod-1".into(),
        name: "Prod App Server".into(),
        subfolder: "ProdApp".into(),
        server_host: "10.20.30.40".into(),
        server_user: "deploy".into(),
        remote_path: "/opt/app/releases".into(),
        transfer_method: TransferMethod::Scp,
        package_mode: PackageMode::Raw,
        generate_windows_script: true,
        generate_manifest: true,
        use_date_subfolder: true,
    };

    let stage = stage_to_sharepoint(&[f1.clone(), f2.clone()], &target, &cfg, Some("2026-12-03"))
        .expect("staging should succeed");

    let dest = Path::new(&stage.dest_dir);
    assert!(dest.ends_with(Path::new("ProdApp").join("2026-12-03")));
    assert_eq!(stage.staged_files.len(), 2);
    assert_eq!(stage.sanitized_renames.len(), 1);
    assert!(dest.join("report_v1.csv").exists());
    assert!(dest.join(MANIFEST_FILENAME).exists());
    assert!(dest.join(SHA256_FILENAME).exists());
    assert!(dest.join(PS1_FILENAME).exists());
    assert!(dest.join(BAT_FILENAME).exists());

    // Verify manifest SHA-256 matches actual file hash
    let manifest: MacFilesManifest =
        serde_json::from_str(&fs::read_to_string(dest.join(MANIFEST_FILENAME)).unwrap()).unwrap();
    assert_eq!(manifest.transfer_id, stage.transfer_id);
    assert_eq!(manifest.files.len(), 2);
    let sql_entry = manifest
        .files
        .iter()
        .find(|f| f.relative_name == "app_release.sql")
        .unwrap();
    assert_eq!(sql_entry.sha256, compute_sha256(&f1).unwrap());

    // Verify generated PowerShell script references SCP, SHA-256, and DEPLOY_RECEIPT.json
    let ps1 = fs::read_to_string(dest.join(PS1_FILENAME)).unwrap();
    assert!(ps1.contains("Get-FileHash -Algorithm SHA256"));
    assert!(ps1.contains("scp -r"));
    assert!(ps1.contains("DEPLOY_RECEIPT.json"));

    // Now simulate Windows PC running deploy_to_server.ps1 and writing DEPLOY_RECEIPT.json with UTF-8 BOM!
    let mut history = TransferHistory::default();
    history.push(make_outbound_record(&stage, false));
    assert_eq!(history.records[0].status, TransferStatus::Staged);

    let receipt = DeployReceipt {
        transfer_id: stage.transfer_id.clone(),
        status: "deployed".into(),
        deployed_at_iso: Some("2026-12-03T10:15:00Z".into()),
        deployed_at_ms: Some(1_796_264_100_000),
        windows_host: Some("CORP-WIN11-04".into()),
        windows_user: Some("kimi".into()),
        target_server: Some("10.20.30.40".into()),
        remote_path: Some("/opt/app/releases".into()),
        verified_count: Some(2),
        note: Some("Verified 2 file(s) & deployed via OpenSSH SCP".into()),
    };
    let bom_json = format!("\u{feff}{}", serde_json::to_string_pretty(&receipt).unwrap());
    fs::write(dest.join(RECEIPT_FILENAME), bom_json).unwrap();

    let applied = scan_deploy_receipts(&cfg.outbound_folder, &mut history);
    assert_eq!(applied.len(), 1);
    assert_eq!(history.records[0].status, TransferStatus::DeployedToServer);
    assert_eq!(
        history.records[0].receipt_host.as_deref(),
        Some("CORP-WIN11-04")
    );
}

#[test]
fn zip_bundle_staging_and_auto_sync_pipeline_only_pushes_changes() {
    let tmp = TempDir::new().unwrap();
    let dist = tmp.path().join("dist");
    let outbound = tmp.path().join("Outbound");
    fs::create_dir_all(&dist).unwrap();
    fs::create_dir_all(&outbound).unwrap();
    fs::write(dist.join("bundle.js"), "console.log('v1');").unwrap();
    fs::write(dist.join("ignore.map"), "sourcemap").unwrap();

    let target = ServerTarget {
        id: "zip-srv".into(),
        name: "Zip Target".into(),
        subfolder: "WebApp".into(),
        package_mode: PackageMode::ZipBundle,
        transfer_method: TransferMethod::Robocopy,
        ..ServerTarget::default()
    };

    let pipe = AutoSyncPipeline {
        id: "p1".into(),
        name: "Dist Push".into(),
        enabled: true,
        local_source: dist.to_string_lossy().to_string(),
        target_id: "zip-srv".into(),
        file_filter: "*.js".into(),
        watch_recursive: false,
        debounce_ms: 500,
        last_run_ms: None,
        last_status: "Idle".into(),
    };

    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.outbound_folder = outbound.to_string_lossy().to_string();
    cfg.server_targets = vec![target];
    cfg.auto_sync_pipelines = vec![pipe.clone()];

    let mut ledger = InboxLedger::default();

    // First run stages 1 zip bundle containing bundle.js
    let r1 = run_auto_sync_pipeline(&pipe, &cfg, &mut ledger).unwrap();
    assert!(r1.is_some());
    let st1 = r1.unwrap();
    assert!(st1.staged_files[0].ends_with(".zip"));

    // Second run with no changes must skip (returns None)
    let r2 = run_auto_sync_pipeline(&pipe, &cfg, &mut ledger).unwrap();
    assert!(r2.is_none());

    // Update bundle.js -> third run pushes again!
    fs::write(dist.join("bundle.js"), "console.log('v2_updated');").unwrap();
    let r3 = run_auto_sync_pipeline(&pipe, &cfg, &mut ledger).unwrap();
    assert!(r3.is_some());
}

#[test]
fn fs_helpers_zip_rename_collision_preview_and_backup_storage() {
    let tmp = TempDir::new().unwrap();
    let a = tmp.path().join("a.txt");
    fs::write(&a, "hello\nworld\n").unwrap();

    // Unique collision naming
    assert_eq!(unique_path(tmp.path(), "a.txt"), tmp.path().join("a (2).txt"));

    // Preview text & binary
    let prev = preview_file(&a, 1024).unwrap();
    assert!(!prev.is_binary);
    assert_eq!(prev.line_count, 2);
    assert!(prev.sha256.is_some());

    let bin = tmp.path().join("img.bin");
    fs::write(&bin, [0u8, 1, 2, 0, 255]).unwrap();
    let prev_bin = preview_file(&bin, 1024).unwrap();
    assert!(prev_bin.is_binary);

    // Move with Rename policy
    let dest_dir = tmp.path().join("dst");
    fs::create_dir(&dest_dir).unwrap();
    fs::write(dest_dir.join("a.txt"), "existing").unwrap();
    let (moved, _) = move_with_policy(&a, &dest_dir, ConflictPolicy::Rename, false).unwrap();
    assert_eq!(moved, dest_dir.join("a (2).txt"));

    // Rename
    let renamed = rename_entry(&moved, "final.txt").unwrap();
    assert_eq!(renamed, dest_dir.join("final.txt"));

    // Zip bundle helper
    let z = tmp.path().join("out.zip");
    let count = create_zip_bundle(&[renamed], &z, true).unwrap();
    assert_eq!(count, 1);
    assert!(z.exists());

    // Atomic JSON storage with `.backup.json` corruption recovery
    let store = JsonStore::<AppConfig>::from_path(tmp.path().join("cfg.json"));
    let mut c = AppConfig::default_for_home(tmp.path());
    c.claude_command = "claude --model opus".into();
    store.save(&c).unwrap();
    // Save twice so `.backup.json` is populated
    c.setup_done = true;
    store.save(&c).unwrap();
    // Corrupt primary file -> must recover from `.backup.json`!
    fs::write(store.path(), "{not valid json!!!").unwrap();
    let recovered = store.load();
    assert_eq!(recovered.claude_command, "claude --model opus");
}

#[test]
fn applescript_and_windows_ps1_escaping_are_safe() {
    assert_eq!(quote_for_shell("/Users/o'neil/a b"), "'/Users/o'\\''neil/a b'");
    assert_eq!(escape_applescript(r#"a"b\c"#), r#"a\"b\\c"#);
    let cmd = shell_command_for("/tmp/my dir", Some("claude"));
    assert_eq!(cmd, "cd '/tmp/my dir' && claude");

    let script = build_terminal_script(TerminalApp::ITerm2, &cmd);
    assert!(script.contains(r#"tell application "iTerm""#));
    assert!(script.contains("cd '/tmp/my dir' && claude"));

    let target = ServerTarget {
        name: "Team's Server".into(),
        transfer_method: TransferMethod::PowershellCopy,
        ..ServerTarget::default()
    };
    let ps1 = build_windows_deploy_ps1("MF-123", &target);
    assert!(ps1.contains("Team''s Server"));
    assert!(ps1.contains("Copy-Item"));
}

#[test]
fn dual_pane_compare_transfer_and_smart_diff_sync() {
    let tmp = TempDir::new().unwrap();
    let left = tmp.path().join("local_mac");
    let right = tmp.path().join("sharepoint_bridge");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();

    // Identical file in both
    fs::write(left.join("same.csv"), "a,b\n1,2\n").unwrap();
    fs::write(right.join("same.csv"), "a,b\n1,2\n").unwrap();

    // Only on left (with SharePoint-unsafe name to test sanitization)
    fs::write(left.join("only_left:2026.csv"), "new_data\n").unwrap();

    // Different size in both
    fs::write(left.join("changed.csv"), "longer_updated_content_v2\n").unwrap();
    fs::write(right.join("changed.csv"), "v1\n").unwrap();

    // Only on right
    fs::write(right.join("only_right.csv"), "remote_only\n").unwrap();

    let cmp = compare_dirs(&left, &right, false).unwrap();
    assert_eq!(cmp.only_left_count, 1);
    assert_eq!(cmp.only_right_count, 1);
    assert_eq!(cmp.different_size_count, 1);
    assert_eq!(cmp.same_count, 1);
    assert_eq!(cmp.left_status.get("same.csv"), Some(&DiffState::Same));
    assert_eq!(
        cmp.left_status.get("only_left:2026.csv"),
        Some(&DiffState::OnlyLeft)
    );
    assert_eq!(
        cmp.left_status.get("changed.csv"),
        Some(&DiffState::DifferentSize)
    );
    assert_eq!(
        cmp.right_status.get("only_right.csv"),
        Some(&DiffState::OnlyRight)
    );

    // Smart Diff-Sync Left -> Right with SharePoint sanitization enabled
    let synced = sync_diff_direction(&left, &right, false, true).unwrap();
    assert_eq!(synced.copied.len(), 2);
    assert_eq!(synced.sanitized_count, 1);
    assert_eq!(synced.skipped, 1);
    assert!(right.join("only_left_2026.csv").exists());
    assert_eq!(
        fs::read_to_string(right.join("changed.csv")).unwrap(),
        "longer_updated_content_v2\n"
    );

    // Direct pane transfer (Move) Right -> Left
    let moved = transfer_entries(
        &[right.join("only_right.csv")],
        &left,
        TransferMode::Move,
        ConflictPolicy::Rename,
        false,
    )
    .unwrap();
    assert_eq!(moved.transferred.len(), 1);
    assert!(left.join("only_right.csv").exists());
    assert!(!right.join("only_right.csv").exists());
}

#[test]
fn cloud_sync_classification_aggregation_stall_detection_and_compat() {
    // Single-item classification
    let local = RawCloudStatus::default();
    assert_eq!(classify_item_status(&local).0, CloudSyncState::None);

    let synced = RawCloudStatus {
        is_ubiquitous: true,
        is_uploaded: Some(true),
        ..Default::default()
    };
    assert_eq!(classify_item_status(&synced).0, CloudSyncState::Synced);

    let uploading = RawCloudStatus {
        is_ubiquitous: true,
        is_uploaded: Some(false),
        is_uploading: true,
        ..Default::default()
    };
    assert_eq!(classify_item_status(&uploading).0, CloudSyncState::Uploading);

    let pending = RawCloudStatus {
        is_ubiquitous: true,
        is_uploaded: Some(false),
        ..Default::default()
    };
    assert_eq!(classify_item_status(&pending).0, CloudSyncState::PendingUpload);

    let cloud_only = RawCloudStatus {
        is_ubiquitous: true,
        is_uploaded: Some(true),
        is_cloud_only: true,
        ..Default::default()
    };
    assert_eq!(classify_item_status(&cloud_only).0, CloudSyncState::CloudOnly);

    let err_item = RawCloudStatus {
        is_ubiquitous: true,
        upload_error: Some("Quota exceeded".to_string()),
        ..Default::default()
    };
    assert_eq!(classify_item_status(&err_item).0, CloudSyncState::Error);

    // Multi-file transfer aggregation
    let created = 1_000_000u64;
    let sum_uploading = summarize_item_states(&[synced.clone(), uploading.clone()], created, created + 5_000);
    assert_eq!(sum_uploading.state, CloudSyncState::Uploading);
    assert_eq!(sum_uploading.synced_count, 1);
    assert_eq!(sum_uploading.total_count, 2);

    let sum_pending = summarize_item_states(&[synced.clone(), pending.clone()], created, created + 10_000);
    assert_eq!(sum_pending.state, CloudSyncState::PendingUpload);
    assert_eq!(sum_pending.synced_count, 1);
    assert_eq!(sum_pending.total_count, 2);

    let sum_stalled = summarize_item_states(
        &[synced.clone(), pending.clone()],
        created,
        created + STALL_THRESHOLD_MS + 1,
    );
    assert_eq!(sum_stalled.state, CloudSyncState::Stalled);
    assert!(sum_stalled.error.is_some());

    let sum_done = summarize_item_states(&[synced.clone(), synced.clone()], created, created + 7_000);
    assert_eq!(sum_done.state, CloudSyncState::Synced);
    assert_eq!(sum_done.synced_count, 2);
    assert_eq!(sum_done.total_count, 2);

    let sum_local = summarize_item_states(&[local.clone()], created, created + 2_000);
    assert_eq!(sum_local.state, CloudSyncState::LocalOnly);

    let sum_err = summarize_item_states(&[synced.clone(), err_item], created, created + 2_000);
    assert_eq!(sum_err.state, CloudSyncState::Error);
    assert_eq!(sum_err.error.as_deref(), Some("Quota exceeded"));

    // Real filesystem inspection on non-cloud temp file stays safe & returns None / LocalOnly
    let tmp = TempDir::new().unwrap();
    let f = tmp.path().join("sample.sql");
    fs::write(&f, "SELECT 1;\n").unwrap();
    assert_eq!(inspect_path(&f).0, CloudSyncState::None);
    let tr_sum = inspect_transfer_sync(
        &[f.to_string_lossy().to_string()],
        &tmp.path().to_string_lossy(),
        created,
        created + 1_000,
    )
    .unwrap();
    assert_eq!(tr_sum.state, CloudSyncState::LocalOnly);

    // Backward-compatible history.json deserialization (legacy record without cloud_sync fields)
    let legacy_json = r#"{
        "id": "MF-20261203-141633-169",
        "direction": "outbound",
        "title": "Copied 1 item → 00 - BAU",
        "files": [],
        "dest_dir": "/tmp",
        "target_name": "00 - BAU",
        "sha256_summary": "SharePoint-safe copy",
        "status": "staged",
        "created_at_ms": 1000000,
        "deployed_at_ms": null,
        "receipt_host": null,
        "receipt_note": null,
        "error": null,
        "auto_triggered": false
    }"#;
    let mut rec: TransferRecord = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(rec.direction, TransferDirection::Outbound);
    assert_eq!(rec.cloud_sync, CloudSyncState::None);

    // Applying summary transitions PendingUpload -> Synced and reports just_synced = true
    let (changed1, just1) = apply_cloud_sync_summary(&mut rec, Some(sum_pending), created + 10_000);
    assert!(changed1 && !just1);
    assert_eq!(rec.cloud_sync, CloudSyncState::PendingUpload);
    assert!(rec.cloud_synced_at_ms.is_none());

    let (changed2, just2) = apply_cloud_sync_summary(&mut rec, Some(sum_done), created + 17_000);
    assert!(changed2 && just2);
    assert_eq!(rec.cloud_sync, CloudSyncState::Synced);
    assert_eq!(rec.cloud_synced_at_ms, Some(created + 17_000));
}

#[test]
fn configurable_ai_tools_and_batch_inbox_routing() {
    // 1. CLI command builder supports both default cd && cmd and explicit {dir} placeholder
    assert_eq!(
        build_ai_cli_command("/Users/kimi/My Project", "codex"),
        "cd '/Users/kimi/My Project' && codex"
    );
    assert_eq!(
        build_ai_cli_command("/Users/kimi/My Project", "opencode {dir}"),
        "opencode '/Users/kimi/My Project'"
    );

    // 2. Default AI presets include Antigravity, Claude, Codex, OpenCode, Hermes, and legacy command migration
    let presets = default_ai_tools("claude --model opus");
    assert!(presets.iter().any(|t| t.id == "agy" && t.command == "agy"));
    assert!(presets
        .iter()
        .any(|t| t.id == "claude" && t.command == "claude --model opus"));
    assert!(presets.iter().any(|t| t.id == "codex"));
    assert!(presets.iter().any(|t| t.id == "opencode"));
    assert!(presets
        .iter()
        .any(|t| t.id == "antigravity-ide" && t.kind == AiToolKind::MacApp));

    // 3. AutoRouteRule backward compatibility: open_claude -> Some("default"), launch_ai_tool overrides
    let legacy_rule = AutoRouteRule {
        open_claude: true,
        launch_ai_tool: String::new(),
        ..AutoRouteRule::default()
    };
    assert_eq!(legacy_rule.effective_ai_tool(), Some("default"));

    let custom_rule = AutoRouteRule {
        open_claude: true,
        launch_ai_tool: "codex".into(),
        ..AutoRouteRule::default()
    };
    assert_eq!(custom_rule.effective_ai_tool(), Some("codex"));

    // 4. AppConfig recent_projects deduplication & AI lookup
    let tmp = TempDir::new().unwrap();
    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.ai_tools = vec![
        AiTool {
            id: "agy".into(),
            name: "Antigravity CLI".into(),
            kind: AiToolKind::TerminalCli,
            command: "agy".into(),
            enabled: true,
        },
        AiTool {
            id: "codex".into(),
            name: "Codex".into(),
            kind: AiToolKind::TerminalCli,
            command: "codex".into(),
            enabled: true,
        },
    ];
    cfg.default_ai_tool_id = "codex".into();
    assert_eq!(cfg.default_ai_tool().unwrap().id, "codex");
    assert_eq!(cfg.find_ai_tool("agy").unwrap().id, "agy");
    assert_eq!(cfg.find_ai_tool("default").unwrap().id, "codex");

    for p in ["A", "B", "C", "D", "E", "F", "G", "B"] {
        cfg.record_recent_project(p);
    }
    assert_eq!(cfg.recent_projects.len(), 6);
    assert_eq!(cfg.recent_projects[0], "B");

    // 5. Batch inbox routing: empty subfolder targets project root; Copy preserves source & dismisses pending
    let inbox_dir = tmp.path().join("SharePoint");
    let projects_root = tmp.path().join("Projects");
    fs::create_dir_all(&inbox_dir).unwrap();
    fs::create_dir_all(&projects_root).unwrap();
    cfg.projects_root = projects_root.to_string_lossy().to_string();

    let f1 = inbox_dir.join("q1.csv");
    let f2 = inbox_dir.join("q2.csv");
    fs::write(&f1, "a,b\n1,2\n").unwrap();
    fs::write(&f2, "c,d\n3,4\n").unwrap();

    let mut ledger = InboxLedger::default();
    ledger.record_candidate(&f1, &inbox_dir.to_string_lossy(), 8, 100);
    ledger.record_candidate(&f2, &inbox_dir.to_string_lossy(), 8, 100);

    let r1 = route_inbox_file(&f1, "Analytics", "", RouteAction::Copy, &cfg, &mut ledger).unwrap();
    let r2 = route_inbox_file(&f2, "Analytics", "", RouteAction::Copy, &cfg, &mut ledger).unwrap();
    assert!(f1.exists());
    assert!(projects_root.join("Analytics").join("q1.csv").exists());
    assert!(projects_root.join("Analytics").join("q2.csv").exists());
    assert!(ledger.pending.is_empty());

    let rec = make_inbound_batch_record(
        &[r1, r2],
        "Analytics",
        "",
        &projects_root.join("Analytics").to_string_lossy(),
        RouteAction::Copy,
        false,
    );
    assert_eq!(rec.title, "Copied 2 files → Analytics");
    assert_eq!(rec.files.len(), 2);
}

#[test]
fn dynamic_cloud_storage_detection_custom_overrides_and_hiding() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let cs = home.join("Library").join("CloudStorage");

    // Auto-detected providers inside ~/Library/CloudStorage
    let sp_site = cs.join("OneDrive-SharedLibraries-Acme").join("Ops - Releases");
    let od_personal = cs.join("OneDrive-Personal");
    let gdrive_root = cs.join("GoogleDrive-kimi@acme.com");
    let gdrive_my = gdrive_root.join("My Drive");
    let gdrive_shared = gdrive_root.join("Shared drives");
    let dropbox = cs.join("Dropbox");
    let box_dir = cs.join("Box-Box");
    let nextcloud = cs.join("Nextcloud-Work");
    let proton = cs.join("ProtonDrive-kimi");
    let icloud = home
        .join("Library")
        .join("Mobile Documents")
        .join("com~apple~CloudDocs");
    let nas_mount = home.join("Mounts").join("SynologyNAS");

    for d in [
        &sp_site,
        &od_personal,
        &gdrive_my,
        &gdrive_shared,
        &dropbox,
        &box_dir,
        &nextcloud,
        &proton,
        &icloud,
        &nas_mount,
    ] {
        fs::create_dir_all(d).unwrap();
    }

    // 1. Direct CloudStorage scan detects all providers including Google Drive My Drive & Shared drives
    let detected = detect_cloud_in_cloud_storage_dir(&cs);
    assert!(detected
        .iter()
        .any(|c| c.provider == CloudProvider::SharePoint && c.is_shared && c.name == "Ops - Releases"));
    assert!(detected
        .iter()
        .any(|c| c.provider == CloudProvider::OneDrive && c.badge == "OD"));
    assert!(detected
        .iter()
        .any(|c| c.provider == CloudProvider::GoogleDrive && c.path == gdrive_my.to_string_lossy()));
    assert!(detected.iter().any(|c| c.provider == CloudProvider::GoogleDrive
        && c.is_shared
        && c.path == gdrive_shared.to_string_lossy()));
    assert!(detected.iter().any(|c| c.provider == CloudProvider::Dropbox));
    assert!(detected.iter().any(|c| c.provider == CloudProvider::Box));
    assert!(detected.iter().any(|c| c.provider == CloudProvider::Nextcloud));
    assert!(detected
        .iter()
        .any(|c| c.provider == CloudProvider::Custom && c.name.contains("ProtonDrive")));

    // 2. Full detection merges iCloud Drive + user custom storages (custom takes precedence on same path)
    //    and filters hidden auto-detected paths while keeping custom storages visible.
    let custom = vec![
        CustomCloudStorage {
            id: "c-gdrive".into(),
            name: "My Work GDrive".into(),
            path: gdrive_my.to_string_lossy().to_string(),
            provider: CloudProvider::GoogleDrive,
            badge: "WORK".into(),
            enabled: true,
        },
        CustomCloudStorage {
            id: "c-nas".into(),
            name: "Office Synology".into(),
            path: nas_mount.to_string_lossy().to_string(),
            provider: CloudProvider::Custom,
            badge: "NAS".into(),
            enabled: true,
        },
        CustomCloudStorage {
            id: "c-disabled".into(),
            name: "Disabled Drive".into(),
            path: home.join("Disabled").to_string_lossy().to_string(),
            provider: CloudProvider::Custom,
            badge: "OFF".into(),
            enabled: false,
        },
    ];
    let hidden = vec![dropbox.to_string_lossy().to_string()];

    let all = detect_cloud_storages(home, &custom, &hidden);
    // Custom entries appear first
    assert!(all[0].is_custom);
    assert!(all.iter().any(|c| c.name == "My Work GDrive" && c.badge == "WORK" && c.is_custom));
    assert!(all.iter().any(|c| c.name == "Office Synology" && c.badge == "NAS" && c.is_custom));
    // Custom entry deduplicated the auto-detected gdrive_my path
    let gdrive_my_count = all
        .iter()
        .filter(|c| c.path == gdrive_my.to_string_lossy())
        .count();
    assert_eq!(gdrive_my_count, 1);
    // Hidden Dropbox was excluded; disabled custom storage was excluded; iCloud was included
    assert!(!all.iter().any(|c| c.provider == CloudProvider::Dropbox));
    assert!(!all.iter().any(|c| c.name == "Disabled Drive"));
    assert!(all.iter().any(|c| c.provider == CloudProvider::ICloud));

    // 3. Serde roundtrip for CloudProvider uses clean canonical names and supports aliases
    assert_eq!(
        serde_json::to_string(&CloudProvider::SharePoint).unwrap(),
        "\"sharepoint\""
    );
    assert_eq!(
        serde_json::to_string(&CloudProvider::GoogleDrive).unwrap(),
        "\"google_drive\""
    );
    let alias_sp: CloudProvider = serde_json::from_str("\"share_point\"").unwrap();
    assert_eq!(alias_sp, CloudProvider::SharePoint);

    // 4. Google Drive partial download suffixes are ignored by watcher filter
    assert!(!should_watch_file("export.csv.gdownload", &["csv".into()]));
    assert!(!should_watch_file("bundle.zip.drivedownload", &["zip".into()]));
}

#[test]
fn project_archiving_restore_listing_and_config_favorites_compat() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("Projects");
    fs::create_dir_all(root.join("Alpha")).unwrap();
    fs::create_dir_all(root.join("Beta")).unwrap();
    fs::write(root.join("Alpha").join("notes.txt"), "important").unwrap();

    // Active list sees Alpha and Beta
    assert_eq!(list_active_projects(&root), vec!["Alpha", "Beta"]);
    assert!(list_archived_projects(&root).is_empty());

    // Archive Alpha -> moves to _Archive/Alpha; active list hides _Archive
    let archived_path = archive_project_dir(&root, "Alpha").unwrap();
    assert_eq!(archived_path, root.join(ARCHIVE_DIR_NAME).join("Alpha"));
    assert!(archived_path.join("notes.txt").exists());
    assert_eq!(list_active_projects(&root), vec!["Beta"]);
    assert_eq!(list_archived_projects(&root), vec!["Alpha"]);

    // Archiving another project with the same name collides safely instead of overwriting
    fs::create_dir_all(root.join("Alpha")).unwrap();
    fs::write(root.join("Alpha").join("v2.txt"), "second").unwrap();
    let second_arc = archive_project_dir(&root, "Alpha").unwrap();
    assert!(second_arc.to_string_lossy().contains("Alpha (2)"));
    assert_eq!(list_archived_projects(&root).len(), 2);

    // Restore original Alpha back to active projects
    let restored = unarchive_project_dir(&root, "Alpha").unwrap();
    assert_eq!(restored, root.join("Alpha"));
    assert!(restored.join("notes.txt").exists());
    assert_eq!(list_active_projects(&root), vec!["Alpha", "Beta"]);

    // Path traversal or reserved _Archive name is rejected
    assert!(archive_project_dir(&root, "../escape").is_err());
    assert!(archive_project_dir(&root, ARCHIVE_DIR_NAME).is_err());
    assert!(unarchive_project_dir(&root, "a/b").is_err());

    // Backward-compatible AppConfig JSON without favorites fields deserializes cleanly
    let legacy_cfg: AppConfig = serde_json::from_str("{}").unwrap();
    assert!(!legacy_cfg.favorites_initialized);
    assert!(legacy_cfg.favorites.is_empty());
    assert!(legacy_cfg.project_categories.is_empty());
    assert!(legacy_cfg.custom_projects.is_empty());
    assert!(legacy_cfg.endpoint_labels.is_empty());
}

#[test]
fn custom_linked_projects_categories_and_inbox_routing_work_outside_projects_root() {
    let tmp = TempDir::new().unwrap();
    let projects_root = tmp.path().join("DefaultProjects");
    let external_repo = tmp.path().join("Workspaces").join("MacSuitesRepo");
    let inbox_dir = tmp.path().join("GDriveInbox");
    fs::create_dir_all(&projects_root).unwrap();
    fs::create_dir_all(&external_repo).unwrap();
    fs::create_dir_all(&inbox_dir).unwrap();

    let mut cfg = AppConfig::default_for_home(tmp.path());
    cfg.projects_root = projects_root.to_string_lossy().to_string();
    cfg.project_categories.push(ProjectCategory {
        id: "cat-1".into(),
        name: "MacSuites".into(),
        color: "cyan".into(),
    });
    cfg.custom_projects.push(CustomProject {
        id: "proj-ms".into(),
        name: "MacSuites".into(),
        path: external_repo.to_string_lossy().to_string(),
        category_id: "cat-1".into(),
        default_subfolder: "imports".into(),
        archived: false,
    });
    cfg.endpoint_labels
        .insert(inbox_dir.to_string_lossy().to_string(), "GDrive Inbox".into());

    // resolve_project_dir picks linked custom project path by name (case-insensitive) or ID
    assert_eq!(cfg.resolve_project_dir("MacSuites"), external_repo);
    assert_eq!(cfg.resolve_project_dir("macsuites"), external_repo);
    assert_eq!(cfg.resolve_project_dir("proj-ms"), external_repo);
    // Unlinked project falls back cleanly to projects_root
    assert_eq!(
        cfg.resolve_project_dir("RegularProj"),
        projects_root.join("RegularProj")
    );

    // Inbound inbox routing delivers straight to the linked external repo's subfolder
    let incoming = inbox_dir.join("metrics.csv");
    fs::write(&incoming, "k,v\na,1\n").unwrap();
    let mut ledger = InboxLedger::default();
    ledger.record_candidate(&incoming, &inbox_dir.to_string_lossy(), 8, 100);

    let routed = route_inbox_file(
        &incoming,
        "MacSuites",
        "imports",
        RouteAction::Move,
        &cfg,
        &mut ledger,
    )
    .expect("routing to linked custom project should succeed");
    assert_eq!(
        Path::new(&routed.to),
        external_repo.join("imports").join("metrics.csv")
    );
    assert!(external_repo.join("imports").join("metrics.csv").exists());
    assert!(!incoming.exists());
}



