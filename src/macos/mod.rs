//! Native macOS integrations matching the MacSuites foundation:
//! Liquid Glass AppKit window chrome, Dock badge, Menu Bar tray, Launch at Login,
//! Single-instance Unix socket, and macOS Terminal/Finder/Folder-Picker/Notification launchers.

pub mod autostart;
pub mod cloud_sync;
pub mod launcher;
pub mod single_instance;
pub mod tray;
pub mod window;
