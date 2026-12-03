//! Real-time macOS FSEvents watcher with write-stability settling for OneDrive/SharePoint
//! inbound folders, local auto-sync pipeline folders, and Windows `DEPLOY_RECEIPT.json` receipts.

use crate::model::AppConfig;
use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum WatchSignal {
    InboundChanged,
    OutboundReceiptChanged,
    PipelineChanged(String),
}

enum ControlMsg {
    Reload(AppConfig),
    Stop,
}

pub struct BridgeWatcher {
    tx: Sender<ControlMsg>,
}

impl BridgeWatcher {
    pub fn start<F>(initial_config: AppConfig, on_signal: F) -> Self
    where
        F: Fn(WatchSignal) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel::<ControlMsg>();
        let callback = Arc::new(on_signal);

        std::thread::spawn(move || {
            run_watcher_loop(initial_config, rx, callback);
        });

        Self { tx }
    }

    pub fn reload(&self, config: AppConfig) {
        let _ = self.tx.send(ControlMsg::Reload(config));
    }
}

impl Drop for BridgeWatcher {
    fn drop(&mut self) {
        let _ = self.tx.send(ControlMsg::Stop);
    }
}

struct ActiveWatches {
    _watcher: Option<RecommendedWatcher>,
    inbound_roots: Vec<PathBuf>,
    outbound_root: Option<PathBuf>,
    pipelines: Vec<(String, PathBuf)>,
    stability_ms: u64,
}

fn setup_watcher(
    config: &AppConfig,
    ev_tx: Sender<PathBuf>,
) -> ActiveWatches {
    let mut inbound_roots = Vec::new();
    for f in &config.inbound_folders {
        let p = PathBuf::from(f);
        if p.is_dir() {
            inbound_roots.push(p);
        }
    }

    let outbound_root = if !config.outbound_folder.trim().is_empty() {
        let p = PathBuf::from(&config.outbound_folder);
        if p.is_dir() {
            Some(p)
        } else {
            None
        }
    } else {
        None
    };

    let mut pipelines = Vec::new();
    for pipe in &config.auto_sync_pipelines {
        if pipe.enabled && !pipe.local_source.trim().is_empty() {
            let p = PathBuf::from(&pipe.local_source);
            if p.is_dir() {
                pipelines.push((pipe.id.clone(), p));
            }
        }
    }

    let watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                match event.kind {
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {
                        for p in event.paths {
                            let _ = ev_tx.send(p);
                        }
                    }
                    _ => {}
                }
            }
        },
        NotifyConfig::default(),
    )
    .ok();

    let mut active = ActiveWatches {
        _watcher: watcher,
        inbound_roots,
        outbound_root,
        pipelines,
        stability_ms: config.stability_ms.clamp(400, 15_000),
    };

    if let Some(w) = active._watcher.as_mut() {
        let mut watched_dirs = HashSet::new();
        let inbound_mode = if config.watch_recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        for root in &active.inbound_roots {
            if watched_dirs.insert(root.clone()) {
                let _ = w.watch(root, inbound_mode);
            }
        }
        if let Some(out) = &active.outbound_root {
            if watched_dirs.insert(out.clone()) {
                let _ = w.watch(out, RecursiveMode::Recursive);
            }
        }
        for (_, pdir) in &active.pipelines {
            if watched_dirs.insert(pdir.clone()) {
                let _ = w.watch(pdir, RecursiveMode::Recursive);
            }
        }
    }

    active
}

fn run_watcher_loop<F>(
    initial_config: AppConfig,
    ctrl_rx: mpsc::Receiver<ControlMsg>,
    on_signal: Arc<F>,
) where
    F: Fn(WatchSignal) + Send + Sync + 'static,
{
    let (ev_tx, ev_rx) = mpsc::channel::<PathBuf>();
    let active = Arc::new(Mutex::new(setup_watcher(&initial_config, ev_tx.clone())));

    let mut pending_inbound: Option<Instant> = None;
    let mut pending_receipt: Option<Instant> = None;
    let mut pending_pipelines: std::collections::HashMap<String, Instant> =
        std::collections::HashMap::new();

    loop {
        // Check control commands non-blocking first.
        while let Ok(msg) = ctrl_rx.try_recv() {
            match msg {
                ControlMsg::Reload(cfg) => {
                    let next = setup_watcher(&cfg, ev_tx.clone());
                    if let Ok(mut guard) = active.lock() {
                        *guard = next;
                    }
                    pending_inbound = Some(Instant::now());
                    pending_receipt = Some(Instant::now());
                }
                ControlMsg::Stop => return,
            }
        }

        // Drain filesystem events with short timeout so debounce timers fire smoothly.
        match ev_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(path) => {
                classify_event(
                    &path,
                    &active,
                    &mut pending_inbound,
                    &mut pending_receipt,
                    &mut pending_pipelines,
                );
                while let Ok(more) = ev_rx.try_recv() {
                    classify_event(
                        &more,
                        &active,
                        &mut pending_inbound,
                        &mut pending_receipt,
                        &mut pending_pipelines,
                    );
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        let settle = active
            .lock()
            .map(|a| Duration::from_millis(a.stability_ms))
            .unwrap_or_else(|_| Duration::from_millis(1500));
        let now = Instant::now();

        if let Some(t) = pending_inbound {
            if now.duration_since(t) >= settle {
                pending_inbound = None;
                on_signal(WatchSignal::InboundChanged);
            }
        }

        if let Some(t) = pending_receipt {
            if now.duration_since(t) >= Duration::from_millis(700) {
                pending_receipt = None;
                on_signal(WatchSignal::OutboundReceiptChanged);
            }
        }

        let ready_pipes: Vec<String> = pending_pipelines
            .iter()
            .filter_map(|(id, t)| {
                if now.duration_since(*t) >= settle {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();

        for id in ready_pipes {
            pending_pipelines.remove(&id);
            on_signal(WatchSignal::PipelineChanged(id));
        }
    }
}

fn classify_event(
    path: &PathBuf,
    active: &Arc<Mutex<ActiveWatches>>,
    pending_inbound: &mut Option<Instant>,
    pending_receipt: &mut Option<Instant>,
    pending_pipelines: &mut std::collections::HashMap<String, Instant>,
) {
    let Ok(guard) = active.lock() else { return };
    let now = Instant::now();

    if let Some(out) = &guard.outbound_root {
        if path.starts_with(out) {
            if path
                .file_name()
                .map(|n| n.to_string_lossy() == crate::bridge::RECEIPT_FILENAME)
                .unwrap_or(false)
            {
                *pending_receipt = Some(now);
            }
            // Never treat outbound changes as inbound!
            return;
        }
    }

    for root in &guard.inbound_roots {
        if path.starts_with(root) {
            *pending_inbound = Some(now);
        }
    }

    for (id, pdir) in &guard.pipelines {
        if path.starts_with(pdir) {
            pending_pipelines.insert(id.clone(), now);
        }
    }
}
