//! Quick search (its window, the debounce and the search thread) and the
//! overlay's "Mine" view (the toggle, the list and the Mine thread's
//! reports, smart-alert cards included).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, CornerRadius, Id, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId, pos2, vec2,
};
use jo_core::config;
use serde_json::json;

use crate::app::{OverlayApp, UiEvent};
use crate::mine::{Me, MineCmd, MineList, MineUpdate};
use crate::platform;
use crate::search::{self, Hit, Results};
use crate::theme::{self, Icon, c};
use crate::ticket::SlaTone;
use crate::view::grid;
use crate::widgets;

pub const SEARCH_TITLE: &str = "Jira Overlay — Search";
/// The search window's width and rows (points).
pub const SEARCH_W: f32 = 420.0;
const INPUT_H: f32 = 44.0;
const ROW_H: f32 = 36.0;
const NOTE_H: f32 = 34.0;
/// Result rows visible before the list scrolls.
const VISIBLE_ROWS: usize = 8;
const PAD: f32 = 12.0;
const KEY_W: f32 = 64.0;

/// The open search box.
pub struct SearchUi {
    pub state: search::State,
    pub hwnd: Option<isize>,
    focus: bool,
    since: Instant,
    alpha: f32,
    /// It has had the keyboard focus (losing it then closes the box).
    had_focus: bool,
    /// The previous answer, shown (dimmed) while the next one loads.
    last_hits: Vec<Hit>,
}

impl SearchUi {
    pub fn new() -> Self {
        Self {
            state: search::State::default(),
            hwnd: None,
            focus: true,
            since: Instant::now(),
            alpha: 0.0,
            had_focus: false,
            last_hits: Vec::new(),
        }
    }

    /// The rows shown now (the last answer while loading).
    fn rows(&self) -> (&[Hit], bool) {
        match &self.state.results {
            Results::Done(hits) => (hits, false),
            Results::Loading => (&self.last_hits, true),
            _ => (&[], false),
        }
    }
}

impl Default for SearchUi {
    fn default() -> Self {
        Self::new()
    }
}

/// The search window's height for what it shows (points).
pub fn search_height(results: &Results, previous: usize) -> f32 {
    let body = match results {
        Results::Done(hits) if !hits.is_empty() => hits.len().min(VISIBLE_ROWS) as f32 * ROW_H + 6.0,
        Results::Loading if previous > 0 => previous.min(VISIBLE_ROWS) as f32 * ROW_H + 6.0,
        Results::Loading => 3.0 * ROW_H + 6.0,
        _ => NOTE_H,
    };
    INPUT_H + body
}

/// The overlay's "Mine" view.
pub struct MineUi {
    pub me: Option<Me>,
    pub list: Option<MineList>,
    /// The user's choice (`overlayView`); shown only while available.
    pub wanted: bool,
    /// Shared with the Mine thread: the view is on screen.
    pub view: Arc<AtomicBool>,
    pub tx: Option<Sender<MineCmd>>,
    pub fetched: Option<Instant>,
}

impl MineUi {
    pub fn new(wanted: bool) -> Self {
        Self { me: None, list: None, wanted, view: Arc::default(), tx: None, fetched: None }
    }

    /// The desk and Jira let Mine work (the toggle shows).
    pub fn available(&self) -> bool {
        self.list.is_some()
    }

    /// The overlay is showing Mine instead of the queues.
    pub fn showing(&self) -> bool {
        self.wanted && self.available()
    }
}

