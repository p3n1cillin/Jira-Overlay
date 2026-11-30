//! The ticket quick view: a tidy read-only panel beside the overlay with a
//! ticket's details, SLA clocks (ticking), description, latest comments,
//! links and attachments. One at a time; Escape or ✕ closes it. Anything
//! that would change the ticket is left to "Open in Jira".

use std::sync::Arc;
use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder,
    ViewportCommand, ViewportId, pos2, vec2,
};

use crate::adf::{Block, BlockKind};
use crate::app::{OverlayApp, UiEvent};
use crate::notify::relative_time;
use crate::placement;
use crate::platform::{self, WorkArea};
use crate::theme::{self, Icon, c};
use crate::ticket::{self, Category, Detail, Problem, SlaTone};
use crate::widgets::{self, Clickable};

pub const TITLE: &str = "Jira Overlay — Ticket";
/// The panel's width and its height at most (points): it fits its content
/// up to that, then the body scrolls.
pub const QV_W: f32 = 440.0;
pub const QV_H: f32 = 560.0;
const QV_MIN_H: f32 = 170.0;
const PAD: f32 = 14.0;
const HEAD_H: f32 = 40.0;
const FOOT_H: f32 = 46.0;
/// Label column of the details grid.
const LABEL_W: f32 = 92.0;

/// The open quick view.
pub struct QuickView {
    pub key: String,
    pub hwnd: Option<isize>,
    /// Keyboard focus is wanted (just opened).
    focus: bool,
    since: Instant,
    alpha: f32,
    /// Copied: `(what, when)` for a short "Copied" note.
    copied: Option<(&'static str, Instant)>,
    icon: Option<(egui::TextureHandle, u32)>,
    /// The body's content height last frame (points).
    content_h: f32,
}

impl QuickView {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            hwnd: None,
            focus: true,
            since: Instant::now(),
            alpha: 0.0,
            copied: None,
            icon: None,
            content_h: QV_H,
        }
    }

    /// The window's height for its content (points).
    pub fn height(&self) -> f32 {
        (HEAD_H + self.content_h + FOOT_H).clamp(QV_MIN_H, QV_H)
    }
}

/// The colour a status's category is shown in.
pub fn category_colour(category: Category) -> Color32 {
    match category {
        Category::ToDo | Category::Unknown => c::fg_dim(),
        Category::InProgress => c::accent(),
        Category::Done => c::ok(),
    }
}

fn sla_colour(tone: SlaTone) -> Color32 {
    match tone {
        SlaTone::Plain => c::fg_bright(),
        SlaTone::Dim => c::fg_dim(),
        SlaTone::Ok => c::ok(),
        SlaTone::Warn => c::warn(),
        SlaTone::Alert => c::alert(),
    }
}

/// Where the panel goes: beside the overlay on its monitor, on the side
/// with more room, its bottom (or top) edge level with the overlay's.
pub fn panel_rect(anchor: placement::Rect, size: Vec2, ppp: f32, area: WorkArea) -> placement::Rect {
    let (w, h) = ((size.x * ppp).round() as i32, (size.y * ppp).round() as i32);
    let gap = (8.0 * ppp).round() as i32;
    let room_left = anchor.x - area.left;
    let room_right = area.right - (anchor.x + anchor.w);
    let x = if room_left >= room_right { anchor.x - gap - w } else { anchor.x + anchor.w + gap };
    let lower = anchor.y + anchor.h / 2 >= (area.top + area.bottom) / 2;
    let y = if lower { anchor.y + anchor.h - h } else { anchor.y };
    placement::Rect {
        x: x.clamp(area.left, (area.right - w).max(area.left)),
        y: y.clamp(area.top, (area.bottom - h).max(area.top)),
        w,
        h,
    }
}

#[derive(Default)]
struct Acts {
    close: bool,
    open_jira: bool,
    copy_key: bool,
    copy_link: bool,
    retry: bool,
    open: Option<String>,
    /// The scrolling body's content height (points).
    content_h: f32,
}

