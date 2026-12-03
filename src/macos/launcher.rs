//! Native macOS launchers: Terminal / iTerm2 / Warp / Ghostty, configurable AI CLI & App tools
//! (Antigravity, Claude Code, Codex, OpenCode, Hermes, Cursor, VS Code, etc.),
//! Finder Reveal, Default App Open, Clipboard (`pbcopy`), Native Folder Picker,
//! and macOS User Notifications.

use crate::model::{AiTool, AiToolKind, TerminalApp};
use crate::paths::quote_for_shell;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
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

/// Builds the POSIX shell command for launching an AI CLI tool in `dir`.
/// If `command` contains `{dir}`, substitutes shell-quoted `dir`; otherwise runs `cd '<dir>' && <command>`.
pub fn build_ai_cli_command(dir: &str, command: &str) -> String {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return shell_command_for(dir, None);
    }
    if trimmed.contains("{dir}") {
        trimmed.replace("{dir}", &quote_for_shell(dir))
    } else {
        shell_command_for(dir, Some(trimmed))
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

/// Launches any configured AI tool (either a Terminal CLI or a native macOS GUI App) in `dir`.
pub fn launch_ai_tool(dir: &str, tool: &AiTool, terminal: TerminalApp) -> Result<(), String> {
    let raw = tool.command.trim();
    if raw.is_empty() {
        return Err(format!("AI tool '{}' has an empty command/app name", tool.name));
    }
    match tool.kind {
        AiToolKind::TerminalCli => {
            let shell_cmd = build_ai_cli_command(dir, raw);
            let script = build_terminal_script(terminal, &shell_cmd);
            run_osascript(&script).map(|_| ())
        }
        AiToolKind::MacApp => {
            let status = Command::new("open")
                .args(["-a", raw, dir])
                .status()
                .map_err(|e| format!("open -a {raw}: {e}"))?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("Unable to open '{}' with folder: {dir}", tool.name))
            }
        }
    }
}

/// Checks whether a CLI command (or its first executable token) exists on this Mac,
/// searching both `PATH` and common macOS user binary directories that `.app` bundles don't inherit.
pub fn is_cli_installed(command: &str) -> bool {
    let Some(bin) = command.split_whitespace().next() else {
        return false;
    };
    let bin = bin.trim_matches(['"', '\'']);
    if bin.is_empty() {
        return false;
    }
    if bin.contains('/') {
        let p = expand_tilde_simple(bin);
        return p.is_file();
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(path_env) = std::env::var("PATH") {
        for part in path_env.split(':') {
            if !part.is_empty() {
                search_dirs.push(PathBuf::from(part));
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        search_dirs.push(home.join(".local/bin"));
        search_dirs.push(home.join(".opencode/bin"));
        search_dirs.push(home.join(".cargo/bin"));
        search_dirs.push(home.join(".npm-global/bin"));
        search_dirs.push(home.join("bin"));
    }
    search_dirs.push(PathBuf::from("/opt/homebrew/bin"));
    search_dirs.push(PathBuf::from("/usr/local/bin"));

    search_dirs.into_iter().any(|dir| dir.join(bin).is_file())
}

/// Checks whether a macOS `.app` bundle exists in `/Applications`, `~/Applications`, or `/System/Applications`.
pub fn is_mac_app_installed(app_name: &str) -> bool {
    let clean = app_name.trim();
    if clean.is_empty() {
        return false;
    }
    if clean.contains('/') {
        return expand_tilde_simple(clean).exists();
    }
    let bundle = if clean.ends_with(".app") {
        clean.to_string()
    } else {
        format!("{clean}.app")
    };
    if Path::new("/Applications").join(&bundle).exists()
        || Path::new("/System/Applications").join(&bundle).exists()
    {
        return true;
    }
    if let Some(home) = dirs::home_dir() {
        if home.join("Applications").join(&bundle).exists() {
            return true;
        }
    }
    false
}

pub fn is_ai_tool_installed(tool: &AiTool) -> bool {
    match tool.kind {
        AiToolKind::TerminalCli => is_cli_installed(&tool.command),
        AiToolKind::MacApp => is_mac_app_installed(&tool.command),
    }
}

pub fn ai_tools_install_map(tools: &[AiTool]) -> HashMap<String, bool> {
    tools
        .iter()
        .map(|t| (t.id.clone(), is_ai_tool_installed(t)))
        .collect()
}

/// Returns curated AI tool presets (CLIs & native macOS Apps), auto-enabling tools
/// detected on this Mac and honoring any legacy `claude_command` customization.
pub fn default_ai_tools(legacy_claude_cmd: &str) -> Vec<AiTool> {
    let claude_cmd = if legacy_claude_cmd.trim().is_empty() {
        "claude".to_string()
    } else {
        legacy_claude_cmd.trim().to_string()
    };

    let mut presets = vec![
        AiTool {
            id: "agy".to_string(),
            name: "Antigravity CLI".to_string(),
            kind: AiToolKind::TerminalCli,
            command: "agy".to_string(),
            enabled: false,
        },
        AiTool {
            id: "claude".to_string(),
            name: "Claude Code".to_string(),
            kind: AiToolKind::TerminalCli,
            command: claude_cmd,
            enabled: false,
        },
        AiTool {
            id: "codex".to_string(),
            name: "Codex".to_string(),
            kind: AiToolKind::TerminalCli,
            command: "codex".to_string(),
            enabled: false,
        },
        AiTool {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            kind: AiToolKind::TerminalCli,
            command: "opencode".to_string(),
            enabled: false,
        },
        AiTool {
            id: "antigravity-ide".to_string(),
            name: "Antigravity IDE".to_string(),
            kind: AiToolKind::MacApp,
            command: "Antigravity IDE".to_string(),
            enabled: false,
        },
        AiTool {
            id: "antigravity-app".to_string(),
            name: "Antigravity App".to_string(),
            kind: AiToolKind::MacApp,
            command: "Antigravity".to_string(),
            enabled: false,
        },
        AiTool {
            id: "hermes".to_string(),
            name: "Hermes".to_string(),
            kind: AiToolKind::TerminalCli,
            command: "hermes".to_string(),
            enabled: false,
        },
        AiTool {
            id: "cursor".to_string(),
            name: "Cursor".to_string(),
            kind: AiToolKind::MacApp,
            command: "Cursor".to_string(),
            enabled: false,
        },
        AiTool {
            id: "vscode".to_string(),
            name: "VS Code".to_string(),
            kind: AiToolKind::MacApp,
            command: "Visual Studio Code".to_string(),
            enabled: false,
        },
    ];

    let mut any_installed = false;
    for tool in &mut presets {
        if is_ai_tool_installed(tool) {
            tool.enabled = true;
            any_installed = true;
        }
    }

    // If none were auto-detected (e.g. clean machine or CI), keep core CLIs enabled.
    if !any_installed {
        for tool in &mut presets {
            if matches!(tool.id.as_str(), "agy" | "claude" | "codex" | "opencode") {
                tool.enabled = true;
            }
        }
    }

    presets
}

fn expand_tilde_simple(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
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
