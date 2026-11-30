//! The tray badge: a disc in Jira blue (alert red) with the count in white,
//! rendered at the exact small-icon size the taskbar uses (16 px at 100%,
//! 20 at 125%, 24 at 150%, 32 at 200%) so Windows never rescales it. Digits
//! use Bahnschrift Bold (condensed for two digits, Segoe UI Bold / Arial
//! Bold if it is missing), sized to fill the disc with their cap height on
//! whole pixels; a thin dark rim keeps the disc readable on a light taskbar.

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, OutlinedGlyph, PxScale, ScaleFont, VariableFont, point};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

/// The large rendering (tests and any caller without a DPI).
#[cfg(test)]
pub const SIZE: u32 = 128;
pub const BLUE: [u8; 3] = [0, 82, 204];
/// A brighter red than the original (220, 80, 60): it reads as "alert" at
/// 16 px against both taskbar colours, and white digits on it stay > 4:1.
pub const ALERT_RED: [u8; 3] = [214, 38, 38];

/// What the badge says (the full text; small sizes draw "99" and a plus).
pub fn badge_text(count: u64) -> String {
    if count < 100 { count.to_string() } else { "99+".to_owned() }
}

/// The small-icon size (px) for a display at `dpi`, as Windows computes it
/// when the system metric can't be read.
pub fn size_for_dpi(dpi: u32) -> u32 {
    (16 * dpi.max(96)).div_ceil(96).clamp(16, 64)
}

