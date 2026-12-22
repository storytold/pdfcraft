//! Screen-only writing guides for handwritten annotations.

use craft::ui::runtime::env::Env;
use egui::{Color32, Painter, Stroke};

use super::PageXform;

const MAX_LINES: usize = 2048;

pub(super) fn paint(ui: &egui::Ui, painter: &Painter, xf: &PageXform, spacing_pt: f32, opacity: f32) {
    if !xf.rect.is_finite() || !xf.rect.is_positive() || !xf.ph.is_finite() || !spacing_pt.is_finite() || !opacity.is_finite() || spacing_pt <= 0.0 {
        return;
    }

    let env = Env::of(ui);
    let [r, g, b, a] = env.tokens.color.accent.solid.0;
    let alpha = (opacity.clamp(0.0, 1.0) * f32::from(a)) as u8;

    let color = Color32::from_rgba_unmultiplied(r, g, b, alpha);

    let stroke = Stroke::new(env.tokens.stroke.thin, color);

    let painter = painter.with_clip_rect(painter.clip_rect().intersect(xf.rect));

    for line in guide_segments(xf, spacing_pt) {
        painter.line_segment(line, stroke);
    }
}

/// Computes writing guide segments in screen coordinates.
fn guide_segments(xf: &PageXform, spacing_pt: f32) -> Vec<[egui::Pos2; 2]> {
    if !xf.rect.is_finite() || !xf.rect.is_positive() || !xf.ph.is_finite() || xf.ph <= 0.0 || !spacing_pt.is_finite() || spacing_pt <= 0.0 {
        return Vec::new();
    }

    let mut lines = Vec::new();

    for index in 1..=MAX_LINES {
        let y = index as f32 * spacing_pt;

        if y >= xf.ph {
            break;
        }

        let v = y / xf.ph;
        lines.push([xf.norm_to_screen(0.0, v), xf.norm_to_screen(1.0, v)]);
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2, vec2};

    fn page(zoom: f32, rot: u16) -> PageXform {
        let (w, h) = if rot % 180 == 90 { (800.0, 600.0) } else { (600.0, 800.0) };

        PageXform { rect: Rect::from_min_size(pos2(40.0, 50.0), vec2(w * zoom, h * zoom)), rot, pw: 600.0, ph: 800.0 }
    }

    #[test]
    fn guides_scale_with_zoom() {
        let normal = guide_segments(&page(1.0, 0), 24.0);
        let enlarged = guide_segments(&page(2.0, 0), 24.0);

        assert!(normal.len() > 2);
        assert_eq!(normal.len(), enlarged.len());

        let gap = normal[1][0].y - normal[0][0].y;
        let enlarged_gap = enlarged[1][0].y - enlarged[0][0].y;

        assert!(gap > 0.0);
        assert!((enlarged_gap - gap * 2.0).abs() < 0.01);
    }

    #[test]
    fn guides_follow_page_rotation() {
        for rot in [0, 90, 180, 270] {
            let xf = page(1.0, rot);
            let lines = guide_segments(&xf, 24.0);

            assert!(!lines.is_empty());

            for [start, end] in lines {
                assert!(xf.rect.expand(0.01).contains(start));
                assert!(xf.rect.expand(0.01).contains(end));

                if rot % 180 == 90 {
                    assert!((start.x - end.x).abs() < 0.01);
                    assert!((start.y - end.y).abs() > 0.0);
                } else {
                    assert!((start.y - end.y).abs() < 0.01);
                    assert!((start.x - end.x).abs() > 0.0);
                }
            }
        }
    }

    #[test]
    fn guides_reject_invalid_spacing_and_geometry() {
        let xf = page(1.0, 0);

        for spacing in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(guide_segments(&xf, spacing).is_empty());
        }

        assert!(guide_segments(&page(0.0, 0), 24.0).is_empty());

        let mut invalid = xf;
        invalid.ph = f32::NAN;

        assert!(guide_segments(&invalid, 24.0).is_empty());
    }

    #[test]
    fn guides_bound_dense_output() {
        let xf = page(1.0, 0);
        let lines = guide_segments(&xf, 0.001);

        assert!(!lines.is_empty());
        assert!(lines.len() <= MAX_LINES);
    }
}
