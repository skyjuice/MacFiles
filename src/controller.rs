//! Thread-safe MacFiles Application Controller coordinating Config, Inbox Ledger,
//! Transfer History, OneDrive detection, Auto-Route rules, Auto-Sync pipelines,
//! Windows Deploy Receipts, and File Explorer actions.

use crate::bridge::{
    apply_cloud_sync_summary, find_matching_rule, make_inbound_batch_record, make_inbound_record,
    make_outbound_record, make_transfer_id, now_ms, route_inbox_file, run_auto_sync_pipeline,
    scan_deploy_receipts, scan_inbound_folders, stage_to_sharepoint, InboxLedger, TransferHistory,
};
use crate::fs_service::{
    archive_project_dir, compare_dirs, compute_sha256, list_active_projects,
    list_archived_projects, list_dir, move_to_trash, preview_file, rename_entry,
    sync_diff_direction, transfer_entries, unarchive_project_dir, ARCHIVE_DIR_NAME,
};
use crate::macos::{autostart, cloud_sync, launcher};
use crate::model::{
    AiTool, AppConfig, AppearanceMode, AutoRouteRule, AutoSyncPipeline, BatchRouteResult,
    CloudProvider, CloudStorageItem, CloudSyncState, ConflictPolicy, CustomCloudStorage,
    CustomProject, DiffSyncResult, DirCompareResult, FavoritePlace, FileEntry, FilePreview,
    InboxItem, OneDriveLibrary, PackageMode, PaneTransferResult, ProjectCategory, ProjectItem,
    QuickPlace, RouteAction, RouteResult, ServerTarget, StageResult, SurfaceStyle, TerminalApp,
    TransferDirection, TransferMode, TransferRecord, TransferStatus,
};
use crate::paths::{
    detect_cloud_storages, detect_onedrive_libraries, display_name, is_subpath,
    normalize_input_path,
};
use crate::storage::JsonStore;
use crate::watcher::{BridgeWatcher, WatchSignal};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize)]
pub struct UiSnapshot {
    pub home: String,
    pub config: AppConfig,
    pub quick_places: Vec<QuickPlace>,
    pub favorites: Vec<FavoritePlace>,
    pub libraries: Vec<OneDriveLibrary>,
    pub cloud_storages: Vec<CloudStorageItem>,
    pub projects: Vec<String>,
    pub archived_projects: Vec<String>,
    pub project_categories: Vec<ProjectCategory>,
    pub project_items: Vec<ProjectItem>,
    pub inbox: Vec<InboxItem>,
    pub history: Vec<TransferRecord>,
    pub ai_tools_installed: HashMap<String, bool>,
    pub pending_count: usize,
    pub deployed_count: usize,
    pub syncing_count: usize,
    pub active_rules_count: usize,
    pub active_pipelines_count: usize,
    pub system_dark: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToastNotice {
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UiCommand {
    Ready,
    WindowDrag,
    RefreshAll,
    ListDir {
        req_id: String,
        path: String,
        show_hidden: Option<bool>,
    },
    ResolvePath {
        req_id: String,
        input: String,
    },
    PreviewFile {
        req_id: String,
        path: String,
    },
    ComputeSha256 {
        req_id: String,
        path: String,
    },
    CreateFolder {
        req_id: String,
        parent: String,
        name: String,
    },
    RenameEntry {
        req_id: String,
        path: String,
        new_name: String,
    },
    TrashEntries {
        req_id: String,
        paths: Vec<String>,
    },
    CompareDirs {
        req_id: String,
        left_dir: String,
        right_dir: String,
    },
    TransferEntries {
        req_id: String,
        sources: Vec<String>,
        dest_dir: String,
        mode: TransferMode,
    },
    SyncDiff {
        req_id: String,
        src_dir: String,
        dest_dir: String,
    },
    CopyText {
        text: String,
    },
    OpenTerminal {
        dir: String,
    },
    OpenClaude {
        dir: String,
    },
    LaunchAiTool {
        dir: String,
        tool_id: Option<String>,
    },
    SetDefaultAiTool {
        tool_id: String,
    },
    DetectAiTools {
        req_id: String,
    },
    RevealInFinder {
        path: String,
    },
    OpenDefault {
        path: String,
    },
    ChooseFolder {
        req_id: String,
        prompt: String,
        default_path: Option<String>,
    },
    TogglePin {
        path: String,
    },
    ScanInboxNow,
    RouteInbox {
        req_id: String,
        path: String,
        project: String,
        subfolder: Option<String>,
        open_claude: bool,
    },
    RouteInboxBatch {
        req_id: String,
        paths: Vec<String>,
        project: String,
        subfolder: Option<String>,
        action: Option<RouteAction>,
        launch_ai_tool_id: Option<String>,
    },
    DismissInbox {
        path: String,
    },
    DismissInboxBatch {
        paths: Vec<String>,
    },
    CreateRuleFromInbox {
        name: String,
        pattern: String,
        target_project: String,
        target_subfolder: String,
        action: RouteAction,
        launch_ai_tool: String,
    },
    AddCustomCloudStorage {
        name: String,
        path: String,
        provider: CloudProvider,
        badge: Option<String>,
    },
    UpdateCustomCloudStorage {
        id: String,
        name: String,
        path: String,
        provider: CloudProvider,
        badge: Option<String>,
    },
    RemoveCustomCloudStorage {
        id: String,
    },
    HideCloudStorage {
        path: String,
    },
    UnhideAllCloudStorages,
    SetOutboundFolder {
        path: String,
    },
    ClearOutboundFolder,
    ToggleInboundFolder {
        path: String,
        watch: bool,
    },
    SetEndpointLabel {
        path: String,
        label: String,
    },
    AddProjectCategory {
        name: String,
        color: Option<String>,
    },
    UpdateProjectCategory {
        id: String,
        name: String,
        color: Option<String>,
    },
    RemoveProjectCategory {
        id: String,
    },
    MoveProjectCategory {
        id: String,
        delta: i32,
    },
    AddCustomProject {
        name: String,
        path: String,
        category_id: Option<String>,
        default_subfolder: Option<String>,
    },
    UpdateCustomProject {
        id: String,
        name: String,
        path: String,
        category_id: Option<String>,
        default_subfolder: Option<String>,
    },
    RemoveCustomProject {
        id: String,
    },
    ToggleCustomProjectArchive {
        id: String,
        archived: bool,
    },
    CreateRootProject {
        name: String,
        category_id: Option<String>,
    },
    SetProjectCategory {
        project_id: String,
        is_custom: bool,
        project_name: String,
        category_id: String,
    },
    AddFavorite {
        name: Option<String>,
        path: String,
    },
    RenameFavorite {
        id: String,
        name: String,
    },
    RemoveFavorite {
        id: String,
    },
    MoveFavorite {
        id: String,
        delta: i32,
    },
    ResetFavorites,
    MovePinned {
        path: String,
        delta: i32,
    },
    ArchiveProject {
        name: String,
    },
    UnarchiveProject {
        name: String,
    },
    RenameProject {
        name: String,
        new_name: String,
    },
    TrashProject {
        name: String,
        archived: bool,
    },
    StageToSharepoint {
        req_id: String,
        paths: Vec<String>,
        target_id: Option<String>,
        custom_subfolder: Option<String>,
        package_mode: Option<PackageMode>,
    },
    RunPipelineNow {
        pipeline_id: String,
    },
    RunAllPipelines,
    TogglePipeline {
        pipeline_id: String,
        enabled: bool,
    },
    ToggleRule {
        rule_id: String,
        enabled: bool,
    },
    ScanReceiptsNow,
    RefreshCloudSync,
    ClearHistory,
    SaveSettings {
        patch: SettingsPatch,
    },
    SetAppearance {
        value: AppearanceMode,
    },
    SetSurface {
        value: SurfaceStyle,
    },
    SetOpacity {
        value: f32,
    },
    SetShowHidden {
        value: bool,
    },
    SetKeepInMenuBar {
        value: bool,
    },
    SetLoginItem {
        value: bool,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SettingsPatch {
    pub inbound_folders: Option<Vec<String>>,
    pub projects_root: Option<String>,
    pub outbound_folder: Option<String>,
    pub terminal: Option<TerminalApp>,
    pub claude_command: Option<String>,
    pub ai_tools: Option<Vec<AiTool>>,
    pub default_ai_tool_id: Option<String>,
    pub custom_cloud_storages: Option<Vec<CustomCloudStorage>>,
    pub hidden_cloud_paths: Option<Vec<String>>,
    pub project_categories: Option<Vec<ProjectCategory>>,
    pub custom_projects: Option<Vec<CustomProject>>,
    pub project_category_map: Option<HashMap<String, String>>,
    pub endpoint_labels: Option<HashMap<String, String>>,
    pub watch_extensions: Option<Vec<String>>,
    pub watch_recursive: Option<bool>,
    pub stability_ms: Option<u64>,
    pub conflict_policy: Option<ConflictPolicy>,
    pub sanitize_sharepoint_names: Option<bool>,
    pub notifications_enabled: Option<bool>,
    pub server_targets: Option<Vec<ServerTarget>>,
    pub auto_route_rules: Option<Vec<AutoRouteRule>>,
    pub auto_sync_pipelines: Option<Vec<AutoSyncPipeline>>,
    pub keep_in_menu_bar: Option<bool>,
    pub launch_at_login: Option<bool>,
    pub setup_done: Option<bool>,
}

struct InnerState {
    home: PathBuf,
    config: AppConfig,
    ledger: InboxLedger,
    history: TransferHistory,
    config_store: JsonStore<AppConfig>,
    ledger_store: JsonStore<InboxLedger>,
    history_store: JsonStore<TransferHistory>,
    watcher: Option<BridgeWatcher>,
}

pub struct AppController {
    state: Arc<Mutex<InnerState>>,
    on_notify: Arc<dyn Fn(Option<ToastNotice>) + Send + Sync>,
}

impl AppController {
    pub fn new<F>(on_notify: F) -> Arc<Self>
    where
        F: Fn(Option<ToastNotice>) + Send + Sync + 'static,
    {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let config_store = JsonStore::<AppConfig>::for_app("config.json");
        let ledger_store = JsonStore::<InboxLedger>::for_app("ledger.json");
        let history_store = JsonStore::<TransferHistory>::for_app("history.json");

        let mut config = if config_store.path().exists() {
            config_store.load()
        } else {
            AppConfig::default_for_home(&home)
        };
        config.launch_at_login = autostart::is_enabled();
        if !config.favorites_initialized {
            config.favorites = default_favorites(&home);
            config.favorites_initialized = true;
            let _ = config_store.save(&config);
        }
        if config.server_targets.is_empty() {
            config.server_targets.push(ServerTarget::default());
        }
        if config.ai_tools.is_empty() {
            config.ai_tools = launcher::default_ai_tools(&config.claude_command);
        }
        if config.default_ai_tool_id.is_empty()
            || !config
                .ai_tools
                .iter()
                .any(|t| t.id == config.default_ai_tool_id)
        {
            if let Some(first) = config
                .ai_tools
                .iter()
                .find(|t| t.enabled)
                .or_else(|| config.ai_tools.first())
            {
                config.default_ai_tool_id = first.id.clone();
            }
        }

        let mut ledger = ledger_store.load();
        let mut history = history_store.load();

        // Ensure projects root exists so project picker is always ready.
        if !config.projects_root.trim().is_empty() {
            let _ = fs::create_dir_all(&config.projects_root);
        }

        // Initial startup scan (catches files synced while MacFiles was closed!)
        scan_inbound_folders(&config, &mut ledger);
        scan_deploy_receipts(&config.outbound_folder, &mut history);
        let startup_now = now_ms();
        for rec in history.records.iter_mut().take(30) {
            if rec.direction == TransferDirection::Outbound && rec.status == TransferStatus::Staged {
                let sum = cloud_sync::inspect_transfer_sync(
                    &rec.files,
                    &rec.dest_dir,
                    rec.created_at_ms,
                    startup_now,
                );
                apply_cloud_sync_summary(rec, sum, startup_now);
            }
        }
        let _ = ledger_store.save(&ledger);
        let _ = history_store.save(&history);

        let initial_cfg = config.clone();
        let state = Arc::new(Mutex::new(InnerState {
            home,
            config,
            ledger,
            history,
            config_store,
            ledger_store,
            history_store,
            watcher: None,
        }));

        let controller = Arc::new(Self {
            state,
            on_notify: Arc::new(on_notify),
        });

        // Start native macOS FSEvents watcher
        let weak = Arc::downgrade(&controller);
        let watcher = BridgeWatcher::start(initial_cfg, move |signal| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.handle_watch_signal(signal);
            }
        });
        if let Ok(mut guard) = controller.state.lock() {
            guard.watcher = Some(watcher);
        }

        // Apply any enabled auto-route rules to startup-discovered files
        controller.apply_auto_route_rules();

        controller
    }

    pub fn config(&self) -> AppConfig {
        self.state
            .lock()
            .map(|s| s.config.clone())
            .unwrap_or_default()
    }

    pub fn snapshot(&self) -> UiSnapshot {
        let guard = self.state.lock().expect("controller lock poisoned");
        let favorites = guard.config.favorites.clone();
        let quick_places = favorites
            .iter()
            .map(|f| QuickPlace {
                name: f.name.clone(),
                path: f.path.clone(),
            })
            .collect();
        let libraries = detect_onedrive_libraries(&guard.home);
        let cloud_storages = detect_cloud_storages(
            &guard.home,
            &guard.config.custom_cloud_storages,
            &guard.config.hidden_cloud_paths,
        );
        let projects_root_path = Path::new(&guard.config.projects_root);
        let root_active = list_active_projects(projects_root_path);
        let root_archived = list_archived_projects(projects_root_path);

        // Build unified project_items (linked custom_projects first, then projects_root folders, deduplicated by path)
        let mut project_items: Vec<ProjectItem> = Vec::new();
        let mut seen_proj_paths = std::collections::HashSet::<String>::new();
        let mut active_names: Vec<String> = Vec::new();
        let mut archived_names: Vec<String> = Vec::new();

        for cp in &guard.config.custom_projects {
            if cp.path.trim().is_empty() {
                continue;
            }
            let norm = normalize_input_path(&cp.path, &guard.home);
            let path_s = norm.to_string_lossy().to_string();
            let key = path_s.trim_end_matches('/').to_ascii_lowercase();
            seen_proj_paths.insert(key);
            let name = if cp.name.trim().is_empty() {
                display_name(&path_s)
            } else {
                cp.name.trim().to_string()
            };
            if cp.archived {
                archived_names.push(name.clone());
            } else if !active_names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                active_names.push(name.clone());
            }
            project_items.push(ProjectItem {
                id: cp.id.clone(),
                name,
                path: path_s,
                category_id: cp.category_id.clone(),
                default_subfolder: cp.default_subfolder.clone(),
                is_custom: true,
                archived: cp.archived,
                exists: norm.is_dir(),
            });
        }

        for name in &root_active {
            let full = projects_root_path.join(name);
            let path_s = full.to_string_lossy().to_string();
            let key = path_s.trim_end_matches('/').to_ascii_lowercase();
            if seen_proj_paths.contains(&key) {
                continue;
            }
            seen_proj_paths.insert(key);
            if !active_names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                active_names.push(name.clone());
            }
            let cat_id = guard
                .config
                .project_category_map
                .get(name)
                .cloned()
                .unwrap_or_default();
            project_items.push(ProjectItem {
                id: format!("root:{name}"),
                name: name.clone(),
                path: path_s,
                category_id: cat_id,
                default_subfolder: "data".to_string(),
                is_custom: false,
                archived: false,
                exists: true,
            });
        }

        for name in &root_archived {
            let full = projects_root_path.join(ARCHIVE_DIR_NAME).join(name);
            let path_s = full.to_string_lossy().to_string();
            let key = path_s.trim_end_matches('/').to_ascii_lowercase();
            if seen_proj_paths.contains(&key) {
                continue;
            }
            seen_proj_paths.insert(key);
            archived_names.push(name.clone());
            let cat_id = guard
                .config
                .project_category_map
                .get(name)
                .cloned()
                .unwrap_or_default();
            project_items.push(ProjectItem {
                id: format!("archived:{name}"),
                name: name.clone(),
                path: path_s,
                category_id: cat_id,
                default_subfolder: "data".to_string(),
                is_custom: false,
                archived: true,
                exists: true,
            });
        }

        let projects = active_names;
        let archived_projects = archived_names;
        let project_categories = guard.config.project_categories.clone();
        let inbox = guard.ledger.list_items(&guard.config.auto_route_rules);
        let pending_count = inbox.len();
        let deployed_count = guard
            .history
            .records
            .iter()
            .filter(|r| r.status == crate::model::TransferStatus::DeployedToServer)
            .count();
        let syncing_count = guard
            .history
            .records
            .iter()
            .filter(|r| {
                r.direction == TransferDirection::Outbound
                    && r.status == TransferStatus::Staged
                    && r.cloud_sync.is_in_flight()
            })
            .count();
        let active_rules_count = guard
            .config
            .auto_route_rules
            .iter()
            .filter(|r| r.enabled)
            .count();
        let active_pipelines_count = guard
            .config
            .auto_sync_pipelines
            .iter()
            .filter(|p| p.enabled)
            .count();

        let ai_tools_installed = launcher::ai_tools_install_map(&guard.config.ai_tools);

        UiSnapshot {
            home: guard.home.to_string_lossy().to_string(),
            config: guard.config.clone(),
            quick_places,
            favorites,
            libraries,
            cloud_storages,
            projects,
            archived_projects,
            project_categories,
            project_items,
            inbox,
            history: guard.history.records.clone(),
            ai_tools_installed,
            pending_count,
            deployed_count,
            syncing_count,
            active_rules_count,
            active_pipelines_count,
            system_dark: crate::macos::window::is_macos_dark_mode(),
        }
    }

