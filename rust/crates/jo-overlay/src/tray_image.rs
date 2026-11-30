//! The tray icon: just the count, no badge behind it. Rendered at the exact
//! small-icon size the taskbar uses (16 px at 100%, 20 at 125%, 24 at 150%,
//! 32 at 200%) so Windows never rescales it. Digits use Bahnschrift Bold
//! (condensed for two digits; Segoe UI Bold / Arial Bold if it is missing),
//! filling the icon with their cap height on whole pixels and centred on
//! both axes. White on a dark taskbar, near-black on a light one, red while
//! alerting.

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, OutlinedGlyph, PxScale, ScaleFont, VariableFont, point};
use tiny_skia::{Paint, Pixmap, Transform};

/// The large rendering (tests and any caller without a DPI).
#[cfg(test)]
pub const SIZE: u32 = 128;
/// Jira blue and alert red: the app icon's colours.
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

/// Digit colour for the taskbar's mode.
pub fn ink_colour(alert: bool, light_taskbar: bool) -> [u8; 3] {
    match (alert, light_taskbar) {
        (false, false) => [255, 255, 255],
        (false, true) => [26, 26, 26],
        // Reds that keep > 4.5:1 against the dark and light taskbars.
        (true, false) => [255, 110, 110],
        (true, true) => [190, 20, 20],
    }
}

/// The icon as straight (non-premultiplied) RGBA, `SIZE`x`SIZE`, for a dark
/// taskbar.
#[cfg(test)]
pub fn render(count: u64, alert: bool) -> Vec<u8> {
    render_at(count, alert, SIZE, false)
}

