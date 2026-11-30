//! Small hand-drawn widgets: flat labels that act as buttons, vector icon
//! buttons, section headers, the "glass" surfaces, gauges and skeletons,
//! plus the outlined checkbox and radio button the Settings panel and
//! pickers use.

use std::f32::consts::{PI, TAU};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Mesh, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, Widget, WidgetInfo, emath::TSTransform, pos2, vec2,
};

use crate::theme::{self, Icon, c};

pub fn text_size(ui: &Ui, text: &str, font: &FontId) -> Vec2 {
    ui.painter().layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE).size()
}

/// `text` cut with an ellipsis to fit `max_width` in `font`.
pub fn elided(ui: &Ui, text: &str, font: &FontId, max_width: f32) -> String {
    crate::util::elide(text, max_width, |t| text_size(ui, t, font).x)
}

/// Mark a hand-drawn widget for screen readers (and tests).
pub fn describe(resp: &Response, kind: Role, label: &str) {
    let enabled = resp.enabled();
    let label = label.to_owned();
    resp.widget_info(move || WidgetInfo::labeled(kind, enabled, label.clone()));
}

/// How far a widget's hover highlight has faded in (eased, 120 ms).
pub fn hover_t(ui: &Ui, resp: &Response) -> f32 {
    ui.ctx().animate_bool_with_time(resp.id.with("hover-t"), resp.hovered(), theme::secs(0.12))
}

/// A text label that behaves like a button: its colour and a rounded chip
/// background fade in on hover, and darken while pressed.
pub struct Clickable<'a> {
    pub text: &'a str,
    pub font: FontId,
    pub color: Color32,
    pub hover_color: Color32,
    pub bg: Option<Color32>,
    pub hover_bg: Option<Color32>,
    pub pad: Vec2,
    /// Accessible name (defaults to the text).
    pub label: Option<&'a str>,
    /// The smallest hit target (footer icons get ~28 px squares).
    pub min_size: Vec2,
}

impl<'a> Clickable<'a> {
    pub fn new(text: &'a str, font: FontId, color: Color32) -> Self {
        Self {
            text,
            font,
            color,
            hover_color: color,
            bg: None,
            hover_bg: None,
            pad: Vec2::ZERO,
            label: None,
            min_size: Vec2::ZERO,
        }
    }

    pub fn size(&self, ui: &Ui) -> Vec2 {
        (text_size(ui, self.text, &self.font) + self.pad * 2.0).max(self.min_size)
    }

    /// Draw at `rect` (already allocated by the caller's layout).
    pub fn show_at(self, ui: &mut Ui, rect: Rect, id: egui::Id) -> Response {
        let resp = ui.interact(rect, id, Sense::click());
        self.paint(ui, rect, &resp);
        resp
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let size = self.size(ui);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        self.paint(ui, rect, &resp);
        resp
    }

    fn paint(self, ui: &Ui, rect: Rect, resp: &Response) {
        let t = hover_t(ui, resp);
        let radius = CornerRadius::same(theme::R_BUTTON);
        let fill = match (self.bg, self.hover_bg) {
            (Some(bg), Some(hover)) => Some(theme::lerp(bg, hover, t)),
            (None, Some(hover)) if t > 0.0 => Some(theme::alpha(hover, t)),
            (bg, _) => bg,
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, radius, fill);
        }
        if resp.is_pointer_button_down_on() && self.hover_bg.is_some() {
            ui.painter().rect_filled(rect, radius, theme::alpha(c::accent_soft(), 0.9));
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, c::accent()), StrokeKind::Inside);
        }
        let color = theme::lerp(self.color, self.hover_color, t);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, self.text, self.font.clone(), color);
        describe(resp, Role::Button, self.label.unwrap_or(self.text));
    }
}

