//! Small hand-drawn widgets: flat labels that act as buttons, vector icon
//! buttons, section headers, letter-spaced caps, fixed-cell figures and
//! skeletons, plus the outlined checkbox and radio button the Settings
//! panel and pickers use.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Galley, Mesh, Painter, Pos2, Rect, Response, Role, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, Widget, WidgetInfo, pos2, text::LayoutJob, vec2,
};

use crate::motion::{self, Drive};
use crate::profile::{self, Token, token};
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
    // Only built when a screen reader or an event asks (no per-frame copy).
    resp.widget_info(|| WidgetInfo::labeled(kind, enabled, label));
}

/// As [`describe`], formatting the name only when something asks for it.
pub fn describe_with(resp: &Response, kind: Role, label: impl Fn() -> String) {
    let enabled = resp.enabled();
    resp.widget_info(|| WidgetInfo::labeled(kind, enabled, label()));
}

/// `0..=1` towards whether `on`, from wherever it is now.
fn toward(ui: &Ui, id: egui::Id, on: bool, drive: Drive) -> f32 {
    motion::follow(ui.ctx(), id, if on { 1.0 } else { 0.0 }, token::REST_T, drive)
}

/// How far a widget's hover highlight has faded in.
pub fn hover_t(ui: &Ui, resp: &Response) -> f32 {
    toward(ui, resp.id.with("hover-t"), resp.hovered(), Token::Hover.drive())
}

/// How far a widget is pressed in: down at once, up gently.
pub fn press_t(ui: &Ui, resp: &Response) -> f32 {
    let down = resp.is_pointer_button_down_on();
    toward(ui, resp.id.with("press-t"), down, if down { Token::Press } else { Token::Release }.drive())
}

/// How far a widget's focus ring has faded in.
fn focus_t(ui: &Ui, resp: &Response) -> f32 {
    toward(ui, resp.id.with("focus-t"), resp.has_focus(), Token::Hover.drive())
}

/// How far a checkbox or radio is on.
fn on_t(ui: &Ui, resp: &Response, on: bool) -> f32 {
    toward(ui, resp.id.with("on-t"), on, Token::Toggle.drive())
}

/// `rect` slightly smaller while pressed (`press` from [`press_t`]). Only
/// what is painted: the hit area keeps its size.
pub fn pressed(rect: Rect, press: f32) -> Rect {
    Rect::from_center_size(rect.center(), rect.size() * (1.0 - profile::distance(token::PRESS) * press))
}

/// How far new content has faded in (0..=1). `key` says what the content
/// is: when it changes, the new content starts from nothing. It is already
/// live; only its opacity takes time. What is there first needs no fade.
pub fn arrival(ctx: &egui::Context, id: egui::Id, key: impl std::hash::Hash + std::fmt::Debug) -> f32 {
    let key = egui::Id::unique(key);
    let (was, mut changes) = ctx.data(|d| d.get_temp::<(egui::Id, u64)>(id)).unwrap_or((key, 0));
    changes += u64::from(was != key);
    ctx.data_mut(|d| d.insert_temp(id, (key, changes)));
    let from = if changes == 0 { 1.0 } else { 0.0 };
    motion::follow_from(ctx, id.with(changes), from, 1.0, token::REST_T, Token::Part.drive())
}

/// A short note that comes and goes: its text and opacity while any of it
/// shows (the last text while it leaves).
pub fn passing_note(ctx: &egui::Context, id: egui::Id, text: Option<&str>) -> Option<(String, f32)> {
    let (target, drive) = match text {
        Some(text) => {
            ctx.data_mut(|d| d.insert_temp(id, text.to_owned()));
            (1.0, Token::Part.drive())
        }
        None => (0.0, Token::MenuOut.drive()),
    };
    let t = motion::follow_from(ctx, id.with("t"), 0.0, target, token::REST_T, drive);
    if t <= 0.0 {
        return None;
    }
    ctx.data(|d| d.get_temp::<String>(id)).map(|text| (text, t))
}

/// Seconds per turn of a spinning icon.
const TURN: f64 = 0.9;