impl OverlayApp<'_> {
    /// Open `key` in the quick view (replacing any ticket shown).
    pub fn open_ticket(&mut self, key: &str) {
        let key = key.trim().to_uppercase();
        if key.is_empty() {
            return;
        }
        match &mut self.quick {
            Some(q) if q.key == key => q.focus = true,
            Some(q) => {
                q.key = key.clone();
                q.focus = true;
            }
            None => self.quick = Some(QuickView::new(&key)),
        }
        self.request_ticket(&key);
        (self.waker)();
    }

    /// Fetch a ticket on its own thread and client, unless cached.
    pub fn request_ticket(&mut self, key: &str) {
        if !self.tickets.begin(key, Instant::now()) {
            return;
        }
        let cfg = self.config();
        let jira = self
            .ticket_client
            .get_or_insert_with(|| Arc::new(crate::poll::client(&cfg, &self.svc.make_transport)))
            .clone();
        let (tx, waker, key) = (self.tx.clone(), self.waker.clone(), key.to_owned());
        let _ = std::thread::Builder::new().name("quick-view".into()).spawn(move || {
            let result = ticket::fetch(&jira, &key, chrono::Utc::now().timestamp_millis());
            let _ = tx.send(UiEvent::Ticket { key, result: Box::new(result) });
            waker();
        });
    }

    pub fn close_quick_view(&mut self) {
        self.quick = None;
    }

    /// The quick view has a running SLA (it ticks every second).
    pub fn quick_view_ticks(&self) -> bool {
        let Some(q) = &self.quick else { return false };
        matches!(self.tickets.get(&q.key), Some(Ok(d)) if d.slas.as_ref().is_some_and(|s| s.iter().any(|s| matches!(s.state, ticket::SlaState::Running { .. }))))
    }

    pub fn quick_view_window(&mut self, ctx: &egui::Context) {
        let Some((key, height)) = self.quick.as_ref().map(|q| (q.key.clone(), q.height())) else { return };
        let anchor = self.rect;
        let size = vec2(QV_W, height);
        let target =
            panel_rect(anchor, size, self.ppp, self.work_area_at(anchor.x + anchor.w / 2, anchor.y + anchor.h / 2));
        let warn = crate::stats::at_risk_minutes(&self.config());
        let url = self.ticket_url(&key);
        let detail = self.tickets.get(&key).cloned();
        let loading = self.tickets.loading(&key);
        let ppp = self.ppp;
        let id = ViewportId::from_hash_of("quick-view");
        let can_create = self.can_create;
        let Some(q) = self.quick.as_mut() else { return };
        if q.hwnd.is_none() && !can_create {
            return; // its window comes with the next frame (see `wake_hidden`)
        }
        let mut builder = ViewportBuilder::default()
            .with_title(TITLE)
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_visible(false)
            .with_inner_size(size);
        if q.hwnd.is_none() {
            builder = builder.with_position(pos2(target.x as f32 / ppp, target.y as f32 / ppp));
        }
        if let Some(h) = q.hwnd {
            // Kept where it belongs (its height follows the content).
            if platform::window_rect(h) != Some((target.x, target.y, target.w, target.h)) {
                platform::set_window_rect(h, target.x, target.y, target.w, target.h);
            }
            let t = if theme::c::motion() { q.since.elapsed().as_secs_f32() / 0.14 } else { 1.0 };
            let alpha = theme::ease_out(t.min(1.0));
            if (alpha - q.alpha).abs() > 0.004 {
                platform::set_alpha(h, alpha);
                q.alpha = alpha;
            }
            if t < 1.0 {
                ctx.request_repaint();
            }
        }
        if std::mem::take(&mut q.focus) {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
            if let Some(h) = q.hwnd {
                platform::focus(h);
            }
        }
        let copied = q.copied.filter(|(_, at)| at.elapsed().as_secs_f32() < 1.6).map(|(w, _)| w);
        let mut icon_slot = q.icon.take();
        let mut acts = Acts::default();
        ctx.show_viewport_immediate(id, builder, |ui, _| {
            let ctx = ui.ctx().clone();
            let icon = crate::cards::icon_texture(&ctx, &mut icon_slot, (16.0 * ctx.pixels_per_point()).round() as u32);
            panel(ui, &key, detail.as_ref(), loading, icon, warn, copied, &mut acts);
            if ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested()) {
                acts.close = true;
            }
        });
        q.icon = icon_slot;
        if (acts.content_h - q.content_h).abs() > 0.5 {
            q.content_h = acts.content_h;
            ctx.request_repaint();
        }
        if q.hwnd.is_none()
            && let Some(h) = platform::find_own_window(TITLE)
        {
            q.hwnd = Some(h);
            q.since = Instant::now();
            platform::round_corners(h, false);
            platform::set_alpha(h, 0.0);
            q.alpha = 0.0;
            platform::set_window_rect(h, target.x, target.y, target.w, target.h);
            platform::set_mapped(h, true);
            platform::focus(h);
            ctx.request_repaint();
        }
        if acts.copy_key {
            ctx.copy_text(key.clone());
            q.copied = Some(("key", Instant::now()));
        }
        if acts.copy_link {
            ctx.copy_text(url.clone());
            q.copied = Some(("link", Instant::now()));
        }
        if q.copied.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(1700));
        }
        if acts.open_jira {
            self.svc.platform.open_url(&url);
        }
        if acts.retry {
            self.tickets.forget(&key);
            self.request_ticket(&key);
        }
        if let Some(other) = acts.open {
            self.open_ticket(&other);
        }
        if acts.close {
            self.close_quick_view();
        }
    }
}