/// A full-width hairline with space above and below, fading out at both
/// ends.
pub fn divider(ui: &mut Ui, above: f32, below: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, above + 1.0 + below), Sense::hover());
    let y = rect.top() + above;
    let line = Rect::from_min_max(pos2(rect.left(), y), pos2(rect.right(), y + 1.0));
    let (clear, solid) = (theme::alpha(c::divider(), 0.0), c::divider());
    let edge = (width * 0.18).min(40.0);
    let p = ui.painter();
    hgradient(p, Rect::from_min_max(line.min, pos2(line.left() + edge, line.bottom())), clear, solid);
    p.rect_filled(
        Rect::from_min_max(pos2(line.left() + edge, line.top()), pos2(line.right() - edge, line.bottom())),
        CornerRadius::ZERO,
        solid,
    );
    hgradient(p, Rect::from_min_max(pos2(line.right() - edge, line.top()), line.max), solid, clear);
}

/// Letter spacing for display caps (points between letters).
pub const TRACKING: f32 = 1.4;

/// The width of `text` drawn with `spacing` points between letters.
pub fn tracked_width(p: &Painter, text: &str, font: &FontId, spacing: f32) -> f32 {
    let n = text.chars().count();
    let glyphs: f32 =
        text.chars().map(|ch| p.layout_no_wrap(ch.to_string(), font.clone(), Color32::WHITE).size().x).sum();
    glyphs + spacing * n.saturating_sub(1) as f32
}

/// Letter-spaced text (caps headings), anchored by `align` at `pos`.
pub fn tracked(p: &Painter, pos: Pos2, align: Align2, text: &str, font: &FontId, color: Color32, spacing: f32) -> Rect {
    let height = p.layout_no_wrap("A".to_owned(), font.clone(), color).size().y;
    let rect = align.anchor_size(pos, vec2(tracked_width(p, text, font, spacing), height));
    let mut x = rect.left();
    for ch in text.chars() {
        let galley = p.layout_no_wrap(ch.to_string(), font.clone(), color);
        let w = galley.size().x;
        p.galley(pos2(x, rect.top()), galley, color);
        x += w + spacing;
    }
    rect
}

/// `text` letter-spaced and cut with an ellipsis to fit `max_width`.
pub fn tracked_elided(p: &Painter, text: &str, font: &FontId, spacing: f32, max_width: f32) -> String {
    crate::util::elide(text, max_width, |t| tracked_width(p, t, font, spacing))
}

/// Settings section title: letter-spaced display caps with a short accent
/// tick, over a hairline that fades out to the right.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(theme::pt(9.0));
    let font = theme::display_cond(7.5);
    let text = title.to_uppercase();
    let size = text_size(ui, &text, &font);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
    let tick = Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, size.y * 0.72));
    ui.painter().rect_filled(tick, CornerRadius::same(2), c::accent());
    let shown = tracked_elided(ui.painter(), &text, &font, TRACKING, rect.width() - 10.0);
    tracked(
        ui.painter(),
        pos2(rect.left() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        &shown,
        &font,
        c::accent(),
        TRACKING,
    );
    describe(&resp, Role::Label, &text);
    let width = ui.available_width();
    let (line, _) = ui.allocate_exact_size(vec2(width, 7.0), Sense::hover());
    hfade(ui.painter(), line.left(), line.right(), line.top() + 3.5, c::divider());
}

/// A 1 px hairline from `x0` to `x1` at `y` that fades out to the right.
pub fn hfade(p: &Painter, x0: f32, x1: f32, y: f32, color: Color32) {
    let r = Rect::from_min_max(pos2(x0, y - 0.5), pos2(x1, y + 0.5));
    hgradient(p, r, color, theme::alpha(color, 0.0));
}

