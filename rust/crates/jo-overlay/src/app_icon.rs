//! The app icon: a rounded square in the tray badge's blue with three white
//! list rows and a small red badge (no text), drawn with tiny-skia so every
//! size is rendered, not scaled. Rows snap to whole pixels at each size, so
//! the icon stays crisp at 16 px. Used for the notification cards' and quick
//! view's headers, and written to `jira-overlay/assets/app.ico` by the
//! `app_icon` example (deterministic: same bytes every run).

use std::sync::{Arc, OnceLock};

use eframe::egui::{IconData, ViewportBuilder};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, SpreadMode, Transform,
};

use crate::tray_image::{ALERT_RED, BLUE};

/// The sizes the `.ico` carries.
pub const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// A lighter blue the background fades from at the top (large sizes only).
const BLUE_TOP: [u8; 3] = [26, 110, 224];

/// A viewport with the same icon as the executable, at every entry point.
pub fn viewport() -> ViewportBuilder {
    static ICON: OnceLock<Arc<IconData>> = OnceLock::new();
    let icon = ICON.get_or_init(|| Arc::new(IconData { rgba: rgba(64), width: 64, height: 64 }));
    ViewportBuilder::default().with_icon(icon.clone())
}

/// A rounded rectangle path.
fn rounded(x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
    // Circular corners from cubic arcs (k = 0.5523: a quarter circle).
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    pb.close();
    pb.finish()
}

fn solid(rgb: [u8; 3]) -> Paint<'static> {
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
    paint
}

/// The icon at `size`×`size` pixels (premultiplied, as tiny-skia keeps it).
pub fn pixmap(size: u32) -> Pixmap {
    let size = size.max(8);
    let mut pixmap = Pixmap::new(size, size).expect("non-zero size");
    let s = size as f32;
    // Layout on a 16-unit grid, scaled to the size.
    let u = s / 16.0;
    let fill = |pixmap: &mut Pixmap, path: Option<tiny_skia::Path>, paint: &Paint<'_>| {
        if let Some(path) = path {
            pixmap.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
        }
    };

    // The square: flat at small sizes, a barely-there vertical fade above.
    let mut back = solid(BLUE);
    if size >= 32 {
        let top = Color::from_rgba8(BLUE_TOP[0], BLUE_TOP[1], BLUE_TOP[2], 255);
        let bottom = Color::from_rgba8(BLUE[0], BLUE[1], BLUE[2], 255);
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, s),
            vec![GradientStop::new(0.0, top), GradientStop::new(1.0, bottom)],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            back.shader = shader;
        }
    }
    fill(&mut pixmap, rounded(0.0, 0.0, s, s, 3.5 * u), &back);

    // Three rows: whole pixels at every size so their edges stay sharp.
    let px = |v: f32| (v * u).round();
    let bar_h = px(2.0).max(1.0);
    let white = solid([255, 255, 255]);
    let rows = [(6.0, 8.0), (9.0, 13.0), (12.0, 10.0)]; // (top, right end) in grid units
    for (top, right) in rows {
        let (x0, y0) = (px(3.0), px(top));
        let x1 = px(right);
        let radius = if size >= 32 { bar_h / 2.0 } else { 0.0 };
        fill(&mut pixmap, rounded(x0, y0, x1, y0 + bar_h, radius), &white);
    }

    // The badge: a red disc with a white ring, top right, clear of row one.
    let (cx, cy) = (px(12.0), px(4.0));
    let ring = 3.0 * u;
    let dot = (ring - u.max(1.0)).max(1.5);
    let circle = |r: f32| PathBuilder::from_circle(cx, cy, r);
    fill(&mut pixmap, circle(ring), &white);
    fill(&mut pixmap, circle(dot), &solid(ALERT_RED));
    pixmap
}

/// The icon as straight (non-premultiplied) RGBA.
pub fn rgba(size: u32) -> Vec<u8> {
    pixmap(size)
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

/// The 256 px preview as a PNG.
pub fn png(size: u32) -> Vec<u8> {
    pixmap(size).encode_png().unwrap_or_default()
}

/// One size as an ICO "BMP" entry: a 32-bit BGRA DIB (height doubled, rows
/// bottom-up) and its 1-bit AND mask.
fn dib(size: u32) -> Vec<u8> {
    let rgba = rgba(size);
    let n = size as usize;
    let mut out = Vec::with_capacity(40 + n * n * 4 + n * n.div_ceil(32) * 4);
    let header: [u32; 10] = [40, size, size * 2, 0, 0, 0, 0, 0, 0, 0];
    for (i, v) in header.iter().enumerate() {
        match i {
            // biPlanes (u16) and biBitCount (u16) share the fourth word.
            3 => {
                out.extend_from_slice(&1u16.to_le_bytes());
                out.extend_from_slice(&32u16.to_le_bytes());
            }
            _ => out.extend_from_slice(&v.to_le_bytes()),
        }
    }
    for y in (0..n).rev() {
        for x in 0..n {
            let i = (y * n + x) * 4;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    // The AND mask: all zero (the alpha channel carries the shape).
    let mask_row = n.div_ceil(32) * 4;
    out.extend(std::iter::repeat_n(0u8, mask_row * n));
    out
}

/// The multi-size `.ico`: BMP entries up to 64 px, PNG for 256 px (what
/// Windows' own icons do).
pub fn ico() -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = ICO_SIZES.iter().map(|&s| (s, if s >= 256 { png(s) } else { dib(s) })).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for (size, data) in &images {
        let side = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in images {
        out.extend_from_slice(&data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn the_icon_reads_at_sixteen_pixels() {
        let icon = rgba(16);
        assert_eq!(icon.len(), 16 * 16 * 4);
        // Blue background inside, white rows on whole pixels, a red badge.
        assert_eq!(px(&icon, 16, 2, 14), [BLUE[0], BLUE[1], BLUE[2], 255]);
        assert_eq!(px(&icon, 16, 4, 9), [255, 255, 255, 255], "row two is solid white");
        assert_eq!(px(&icon, 16, 4, 8), [BLUE[0], BLUE[1], BLUE[2], 255], "with a clean gap above it");
        let [r, g, b, _] = px(&icon, 16, 12, 4);
        assert!(r > 150 && g < 90 && b < 90, "the badge is red: {r},{g},{b}");
        assert!(px(&icon, 16, 0, 0)[3] < 200, "rounded corners");
    }

    #[test]
    fn every_size_renders_and_the_ico_is_well_formed() {
        for size in ICO_SIZES {
            let icon = rgba(size);
            assert_eq!(icon.len() as u32, size * size * 4);
            let white = icon.chunks(4).filter(|p| p[0] > 245 && p[1] > 245 && p[2] > 245 && p[3] == 255).count();
            assert!(white as u32 >= size * size / 12, "{size}px has visible rows ({white})");
        }
        let ico = ico();
        assert_eq!(&ico[..4], &[0, 0, 1, 0], "an icon resource");
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]) as usize, ICO_SIZES.len());
        for (i, size) in ICO_SIZES.iter().enumerate() {
            let e = &ico[6 + i * 16..6 + (i + 1) * 16];
            assert_eq!(u32::from(e[0]), if *size >= 256 { 0 } else { *size });
            let len = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
            let at = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
            assert!(at + len <= ico.len());
            if *size >= 256 {
                assert_eq!(&ico[at + 1..at + 4], b"PNG");
            } else {
                assert_eq!(u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]), 40);
            }
        }
        assert_eq!(ico, super::ico(), "deterministic");
    }
}
