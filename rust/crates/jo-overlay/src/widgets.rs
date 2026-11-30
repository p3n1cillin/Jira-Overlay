//! Small hand-drawn widgets matching the Tk originals (flat labels that act
//! as buttons, hover chips, section headers), plus the outlined checkbox and
//! radio button the Settings panel and pickers use.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Vec2, Widget,
    WidgetInfo, pos2, vec2,
};

use crate::theme::{self, c};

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

/// A full-width hairline with space above and below.
pub fn divider(ui: &mut Ui, above: f32, below: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, above + 1.0 + below), Sense::hover());
    let y = rect.top() + above + 0.5;
    ui.painter().hline(rect.x_range(), y, Stroke::new(1.0, c::divider()));
}

/// Settings section title: small letter-spaced accent caps over a divider.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(theme::pt(9.0));
    let font = theme::bold(7.0);
    let text = title.to_uppercase();
    let size = text_size(ui, &text, &font);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, &text, font, c::accent());
    describe(&resp, Role::Label, &text);
    divider(ui, 3.0, 3.0);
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