/// How far round (radians) an icon is that spins while `busy`, and then
/// finishes the turn it is on rather than snapping back.
pub fn spin(ctx: &egui::Context, id: egui::Id, busy: bool) -> f32 {
    if !theme::c::motion() {
        ctx.data_mut(|d| d.remove::<f64>(id));
        return 0.0;
    }
    let now = ctx.input(|i| i.time);
    let started = ctx.data(|d| d.get_temp::<f64>(id));
    let Some(started) = started.or_else(|| busy.then_some(now)) else { return 0.0 };
    let last_end = ctx.data(|d| d.get_temp::<f64>(id.with("until"))).unwrap_or(f64::INFINITY);
    let until = if busy {
        f64::INFINITY
    } else if last_end.is_finite() {
        last_end
    } else {
        started + ((now - started) / TURN).ceil() * TURN
    };
    if now >= until {
        ctx.data_mut(|d| {
            d.remove::<f64>(id);
            d.remove::<f64>(id.with("until"));
        });
        return 0.0;
    }
    ctx.data_mut(|d| {
        d.insert_temp(id, started);
        d.insert_temp(id.with("until"), until);
    });
    ctx.request_repaint();
    (((now - started) / TURN).fract() * f64::from(TAU)) as f32
}

/// A text field's focus ring, fading in and out over egui's own outline.
pub fn field_ring(ui: &Ui, resp: &Response) {
    let t = focus_t(ui, resp);
    if t > 0.0 {
        let ring = Stroke::new(1.5, theme::alpha(c::accent(), t));
        ui.painter().rect_stroke(resp.rect, CornerRadius::same(theme::R_BUTTON), ring, StrokeKind::Inside);
    }
}

/// A drop-down's arrow: it turns over as the list opens.
pub fn chevron(ui: &Ui, rect: Rect, visuals: &egui::style::WidgetVisuals, open: bool) {
    // One per place: a drop-down passes no identity, and stays put in its
    // scrolled content while it is open.
    let id = ui.scope_id().with("chevron");
    let t = toward(ui, id, open, Token::Toggle.drive());
    let half = vec2(rect.width() * 0.28, rect.height() * 0.15 * (1.0 - 2.0 * t));
    let o = rect.center();
    let points = vec![o + vec2(-half.x, -half.y), o + vec2(0.0, half.y), o + vec2(half.x, -half.y)];
    ui.painter().add(Shape::line(points, Stroke::new(ICON_STROKE, visuals.fg_stroke.color)));
}

/// The first `t` (0..=1) of a path's length, for lines that draw themselves.
pub fn partial_path(points: &[Pos2], t: f32) -> Vec<Pos2> {
    let total: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut left = total * t.clamp(0.0, 1.0);
    let mut out: Vec<Pos2> = points.first().copied().into_iter().collect();
    for w in points.windows(2) {
        let length = w[0].distance(w[1]);
        if left < length {
            out.push(w[0] + (w[1] - w[0]) * (left / length));
            break;
        }
        out.push(w[1]);
        left -= length;
    }
    out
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

impl Clickable<'_> {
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
        let (t, press, focus) = (hover_t(ui, resp), press_t(ui, resp), focus_t(ui, resp));
        let rect = pressed(rect, press);
        let radius = CornerRadius::same(theme::R_BUTTON);
        let fill = match (self.bg, self.hover_bg) {
            (Some(bg), Some(hover)) => Some(theme::lerp(bg, hover, t)),
            (None, Some(hover)) if t > 0.0 => Some(theme::alpha(hover, t)),
            (bg, _) => bg,
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, radius, fill);
        }
        if press > 0.0 && self.hover_bg.is_some() {
            ui.painter().rect_filled(rect, radius, theme::alpha(c::accent_soft(), 0.9 * press));
        }
        if focus > 0.0 {
            let ring = Stroke::new(1.0, theme::alpha(c::accent(), focus));
            ui.painter().rect_stroke(rect, radius, ring, StrokeKind::Inside);
        }
        let color = theme::lerp(self.color, self.hover_color, t);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, self.text, self.font.clone(), color);
        describe(resp, Role::Button, self.label.unwrap_or(self.text));
    }
}