/// A flat filled button (Save, Cancel, Check for updates…): the hover fill
/// fades in, and it darkens while pressed.
pub fn flat_button(
    ui: &mut Ui,
    text: &str,
    font: FontId,
    (fg, bg, hover_bg): (Color32, Color32, Color32),
    width: Option<f32>,
    enabled: bool,
) -> Response {
    let natural = text_size(ui, text, &font) + vec2(20.0, 14.0);
    let size = vec2(width.map_or(natural.x, |w| w.max(natural.x)), natural.y.max(28.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let t = if enabled { hover_t(ui, &resp) } else { 0.0 };
    let radius = CornerRadius::same(theme::R_BUTTON);
    let mut fill = theme::lerp(bg, hover_bg, t);
    if enabled && resp.is_pointer_button_down_on() {
        fill = theme::lerp(fill, c::bg_dark(), 0.25);
    }
    ui.painter().rect_filled(rect, radius, fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, c::fg_bright()), StrokeKind::Inside);
    }
    let color = if enabled { fg } else { c::fg_dim() };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font, color);
    let resp = if enabled { resp } else { resp.on_hover_cursor(egui::CursorIcon::Default) };
    let label = text.to_owned();
    resp.widget_info(move || WidgetInfo::labeled(Role::Button, enabled, label.clone()));
    resp
}

/// A plain text label with a font and colour.
pub fn label(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(color)).wrap())
}

/// Left-aligned single line painted into an allocated rect.
pub fn line(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Rect {
    let size = text_size(ui, text, &font);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(size.x), size.y), Sense::hover());
    ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, text, font, color);
    describe(&resp, Role::Label, text.trim());
    rect
}

const BOX: f32 = 16.0;
const BOX_GAP: f32 = 8.0;

/// The label beside a box or radio, wrapped to the space left; returns the
/// widget's rect and response (clickable as a whole).
fn boxed_row(ui: &mut Ui, text: &str, font: FontId) -> (Rect, Response, std::sync::Arc<egui::Galley>) {
    let wrap = (ui.available_width() - BOX - BOX_GAP).max(40.0);
    let galley = ui.painter().layout(text.to_owned(), font, Color32::PLACEHOLDER, wrap);
    let size = vec2(BOX + BOX_GAP + galley.size().x, galley.size().y.max(BOX) + 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    (rect, resp, galley)
}

fn row_text(ui: &Ui, rect: Rect, galley: std::sync::Arc<egui::Galley>, hover: f32) {
    let color = theme::lerp(c::fg(), c::fg_bright(), hover);
    let at = pos2(rect.left() + BOX + BOX_GAP, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
}

/// An outlined checkbox: visible when unticked in both themes, an accent
/// fill with a white tick when ticked (both eased).
pub struct Check<'a> {
    value: &'a mut bool,
    text: String,
    font: Option<FontId>,
}

impl<'a> Check<'a> {
    pub fn new(value: &'a mut bool, text: impl Into<String>) -> Self {
        Self { value, text: text.into(), font: None }
    }

    pub fn font(mut self, font: FontId) -> Self {
        self.font = Some(font);
        self
    }
}

impl Widget for Check<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let font = self.font.unwrap_or_else(|| theme::regular(9.0));
        let (rect, mut resp, galley) = boxed_row(ui, &self.text, font);
        if resp.clicked() {
            *self.value = !*self.value;
            resp.mark_changed();
        }
        let (on, enabled, text) = (*self.value, ui.is_enabled(), self.text);
        resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, on, &text));
        if ui.is_rect_visible(rect) {
            let t = ui.ctx().animate_bool_with_time(resp.id.with("on-t"), on, theme::secs(0.12));
            let hover = hover_t(ui, &resp);
            let b = Rect::from_center_size(pos2(rect.left() + BOX / 2.0, rect.center().y), vec2(BOX, BOX));
            let edge = theme::lerp(theme::lerp(c::control(), c::accent_hi(), hover), c::accent(), t);
            let fill = theme::lerp(c::field(), c::accent(), t);
            let p = ui.painter();
            p.rect(b, CornerRadius::same(4), fill, Stroke::new(1.5, edge), StrokeKind::Inside);
            if t > 0.01 {
                let at = |x: f32, y: f32| pos2(b.left() + b.width() * x, b.top() + b.height() * y);
                let tick = vec![at(0.24, 0.52), at(0.42, 0.70), at(0.77, 0.32)];
                p.add(egui::Shape::line(tick, Stroke::new(2.0, theme::alpha(c::white(), t))));
            }
            if resp.has_focus() {
                p.rect_stroke(b.expand(2.0), CornerRadius::same(6), Stroke::new(1.0, c::accent()), StrokeKind::Outside);
            }
            row_text(ui, rect, galley, hover);
        }
        resp
    }
}