/// The icon as straight RGBA, `size`x`size` pixels.
pub fn render_at(count: u64, alert: bool, size: u32, light_taskbar: bool) -> Vec<u8> {
    let size = size.max(8);
    let mut pixmap = Pixmap::new(size, size).expect("non-zero size");
    let s = size as f32;
    let colour = ink_colour(alert, light_taskbar);
    if let Some((bytes, variable)) = font_bytes() {
        let small = size < 24;
        let text = if count >= 100 && small { "99".to_owned() } else { badge_text(count) };
        // Bahnschrift's width axis gives a few near-identical cuts; one of
        // them usually has the pixel width that centres exactly.
        let widths: &[f32] = match (variable, text.len() >= 2) {
            (false, _) => &[0.0],
            (true, true) => &[75.0, 80.0, 85.0],
            (true, false) => &[100.0, 94.0, 88.0],
        };
        let fonts: Vec<FontRef<'_>> = widths
            .iter()
            .filter_map(|w| {
                let mut font = FontRef::try_from_slice(bytes).ok()?;
                if variable {
                    font.set_variation(b"wght", 700.0);
                    font.set_variation(b"wdth", *w);
                }
                Some(font)
            })
            .collect();
        let more = count >= 100 && small;
        let arm = (s / 16.0).round().max(1.0);
        let ink = draw_text(&mut pixmap, &fonts, &text, colour, if more { arm * 2.0 + 1.0 } else { 0.0 });
        if more {
            plus(&mut pixmap, ink, arm, colour);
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

/// Digits filling the icon: as tall as fits (cap height on a whole number of
/// pixels) and no wider than the icon, centred on whole pixels. Returns the
/// ink rectangle `(x0, y0, x1, y1)`. `reserve` keeps that many pixels free to
/// the right of the digits.
fn draw_text(
    pixmap: &mut Pixmap,
    fonts: &[FontRef<'_>],
    text: &str,
    colour: [u8; 3],
    reserve: f32,
) -> (f32, f32, f32, f32) {
    let size = pixmap.width() as f32;
    let side = pixmap.width() as i32;
    // Centre on the pixels actually drawn, not the glyphs' rounded boxes:
    // those over-report by up to a pixel and left the digits sitting right
    // of centre. Whole-pixel offsets keep the digits sharp; when the ink's
    // width or height has the wrong parity for the icon (which forces a
    // half-pixel offset), one pixel smaller usually centres exactly.
    let mut best: Option<(Ink, (i32, i32, f32))> = None;
    'search: for (step, font) in (0..4).flat_map(|step| fonts.iter().map(move |f| (step, f))) {
        // Measure at a reference scale, then scale to the box.
        let (_, ink, _) = layout(font, text, PxScale::from(100.0));
        let (iw, ih) = ((ink.max.x - ink.min.x).max(1.0), (ink.max.y - ink.min.y).max(1.0));
        // A pixel of air on each side so neighbouring tray icons don't touch.
        let inner = size - 2.0;
        let max_h = (inner * if text.len() >= 3 { 0.62 } else { 0.92 }).round().max(5.0);
        let k = (max_h / ih).min((inner - reserve) / iw);
        // A whole-pixel cap height keeps horizontal stems and the top crisp.
        let cap = (ih * k).floor().max(5.0);
        // Smaller sizes only while the digits still fill most of the icon.
        let candidate = cap - step as f32;
        if candidate < 5.0 || (step > 0 && candidate < (cap * 0.85).ceil().max((size / 2.0).ceil())) {
            continue;
        }
        let ink = rasterise(font, text, PxScale::from(100.0 * candidate / ih));
        if ink.visible.is_none() {
            continue;
        }
        let (dx, dy, residual) = ink.offset(size - reserve, size);
        if best.as_ref().is_none_or(|(_, (_, _, r))| residual < *r - 0.05) {
            best = Some((ink, (dx, dy, residual)));
        }
        if residual < 0.1 {
            break 'search;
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
            // Premultiplied colour "over" whatever is there.
            for (k, channel) in data[i..i + 4].iter_mut().enumerate() {
                let value = if k < 3 { f32::from(colour[k]) } else { 255.0 };
                *channel = (value * c + f32::from(*channel) * (1.0 - c)).round() as u8;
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
}

impl Ink {
    /// Whole-pixel offset for a `w`x`h` box, and how far (in pixels) it
    /// stays off centre. The pixels that read as ink (coverage at least half)
    /// are centred, on both axes: that is what the eye judges in a 16 px icon.
    /// Shifts are whole pixels, so nothing blurs; a box whose width or height
    /// has the wrong parity leaves half a pixel, which the caller avoids by
    /// trying a slightly smaller size.
    fn offset(&self, w: f32, h: f32) -> (i32, i32, f32) {
        let (l, t, r, b) = match self.visible {
            Some((x0, y0, x1, y1)) => (x0 as f32, y0 as f32, (x1 + 1) as f32, (y1 + 1) as f32),
            None => self.exact,
        };
        let ideal_x = w / 2.0 - (l + r) / 2.0;
        let dx = ideal_x.round();
        let ideal_y = h / 2.0 - (t + b) / 2.0;
        let dy = ideal_y.round();
        (dx as i32, dy as i32, (ideal_x - dx).abs() + (ideal_y - dy).abs())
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
    Ink { coverage, width, visible, exact }
}

/// A small "+" beside the digits' top (more than 99, at sizes too small for
/// "99+" to be legible).
fn plus(pixmap: &mut Pixmap, ink: (f32, f32, f32, f32), arm: f32, colour: [u8; 3]) {
    let size = pixmap.width() as f32;
    let cx = (ink.2 + 1.0 + arm).round();
    let cy = (ink.1 + arm).round();
    let mut paint = Paint::default();
    paint.set_color_rgba8(colour[0], colour[1], colour[2], 255);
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
    fn just_the_number_in_the_taskbar_colour() {
        let plain = render(0, false);
        assert_eq!(px(&plain, SIZE, 0, 0)[3], 0, "no badge: the corners are transparent");
        assert_eq!(px(&plain, SIZE, 0, SIZE / 2)[3], 0, "no disc at the edge either");
        let opaque = plain.chunks(4).filter(|p| p[3] == 255).count();
        assert!(opaque > 300, "the digit itself is drawn ({opaque} px)");
        assert!(plain.chunks(4).filter(|p| p[3] > 0).all(|p| p[0] > 200), "white on a dark taskbar");
        let light = render_at(5, false, 32, true);
        assert!(light.chunks(4).filter(|p| p[3] == 255).all(|p| p[0] < 60), "near-black on a light taskbar");
        let red = render_at(5, true, 32, false);
        assert!(red.chunks(4).filter(|p| p[3] == 255).all(|p| p[0] == 255 && p[1] == 110), "red while alerting");
    }

    #[test]
    fn tray_sizes_follow_the_display_scale() {
        assert_eq!([96, 120, 144, 192].map(size_for_dpi), [16, 20, 24, 32]);
        assert_eq!(size_for_dpi(0), 16, "an unreadable DPI is 100%");
        for size in [16, 20, 24, 32] {
            for count in [0, 7, 42, 100, 99_999] {
                for light in [false, true] {
                    assert_eq!(render_at(count, count > 50, size, light).len(), (size * size * 4) as usize);
                }
            }
        }
    }

    /// Bounding box of the pixels that read as ink `(x0, y0, x1, y1)`.
    fn ink(rgba: &[u8], size: u32) -> (u32, u32, u32, u32) {
        let (mut x0, mut y0, mut x1, mut y1) = (size, size, 0, 0);
        for y in 0..size {
            for x in 0..size {
                if px(rgba, size, x, y)[3] >= 128 {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        (x0, y0, x1, y1)
    }

    #[test]
    fn small_counts_fill_the_icon_and_stay_centred() {
        let (mut exact, mut total) = (0, 0);
        for size in [16, 20, 24, 32] {
            for count in (0..100).chain([3, 8, 47]) {
                let (x0, y0, x1, y1) = ink(&render_at(count, false, size, false), size);
                let (w, h) = (x1 + 1 - x0, y1 + 1 - y0);
                if [3, 8, 47].contains(&count) {
                    assert!(h * 3 >= size * 2, "{count} at {size}px fills most of the icon's height ({h})");
                    assert!(w * 4 >= size, "{count} at {size}px is wide enough to read ({w})");
                }
                // Centred to within half a pixel (whole-pixel placement keeps it sharp).
                let (left, right) = (x0, size - 1 - x1);
                if left == right && y0 == size - 1 - y1 {
                    exact += 1;
                }
                total += 1;
                let (top, bottom) = (y0, size - 1 - y1);
                assert!(
                    left.abs_diff(right) <= 1 && top.abs_diff(bottom) <= 1,
                    "{count} at {size}px: l{left} r{right} t{top} b{bottom}"
                );
            }
        }
        assert!(exact * 100 >= total * 97, "nearly every count sits exactly in the middle ({exact} of {total})");
        // More than 99 at 16 px: "99" plus a corner "+", inside the icon.
        let (x0, _, x1, _) = ink(&render_at(250, true, 16, false), 16);
        assert!(x0 >= 1 && x1 <= 14);
    }
}
