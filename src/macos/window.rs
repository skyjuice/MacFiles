//! Native macOS AppKit Liquid Glass window chrome (`NSVisualEffectView`),
//! transparent `WKWebView`, standard macOS menu bar, and Dock badge indicator.

use crate::model::{AppearanceMode, SurfaceStyle};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSColor, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowOrderingMode,
};
use objc2_foundation::{MainThreadMarker, NSRect, NSString};
use std::sync::atomic::{AtomicUsize, Ordering};
use tao::platform::macos::WindowExtMacOS;

static EFFECT_VIEW_PTR: AtomicUsize = AtomicUsize::new(0);

pub fn show_and_activate(window: &tao::window::Window) {
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if !app.is_null() {
            let _: () = msg_send![app, activateIgnoringOtherApps: Bool::YES];
        }
    }
}

/// Updates the macOS Dock icon badge with the pending Inbox count (empty string clears it).
pub fn set_dock_badge(count: usize) {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let tile: *mut AnyObject = msg_send![app, dockTile];
        if tile.is_null() {
            return;
        }
        if count == 0 {
            let empty = NSString::from_str("");
            let _: () = msg_send![tile, setBadgeLabel: &*empty];
        } else {
            let label = NSString::from_str(&count.to_string());
            let _: () = msg_send![tile, setBadgeLabel: &*label];
        }
    }
}

pub fn install_macos_menu_bar(app_name: &str) {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let menubar_alloc: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let menubar: *mut AnyObject = msg_send![menubar_alloc, init];

        // App Menu
        let app_item_alloc: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let app_item: *mut AnyObject = msg_send![app_item_alloc, init];
        let app_title = NSString::from_str(app_name);
        let app_menu_alloc: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let app_menu: *mut AnyObject = msg_send![app_menu_alloc, initWithTitle: &*app_title];
        add_menu_item(app_menu, &format!("Hide {app_name}"), sel!(hide:), "h");
        add_menu_item(app_menu, "Show All", sel!(unhideAllApplications:), "");
        let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
        let _: () = msg_send![app_menu, addItem: sep];
        add_menu_item(app_menu, &format!("Quit {app_name}"), sel!(terminate:), "q");
        let _: () = msg_send![app_item, setSubmenu: app_menu];
        let _: () = msg_send![menubar, addItem: app_item];

        // Edit Menu (enables native Cmd+C/V/X/A/Z inside WKWebView inputs)
        let edit_item_alloc: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let edit_item: *mut AnyObject = msg_send![edit_item_alloc, init];
        let edit_title = NSString::from_str("Edit");
        let edit_menu_alloc: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let edit_menu: *mut AnyObject = msg_send![edit_menu_alloc, initWithTitle: &*edit_title];
        add_menu_item(edit_menu, "Undo", sel!(undo:), "z");
        add_menu_item(edit_menu, "Cut", sel!(cut:), "x");
        add_menu_item(edit_menu, "Copy", sel!(copy:), "c");
        add_menu_item(edit_menu, "Paste", sel!(paste:), "v");
        add_menu_item(edit_menu, "Select All", sel!(selectAll:), "a");
        let _: () = msg_send![edit_item, setSubmenu: edit_menu];
        let _: () = msg_send![menubar, addItem: edit_item];

        // Window Menu
        let win_item_alloc: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let win_item: *mut AnyObject = msg_send![win_item_alloc, init];
        let win_title = NSString::from_str("Window");
        let win_menu_alloc: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let win_menu: *mut AnyObject = msg_send![win_menu_alloc, initWithTitle: &*win_title];
        add_menu_item(win_menu, "Minimize", sel!(performMiniaturize:), "m");
        add_menu_item(win_menu, "Close Window", sel!(performClose:), "w");
        let _: () = msg_send![win_item, setSubmenu: win_menu];
        let _: () = msg_send![menubar, addItem: win_item];

        let _: () = msg_send![app, setMainMenu: menubar];
    }
}

unsafe fn add_menu_item(
    menu: *mut AnyObject,
    title: &str,
    action: objc2::runtime::Sel,
    key: &str,
) {
    let t = NSString::from_str(title);
    let k = NSString::from_str(key);
    let item_alloc: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
    let item: *mut AnyObject =
        msg_send![item_alloc, initWithTitle: &*t, action: action, keyEquivalent: &*k];
    if !item.is_null() {
        let _: () = msg_send![menu, addItem: item];
    }
}

pub fn install_glass_backdrop(
    window: &tao::window::Window,
    surface: SurfaceStyle,
    appearance: AppearanceMode,
) {
    unsafe {
        let ns_win_ptr = window.ns_window() as *mut NSWindow;
        if ns_win_ptr.is_null() {
            return;
        }
        let ns_window: &NSWindow = &*ns_win_ptr;
        ns_window.setOpaque(false);
        ns_window.setBackgroundColor(Some(&NSColor::clearColor()));

        let Some(content_view) = ns_window.contentView() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let bounds = content_view.bounds();
        let alloc = mtm.alloc::<NSVisualEffectView>();
        let effect_view: Retained<NSVisualEffectView> =
            NSVisualEffectView::initWithFrame(alloc, bounds);
        effect_view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect_view.setState(NSVisualEffectState::Active);
        effect_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::NSViewWidthSizable
                | NSAutoresizingMaskOptions::NSViewHeightSizable,
        );
        EFFECT_VIEW_PTR.store(Retained::as_ptr(&effect_view) as usize, Ordering::SeqCst);

        let effect_as_view: &NSView = &effect_view;
        content_view.addSubview_positioned_relativeTo(
            effect_as_view,
            NSWindowOrderingMode::NSWindowBelow,
            None,
        );
    }
    apply_window_appearance(window, surface, appearance);
    force_embedded_webview_transparent(window);
}