/// An outlined radio button: a ring that fills with an accent dot.
pub struct Radio {
    selected: bool,
    text: String,
}

impl Radio {
    pub fn new(selected: bool, text: impl Into<String>) -> Self {
        Self { selected, text: text.into() }
    }
}

impl Widget for Radio {
    fn ui(self, ui: &mut Ui) -> Response {
        let (rect, resp, galley) = boxed_row(ui, &self.text, theme::regular(9.0));
        let (on, enabled, text) = (self.selected, ui.is_enabled(), self.text);
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, on, &text));
        if ui.is_rect_visible(rect) {
            let t = ui.ctx().animate_bool_with_time(resp.id.with("on-t"), on, theme::secs(0.12));
            let hover = hover_t(ui, &resp);
            let centre = pos2(rect.left() + BOX / 2.0, rect.center().y);
            let edge = theme::lerp(theme::lerp(c::control(), c::accent_hi(), hover), c::accent(), t);
            let p = ui.painter();
            p.circle(centre, BOX / 2.0 - 0.75, c::field(), Stroke::new(1.5, edge));
            if t > 0.01 {
                p.circle_filled(centre, 4.5 * t, c::accent());
            }
            if resp.has_focus() {
                p.circle_stroke(centre, BOX / 2.0 + 2.0, Stroke::new(1.0, c::accent()));
            }
            row_text(ui, rect, galley, hover);
        }
        resp
    }
}

/// `ui.radio_value` with the outlined radio.
pub fn radio_value<V: PartialEq>(ui: &mut Ui, current: &mut V, value: V, text: impl Into<String>) -> Response {
    let mut resp = ui.add(Radio::new(*current == value, text));
    if resp.clicked() && *current != value {
        *current = value;
        resp.mark_changed();
    }
    resp
}

/// A soft drop shadow under a popup panel at `rect`.
pub fn shadow(ui: &Ui, rect: Rect) {
    let shadow = egui::Shadow { offset: [0, 3], blur: 12, spread: 0, color: c::shadow() };
    ui.painter().add(shadow.as_shape(rect, CornerRadius::same(theme::R_POPUP)));
}

// ── Surfaces ─────────────────────────────────────────────────────────────

/// A rectangle filled with a vertical gradient (`top` to `bottom`).
pub fn vgradient(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    p.add(Shape::mesh(mesh));
}

/// A rectangle filled with a horizontal gradient (`left` to `right`).
pub fn hgradient(p: &Painter, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    p.add(Shape::mesh(mesh));
}

/// The layered "glass" surface of a whole window (whose corners Windows
/// rounds): a vertical gradient from `top` to `bottom`, a hairline border
/// lit at the top and fading down the sides, and a soft inner highlight
/// along the top edge.
pub fn glass(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    vgradient(p, rect, top, bottom);
    let (hi, lo) = (c::border_hi(), c::border());
    // Border: a lit top edge, sides shading from it into the base border.
    p.rect_filled(Rect::from_min_max(rect.left_top(), pos2(rect.right(), rect.top() + 1.0)), CornerRadius::ZERO, hi);
    for x in [rect.left(), rect.right() - 1.0] {
        let side = Rect::from_min_max(pos2(x, rect.top() + 1.0), pos2(x + 1.0, rect.bottom()));
        vgradient(p, side, hi, lo);
    }
    p.rect_filled(
        Rect::from_min_max(pos2(rect.left(), rect.bottom() - 1.0), rect.right_bottom()),
        CornerRadius::ZERO,
        lo,
    );
    // Inner highlight: a 1 px sheen just inside the top, fading at the ends.
    let sheen =
        Rect::from_min_max(pos2(rect.left() + 1.0, rect.top() + 1.0), pos2(rect.right() - 1.0, rect.top() + 2.0));
    let mid = sheen.center().x;
    let clear = theme::alpha(c::sheen(), 0.0);
    hgradient(p, Rect::from_min_max(sheen.min, pos2(mid, sheen.max.y)), clear, c::sheen());
    hgradient(p, Rect::from_min_max(pos2(mid, sheen.min.y), sheen.max), c::sheen(), clear);
    // A faint wash below it, so the top reads as lit rather than flat.
    let wash =
        Rect::from_min_max(pos2(rect.left() + 1.0, rect.top() + 2.0), pos2(rect.right() - 1.0, rect.top() + 26.0));
    vgradient(p, wash, theme::alpha(c::sheen(), 0.35), clear);
}

