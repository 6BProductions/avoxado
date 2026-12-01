// SPDX-License-Identifier: AGPL-3.0-or-later
use eframe::egui;

use super::{SHEET_HEIGHT, SHEET_WIDTH};

pub(super) fn load(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let texture = match image::load_from_memory_with_format(
        include_bytes!("../../assets/smoked-graphite.png"),
        image::ImageFormat::Png,
    ) {
        Ok(image) => image.into_luma8(),
        Err(error) => {
            tracing::warn!(%error, "could not load the chassis texture");
            return None;
        }
    };
    let size = [texture.width() as usize, texture.height() as usize];
    Some(ctx.load_texture(
        "smoked-graphite",
        egui::ColorImage::from_gray(size, texture.as_raw()),
        egui::TextureOptions::LINEAR,
    ))
}

pub(super) fn paint(
    painter: &egui::Painter,
    texture: Option<&egui::TextureHandle>,
    rect: egui::Rect,
    base: egui::Color32,
    radius: f32,
) {
    painter.rect_filled(rect, radius, base);
    let Some(texture) = texture.filter(|_| radius == 0.0) else {
        return;
    };

    // The surface reveals more of the same grain as it grows. The texture
    // stays anchored to the chassis instead of stretching on every frame.
    const REFLECTION_TOP: f32 = 0.12;
    let u = (rect.width() / SHEET_WIDTH).min(1.0);
    let v = REFLECTION_TOP + (1.0 - REFLECTION_TOP) * (rect.height() / SHEET_HEIGHT).min(1.0);
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, REFLECTION_TOP), egui::pos2(u, v));
    painter.image(texture.id(), rect, uv, egui::Color32::from_white_alpha(92));
}