impl OverlayApp<'_> {
    // ── Quick search ────────────────────────────────────────────────────

    /// Open the search box (or give it the focus again).
    pub fn open_search(&mut self) {
        match &mut self.search {
            Some(s) => s.focus = true,
            None => self.search = Some(SearchUi::new()),
        }
        (self.waker)();
    }

    pub fn close_search(&mut self) {
        self.search = None;
    }

    /// Start a debounced search that is due; returns when the next is due.
    pub fn search_logic(&mut self, now: Instant) -> Option<Instant> {
        let cfg = self.config();
        let s = self.search.as_mut()?;
        if let Some((seq, jql)) = s.state.take_due(now, &cfg) {
            let jira = self
                .search_client
                .get_or_insert_with(|| Arc::new(crate::poll::client(&cfg, &self.svc.make_transport)))
                .clone();
            let (tx, waker) = (self.tx.clone(), self.waker.clone());
            let _ = std::thread::Builder::new().name("quick-search".into()).spawn(move || {
                let result = search::run(&jira, &jql);
                let _ = tx.send(UiEvent::Searched { seq, result });
                waker();
            });
        }
        self.search.as_ref()?.state.due_at()
    }

    /// A search came back.
    pub fn search_finished(&mut self, seq: u64, result: Result<Vec<Hit>, search::Failure>) {
        if let Some(s) = &mut self.search
            && s.state.finished(seq, result)
            && let Results::Done(hits) = &s.state.results
        {
            s.last_hits = hits.clone();
        }
    }

    pub fn search_window(&mut self, ctx: &egui::Context) {
        let Some(s) = self.search.as_ref() else { return };
        let (hits, _) = s.rows();
        let height = search_height(&s.state.results, hits.len());
        let size = vec2(SEARCH_W, height);
        let anchor = self.rect;
        let area = self.work_area_at(anchor.x + anchor.w / 2, anchor.y + anchor.h / 2);
        let (target, _) = crate::windows::popup_rect(anchor, size, self.ppp, area);
        let ppp = self.ppp;
        let cfg = self.config();
        let id = ViewportId::from_hash_of("quick-search");
        let can_create = self.can_create;
        let Some(s) = self.search.as_mut() else { return };
        if s.hwnd.is_none() && !can_create {
            return; // its window comes with the next frame (see `wake_hidden`)
        }
        let mut builder = ViewportBuilder::default()
            .with_title(SEARCH_TITLE)
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_visible(false)
            .with_inner_size(size);
        if let Some(h) = s.hwnd {
            if platform::window_rect(h) != Some((target.x, target.y, target.w, target.h)) {
                platform::set_window_rect(h, target.x, target.y, target.w, target.h);
            }
            let t = if theme::c::motion() { s.since.elapsed().as_secs_f32() / 0.12 } else { 1.0 };
            let alpha = theme::ease_out(t.min(1.0));
            if (alpha - s.alpha).abs() > 0.004 {
                platform::set_alpha(h, alpha);
                s.alpha = alpha;
            }
            if t < 1.0 {
                ctx.request_repaint();
            }
        } else {
            builder = builder.with_position(pos2(target.x as f32 / ppp, target.y as f32 / ppp));
        }
        let focus_now = std::mem::take(&mut s.focus);
        if focus_now {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
            if let Some(h) = s.hwnd {
                platform::focus(h);
            }
        }
        let mut open: Option<String> = None;
        let mut close = false;
        let mut edited = false;
        let mut had_focus = s.had_focus;
        ctx.show_viewport_immediate(id, builder, |ui, _| {
            let ctx = ui.ctx().clone();
            let full = ui.max_rect();
            let p = ui.painter();
            p.rect_filled(full, CornerRadius::ZERO, c::surface());
            p.rect_stroke(full, CornerRadius::ZERO, Stroke::new(1.0, c::border()), StrokeKind::Inside);
            // The input row: a magnifier, the text, an "Esc" keycap.
            let row = Rect::from_min_size(full.min, vec2(full.width(), INPUT_H));
            widgets::paint_icon(
                ui.painter(),
                Icon::Search,
                pos2(row.left() + PAD + 7.0, row.center().y),
                14.0,
                c::fg_dim(),
            );
            let esc_font = theme::regular(7.0);
            let esc_size = widgets::text_size(ui, "Esc", &esc_font) + vec2(10.0, 4.0);
            let esc =
                Rect::from_min_size(pos2(row.right() - PAD - esc_size.x, row.center().y - esc_size.y / 2.0), esc_size);
            ui.painter().rect_stroke(
                esc,
                CornerRadius::same(theme::R_CHIP),
                Stroke::new(1.0, c::border()),
                StrokeKind::Inside,
            );
            ui.painter().text(
                crate::view::optical_centre(esc, &esc_font),
                Align2::CENTER_CENTER,
                "Esc",
                esc_font,
                c::fg_dim(),
            );
            let field = Rect::from_min_max(
                pos2(row.left() + PAD + 22.0, row.top() + 8.0),
                pos2(esc.left() - 8.0, row.bottom() - 8.0),
            );
            let edit = egui::TextEdit::singleline(&mut s.state.input)
                .id(Id::unique("quick-search-input"))
                .hint_text("Ticket key, words, or jql: query")
                .font(theme::regular(10.0))
                .text_color(c::fg_bright())
                .frame(egui::Frame::NONE)
                .desired_width(field.width())
                .align(Align2::LEFT_CENTER);
            let resp = ui.put(field, edit);
            if focus_now || !had_focus {
                resp.request_focus();
            }
            // Windows' focus, not egui's: a hotkey from another app may not
            // be allowed to take it (then a click on the box does).
            if resp.has_focus() && ctx.input(|i| i.viewport().focused) == Some(true) {
                had_focus = true;
            }
            if resp.changed() {
                edited = true;
            }
            widgets::hairline(ui.painter(), full.left(), full.right(), row.bottom() - 1.0);

            // Keys: arrows move, Enter opens, Escape closes.
            let (down, up, enter, escape) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::Enter),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            if down || up {
                s.state.move_selection(down);
            }
            if enter {
                open = s.state.chosen(&cfg);
            }
            if escape || ctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            // Clicking elsewhere (the box lost the focus) closes it too.
            if had_focus && ctx.input(|i| i.viewport().focused) == Some(false) {
                close = true;
            }

            let body = Rect::from_min_max(pos2(full.left(), row.bottom()), full.max);
            let mut child =
                ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
            child.spacing_mut().item_spacing = Vec2::ZERO;
            if let Some(key) = results(&mut child, s, body.width()) {
                open = Some(key);
            }
        });
        if edited && let Some(s) = self.search.as_mut() {
            s.state.edited(Instant::now());
            ctx.request_repaint_after(search::DEBOUNCE);
        }
        let Some(s) = self.search.as_mut() else { return };
        s.had_focus = had_focus;
        if s.hwnd.is_none()
            && let Some(h) = platform::find_own_window(SEARCH_TITLE)
        {
            s.hwnd = Some(h);
            s.since = Instant::now();
            platform::round_corners(h, false);
            platform::set_alpha(h, 0.0);
            s.alpha = 0.0;
            platform::set_window_rect(h, target.x, target.y, target.w, target.h);
            platform::set_mapped(h, true);
            platform::focus(h);
            ctx.request_repaint();
        }
        if let Some(key) = open {
            self.close_search();
            self.open_ticket(&key);
        } else if close {
            self.close_search();
        }
    }

    // ── Mine ────────────────────────────────────────────────────────────

    /// Switch the overlay between its queues and "Mine" (remembered).
    pub fn set_mine_view(&mut self, on: bool) {
        if self.mine.wanted != on {
            self.mine.wanted = on;
            self.shared().update(|c| c.insert("overlayView".into(), json!(if on { "Mine" } else { "All" })));
            self.shared().save();
        }
        self.mine.view.store(self.mine.showing(), Ordering::SeqCst);
        let stale = self.mine.fetched.is_none_or(|t| t.elapsed() > Duration::from_secs(30));
        if on
            && stale
            && let Some(tx) = &self.mine.tx
        {
            let _ = tx.send(MineCmd::Refresh);
        }
        self.st.resize_requested = true;
    }

    /// The Mine thread reported: the list, and cards for smart alerts
    /// (unless notifications are off or snoozed).
    pub fn mine_update(&mut self, update: MineUpdate) {
        let now = Instant::now();
        self.mine.fetched = Some(now);
        self.mine.me = update.me;
        let was = self.mine.available();
        self.mine.list = update.list;
        if was != self.mine.available() {
            self.title_cache = None;
            self.st.resize_requested = true;
        }
        self.mine.view.store(self.mine.showing(), Ordering::SeqCst);
        let cfg = self.config();
        if update.notices.is_empty() || !config::truthy(&cfg, "notificationsEnabled", true) || self.st.is_snoozed() {
            return;
        }
        let raised = update.notices.into_iter().filter(|n| self.raise(n.clone())).count();
        if raised > 0 && config::truthy(&cfg, "soundEnabled", true) {
            self.svc.platform.beep();
        }
    }

    /// Whether the Mine list shows a ticking time-left column.
    pub fn mine_ticks(&self) -> bool {
        self.mine.showing() && self.mine.list.as_ref().is_some_and(|l| l.has_sla)
    }

    /// The Mine rows in the compact view; returns a clicked ticket's key.
    /// The caller caps and scrolls the list like the queue rows.
    pub fn mine_rows(&mut self, ui: &mut Ui, row_h: f32, drag: &mut bool) -> Option<String> {
        let list = self.mine.list.as_ref()?;
        let width = ui.available_width();
        if list.tickets.is_empty() {
            let font = theme::regular(8.5);
            let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
            let text = "No open tickets assigned to you";
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font, c::fg_dim());
            widgets::describe(&resp, Role::Label, text);
            *drag |= resp.is_pointer_button_down_on();
            return None;
        }
        let warn = crate::stats::at_risk_minutes(&self.config());
        let now_ms = chrono::Utc::now().timestamp_millis();
        let key_font = theme::bold(8.0);
        let name_font = theme::regular(9.0);
        let chip_font = theme::bold(8.0);
        let key_w = list
            .tickets
            .iter()
            .map(|t| widgets::text_size(ui, &t.key, &key_font).x)
            .fold(0.0, f32::max)
            .min(width * 0.35)
            + 8.0;
        let mut clicked = None;
        for t in &list.tickets {
            let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let hover = widgets::hover_t(ui, &resp);
            let p = ui.painter();
            if hover > 0.0 {
                let tint = rect.expand2(vec2(grid::TINT_OUT, 0.0));
                p.rect_filled(tint, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::hover(), hover));
            }
            let y = crate::view::optical_left(rect, &name_font).y;
            let mut right = rect.right();
            if let Some((text, tone)) = t.remaining(now_ms, warn).filter(|_| list.has_sla) {
                let colour = match tone {
                    SlaTone::Alert => c::alert(),
                    SlaTone::Warn => c::warn(),
                    _ => c::fg_bright(),
                };
                let chip_h = if row_h < grid::ROW_H { grid::CHIP_H_COMPACT } else { grid::CHIP_H };
                let w = (widgets::figures_width(p, &text, &chip_font) + 12.0).max(28.0).round();
                let chip =
                    Rect::from_min_size(pos2(right - w, (rect.center().y - chip_h / 2.0).round()), vec2(w, chip_h));
                let fill = match tone {
                    SlaTone::Alert => theme::alpha(c::alert(), 0.16),
                    SlaTone::Warn => theme::alpha(c::warn(), 0.16),
                    _ => c::badge(),
                };
                p.rect_filled(chip, CornerRadius::same(theme::R_CHIP), fill);
                let at = crate::view::optical_centre(chip, &chip_font);
                widgets::figures(p, at, Align2::CENTER_CENTER, &text, &chip_font, colour);
                right = chip.left() - 8.0;
            }
            let key_colour = theme::lerp(c::accent(), c::accent_hi(), hover);
            let key = widgets::elided(ui, &t.key, &key_font, key_w - 8.0);
            p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, &key, key_font.clone(), key_colour);
            let room = (right - rect.left() - key_w).max(10.0);
            let summary = widgets::elided(ui, &t.summary, &name_font, room);
            let colour = theme::lerp(c::fg(), c::fg_bright(), hover * 0.7);
            p.text(pos2(rect.left() + key_w, y), Align2::LEFT_CENTER, &summary, name_font.clone(), colour);
            let detail: Vec<&str> =
                [t.status.as_ref().map(|s| s.name.as_str()), t.priority.as_deref()].into_iter().flatten().collect();
            widgets::describe_with(&resp, Role::Button, || format!("{} {}", t.key, t.summary));
            let resp = resp.on_hover_text(if detail.is_empty() {
                t.summary.clone()
            } else {
                format!("{}\n{}", t.summary, detail.join(" · "))
            });
            *drag |= resp.is_pointer_button_down_on();
            if resp.clicked() {
                clicked = Some(t.key.clone());
            }
        }
        clicked
    }

    /// The header's "All | Mine" switch (only while Mine is available);
    /// returns its width so the title leaves room. `right` is where it ends.
    pub fn view_switch(&mut self, ui: &mut Ui, right: f32, centre_y: f32) -> Option<bool> {
        if !self.mine.available() {
            return None;
        }
        let font = theme::regular(7.5);
        let labels = [("All", "All queues", false), ("Mine", "My tickets", true)];
        let widths: Vec<f32> = labels.iter().map(|(t, ..)| widgets::text_size(ui, t, &font).x + 12.0).collect();
        let total: f32 = widths.iter().sum::<f32>() + 2.0;
        let outer = Rect::from_min_size(pos2(right - total, centre_y - 9.0), vec2(total, 18.0));
        ui.painter().rect_filled(outer, CornerRadius::same(theme::R_BUTTON), c::input());
        let mut x = outer.left() + 1.0;
        let mut picked = None;
        let showing = self.mine.showing();
        for ((text, label, mine), w) in labels.into_iter().zip(widths) {
            let seg = Rect::from_min_size(pos2(x, outer.top() + 1.0), vec2(w, outer.height() - 2.0));
            x += w;
            let resp = ui.interact(seg, Id::unique(("view-switch", text)), Sense::click());
            let on = mine == showing;
            let hover = widgets::hover_t(ui, &resp);
            let p = ui.painter();
            if on {
                p.rect_filled(seg, CornerRadius::same(theme::R_CHIP), c::surface());
                p.rect_stroke(
                    seg,
                    CornerRadius::same(theme::R_CHIP),
                    Stroke::new(1.0, c::border()),
                    StrokeKind::Inside,
                );
            } else if hover > 0.0 {
                p.rect_filled(seg, CornerRadius::same(theme::R_CHIP), theme::alpha(c::chip(), hover));
            }
            let colour = if on { c::accent() } else { theme::lerp(c::fg_dim(), c::fg_bright(), hover) };
            p.text(crate::view::optical_centre(seg, &font), Align2::CENTER_CENTER, text, font.clone(), colour);
            let enabled = resp.enabled();
            resp.widget_info(|| egui::WidgetInfo::selected(Role::RadioButton, enabled, on, label));
            let resp = resp.on_hover_text(label);
            if resp.clicked() && !on {
                picked = Some(mine);
            }
        }
        picked
    }

    /// The switch's width (points) when shown, for fitting the title.
    pub fn view_switch_width(&self, ui: &Ui) -> f32 {
        if !self.mine.available() {
            return 0.0;
        }
        let font = theme::regular(7.5);
        ["All", "Mine"].iter().map(|t| widgets::text_size(ui, t, &font).x + 12.0).sum::<f32>() + 2.0 + 8.0
    }
}