/// The whole panel: header, scrolling body, footer buttons.
#[allow(clippy::too_many_arguments)]
fn panel(
    ui: &mut Ui,
    key: &str,
    detail: Option<&Result<Detail, Problem>>,
    loading: bool,
    icon: egui::TextureId,
    warn_minutes: i64,
    copied: Option<&str>,
    acts: &mut Acts,
) {
    let full = ui.max_rect();
    let p = ui.painter();
    p.rect_filled(full, CornerRadius::ZERO, c::surface());
    p.rect_stroke(full, CornerRadius::ZERO, Stroke::new(1.0, c::border()), StrokeKind::Inside);
    let ok = detail.and_then(|d| d.as_ref().ok());

    // Header: icon, key, status, ✕.
    let head = Rect::from_min_size(full.min, vec2(full.width(), HEAD_H));
    let p = ui.painter();
    let icon_rect = Rect::from_center_size(pos2(head.left() + PAD + 8.0, head.center().y), Vec2::splat(16.0));
    p.image(icon, icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    let key_font = theme::bold(10.0);
    let y = crate::view::optical_left(head, &key_font).y;
    let key_drawn = p.text(pos2(icon_rect.right() + 8.0, y), Align2::LEFT_CENTER, key, key_font, c::accent());
    if let Some(status) = ok.and_then(|d| d.status.as_ref()) {
        status_pill(ui, pos2(key_drawn.right() + 10.0, head.center().y), &status.name, status.category);
    }
    let close_rect = Rect::from_center_size(pos2(head.right() - PAD - 6.0, head.center().y), Vec2::splat(26.0));
    let close = widgets::IconButton {
        icon: Icon::Close,
        label: "Close",
        color: c::fg_dim(),
        hover_color: c::fg_bright(),
        chip: Vec2::splat(22.0),
        glyph: 12.0,
        active: None,
    }
    .show_at(ui, close_rect, Id::unique("qv-close"));
    if close.clicked() {
        acts.close = true;
    }
    widgets::hairline(ui.painter(), head.left(), head.right(), head.bottom() - 1.0);

    // Body.
    let body = Rect::from_min_max(pos2(full.left(), head.bottom()), pos2(full.right(), full.bottom() - FOOT_H));
    let mut child = ui.new_child(
        egui::UiBuilder::new().max_rect(body.shrink2(vec2(PAD, 0.0))).layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let out = egui::ScrollArea::vertical().id_salt("qv-body").auto_shrink([false, false]).show(&mut child, |ui| {
        ui.set_width(body.width() - 2.0 * PAD - 6.0);
        ui.add_space(10.0);
        match detail {
            None => skeleton(ui),
            Some(Err(problem)) => problem_note(ui, problem, acts),
            Some(Ok(d)) => details(ui, d, warn_minutes, acts),
        }
        ui.add_space(12.0);
    });
    acts.content_h = out.content_size.y;
    if loading && detail.is_some() {
        // A refresh: a hairline of shimmer under the header.
        let bar = Rect::from_min_size(pos2(head.left(), head.bottom() - 2.0), vec2(head.width(), 2.0));
        widgets::skeleton_bar(ui.painter(), bar, widgets::shimmer_phase(ui.ctx()), 1.0);
    }

    // Footer.
    let foot = Rect::from_min_max(pos2(full.left(), full.bottom() - FOOT_H), full.max);
    widgets::hairline(ui.painter(), foot.left(), foot.right(), foot.top());
    let mut x = foot.left() + PAD;
    let y = foot.center().y;
    let buttons: [(&str, bool, &mut bool); 3] = [
        ("Open in Jira", true, &mut acts.open_jira),
        ("Copy key", false, &mut acts.copy_key),
        ("Copy link", false, &mut acts.copy_link),
    ];
    for (text, primary, flag) in buttons {
        let button = Clickable {
            text,
            font: if primary { theme::bold(8.5) } else { theme::regular(8.5) },
            color: if primary { c::white() } else { c::fg() },
            hover_color: if primary { c::white() } else { c::fg_bright() },
            bg: Some(if primary { c::accent() } else { c::chip() }),
            hover_bg: Some(if primary { c::accent_hi() } else { c::flash() }),
            pad: vec2(12.0, 6.0),
            label: None,
            min_size: vec2(0.0, 28.0),
        };
        let size = button.size(ui);
        let rect = Rect::from_min_size(pos2(x, y - size.y / 2.0), size);
        if button.show_at(ui, rect, Id::unique(("qv-button", text))).clicked() {
            *flag = true;
        }
        x = rect.right() + 6.0;
    }
    if let Some(what) = copied {
        let font = theme::regular(8.0);
        ui.painter().text(pos2(foot.right() - PAD, y), Align2::RIGHT_CENTER, format!("Copied {what}"), font, c::ok());
    }
}

/// A status name in a soft pill of its category's colour.
fn status_pill(ui: &Ui, left_centre: egui::Pos2, name: &str, category: Category) {
    let label = format!("Status: {name}");
    let font = theme::bold(7.5);
    let colour = category_colour(category);
    let text = name.to_uppercase();
    let shown = widgets::elided(ui, &text, &font, 180.0);
    let size = widgets::text_size(ui, &shown, &font) + vec2(12.0, 5.0);
    let rect = Rect::from_min_size(pos2(left_centre.x, left_centre.y - size.y / 2.0), size);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(theme::R_CHIP), theme::alpha(colour, 0.16));
    p.text(crate::view::optical_centre(rect, &font), Align2::CENTER_CENTER, &shown, font, colour);
    let resp = ui.interact(rect, Id::unique("qv-status"), Sense::hover());
    widgets::describe(&resp, Role::Label, &label);
    if shown != text {
        resp.on_hover_text(name);
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    let font = theme::heading();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    widgets::caps(ui.painter(), rect, title, &font, c::accent(), rect.width());
    widgets::describe(&resp, Role::Label, &title.to_uppercase());
    ui.add_space(3.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    widgets::hairline(ui.painter(), line.left(), line.right(), line.top());
}

/// A wrapped paragraph.
fn para(ui: &mut Ui, text: &str, font: egui::FontId, colour: Color32) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(colour)).wrap())
}

