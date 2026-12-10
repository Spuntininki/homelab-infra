use eframe::egui;
use std::fs;
use std::path::PathBuf;

const ICON_SIZE: u32 = 128;
const SVG_ICON: &str = include_str!("../assets/homelab-gui.svg");

/// Generates a 128x128 RGBA window and badge icon matching `assets/homelab-gui.svg`.
pub fn app_icon_data() -> egui::IconData {
    let size = ICON_SIZE as usize;
    let mut rgba = vec![0u8; size * size * 4];

    for py in 0..size {
        for px in 0..size {
            // Normalize pixel coordinates into the 256x256 SVG viewBox space.
            let x = (px as f32 + 0.5) * 2.0;
            let y = (py as f32 + 0.5) * 2.0;
            let color = sample_icon_pixel(x, y);
            let idx = (py * size + px) * 4;
            rgba[idx..idx + 4].copy_from_slice(&color);
        }
    }

    egui::IconData {
        rgba,
        width: ICON_SIZE,
        height: ICON_SIZE,
    }
}

/// Installs the SVG icon and `.desktop` entry into `~/.local/share` so Wayland compositors display the app icon.
pub fn install_desktop_entry() -> Result<PathBuf, String> {
    let data_dir = dirs::data_local_dir()
        .ok_or_else(|| "Could not resolve XDG local data directory (~/.local/share).".to_owned())?;
    let exe = std::env::current_exe()
        .map_err(|err| format!("Failed to resolve executable path: {err}"))?;

    let icon_dir = data_dir.join("icons/hicolor/scalable/apps");
    fs::create_dir_all(&icon_dir)
        .map_err(|err| format!("Failed to create icon dir {}: {err}", icon_dir.display()))?;
    let icon_path = icon_dir.join("homelab-gui.svg");
    fs::write(&icon_path, SVG_ICON)
        .map_err(|err| format!("Failed to write icon {}: {err}", icon_path.display()))?;

    let apps_dir = data_dir.join("applications");
    fs::create_dir_all(&apps_dir)
        .map_err(|err| format!("Failed to create applications dir {}: {err}", apps_dir.display()))?;
    let desktop_path = apps_dir.join("homelab-gui.desktop");
    let desktop_content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Homelab Infra GUI\n\
         Comment=Native desktop console for homelab-infra Makefile operations\n\
         Exec={}\n\
         Icon=homelab-gui\n\
         Terminal=false\n\
         Categories=System;Utility;\n\
         StartupWMClass=homelab-gui\n",
        exe.display()
    );
    fs::write(&desktop_path, desktop_content)
        .map_err(|err| format!("Failed to write desktop file {}: {err}", desktop_path.display()))?;

    Ok(desktop_path)
}