/// A full-width 1 px hairline with space above and below.
pub fn divider(ui: &mut Ui, above: f32, below: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, above + 1.0 + below), Sense::hover());
    hairline(ui.painter(), rect.left(), rect.right(), rect.top() + above);
}

/// A 1 px divider-coloured line from `x0` to `x1` whose top is at `y`,
/// snapped to the pixel grid so it stays one crisp pixel at any scale.
pub fn hairline(p: &Painter, x0: f32, x1: f32, y: f32) {
    let ppp = p.pixels_per_point();
    let top = (y * ppp).round() / ppp;
    // A whole number of physical pixels (1 at 100 %, 2 at 200 %).
    let thick = ppp.round().max(1.0) / ppp;
    let line = Rect::from_min_max(pos2(x0, top), pos2(x1, top + thick));
    p.rect_filled(line, CornerRadius::ZERO, c::divider());
}

/// `text` laid out on one line with `spacing` extra points between
/// letters (kerning kept), for the letter-spaced caps.
pub fn spaced_galley(p: &Painter, text: &str, font: &FontId, color: Color32, spacing: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat { font_id: font.clone(), color, extra_letter_spacing: spacing, ..Default::default() },
    );
    job.wrap.max_width = f32::INFINITY;
    p.layout_job(job)
}

/// The width of `text` letter-spaced by `spacing`.
pub fn spaced_width(p: &Painter, text: &str, font: &FontId, spacing: f32) -> f32 {
    spaced_galley(p, text, font, Color32::WHITE, spacing).size().x
}

/// Letter-spaced text anchored by `align` at `pos`; returns its rect.
pub fn spaced(p: &Painter, pos: Pos2, align: Align2, text: &str, font: &FontId, color: Color32, spacing: f32) -> Rect {
    let galley = spaced_galley(p, text, font, color, spacing);
    let rect = align.anchor_size(pos, galley.size());
    p.galley(rect.min, galley, color);
    rect
}

/// `text` letter-spaced and cut with an ellipsis to fit `max_width`.
pub fn spaced_elided(p: &Painter, text: &str, font: &FontId, spacing: f32, max_width: f32) -> String {
    crate::util::elide(text, max_width, |t| spaced_width(p, t, font, spacing))
}

/// A caps heading in the title style (semibold, letter-spaced) at the left
/// edge of `rect`, vertically centred, cut to `max_width`; returns its rect.
pub fn caps(p: &Painter, rect: Rect, text: &str, font: &FontId, color: Color32, max_width: f32) -> Rect {
    let upper = text.to_uppercase();
    let shown = spaced_elided(p, &upper, font, theme::TITLE_TRACKING, max_width);
    spaced(p, rect.left_center(), Align2::LEFT_CENTER, &shown, font, color, theme::TITLE_TRACKING)
}

/// Settings section title: the title style a size smaller, in the accent,
/// over a full-width hairline.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    let font = theme::heading();
    let text = title.to_uppercase();
    let size = text_size(ui, &text, &font);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
    caps(ui.painter(), rect, &text, &font, c::accent(), rect.width());
    describe(&resp, Role::Label, &text);
    divider(ui, 2.0, 4.0);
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
    let live = toward(ui, resp.id.with("live-t"), enabled, Token::Hover.drive());
    let (t, press, focus) = (hover_t(ui, &resp) * live, press_t(ui, &resp) * live, focus_t(ui, &resp));
    let drawn = pressed(rect, press);
    let radius = CornerRadius::same(theme::R_BUTTON);
    let fill = theme::lerp(theme::lerp(bg, hover_bg, t), c::bg_dark(), 0.25 * press);
    ui.painter().rect_filled(drawn, radius, fill);
    if focus > 0.0 {
        let ring = Stroke::new(1.0, theme::alpha(c::fg_bright(), focus));
        ui.painter().rect_stroke(drawn, radius, ring, StrokeKind::Inside);
    }
    let color = theme::lerp(c::fg_dim(), fg, live);
    ui.painter().text(drawn.center(), Align2::CENTER_CENTER, text, font, color);
    let resp = if enabled { resp } else { resp.on_hover_cursor(egui::CursorIcon::Default) };
    let label = text.to_owned();
    resp.widget_info(move || WidgetInfo::labeled(Role::Button, enabled, label.clone()));
    resp
}

