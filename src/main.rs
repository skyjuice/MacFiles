//! MacFiles entry point with CLI automation flags (`--probe`, `--scan`, `--sync-all`,
//! `--stage <path> [--target <id-or-name>]`, `--enable-autostart`, `--background`).

use macfiles::bridge::{
    make_outbound_record, run_auto_sync_pipeline, scan_deploy_receipts, scan_inbound_folders,
    stage_to_sharepoint, InboxLedger, TransferHistory,
};
use macfiles::macos::{autostart, single_instance};
use macfiles::model::AppConfig;
use macfiles::paths::detect_cloud_storages;
use macfiles::storage::JsonStore;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--enable-autostart") {
        match autostart::set_enabled(true) {
            Ok(()) => {
                println!("MacFiles Launch at Login enabled.");
                return;
            }
            Err(err) => {
                eprintln!("Failed to enable Launch at Login: {err}");
                std::process::exit(1);
            }
        }
    }

    if args.iter().any(|a| a == "--probe") {
        run_probe();
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--cloud-status") {
        let Some(target_path) = args.get(pos + 1) else {
            eprintln!("Usage: macfiles --cloud-status <file-or-folder>");
            std::process::exit(1);
        };
        run_cloud_status(target_path);
        return;
    }

    if args.iter().any(|a| a == "--scan") {
        run_cli_scan();
        return;
    }

    if args.iter().any(|a| a == "--sync-all") {
        run_cli_sync_all();
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--stage") {
        let Some(src) = args.get(pos + 1) else {
            eprintln!("Usage: macfiles --stage <file-or-folder> [--target <target-id-or-name>]");
            std::process::exit(1);
        };
        let target = args
            .iter()
            .position(|a| a == "--target")
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_str());
        run_cli_stage(src, target);
        return;
    }

    let start_hidden = args.iter().any(|a| a == "--background" || a == "--hidden");
    let sock = single_instance::socket_path();

    // If another MacFiles instance is already running, wake it and exit cleanly.
    if single_instance::try_wake_existing(&sock) {
        return;
    }

    if let Err(err) = macfiles::ui::run(start_hidden, sock) {
        eprintln!("MacFiles error: {err}");
        std::process::exit(1);
    }
}

fn load_config() -> AppConfig {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let store = JsonStore::<AppConfig>::for_app("config.json");
    if store.path().exists() {
        store.load()
    } else {
        AppConfig::default_for_home(&home)
    }
}

fn run_probe() {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let cfg = load_config();
    let storages = detect_cloud_storages(
        &home,
        &cfg.custom_cloud_storages,
        &cfg.hidden_cloud_paths,
    );
    println!("MacFiles v{} Probe", env!("CARGO_PKG_VERSION"));
    println!("  Home:           {}", home.display());
    println!("  Projects root:  {}", cfg.projects_root);
    println!(
        "  Outbound dir:   {}",
        if cfg.outbound_folder.is_empty() {
            "(not configured)"
        } else {
            &cfg.outbound_folder
        }
    );
    if !cfg.outbound_folder.is_empty() {
        let (state, detail) =
            macfiles::macos::cloud_sync::inspect_path(std::path::Path::new(&cfg.outbound_folder));
        println!(
            "  Outbound sync:  {:?}{}",
            state,
            detail.map(|d| format!(" ({d})")).unwrap_or_default()
        );
    }
    println!("  Inbound dirs:   {}", cfg.inbound_folders.len());
    for d in &cfg.inbound_folders {
        println!("    - {d}");
    }
    println!("  Online / Cloud storages detected: {}", storages.len());
    for st in storages {
        let kind_lbl = if st.is_custom { "custom" } else { "auto" };
        println!(
            "    - [{} · {}] {} -> {}",
            st.badge, kind_lbl, st.name, st.path
        );
    }
    println!("  Server targets:      {}", cfg.server_targets.len());
    println!("  Auto-route rules:    {}", cfg.auto_route_rules.len());
    println!("  Auto-sync pipelines: {}", cfg.auto_sync_pipelines.len());
    let tools = if cfg.ai_tools.is_empty() {
        macfiles::macos::launcher::default_ai_tools(&cfg.claude_command)
    } else {
        cfg.ai_tools.clone()
    };
    let installed_map = macfiles::macos::launcher::ai_tools_install_map(&tools);
    println!("  AI tools configured: {}", tools.len());
    for t in &tools {
        let inst = if *installed_map.get(&t.id).unwrap_or(&false) {
            "installed"
        } else {
            "not found"
        };
        let en = if t.enabled { "enabled" } else { "disabled" };
        println!("    - {} ({:?}: {}) [{en}, {inst}]", t.name, t.kind, t.command);
    }
}