/// Bahnschrift (variable: weight and width set per badge), else a static bold.
fn font_bytes() -> Option<(&'static [u8], bool)> {
    static FONT: OnceLock<Option<(&'static [u8], bool)>> = OnceLock::new();
    *FONT.get_or_init(|| {
        if let Some(b) = crate::theme::system_font(&["bahnschrift.ttf"]).filter(|b| FontRef::try_from_slice(b).is_ok())
        {
            return Some((b, true));
        }
        ["segoeuib.ttf", "arialbd.ttf", "arial.ttf"].iter().find_map(|name| {
            crate::theme::system_font(&[name]).filter(|b| FontRef::try_from_slice(b).is_ok()).map(|b| (b, false))
        })
    })
}

/// The badge as straight (non-premultiplied) RGBA, `SIZE`×`SIZE`.
#[cfg(test)]
pub fn render(count: u64, alert: bool) -> Vec<u8> {
    render_at(count, alert, SIZE)
}

/// The badge as straight RGBA, `size`×`size` pixels.
pub fn render_at(count: u64, alert: bool, size: u32) -> Vec<u8> {
    let size = size.max(8);
    let mut pixmap = Pixmap::new(size, size).expect("non-zero size");
    let s = size as f32;
    let rim = (s / 16.0).max(1.0);
    let [r, g, b] = if alert { ALERT_RED } else { BLUE };
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    let disc =
        |inset: f32| tiny_skia::Rect::from_ltrb(inset, inset, s - inset, s - inset).and_then(PathBuilder::from_oval);
    // A dark rim (half-transparent), then the coloured disc inside it.
    paint.set_color_rgba8(0, 0, 0, 120);
    if let Some(outer) = disc(0.0) {
        pixmap.fill_path(&outer, &paint, FillRule::Winding, Transform::identity(), None);
    }
    paint.set_color_rgba8(r, g, b, 255);
    if let Some(inner) = disc(rim * 0.75) {
        pixmap.fill_path(&inner, &paint, FillRule::Winding, Transform::identity(), None);
    }
    if let Some((bytes, variable)) = font_bytes()
        && let Ok(mut font) = FontRef::try_from_slice(bytes)
    {
        let small = size < 24;
        let text = if count >= 100 && small { "99".to_owned() } else { badge_text(count) };
        if variable {
            font.set_variation(b"wght", 700.0);
            font.set_variation(b"wdth", if text.len() >= 2 { 75.0 } else { 100.0 });
        }
        let more = count >= 100 && small;
        let arm = (s / 16.0).round().max(1.0);
        let ink = draw_text(&mut pixmap, &font, &text, rim, if more { arm * 2.0 + 1.0 } else { 0.0 });
        if more {
            plus(&mut pixmap, ink, arm);
        }
    }
    pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

/// Lay `text` out at `scale` and return its outlines and ink bounds.
fn layout(
    font: &FontRef<'_>,
    text: &str,
    scale: PxScale,
) -> (Vec<OutlinedGlyph>, ab_glyph::Rect, Option<ab_glyph::Rect>) {
    let scaled = font.as_scaled(scale);
    let mut caret = 0.0_f32;
    let mut previous = None;
    let mut outlines = Vec::new();
    let mut exact: Option<ab_glyph::Rect> = None;
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(prev) = previous {
            caret += scaled.kern(prev, id);
        }
        let glyph = id.with_scale_and_position(scale, point(caret, scaled.ascent()));
        caret += scaled.h_advance(id);
        previous = Some(id);
        if let Some(outline) = font.outline(id) {
            // Unscaled outline bounds are y-up; place them exactly (no
            // rounding) at this glyph's pen position.
            let (hx, vy) = (scaled.h_scale_factor(), scaled.v_scale_factor());
            let b = ab_glyph::Rect {
                min: point(glyph.position.x + outline.bounds.min.x * hx, glyph.position.y - outline.bounds.max.y * vy),
                max: point(glyph.position.x + outline.bounds.max.x * hx, glyph.position.y - outline.bounds.min.y * vy),
            };
            exact = Some(match exact {
                None => b,
                Some(e) => ab_glyph::Rect {
                    min: point(e.min.x.min(b.min.x), e.min.y.min(b.min.y)),
                    max: point(e.max.x.max(b.max.x), e.max.y.max(b.max.y)),
                },
            });
        }
        if let Some(outlined) = font.outline_glyph(glyph) {
            outlines.push(outlined);
        }
    }
    let mut bounds = ab_glyph::Rect::default();
    for (i, o) in outlines.iter().enumerate() {
        let b = o.px_bounds();
        if i == 0 {
            bounds = b;
        } else {
            bounds.min.x = bounds.min.x.min(b.min.x);
            bounds.min.y = bounds.min.y.min(b.min.y);
            bounds.max.x = bounds.max.x.max(b.max.x);
            bounds.max.y = bounds.max.y.max(b.max.y);
        }
    }
    (outlines, bounds, exact)
}

/// White digits filling the disc: as tall as fits (cap height on a whole
/// number of pixels, ~60% of the icon) and no wider than the disc's chord,
/// centred on whole pixels. Returns the ink rectangle `(x0, y0, x1, y1)`.
/// `reserve` keeps that many pixels free to the right of the digits.
fn draw_text(pixmap: &mut Pixmap, font: &FontRef<'_>, text: &str, rim: f32, reserve: f32) -> (f32, f32, f32, f32) {
    let size = pixmap.width() as f32;
    // Measure at a reference scale, then scale to the box.
    let reference = PxScale::from(100.0);
    let (_, ink, _) = layout(font, text, reference);
    let (iw, ih) = ((ink.max.x - ink.min.x).max(1.0), (ink.max.y - ink.min.y).max(1.0));
    let inner = size - 2.0 * rim;
    let max_h = (inner * if text.len() >= 3 { 0.46 } else { 0.70 }).round().max(5.0);
    let max_w = inner * if text.len() >= 3 { 0.86 } else { 0.84 } - reserve;
    let k = (max_h / ih).min(max_w / iw);
    // A whole-pixel cap height keeps horizontal stems and the top crisp.
    let cap = (ih * k).floor().max(5.0);
    let side = pixmap.width() as i32;
    // Centre on the pixels actually drawn, not the glyphs' rounded boxes:
    // those over-report by up to a pixel and left the digits sitting right
    // of centre. Whole-pixel offsets keep the digits sharp; when the ink's
    // width or height has the wrong parity for the icon (which forces a
    // half-pixel offset), one pixel smaller usually centres exactly.
    let mut best: Option<(Ink, (i32, i32, f32))> = None;
    // The smaller size is only tried while the digits still fill half the icon.
    let floor_cap = (side as f32 / 2.0).ceil();
    for candidate in [cap, cap - 1.0].into_iter().filter(|c| *c >= 5.0 && (*c == cap || *c >= floor_cap)) {
        let ink = rasterise(font, text, PxScale::from(100.0 * candidate / ih));
        if ink.visible.is_none() {
            continue;
        }
        let (dx, dy, residual) = ink.offset(size - reserve, size);
        if best.as_ref().is_none_or(|(_, (_, _, r))| residual < *r - 0.05) {
            best = Some((ink, (dx, dy, residual)));
        }
        if residual < 0.1 {
            break;
        }
    }
    let Some((ink, (dx, dy, _))) = best else { return (0.0, 0.0, 0.0, 0.0) };
    let (x0, y0, x1, y1) = ink.visible.expect("chosen candidates have ink");
    let width = pixmap.width() as usize;
    let data = pixmap.data_mut();
    for (y, row) in ink.coverage.chunks(ink.width).enumerate() {
        for (x, c) in row.iter().enumerate() {
            let (px, py) = (x as i32 + dx, y as i32 + dy);
            if *c <= 0.0 || !(0..side).contains(&px) || !(0..side).contains(&py) {
                continue;
            }
            let i = (py as usize * width + px as usize) * 4;
            let c = c.clamp(0.0, 1.0);
            // Premultiplied white "over" whatever is there.
            for channel in &mut data[i..i + 4] {
                *channel = (255.0 * c + f32::from(*channel) * (1.0 - c)).round() as u8;
            }
        }
    }
    ((x0 + dx) as f32, (y0 + dy) as f32, (x1 + dx + 1) as f32, (y1 + dy + 1) as f32)
}

/// Text rasterised into a local coverage grid, with the box of the pixels
/// that read as ink (coverage at least half).
struct Ink {
    coverage: Vec<f32>,
    width: usize,
    visible: Option<(i32, i32, i32, i32)>,
    /// Exact outline bounds in this grid's coordinates `(l, t, r, b)`.
    exact: (f32, f32, f32, f32),
    /// Rows holding solid ink (coverage ≥ 0.8): the edges the eye sees.
    solid_rows: Option<(i32, i32)>,
}

impl Ink {
    /// Whole-pixel offset for a `w`×`h` box, and how far (in pixels) it
    /// stays off horizontal centre. Horizontally the exact outline is
    /// centred (rounded glyph boxes left digits a pixel right of centre);
    /// vertically the solid rows are, since soft anti-aliased curve tops
    /// read as empty at 16 px. Shifts are whole pixels, so nothing blurs.
    fn offset(&self, w: f32, h: f32) -> (i32, i32, f32) {
        let (l, t, r, b) = self.exact;
        let ideal_x = w / 2.0 - (l + r) / 2.0;
        let dx = ideal_x.round();
        let dy = match self.solid_rows {
            Some((y0, y1)) => ((h - (y1 - y0 + 1) as f32) / 2.0 - y0 as f32).round(),
            None => (h / 2.0 - (t + b) / 2.0).round(),
        };
        (dx as i32, dy as i32, (ideal_x - dx).abs())
    }
}

fn rasterise(font: &FontRef<'_>, text: &str, scale: PxScale) -> Ink {
    let (outlines, bounds, exact) = layout(font, text, scale);
    let (ox, oy) = (bounds.min.x.floor(), bounds.min.y.floor());
    let exact = exact.map_or((0.0, 0.0, 0.0, 0.0), |e| (e.min.x - ox, e.min.y - oy, e.max.x - ox, e.max.y - oy));
    let width = (bounds.max.x.ceil() - ox).max(1.0) as usize + 1;
    let height = (bounds.max.y.ceil() - oy).max(1.0) as usize + 1;
    let mut coverage = vec![0.0_f32; width * height];
    for o in &outlines {
        let b = o.px_bounds();
        o.draw(|x, y, c| {
            let gx = (b.min.x - ox) as usize + x as usize;
            let gy = (b.min.y - oy) as usize + y as usize;
            if gx < width && gy < height {
                let cell = &mut coverage[gy * width + gx];
                *cell = (*cell + c).min(1.0);
            }
        });
    }
    let mut visible: Option<(i32, i32, i32, i32)> = None;
    for (i, c) in coverage.iter().enumerate() {
        if *c >= 0.5 {
            let (x, y) = ((i % width) as i32, (i / width) as i32);
            visible = Some(match visible {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    let mut solid_rows: Option<(i32, i32)> = None;
    for (i, c) in coverage.iter().enumerate() {
        if *c >= 0.8 {
            let y = (i / width) as i32;
            solid_rows = Some(solid_rows.map_or((y, y), |(a, b)| (a.min(y), b.max(y))));
        }
    }
    Ink { coverage, width, visible, exact, solid_rows }
}

/// A small white "+" beside the digits' top (more than 99, at sizes too
/// small for "99+" to be legible).
fn plus(pixmap: &mut Pixmap, ink: (f32, f32, f32, f32), arm: f32) {
    let size = pixmap.width() as f32;
    let cx = (ink.2 + 1.0 + arm).round();
    let cy = (ink.1 + arm).round();
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    let thick = (size / 16.0).round().max(1.0);
    let bar = |x: f32, y: f32, w: f32, h: f32| tiny_skia::Rect::from_xywh(x, y, w, h);
    for r in [bar(cx - arm, cy - thick / 2.0, arm * 2.0, thick), bar(cx - thick / 2.0, cy - arm, thick, arm * 2.0)]
        .into_iter()
        .flatten()
    {
        pixmap.fill_rect(r, &paint, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn badge_renders_for_any_count() {
        for count in [0, 1, 9, 10, 99, 100, 999, 1000, 99999] {
            let rgba = render(count, count > 0);
            assert_eq!(rgba.len(), (SIZE * SIZE * 4) as usize, "{count}");
        }
        assert_eq!(badge_text(99), "99");
        assert_eq!(badge_text(100), "99+");
    }

    #[test]
    fn colours_and_text() {
        let blue = render(0, false);
        assert_eq!(px(&blue, SIZE, 0, 0)[3], 0, "transparent outside the circle");
        assert_eq!(px(&blue, SIZE, 20, 64), [0, 82, 204, 255]);
        let red = render(5, true);
        assert_eq!(px(&red, SIZE, 20, 64), [214, 38, 38, 255]);
        let white = red.chunks(4).filter(|p| p[0] > 250 && p[1] > 250 && p[2] > 250).count();
        assert!(white > 100, "the count is drawn in white ({white} px)");
    }

    #[test]
    fn tray_sizes_follow_the_display_scale() {
        assert_eq!([96, 120, 144, 192].map(size_for_dpi), [16, 20, 24, 32]);
        assert_eq!(size_for_dpi(0), 16, "an unreadable DPI is 100%");
        for size in [16, 20, 24, 32] {
            for count in [0, 7, 42, 100, 99_999] {
                assert_eq!(render_at(count, count > 50, size).len(), (size * size * 4) as usize);
            }
        }
    }

    /// White-ish pixels' bounding box `(x0, y0, x1, y1)`.
    fn ink(rgba: &[u8], size: u32) -> (u32, u32, u32, u32) {
        let (mut x0, mut y0, mut x1, mut y1) = (size, size, 0, 0);
        for y in 0..size {
            for x in 0..size {
                let [r, g, b, _] = px(rgba, size, x, y);
                if r > 200 && g > 200 && b > 200 {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        (x0, y0, x1, y1)
    }

    #[test]
    fn small_counts_fill_the_icon_and_stay_centred() {
        for size in [16, 20, 24, 32] {
            for count in (0..100).chain([3, 8, 47]) {
                let (x0, y0, x1, y1) = ink(&render_at(count, false, size), size);
                let (w, h) = (x1 + 1 - x0, y1 + 1 - y0);
                if [3, 8, 47].contains(&count) {
                    assert!(h * 2 >= size, "{count} at {size}px is at least half the icon tall ({h})");
                    assert!(w * 4 >= size, "{count} at {size}px is wide enough to read ({w})");
                }
                // Centred to within half a pixel (whole-pixel placement keeps it sharp).
                let (left, right) = (x0, size - 1 - x1);
                let (top, bottom) = (y0, size - 1 - y1);
                assert!(
                    left.abs_diff(right) <= 1 && top.abs_diff(bottom) <= 1,
                    "{count} at {size}px: l{left} r{right} t{top} b{bottom}"
                );
            }
        }
        // More than 99 at 16 px: "99" plus a corner "+", still inside the disc.
        let (x0, _, x1, _) = ink(&render_at(250, true, 16), 16);
        assert!(x0 >= 1 && x1 <= 14);
    }

    #[test]
    fn the_rim_reads_on_a_light_taskbar() {
        let rgba = render_at(5, false, 16);
        let edge = px(&rgba, 16, 0, 8);
        assert!(edge[3] > 60 && edge[2] < 120, "a dark, visible rim at the edge: {edge:?}");
    }
}