/// A plain text label with a font and colour.
pub fn label(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(color)).wrap())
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
            let (t, hover, focus) = (on_t(ui, &resp, on), hover_t(ui, &resp), focus_t(ui, &resp));
            let b = Rect::from_center_size(pos2(rect.left() + BOX / 2.0, rect.center().y), vec2(BOX, BOX));
            // Small, so it gives a little more than a button does.
            let b = pressed(b, press_t(ui, &resp) * 3.0);
            let edge = theme::lerp(theme::lerp(c::control(), c::accent_hi(), hover), c::accent(), t);
            let fill = theme::lerp(c::field(), c::accent(), t);
            let p = ui.painter();
            p.rect(b, CornerRadius::same(4), fill, Stroke::new(1.5, edge), StrokeKind::Inside);
            if t > 0.01 {
                let at = |x: f32, y: f32| pos2(b.left() + b.width() * x, b.top() + b.height() * y);
                // The tick draws itself on, and fades when cleared.
                let tick = [at(0.24, 0.52), at(0.42, 0.70), at(0.77, 0.32)];
                let drawn = if on { partial_path(&tick, t) } else { tick.to_vec() };
                let opacity = if on { 1.0 } else { t };
                p.add(egui::Shape::line(drawn, Stroke::new(2.0, theme::alpha(c::white(), opacity))));
            }
            if focus > 0.0 {
                let ring = Stroke::new(1.0, theme::alpha(c::accent(), focus));
                p.rect_stroke(b.expand(2.0), CornerRadius::same(6), ring, StrokeKind::Outside);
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
            let (t, hover, focus) = (on_t(ui, &resp, on), hover_t(ui, &resp), focus_t(ui, &resp));
            let shrink = 1.0 - profile::distance(token::PRESS) * press_t(ui, &resp) * 3.0;
            let centre = pos2(rect.left() + BOX / 2.0, rect.center().y);
            let edge = theme::lerp(theme::lerp(c::control(), c::accent_hi(), hover), c::accent(), t);
            let p = ui.painter();
            p.circle(centre, (BOX / 2.0 - 0.75) * shrink, c::field(), Stroke::new(1.5, edge));
            if t > 0.01 {
                p.circle_filled(centre, 4.5 * t * shrink, c::accent());
            }
            if focus > 0.0 {
                p.circle_stroke(centre, BOX / 2.0 + 2.0, Stroke::new(1.0, theme::alpha(c::accent(), focus)));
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

// ── Figures ──────────────────────────────────────────────────────────────

/// Draw `text` with every digit in a cell as wide as the widest digit
/// (tabular figures, whatever the font), anchored by `align` at `pos`.
/// Returns the drawn rectangle.
pub fn figures(p: &Painter, pos: Pos2, align: Align2, text: &str, font: &FontId, color: Color32) -> Rect {
    let measure = |t: &str| p.layout_no_wrap(t.to_owned(), font.clone(), color).size();
    let widths = figure_cells(p, text, font);
    let size = vec2(widths.iter().sum(), measure("0").y);
    let rect = align.anchor_size(pos, size);
    let mut x = rect.left();
    for (ch, w) in text.chars().zip(widths) {
        p.text(pos2(x + w / 2.0, rect.center().y), Align2::CENTER_CENTER, ch.to_string(), font.clone(), color);
        x += w;
    }
    rect
}

/// The cell widths [`figures`] lays `text` out in: every digit as wide as
/// the widest digit, anything else its own width.
fn figure_cells(p: &Painter, text: &str, font: &FontId) -> Vec<f32> {
    let measure = |t: &str| p.layout_no_wrap(t.to_owned(), font.clone(), Color32::WHITE).size().x;
    let digit = "0123456789".chars().map(|d| measure(&d.to_string())).fold(0.0, f32::max);
    text.chars().map(|ch| if ch.is_ascii_digit() { digit } else { measure(&ch.to_string()) }).collect()
}

/// The width [`figures`] draws `text` at.
pub fn figures_width(p: &Painter, text: &str, font: &FontId) -> f32 {
    figure_cells(p, text, font).iter().sum()
}

/// Mini horizontal bars (label, percentage, note such as "82 tickets") for
/// the SLA trend tooltip.
pub fn trend_bars(ui: &mut Ui, bars: &[(String, Option<u8>, Option<String>)], colour: impl Fn(u8) -> Color32) {
    let font = theme::regular(8.0);
    let figure = theme::bold(8.0);
    let label_w = bars.iter().map(|(l, _, _)| text_size(ui, l, &font).x).fold(0.0, f32::max) + 8.0;
    let note_w =
        bars.iter().filter_map(|(_, _, n)| n.as_deref()).map(|n| text_size(ui, n, &font).x + 8.0).fold(0.0, f32::max);
    let pct_w = text_size(ui, "100%", &figure).x + 6.0;
    // Sized to the content, and never wider than the window the tooltip is
    let fits = ui.ctx().content_rect().width() - 28.0;
    // drawn in (the overlay): the bar gives way first, and is left out
    // when a very narrow overlay has no room for it.
    let width = (label_w + 96.0 + pct_w + note_w).min(fits).max(label_w + pct_w + note_w);
    for (label, pct, note) in bars {
        let (row, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
        let p = ui.painter();
        if let Some(note) = note {
            p.text(pos2(row.right(), row.center().y), Align2::RIGHT_CENTER, note, font.clone(), c::fg_dim());
        }
        let rect = Rect::from_min_max(row.min, pos2(row.right() - note_w, row.bottom()));
        p.text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, label, font.clone(), c::fg_dim());
        let track = Rect::from_min_max(
            pos2(rect.left() + label_w, rect.center().y - 2.0),
            pos2(rect.right() - pct_w, rect.center().y + 2.0),
        );
        let bar = track.width() >= 16.0;
        if bar {
            p.rect_filled(track, CornerRadius::same(2), c::input());
        }
        if let Some(pct) = pct {
            if bar {
                let fill =
                    Rect::from_min_size(track.min, vec2(track.width() * f32::from(*pct) / 100.0, track.height()));
                p.rect_filled(fill, CornerRadius::same(2), colour(*pct));
            }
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
    // A soft, faint band crossing left to right.
    let band = 120.0;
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

/// The stroke of the vector icons, tick and warning sign: about a text
/// stem's weight (Segoe UI's at 9-10 pt).
pub const ICON_STROKE: f32 = 1.25;

/// Paint `icon` as crisp vector strokes in a `size`-point square at `centre`.
pub fn paint_icon(p: &Painter, icon: Icon, centre: Pos2, size: f32, color: Color32) {
    paint_icon_turned(p, icon, centre, size, color, 0.0);
}

/// As [`paint_icon`], turned clockwise by `turn` radians.
pub fn paint_icon_turned(p: &Painter, icon: Icon, centre: Pos2, size: f32, color: Color32, turn: f32) {
    if turn != 0.0 {
        // Drawn upright, then turned as a whole.
        let start = crate::reveal::mark(p.ctx(), p.layer_id());
        paint_icon_turned(p, icon, centre, size, color, 0.0);
        crate::reveal::turn_lines(p.ctx(), p.layer_id(), start, centre, turn);
        return;
    }
    let s = size;
    let w = ICON_STROKE;
    let stroke = Stroke::new(w, color);
    let at = |x: f32, y: f32| centre + vec2(x * s, y * s);
    match icon {
        Icon::Refresh => {
            // One clockwise arc ending at the top in a small filled
            // arrowhead pointing right, a clear gap after its tip (↻). The
            // head adds weight above the circle, so the circle sits a touch
            // low to look centred in its chip.
            let (r, len, half) = (0.34 * s, 0.28 * s, 0.21 * s);
            let o = centre + vec2(0.0, 0.04 * s);
            let on = |a: f32| o + vec2(a.cos(), a.sin()) * r;
            let tip = o + vec2(len, -r);
            let start = (tip - o).angle() + 45f32.to_radians();
            // Ends just past the top, under the head's base (no cap shows).
            let end = TAU - PI / 2.0 + 0.06;
            let arc: Vec<Pos2> = (0..=48).map(|i| on(start + (end - start) * i as f32 / 48.0)).collect();
            p.add(Shape::line(arc, stroke));
            let base = o + vec2(0.0, -r);
            let head = vec![tip, base + vec2(0.0, half), base - vec2(0.0, half)];
            p.add(Shape::convex_polygon(head, color, Stroke::NONE));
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
        Icon::Search => {
            // A lens and its handle, the pair centred in the square.
            p.circle_stroke(at(-0.06, -0.06), 0.25 * s, stroke);
            p.line_segment([at(0.13, 0.13), at(0.33, 0.33)], Stroke::new(w + 0.25, color));
        }
        Icon::Settings => {
            // Six broad teeth round a ring, and an open hub.
            let (outer, inner, teeth) = (0.47 * s, 0.35 * s, 6);
            let step = TAU / teeth as f32;
            let mut points = Vec::with_capacity(teeth * 4);
            for i in 0..teeth {
                let a = step * i as f32 - PI / 2.0;
                for (da, r) in [(-0.30, inner), (-0.16, outer), (0.16, outer), (0.30, inner)] {
                    let t = a + da * step;
                    points.push(centre + vec2(t.cos(), t.sin()) * r);
                }
            }
            p.add(Shape::closed_line(points, stroke));
            p.circle_stroke(centre, 0.15 * s, stroke);
        }
    }
}

/// A tick in a `size` square at `centre`.
pub fn paint_check(p: &Painter, centre: Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| centre + vec2(x * size, y * size);
    let w = ICON_STROKE + 0.15;
    p.add(Shape::line(vec![at(-0.32, 0.02), at(-0.09, 0.26), at(0.34, -0.24)], Stroke::new(w, color)));
}

/// A rounded warning triangle with an exclamation mark.
pub fn paint_warning(p: &Painter, centre: Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| centre + vec2(x * size, y * size);
    let w = ICON_STROKE;
    p.add(Shape::closed_line(vec![at(0.0, -0.42), at(0.46, 0.36), at(-0.46, 0.36)], Stroke::new(w, color)));
    p.line_segment([at(0.0, -0.13), at(0.0, 0.1)], Stroke::new(w, color));
    p.circle_filled(at(0.0, 0.23), w * 0.65, color);
}

/// A square icon button: a quiet chip and the brighter colour fade in on
/// hover, a press tints it, and focus draws an accent ring. `rect` is the
/// hit area (generous); the chip and icon are drawn at their own sizes,
/// centred in it.
pub struct IconButton<'a> {
    pub icon: Icon,
    pub label: &'a str,
    pub color: Color32,
    pub hover_color: Color32,
    /// The visible chip (hover/active fill).
    pub chip: Vec2,
    /// The icon's square (points).
    pub glyph: f32,
    /// A tinted chip behind the icon (e.g. snooze active).
    pub active: Option<Color32>,
}

impl IconButton<'_> {
    pub fn show_at(self, ui: &mut Ui, rect: Rect, id: egui::Id) -> Response {
        let icon = self.icon;
        self.show_with(ui, rect, id, |p, centre, size, color| paint_icon(p, icon, centre, size, color))
    }

    /// As [`Self::show_at`], with the icon drawn by `paint` (painter,
    /// centre, size, colour).
    pub fn show_with(
        self,
        ui: &mut Ui,
        rect: Rect,
        id: egui::Id,
        paint: impl FnOnce(&Painter, Pos2, f32, Color32),
    ) -> Response {
        let resp = ui.interact(rect, id, Sense::click());
        let (t, press, focus) = (hover_t(ui, &resp), press_t(ui, &resp), focus_t(ui, &resp));
        let p = ui.painter();
        let radius = CornerRadius::same(theme::R_BUTTON);
        let chip = pressed(Rect::from_center_size(rect.center(), self.chip), press * 2.0);
        let glyph = self.glyph * (chip.width() / self.chip.x.max(1.0));
        if let Some(active) = self.active {
            p.rect_filled(chip, radius, active);
        }
        if t > 0.0 {
            p.rect_filled(chip, radius, theme::alpha(c::chip(), t));
        }
        if press > 0.0 {
            p.rect_filled(chip, radius, theme::alpha(c::accent_soft(), 0.8 * press));
        }
        if focus > 0.0 {
            p.rect_stroke(chip, radius, Stroke::new(1.0, theme::alpha(c::accent(), focus)), StrokeKind::Inside);
        }
        let color = theme::lerp(self.color, self.hover_color, t);
        paint(p, rect.center(), glyph, color);
        describe(&resp, Role::Button, self.label);
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_draws_itself_along_its_length() {
        let path = [pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 30.0)];
        assert_eq!(partial_path(&path, 0.0), [path[0], path[0]]);
        assert_eq!(partial_path(&path, 0.125), [path[0], pos2(5.0, 0.0)]);
        assert_eq!(partial_path(&path, 0.5), [path[0], path[1], pos2(10.0, 10.0)]);
        assert_eq!(partial_path(&path, 1.0), path);
        assert!(partial_path(&[], 0.5).is_empty());
    }

    /// One frame at `time`; returns what `ui` returns.
    fn frame<R>(ctx: &egui::Context, time: f64, ui: impl Fn(&egui::Context) -> R) -> R {
        let mut out = None;
        let input = egui::RawInput { time: Some(time), ..Default::default() };
        let mut done = ctx.run_ui(input, |root| out = Some(ui(root.ctx())));
        done.textures_delta.clear();
        out.expect("the frame ran")
    }

    #[test]
    fn new_content_fades_in_and_the_first_is_simply_there() {
        let ctx = egui::Context::default();
        let at = |time: f64, key: &str| frame(&ctx, time, |ctx| arrival(ctx, egui::Id::unique("body"), key));
        assert_eq!(at(0.0, "loading"), 1.0);
        assert_eq!(at(1.0, "loading"), 1.0);
        assert_eq!(at(2.0, "ticket"), 0.0);
        let mid = at(2.05, "ticket");
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        assert_eq!(at(3.0, "ticket"), 1.0);
        assert_eq!(at(3.1, "loading"), 0.0, "and again when it goes back");
    }

    #[test]
    fn a_note_keeps_its_words_while_it_leaves() {
        let ctx = egui::Context::default();
        let at = |time, text| frame(&ctx, time, |ctx| passing_note(ctx, egui::Id::unique("note"), text));
        assert_eq!(at(0.0, None), None);
        at(1.0, Some("Copied key"));
        assert_eq!(at(2.0, Some("Copied key")), Some(("Copied key".into(), 1.0)));
        at(3.0, None);
        let (text, t) = at(3.05, None).expect("still leaving");
        assert!(text == "Copied key" && t > 0.0 && t < 1.0, "{text} {t}");
        assert_eq!(at(4.0, None), None);
    }

    #[test]
    fn a_spinner_finishes_its_turn_and_stops() {
        let ctx = egui::Context::default();
        let at = |time: f64, busy| frame(&ctx, time, |ctx| spin(ctx, egui::Id::unique("spin"), busy));
        assert_eq!(at(0.0, false), 0.0);
        at(1.0, true);
        let quarter = at(1.0 + TURN / 4.0, true);
        assert!((quarter - TAU / 4.0).abs() < 0.01, "{quarter}");
        let half = at(1.0 + TURN / 2.0, false);
        assert!((half - PI).abs() < 0.01, "no longer busy: it carries on from where it is ({half})");
        assert!(at(1.0 + TURN * 0.9, false) > half);
        assert_eq!(at(1.0 + TURN * 1.01, false), 0.0, "to the end of that turn");
        assert_eq!(at(9.0, false), 0.0);
        crate::theme::c::set_motion(false);
        assert_eq!(at(9.5, true), 0.0, "it never spins with motion off");
        crate::theme::c::set_motion(true);
    }

    #[test]
    fn pressing_shrinks_what_is_drawn_about_its_centre() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(100.0, 40.0));
        assert_eq!(pressed(rect, 0.0), rect);
        let small = pressed(rect, 1.0);
        assert!(small.width() < rect.width() && small.width() > rect.width() * 0.95);
        assert!((small.center() - rect.center()).length() < 1e-3);
        crate::theme::c::set_motion(false);
        assert_eq!(pressed(rect, 1.0), rect, "nothing moves with motion off");
        crate::theme::c::set_motion(true);
    }
}
