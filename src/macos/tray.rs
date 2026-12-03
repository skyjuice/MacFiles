//! Crisp Retina @2x RGBA monochrome template Menu Bar icon for MacFiles.

use tray_icon::Icon;

/// Renders a crisp 36x36 (@2x Retina) sculpted folder-bridge mark for the macOS Menu Bar.
pub fn render_macfiles_tray_icon() -> Result<Icon, String> {
    let size = 36u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let mut blend = |x: u32, y: u32, alpha: f32| {
        if x >= size || y >= size || alpha <= 0.0 {
            return;
        }
        let idx = ((y * size + x) * 4) as usize;
        let existing = rgba[idx + 3] as f32 / 255.0;
        let combined = (existing + alpha * (1.0 - existing)).clamp(0.0, 1.0);
        rgba[idx] = 0;
        rgba[idx + 1] = 0;
        rgba[idx + 2] = 0;
        rgba[idx + 3] = (combined * 255.0).round() as u8;
    };

    let sd_rbox = |px: f32, py: f32, hx: f32, hy: f32, r: f32| -> f32 {
        let qx = px.abs() - hx + r;
        let qy = py.abs() - hy + r;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    };

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            // Folder body outline
            let d_body = sd_rbox(fx - 18.0, fy - 20.5, 11.5, 8.0, 2.8);
            // Folder tab on top-left
            let d_tab = sd_rbox(fx - 12.2, fy - 11.2, 5.5, 2.5, 1.6);
            let d_folder = d_body.min(d_tab);

            // Hollow clean stroke of the folder silhouette
            let stroke = d_folder.abs() - 1.25;
            let cov_stroke = (0.5 - stroke).clamp(0.0, 1.0);
            blend(x, y, cov_stroke);

            // Subtle bi-directional transfer bar inside folder
            let d_bar1 = sd_rbox(fx - 17.5, fy - 18.6, 5.2, 1.0, 0.8);
            let d_bar2 = sd_rbox(fx - 18.5, fy - 22.8, 5.2, 1.0, 0.8);
            blend(x, y, (0.5 - d_bar1).clamp(0.0, 1.0));
            blend(x, y, (0.5 - d_bar2).clamp(0.0, 1.0));
        }
    }

    Icon::from_rgba(rgba, size, size).map_err(|e| format!("create tray icon: {e}"))
}
