//! Core domain models for MacFiles: theme, explorer entries, SharePoint/OneDrive bridge,
//! automated inbound routing rules, automated outbound sync pipelines, and Windows deploy targets.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

pub const DEFAULT_WATCH_EXTENSIONS: &[&str] = &[
    "csv", "xlsx", "xls", "xlsm", "json", "txt", "parquet", "tsv", "zip", "sql", "log", "pdf",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceStyle {
    #[default]
    Liquid,
    Frosted,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GlassTheme {
    pub appearance: AppearanceMode,
    pub surface: SurfaceStyle,
    /// User-configurable translucency multiplier in `0.20..=0.95`.
    pub opacity: f32,
}

impl Default for GlassTheme {
    fn default() -> Self {
        Self {
            appearance: AppearanceMode::System,
            surface: SurfaceStyle::Liquid,
            opacity: 0.68,
        }
    }
}

impl GlassTheme {
    pub fn clamped_opacity(&self) -> f32 {
        self.opacity.clamp(0.20, 0.95)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TerminalApp {
    #[default]
    Terminal,
    #[serde(rename = "iTerm2")]
    ITerm2,
    Warp,
    Ghostty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AiToolKind {
    /// Launches inside the configured macOS Terminal app (`cd '<dir>' && <command>`).
    #[default]
    TerminalCli,
    /// Launches a native macOS GUI application (`open -a "<command>" "<dir>"`).
    MacApp,
}

/// Configurable AI CLI or IDE launcher (Antigravity, Codex, OpenCode, Claude Code, Hermes, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiTool {
    pub id: String,
    pub name: String,
    pub kind: AiToolKind,
    /// For `TerminalCli`: shell command (e.g. `claude`, `codex`, `opencode`, `agy`).
    /// Supports optional `{dir}` placeholder; otherwise runs `cd '<dir>' && <command>`.
    /// For `MacApp`: macOS app name or `.app` path (e.g. `Antigravity IDE`, `Antigravity`, `Cursor`).
    pub command: String,
    pub enabled: bool,
}

impl Default for AiTool {
    fn default() -> Self {
        Self {
            id: "claude".to_string(),
            name: "Claude Code".to_string(),
            kind: AiToolKind::TerminalCli,
            command: "claude".to_string(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    #[default]
    Rename,
    Overwrite,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RouteAction {
    #[default]
    Move,
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransferMethod {
    #[default]
    Scp,
    Robocopy,
    PowershellCopy,
    Manual,
}

impl TransferMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::Scp => "OpenSSH SCP",
            Self::Robocopy => "Windows Robocopy (SMB/UNC)",
            Self::PowershellCopy => "PowerShell Copy-Item",
            Self::Manual => "Verified Manual Copy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PackageMode {
    #[default]
    Raw,
    ZipBundle,
    LatestMirror,
}

/// A named server deployment target for the airtight Mac -> SharePoint -> Windows PC -> Server flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerTarget {
    pub id: String,
    pub name: String,
    /// Subfolder inside the SharePoint/OneDrive Outbound directory.
    pub subfolder: String,
    /// Target server hostname, IP, or UNC host (used inside the generated Windows `.ps1` script).
    pub server_host: String,
    /// SSH/SCP username (optional, used for SCP).
    pub server_user: String,
    /// Destination path on the target server (e.g. `/opt/app/releases` or `\\SRV01\Deploy\App`).
    pub remote_path: String,
    pub transfer_method: TransferMethod,
    pub package_mode: PackageMode,
    /// Whether to generate `deploy_to_server.ps1` + `RUN_DEPLOY.bat` alongside staged files.
    pub generate_windows_script: bool,
    /// Whether to generate `SHA256SUMS.txt` and `MACFILES_MANIFEST.json`.
    pub generate_manifest: bool,
    /// Place staged files under `<subfolder>/<YYYY-MM-DD>/` (ignored for `LatestMirror`).
    pub use_date_subfolder: bool,
}

impl Default for ServerTarget {
    fn default() -> Self {
        Self {
            id: "default-staging".to_string(),
            name: "General Staging".to_string(),
            subfolder: "General".to_string(),
            server_host: String::new(),
            server_user: String::new(),
            remote_path: String::new(),
            transfer_method: TransferMethod::Manual,
            package_mode: PackageMode::Raw,
            generate_windows_script: true,
            generate_manifest: true,
            use_date_subfolder: true,
        }
    }
}

/// Automated Inbound routing rule: Windows -> SharePoint/OneDrive -> Mac project folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoRouteRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Case-insensitive glob or comma-separated globs, e.g. `sales_*.csv,*.xlsx`.
    pub pattern: String,
    /// Optional watched source folder substring/path filter (empty matches any inbound folder).
    pub source_filter: String,
    pub target_project: String,
    /// Subfolder inside `<projects_root>/<target_project>/` (default: `data`).
    pub target_subfolder: String,
    pub action: RouteAction,
    /// Legacy flag preserved for backward-compatible config loading.
    pub open_claude: bool,
    /// Optional AI tool ID to launch after routing (`""` = none, `"default"` = default AI tool, or specific `AiTool::id`).
    pub launch_ai_tool: String,
    pub notify: bool,
}

impl AutoRouteRule {
    /// Returns the effective AI tool selector (`None`, `Some("default")`, or `Some(tool_id)`).
    pub fn effective_ai_tool(&self) -> Option<&str> {
        let trimmed = self.launch_ai_tool.trim();
        if !trimmed.is_empty() {
            Some(trimmed)
        } else if self.open_claude {
            Some("default")
        } else {
            None
        }
    }
}

impl Default for AutoRouteRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "New Rule".to_string(),
            enabled: true,
            pattern: "*.csv,*.xlsx".to_string(),
            source_filter: String::new(),
            target_project: String::new(),
            target_subfolder: "data".to_string(),
            action: RouteAction::Move,
            open_claude: false,
            launch_ai_tool: String::new(),
            notify: true,
        }
    }
}

/// Automated Outbound watch pipeline: Mac local folder -> SharePoint/OneDrive staging -> Windows -> Server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoSyncPipeline {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Local Mac directory watched for new/modified build outputs or deliverables.
    pub local_source: String,
    /// ID of the `ServerTarget` in `AppConfig::server_targets`.
    pub target_id: String,
    /// Comma-separated file globs (e.g. `*` or `*.zip,*.jar,*.sql`).
    pub file_filter: String,
    pub watch_recursive: bool,
    pub debounce_ms: u64,
    pub last_run_ms: Option<u64>,
    pub last_status: String,
}

impl Default for AutoSyncPipeline {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Build Output Auto-Push".to_string(),
            enabled: true,
            local_source: String::new(),
            target_id: "default-staging".to_string(),
            file_filter: "*".to_string(),
            watch_recursive: false,
            debounce_ms: 2000,
            last_run_ms: None,
            last_status: "Idle".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub inbound_folders: Vec<String>,
    pub projects_root: String,
    pub outbound_folder: String,
    pub favorites: Vec<FavoritePlace>,
    pub favorites_initialized: bool,
    pub pinned: Vec<String>,
    pub terminal: TerminalApp,
    /// Legacy field kept for seamless migration into `ai_tools`.
    pub claude_command: String,
    pub ai_tools: Vec<AiTool>,
    pub default_ai_tool_id: String,
    pub recent_projects: Vec<String>,
    pub project_categories: Vec<ProjectCategory>,
    pub custom_projects: Vec<CustomProject>,
    /// Maps auto-discovered `projects_root` folder name -> `ProjectCategory::id`.
    pub project_category_map: HashMap<String, String>,
    /// Maps normalized bridge endpoint path -> friendly display label.
    pub endpoint_labels: HashMap<String, String>,
    pub custom_cloud_storages: Vec<CustomCloudStorage>,
    pub hidden_cloud_paths: Vec<String>,
    pub watch_extensions: Vec<String>,
    pub watch_recursive: bool,
    pub stability_ms: u64,
    pub conflict_policy: ConflictPolicy,
    pub sanitize_sharepoint_names: bool,
    pub notifications_enabled: bool,
    pub last_project_by_source: HashMap<String, String>,
    pub server_targets: Vec<ServerTarget>,
    pub auto_route_rules: Vec<AutoRouteRule>,
    pub auto_sync_pipelines: Vec<AutoSyncPipeline>,
    pub theme: GlassTheme,
    pub keep_in_menu_bar: bool,
    pub launch_at_login: bool,
    pub show_hidden_files: bool,
    pub setup_done: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        Self::default_for_home(&home)
    }
}

impl AppConfig {
    pub fn default_for_home(home: &std::path::Path) -> Self {
        Self {
            inbound_folders: vec![home.join("Downloads").to_string_lossy().to_string()],
            projects_root: home.join("Projects").to_string_lossy().to_string(),
            outbound_folder: String::new(),
            favorites: Vec::new(),
            favorites_initialized: false,
            pinned: Vec::new(),
            terminal: TerminalApp::Terminal,
            claude_command: "claude".to_string(),
            ai_tools: Vec::new(),
            default_ai_tool_id: String::new(),
            recent_projects: Vec::new(),
            project_categories: Vec::new(),
            custom_projects: Vec::new(),
            project_category_map: HashMap::new(),
            endpoint_labels: HashMap::new(),
            custom_cloud_storages: Vec::new(),
            hidden_cloud_paths: Vec::new(),
            watch_extensions: DEFAULT_WATCH_EXTENSIONS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            watch_recursive: true,
            stability_ms: 1500,
            conflict_policy: ConflictPolicy::Rename,
            sanitize_sharepoint_names: true,
            notifications_enabled: true,
            last_project_by_source: HashMap::new(),
            server_targets: vec![ServerTarget::default()],
            auto_route_rules: Vec::new(),
            auto_sync_pipelines: Vec::new(),
            theme: GlassTheme::default(),
            keep_in_menu_bar: true,
            launch_at_login: false,
            show_hidden_files: false,
            setup_done: false,
        }
    }

    pub fn find_target(&self, target_id: &str) -> Option<&ServerTarget> {
        self.server_targets.iter().find(|t| t.id == target_id)
    }

    pub fn find_ai_tool(&self, tool_id: &str) -> Option<&AiTool> {
        if tool_id == "default" || tool_id.is_empty() {
            return self.default_ai_tool();
        }
        self.ai_tools
            .iter()
            .find(|t| t.id == tool_id)
            .or_else(|| self.default_ai_tool())
    }

    pub fn default_ai_tool(&self) -> Option<&AiTool> {
        if !self.default_ai_tool_id.is_empty() {
            if let Some(t) = self
                .ai_tools
                .iter()
                .find(|t| t.id == self.default_ai_tool_id && t.enabled)
            {
                return Some(t);
            }
        }
        self.ai_tools
            .iter()
            .find(|t| t.enabled)
            .or_else(|| self.ai_tools.first())
    }

    pub fn record_recent_project(&mut self, project: &str) {
        let clean = project.trim();
        if clean.is_empty() {
            return;
        }
        self.recent_projects.retain(|p| p != clean);
        self.recent_projects.insert(0, clean.to_string());
        if self.recent_projects.len() > 6 {
            self.recent_projects.truncate(6);
        }
    }

    /// Resolves a project's on-disk directory: checks registered `custom_projects` first
    /// (by name or ID), falling back to `<projects_root>/<project>`.
    pub fn resolve_project_dir(&self, project: &str) -> PathBuf {
        let clean = project.trim();
        if let Some(cp) = self.custom_projects.iter().find(|p| {
            !p.path.trim().is_empty()
                && (p.name.eq_ignore_ascii_case(clean) || p.id == clean)
        }) {
            return PathBuf::from(cp.path.trim());
        }
        PathBuf::from(&self.projects_root).join(clean)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloudSyncState {
    #[default]
    None,
    Synced,
    Uploading,
    PendingUpload,
    Stalled,
    CloudOnly,
    Downloading,
    Error,
    LocalOnly,
}

impl CloudSyncState {
    pub fn is_in_flight(self) -> bool {
        matches!(self, Self::Uploading | Self::PendingUpload | Self::Stalled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ms: u64,
    pub ext: String,
    pub sharepoint_warning: Option<String>,
    #[serde(default)]
    pub cloud_sync: CloudSyncState,
    #[serde(default)]
    pub cloud_detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OneDriveKind {
    Personal,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneDriveLibrary {
    pub name: String,
    pub path: String,
    pub kind: OneDriveKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloudProvider {
    #[serde(rename = "sharepoint", alias = "share_point")]
    SharePoint,
    #[serde(rename = "onedrive", alias = "one_drive")]
    OneDrive,
    #[serde(rename = "google_drive", alias = "googledrive")]
    GoogleDrive,
    #[serde(rename = "icloud")]
    ICloud,
    Dropbox,
    Box,
    Nextcloud,
    #[default]
    Custom,
}

impl CloudProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::SharePoint => "SharePoint",
            Self::OneDrive => "OneDrive",
            Self::GoogleDrive => "Google Drive",
            Self::ICloud => "iCloud Drive",
            Self::Dropbox => "Dropbox",
            Self::Box => "Box",
            Self::Nextcloud => "Nextcloud",
            Self::Custom => "Online Storage",
        }
    }

    pub fn default_badge(self) -> &'static str {
        match self {
            Self::SharePoint => "SP",
            Self::OneDrive => "OD",
            Self::GoogleDrive => "GD",
            Self::ICloud => "IC",
            Self::Dropbox => "DB",
            Self::Box => "BX",
            Self::Nextcloud => "NC",
            Self::Custom => "CL",
        }
    }
}

/// User-defined online/cloud storage endpoint (Google Drive, NAS, WebDAV, rclone, Box, custom SharePoint, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomCloudStorage {
    pub id: String,
    pub name: String,
    pub path: String,
    pub provider: CloudProvider,
    pub badge: String,
    pub enabled: bool,
}

impl Default for CustomCloudStorage {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Custom Storage".to_string(),
            path: String::new(),
            provider: CloudProvider::Custom,
            badge: String::new(),
            enabled: true,
        }
    }
}

/// Unified cloud / online storage entry returned to the UI (combining auto-detected & user-defined storages).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudStorageItem {
    pub id: String,
    pub name: String,
    pub path: String,
    pub provider: CloudProvider,
    pub badge: String,
    pub is_custom: bool,
    pub is_shared: bool,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickPlace {
    pub name: String,
    pub path: String,
}

/// User-manageable sidebar Favorite folder (seeded from Home/Desktop/Documents/Downloads on first launch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FavoritePlace {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// User-defined Parent Category for organizing Projects in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProjectCategory {
    pub id: String,
    pub name: String,
    /// Accent color key: `cyan` | `emerald` | `amber` | `violet` | `blue` | `rose`.
    pub color: String,
}

