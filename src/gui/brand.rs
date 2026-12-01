// SPDX-License-Identifier: AGPL-3.0-or-later
//! Avoxado's artwork: the owner-provided avocado marks, embedded as PNG
//! masters under `assets/icons/`. The window icon is the full tiled
//! mark; the tray serves the bare avocado as a StatusNotifier pixmap —
//! the color mark when idle, the white silhouette while active, tinted
//! per session state.

use eframe::egui;
use tracing::warn;

/// Fuchsia/pinkish palette for the mark. The walkthrough mascot draws from
/// these, so the character and the icons stay in one family.
pub(crate) const SKIN: egui::Color32 = egui::Color32::from_rgb(0xE8, 0x5D, 0xB7); // fuchsia flesh
pub(crate) const SKIN_DARK: egui::Color32 = egui::Color32::from_rgb(0xB2, 0x3E, 0x8E); // rind edge
pub(crate) const PIT: egui::Color32 = egui::Color32::from_rgb(0x4A, 0x2C, 0x3D); // deep plum pit

// The masters are the owner's own renders. The app icon embeds a sized
// render (fast decode, no runtime resampling); the tray masters are
// downscaled to pixmap size once, at startup.
const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/icons/avoxado-app-128.png");
#[cfg(all(feature = "tray", target_os = "linux"))]
const TRAY_COLOR_PNG: &[u8] = include_bytes!("../../assets/icons/avoxado-tray.png");
#[cfg(all(feature = "tray", target_os = "linux"))]
const TRAY_MONO_PNG: &[u8] = include_bytes!("../../assets/icons/avoxado-tray-mono.png");

/// The tray pixmap's edge, in pixels. StatusNotifier hosts scale whatever
/// pixmap they are given, so one modest size serves every panel.
#[cfg(all(feature = "tray", target_os = "linux"))]
const TRAY_PIXMAP_SIZE: u32 = 32;

/// The window icon: the tiled avocado mark, decoded from the embedded
/// render. A decode failure is a build bug (the bytes ship with the
/// binary), so it degrades to a transparent placeholder with a warning
/// instead of panicking on startup.
pub fn app_icon() -> eframe::egui::IconData {
    match image::load_from_memory(APP_ICON_PNG) {
        Ok(image) => to_icon_data(image),
        Err(error) => {
            warn!(%error, "embedded app icon failed to decode");
            eframe::egui::IconData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 0],
            }
        }
    }
}

fn to_icon_data(image: image::DynamicImage) -> eframe::egui::IconData {
    let rgba = image.to_rgba8();
    eframe::egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    }
}

/// The tray art, prerendered for StatusNotifierItem's IconPixmap: each
/// entry is (width, height, ARGB32 bytes, row-major, straight alpha).
/// Idle wears the full-color mark; listening and paused use the white
/// silhouette so a state dot always reads against it — the recording dot
/// echoes the hero button's pink, paused goes amber. Closing shows the
/// idle art (the tray crate's own rule).
#[cfg(all(feature = "tray", target_os = "linux"))]
pub fn tray_icons() -> avoxado_tray::TrayIcons {
    avoxado_tray::TrayIcons::new(
        tray_pixmap(TRAY_COLOR_PNG, None),
        tray_pixmap(TRAY_MONO_PNG, Some((255, 64, 129))),
        tray_pixmap(TRAY_MONO_PNG, Some((245, 158, 11))),
    )
}

/// One tray pixmap: decode the master, downscale to pixmap size, and
/// overlay the state dot when the state carries one.
#[cfg(all(feature = "tray", target_os = "linux"))]
fn tray_pixmap(png: &[u8], dot: Option<(u8, u8, u8)>) -> (i32, i32, Vec<u8>) {
    let base = match image::load_from_memory(png) {
        Ok(image) => image
            .resize_exact(
                TRAY_PIXMAP_SIZE,
                TRAY_PIXMAP_SIZE,
                image::imageops::FilterType::Lanczos3,
            )
            .to_rgba8(),
        Err(error) => {
            warn!(%error, "embedded tray icon failed to decode");
            image::RgbaImage::from_pixel(
                TRAY_PIXMAP_SIZE,
                TRAY_PIXMAP_SIZE,
                image::Rgba([0, 0, 0, 0]),
            )
        }
    };
    to_argb32(dot_overlay(&base, dot))
}