/// One "label   value" row of the details grid.
fn field(ui: &mut Ui, label: &str, value: &str, hover: Option<&str>) {
    let width = ui.available_width();
    let font = theme::regular(8.5);
    let galley = ui.painter().layout(value.to_owned(), font.clone(), c::fg(), width - LABEL_W);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, galley.size().y.max(15.0) + 4.0), Sense::hover());
    let p = ui.painter();
    p.text(pos2(rect.left(), rect.top() + 2.0), Align2::LEFT_TOP, label, theme::regular(8.0), c::fg_dim());
    p.galley(pos2(rect.left() + LABEL_W, rect.top() + 2.0), galley, c::fg());
    widgets::describe(&resp, Role::Label, &format!("{label}: {value}"));
    if let Some(h) = hover {
        resp.on_hover_text(h);
    }
}

fn details(ui: &mut Ui, d: &Detail, warn_minutes: i64, acts: &mut Acts) {
    let now = chrono::Utc::now();
    para(ui, &d.summary, theme::bold(10.5), c::fg_bright());
    ui.add_space(10.0);
    let when = |t: Option<chrono::DateTime<chrono::Utc>>| {
        t.map(|t| (relative_time(t, now), t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()))
    };
    for (label, value) in [
        ("Priority", d.priority.as_deref()),
        ("Request type", d.request_type.as_deref()),
        ("Type", d.issue_type.as_deref().filter(|_| d.request_type.is_none())),
        ("Reporter", d.reporter.as_deref()),
    ] {
        if let Some(v) = value {
            field(ui, label, v, None);
        }
    }
    field(ui, "Assignee", d.assignee.as_deref().unwrap_or("Unassigned"), None);
    for (label, t) in [("Created", d.created), ("Updated", d.updated)] {
        if let Some((rel, exact)) = when(t) {
            field(ui, label, &rel, Some(&exact));
        }
    }

    if let Some(slas) = &d.slas {
        section(ui, "SLA");
        let now_ms = now.timestamp_millis();
        for sla in slas {
            let (text, tone) = ticket::sla_text(&sla.state, now_ms, warn_minutes);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
            let p = ui.painter();
            let font = theme::regular(8.5);
            let y = crate::view::optical_left(rect, &font).y;
            let value = widgets::figures(
                p,
                pos2(rect.right(), y),
                Align2::RIGHT_CENTER,
                &text,
                &theme::bold(8.5),
                sla_colour(tone),
            );
            let name = widgets::elided(ui, &sla.name, &font, (value.left() - rect.left() - 12.0).max(20.0));
            p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, &name, font, c::fg());
            widgets::describe(&resp, Role::Label, &format!("{}: {text}", sla.name));
        }
    }

    if !d.description.is_empty() {
        section(ui, "Description");
        blocks(ui, &d.description);
    }

    if let Some(comments) = &d.comments {
        section(
            ui,
            &if comments.is_empty() { "Comments".to_owned() } else { format!("Comments · {}", comments.len()) },
        );
        if comments.is_empty() {
            para(ui, "No comments yet", theme::regular(8.5), c::fg_dim());
        }
        for (i, comment) in comments.iter().enumerate() {
            if i > 0 {
                ui.add_space(6.0);
                let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::hover());
                widgets::hairline(ui.painter(), line.left(), line.right(), line.center().y);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
            let p = ui.painter();
            let font = theme::bold(8.5);
            let y = crate::view::optical_left(rect, &font).y;
            let author = comment.author.as_deref().unwrap_or("Someone");
            let drawn = p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, author, font, c::fg_bright());
            let mut x = drawn.right() + 8.0;
            if let Some(at) = comment.created {
                let t =
                    p.text(pos2(x, y), Align2::LEFT_CENTER, relative_time(at, now), theme::regular(8.0), c::fg_dim());
                x = t.right() + 8.0;
            }
            let badge = match comment.public {
                Some(false) => Some(("INTERNAL", c::warn())),
                Some(true) => Some(("PUBLIC", c::fg_dim())),
                None => None,
            };
            if let Some((text, colour)) = badge {
                let bf = theme::bold(6.5);
                let size = widgets::text_size(ui, text, &bf) + vec2(10.0, 4.0);
                let r = Rect::from_min_size(pos2(x, rect.center().y - size.y / 2.0), size);
                let p = ui.painter();
                p.rect_filled(r, CornerRadius::same(theme::R_CHIP), theme::alpha(colour, 0.15));
                p.text(crate::view::optical_centre(r, &bf), Align2::CENTER_CENTER, text, bf, colour);
            }
            widgets::describe(&resp, Role::Label, author);
            blocks(ui, &comment.body);
        }
    }

    if !d.links.is_empty() {
        section(ui, "Linked issues");
        for link in &d.links {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
            let t = widgets::hover_t(ui, &resp);
            let p = ui.painter();
            if t > 0.0 {
                p.rect_filled(
                    rect.expand2(vec2(6.0, 0.0)),
                    CornerRadius::same(theme::R_BUTTON),
                    theme::alpha(c::hover(), t),
                );
            }
            let font = theme::regular(8.5);
            let y = crate::view::optical_left(rect, &font).y;
            let rel =
                p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, &link.relation, theme::regular(8.0), c::fg_dim());
            let k = p.text(
                pos2(rel.right() + 6.0, y),
                Align2::LEFT_CENTER,
                &link.key,
                theme::bold(8.0),
                theme::lerp(c::accent(), c::accent_hi(), t),
            );
            let mut right = rect.right();
            if let Some(s) = &link.status {
                let st = widgets::elided(ui, &s.name, &theme::regular(8.0), 110.0);
                let drawn =
                    p.text(pos2(right, y), Align2::RIGHT_CENTER, &st, theme::regular(8.0), category_colour(s.category));
                right = drawn.left() - 8.0;
            }
            if let Some(summary) = &link.summary {
                let shown = widgets::elided(ui, summary, &font, (right - k.right() - 8.0).max(0.0));
                p.text(pos2(k.right() + 8.0, y), Align2::LEFT_CENTER, &shown, font, c::fg());
            }
            widgets::describe(&resp, Role::Button, &format!("{} {}", link.relation, link.key));
            if resp.clicked() {
                acts.open = Some(link.key.clone());
            }
        }
    }

    if !d.attachments.is_empty() {
        section(ui, "Attachments");
        for a in &d.attachments {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
            let p = ui.painter();
            let font = theme::regular(8.5);
            let y = crate::view::optical_left(rect, &font).y;
            let size = a.size.map(ticket::size_text).unwrap_or_default();
            let drawn = widgets::figures(
                p,
                pos2(rect.right(), y),
                Align2::RIGHT_CENTER,
                &size,
                &theme::regular(8.0),
                c::fg_dim(),
            );
            let name = widgets::elided(ui, &a.name, &font, (drawn.left() - rect.left() - 12.0).max(20.0));
            p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, &name, font, c::fg());
            widgets::describe(&resp, Role::Label, &format!("{} {size}", a.name));
        }
    }
}