/// A user-registered Project pointing to any folder on Mac or Cloud Storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomProject {
    pub id: String,
    pub name: String,
    pub path: String,
    /// Optional `ProjectCategory::id` (empty = uncategorized).
    pub category_id: String,
    /// Optional default subfolder for Inbound Inbox routing (e.g. `data`).
    pub default_subfolder: String,
    pub archived: bool,
}

impl Default for CustomProject {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Project".to_string(),
            path: String::new(),
            category_id: String::new(),
            default_subfolder: "data".to_string(),
            archived: false,
        }
    }
}

/// Unified Project entry returned to the UI (combining linked `custom_projects` and `projects_root` folders).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectItem {
    pub id: String,
    pub name: String,
    pub path: String,
    pub category_id: String,
    pub default_subfolder: String,
    pub is_custom: bool,
    pub archived: bool,
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    pub path: String,
    pub name: String,
    pub source: String,
    pub size: u64,
    pub mtime_ms: u64,
    pub detected_at_ms: u64,
    pub matched_rule: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteResult {
    pub from: String,
    pub to: String,
    pub project: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageResult {
    pub transfer_id: String,
    pub dest_dir: String,
    pub staged_files: Vec<String>,
    pub sanitized_renames: Vec<(String, String)>,
    pub manifest_path: Option<String>,
    pub script_path: Option<String>,
    pub target_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Inbound,
    Outbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Routed,
    Staged,
    DeployedToServer,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferRecord {
    pub id: String,
    pub direction: TransferDirection,
    pub title: String,
    pub files: Vec<String>,
    pub dest_dir: String,
    pub target_name: String,
    pub sha256_summary: String,
    pub status: TransferStatus,
    pub created_at_ms: u64,
    pub deployed_at_ms: Option<u64>,
    pub receipt_host: Option<String>,
    pub receipt_note: Option<String>,
    pub error: Option<String>,
    pub auto_triggered: bool,
    #[serde(default)]
    pub cloud_sync: CloudSyncState,
    #[serde(default)]
    pub cloud_synced_count: usize,
    #[serde(default)]
    pub cloud_total_count: usize,
    #[serde(default)]
    pub cloud_synced_at_ms: Option<u64>,
    #[serde(default)]
    pub cloud_error: Option<String>,
}

/// Written into SharePoint staging folders so Windows can verify SHA-256 checksums before pushing to server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedFileDigest {
    pub relative_name: String,
    pub original_name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacFilesManifest {
    pub schema_version: u32,
    pub transfer_id: String,
    pub created_at_iso: String,
    pub created_at_ms: u64,
    pub source_mac: String,
    pub target_id: String,
    pub target_name: String,
    pub server_host: String,
    pub server_user: String,
    pub remote_path: String,
    pub transfer_method: TransferMethod,
    pub package_mode: PackageMode,
    pub files: Vec<StagedFileDigest>,
}

/// Written back to SharePoint by the Windows PowerShell deploy script (`DEPLOY_RECEIPT.json`),
/// synced back to Mac by OneDrive, and automatically picked up by MacFiles!
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeployReceipt {
    pub transfer_id: String,
    pub status: String,
    pub deployed_at_iso: Option<String>,
    pub deployed_at_ms: Option<u64>,
    pub windows_host: Option<String>,
    pub windows_user: Option<String>,
    pub target_server: Option<String>,
    pub remote_path: Option<String>,
    pub verified_count: Option<usize>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePreview {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub is_binary: bool,
    pub truncated: bool,
    pub text: String,
    pub line_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffState {
    OnlyLeft,
    OnlyRight,
    Newer,
    Older,
    DifferentSize,
    Same,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirCompareResult {
    pub left_dir: String,
    pub right_dir: String,
    /// Map of entry name (lowercase-normalized key matched against exact name) -> diff status in left pane.
    pub left_status: HashMap<String, DiffState>,
    /// Map of entry name -> diff status in right pane.
    pub right_status: HashMap<String, DiffState>,
    pub only_left_count: usize,
    pub only_right_count: usize,
    pub newer_left_count: usize,
    pub newer_right_count: usize,
    pub different_size_count: usize,
    pub same_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferMode {
    Copy,
    Move,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaneTransferResult {
    pub transferred: Vec<String>,
    pub dest_dir: String,
    pub mode: TransferMode,
    pub sanitized_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffSyncResult {
    pub copied: Vec<String>,
    pub skipped: usize,
    pub dest_dir: String,
    pub sanitized_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchRouteResult {
    pub routed: Vec<RouteResult>,
    pub failed: Vec<(String, String)>,
    pub project: String,
    pub subfolder: String,
    pub dest_dir: String,
}


