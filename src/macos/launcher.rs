//! Native macOS launchers: Terminal / iTerm2 / Warp / Ghostty, Claude Code,
//! Finder Reveal, Default App Open, Clipboard (`pbcopy`), Native Folder Picker,
//! and macOS User Notifications.

use crate::model::TerminalApp;
use crate::paths::quote_for_shell;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Escape a string for safe embedding inside an AppleScript double-quoted string literal.
pub fn escape_applescript(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn shell_command_for(dir: &str, extra: Option<&str>) -> String {
    let cd = format!("cd {}", quote_for_shell(dir));
    match extra {
        Some(cmd) if !cmd.trim().is_empty() => format!("{cd} && {}", cmd.trim()),
        _ => cd,
    }
}

/// Build AppleScript to launch a terminal app in `dir` and optionally execute `extra`.
pub fn build_terminal_script(app: TerminalApp, shell_cmd: &str) -> String {
    let cmd = escape_applescript(shell_cmd);
    match app {
        TerminalApp::ITerm2 => [
            r#"tell application "iTerm""#,
            "  activate",
            "  set w to (create window with default profile)",
            &format!(r#"  tell current session of w to write text "{cmd}""#),
            "end tell",
        ]
        .join("\n"),
        TerminalApp::Warp => [
            r#"tell application "Warp""#,
            "  activate",
            "end tell",
            "delay 0.3",
            r#"tell application "System Events""#,
            &format!(r#"  keystroke "{cmd}""#),
            "  key code 36",
            "end tell",
        ]
        .join("\n"),
        TerminalApp::Ghostty => [
            r#"tell application "Ghostty""#,
            "  activate",
            "end tell",
            "delay 0.3",
            r#"tell application "System Events""#,
            &format!(r#"  keystroke "{cmd}""#),
            "  key code 36",
            "end tell",
        ]
        .join("\n"),
        TerminalApp::Terminal => [
            r#"tell application "Terminal""#,
            "  activate",
            &format!(r#"  do script "{cmd}""#),
            "end tell",
        ]
        .join("\n"),
    }
}

fn run_osascript(script: &str) -> Result<String, String> {
    let out = Command::new("osascript")
        .args(["-e", script])
        .output()
        .map_err(|e| format!("spawn osascript: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            "AppleScript execution failed".to_string()
        } else {
            err
        })
    }
}

pub fn open_terminal(dir: &str, app: TerminalApp) -> Result<(), String> {
    let cmd = shell_command_for(dir, None);
    let script = build_terminal_script(app, &cmd);
    run_osascript(&script).map(|_| ())
}

pub fn open_claude(dir: &str, app: TerminalApp, claude_command: &str) -> Result<(), String> {
    let extra = if claude_command.trim().is_empty() {
        "claude"
    } else {
        claude_command.trim()
    };
    let cmd = shell_command_for(dir, Some(extra));
    let script = build_terminal_script(app, &cmd);
    run_osascript(&script).map(|_| ())
}

pub fn reveal_in_finder(path: &str) -> Result<(), String> {
    let status = Command::new("open")
        .args(["-R", path])
        .status()
        .map_err(|e| format!("open -R: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Unable to reveal in Finder: {path}"))
    }
}

pub fn open_default(path: &str) -> Result<(), String> {
    let status = Command::new("open")
        .arg(path)
        .status()
        .map_err(|e| format!("open: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Unable to open: {path}"))
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut child = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("pbcopy: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("pbcopy write: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("pbcopy wait: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("pbcopy failed".to_string())
    }
}

/// Opens a native macOS folder selection dialog without blocking the main thread
/// (caller invokes on a worker thread).
pub fn choose_folder_dialog(prompt: &str, default_path: Option<&str>) -> Option<String> {
    let p = escape_applescript(prompt);
    let script = match default_path {
        Some(dp) if !dp.trim().is_empty() && Path::new(dp).is_dir() => {
            let escaped = escape_applescript(dp);
            format!(
                r#"POSIX path of (choose folder with prompt "{p}" default location (POSIX file "{escaped}"))"#
            )
        }
        _ => format!(r#"POSIX path of (choose folder with prompt "{p}")"#),
    };
    let out = run_osascript(&script).ok()?;
    let trimmed = out.trim_end_matches('/');
    if trimmed.is_empty() {
        Some("/".to_string())
    } else {
        Some(trimmed.to_string())
    }
}

/// Displays a native macOS Notification Center banner (best-effort, non-fatal).
pub fn send_notification(title: &str, message: &str) {
    let t = escape_applescript(title);
    let m = escape_applescript(message);
    let script = format!(r#"display notification "{m}" with title "{t}""#);
    std::thread::spawn(move || {
        let _ = Command::new("osascript").args(["-e", &script]).output();
    });
}
