//! Single-instance Unix domain socket guard so relaunching MacFiles wakes the existing window.

use crate::storage::APP_DATA_DIR;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

pub fn socket_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(APP_DATA_DIR)
        .join("macfiles.sock")
}

pub fn try_wake_existing(path: &PathBuf) -> bool {
    if let Ok(mut stream) = UnixStream::connect(path) {
        let _ = stream.write_all(b"SHOW");
        let _ = stream.flush();
        return true;
    }
    false
}

pub fn spawn_listener<F>(path: PathBuf, on_wake: F)
where
    F: Fn() + Send + 'static,
{
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else {
        return;
    };
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { continue };
            let mut buf = [0u8; 32];
            if let Ok(n) = stream.read(&mut buf) {
                let msg = std::str::from_utf8(&buf[..n]).unwrap_or("").trim();
                if msg == "SHOW" || msg.is_empty() {
                    on_wake();
                }
            }
        }
    });
}
