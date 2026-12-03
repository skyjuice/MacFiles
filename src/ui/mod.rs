//! Native macOS Liquid Glass Window + Menu Bar Tray + IPC Bridge for MacFiles.

use crate::controller::{AppController, ToastNotice, UiCommand, UiSnapshot};
use crate::macos::{launcher, single_instance, tray, window as mf_window};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::macos::WindowBuilderExtMacOS;
use tao::window::WindowBuilder;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};
use wry::WebViewBuilder;

const INDEX_HTML: &str = include_str!("index.html");

#[derive(Debug)]
enum UserEvent {
    Ipc(String),
    IpcReply { req_id: String, payload_json: String },
    PushState(Option<ToastNotice>),
    TrayMenu(String),
    ShowWindow,
    PeriodicReceiptCheck,
}

struct TrayHandles {
    _tray: Option<TrayIcon>,
    item_status: MenuItem,
    item_keep: CheckMenuItem,
    item_login: CheckMenuItem,
}

pub fn run(start_hidden: bool, socket_path: PathBuf) -> Result<(), String> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let wake_proxy = proxy.clone();
    single_instance::spawn_listener(socket_path, move || {
        let _ = wake_proxy.send_event(UserEvent::ShowWindow);
    });

    let notify_proxy = proxy.clone();
    let controller = AppController::new(move |toast| {
        let _ = notify_proxy.send_event(UserEvent::PushState(toast));
    });

    let initial_cfg = controller.config();

    let window = WindowBuilder::new()
        .with_title("MacFiles")
        .with_inner_size(LogicalSize::new(1360.0, 840.0))
        .with_min_inner_size(LogicalSize::new(980.0, 620.0))
        .with_visible(!start_hidden)
        .with_transparent(true)
        .with_titlebar_transparent(true)
        .with_title_hidden(true)
        .with_fullsize_content_view(true)
        .with_traffic_light_inset(LogicalPosition::new(18.0, 18.0))
        .build(&event_loop)
        .map_err(|e| format!("create window: {e}"))?;

    mf_window::install_macos_menu_bar("MacFiles");

    let initial_snap = controller.snapshot();
    let initial_json = serde_json::to_string(&initial_snap)
        .unwrap_or_else(|_| "null".to_string())
        .replace("</", "<\\/");
    let html = INDEX_HTML.replace("/*__MACFILES_INITIAL_STATE__*/null", &initial_json);

    let ipc_proxy = proxy.clone();
    let webview = WebViewBuilder::new()
        .with_transparent(true)
        .with_html(html)
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().to_string()));
        })
        .build(&window)
        .map_err(|e| format!("create webview: {e}"))?;

    mf_window::install_glass_backdrop(
        &window,
        initial_cfg.theme.surface,
        initial_cfg.theme.appearance,
    );
    mf_window::set_dock_badge(initial_snap.pending_count);

    let tray_handles = build_menu_bar_tray(&proxy);

    // Lightweight periodic safety sweep every 15s (catches OneDrive CloudStorage changes
    // that FSEvents occasionally coalesces or misses on virtual FileProvider volumes).
    let poll_proxy = proxy.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(15));
        let _ = poll_proxy.send_event(UserEvent::PeriodicReceiptCheck);
    });

    // Fast 2s live upload monitor: only hits macOS FileProvider when outbound transfers are in flight.
    let cloud_ctrl = Arc::clone(&controller);
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if cloud_ctrl.has_in_flight_cloud_sync() {
            cloud_ctrl.refresh_cloud_sync(false, false);
        }
    });

    let window_visible = Arc::new(AtomicBool::new(!start_hidden));
    let ctrl_loop = Arc::clone(&controller);
    let visible_loop = Arc::clone(&window_visible);
    let reply_proxy = proxy.clone();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::NewEvents(StartCause::Init) => {
                let snap = ctrl_loop.snapshot();
                sync_tray(&tray_handles, &snap);
                mf_window::set_dock_badge(snap.pending_count);
                push_state(&webview, &snap);
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if ctrl_loop.config().keep_in_menu_bar {
                    window.set_visible(false);
                    visible_loop.store(false, Ordering::Relaxed);
                } else {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                mf_window::sync_backdrop_frame(&window);
            }
            Event::UserEvent(UserEvent::ShowWindow) => {
                mf_window::show_and_activate(&window);
                visible_loop.store(true, Ordering::Relaxed);
                ctrl_loop.scan_inbox_and_auto_route(false);
                ctrl_loop.scan_receipts(false);
                let c = Arc::clone(&ctrl_loop);
                std::thread::spawn(move || {
                    c.refresh_cloud_sync(true, false);
                });
            }
            Event::UserEvent(UserEvent::PeriodicReceiptCheck) => {
                ctrl_loop.scan_inbox_and_auto_route(false);
                ctrl_loop.scan_receipts(false);
                let c = Arc::clone(&ctrl_loop);
                std::thread::spawn(move || {
                    c.refresh_cloud_sync(true, false);
                });
            }
            Event::UserEvent(UserEvent::PushState(toast)) => {
                let snap = ctrl_loop.snapshot();
                mf_window::apply_window_appearance(
                    &window,
                    snap.config.theme.surface,
                    snap.config.theme.appearance,
                );
                sync_tray(&tray_handles, &snap);
                mf_window::set_dock_badge(snap.pending_count);
                push_state(&webview, &snap);
                if let Some(t) = toast {
                    push_toast(&webview, &t);
                }
            }
            Event::UserEvent(UserEvent::IpcReply {
                req_id,
                payload_json,
            }) => {
                let js = format!(
                    "window.__macfilesOnReply && window.__macfilesOnReply({:?}, {payload_json});",
                    req_id
                );
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(UserEvent::TrayMenu(id)) => match id.as_str() {
                "open_window" => {
                    mf_window::show_and_activate(&window);
                    visible_loop.store(true, Ordering::Relaxed);
                    ctrl_loop.scan_inbox_and_auto_route(false);
                }
                "scan_inbox" => {
                    ctrl_loop.scan_inbox_and_auto_route(true);
                    ctrl_loop.scan_receipts(false);
                }
                "sync_all" => {
                    ctrl_loop.run_all_pipelines();
                }
                "open_outbound" => {
                    let out = ctrl_loop.config().outbound_folder;
                    if !out.trim().is_empty() {
                        let _ = launcher::reveal_in_finder(&out);
                    } else {
                        mf_window::show_and_activate(&window);
                    }
                }
                "keep_menubar" => {
                    let cur = ctrl_loop.config().keep_in_menu_bar;
                    ctrl_loop.set_keep_in_menu_bar(!cur);
                }
                "launch_login" => {
                    let cur = ctrl_loop.config().launch_at_login;
                    ctrl_loop.set_login_item(!cur);
                }
                "quit" => {
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Ipc(raw)) => match serde_json::from_str::<UiCommand>(&raw) {
                Ok(cmd) => {
                    handle_command(&ctrl_loop, &window, &webview, &reply_proxy, cmd);
                }
                Err(err) => {
                    eprintln!("MacFiles IPC parse error: {err} | raw={raw}");
                }
            },
            _ => {}
        }
    });
}