/// The bounding box of everything visible: (x0, y0, x1, y1) inclusive.
/// The marks sit on a transparent canvas with wide margins, so anchors
/// must follow the fruit, not the pixmap's edges. `None` when the mark
/// is fully transparent (a decode failure placeholder).
#[cfg(all(feature = "tray", target_os = "linux"))]
fn alpha_bbox(image: &image::RgbaImage) -> Option<(u32, u32, u32, u32)> {
    image
        .enumerate_pixels()
        .filter(|(_, _, pixel)| pixel.0[3] > 0)
        .fold(None, |acc, (x, y, _)| {
            Some(match acc {
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                None => (x, y, x, y),
            })
        })
}

/// Paint a state dot at the fruit's lower right, hugging the silhouette
/// bounding box's corner: on the thin rind edge, where a dot never covers
/// the face or the pit.
#[cfg(all(feature = "tray", target_os = "linux"))]
fn dot_overlay(base: &image::RgbaImage, dot: Option<(u8, u8, u8)>) -> image::RgbaImage {
    let mut out = base.clone();
    if let Some((red, green, blue)) = dot {
        let Some((x0, _y0, x1, y1)) = alpha_bbox(&out) else {
            return out;
        };
        let fruit = (x1 - x0).max(1);
        let radius = (fruit / 5).max(2);
        let center = (x1.saturating_sub(radius), y1.saturating_sub(radius));
        for y in 0..out.height() {
            for x in 0..out.width() {
                let dx = x as i64 - center.0 as i64;
                let dy = y as i64 - center.1 as i64;
                if dx * dx + dy * dy <= i64::from(radius * radius) {
                    out.put_pixel(x, y, image::Rgba([red, green, blue, 255]));
                }
            }
        }
    }
    out
}