/// Rendered ADF blocks: wrapped, indented lists, quotes with a bar, code
/// on a tinted field.
fn blocks(ui: &mut Ui, blocks: &[Block]) {
    for b in blocks {
        ui.add_space(4.0);
        let indent = f32::from(b.indent) * 14.0;
        let width = ui.available_width();
        match b.kind {
            BlockKind::Rule => {
                let (line, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
                widgets::hairline(ui.painter(), line.left(), line.right(), line.center().y);
            }
            _ => {
                let (font, colour) = match b.kind {
                    BlockKind::Heading => (theme::bold(9.0), c::fg_bright()),
                    BlockKind::Code => (egui::FontId::monospace(11.0), c::fg()),
                    BlockKind::Quote => (theme::regular(8.5), c::fg_dim()),
                    _ => (theme::regular(8.5), c::fg()),
                };
                let lead = if b.kind == BlockKind::Quote || b.kind == BlockKind::Code { 10.0 } else { 0.0 };
                let bullet_w = if b.bullet.is_some() { 16.0 } else { 0.0 };
                let wrap = (width - indent - lead - bullet_w).max(40.0);
                let galley = ui.painter().layout(b.text.clone(), font.clone(), colour, wrap);
                let h = galley.size().y + if b.kind == BlockKind::Code { 8.0 } else { 0.0 };
                let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
                let p = ui.painter();
                let x = rect.left() + indent + lead + bullet_w;
                match b.kind {
                    BlockKind::Quote => {
                        let bar = Rect::from_min_size(pos2(rect.left() + indent, rect.top()), vec2(2.0, rect.height()));
                        p.rect_filled(bar, CornerRadius::same(1), c::divider());
                    }
                    BlockKind::Code => {
                        let field = Rect::from_min_max(pos2(rect.left() + indent, rect.top()), rect.max);
                        p.rect_filled(field, CornerRadius::same(theme::R_CHIP), c::input());
                    }
                    _ => {}
                }
                if let Some(bullet) = &b.bullet {
                    p.text(pos2(x - bullet_w, rect.top()), Align2::LEFT_TOP, bullet, font.clone(), c::fg_dim());
                }
                let top = rect.top() + if b.kind == BlockKind::Code { 4.0 } else { 0.0 };
                p.galley(pos2(x, top), galley, colour);
                widgets::describe(&resp, Role::Label, &b.text);
            }
        }
    }
}

fn skeleton(ui: &mut Ui) {
    let phase = widgets::shimmer_phase(ui.ctx());
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 230.0), Sense::hover());
    widgets::describe(&resp, Role::Label, "Loading ticket…");
    let p = ui.painter();
    let bar = |y: f32, x: f32, w: f32, h: f32| Rect::from_min_size(pos2(rect.left() + x, rect.top() + y), vec2(w, h));
    widgets::skeleton_bar(p, bar(0.0, 0.0, width * 0.86, 12.0), phase, 1.0);
    widgets::skeleton_bar(p, bar(18.0, 0.0, width * 0.52, 12.0), phase, 1.0);
    for i in 0..5 {
        let y = 46.0 + i as f32 * 19.0;
        widgets::skeleton_bar(p, bar(y, 0.0, 60.0, 8.0), phase, 0.8);
        widgets::skeleton_bar(p, bar(y, LABEL_W, width * [0.4, 0.3, 0.45, 0.35, 0.25][i], 8.0), phase, 0.8);
    }
    for i in 0..4 {
        let y = 158.0 + i as f32 * 16.0;
        widgets::skeleton_bar(p, bar(y, 0.0, width * [0.95, 0.9, 0.97, 0.6][i], 8.0), phase, 0.7);
    }
}