/// A soft coloured glow (a blurred shadow with no offset) around `rect`.
pub fn glow(p: &Painter, rect: Rect, radius: u8, color: Color32, blur: u8) {
    if color.a() == 0 {
        return;
    }
    let shadow = egui::Shadow { offset: [0, 0], blur, spread: 0, color };
    p.add(shadow.as_shape(rect, CornerRadius::same(radius)));
}

// ── Figures ──────────────────────────────────────────────────────────────

/// Draw `text` with every digit in a cell as wide as the widest digit
/// (tabular figures, whatever the font), anchored by `align` at `pos`.
/// Returns the drawn rectangle.
pub fn figures(p: &Painter, pos: Pos2, align: Align2, text: &str, font: &FontId, color: Color32) -> Rect {
    let measure = |t: &str| p.layout_no_wrap(t.to_owned(), font.clone(), color).size();
    let digit = "0123456789".chars().map(|d| measure(&d.to_string()).x).fold(0.0, f32::max);
    let widths: Vec<f32> =
        text.chars().map(|ch| if ch.is_ascii_digit() { digit } else { measure(&ch.to_string()).x }).collect();
    let size = vec2(widths.iter().sum(), measure("0").y);
    let rect = align.anchor_size(pos, size);
    let mut x = rect.left();
    for (ch, w) in text.chars().zip(widths) {
        p.text(pos2(x + w / 2.0, rect.center().y), Align2::CENTER_CENTER, ch.to_string(), font.clone(), color);
        x += w;
    }
    rect
}

/// A count that rolls when it changes: the old figure slides out
/// (upwards when the count rises) as the new one slides in, clipped to
/// `clip`. `t` is the eased progress of the change.
#[allow(clippy::too_many_arguments)]
pub fn rolling_figures(
    p: &Painter,
    clip: Rect,
    centre: Pos2,
    old: &str,
    new: &str,
    rising: bool,
    t: f32,
    font: &FontId,
    color: Color32,
) {
    if t >= 1.0 || old == new {
        figures(p, centre, Align2::CENTER_CENTER, new, font, color);
        return;
    }
    let p = p.with_clip_rect(clip.intersect(p.clip_rect()));
    let travel = clip.height() * 0.9;
    let dir = if rising { -1.0 } else { 1.0 };
    let out_at = centre + vec2(0.0, dir * travel * t);
    let in_at = centre + vec2(0.0, -dir * travel * (1.0 - t));
    figures(&p, out_at, Align2::CENTER_CENTER, old, font, theme::alpha(color, 1.0 - t));
    figures(&p, in_at, Align2::CENTER_CENTER, new, font, theme::alpha(color, t.max(0.15)));
}