/// Returns `true` when macOS System Settings is currently in Dark Mode
/// (reads `AppleInterfaceStyle` from `NSUserDefaults`, unaffected by per-window overrides).
pub fn is_macos_dark_mode() -> bool {
    unsafe {
        let defaults: *mut AnyObject = msg_send![class!(NSUserDefaults), standardUserDefaults];
        if defaults.is_null() {
            return false;
        }
        let key = NSString::from_str("AppleInterfaceStyle");
        let val: *mut AnyObject = msg_send![defaults, stringForKey: &*key];
        if val.is_null() {
            return false;
        }
        let utf8: *const std::os::raw::c_char = msg_send![val, UTF8String];
        if utf8.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(utf8)
            .to_str()
            .map(|s| s.eq_ignore_ascii_case("dark"))
            .unwrap_or(false)
    }
}

pub fn apply_window_appearance(
    window: &tao::window::Window,
    surface: SurfaceStyle,
    appearance: AppearanceMode,
) {
    unsafe {
        let ap_ptr: *mut AnyObject = match appearance {
            AppearanceMode::System => std::ptr::null_mut(),
            AppearanceMode::Light => {
                let name = NSString::from_str("NSAppearanceNameAqua");
                msg_send![class!(NSAppearance), appearanceNamed: &*name]
            }
            AppearanceMode::Dark => {
                let name = NSString::from_str("NSAppearanceNameDarkAqua");
                msg_send![class!(NSAppearance), appearanceNamed: &*name]
            }
        };

        let ns_win = window.ns_window() as *mut AnyObject;
        if !ns_win.is_null() {
            let _: () = msg_send![ns_win, setAppearance: ap_ptr];
        }

        let vev_ptr = EFFECT_VIEW_PTR.load(Ordering::SeqCst) as *const NSVisualEffectView;
        if !vev_ptr.is_null() {
            let vev = &*vev_ptr;
            let mat = match surface {
                SurfaceStyle::Liquid => NSVisualEffectMaterial::HUDWindow,
                SurfaceStyle::Frosted => NSVisualEffectMaterial::Sidebar,
            };
            vev.setMaterial(mat);
            let vev_obj = vev_ptr as *mut AnyObject;
            let _: () = msg_send![vev_obj, setAppearance: ap_ptr];
            let _: () = msg_send![vev_obj, setNeedsDisplay: Bool::YES];
        }
    }
}

pub fn sync_backdrop_frame(window: &tao::window::Window) {
    unsafe {
        let ns_win_ptr = window.ns_window() as *mut NSWindow;
        if ns_win_ptr.is_null() {
            return;
        }
        let ns_window: &NSWindow = &*ns_win_ptr;
        let Some(content_view) = ns_window.contentView() else {
            return;
        };
        let bounds = content_view.bounds();
        let vev_ptr = EFFECT_VIEW_PTR.load(Ordering::SeqCst) as *const NSVisualEffectView;
        if !vev_ptr.is_null() {
            let vev = &*vev_ptr;
            vev.setFrame(bounds);
        }
    }
}

pub fn force_embedded_webview_transparent(window: &tao::window::Window) {
    unsafe {
        let ns_win = window.ns_window() as *mut AnyObject;
        if ns_win.is_null() {
            return;
        }
        let content_view: *mut AnyObject = msg_send![ns_win, contentView];
        if content_view.is_null() {
            return;
        }
        let bounds: NSRect = msg_send![content_view, bounds];
        let subviews: *mut AnyObject = msg_send![content_view, subviews];
        if subviews.is_null() {
            return;
        }
        let enumerator: *mut AnyObject = msg_send![subviews, objectEnumerator];
        let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
        let false_num: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: Bool::NO];
        let key_str = NSString::from_str("drawsBackground");

        while !enumerator.is_null() {
            let sub: *mut AnyObject = msg_send![enumerator, nextObject];
            if sub.is_null() {
                break;
            }
            let responds_under: Bool =
                msg_send![sub, respondsToSelector: sel!(setUnderPageBackgroundColor:)];
            if responds_under.as_bool() {
                let _: () = msg_send![sub, setFrame: bounds];
                let mask: usize = (NSAutoresizingMaskOptions::NSViewWidthSizable
                    | NSAutoresizingMaskOptions::NSViewHeightSizable)
                    .bits();
                let _: () = msg_send![sub, setAutoresizingMask: mask];
                let _: () = msg_send![sub, setUnderPageBackgroundColor: clear];
                let _: () = msg_send![sub, setValue: false_num, forKey: &*key_str];
                let _: () = msg_send![sub, setWantsLayer: Bool::YES];
                let layer: *mut AnyObject = msg_send![sub, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setOpaque: Bool::NO];
                }
            }
        }
    }
}