fn problem_note(ui: &mut Ui, problem: &Problem, acts: &mut Acts) {
    let width = ui.available_width();
    let message = problem.message();
    let font = theme::regular(8.5);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 40.0), Sense::hover());
    let p = ui.painter();
    let radius = CornerRadius::same(theme::R_BUTTON);
    p.rect_filled(rect, radius, theme::alpha(c::warn(), 0.10));
    p.rect_stroke(rect, radius, Stroke::new(1.0, theme::alpha(c::warn(), 0.35)), StrokeKind::Inside);
    widgets::paint_warning(p, pos2(rect.left() + 16.0, rect.center().y), 13.0, c::warn());
    let shown = widgets::elided(ui, &message, &font, width - 40.0);
    p.text(pos2(rect.left() + 30.0, rect.center().y), Align2::LEFT_CENTER, &shown, font, c::warn());
    widgets::describe(&resp, Role::Label, &message);
    if matches!(problem, Problem::Offline | Problem::Failed(_) | Problem::Unreadable) {
        ui.add_space(8.0);
        let retry = Clickable {
            text: "Try again",
            font: theme::regular(8.5),
            color: c::fg(),
            hover_color: c::fg_bright(),
            bg: Some(c::input()),
            hover_bg: Some(c::chip()),
            pad: vec2(12.0, 5.0),
            label: None,
            min_size: vec2(0.0, 26.0),
        };
        if retry.show(ui).clicked() {
            acts.retry = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: WorkArea = WorkArea { left: 0, top: 0, right: 1920, bottom: 1032 };

    #[test]
    fn the_panel_sits_beside_the_overlay_on_the_roomier_side() {
        let size = vec2(QV_W, QV_H);
        let right = placement::Rect { x: 1650, y: 800, w: 260, h: 222 };
        let r = panel_rect(right, size, 1.0, AREA);
        assert_eq!(r.h, QV_H as i32);
        assert_eq!(r.x + r.w, 1650 - 8, "left of an overlay on the right");
        assert_eq!(r.y + r.h, 1022, "bottom edges level");
        let left = placement::Rect { x: 10, y: 10, w: 260, h: 200 };
        let r = panel_rect(left, size, 1.5, AREA);
        assert_eq!((r.x, r.y), (10 + 260 + 12, 10), "right of an overlay on the left, tops level");
        assert!(r.y + r.h <= AREA.bottom && r.x + r.w <= AREA.right);
        let tall = panel_rect(placement::Rect { x: 1650, y: 100, w: 260, h: 50 }, vec2(QV_W, 2000.0), 1.0, AREA);
        assert_eq!(tall.y, 0, "never off the top");
    }
}