/// Straight RGBA8 into the SNI ARGB32 byte order: alpha first.
#[cfg(all(feature = "tray", target_os = "linux"))]
fn to_argb32(image: image::RgbaImage) -> (i32, i32, Vec<u8>) {
    let (width, height) = (image.width(), image.height());
    let mut argb = Vec::with_capacity((width * height * 4) as usize);
    for pixel in image.pixels() {
        let image::Rgba([r, g, b, a]) = *pixel;
        argb.extend_from_slice(&[a, r, g, b]);
    }
    (
        i32::try_from(width).unwrap_or(0),
        i32::try_from(height).unwrap_or(0),
        argb,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The embedded icon decodes, is square, and has both transparency
    /// (outside the rounded tile) and fully opaque pixels (inside it).
    #[test]
    fn embedded_app_icon_decodes() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (128, 128));
        let at = |x: u32, y: u32| {
            let base = (y as usize * icon.width as usize + x as usize) * 4;
            [
                icon.rgba[base],
                icon.rgba[base + 1],
                icon.rgba[base + 2],
                icon.rgba[base + 3],
            ]
        };
        assert_eq!(at(0, 0)[3], 0, "corner outside the rounded tile");
        // The tile's top edge is background, above the fruit's silhouette.
        assert_eq!(at(30, 12)[3], 255, "tile edge is opaque");
        assert!(at(30, 12)[1] < 0x40, "tile edge keeps the dark navy ground");
        assert_eq!(at(64, 64)[3], 255, "the fruit fills the tile's center");
    }

    /// Read one pixel out of an ARGB32 pixmap: [alpha, red, green, blue].
    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn argb_at(pixmap: &(i32, i32, Vec<u8>), x: u32, y: u32) -> [u8; 4] {
        let (width, _, data) = pixmap;
        let base = (y as usize * *width as usize + x as usize) * 4;
        [data[base], data[base + 1], data[base + 2], data[base + 3]]
    }

    /// Does any pixel carry exactly this RGB? The dots are painted solid,
    /// so the state colors must be findable byte-for-byte.
    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn contains_rgb(pixmap: &(i32, i32, Vec<u8>), rgb: [u8; 3]) -> bool {
        let (_, _, data) = pixmap;
        data.chunks_exact(4)
            .any(|px| px[1] == rgb[0] && px[2] == rgb[1] && px[3] == rgb[2] && px[0] == 255)
    }

    /// The idle pixmap is the color mark with no dot; the active ones are
    /// the white silhouette carrying exactly their own state color.
    #[test]
    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn tray_pixmaps_show_the_state_on_the_fruit() {
        let idle = tray_pixmap(TRAY_COLOR_PNG, None);
        let listening = tray_pixmap(TRAY_MONO_PNG, Some((255, 64, 129)));
        let paused = tray_pixmap(TRAY_MONO_PNG, Some((245, 158, 11)));

        for pixmap in [&idle, &listening, &paused] {
            assert_eq!((pixmap.0, pixmap.1), (32, 32), "pixmap edge");
        }
        // Idle flesh is pink (red far above green) and opaque.
        let flesh = argb_at(&idle, 14, 14);
        assert_eq!(flesh[0], 255, "fruit flesh is opaque");
        assert!(
            i16::from(flesh[1]) > i16::from(flesh[2]) + 40,
            "idle keeps the color mark: {flesh:?}"
        );
        // Active silhouettes are gray (channels together) at the same spot.
        let silhouette = argb_at(&listening, 14, 14);
        assert!(
            (i16::from(silhouette[1]) - i16::from(silhouette[2])).abs() < 24,
            "listening uses the white mark: {silhouette:?}"
        );
        // Each active state carries exactly its own dot, never the other's.
        assert!(contains_rgb(&listening, [255, 64, 129]), "recording dot");
        assert!(!contains_rgb(&listening, [245, 158, 11]));
        assert!(contains_rgb(&paused, [245, 158, 11]), "paused dot");
        assert!(!contains_rgb(&paused, [255, 64, 129]));
        assert!(!contains_rgb(&idle, [255, 64, 129]), "idle has no dot");
    }

    /// The dot anchors to the fruit, not the canvas: the marks carry
    /// wide transparent margins, so a canvas-anchored dot would float in
    /// empty space. Every state dot must sit beside the silhouette.
    #[test]
    #[cfg(all(feature = "tray", target_os = "linux"))]
    fn the_state_dot_lands_on_the_fruit() {
        let bare = tray_pixmap(TRAY_MONO_PNG, None);
        let listening = tray_pixmap(TRAY_MONO_PNG, Some((255, 64, 129)));
        let is_dot = |px: [u8; 4]| px[0] == 255 && px[1..4] == [255, 64, 129];
        let dot_pixels: Vec<(u32, u32)> = (0..32)
            .flat_map(|y| (0..32).map(move |x| (x, y)))
            .filter(|&(x, y)| is_dot(argb_at(&listening, x, y)))
            .collect();
        assert!(!dot_pixels.is_empty(), "the dot is painted");
        let near = |x: u32, y: u32| {
            let opaque = |dx: i64, dy: i64| {
                let (nx, ny) = (i64::from(x) + dx, i64::from(y) + dy);
                nx >= 0
                    && ny >= 0
                    && nx < i64::from(bare.0)
                    && ny < i64::from(bare.1)
                    && argb_at(&bare, nx as u32, ny as u32)[0] > 0
            };
            opaque(-1, 0) || opaque(1, 0) || opaque(0, -1) || opaque(0, 1)
        };
        assert!(
            dot_pixels.iter().any(|&(x, y)| near(x, y)),
            "the dot must touch the fruit's silhouette"
        );
    }
}