fn sample_icon_pixel(x: f32, y: f32) -> [u8; 4] {
    let mut dst = [0.0f32; 4];

    // Squircle background + subtle cyan border
    let bg_d = sd_rounded_box(x - 128.0, y - 128.0, 116.0, 116.0, 52.0);
    if bg_d < 1.5 {
        let t = ((x + y) / 512.0).clamp(0.0, 1.0);
        let fill = [
            lerp(15.0, 30.0, t),
            lerp(23.0, 41.0, t),
            lerp(42.0, 59.0, t),
            255.0,
        ];
        blend_over(&mut dst, fill, coverage(bg_d));

        let border_d = bg_d.abs() - 2.0;
        if border_d < 1.5 {
            blend_over(&mut dst, [56.0, 189.0, 248.0, 95.0], coverage(border_d));
        }
    }

    // Cluster hexagon
    let hex_d = sd_hexagon(x - 128.0, y - 128.0, 82.0);
    if hex_d < 7.0 {
        blend_over(&mut dst, [11.0, 18.0, 32.0, 255.0], coverage(hex_d));
        let stroke_d = hex_d.abs() - 5.0;
        if stroke_d < 1.5 {
            let t = ((x + y - 100.0) / 312.0).clamp(0.0, 1.0);
            let stroke_col = [
                lerp(56.0, 45.0, t),
                lerp(189.0, 212.0, t),
                lerp(248.0, 191.0, t),
                255.0,
            ];
            blend_over(&mut dst, stroke_col, coverage(stroke_d));
        }
    }

    // Top node beacon
    let beacon_d = dist_circle(x, y, 128.0, 36.0, 10.0);
    if beacon_d < 1.5 {
        blend_over(&mut dst, [34.0, 211.0, 238.0, 255.0], coverage(beacon_d));
    }
    let beacon_core_d = dist_circle(x, y, 128.0, 36.0, 5.0);
    if beacon_core_d < 1.5 {
        blend_over(&mut dst, [236.0, 254.0, 255.0, 255.0], coverage(beacon_core_d));
    }

    // Rack blade 1
    draw_rack_blade(&mut dst, x, y, 128.0, 103.0, 52.0, 15.0);
    let led1_d = dist_circle(x, y, 94.0, 103.0, 5.5);
    if led1_d < 1.5 {
        blend_over(&mut dst, [52.0, 211.0, 153.0, 255.0], coverage(led1_d));
    }
    let bar_d = sd_rounded_box(x - 138.0, y - 103.0, 26.0, 3.0, 3.0);
    if bar_d < 1.5 {
        blend_over(&mut dst, [56.0, 189.0, 248.0, 195.0], coverage(bar_d));
    }

    // Rack blade 2
    draw_rack_blade(&mut dst, x, y, 128.0, 150.0, 52.0, 18.0);
    let led2_d = dist_circle(x, y, 94.0, 150.0, 5.5);
    if led2_d < 1.5 {
        blend_over(&mut dst, [56.0, 189.0, 248.0, 255.0], coverage(led2_d));
    }

    // Ops prompt chevron >_
    let seg1 = sd_segment(x, y, 116.0, 143.0, 128.0, 150.0) - 2.3;
    let seg2 = sd_segment(x, y, 128.0, 150.0, 116.0, 157.0) - 2.3;
    let chev_d = seg1.min(seg2);
    if chev_d < 1.5 {
        blend_over(&mut dst, [248.0, 250.0, 252.0, 255.0], coverage(chev_d));
    }
    let underscore_d = sd_segment(x, y, 136.0, 157.0, 156.0, 157.0) - 2.3;
    if underscore_d < 1.5 {
        blend_over(&mut dst, [45.0, 212.0, 191.0, 255.0], coverage(underscore_d));
    }

    [
        dst[0].round().clamp(0.0, 255.0) as u8,
        dst[1].round().clamp(0.0, 255.0) as u8,
        dst[2].round().clamp(0.0, 255.0) as u8,
        dst[3].round().clamp(0.0, 255.0) as u8,
    ]
}

fn draw_rack_blade(dst: &mut [f32; 4], x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32) {
    let d = sd_rounded_box(x - cx, y - cy, hw, hh, 7.0);
    if d < 1.5 {
        blend_over(dst, [30.0, 41.0, 59.0, 255.0], coverage(d));
        let border_d = d.abs() - 1.5;
        if border_d < 1.5 {
            blend_over(dst, [71.0, 85.0, 105.0, 255.0], coverage(border_d));
        }
    }
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn sd_hexagon(px: f32, py: f32, r: f32) -> f32 {
    // Pointy-top regular hexagon SDF (Inigo Quilez formula with X/Y swapped).
    const K_X: f32 = -0.866_025_4;
    const K_Y: f32 = 0.5;
    const K_Z: f32 = 0.577_350_26;
    let mut x = py.abs();
    let mut y = px.abs();
    let dot = 2.0 * (K_X * x + K_Y * y).min(0.0);
    x -= dot * K_X;
    y -= dot * K_Y;
    let cx = x - x.clamp(-K_Z * r, K_Z * r);
    let cy = y - r;
    cx.hypot(cy) * cy.signum()
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

fn dist_circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (x - cx).hypot(y - cy) - r
}

fn coverage(sdf: f32) -> f32 {
    (0.5 - sdf * 0.5).clamp(0.0, 1.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn blend_over(dst: &mut [f32; 4], src: [f32; 4], cov: f32) {
    let sa = (src[3] / 255.0) * cov;
    if sa <= 0.0 {
        return;
    }
    let da = dst[3] / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }
    for c in 0..3 {
        dst[c] = (src[c] * sa + dst[c] * da * (1.0 - sa)) / out_a;
    }
    dst[3] = out_a * 255.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_icon_has_expected_dimensions_and_transparent_corners() {
        let icon = app_icon_data();
        assert_eq!(icon.width, 128);
        assert_eq!(icon.height, 128);
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);

        // Top-left corner outside squircle must be transparent.
        assert_eq!(icon.rgba[3], 0);

        // Center pixel must be opaque.
        let center_idx = ((64 * 128) + 64) * 4;
        assert_eq!(icon.rgba[center_idx + 3], 255);
    }
}
