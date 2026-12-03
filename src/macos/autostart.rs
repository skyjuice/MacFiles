//! macOS Launch at Login (`SMAppService.mainApp` + LaunchAgent plist fallback).

use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}

pub const BUNDLE_ID: &str = "com.macfiles.app";
pub const INSTALLED_BINARY_PATH: &str = "/Applications/MacFiles.app/Contents/MacOS/macfiles";

pub fn plist_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    Some(
        home.join("Library")
            .join("LaunchAgents")
            .join(format!("{BUNDLE_ID}.plist")),
    )
}

pub fn is_enabled() -> bool {
    if sm_app_service_is_enabled() {
        return true;
    }
    plist_path().map(|p| p.exists()).unwrap_or(false)
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    if sm_app_service_set_enabled(enable).is_ok() {
        if !enable {
            let _ = remove_launch_agent();
        }
        return Ok(());
    }
    if enable {
        install_launch_agent()
    } else {
        remove_launch_agent()
    }
}

fn install_launch_agent() -> Result<(), String> {
    let plist = plist_path().ok_or_else(|| "Unable to resolve ~/Library/LaunchAgents".to_string())?;
    if let Some(parent) = plist.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create LaunchAgents dir: {e}"))?;
    }
    let binary = if PathBuf::from(INSTALLED_BINARY_PATH).exists() {
        INSTALLED_BINARY_PATH.to_string()
    } else {
        std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| INSTALLED_BINARY_PATH.to_string())
    };
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{BUNDLE_ID}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{binary}</string>
        <string>--background</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#
    );
    fs::write(&plist, content).map_err(|e| format!("write LaunchAgent plist: {e}"))?;
    let _ = Command::new("launchctl")
        .args(["load", "-w"])
        .arg(&plist)
        .output();
    Ok(())
}

fn remove_launch_agent() -> Result<(), String> {
    if let Some(plist) = plist_path() {
        if plist.exists() {
            let _ = Command::new("launchctl")
                .args(["unload", "-w"])
                .arg(&plist)
                .output();
            fs::remove_file(&plist).map_err(|e| format!("remove LaunchAgent plist: {e}"))?;
        }
    }
    Ok(())
}

fn is_running_from_app_bundle() -> bool {
    std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

fn sm_app_service_is_enabled() -> bool {
    if !is_running_from_app_bundle() {
        return false;
    }
    unsafe {
        let Some(cls) = AnyClass::get("SMAppService") else {
            return false;
        };
        let service: *mut AnyObject = msg_send![cls, mainAppService];
        if service.is_null() {
            return false;
        }
        let status: isize = msg_send![service, status];
        status == 1 || status == 2
    }
}

fn sm_app_service_set_enabled(enable: bool) -> Result<(), String> {
    if !is_running_from_app_bundle() {
        return Err("not running from an .app bundle".to_string());
    }
    unsafe {
        let Some(cls) = AnyClass::get("SMAppService") else {
            return Err("SMAppService unavailable".to_string());
        };
        let service: *mut AnyObject = msg_send![cls, mainAppService];
        if service.is_null() {
            return Err("mainAppService returned null".to_string());
        }
        let mut err: *mut AnyObject = std::ptr::null_mut();
        let ok: Bool = if enable {
            msg_send![service, registerAndReturnError: &mut err]
        } else {
            msg_send![service, unregisterAndReturnError: &mut err]
        };
        if ok.as_bool() {
            Ok(())
        } else {
            Err("SMAppService call failed".to_string())
        }
    }
}