fn run_cloud_status(target_path: &str) {
    let p = std::path::Path::new(target_path);
    let raw = macfiles::macos::cloud_sync::query_raw_cloud_status(p);
    let (state, detail) = macfiles::macos::cloud_sync::classify_item_status(&raw);
    println!("Path:           {}", p.display());
    println!("  State:        {:?}", state);
    if let Some(d) = detail {
        println!("  Detail:       {d}");
    }
    println!(
        "  Ubiquitous:   {} | Uploaded: {:?} | Uploading: {} | CloudOnly: {}",
        raw.is_ubiquitous, raw.is_uploaded, raw.is_uploading, raw.is_cloud_only
    );
    if p.is_dir() {
        let now = macfiles::bridge::now_ms();
        if let Some(sum) = macfiles::macos::cloud_sync::inspect_transfer_sync(
            &[target_path.to_string()],
            target_path,
            now,
            now,
        ) {
            println!(
                "  Folder tree:  {:?} ({}/{} synced)",
                sum.state, sum.synced_count, sum.total_count
            );
        }
    }
}

fn run_cli_scan() {
    let cfg = load_config();
    let ledger_store = JsonStore::<InboxLedger>::for_app("ledger.json");
    let history_store = JsonStore::<TransferHistory>::for_app("history.json");
    let mut ledger = ledger_store.load();
    let mut history = history_store.load();

    let found = scan_inbound_folders(&cfg, &mut ledger);
    let receipts = scan_deploy_receipts(&cfg.outbound_folder, &mut history);
    let _ = ledger_store.save(&ledger);
    let _ = history_store.save(&history);

    println!(
        "Scan complete: {} new inbound file(s), {} total pending, {} new Windows deploy receipt(s).",
        found.len(),
        ledger.pending.len(),
        receipts.len()
    );
}

fn run_cli_sync_all() {
    let cfg = load_config();
    let ledger_store = JsonStore::<InboxLedger>::for_app("ledger.json");
    let history_store = JsonStore::<TransferHistory>::for_app("history.json");
    let mut ledger = ledger_store.load();
    let mut history = history_store.load();

    let mut staged_any = 0usize;
    for pipe in cfg.auto_sync_pipelines.iter().filter(|p| p.enabled) {
        match run_auto_sync_pipeline(pipe, &cfg, &mut ledger) {
            Ok(Some(res)) => {
                println!(
                    "[OK] {} -> {} ({} file(s)) [{}]",
                    pipe.name,
                    res.dest_dir,
                    res.staged_files.len(),
                    res.transfer_id
                );
                history.push(make_outbound_record(&res, true));
                staged_any += 1;
            }
            Ok(None) => println!("[SKIP] {} (up to date)", pipe.name),
            Err(err) => eprintln!("[ERR] {}: {err}", pipe.name),
        }
    }
    let _ = ledger_store.save(&ledger);
    let _ = history_store.save(&history);
    println!("Auto-Sync complete: {staged_any} pipeline(s) pushed changes.");
}

fn run_cli_stage(src: &str, target_filter: Option<&str>) {
    let cfg = load_config();
    let target = target_filter
        .and_then(|q| {
            cfg.server_targets
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(q) || t.name.eq_ignore_ascii_case(q))
        })
        .or_else(|| cfg.server_targets.first())
        .cloned()
        .unwrap_or_default();

    let history_store = JsonStore::<TransferHistory>::for_app("history.json");
    let mut history = history_store.load();

    match stage_to_sharepoint(&[PathBuf::from(src)], &target, &cfg, None) {
        Ok(res) => {
            history.push(make_outbound_record(&res, false));
            let _ = history_store.save(&history);
            println!("Staged {} item(s) -> {}", res.staged_files.len(), res.dest_dir);
            println!("Transfer ID: {}", res.transfer_id);
            if let Some(m) = res.manifest_path {
                println!("Manifest:    {m}");
            }
            if let Some(s) = res.script_path {
                println!("Win Script:  {s}");
            }
        }
        Err(err) => {
            eprintln!("Stage failed: {err}");
            std::process::exit(1);
        }
    }
}