/// The result list: rows (two lines each), skeletons, or a note. Returns a
/// clicked row's key.
fn results(ui: &mut Ui, s: &mut SearchUi, width: f32) -> Option<String> {
    let note = |ui: &mut Ui, text: &str, colour: egui::Color32| {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, NOTE_H), Sense::hover());
        let font = theme::regular(8.5);
        let shown = widgets::elided(ui, text, &font, width - 2.0 * PAD);
        ui.painter().text(pos2(rect.left() + PAD, rect.center().y), Align2::LEFT_CENTER, &shown, font, colour);
        widgets::describe(&resp, Role::Label, text);
    };
    match &s.state.results {
        Results::Idle => {
            note(ui, "Type a ticket key, some words, or jql: and a query", c::fg_dim());
            return None;
        }
        Results::Failed(f) => {
            note(ui, &f.message(), c::warn());
            return None;
        }
        Results::Done(hits) if hits.is_empty() => {
            note(ui, "No matching tickets", c::fg_dim());
            return None;
        }
        _ => {}
    }
    let (hits, stale) = s.rows();
    if hits.is_empty() {
        let phase = widgets::shimmer_phase(ui.ctx());
        for i in 0..3 {
            let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::hover());
            let (top, bottom) = (rect.top() + 12.5, rect.top() + 26.5);
            let x = rect.left() + PAD + KEY_W;
            let len = [0.8, 0.6, 0.7][i];
            let bar = |x0: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(x0, y - h / 2.0), vec2(w, h));
            widgets::skeleton_bar(ui.painter(), bar(rect.left() + PAD, top, 44.0, 8.0), phase, 1.0);
            widgets::skeleton_bar(ui.painter(), bar(x, top, (rect.right() - PAD - x) * len, 8.0), phase, 1.0);
            widgets::skeleton_bar(ui.painter(), bar(x, bottom, (rect.right() - PAD - x) * len * 0.4, 6.0), phase, 0.8);
        }
        return None;
    }
    let hits = hits.to_vec();
    let selected = s.state.selected;
    let mut clicked = None;
    let now = chrono::Utc::now();
    egui::ScrollArea::vertical().id_salt("search-results").max_height(VISIBLE_ROWS as f32 * ROW_H + 6.0).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for (i, hit) in hits.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
                if i == selected && !stale {
                    resp.scroll_to_me(None);
                }
                let hover = widgets::hover_t(ui, &resp).max(if i == selected { 1.0 } else { 0.0 });
                let alpha = if stale { 0.5 } else { 1.0 };
                let p = ui.painter();
                if hover > 0.0 {
                    let tint = rect.shrink2(vec2(PAD - 6.0, 1.0));
                    let fill = if i == selected { c::accent_soft() } else { c::hover() };
                    p.rect_filled(tint, CornerRadius::same(theme::R_BUTTON), theme::alpha(fill, hover * alpha));
                }
                let (left, right) = (rect.left() + PAD, rect.right() - PAD);
                let (top, bottom) = (rect.top() + 12.5, rect.top() + 26.5);
                let a = |col: egui::Color32| theme::alpha(col, alpha);
                p.text(pos2(left, top), Align2::LEFT_CENTER, &hit.key, theme::bold(8.0), a(c::accent()));
                let text_x = left + KEY_W;
                let font = theme::regular(8.5);
                let shown = widgets::elided(ui, &hit.summary, &font, (right - text_x).max(0.0));
                p.text(pos2(text_x, top), Align2::LEFT_CENTER, &shown, font, a(c::fg_bright()));
                let small = theme::regular(7.5);
                let mut x = text_x;
                if let Some(status) = &hit.status {
                    let colour = crate::quickview::category_colour(status.category);
                    p.circle_filled(pos2(x + 3.0, bottom), 3.0, a(colour));
                    let drawn = p.text(
                        pos2(x + 10.0, bottom),
                        Align2::LEFT_CENTER,
                        &status.name,
                        small.clone(),
                        a(c::fg_dim()),
                    );
                    x = drawn.right() + 10.0;
                }
                let age = hit.created.map(|t| crate::notify::relative_time(t, now).replace(" ago", ""));
                let rest = [hit.assignee.as_deref().or(Some("Unassigned")), age.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                let rest = widgets::elided(ui, &rest, &small, (right - x).max(0.0));
                p.text(pos2(x, bottom), Align2::LEFT_CENTER, &rest, small, a(c::fg_dim()));
                widgets::describe(&resp, Role::Button, &format!("{} {}", hit.key, hit.summary));
                if resp.hovered() && !stale {
                    s.state.selected = i;
                }
                if resp.clicked() {
                    clicked = Some(hit.key.clone());
                }
            }
            ui.add_space(6.0);
        },
    );
    if stale {
        let bar = Rect::from_min_size(pos2(ui.max_rect().left(), ui.max_rect().top()), vec2(width, 2.0));
        widgets::skeleton_bar(ui.painter(), bar, widgets::shimmer_phase(ui.ctx()), 1.0);
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_box_grows_with_its_answer_and_stays_put_while_loading() {
        let hit = |k: &str| Hit { key: k.into(), summary: "s".into(), status: None, assignee: None, created: None };
        let idle = search_height(&Results::Idle, 0);
        assert_eq!(idle, INPUT_H + NOTE_H);
        assert_eq!(search_height(&Results::Done(vec![]), 0), idle, "no matches: one note");
        let two = search_height(&Results::Done(vec![hit("A-1"), hit("A-2")]), 2);
        assert_eq!(two, INPUT_H + 2.0 * ROW_H + 6.0);
        assert_eq!(search_height(&Results::Loading, 2), two, "the last answer holds its place while loading");
        let many = search_height(&Results::Done((0..20).map(|i| hit(&format!("A-{i}"))).collect()), 20);
        assert_eq!(many, INPUT_H + VISIBLE_ROWS as f32 * ROW_H + 6.0, "longer lists scroll");
    }
}