    fn emit(&self, toast: Option<ToastNotice>) {
        (self.on_notify)(toast);
    }

    fn handle_watch_signal(&self, signal: WatchSignal) {
        match signal {
            WatchSignal::InboundChanged => {
                self.scan_inbox_and_auto_route(false);
            }
            WatchSignal::OutboundReceiptChanged => {
                self.scan_receipts(false);
            }
            WatchSignal::PipelineChanged(pipe_id) => {
                self.run_pipeline(&pipe_id, true);
            }
        }
    }

    pub fn scan_inbox_and_auto_route(&self, manual: bool) -> usize {
        let (newly_found, notify_enabled) = {
            let mut guard = self.state.lock().expect("controller lock");
            let InnerState {
                ref config,
                ref mut ledger,
                ref ledger_store,
                ..
            } = *guard;
            let newly = scan_inbound_folders(config, ledger);
            let _ = ledger_store.save(ledger);
            (newly, config.notifications_enabled)
        };

        let auto_count = self.apply_auto_route_rules();

        if !newly_found.is_empty() && auto_count == 0 && notify_enabled {
            let msg = if newly_found.len() == 1 {
                format!(
                    "New inbound file ready: {}",
                    crate::paths::display_name(&newly_found[0])
                )
            } else {
                format!("{} new inbound files ready in Inbox", newly_found.len())
            };
            launcher::send_notification("MacFiles Inbox", &msg);
        }

        if manual {
            let text = if auto_count > 0 {
                format!("Scan complete · auto-routed {auto_count} file(s)")
            } else if !newly_found.is_empty() {
                format!("Scan complete · found {} new file(s)", newly_found.len())
            } else {
                "Inbox up to date".to_string()
            };
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text,
            }));
        } else if !newly_found.is_empty() || auto_count > 0 {
            self.emit(None);
        }
        newly_found.len()
    }

    fn apply_auto_route_rules(&self) -> usize {
        let matches: Vec<(String, String, AutoRouteRule)> = {
            let guard = self.state.lock().expect("controller lock");
            guard
                .ledger
                .pending
                .iter()
                .filter_map(|(path, entry)| {
                    let name = crate::paths::display_name(path);
                    find_matching_rule(&name, &entry.source, &guard.config.auto_route_rules)
                        .map(|r| (path.clone(), name, r.clone()))
                })
                .collect()
        };

        let mut routed = 0usize;
        let mut launched_ai_dirs = std::collections::HashSet::<String>::new();
        for (path, name, rule) in matches {
            let res = {
                let mut guard = self.state.lock().expect("controller lock");
                let InnerState {
                    ref config,
                    ref mut ledger,
                    ref mut history,
                    ref ledger_store,
                    ref history_store,
                    ..
                } = *guard;
                let r = route_inbox_file(
                    Path::new(&path),
                    &rule.target_project,
                    &rule.target_subfolder,
                    rule.action,
                    config,
                    ledger,
                );
                if let Ok(ref ok) = r {
                    history.push(make_inbound_record(&name, ok, true));
                    let _ = ledger_store.save(ledger);
                    let _ = history_store.save(history);
                }
                let ai_tool = rule
                    .effective_ai_tool()
                    .and_then(|sel| config.find_ai_tool(sel).cloned());
                let proj_dir = config
                    .resolve_project_dir(&rule.target_project)
                    .to_string_lossy()
                    .to_string();
                (r, config.terminal, ai_tool, proj_dir, config.notifications_enabled)
            };

            if let (Ok(ok), terminal, ai_tool, proj_dir, notif_on) = res {
                routed += 1;
                if rule.notify && notif_on {
                    let sub_lbl = if rule.target_subfolder.trim().is_empty() {
                        ok.project.clone()
                    } else {
                        format!("{}/{}", ok.project, rule.target_subfolder)
                    };
                    launcher::send_notification(
                        "MacFiles Auto-Routed",
                        &format!("{name} → {sub_lbl}"),
                    );
                }
                if let Some(tool) = ai_tool {
                    let dedup_key = format!("{}::{}", tool.id, proj_dir);
                    if launched_ai_dirs.insert(dedup_key) {
                        let _ = launcher::launch_ai_tool(&proj_dir, &tool, terminal);
                    }
                }
            }
        }
        routed
    }

    pub fn scan_receipts(&self, manual: bool) -> usize {
        let (receipts, notif_on) = {
            let mut guard = self.state.lock().expect("controller lock");
            let InnerState {
                ref config,
                ref mut history,
                ref history_store,
                ..
            } = *guard;
            let found = scan_deploy_receipts(&config.outbound_folder, history);
            if !found.is_empty() {
                let _ = history_store.save(history);
            }
            (found, config.notifications_enabled)
        };

        if !receipts.is_empty() {
            if notif_on {
                let msg = format!(
                    "{} transfer(s) confirmed deployed to server from Windows!",
                    receipts.len()
                );
                launcher::send_notification("MacFiles Deploy Receipt", &msg);
            }
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!(
                    "Windows Deploy Receipt received ({} transfer confirmed!)",
                    receipts.len()
                ),
            }));
        } else if manual {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: "No new Windows deployment receipts found yet".to_string(),
            }));
        }
        receipts.len()
    }

    pub fn has_in_flight_cloud_sync(&self) -> bool {
        let Ok(guard) = self.state.lock() else {
            return false;
        };
        let now = now_ms();
        guard.history.records.iter().take(30).any(|r| {
            r.direction == TransferDirection::Outbound
                && r.status == TransferStatus::Staged
                && (r.cloud_sync.is_in_flight()
                    || (r.cloud_sync == CloudSyncState::None
                        && now.saturating_sub(r.created_at_ms) < 300_000))
        })
    }

    /// Re-checks live macOS FileProvider / OneDrive upload status for outbound transfers.
    /// Runs `NSURL` FileProvider queries outside the mutex so UI interactions never block.
    pub fn refresh_cloud_sync(&self, check_all: bool, manual: bool) -> bool {
        let now = now_ms();
        let candidates: Vec<(String, Vec<String>, String, u64)> = {
            let Ok(guard) = self.state.lock() else {
                return false;
            };
            guard
                .history
                .records
                .iter()
                .take(30)
                .filter(|r| {
                    if r.direction != TransferDirection::Outbound
                        || r.status != TransferStatus::Staged
                    {
                        return false;
                    }
                    if check_all {
                        true
                    } else {
                        r.cloud_sync.is_in_flight()
                            || (r.cloud_sync == CloudSyncState::None
                                && now.saturating_sub(r.created_at_ms) < 300_000)
                    }
                })
                .map(|r| {
                    (
                        r.id.clone(),
                        r.files.clone(),
                        r.dest_dir.clone(),
                        r.created_at_ms,
                    )
                })
                .collect()
        };

        if candidates.is_empty() {
            if manual {
                self.emit(Some(ToastNotice {
                    kind: "info".to_string(),
                    text: "Cloud sync status is up to date".to_string(),
                }));
            }
            return false;
        }

        let inspected: Vec<(String, Option<cloud_sync::TransferCloudSummary>)> = candidates
            .into_iter()
            .map(|(id, files, dest_dir, created_at_ms)| {
                let sum = cloud_sync::inspect_transfer_sync(&files, &dest_dir, created_at_ms, now);
                (id, sum)
            })
            .collect();

        let (any_changed, newly_synced, still_in_flight, stalled_count) = {
            let mut guard = self.state.lock().expect("controller lock");
            let mut changed = false;
            let mut synced_titles = Vec::new();
            for (id, sum) in inspected {
                if let Some(rec) = guard.history.records.iter_mut().find(|r| r.id == id) {
                    let (c, just_synced) = apply_cloud_sync_summary(rec, sum, now);
                    if c {
                        changed = true;
                    }
                    if just_synced {
                        synced_titles.push(rec.title.clone());
                    }
                }
            }
            if changed {
                let _ = guard.history_store.save(&guard.history);
            }
            let in_flight = guard
                .history
                .records
                .iter()
                .filter(|r| {
                    r.direction == TransferDirection::Outbound
                        && r.status == TransferStatus::Staged
                        && r.cloud_sync.is_in_flight()
                })
                .count();
            let stalled = guard
                .history
                .records
                .iter()
                .filter(|r| {
                    r.direction == TransferDirection::Outbound
                        && r.status == TransferStatus::Staged
                        && r.cloud_sync == CloudSyncState::Stalled
                })
                .count();
            (changed, synced_titles, in_flight, stalled)
        };

        if !newly_synced.is_empty() {
            let text = if newly_synced.len() == 1 {
                format!("OneDrive synced ✓ · {}", newly_synced[0])
            } else {
                format!(
                    "OneDrive synced ✓ · {} transfers confirmed in cloud",
                    newly_synced.len()
                )
            };
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text,
            }));
        } else if any_changed {
            self.emit(None);
        } else if manual {
            let text = if stalled_count > 0 {
                format!(
                    "{stalled_count} transfer(s) appear stalled — check OneDrive in the menu bar"
                )
            } else if still_in_flight > 0 {
                format!("{still_in_flight} transfer(s) still uploading to OneDrive…")
            } else {
                "All cloud transfers synced ✓".to_string()
            };
            self.emit(Some(ToastNotice {
                kind: if stalled_count > 0 { "info" } else { "ok" }.to_string(),
                text,
            }));
        }

        any_changed
    }

    pub fn run_pipeline(&self, pipeline_id: &str, auto_triggered: bool) {
        let outcome = {
            let mut guard = self.state.lock().expect("controller lock");
            let pipe_opt = guard
                .config
                .auto_sync_pipelines
                .iter()
                .find(|p| p.id == pipeline_id)
                .cloned();
            let Some(pipe) = pipe_opt else {
                return;
            };
            if auto_triggered && !pipe.enabled {
                return;
            }
            let InnerState {
                ref mut config,
                ref mut ledger,
                ref mut history,
                ref config_store,
                ref ledger_store,
                ref history_store,
                ..
            } = *guard;

            let res = run_auto_sync_pipeline(&pipe, config, ledger);
            let now = now_ms();
            match &res {
                Ok(Some(stage)) => {
                    history.push(make_outbound_record(stage, auto_triggered));
                    if let Some(p) = config
                        .auto_sync_pipelines
                        .iter_mut()
                        .find(|x| x.id == pipeline_id)
                    {
                        p.last_run_ms = Some(now);
                        p.last_status = format!(
                            "Staged {} item(s) → {}",
                            stage.staged_files.len(),
                            stage.target_name
                        );
                    }
                    let _ = config_store.save(config);
                    let _ = ledger_store.save(ledger);
                    let _ = history_store.save(history);
                }
                Ok(None) => {
                    if let Some(p) = config
                        .auto_sync_pipelines
                        .iter_mut()
                        .find(|x| x.id == pipeline_id)
                    {
                        p.last_run_ms = Some(now);
                        p.last_status = "Up to date (no changes)".to_string();
                    }
                    let _ = config_store.save(config);
                }
                Err(err) => {
                    if let Some(p) = config
                        .auto_sync_pipelines
                        .iter_mut()
                        .find(|x| x.id == pipeline_id)
                    {
                        p.last_run_ms = Some(now);
                        p.last_status = format!("Error: {err}");
                    }
                    let _ = config_store.save(config);
                }
            }
            (res, pipe.name, config.notifications_enabled)
        };

        match outcome {
            (Ok(Some(stage)), name, notif_on) => {
                let text = format!(
                    "Pipeline '{name}' staged {} item(s) → {}",
                    stage.staged_files.len(),
                    stage.target_name
                );
                if auto_triggered && notif_on {
                    launcher::send_notification("MacFiles Auto-Sync", &text);
                }
                self.emit(Some(ToastNotice {
                    kind: "ok".to_string(),
                    text,
                }));
            }
            (Ok(None), name, _) => {
                if !auto_triggered {
                    self.emit(Some(ToastNotice {
                        kind: "info".to_string(),
                        text: format!("Pipeline '{name}' is already up to date"),
                    }));
                }
            }
            (Err(err), name, _) => {
                self.emit(Some(ToastNotice {
                    kind: "error".to_string(),
                    text: format!("Pipeline '{name}' failed: {err}"),
                }));
            }
        }
    }

    pub fn run_all_pipelines(&self) {
        let ids: Vec<String> = {
            let guard = self.state.lock().expect("controller lock");
            guard
                .config
                .auto_sync_pipelines
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect()
        };
        if ids.is_empty() {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: "No active Auto-Sync pipelines configured".to_string(),
            }));
            return;
        }
        for id in ids {
            self.run_pipeline(&id, false);
        }
    }

    pub fn list_directory(&self, path: &str, show_hidden: Option<bool>) -> Result<Vec<FileEntry>, String> {
        let hidden = show_hidden.unwrap_or_else(|| {
            self.state
                .lock()
                .map(|s| s.config.show_hidden_files)
                .unwrap_or(false)
        });
        list_dir(Path::new(path), hidden)
    }

    pub fn resolve_user_path(&self, input: &str) -> Result<(String, bool), String> {
        let home = self.state.lock().expect("controller lock").home.clone();
        let resolved = normalize_input_path(input, &home);
        if !resolved.exists() {
            return Err(format!("Path not found: {}", resolved.display()));
        }
        let is_dir = resolved.is_dir();
        Ok((resolved.to_string_lossy().to_string(), is_dir))
    }

    pub fn preview_path(&self, path: &str) -> Result<FilePreview, String> {
        preview_file(Path::new(path), 64 * 1024)
    }

    pub fn sha256_path(&self, path: &str) -> Result<String, String> {
        compute_sha256(Path::new(path))
    }

    pub fn create_folder(&self, parent: &str, name: &str) -> Result<String, String> {
        let clean = name.trim().replace(['/', '\\', ':'], "-");
        if clean.is_empty() {
            return Err("Folder name cannot be empty".to_string());
        }
        let target = Path::new(parent).join(&clean);
        fs::create_dir_all(&target).map_err(|e| format!("Create folder failed: {e}"))?;
        self.emit(None);
        Ok(target.to_string_lossy().to_string())
    }

    pub fn rename_path(&self, path: &str, new_name: &str) -> Result<String, String> {
        let res = rename_entry(Path::new(path), new_name)?;
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!("Renamed to {}", crate::paths::display_name(&res.to_string_lossy())),
        }));
        Ok(res.to_string_lossy().to_string())
    }

    pub fn trash_paths(&self, paths: &[String]) -> Result<usize, String> {
        let mut count = 0usize;
        for p in paths {
            move_to_trash(Path::new(p))?;
            count += 1;
        }
        self.emit(Some(ToastNotice {
            kind: "info".to_string(),
            text: format!("Moved {count} item(s) to Trash"),
        }));
        Ok(count)
    }

    pub fn compare_directories(
        &self,
        left_dir: &str,
        right_dir: &str,
    ) -> Result<DirCompareResult, String> {
        let show_hidden = self
            .state
            .lock()
            .map(|s| s.config.show_hidden_files)
            .unwrap_or(false);
        compare_dirs(Path::new(left_dir), Path::new(right_dir), show_hidden)
    }

    /// Determines whether `dest_dir` sits inside ANY cloud storage provider
    /// (`~/Library/CloudStorage/*`, iCloud Drive, configured Outbound, or user-defined custom storages).
    fn is_cloud_destination(dest_dir: &Path, config: &AppConfig, home: &Path) -> bool {
        let cloud_root = home.join("Library").join("CloudStorage");
        if is_subpath(dest_dir, &cloud_root) {
            return true;
        }
        let icloud_root = home
            .join("Library")
            .join("Mobile Documents")
            .join("com~apple~CloudDocs");
        if is_subpath(dest_dir, &icloud_root) {
            return true;
        }
        if !config.outbound_folder.trim().is_empty()
            && is_subpath(dest_dir, Path::new(&config.outbound_folder))
        {
            return true;
        }
        for custom in &config.custom_cloud_storages {
            if custom.enabled && !custom.path.trim().is_empty() {
                let p = normalize_input_path(&custom.path, home);
                if is_subpath(dest_dir, &p) {
                    return true;
                }
            }
        }
        false
    }

    pub fn transfer_pane_entries(
        &self,
        sources: &[String],
        dest_dir: &str,
        mode: TransferMode,
    ) -> Result<PaneTransferResult, String> {
        let src_paths: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
        let dest_path = Path::new(dest_dir);

        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let is_cloud = Self::is_cloud_destination(dest_path, &guard.config, &guard.home);
            let sanitize = is_cloud && guard.config.sanitize_sharepoint_names;
            let policy = guard.config.conflict_policy;

            let r = transfer_entries(&src_paths, dest_path, mode, policy, sanitize)?;

            let verb = if mode == TransferMode::Move {
                "Moved"
            } else {
                "Copied"
            };
            let dest_label = display_name(dest_dir);
            let created_at_ms = now_ms();
            let mut rec = TransferRecord {
                id: make_transfer_id(),
                direction: if is_cloud {
                    TransferDirection::Outbound
                } else {
                    TransferDirection::Inbound
                },
                title: format!(
                    "{verb} {} item{} → {dest_label}",
                    r.transferred.len(),
                    if r.transferred.len() == 1 { "" } else { "s" }
                ),
                files: r.transferred.clone(),
                dest_dir: dest_dir.to_string(),
                target_name: dest_label,
                sha256_summary: if mode == TransferMode::Move {
                    "Verified move".to_string()
                } else if sanitize {
                    "SharePoint-safe copy".to_string()
                } else {
                    "Direct copy".to_string()
                },
                status: if is_cloud {
                    TransferStatus::Staged
                } else {
                    TransferStatus::Routed
                },
                created_at_ms,
                deployed_at_ms: None,
                receipt_host: None,
                receipt_note: None,
                error: None,
                auto_triggered: false,
                cloud_sync: CloudSyncState::None,
                cloud_synced_count: 0,
                cloud_total_count: 0,
                cloud_synced_at_ms: None,
                cloud_error: None,
            };
            if is_cloud {
                let sum = cloud_sync::inspect_transfer_sync(
                    &rec.files,
                    &rec.dest_dir,
                    created_at_ms,
                    created_at_ms,
                );
                apply_cloud_sync_summary(&mut rec, sum, created_at_ms);
            }
            guard.history.push(rec);
            let _ = guard.history_store.save(&guard.history);
            r
        };

        let verb = if mode == TransferMode::Move {
            "Moved"
        } else {
            "Copied"
        };
        let san = if res.sanitized_count > 0 {
            format!(" · sanitized {} name(s)", res.sanitized_count)
        } else {
            String::new()
        };
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!(
                "{verb} {} item(s) → {}{san}",
                res.transferred.len(),
                display_name(dest_dir)
            ),
        }));
        Ok(res)
    }

    pub fn sync_pane_diff(&self, src_dir: &str, dest_dir: &str) -> Result<DiffSyncResult, String> {
        let dest_path = Path::new(dest_dir);
        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let is_cloud = Self::is_cloud_destination(dest_path, &guard.config, &guard.home);
            let sanitize = is_cloud && guard.config.sanitize_sharepoint_names;
            let show_hidden = guard.config.show_hidden_files;

            let r = sync_diff_direction(Path::new(src_dir), dest_path, show_hidden, sanitize)?;
            if !r.copied.is_empty() {
                let dest_label = display_name(dest_dir);
                let created_at_ms = now_ms();
                let mut rec = TransferRecord {
                    id: make_transfer_id(),
                    direction: if is_cloud {
                        TransferDirection::Outbound
                    } else {
                        TransferDirection::Inbound
                    },
                    title: format!(
                        "Diff-Sync {} item{} → {dest_label}",
                        r.copied.len(),
                        if r.copied.len() == 1 { "" } else { "s" }
                    ),
                    files: r.copied.clone(),
                    dest_dir: dest_dir.to_string(),
                    target_name: dest_label,
                    sha256_summary: format!("{} skipped (identical)", r.skipped),
                    status: if is_cloud {
                        TransferStatus::Staged
                    } else {
                        TransferStatus::Routed
                    },
                    created_at_ms,
                    deployed_at_ms: None,
                    receipt_host: None,
                    receipt_note: None,
                    error: None,
                    auto_triggered: false,
                    cloud_sync: CloudSyncState::None,
                    cloud_synced_count: 0,
                    cloud_total_count: 0,
                    cloud_synced_at_ms: None,
                    cloud_error: None,
                };
                if is_cloud {
                    let sum = cloud_sync::inspect_transfer_sync(
                        &rec.files,
                        &rec.dest_dir,
                        created_at_ms,
                        created_at_ms,
                    );
                    apply_cloud_sync_summary(&mut rec, sum, created_at_ms);
                }
                guard.history.push(rec);
                let _ = guard.history_store.save(&guard.history);
            }
            r
        };

        let text = if res.copied.is_empty() {
            format!("Already in sync ({} item(s) identical)", res.skipped)
        } else {
            format!(
                "Synced {} new/newer item(s) → {} ({} unchanged)",
                res.copied.len(),
                display_name(dest_dir),
                res.skipped
            )
        };
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text,
        }));
        Ok(res)
    }

    pub fn toggle_pin(&self, path: &str) {
        let added = {
            let mut guard = self.state.lock().expect("controller lock");
            let InnerState {
                ref mut config,
                ref config_store,
                ..
            } = *guard;
            if let Some(idx) = config.pinned.iter().position(|p| p == path) {
                config.pinned.remove(idx);
                let _ = config_store.save(config);
                false
            } else {
                config.pinned.push(path.to_string());
                let _ = config_store.save(config);
                true
            }
        };
        self.emit(Some(ToastNotice {
            kind: "info".to_string(),
            text: if added {
                format!("Pinned {}", crate::paths::display_name(path))
            } else {
                format!("Unpinned {}", crate::paths::display_name(path))
            },
        }));
    }

    pub fn move_pinned(&self, path: &str, delta: i32) {
        let moved = {
            let mut guard = self.state.lock().expect("controller lock");
            let len = guard.config.pinned.len();
            if let Some(idx) = guard.config.pinned.iter().position(|p| p == path) {
                let target = (idx as isize + delta as isize).clamp(0, len.saturating_sub(1) as isize) as usize;
                if target != idx {
                    guard.config.pinned.swap(idx, target);
                    let _ = guard.config_store.save(&guard.config);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if moved {
            self.emit(None);
        }
    }

    pub fn add_favorite(&self, name: Option<String>, path: String) {
        let raw = path.trim();
        if raw.is_empty() {
            return;
        }
        let result = {
            let mut guard = self.state.lock().expect("controller lock");
            let normalized = normalize_input_path(raw, &guard.home);
            let full = normalized.to_string_lossy().to_string();
            let norm_key = full.trim_end_matches('/').to_ascii_lowercase();
            if guard
                .config
                .favorites
                .iter()
                .any(|f| f.path.trim_end_matches('/').eq_ignore_ascii_case(&norm_key))
            {
                None
            } else {
                let clean_name = name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| display_name(&full));
                guard.config.favorites_initialized = true;
                guard.config.favorites.push(FavoritePlace {
                    id: format!("fav-{}", now_ms()),
                    name: clean_name.clone(),
                    path: full,
                });
                let _ = guard.config_store.save(&guard.config);
                Some(clean_name)
            }
        };
        if let Some(label) = result {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Added '{label}' to Favorites"),
            }));
        } else {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: "Folder is already in Favorites".to_string(),
            }));
        }
    }

    pub fn rename_favorite(&self, id: &str, new_name: String) {
        let clean = new_name.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let updated = {
            let mut guard = self.state.lock().expect("controller lock");
            if let Some(f) = guard.config.favorites.iter_mut().find(|f| f.id == id) {
                f.name = clean.clone();
                let _ = guard.config_store.save(&guard.config);
                true
            } else {
                false
            }
        };
        if updated {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Renamed favorite to '{clean}'"),
            }));
        }
    }

    pub fn remove_favorite(&self, id: &str) {
        let removed_name = {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.favorites_initialized = true;
            let name = guard
                .config
                .favorites
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.name.clone());
            guard.config.favorites.retain(|f| f.id != id);
            if name.is_some() {
                let _ = guard.config_store.save(&guard.config);
            }
            name
        };
        if let Some(name) = removed_name {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: format!("Removed '{name}' from Favorites"),
            }));
        }
    }

    pub fn move_favorite(&self, id: &str, delta: i32) {
        let moved = {
            let mut guard = self.state.lock().expect("controller lock");
            let len = guard.config.favorites.len();
            if let Some(idx) = guard.config.favorites.iter().position(|f| f.id == id) {
                let target = (idx as isize + delta as isize).clamp(0, len.saturating_sub(1) as isize) as usize;
                if target != idx {
                    guard.config.favorites.swap(idx, target);
                    let _ = guard.config_store.save(&guard.config);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if moved {
            self.emit(None);
        }
    }

    pub fn reset_favorites(&self) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.favorites = default_favorites(&guard.home);
            guard.config.favorites_initialized = true;
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(Some(ToastNotice {
            kind: "info".to_string(),
            text: "Restored default Favorites".to_string(),
        }));
    }

    pub fn archive_project(&self, name: &str) {
        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let root = PathBuf::from(&guard.config.projects_root);
            let old_path = root.join(name).to_string_lossy().to_string();
            let archived = archive_project_dir(&root, name);
            if archived.is_ok() {
                guard.config.pinned.retain(|p| p != &old_path);
                guard.config.recent_projects.retain(|p| p != name);
                let _ = guard.config_store.save(&guard.config);
            }
            archived
        };
        match res {
            Ok(_) => self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Archived project '{name}'"),
            })),
            Err(e) => self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: e,
            })),
        }
    }

    pub fn unarchive_project(&self, name: &str) {
        let res = {
            let guard = self.state.lock().expect("controller lock");
            let root = PathBuf::from(&guard.config.projects_root);
            unarchive_project_dir(&root, name)
        };
        match res {
            Ok(_) => self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Restored project '{name}' from archive"),
            })),
            Err(e) => self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: e,
            })),
        }
    }

    pub fn rename_project(&self, name: &str, new_name: &str) {
        let clean = new_name.trim();
        if clean.is_empty() || clean == name {
            return;
        }
        if clean == ARCHIVE_DIR_NAME || clean.contains('/') || clean.contains('\\') {
            self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: format!("Invalid project name: '{clean}'"),
            }));
            return;
        }
        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let root = PathBuf::from(&guard.config.projects_root);
            let old_path = root.join(name);
            match rename_entry(&old_path, clean) {
                Ok(new_path) => {
                    let old_s = old_path.to_string_lossy().to_string();
                    let new_s = new_path.to_string_lossy().to_string();
                    for p in &mut guard.config.pinned {
                        if p == &old_s {
                            *p = new_s.clone();
                        }
                    }
                    for f in &mut guard.config.favorites {
                        if f.path == old_s {
                            f.path = new_s.clone();
                            if f.name == name {
                                f.name = clean.to_string();
                            }
                        }
                    }
                    for rp in &mut guard.config.recent_projects {
                        if rp == name {
                            *rp = clean.to_string();
                        }
                    }
                    for r in &mut guard.config.auto_route_rules {
                        if r.target_project == name {
                            r.target_project = clean.to_string();
                        }
                    }
                    for v in guard.config.last_project_by_source.values_mut() {
                        if v == name {
                            *v = clean.to_string();
                        }
                    }
                    if let Some(cat_id) = guard.config.project_category_map.remove(name) {
                        guard
                            .config
                            .project_category_map
                            .insert(clean.to_string(), cat_id);
                    }
                    let _ = guard.config_store.save(&guard.config);
                    Ok(())
                }
                Err(e) => Err(e),
            }
        };
        match res {
            Ok(()) => self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Renamed project '{name}' → '{clean}'"),
            })),
            Err(e) => self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: e,
            })),
        }
    }

    pub fn trash_project(&self, name: &str, archived: bool) {
        if name.trim().is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
            return;
        }
        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let root = PathBuf::from(&guard.config.projects_root);
            let target = if archived {
                root.join(ARCHIVE_DIR_NAME).join(name)
            } else {
                root.join(name)
            };
            let target_s = target.to_string_lossy().to_string();
            let trashed = move_to_trash(&target);
            if trashed.is_ok() {
                guard.config.pinned.retain(|p| p != &target_s);
                guard.config.favorites.retain(|f| f.path != target_s);
                guard.config.recent_projects.retain(|p| p != name);
                let _ = guard.config_store.save(&guard.config);
            }
            trashed
        };
        match res {
            Ok(_) => self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: format!("Moved project '{name}' to Trash"),
            })),
            Err(e) => self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: e,
            })),
        }
    }

    pub fn route_inbox(
        &self,
        path: &str,
        project: &str,
        subfolder: Option<&str>,
        open_claude: bool,
    ) -> Result<RouteResult, String> {
        let launch_id = if open_claude { Some("default") } else { None };
        let batch = self.route_inbox_batch(
            &[path.to_string()],
            project,
            subfolder,
            RouteAction::Move,
            launch_id,
        )?;
        batch
            .routed
            .into_iter()
            .next()
            .ok_or_else(|| "Unable to route file".to_string())
    }

    pub fn route_inbox_batch(
        &self,
        paths: &[String],
        project: &str,
        subfolder: Option<&str>,
        action: RouteAction,
        launch_ai_tool_id: Option<&str>,
    ) -> Result<BatchRouteResult, String> {
        if paths.is_empty() {
            return Err("No inbox files selected".to_string());
        }
        let clean_project = project.trim().replace(['/', '\\'], "-");
        if clean_project.is_empty() {
            return Err("Project name cannot be empty".to_string());
        }
        let sub = subfolder.unwrap_or("data").trim().trim_matches('/');

        let (routed, failed, dest_dir, proj_dir, terminal, ai_tool) = {
            let mut guard = self.state.lock().expect("controller lock");
            let base_project = guard.config.resolve_project_dir(&clean_project);
            let dest_path = if sub.is_empty() || sub == "." {
                base_project.clone()
            } else {
                base_project.join(sub)
            };
            let dest_dir_str = dest_path.to_string_lossy().to_string();
            let proj_dir_str = base_project.to_string_lossy().to_string();

            let mut routed = Vec::new();
            let mut failed = Vec::new();
            let mut touched_sources = Vec::new();

            for path in paths {
                if let Some(entry) = guard.ledger.pending.get(path) {
                    if !entry.source.is_empty() && !touched_sources.contains(&entry.source) {
                        touched_sources.push(entry.source.clone());
                    }
                }
                let InnerState {
                    ref config,
                    ref mut ledger,
                    ..
                } = *guard;
                match route_inbox_file(Path::new(path), &clean_project, sub, action, config, ledger)
                {
                    Ok(r) => routed.push(r),
                    Err(e) => failed.push((path.clone(), e)),
                }
            }

            if !routed.is_empty() {
                for src in touched_sources {
                    guard
                        .config
                        .last_project_by_source
                        .insert(src, clean_project.clone());
                }
                guard.config.record_recent_project(&clean_project);
                let rec = make_inbound_batch_record(
                    &routed,
                    &clean_project,
                    sub,
                    &dest_dir_str,
                    action,
                    false,
                );
                guard.history.push(rec);
                let _ = guard.config_store.save(&guard.config);
                let _ = guard.ledger_store.save(&guard.ledger);
                let _ = guard.history_store.save(&guard.history);
            }

            let ai_tool = launch_ai_tool_id.and_then(|id| {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    guard.config.find_ai_tool(trimmed).cloned()
                }
            });

            (
                routed,
                failed,
                dest_dir_str,
                proj_dir_str,
                guard.config.terminal,
                ai_tool,
            )
        };

        if routed.is_empty() {
            let reason = failed
                .first()
                .map(|(_, e)| e.clone())
                .unwrap_or_else(|| "Unable to route selected files".to_string());
            return Err(reason);
        }

        let mut ai_note = String::new();
        if let Some(tool) = ai_tool {
            match launcher::launch_ai_tool(&proj_dir, &tool, terminal) {
                Ok(()) => ai_note = format!(" · opened {}", tool.name),
                Err(e) => ai_note = format!(" · {} launch failed: {e}", tool.name),
            }
        }

        let verb = if action == RouteAction::Copy {
            "Copied"
        } else {
            "Routed"
        };
        let target_lbl = if sub.is_empty() || sub == "." {
            clean_project.clone()
        } else {
            format!("{clean_project}/{sub}")
        };
        let fail_note = if failed.is_empty() {
            String::new()
        } else {
            format!(" ({} failed)", failed.len())
        };
        let msg = if routed.len() == 1 {
            format!(
                "{verb} {} → {target_lbl}{ai_note}{fail_note}",
                display_name(&routed[0].to)
            )
        } else {
            format!(
                "{verb} {} files → {target_lbl}{ai_note}{fail_note}",
                routed.len()
            )
        };

        self.emit(Some(ToastNotice {
            kind: if failed.is_empty() {
                "ok".to_string()
            } else {
                "error".to_string()
            },
            text: msg,
        }));

        Ok(BatchRouteResult {
            routed,
            failed,
            project: clean_project,
            subfolder: sub.to_string(),
            dest_dir,
        })
    }

    pub fn dismiss_inbox(&self, path: &str) {
        self.dismiss_inbox_batch(&[path.to_string()]);
    }

    pub fn dismiss_inbox_batch(&self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let mut count = 0usize;
        {
            let mut guard = self.state.lock().expect("controller lock");
            let InnerState {
                ref mut ledger,
                ref ledger_store,
                ..
            } = *guard;
            for path in paths {
                if ledger.dismiss(path) {
                    count += 1;
                }
            }
            if count > 0 {
                let _ = ledger_store.save(ledger);
            }
        }
        if count > 0 {
            let text = if count == 1 {
                format!("Dismissed {}", display_name(&paths[0]))
            } else {
                format!("Dismissed {count} inbox files")
            };
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text,
            }));
        }
    }

    pub fn create_rule_from_inbox(
        &self,
        name: String,
        pattern: String,
        target_project: String,
        target_subfolder: String,
        action: RouteAction,
        launch_ai_tool: String,
    ) {
        let pat = pattern.trim().to_string();
        let proj = target_project.trim().to_string();
        if pat.is_empty() || proj.is_empty() {
            self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: "Pattern and target project are required for an Auto-Route rule".to_string(),
            }));
            return;
        }
        let rule_name = if name.trim().is_empty() {
            format!("{pat} → {proj}")
        } else {
            name.trim().to_string()
        };
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.auto_route_rules.push(AutoRouteRule {
                id: format!("rule-{}", now_ms()),
                name: rule_name.clone(),
                enabled: true,
                pattern: pat,
                source_filter: String::new(),
                target_project: proj,
                target_subfolder: target_subfolder.trim().to_string(),
                action,
                open_claude: false,
                launch_ai_tool,
                notify: true,
            });
            let _ = guard.config_store.save(&guard.config);
        }
        let auto_routed = self.apply_auto_route_rules();
        let extra = if auto_routed > 0 {
            format!(" · auto-routed {auto_routed} matching file(s)")
        } else {
            String::new()
        };
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!("Saved Auto-Route rule '{rule_name}'{extra}"),
        }));
    }

    pub fn launch_ai_tool(&self, dir: &str, tool_id: Option<&str>) -> Result<String, String> {
        let (tool, terminal) = {
            let guard = self.state.lock().expect("controller lock");
            let selected = match tool_id {
                Some(id) => guard.config.find_ai_tool(id).cloned(),
                None => guard.config.default_ai_tool().cloned(),
            };
            let tool = selected.ok_or_else(|| {
                "No AI tool configured. Add one in Settings → AI Tools & Apps.".to_string()
            })?;
            (tool, guard.config.terminal)
        };
        launcher::launch_ai_tool(dir, &tool, terminal)?;
        Ok(tool.name)
    }

    pub fn set_default_ai_tool(&self, tool_id: &str) {
        let chosen_name = {
            let mut guard = self.state.lock().expect("controller lock");
            let found = guard
                .config
                .ai_tools
                .iter_mut()
                .find(|t| t.id == tool_id)
                .map(|t| {
                    t.enabled = true;
                    t.name.clone()
                });
            if let Some(name) = found {
                guard.config.default_ai_tool_id = tool_id.to_string();
                let _ = guard.config_store.save(&guard.config);
                Some(name)
            } else {
                None
            }
        };
        if let Some(name) = chosen_name {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: format!("Default AI set to {name}"),
            }));
        }
    }

    pub fn detect_ai_tools(&self) -> (Vec<AiTool>, HashMap<String, bool>) {
        let legacy = self
            .state
            .lock()
            .map(|s| s.config.claude_command.clone())
            .unwrap_or_else(|_| "claude".to_string());
        let presets = launcher::default_ai_tools(&legacy);
        let status = launcher::ai_tools_install_map(&presets);
        (presets, status)
    }

    pub fn add_custom_cloud_storage(
        &self,
        name: String,
        path: String,
        provider: CloudProvider,
        badge: Option<String>,
    ) {
        let raw_path = path.trim();
        if raw_path.is_empty() {
            self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: "Choose a folder path for the online storage first".to_string(),
            }));
            return;
        }
        let label = {
            let mut guard = self.state.lock().expect("controller lock");
            let normalized = normalize_input_path(raw_path, &guard.home);
            let full = normalized.to_string_lossy().to_string();
            let clean_name = if name.trim().is_empty() {
                display_name(&full)
            } else {
                name.trim().to_string()
            };
            let clean_badge = badge
                .unwrap_or_default()
                .trim()
                .chars()
                .take(4)
                .collect::<String>()
                .to_ascii_uppercase();
            guard.config.custom_cloud_storages.push(CustomCloudStorage {
                id: format!("cloud-{}", now_ms()),
                name: clean_name.clone(),
                path: full,
                provider,
                badge: clean_badge,
                enabled: true,
            });
            let _ = guard.config_store.save(&guard.config);
            clean_name
        };
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!("Added online storage '{label}'"),
        }));
    }

    pub fn update_custom_cloud_storage(
        &self,
        id: String,
        name: String,
        path: String,
        provider: CloudProvider,
        badge: Option<String>,
    ) {
        let raw_path = path.trim();
        if raw_path.is_empty() {
            self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: "Storage folder path cannot be empty".to_string(),
            }));
            return;
        }
        let updated = {
            let mut guard = self.state.lock().expect("controller lock");
            let normalized = normalize_input_path(raw_path, &guard.home);
            let full = normalized.to_string_lossy().to_string();
            let clean_name = if name.trim().is_empty() {
                display_name(&full)
            } else {
                name.trim().to_string()
            };
            let clean_badge = badge
                .unwrap_or_default()
                .trim()
                .chars()
                .take(4)
                .collect::<String>()
                .to_ascii_uppercase();
            if let Some(c) = guard
                .config
                .custom_cloud_storages
                .iter_mut()
                .find(|c| c.id == id)
            {
                c.name = clean_name.clone();
                c.path = full;
                c.provider = provider;
                c.badge = clean_badge;
                let _ = guard.config_store.save(&guard.config);
                Some(clean_name)
            } else {
                None
            }
        };
        if let Some(label) = updated {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Updated online storage '{label}'"),
            }));
        }
    }

    pub fn remove_custom_cloud_storage(&self, id: &str) {
        let removed = {
            let mut guard = self.state.lock().expect("controller lock");
            let before = guard.config.custom_cloud_storages.len();
            guard.config.custom_cloud_storages.retain(|c| c.id != id);
            let changed = guard.config.custom_cloud_storages.len() != before;
            if changed {
                let _ = guard.config_store.save(&guard.config);
            }
            changed
        };
        if removed {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: "Removed custom online storage".to_string(),
            }));
        }
    }

    pub fn hide_cloud_storage(&self, path: &str) {
        let clean = path.trim();
        if clean.is_empty() {
            return;
        }
        let added = {
            let mut guard = self.state.lock().expect("controller lock");
            if !guard
                .config
                .hidden_cloud_paths
                .iter()
                .any(|p| p.eq_ignore_ascii_case(clean))
            {
                guard.config.hidden_cloud_paths.push(clean.to_string());
                let _ = guard.config_store.save(&guard.config);
                true
            } else {
                false
            }
        };
        if added {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: format!("Hid '{}' from Cloud Storage", display_name(clean)),
            }));
        }
    }

    pub fn unhide_all_cloud_storages(&self) {
        let count = {
            let mut guard = self.state.lock().expect("controller lock");
            let n = guard.config.hidden_cloud_paths.len();
            if n > 0 {
                guard.config.hidden_cloud_paths.clear();
                let _ = guard.config_store.save(&guard.config);
            }
            n
        };
        if count > 0 {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Restored {count} hidden cloud storage(s)"),
            }));
        }
    }

    pub fn set_outbound_folder(&self, path: &str) {
        let clean = path.trim();
        if clean.is_empty() {
            return;
        }
        let label = {
            let mut guard = self.state.lock().expect("controller lock");
            let full = normalize_input_path(clean, &guard.home)
                .to_string_lossy()
                .to_string();
            guard.config.outbound_folder = full.clone();
            let cfg_clone = guard.config.clone();
            let _ = guard.config_store.save(&guard.config);
            if let Some(w) = &guard.watcher {
                w.reload(cfg_clone);
            }
            display_name(&full)
        };
        self.scan_receipts(false);
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!("Set Outbound Staging to '{label}'"),
        }));
    }

    pub fn clear_outbound_folder(&self) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.outbound_folder.clear();
            let cfg_clone = guard.config.clone();
            let _ = guard.config_store.save(&guard.config);
            if let Some(w) = &guard.watcher {
                w.reload(cfg_clone);
            }
        }
        self.emit(Some(ToastNotice {
            kind: "info".to_string(),
            text: "Cleared Outbound Staging folder".to_string(),
        }));
    }

    pub fn set_endpoint_label(&self, path: &str, label: String) {
        let clean_path = path.trim().trim_end_matches('/').to_string();
        if clean_path.is_empty() {
            return;
        }
        let clean_label = label.trim().to_string();
        {
            let mut guard = self.state.lock().expect("controller lock");
            if clean_label.is_empty() {
                guard.config.endpoint_labels.remove(&clean_path);
            } else {
                guard
                    .config
                    .endpoint_labels
                    .insert(clean_path, clean_label.clone());
            }
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: if clean_label.is_empty() {
                "Reset endpoint label".to_string()
            } else {
                format!("Renamed endpoint to '{clean_label}'")
            },
        }));
    }

    pub fn add_project_category(&self, name: String, color: Option<String>) {
        let clean = name.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let col = color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("cyan")
            .to_string();
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.project_categories.push(ProjectCategory {
                id: format!("cat-{}", now_ms()),
                name: clean.clone(),
                color: col,
            });
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!("Created category '{clean}'"),
        }));
    }

    pub fn update_project_category(&self, id: &str, name: String, color: Option<String>) {
        let clean = name.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let updated = {
            let mut guard = self.state.lock().expect("controller lock");
            if let Some(cat) = guard
                .config
                .project_categories
                .iter_mut()
                .find(|c| c.id == id)
            {
                cat.name = clean.clone();
                if let Some(c) = color.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    cat.color = c.to_string();
                }
                let _ = guard.config_store.save(&guard.config);
                true
            } else {
                false
            }
        };
        if updated {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Updated category '{clean}'"),
            }));
        }
    }

    pub fn remove_project_category(&self, id: &str) {
        let removed_name = {
            let mut guard = self.state.lock().expect("controller lock");
            let name = guard
                .config
                .project_categories
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone());
            guard.config.project_categories.retain(|c| c.id != id);
            for cp in &mut guard.config.custom_projects {
                if cp.category_id == id {
                    cp.category_id.clear();
                }
            }
            guard.config.project_category_map.retain(|_, v| v != id);
            if name.is_some() {
                let _ = guard.config_store.save(&guard.config);
            }
            name
        };
        if let Some(name) = removed_name {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: format!("Removed category '{name}' (projects kept)"),
            }));
        }
    }

    pub fn move_project_category(&self, id: &str, delta: i32) {
        let moved = {
            let mut guard = self.state.lock().expect("controller lock");
            let len = guard.config.project_categories.len();
            if let Some(idx) = guard
                .config
                .project_categories
                .iter()
                .position(|c| c.id == id)
            {
                let target = (idx as isize + delta as isize)
                    .clamp(0, len.saturating_sub(1) as isize) as usize;
                if target != idx {
                    guard.config.project_categories.swap(idx, target);
                    let _ = guard.config_store.save(&guard.config);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if moved {
            self.emit(None);
        }
    }

    pub fn add_custom_project(
        &self,
        name: String,
        path: String,
        category_id: Option<String>,
        default_subfolder: Option<String>,
    ) {
        let raw = path.trim();
        if raw.is_empty() {
            self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: "Choose a folder path for the project first".to_string(),
            }));
            return;
        }
        let label = {
            let mut guard = self.state.lock().expect("controller lock");
            let norm = normalize_input_path(raw, &guard.home);
            let full = norm.to_string_lossy().to_string();
            let clean_name = if name.trim().is_empty() {
                display_name(&full)
            } else {
                name.trim().to_string()
            };
            let cat = category_id.unwrap_or_default().trim().to_string();
            let sub = default_subfolder
                .unwrap_or_else(|| "data".to_string())
                .trim()
                .trim_matches('/')
                .to_string();
            // Avoid duplicating exact path; update existing if same path
            if let Some(existing) = guard
                .config
                .custom_projects
                .iter_mut()
                .find(|p| p.path.trim_end_matches('/').eq_ignore_ascii_case(full.trim_end_matches('/')))
            {
                existing.name = clean_name.clone();
                existing.category_id = cat;
                existing.default_subfolder = sub;
                existing.archived = false;
            } else {
                guard.config.custom_projects.push(CustomProject {
                    id: format!("proj-{}", now_ms()),
                    name: clean_name.clone(),
                    path: full,
                    category_id: cat,
                    default_subfolder: sub,
                    archived: false,
                });
            }
            let _ = guard.config_store.save(&guard.config);
            clean_name
        };
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!("Linked project '{label}'"),
        }));
    }

    pub fn update_custom_project(
        &self,
        id: &str,
        name: String,
        path: String,
        category_id: Option<String>,
        default_subfolder: Option<String>,
    ) {
        let raw = path.trim();
        if raw.is_empty() {
            return;
        }
        let updated = {
            let mut guard = self.state.lock().expect("controller lock");
            let norm = normalize_input_path(raw, &guard.home);
            let full = norm.to_string_lossy().to_string();
            let clean_name = if name.trim().is_empty() {
                display_name(&full)
            } else {
                name.trim().to_string()
            };
            if let Some(cp) = guard.config.custom_projects.iter_mut().find(|p| p.id == id) {
                cp.name = clean_name.clone();
                cp.path = full;
                if let Some(c) = category_id {
                    cp.category_id = c.trim().to_string();
                }
                if let Some(s) = default_subfolder {
                    cp.default_subfolder = s.trim().trim_matches('/').to_string();
                }
                let _ = guard.config_store.save(&guard.config);
                Some(clean_name)
            } else {
                None
            }
        };
        if let Some(label) = updated {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Updated project '{label}'"),
            }));
        }
    }

    pub fn remove_custom_project(&self, id: &str) {
        let removed_name = {
            let mut guard = self.state.lock().expect("controller lock");
            let name = guard
                .config
                .custom_projects
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone());
            guard.config.custom_projects.retain(|p| p.id != id);
            if name.is_some() {
                let _ = guard.config_store.save(&guard.config);
            }
            name
        };
        if let Some(label) = removed_name {
            self.emit(Some(ToastNotice {
                kind: "info".to_string(),
                text: format!("Unlinked project '{label}' (folder untouched on disk)"),
            }));
        }
    }

    pub fn toggle_custom_project_archive(&self, id: &str, archived: bool) {
        let label = {
            let mut guard = self.state.lock().expect("controller lock");
            if let Some(cp) = guard.config.custom_projects.iter_mut().find(|p| p.id == id) {
                cp.archived = archived;
                let n = cp.name.clone();
                let _ = guard.config_store.save(&guard.config);
                Some(n)
            } else {
                None
            }
        };
        if let Some(name) = label {
            self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: if archived {
                    format!("Archived linked project '{name}'")
                } else {
                    format!("Restored linked project '{name}'")
                },
            }));
        }
    }

    pub fn create_root_project(&self, name: String, category_id: Option<String>) {
        let clean = name.trim().replace(['/', '\\'], "-");
        if clean.is_empty() || clean == "." || clean == ".." || clean == ARCHIVE_DIR_NAME {
            self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: "Invalid project folder name".to_string(),
            }));
            return;
        }
        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let dir = PathBuf::from(&guard.config.projects_root).join(&clean);
            match fs::create_dir_all(&dir) {
                Ok(()) => {
                    if let Some(cat) = category_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        guard
                            .config
                            .project_category_map
                            .insert(clean.clone(), cat.to_string());
                        let _ = guard.config_store.save(&guard.config);
                    }
                    Ok(())
                }
                Err(e) => Err(format!("create project folder: {e}")),
            }
        };
        match res {
            Ok(()) => self.emit(Some(ToastNotice {
                kind: "ok".to_string(),
                text: format!("Created project '{clean}'"),
            })),
            Err(e) => self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: e,
            })),
        }
    }

    pub fn set_project_category(
        &self,
        project_id: &str,
        is_custom: bool,
        project_name: &str,
        category_id: &str,
    ) {
        let clean_cat = category_id.trim().to_string();
        let cat_label = {
            let mut guard = self.state.lock().expect("controller lock");
            let label = guard
                .config
                .project_categories
                .iter()
                .find(|c| c.id == clean_cat)
                .map(|c| c.name.clone());
            if is_custom {
                if let Some(cp) = guard
                    .config
                    .custom_projects
                    .iter_mut()
                    .find(|p| p.id == project_id)
                {
                    cp.category_id = clean_cat.clone();
                }
            } else if clean_cat.is_empty() {
                guard.config.project_category_map.remove(project_name);
            } else {
                guard
                    .config
                    .project_category_map
                    .insert(project_name.to_string(), clean_cat.clone());
            }
            let _ = guard.config_store.save(&guard.config);
            label
        };
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: match cat_label {
                Some(c) => format!("Moved '{project_name}' to '{c}'"),
                None => format!("Removed '{project_name}' from category"),
            },
        }));
    }

    pub fn toggle_inbound_folder(&self, path: &str, watch: bool) {
        let clean = path.trim();
        if clean.is_empty() {
            return;
        }
        let (changed, label) = {
            let mut guard = self.state.lock().expect("controller lock");
            let full = normalize_input_path(clean, &guard.home)
                .to_string_lossy()
                .to_string();
            let before = guard.config.inbound_folders.len();
            if watch {
                if !guard
                    .config
                    .inbound_folders
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&full))
                {
                    guard.config.inbound_folders.push(full.clone());
                }
            } else {
                guard
                    .config
                    .inbound_folders
                    .retain(|p| !p.eq_ignore_ascii_case(&full));
            }
            let changed = guard.config.inbound_folders.len() != before;
            if changed {
                let cfg_clone = guard.config.clone();
                let _ = guard.config_store.save(&guard.config);
                if let Some(w) = &guard.watcher {
                    w.reload(cfg_clone);
                }
            }
            (changed, display_name(&full))
        };
        if changed {
            self.scan_inbox_and_auto_route(false);
            self.emit(Some(ToastNotice {
                kind: if watch { "ok" } else { "info" }.to_string(),
                text: if watch {
                    format!("Watching '{label}' for inbound files")
                } else {
                    format!("Stopped watching '{label}'")
                },
            }));
        }
    }

    pub fn stage_files(
        &self,
        paths: &[String],
        target_id: Option<&str>,
        custom_subfolder: Option<&str>,
        package_mode: Option<PackageMode>,
    ) -> Result<StageResult, String> {
        let src_paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let res = {
            let mut guard = self.state.lock().expect("controller lock");
            let mut target = target_id
                .and_then(|id| guard.config.find_target(id))
                .or_else(|| guard.config.server_targets.first())
                .cloned()
                .unwrap_or_default();
            if let Some(sub) = custom_subfolder {
                if !sub.trim().is_empty() {
                    target.subfolder = sub.trim().to_string();
                }
            }
            if let Some(pm) = package_mode {
                target.package_mode = pm;
            }
            let InnerState {
                ref config,
                ref mut history,
                ref history_store,
                ..
            } = *guard;
            let staged = stage_to_sharepoint(&src_paths, &target, config, None)?;
            history.push(make_outbound_record(&staged, false));
            let _ = history_store.save(history);
            staged
        };

        let sanitized_note = if res.sanitized_renames.is_empty() {
            String::new()
        } else {
            format!(" · sanitized {} filename(s)", res.sanitized_renames.len())
        };

        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: format!(
                "Staged {} item(s) to {} [{}]{sanitized_note}",
                res.staged_files.len(),
                res.target_name,
                res.transfer_id
            ),
        }));
        Ok(res)
    }

    pub fn save_settings(&self, patch: SettingsPatch) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            if let Some(v) = patch.inbound_folders {
                guard.config.inbound_folders = v;
            }
            if let Some(v) = patch.projects_root {
                guard.config.projects_root = v;
                let _ = fs::create_dir_all(&guard.config.projects_root);
            }
            if let Some(v) = patch.outbound_folder {
                guard.config.outbound_folder = v;
            }
            if let Some(v) = patch.terminal {
                guard.config.terminal = v;
            }
            if let Some(v) = patch.claude_command {
                guard.config.claude_command = if v.trim().is_empty() {
                    "claude".to_string()
                } else {
                    v.trim().to_string()
                };
            }
            if let Some(v) = patch.ai_tools {
                guard.config.ai_tools = if v.is_empty() {
                    launcher::default_ai_tools(&guard.config.claude_command)
                } else {
                    v
                };
            }
            if let Some(v) = patch.default_ai_tool_id {
                guard.config.default_ai_tool_id = v;
            }
            if let Some(v) = patch.custom_cloud_storages {
                guard.config.custom_cloud_storages = v;
            }
            if let Some(v) = patch.hidden_cloud_paths {
                guard.config.hidden_cloud_paths = v;
            }
            if let Some(v) = patch.project_categories {
                guard.config.project_categories = v;
            }
            if let Some(v) = patch.custom_projects {
                guard.config.custom_projects = v;
            }
            if let Some(v) = patch.project_category_map {
                guard.config.project_category_map = v;
            }
            if let Some(v) = patch.endpoint_labels {
                guard.config.endpoint_labels = v;
            }
            if !guard
                .config
                .ai_tools
                .iter()
                .any(|t| t.id == guard.config.default_ai_tool_id)
            {
                if let Some(first) = guard
                    .config
                    .ai_tools
                    .iter()
                    .find(|t| t.enabled)
                    .or_else(|| guard.config.ai_tools.first())
                {
                    guard.config.default_ai_tool_id = first.id.clone();
                }
            }
            if let Some(v) = patch.watch_extensions {
                guard.config.watch_extensions = v;
            }
            if let Some(v) = patch.watch_recursive {
                guard.config.watch_recursive = v;
            }
            if let Some(v) = patch.stability_ms {
                guard.config.stability_ms = v.clamp(400, 15_000);
            }
            if let Some(v) = patch.conflict_policy {
                guard.config.conflict_policy = v;
            }
            if let Some(v) = patch.sanitize_sharepoint_names {
                guard.config.sanitize_sharepoint_names = v;
            }
            if let Some(v) = patch.notifications_enabled {
                guard.config.notifications_enabled = v;
            }
            if let Some(v) = patch.server_targets {
                guard.config.server_targets = if v.is_empty() {
                    vec![ServerTarget::default()]
                } else {
                    v
                };
            }
            if let Some(v) = patch.auto_route_rules {
                guard.config.auto_route_rules = v;
            }
            if let Some(v) = patch.auto_sync_pipelines {
                guard.config.auto_sync_pipelines = v;
            }
            if let Some(v) = patch.keep_in_menu_bar {
                guard.config.keep_in_menu_bar = v;
            }
            if let Some(v) = patch.launch_at_login {
                if autostart::set_enabled(v).is_ok() {
                    guard.config.launch_at_login = v;
                }
            }
            if let Some(v) = patch.setup_done {
                guard.config.setup_done = v;
            }

            let cfg_clone = guard.config.clone();
            let _ = guard.config_store.save(&guard.config);
            if let Some(watcher) = &guard.watcher {
                watcher.reload(cfg_clone);
            }
        }
        self.scan_inbox_and_auto_route(false);
        self.scan_receipts(false);
        self.emit(Some(ToastNotice {
            kind: "ok".to_string(),
            text: "Settings saved & bridge watcher reloaded".to_string(),
        }));
    }

    pub fn toggle_pipeline(&self, pipeline_id: &str, enabled: bool) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            if let Some(p) = guard
                .config
                .auto_sync_pipelines
                .iter_mut()
                .find(|x| x.id == pipeline_id)
            {
                p.enabled = enabled;
            }
            let cfg_clone = guard.config.clone();
            let _ = guard.config_store.save(&guard.config);
            if let Some(w) = &guard.watcher {
                w.reload(cfg_clone);
            }
        }
        self.emit(None);
    }

    pub fn toggle_rule(&self, rule_id: &str, enabled: bool) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            if let Some(r) = guard
                .config
                .auto_route_rules
                .iter_mut()
                .find(|x| x.id == rule_id)
            {
                r.enabled = enabled;
            }
            let _ = guard.config_store.save(&guard.config);
        }
        if enabled {
            self.apply_auto_route_rules();
        }
        self.emit(None);
    }

    pub fn clear_history(&self) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.history.records.clear();
            let _ = guard.history_store.save(&guard.history);
        }
        self.emit(Some(ToastNotice {
            kind: "info".to_string(),
            text: "Cleared transfer ledger".to_string(),
        }));
    }

    pub fn set_appearance(&self, value: AppearanceMode) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.theme.appearance = value;
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(None);
    }

    pub fn set_surface(&self, value: SurfaceStyle) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.theme.surface = value;
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(None);
    }

    pub fn set_opacity(&self, value: f32) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.theme.opacity = value.clamp(0.20, 0.95);
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(None);
    }

    pub fn set_show_hidden(&self, value: bool) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.show_hidden_files = value;
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(None);
    }

    pub fn set_keep_in_menu_bar(&self, value: bool) {
        {
            let mut guard = self.state.lock().expect("controller lock");
            guard.config.keep_in_menu_bar = value;
            let _ = guard.config_store.save(&guard.config);
        }
        self.emit(None);
    }

    pub fn set_login_item(&self, value: bool) {
        let res = autostart::set_enabled(value);
        {
            let mut guard = self.state.lock().expect("controller lock");
            if res.is_ok() {
                guard.config.launch_at_login = value;
                let _ = guard.config_store.save(&guard.config);
            }
        }
        match res {
            Ok(()) => self.emit(None),
            Err(e) => self.emit(Some(ToastNotice {
                kind: "error".to_string(),
                text: format!("Login item update failed: {e}"),
            })),
        }
    }
}

fn default_favorites(home: &Path) -> Vec<FavoritePlace> {
    let candidates = [
        ("fav-home", "Home", home.to_path_buf()),
        ("fav-desktop", "Desktop", home.join("Desktop")),
        ("fav-documents", "Documents", home.join("Documents")),
        ("fav-downloads", "Downloads", home.join("Downloads")),
    ];
    candidates
        .into_iter()
        .filter(|(_, _, p)| p.is_dir())
        .map(|(id, name, p)| FavoritePlace {
            id: id.to_string(),
            name: name.to_string(),
            path: p.to_string_lossy().to_string(),
        })
        .collect()
}