/// A small ring gauge: a faint full track and an arc for `frac` (0..1)
/// starting at twelve o'clock, with rounded ends.
pub fn ring(p: &Painter, centre: Pos2, radius: f32, width: f32, frac: f32, color: Color32, track: Color32) {
    p.circle_stroke(centre, radius, Stroke::new(width, track));
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.001 {
        return;
    }
    let steps = ((48.0 * frac).ceil() as usize).max(2);
    let points: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let a = -PI / 2.0 + TAU * frac * i as f32 / steps as f32;
            centre + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    let (first, last) = (points[0], points[points.len() - 1]);
    p.add(Shape::line(points, Stroke::new(width, color)));
    for end in [first, last] {
        p.circle_filled(end, width / 2.0, color);
    }
}

/// Mini horizontal bars (label, percentage) for the SLA trend tooltip.
pub fn trend_bars(ui: &mut Ui, bars: &[(&str, Option<u8>)], colour: impl Fn(u8) -> Color32) {
    let font = theme::regular(8.0);
    let figure = theme::display(8.5);
    let label_w = bars.iter().map(|(l, _)| text_size(ui, l, &font).x).fold(0.0, f32::max) + 8.0;
    for (label, pct) in bars {
        let (rect, _) = ui.allocate_exact_size(vec2(220.0, 18.0), Sense::hover());
        let p = ui.painter();
        p.text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, *label, font.clone(), c::fg_dim());
        let track = Rect::from_min_max(
            pos2(rect.left() + label_w, rect.center().y - 3.0),
            pos2(rect.right() - 40.0, rect.center().y + 3.0),
        );
        p.rect_filled(track, CornerRadius::same(3), c::input());
        if let Some(pct) = pct {
            let fill = Rect::from_min_size(track.min, vec2(track.width() * f32::from(*pct) / 100.0, track.height()));
            p.rect_filled(fill, CornerRadius::same(3), colour(*pct));
            figures(
                p,
                pos2(rect.right(), rect.center().y),
                Align2::RIGHT_CENTER,
                &format!("{pct}%"),
                &figure,
                c::fg_bright(),
            );
        } else {
            p.text(pos2(rect.right(), rect.center().y), Align2::RIGHT_CENTER, "—", font.clone(), c::fg_dim());
        }
    }
}

// ── Skeletons ────────────────────────────────────────────────────────────

/// A placeholder bar with a highlight sweeping across it (`phase` 0..1
/// loops); `alpha` fades the whole bar.
pub fn skeleton_bar(p: &Painter, rect: Rect, phase: f32, alpha: f32) {
    let radius = CornerRadius::same((rect.height() / 2.0).min(4.0) as u8);
    p.rect_filled(rect, radius, theme::alpha(c::skeleton(), alpha));
    if !theme::c::motion() {
        return;
    }
    // A soft band, about a third of the popup wide, crossing left to right.
    let band = 140.0;
    let x = rect.left() - band + (rect.width() + band * 2.0) * phase;
    let clip = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let shine = theme::alpha(c::shimmer(), alpha);
    let clear = theme::alpha(c::shimmer(), 0.0);
    let left = Rect::from_min_max(pos2(x - band / 2.0, rect.top()), pos2(x, rect.bottom()));
    let right = Rect::from_min_max(pos2(x, rect.top()), pos2(x + band / 2.0, rect.bottom()));
    hgradient(&clip, left, clear, shine);
    hgradient(&clip, right, shine, clear);
}

/// The shimmer's phase (a 1.4 s loop), repainting while it shows.
pub fn shimmer_phase(ctx: &egui::Context) -> f32 {
    if !theme::c::motion() {
        return 0.0;
    }
    ctx.request_repaint();
    (ctx.input(|i| i.time) / 1.4).fract() as f32
}

// ── Vector icons ─────────────────────────────────────────────────────────

