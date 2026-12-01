// SPDX-License-Identifier: AGPL-3.0-or-later
//! The avocado mark as a living character. The walkthrough uses it as the
//! guide; the shapes are the brand's own (see [`super::brand`]), painted
//! with primitives so nothing depends on fonts or image assets.

use eframe::egui;
use egui::Pos2;

use super::brand::{PIT, SKIN, SKIN_DARK};
use super::theme::Theme;

/// How often the mascot blinks.
const BLINK_PERIOD: f32 = 3.6;

/// What the mascot is doing right now: eyes that follow a point, a blink,
/// a mouth that moves when there is sound, and a light on the stem.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mood {
    /// Center of the body.
    pub center: egui::Pos2,
    /// Half the body height.
    pub radius: f32,
    /// Seconds, for breathing and blinking.
    pub time: f32,
    /// Where the eyes look: -1..1, y down.
    pub gaze: egui::Vec2,
    /// 0 idle .. 1 excited. Opens the mouth and adds a little bounce.
    pub energy: f32,
    /// Stem light.
    pub led: egui::Color32,
    /// Extra squash from a click, -1..1.
    pub boing: f32,
}

/// Paint the mascot in the given [`Mood`].
pub(crate) fn paint(painter: &egui::Painter, theme: &Theme, mood: Mood) {
    let Mood {
        center,
        radius,
        time,
        gaze,
        energy,
        led,
        boing,
    } = mood;
    // A soft floor shadow keeps it standing on the stage instead of floating.
    let floor = center + egui::vec2(0.0, radius * 1.04);
    painter.add(egui::Shape::ellipse_filled(
        floor,
        egui::vec2(radius * 0.60, radius * 0.09),
        egui::Color32::from_black_alpha(90),
    ));

    // Breathing widens and shortens the body a touch; a click squashes it
    // further and lifts it, which reads as a little hop.
    let breathe = 0.012 * (time * 1.7).sin();
    let half = egui::vec2(
        radius * (1.0 - breathe - 0.16 * boing),
        radius * (1.0 + breathe + 0.16 * boing),
    );
    let center = center + egui::vec2(0.0, -radius * (0.14 * boing.max(0.0) + 0.02 * energy));

    let outline =
        |factor: f32, lift: f32| body_outline(center + egui::vec2(0.0, lift), half * factor);
    painter.add(egui::Shape::convex_polygon(
        outline(1.0, 0.0),
        SKIN_DARK,
        egui::Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        outline(0.88, -radius * 0.03),
        SKIN,
        egui::Stroke::NONE,
    ));

    // Stem with a leaf and the status light at its tip.
    let top = center + egui::vec2(radius * 0.02, -half.y);
    let tip = center + egui::vec2(radius * 0.14, -half.y - radius * 0.30);
    let bend = center + egui::vec2(radius * 0.02, -half.y - radius * 0.20);
    painter.add(egui::Shape::from(
        egui::epaint::QuadraticBezierShape::from_points_stroke(
            [top, bend, tip],
            false,
            egui::Color32::TRANSPARENT,
            egui::Stroke::new(radius * 0.055, SKIN_DARK),
        ),
    ));
    let leaf_center = tip + egui::vec2(-radius * 0.10, -radius * 0.07);
    let leaf: Vec<Pos2> = (0..24)
        .map(|step| {
            let angle = step as f32 / 24.0 * std::f32::consts::TAU;
            let local = egui::vec2(angle.cos() * 0.17, angle.sin() * 0.075) * radius;
            leaf_center + egui::emath::Rot2::from_angle(-0.55) * local
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(
        leaf,
        theme.success,
        egui::Stroke::NONE,
    ));
    painter.circle_filled(tip, radius * 0.13, led.gamma_multiply(0.28));
    painter.circle_filled(tip, radius * 0.06, led);

    // Pit, then the face above it.
    painter.circle_filled(center + egui::vec2(0.0, 0.44 * half.y), radius * 0.24, PIT);
    let openness = 1.0 - blink(time);
    for side in [-1.0, 1.0] {
        let eye = center
            + egui::vec2(
                side * 0.215 * half.x + gaze.x * radius * 0.035,
                -0.24 * half.y + gaze.y * radius * 0.03,
            );
        painter.add(egui::Shape::ellipse_filled(
            eye,
            egui::vec2(radius * 0.085, radius * 0.085 * openness.max(0.06)),
            PIT,
        ));
        if openness > 0.35 {
            painter.circle_filled(
                eye + egui::vec2(-radius * 0.028, -radius * 0.03),
                radius * 0.026,
                egui::Color32::WHITE,
            );
        }
    }
    // The mouth is a smile that opens while there is sound, so the mascot
    // visibly "talks" without any animation asset. A stroked curve, not
    // bars: it stays legible even at the small size of the key-riding pose.
    let mouth = center + egui::vec2(0.0, -0.06 * half.y);
    let grin = radius * 0.16;
    let smile: Vec<Pos2> = (-6..=6)
        .map(|step| {
            let across = step as f32 / 6.0;
            egui::pos2(
                mouth.x + across * grin,
                mouth.y + radius * 0.06 * (1.0 - across * across),
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        smile,
        egui::Stroke::new((radius * 0.05).max(1.6), PIT),
    ));
    if energy > 0.02 {
        let wave = 0.6 + 0.4 * (time * 14.0).sin().abs();
        painter.add(egui::Shape::ellipse_filled(
            mouth + egui::vec2(0.0, radius * 0.07),
            egui::vec2(grin * 0.7, radius * 0.10 * energy * wave),
            PIT,
        ));
    }
}

/// 0 (open) to 1 (shut): one quick blink per period.
pub(crate) fn blink(time: f32) -> f32 {
    let local = time.rem_euclid(BLINK_PERIOD);
    (1.0 - (local - 0.22).abs() / 0.07).clamp(0.0, 1.0)
}

/// Eye direction toward `target`, limited so the eyes never leave the face.
/// Without a target the mascot looks around slowly.
pub(crate) fn gaze(time: f32, target: Option<Pos2>, center: Pos2, radius: f32) -> egui::Vec2 {
    let Some(target) = target else {
        return egui::vec2((time * 0.45).sin() * 0.6, (time * 0.31).cos() * 0.3);
    };
    let offset = (target - center) / (radius * 3.2);
    egui::vec2(offset.x.clamp(-1.0, 1.0), offset.y.clamp(-1.0, 1.0))
}

/// Outline of the body: a pear whose width tapers toward the stem. A
/// superellipse keeps both ends round.
fn body_outline(center: Pos2, half: egui::Vec2) -> Vec<Pos2> {
    const SAMPLES: usize = 40;
    const POWER: f32 = 2.4;
    let point = |step: usize, side: f32| {
        let down = step as f32 / SAMPLES as f32;
        let y = -1.0 + 2.0 * down;
        let taper = 0.74 + 0.26 * down;
        let width = taper * 0.86 * (1.0 - y.abs().powf(POWER)).powf(1.0 / POWER);
        center + egui::vec2(side * width * half.x, y * half.y)
    };
    let mut points = Vec::with_capacity(SAMPLES * 2);
    // Down the right side, back up the left; the two tips are shared.
    points.extend((0..=SAMPLES).map(|step| point(step, 1.0)));
    points.extend((1..SAMPLES).rev().map(|step| point(step, -1.0)));
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mascot_blinks_once_per_period_and_stays_open_between() {
        assert_eq!(blink(0.0), 0.0);
        assert!((blink(0.22) - 1.0).abs() < 1e-4, "fully shut mid-blink");
        assert_eq!(blink(1.5), 0.0);
        assert!((blink(BLINK_PERIOD + 0.22) - 1.0).abs() < 1e-4);
        for step in 0..360 {
            let value = blink(step as f32 * 0.01);
            assert!(
                (0.0..=1.0).contains(&value),
                "blink({}) = {value}",
                step as f32 * 0.01
            );
        }
    }

    #[test]
    fn the_eyes_look_toward_a_target_but_never_leave_the_face() {
        let center = egui::Pos2::new(100.0, 100.0);
        assert_eq!(
            gaze(0.0, Some(egui::Pos2::new(132.0, 100.0)), center, 10.0),
            egui::vec2(1.0, 0.0)
        );
        let far = gaze(0.0, Some(egui::Pos2::new(9000.0, -9000.0)), center, 10.0);
        assert_eq!(far, egui::vec2(1.0, -1.0));
        let idle = gaze(0.0, None, center, 10.0);
        assert_eq!(idle, egui::vec2(0.0, 0.3));
    }

    #[test]
    fn the_body_is_round_closed_and_symmetric() {
        let center = egui::Pos2::new(50.0, 50.0);
        let points = body_outline(center, egui::vec2(20.0, 30.0));
        // Wider at the bottom than at the same height above the center.
        let right_side = |y: f32| {
            points
                .iter()
                .filter(|point| point.x >= center.x && (point.y - y).abs() < 0.6)
                .map(|point| point.x - center.x)
                .fold(0.0, f32::max)
        };
        assert!(right_side(65.0) > right_side(35.0));
        // The outline never exceeds its box and always sits in the right half-plane pairing.
        assert!(
            points
                .iter()
                .all(|point| point.x >= center.x - 20.5 && point.x <= center.x + 20.5)
        );
        assert!(
            points
                .iter()
                .all(|point| point.y >= center.y - 30.5 && point.y <= center.y + 30.5)
        );
    }
}