fn send_reply(proxy: &EventLoopProxy<UserEvent>, req_id: String, value: serde_json::Value) {
    let payload_json = value.to_string();
    let _ = proxy.send_event(UserEvent::IpcReply {
        req_id,
        payload_json,
    });
}

fn handle_command(
    ctrl: &Arc<AppController>,
    window: &tao::window::Window,
    webview: &wry::WebView,
    proxy: &EventLoopProxy<UserEvent>,
    cmd: UiCommand,
) {
    match cmd {
        UiCommand::Ready => {
            let snap = ctrl.snapshot();
            mf_window::apply_window_appearance(
                window,
                snap.config.theme.surface,
                snap.config.theme.appearance,
            );
            push_state(webview, &snap);
        }
        UiCommand::WindowDrag => {
            let _ = window.drag_window();
        }
        UiCommand::RefreshAll => {
            ctrl.scan_inbox_and_auto_route(false);
            ctrl.scan_receipts(false);
            let c = Arc::clone(ctrl);
            std::thread::spawn(move || {
                c.refresh_cloud_sync(true, false);
            });
            let snap = ctrl.snapshot();
            push_state(webview, &snap);
        }
        UiCommand::ListDir {
            req_id,
            path,
            show_hidden,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.list_directory(&path, show_hidden) {
                    Ok(entries) => json!({ "ok": true, "data": entries }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::ResolvePath { req_id, input } => {
            let payload = match ctrl.resolve_user_path(&input) {
                Ok((path, is_dir)) => json!({ "ok": true, "data": { "path": path, "is_dir": is_dir } }),
                Err(e) => json!({ "ok": false, "error": e }),
            };
            send_reply(proxy, req_id, payload);
        }
        UiCommand::PreviewFile { req_id, path } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.preview_path(&path) {
                    Ok(prev) => json!({ "ok": true, "data": prev }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::ComputeSha256 { req_id, path } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.sha256_path(&path) {
                    Ok(hash) => json!({ "ok": true, "data": hash }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::CreateFolder {
            req_id,
            parent,
            name,
        } => {
            let payload = match ctrl.create_folder(&parent, &name) {
                Ok(p) => json!({ "ok": true, "data": p }),
                Err(e) => json!({ "ok": false, "error": e }),
            };
            send_reply(proxy, req_id, payload);
        }
        UiCommand::RenameEntry {
            req_id,
            path,
            new_name,
        } => {
            let payload = match ctrl.rename_path(&path, &new_name) {
                Ok(p) => json!({ "ok": true, "data": p }),
                Err(e) => json!({ "ok": false, "error": e }),
            };
            send_reply(proxy, req_id, payload);
        }
        UiCommand::TrashEntries { req_id, paths } => {
            let payload = match ctrl.trash_paths(&paths) {
                Ok(n) => json!({ "ok": true, "data": n }),
                Err(e) => json!({ "ok": false, "error": e }),
            };
            send_reply(proxy, req_id, payload);
        }
        UiCommand::CompareDirs {
            req_id,
            left_dir,
            right_dir,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.compare_directories(&left_dir, &right_dir) {
                    Ok(res) => json!({ "ok": true, "data": res }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::TransferEntries {
            req_id,
            sources,
            dest_dir,
            mode,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.transfer_pane_entries(&sources, &dest_dir, mode) {
                    Ok(res) => json!({ "ok": true, "data": res }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::SyncDiff {
            req_id,
            src_dir,
            dest_dir,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.sync_pane_diff(&src_dir, &dest_dir) {
                    Ok(res) => json!({ "ok": true, "data": res }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::CopyText { text } => {
            if let Err(e) = launcher::copy_to_clipboard(&text) {
                push_toast(
                    webview,
                    &ToastNotice {
                        kind: "error".to_string(),
                        text: e,
                    },
                );
            }
        }
        UiCommand::OpenTerminal { dir } => {
            let term = ctrl.config().terminal;
            if let Err(e) = launcher::open_terminal(&dir, term) {
                push_toast(
                    webview,
                    &ToastNotice {
                        kind: "error".to_string(),
                        text: e,
                    },
                );
            }
        }
        UiCommand::OpenClaude { dir } => {
            if let Err(e) = ctrl.launch_ai_tool(&dir, None) {
                push_toast(
                    webview,
                    &ToastNotice {
                        kind: "error".to_string(),
                        text: e,
                    },
                );
            }
        }
        UiCommand::LaunchAiTool { dir, tool_id } => {
            match ctrl.launch_ai_tool(&dir, tool_id.as_deref()) {
                Ok(name) => push_toast(
                    webview,
                    &ToastNotice {
                        kind: "info".to_string(),
                        text: format!("Opened in {name}"),
                    },
                ),
                Err(e) => push_toast(
                    webview,
                    &ToastNotice {
                        kind: "error".to_string(),
                        text: e,
                    },
                ),
            }
        }
        UiCommand::SetDefaultAiTool { tool_id } => ctrl.set_default_ai_tool(&tool_id),
        UiCommand::DetectAiTools { req_id } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let (tools, installed) = c.detect_ai_tools();
                send_reply(
                    &p,
                    req_id,
                    json!({ "ok": true, "data": { "tools": tools, "installed": installed } }),
                );
            });
        }
        UiCommand::RevealInFinder { path } => {
            if let Err(e) = launcher::reveal_in_finder(&path) {
                push_toast(
                    webview,
                    &ToastNotice {
                        kind: "error".to_string(),
                        text: e,
                    },
                );
            }
        }
        UiCommand::OpenDefault { path } => {
            if let Err(e) = launcher::open_default(&path) {
                push_toast(
                    webview,
                    &ToastNotice {
                        kind: "error".to_string(),
                        text: e,
                    },
                );
            }
        }
        UiCommand::ChooseFolder {
            req_id,
            prompt,
            default_path,
        } => {
            // Run native macOS folder picker on worker thread so the UI never freezes.
            let p = proxy.clone();
            std::thread::spawn(move || {
                let picked = launcher::choose_folder_dialog(&prompt, default_path.as_deref());
                send_reply(&p, req_id, json!({ "ok": true, "data": picked }));
            });
        }
        UiCommand::TogglePin { path } => ctrl.toggle_pin(&path),
        UiCommand::ScanInboxNow => {
            ctrl.scan_inbox_and_auto_route(true);
            ctrl.scan_receipts(false);
        }
        UiCommand::RouteInbox {
            req_id,
            path,
            project,
            subfolder,
            open_claude,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.route_inbox(&path, &project, subfolder.as_deref(), open_claude) {
                    Ok(res) => json!({ "ok": true, "data": res }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::RouteInboxBatch {
            req_id,
            paths,
            project,
            subfolder,
            action,
            launch_ai_tool_id,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.route_inbox_batch(
                    &paths,
                    &project,
                    subfolder.as_deref(),
                    action.unwrap_or(crate::model::RouteAction::Move),
                    launch_ai_tool_id.as_deref(),
                ) {
                    Ok(res) => json!({ "ok": true, "data": res }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::DismissInbox { path } => ctrl.dismiss_inbox(&path),
        UiCommand::DismissInboxBatch { paths } => ctrl.dismiss_inbox_batch(&paths),
        UiCommand::CreateRuleFromInbox {
            name,
            pattern,
            target_project,
            target_subfolder,
            action,
            launch_ai_tool,
        } => ctrl.create_rule_from_inbox(
            name,
            pattern,
            target_project,
            target_subfolder,
            action,
            launch_ai_tool,
        ),
        UiCommand::AddCustomCloudStorage {
            name,
            path,
            provider,
            badge,
        } => ctrl.add_custom_cloud_storage(name, path, provider, badge),
        UiCommand::UpdateCustomCloudStorage {
            id,
            name,
            path,
            provider,
            badge,
        } => ctrl.update_custom_cloud_storage(id, name, path, provider, badge),
        UiCommand::RemoveCustomCloudStorage { id } => ctrl.remove_custom_cloud_storage(&id),
        UiCommand::HideCloudStorage { path } => ctrl.hide_cloud_storage(&path),
        UiCommand::UnhideAllCloudStorages => ctrl.unhide_all_cloud_storages(),
        UiCommand::SetOutboundFolder { path } => ctrl.set_outbound_folder(&path),
        UiCommand::ClearOutboundFolder => ctrl.clear_outbound_folder(),
        UiCommand::ToggleInboundFolder { path, watch } => ctrl.toggle_inbound_folder(&path, watch),
        UiCommand::SetEndpointLabel { path, label } => ctrl.set_endpoint_label(&path, label),
        UiCommand::AddProjectCategory { name, color } => ctrl.add_project_category(name, color),
        UiCommand::UpdateProjectCategory { id, name, color } => {
            ctrl.update_project_category(&id, name, color)
        }
        UiCommand::RemoveProjectCategory { id } => ctrl.remove_project_category(&id),
        UiCommand::MoveProjectCategory { id, delta } => ctrl.move_project_category(&id, delta),
        UiCommand::AddCustomProject {
            name,
            path,
            category_id,
            default_subfolder,
        } => ctrl.add_custom_project(name, path, category_id, default_subfolder),
        UiCommand::UpdateCustomProject {
            id,
            name,
            path,
            category_id,
            default_subfolder,
        } => ctrl.update_custom_project(&id, name, path, category_id, default_subfolder),
        UiCommand::RemoveCustomProject { id } => ctrl.remove_custom_project(&id),
        UiCommand::ToggleCustomProjectArchive { id, archived } => {
            ctrl.toggle_custom_project_archive(&id, archived)
        }
        UiCommand::CreateRootProject { name, category_id } => {
            ctrl.create_root_project(name, category_id)
        }
        UiCommand::SetProjectCategory {
            project_id,
            is_custom,
            project_name,
            category_id,
        } => ctrl.set_project_category(&project_id, is_custom, &project_name, &category_id),
        UiCommand::AddFavorite { name, path } => ctrl.add_favorite(name, path),
        UiCommand::RenameFavorite { id, name } => ctrl.rename_favorite(&id, name),
        UiCommand::RemoveFavorite { id } => ctrl.remove_favorite(&id),
        UiCommand::MoveFavorite { id, delta } => ctrl.move_favorite(&id, delta),
        UiCommand::ResetFavorites => ctrl.reset_favorites(),
        UiCommand::MovePinned { path, delta } => ctrl.move_pinned(&path, delta),
        UiCommand::ArchiveProject { name } => ctrl.archive_project(&name),
        UiCommand::UnarchiveProject { name } => ctrl.unarchive_project(&name),
        UiCommand::RenameProject { name, new_name } => ctrl.rename_project(&name, &new_name),
        UiCommand::TrashProject { name, archived } => ctrl.trash_project(&name, archived),
        UiCommand::StageToSharepoint {
            req_id,
            paths,
            target_id,
            custom_subfolder,
            package_mode,
        } => {
            let c = Arc::clone(ctrl);
            let p = proxy.clone();
            std::thread::spawn(move || {
                let payload = match c.stage_files(
                    &paths,
                    target_id.as_deref(),
                    custom_subfolder.as_deref(),
                    package_mode,
                ) {
                    Ok(res) => json!({ "ok": true, "data": res }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                send_reply(&p, req_id, payload);
            });
        }
        UiCommand::RunPipelineNow { pipeline_id } => {
            let c = Arc::clone(ctrl);
            std::thread::spawn(move || c.run_pipeline(&pipeline_id, false));
        }
        UiCommand::RunAllPipelines => {
            let c = Arc::clone(ctrl);
            std::thread::spawn(move || c.run_all_pipelines());
        }
        UiCommand::TogglePipeline {
            pipeline_id,
            enabled,
        } => ctrl.toggle_pipeline(&pipeline_id, enabled),
        UiCommand::ToggleRule { rule_id, enabled } => ctrl.toggle_rule(&rule_id, enabled),
        UiCommand::ScanReceiptsNow => {
            ctrl.scan_receipts(true);
            let c = Arc::clone(ctrl);
            std::thread::spawn(move || {
                c.refresh_cloud_sync(true, false);
            });
        }
        UiCommand::RefreshCloudSync => {
            let c = Arc::clone(ctrl);
            std::thread::spawn(move || {
                c.refresh_cloud_sync(true, true);
            });
        }
        UiCommand::ClearHistory => ctrl.clear_history(),
        UiCommand::SaveSettings { patch } => ctrl.save_settings(patch),
        UiCommand::SetAppearance { value } => ctrl.set_appearance(value),
        UiCommand::SetSurface { value } => ctrl.set_surface(value),
        UiCommand::SetOpacity { value } => ctrl.set_opacity(value),
        UiCommand::SetShowHidden { value } => ctrl.set_show_hidden(value),
        UiCommand::SetKeepInMenuBar { value } => ctrl.set_keep_in_menu_bar(value),
        UiCommand::SetLoginItem { value } => ctrl.set_login_item(value),
    }
}

fn push_state(webview: &wry::WebView, snap: &UiSnapshot) {
    if let Ok(json) = serde_json::to_string(snap) {
        let js = format!("window.__macfilesOnState && window.__macfilesOnState({json});");
        let _ = webview.evaluate_script(&js);
    }
}

fn push_toast(webview: &wry::WebView, toast: &ToastNotice) {
    if let Ok(json) = serde_json::to_string(toast) {
        let js = format!("window.__macfilesOnToast && window.__macfilesOnToast({json});");
        let _ = webview.evaluate_script(&js);
    }
}

fn build_menu_bar_tray(proxy: &EventLoopProxy<UserEvent>) -> TrayHandles {
    let menu = Menu::new();
    let item_status = MenuItem::with_id("status", "MacFiles · Bridge Ready", false, None);
    let item_open = MenuItem::with_id("open_window", "Open MacFiles", true, None);
    let item_scan = MenuItem::with_id("scan_inbox", "Scan Inbox & Receipts Now", true, None);
    let item_sync = MenuItem::with_id("sync_all", "Run All Auto-Sync Pipelines", true, None);
    let item_out = MenuItem::with_id("open_outbound", "Reveal Cloud Outbound Folder", true, None);
    let item_keep = CheckMenuItem::with_id("keep_menubar", "Keep in Menu Bar", true, true, None);
    let item_login = CheckMenuItem::with_id("launch_login", "Launch at Login", true, false, None);
    let item_quit = MenuItem::with_id("quit", "Quit MacFiles", true, None);

    let _ = menu.append(&item_status);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_open);
    let _ = menu.append(&item_scan);
    let _ = menu.append(&item_sync);
    let _ = menu.append(&item_out);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_keep);
    let _ = menu.append(&item_login);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_quit);

    let tray_icon = tray::render_macfiles_tray_icon().ok().and_then(|icon| {
        TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("MacFiles — Online Storage & Airtight Bridge")
            .with_icon(icon)
            .with_icon_as_template(true)
            .build()
            .ok()
    });

    let menu_proxy = proxy.clone();
    std::thread::spawn(move || {
        let rx = MenuEvent::receiver();
        while let Ok(ev) = rx.recv() {
            let _ = menu_proxy.send_event(UserEvent::TrayMenu(ev.id.0));
        }
    });

    TrayHandles {
        _tray: tray_icon,
        item_status,
        item_keep,
        item_login,
    }
}

fn sync_tray(handles: &TrayHandles, snap: &UiSnapshot) {
    let status = if snap.syncing_count > 0 {
        format!(
            "MacFiles · Syncing {} transfer{} to cloud…",
            snap.syncing_count,
            if snap.syncing_count == 1 { "" } else { "s" }
        )
    } else if snap.pending_count > 0 {
        format!(
            "MacFiles · {} pending in Inbox · {} pipelines",
            snap.pending_count, snap.active_pipelines_count
        )
    } else {
        format!(
            "MacFiles · Bridge Idle · {} pipelines",
            snap.active_pipelines_count
        )
    };
    handles.item_status.set_text(status);
    handles.item_keep.set_checked(snap.config.keep_in_menu_bar);
    handles.item_login.set_checked(snap.config.launch_at_login);
}