/// Paint `icon` as crisp vector strokes in a `size`-point square at `centre`.
pub fn paint_icon(p: &Painter, icon: Icon, centre: Pos2, size: f32, color: Color32) {
    let s = size;
    let w = (s * 0.095).clamp(1.3, 2.2);
    let stroke = Stroke::new(w, color);
    let at = |x: f32, y: f32| centre + vec2(x * s, y * s);
    match icon {
        Icon::Refresh => {
            // A 300° arc with an arrowhead at its leading end.
            let r = 0.34 * s;
            let (start, sweep) = (-PI / 2.0 + 0.55, TAU - 1.1);
            let arc: Vec<Pos2> = (0..=36)
                .map(|i| {
                    let a = start + sweep * i as f32 / 36.0;
                    centre + vec2(a.cos(), a.sin()) * r
                })
                .collect();
            p.add(Shape::line(arc, stroke));
            let a = start;
            let tip = centre + vec2(a.cos(), a.sin()) * r;
            let tangent = vec2(a.sin(), -a.cos()); // direction of travel at the start (backwards)
            let normal = vec2(a.cos(), a.sin());
            let head = 0.17 * s;
            let back = tip - tangent * head;
            p.add(Shape::convex_polygon(
                vec![tip + tangent * head * 0.55, back + normal * head * 0.75, back - normal * head * 0.75],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Snooze => {
            // A crescent moon: the outer circle less an offset inner one.
            let (big, small) = (0.34 * s, 0.30 * s);
            let off = vec2(0.20 * s, -0.16 * s);
            let d = off.length();
            let a = (big * big - small * small + d * d) / (2.0 * d);
            let h = (big * big - a * a).max(0.0).sqrt();
            let dir = off / d;
            let base = dir * a;
            let perp = vec2(-dir.y, dir.x);
            let (p1, p2) = (base + perp * h, base - perp * h);
            let ang = |v: Vec2| v.y.atan2(v.x);
            let (a1, a2) = (ang(p1), ang(p2));
            // Outer arc: from p1 round the far side (away from the bite) to p2.
            let mut outer_sweep = a2 - a1;
            let away = ang(-dir);
            let mid_ok = |from: f32, sweep: f32| {
                let m = from + sweep / 2.0;
                (vec2(m.cos(), m.sin()) - vec2(away.cos(), away.sin())).length() < 1.0
            };
            if outer_sweep <= 0.0 {
                outer_sweep += TAU;
            }
            if !mid_ok(a1, outer_sweep) {
                outer_sweep -= TAU;
            }
            let mut points: Vec<Pos2> = (0..=32)
                .map(|i| {
                    let t = a1 + outer_sweep * i as f32 / 32.0;
                    centre + vec2(t.cos(), t.sin()) * big
                })
                .collect();
            // Inner arc back from p2 to p1, inside the outer circle.
            let (b1, b2) = (ang(p2 - off), ang(p1 - off));
            let mut inner_sweep = b2 - b1;
            let toward = ang(-off);
            let inner_ok = |from: f32, sweep: f32| {
                let m = from + sweep / 2.0;
                (vec2(m.cos(), m.sin()) - vec2(toward.cos(), toward.sin())).length() < 1.0
            };
            if inner_sweep <= 0.0 {
                inner_sweep += TAU;
            }
            if !inner_ok(b1, inner_sweep) {
                inner_sweep -= TAU;
            }
            points.extend((1..32).map(|i| {
                let t = b1 + inner_sweep * i as f32 / 32.0;
                centre + off + vec2(t.cos(), t.sin()) * small
            }));
            p.add(Shape::closed_line(points, stroke));
        }
        Icon::Hide => {
            p.line_segment([at(-0.3, 0.0), at(0.3, 0.0)], stroke);
        }
        Icon::Close => {
            p.line_segment([at(-0.26, -0.26), at(0.26, 0.26)], stroke);
            p.line_segment([at(0.26, -0.26), at(-0.26, 0.26)], stroke);
        }
        Icon::Settings => {
            // Eight trapezoid teeth round a ring, and the hub.
            let (outer, inner, teeth) = (0.40 * s, 0.30 * s, 8);
            let mut points = Vec::with_capacity(teeth * 4);
            for i in 0..teeth {
                let a = TAU * i as f32 / teeth as f32;
                let step = TAU / teeth as f32;
                for (da, r) in [(-0.30, inner), (-0.17, outer), (0.17, outer), (0.30, inner)] {
                    let t = a + da * step * 1.0;
                    points.push(centre + vec2(t.cos(), t.sin()) * r);
                }
            }
            p.add(Shape::closed_line(points, Stroke::new(w * 0.9, color)));
            p.circle_stroke(centre, 0.13 * s, Stroke::new(w * 0.9, color));
        }
    }
}

/// A tick in a `size` square at `centre`.
pub fn paint_check(p: &Painter, centre: Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| centre + vec2(x * size, y * size);
    let w = (size * 0.13).clamp(1.4, 2.4);
    p.add(Shape::line(vec![at(-0.32, 0.02), at(-0.09, 0.26), at(0.34, -0.24)], Stroke::new(w, color)));
}

/// A rounded warning triangle with an exclamation mark.
pub fn paint_warning(p: &Painter, centre: Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| centre + vec2(x * size, y * size);
    let w = (size * 0.11).clamp(1.2, 2.0);
    p.add(Shape::closed_line(vec![at(0.0, -0.42), at(0.46, 0.36), at(-0.46, 0.36)], Stroke::new(w, color)));
    p.line_segment([at(0.0, -0.13), at(0.0, 0.1)], Stroke::new(w, color));
    p.circle_filled(at(0.0, 0.23), w * 0.65, color);
}

/// A square icon button: the hover chip and colour fade in, a press
/// shrinks it slightly (eased), and focus draws an accent ring.
pub struct IconButton<'a> {
    pub icon: Icon,
    pub label: &'a str,
    pub color: Color32,
    pub hover_color: Color32,
    pub size: Vec2,
    /// A tinted chip behind the icon (e.g. snooze active).
    pub active: Option<Color32>,
}

impl IconButton<'_> {
    pub fn show_at(self, ui: &mut Ui, rect: Rect, id: egui::Id) -> Response {
        let resp = ui.interact(rect, id, Sense::click());
        let t = hover_t(ui, &resp);
        let pressed = resp.is_pointer_button_down_on();
        let press =
            ui.ctx().animate_bool_with_time_and_easing(id.with("press"), pressed, theme::secs(0.09), theme::ease_out);
        let p = ui.painter();
        let radius = CornerRadius::same(theme::R_BUTTON);
        let chip = rect.shrink(1.0);
        if let Some(active) = self.active {
            p.rect_filled(chip, radius, active);
        }
        if t > 0.0 {
            p.rect_filled(chip, radius, theme::alpha(c::chip(), t));
            let edge = theme::alpha(c::border_hi(), t * 0.8);
            p.rect_stroke(chip, radius, Stroke::new(1.0, edge), StrokeKind::Inside);
        }
        if press > 0.0 {
            p.rect_filled(chip, radius, theme::alpha(c::accent_soft(), 0.8 * press));
        }
        if resp.has_focus() {
            p.rect_stroke(chip, radius, Stroke::new(1.5, c::accent()), StrokeKind::Inside);
        }
        let color = theme::lerp(self.color, self.hover_color, t);
        let scale = 1.0 - 0.1 * press;
        let size = rect.height().min(rect.width()) * 0.62 * scale;
        paint_icon(p, self.icon, rect.center(), size, color);
        describe(&resp, Role::Button, self.label);
        resp
    }
}

/// Run `contents` scaled by `scale` about `origin` (visual only: input is
/// not transformed), e.g. a popup growing in from its anchored corner.
pub fn scaled<R>(ui: &mut Ui, origin: Pos2, scale: f32, contents: impl FnOnce(&mut Ui) -> R) -> R {
    if (scale - 1.0).abs() < 0.0005 {
        return contents(ui);
    }
    let t = TSTransform::from_translation(origin.to_vec2())
        * TSTransform::from_scaling(scale)
        * TSTransform::from_translation(-origin.to_vec2());
    ui.with_visual_transform(t, contents).inner
}
