//! Secondary windows: the alert popup, the snooze menu, the first-run
//! pickers, the team report and its people picker.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Rect, Role, Sense, Stroke, Ui, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId, pos2, vec2,
};
use jo_core::config::{self, Config};
use serde_json::{Value, json};

use crate::alerts::{self, PopupLine};
use crate::app::{OverlayApp, Services, UiEvent, Waker};
use crate::model::Desk;
use crate::placement;
use crate::platform;
use crate::preview;
use crate::report::{self, Outcome, Person, RankRow, ReportGate};
use crate::stats;
use crate::theme::{self, c};
use crate::widgets::{self, Check, Clickable};

pub const POPUP_TITLE: &str = "Jira Overlay — Alerts";
pub const PREVIEW_TITLE: &str = "Jira Overlay — Preview";
const ALERT_HEADER: &str = "  ALERT QUEUE — click to open  ";
/// Popups fade, slide and grow in over this long (spring-eased).
pub const POPUP_IN: Duration = Duration::from_millis(240);
/// Popups are this wide (points), or as wide as a wider overlay up to
/// [`POPUP_MAX_W`]; long text is cut to fit. Fixed before a popup is
/// shown, so it never changes width (or moves sideways) while it loads.
pub const POPUP_W: f32 = 420.0;
pub const POPUP_MAX_W: f32 = 460.0;
const KEY_W: f32 = 78.0;

/// The fixed row heights (points) popups are laid out with, so a popup's
/// size is known from its data before anything is drawn.
pub mod metrics {
    /// The title strip and its rule.
    pub const HEAD: f32 = 34.0;
    /// One ticket (two lines), skeleton rows included.
    pub const TICKET: f32 = 42.0;
    /// A queue heading in the alert popup.
    pub const GROUP: f32 = 24.0;
    /// "…and n more".
    pub const MORE: f32 = 24.0;
    /// "Could not load this queue" and the like.
    pub const NOTE: f32 = 44.0;
    /// The alert popup's Dismiss strip.
    pub const DISMISS: f32 = 46.0;
    /// Space under the last row.
    pub const PAD: f32 = 6.0;
}

/// What a popup lists: lines, or skeleton rows while they load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Lines(Vec<PopupLine>),
    Loading(usize),
}

/// A popup's width (points) beside an overlay `overlay_w` points wide.
pub fn popup_width(overlay_w: f32) -> f32 {
    overlay_w.clamp(POPUP_W, POPUP_MAX_W)
}

/// A popup's height (points) for `body`, from the fixed row heights.
pub fn popup_height(body: &Body, dismiss: bool) -> f32 {
    let rows: f32 = match body {
        Body::Loading(n) => *n as f32 * metrics::TICKET,
        Body::Lines(lines) => lines
            .iter()
            .map(|line| match line {
                PopupLine::Header(_) => metrics::GROUP,
                PopupLine::Ticket { .. } => metrics::TICKET,
                PopupLine::More(_) => metrics::MORE,
                PopupLine::Note(_) => metrics::NOTE,
            })
            .sum(),
    };
    metrics::HEAD + rows + if dismiss { metrics::DISMISS } else { metrics::PAD }
}

/// A popup's size (points).
pub fn popup_size(overlay_w: f32, body: &Body, dismiss: bool) -> Vec2 {
    vec2(popup_width(overlay_w), popup_height(body, dismiss))
}

/// Skeleton rows while a queue's preview loads: as many as it will show.
pub fn loading_rows(count: Option<u64>) -> usize {
    count.map_or(3, |n| (n as usize).clamp(1, preview::LIMIT))
}

/// Where a `size`-point popup goes beside the overlay at `anchor` (physical
/// pixels): its right edge on the overlay's, above it (else below), on the
/// overlay's monitor `area`. Returns the rectangle and whether it is above.
pub fn popup_rect(anchor: placement::Rect, size: Vec2, ppp: f32, area: platform::WorkArea) -> (placement::Rect, bool) {
    let px = ((size.x * ppp).round() as i32, (size.y * ppp).round() as i32);
    let spot = placement::popup_spot(anchor, px, area, (6.0 * ppp).round() as i32);
    (placement::Rect { x: spot.x, y: spot.y, w: px.0, h: px.1 }, spot.above)
}

/// Move and resize a popup window to `target` (physical pixels) while it
/// fades, slides and grows in (spring-eased over [`POPUP_IN`]); returns
/// the alpha applied and whether it is still animating. Called before the
/// popup's frame is drawn, so a new size never shows at an old position.
fn drive_popup(
    hwnd: isize,
    since: Instant,
    applied: f32,
    target: placement::Rect,
    above: bool,
    ppp: f32,
) -> (f32, bool) {
    let t = if theme::c::motion() { since.elapsed().as_secs_f32() / POPUP_IN.as_secs_f32() } else { 1.0 };
    let eased = theme::spring(t.min(1.0));
    let slide = ((1.0 - eased) * 8.0 * ppp).round() as i32;
    let y = if above { target.y + slide } else { target.y - slide };
    if platform::window_rect(hwnd) != Some((target.x, y, target.w, target.h)) {
        platform::set_window_rect(hwnd, target.x, y, target.w, target.h);
    }
    let alpha = theme::ease_out(t.min(1.0) * 1.4);
    let mut applied_alpha = applied;
    if (applied - alpha).abs() > 0.001 {
        platform::set_alpha(hwnd, alpha);
        applied_alpha = alpha;
    }
    (applied_alpha, t < 1.0)
}

/// The popup content's entrance scale (0.97 growing to 1), spring-eased.
fn entrance(since: Option<Instant>) -> f32 {
    match since {
        Some(at) if theme::c::motion() => {
            let t = at.elapsed().as_secs_f32() / POPUP_IN.as_secs_f32();
            0.97 + 0.03 * theme::spring(t)
        }
        _ => 1.0,
    }
}

/// First-run "Which queues should trigger alerts?".
pub struct AlertPicker {
    pub names: Vec<String>,
    pub ticks: Vec<bool>,
}

impl AlertPicker {
    pub fn new(names: Vec<String>) -> Self {
        let ticks = vec![false; names.len()];
        Self { names, ticks }
    }

    pub fn chosen(&self) -> Vec<String> {
        self.names.iter().zip(&self.ticks).filter(|(_, t)| **t).map(|(n, _)| n.clone()).collect()
    }
}

/// "Which service desk to monitor?"; the poller waits for the answer.
pub struct DeskPicker {
    pub desks: Vec<Desk>,
    reply: Sender<Desk>,
}

impl DeskPicker {
    pub fn new(desks: Vec<Desk>, reply: Sender<Desk>) -> Self {
        Self { desks, reply }
    }

    /// Closing without choosing takes the first desk, never stranding the poll.
    pub fn answer(self, desk: Option<Desk>) {
        if let Some(desk) = desk.or_else(|| self.desks.first().cloned()) {
            let _ = self.reply.send(desk);
        }
    }
}

/// The team report window's state.
pub struct ReportWindow {
    pub range: String,
    pub basis: String,
    pub from: String,
    pub to: String,
    pub people: Vec<Person>,
    pub results: Vec<(String, Option<u64>)>,
    /// Per-person SLA % and median, parallel to `results`.
    pub stats: Vec<report::PersonStats>,
    pub rows: Vec<RankRow>,
    pub subtitle: String,
    pub status: (String, bool),
    pub gate: Arc<ReportGate>,
    pub picker: Option<PeoplePicker>,
    pub focus: bool,
}

/// "Tick everyone the report should cover".
pub struct PeoplePicker {
    pub current: Vec<Person>,
    pub rows: Vec<(Person, bool)>,
}

impl PeoplePicker {
    pub fn new(current: &[Person]) -> Self {
        let chosen = report::chosen_predicate(current);
        Self { current: current.to_vec(), rows: current.iter().map(|p| (p.clone(), chosen(p))).collect() }
    }

    /// Discovery landed: merge, keeping any ticks made meanwhile.
    pub fn discovered(&mut self, found: Vec<Person>) {
        let (people, _) = report::merge(&self.current, found);
        self.rows = report::repopulate(&self.rows, people, report::chosen_predicate(&self.current));
    }

    pub fn chosen(&self) -> Vec<Person> {
        self.rows.iter().filter(|(_, t)| *t).map(|(p, _)| p.clone()).collect()
    }
}

impl ReportWindow {
    pub fn new(cfg: &Config) -> Self {
        let today = stats::today();
        Self {
            range: report::initial_range(cfg),
            basis: config::get_str(cfg, "reportBasis", "resolved").to_owned(),
            from: (today - chrono::Days::new(29)).format("%Y-%m-%d").to_string(),
            to: today.format("%Y-%m-%d").to_string(),
            people: report::report_users(cfg),
            results: Vec::new(),
            stats: Vec::new(),
            rows: Vec::new(),
            subtitle: String::new(),
            status: (String::new(), false),
            gate: Arc::new(ReportGate::default()),
            picker: None,
            focus: false,
        }
    }

    pub fn period(&self) -> Option<(chrono::NaiveDate, chrono::NaiveDate)> {
        report::period(&self.range, &self.from, &self.to, stats::today())
    }

    /// Start a count (Python `refresh`): superseded counts never render.
    pub fn refresh(&mut self, cfg: &Config, svc: &Services, tx: &Sender<UiEvent>, waker: &Waker) {
        if self.gate.closed.load(Ordering::SeqCst) {
            return;
        }
        let Some((start, end)) = self.period() else {
            self.status = ("Dates must be yyyy-mm-dd".into(), true);
            return;
        };
        let desk = config::get_str(cfg, "serviceDeskName", "Service desk");
        self.subtitle = format!("{desk}  ·  {} to {}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"));
        if self.people.is_empty() {
            self.rows.clear();
            self.status = ("No people chosen yet — use People…".into(), false);
            return;
        }
        let seq = self.gate.seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.status = ("Counting…".into(), false);
        let (cfg, people, basis) = (cfg.clone(), self.people.clone(), self.basis.clone());
        let (make, gate, tx, waker) = (svc.make_transport.clone(), self.gate.clone(), tx.clone(), waker.clone());
        let _ = std::thread::Builder::new().name("team-report".into()).spawn(move || {
            let wanted = move || gate.wanted(seq);
            if let Some(outcome) = report::count_all(seq, &cfg, &people, (&basis, start, end), &make, &wanted) {
                let _ = tx.send(UiEvent::ReportDone(outcome));
                waker();
            }
        });
    }

    pub fn done(&mut self, outcome: Outcome) {
        if !self.gate.wanted(outcome.seq) {
            return;
        }
        self.rows = report::ranking(&outcome.results, &outcome.stats, outcome.total);
        self.status = report::coverage_status(&outcome);
        self.results = outcome.results;
        self.stats = outcome.stats;
    }

    pub fn export(&mut self, root: &Path, platform: &dyn platform::Platform) {
        if self.results.is_empty() {
            self.status = ("Nothing to export yet".into(), true);
            return;
        }
        let (start, end) = self.period().unwrap_or((stats::today(), stats::today()));
        let path = report::export_path(root, start, end);
        match std::fs::write(&path, report::csv_text(&self.results, &self.stats, start, end, &self.basis)) {
            Ok(()) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.status = (format!("Saved {name}"), false);
                platform.open_document(&path);
            }
            Err(e) => self.status = (format!("Could not save: {e}"), true),
        }
    }
}

#[derive(Default)]
struct ReportActions {
    refresh: bool,
    people: bool,
    export: bool,
    close: bool,
}

impl OverlayApp<'_> {
    pub fn secondary_windows(&mut self, ctx: &egui::Context) {
        self.snooze_menu(ctx);
        self.alert_popup(ctx);
        self.preview_popup(ctx);
        self.desk_picker_window(ctx);
        self.alert_picker_window(ctx);
        self.report_window(ctx);
        self.people_picker_window(ctx);
    }

    fn snooze_menu(&mut self, ctx: &egui::Context) {
        let fade_id = Id::unique("snooze-menu-in");
        if !self.snooze_popup {
            ctx.animate_bool_with_time(fade_id, false, 0.0); // the next open fades in again
            return;
        }
        let t = theme::spring(ctx.animate_bool_with_time(fade_id, true, theme::secs(0.22)));
        let anchor = self.snooze_anchor;
        let mut picked = None;
        let now = chrono::Local::now();
        let area = egui::Area::new(Id::unique("snooze-popup"))
            .order(egui::Order::Foreground)
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(pos2(anchor.left(), anchor.top() - 4.0 + 8.0 * (1.0 - t)))
            .constrain(true)
            .show(ctx, |ui| {
                ui.multiply_opacity(t.min(1.0) * 0.9 + 0.1 * t);
                let origin = pos2(anchor.left(), anchor.top() - 4.0);
                widgets::scaled(ui, origin, 0.96 + 0.04 * t, |ui| {
                    egui::Frame::new()
                        .fill(c::surface())
                        .stroke(Stroke::new(1.0, c::border_hi()))
                        .corner_radius(theme::R_POPUP)
                        .shadow(egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: c::shadow() })
                        .inner_margin(egui::Margin::same(4))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
                            let head = theme::display_cond(7.0);
                            let (rect, _) = ui.allocate_exact_size(vec2(190.0, 22.0), Sense::hover());
                            widgets::tracked(
                                ui.painter(),
                                pos2(rect.left() + 10.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                "SNOOZE ALERTS",
                                &head,
                                c::fg_dim(),
                                widgets::TRACKING,
                            );
                            for (label, text, minutes) in [
                                ("Snooze 15 min", "15 minutes", 15),
                                ("Snooze 30 min", "30 minutes", 30),
                                ("Snooze 1 hour", "1 hour", 60),
                            ] {
                                let until =
                                    (now + chrono::Duration::minutes(minutes)).format("until %H:%M").to_string();
                                if menu_row(ui, label, text, &until).clicked() {
                                    picked = Some(minutes);
                                }
                            }
                        });
                });
            });
        if let Some(minutes) = picked {
            self.snooze(minutes);
            return;
        }
        let outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p))
        });
        if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.snooze_popup = false;
        }
    }

    /// The ticket popup beside the overlay; each row opens in the browser.
    fn alert_popup(&mut self, ctx: &egui::Context) {
        if !self.st.tooltip_open || self.st.snap.new_issues.is_empty() {
            self.st.tooltip_open = false;
            self.popup_size = None;
            self.popup_hwnd = None;
            self.popup_since = None;
            return;
        }
        let body = Body::Lines(alerts::popup_lines(&self.st.snap.new_issues, &self.st.suggestions));
        let size = popup_size(self.rect.w as f32 / self.ppp, &body, true);
        self.popup_size = Some(size);
        let (target, above) = self.popup_target(size);
        if let (Some(h), Some(since)) = (self.popup_hwnd, self.popup_since) {
            let (alpha, animating) = drive_popup(h, since, self.popup_alpha, target, above, self.ppp);
            self.popup_alpha = alpha;
            if animating {
                ctx.request_repaint();
            }
        }
        let builder = self.popup_builder(POPUP_TITLE, size, target, self.popup_hwnd.is_some());
        let mut open = None;
        let mut dismiss = false;
        let enter = entrance(self.popup_since);
        ctx.show_viewport_immediate(ViewportId::from_hash_of("alert-popup"), builder, |ui, _| {
            popup_frame(ui, enter, above, |ui| {
                popup_contents(ui, size.x, ALERT_HEADER, &body, 1.0, &mut open, Some(&mut dismiss))
            })
        });
        if self.popup_hwnd.is_none() {
            self.popup_hwnd = platform::find_own_window(POPUP_TITLE);
            if let Some(h) = self.popup_hwnd {
                platform::round_corners(h, false);
                let since = Instant::now();
                self.popup_since = Some(since);
                platform::set_alpha(h, 0.0);
                self.popup_alpha = drive_popup(h, since, 0.0, target, above, self.ppp).0;
                platform::set_mapped(h, true);
                ctx.request_repaint();
            }
        }
        if let Some(key) = open {
            let url = self.ticket_url(&key);
            self.svc.platform.open_url(&url);
        }
        if dismiss {
            self.st.mark_all_seen(Instant::now());
            self.popup_hwnd = None;
        }
    }

    /// Where a popup of `size` points goes now (physical pixels), and
    /// whether that is above the overlay.
    fn popup_target(&self, size: Vec2) -> (placement::Rect, bool) {
        let r = self.rect;
        popup_rect(r, size, self.ppp, self.work_area_at(r.x + r.w / 2, r.y + r.h / 2))
    }

    /// A borderless, non-activating popup, created hidden at its final
    /// place and size; it is shown (transparent, then faded in) once found,
    /// and positioned in physical pixels from then on, so egui never moves
    /// it back.
    fn popup_builder(&self, title: &str, size: Vec2, target: placement::Rect, created: bool) -> ViewportBuilder {
        let builder = ViewportBuilder::default()
            .with_title(title)
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            .with_resizable(false)
            .with_visible(false)
            .with_inner_size(size);
        if created {
            return builder;
        }
        builder.with_position(pos2(target.x as f32 / self.ppp, target.y as f32 / self.ppp))
    }

    /// A queue's newest tickets while its row (or this popup) is hovered:
    /// skeleton rows while they load, cross-fading into the tickets, in a
    /// popup whose width and anchored edge are fixed from the start.
    fn preview_popup(&mut self, ctx: &egui::Context) {
        let Some((queue_id, queue_name)) = self.preview_queue.clone() else {
            self.preview_size = None;
            self.preview_hwnd = None;
            self.preview_since = None;
            return;
        };
        if !self.st.visible || self.st.in_settings {
            self.close_preview();
            return;
        }
        let count = self.st.rows.iter().find(|r| r.id == queue_id).map(|r| r.count);
        let body = match self.preview.get(&queue_id) {
            None => Body::Loading(loading_rows(count)),
            Some(None) => Body::Lines(vec![PopupLine::Note("Could not load this queue".into())]),
            Some(Some([])) => Body::Lines(vec![PopupLine::Note("No tickets in this queue".into())]),
            Some(Some(issues)) => Body::Lines(
                preview::tickets(issues, &self.st.suggestions, chrono::Utc::now())
                    .into_iter()
                    .map(|t| PopupLine::Ticket {
                        detail: alerts::detail_text(t.age.as_deref(), t.assignee.as_deref()),
                        key: t.key,
                        summary: t.summary,
                        suggestion: t.suggestion,
                    })
                    .collect(),
            ),
        };
        // Skeleton to rows: a short cross-fade (only after a real wait).
        let loaded = !matches!(body, Body::Loading(_));
        let (from, t) =
            theme::transition(ctx, Id::unique("preview-body"), (queue_id.clone(), loaded), None, 0.22, theme::ease_out);
        let reveal = if loaded && from == (queue_id.clone(), false) { t } else { 1.0 };
        let header = format!("  {} — newest  ", queue_name.to_uppercase());
        let size = popup_size(self.rect.w as f32 / self.ppp, &body, false);
        self.preview_size = Some(size);
        let (target, above) = self.popup_target(size);
        if let (Some(h), Some(since)) = (self.preview_hwnd, self.preview_since) {
            let (alpha, animating) = drive_popup(h, since, self.preview_alpha, target, above, self.ppp);
            self.preview_alpha = alpha;
            if animating {
                ctx.request_repaint();
            }
        }
        let builder = self.popup_builder(PREVIEW_TITLE, size, target, self.preview_hwnd.is_some());
        let mut open = None;
        let enter = entrance(self.preview_since);
        let inside = ctx.show_viewport_immediate(ViewportId::from_hash_of("queue-preview"), builder, |ui, _class| {
            popup_frame(ui, enter, above, |ui| popup_contents(ui, size.x, &header, &body, reveal, &mut open, None))
        });
        if inside {
            self.preview_inside = Some(Instant::now());
        }
        if self.preview_hwnd.is_none() {
            self.preview_hwnd = platform::find_own_window(PREVIEW_TITLE);
            if let Some(h) = self.preview_hwnd {
                platform::round_corners(h, false);
                let since = Instant::now();
                self.preview_since = Some(since);
                platform::set_alpha(h, 0.0);
                self.preview_alpha = drive_popup(h, since, 0.0, target, above, self.ppp).0;
                platform::set_mapped(h, true);
                ctx.request_repaint();
            }
        }
        if let Some(key) = open {
            let url = self.ticket_url(&key);
            self.svc.platform.open_url(&url);
        }
    }

    fn desk_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = &self.desk_picker else { return };
        let desks = picker.desks.clone();
        let builder = ViewportBuilder::default()
            .with_title("Jira Overlay — Pick Desk")
            .with_inner_size([360.0, 90.0 + desks.len() as f32 * 44.0])
            .with_resizable(false);
        let mut answer: Option<Option<Desk>> = None;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("desk-picker"), builder, |ui, _| {
            egui::Frame::new().fill(c::bg_dark()).inner_margin(egui::Margin::symmetric(24, 18)).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    widgets::label(ui, "Which service desk to monitor?", theme::bold(11.0), c::fg_bright());
                });
                ui.add_space(10.0);
                let width = ui.available_width();
                for desk in &desks {
                    let resp = widgets::flat_button(
                        ui,
                        &desk.label(),
                        theme::regular(10.0),
                        (c::fg_bright(), c::input(), c::accent()),
                        Some(width),
                        true,
                    );
                    ui.add_space(8.0);
                    if resp.clicked() {
                        answer = Some(Some(desk.clone()));
                    }
                }
            });
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                answer = Some(None);
            }
        });
        if let Some(desk) = answer {
            self.desk_picked(desk);
        }
    }

    fn alert_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.alert_picker else { return };
        let (_, sh) = self.svc.platform.screen_size();
        let list_h = (picker.names.len() as f32 * 24.0 + 50.0).min(sh as f32 / self.ppp - 250.0).max(60.0);
        let builder = ViewportBuilder::default()
            .with_title("Jira Overlay — Choose Alert Queue")
            .with_inner_size([380.0, list_h + 130.0])
            .with_resizable(false)
            .with_always_on_top();
        let mut result: Option<Option<Vec<String>>> = None;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("alert-picker"), builder, |ui, _| {
            egui::Frame::new().fill(c::bg_dark()).inner_margin(egui::Margin::symmetric(20, 16)).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    widgets::label(ui, "Which queues should trigger alerts?", theme::bold(11.0), c::fg_bright());
                    widgets::label(
                        ui,
                        "The overlay will appear and notifications will fire\nwhen new tickets arrive in any of these queues.",
                        theme::regular(8.0),
                        c::fg_dim(),
                    );
                });
                ui.add_space(10.0);
                egui::ScrollArea::vertical().max_height(list_h).show(ui, |ui| {
                    for (i, name) in picker.names.iter().enumerate() {
                        ui.push_id(i, |ui| {
                            ui.add(Check::new(&mut picker.ticks[i], name.as_str()).font(theme::regular(10.0)));
                        });
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let half = (ui.available_width() - 4.0) / 2.0;
                        if widgets::flat_button(ui, "✓  Save", theme::bold(9.0), (c::white(), c::accent(), c::accent_hi()), Some(half), true)
                            .clicked()
                        {
                            result = Some(Some(picker.chosen()));
                        }
                        if widgets::flat_button(
                            ui,
                            "Don't alert me — just show the counts",
                            theme::regular(9.0),
                            (c::fg_dim(), c::input(), c::chip()),
                            Some(half),
                            true,
                        )
                        .clicked()
                        {
                            result = Some(None);
                        }
                    });
                });
            });
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                result = Some(None);
            }
        });
        if let Some(chosen) = result {
            self.alert_picker_closed(chosen);
        }
    }

    fn report_window(&mut self, ctx: &egui::Context) {
        if self.report.is_none() {
            return;
        }
        let id = ViewportId::from_hash_of("team-report");
        let (sw, sh) = self.svc.platform.screen_size();
        let ppp = self.ppp;
        let builder = ViewportBuilder::default()
            .with_title("Jira Overlay — Team Report")
            .with_inner_size([520.0, 560.0])
            .with_min_inner_size([460.0, 380.0])
            .with_position(pos2(sw as f32 / ppp / 2.0 - 260.0, (sh as f32 / ppp / 2.0 - 300.0).max(20.0)));
        let modal = self.report.as_ref().is_some_and(|r| r.picker.is_some());
        let mut act = ReportActions::default();
        let report = self.report.as_mut().expect("checked");
        if std::mem::take(&mut report.focus) {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        ctx.show_viewport_immediate(id, builder, |ui, _| {
            egui::Frame::new().fill(c::bg()).inner_margin(egui::Margin::symmetric(18, 16)).show(ui, |ui| {
                if modal {
                    ui.disable();
                }
                report_contents(ui, report, &mut act);
            });
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                act.close = true;
            }
        });
        let cfg = self.config();
        if act.refresh {
            let (svc, tx, waker) = (self.svc.clone(), self.tx.clone(), self.waker.clone());
            if let Some(r) = &mut self.report {
                r.refresh(&cfg, &svc, &tx, &waker);
            }
        }
        if act.export {
            let platform = self.svc.platform.clone();
            if let Some(r) = &mut self.report {
                r.export(&self.root, platform.as_ref());
            }
        }
        if act.people {
            self.open_people_picker();
        }
        if act.close {
            self.close_report();
        }
    }

    fn open_people_picker(&mut self) {
        let Some(report) = &mut self.report else { return };
        report.picker = Some(PeoplePicker::new(&report.people));
        let (cfg, make, tx, waker) =
            (self.config(), self.svc.make_transport.clone(), self.tx.clone(), self.waker.clone());
        let _ = std::thread::Builder::new().name("people-discovery".into()).spawn(move || {
            let found = report::discover_people(&cfg, &make);
            let _ = tx.send(UiEvent::PeopleFound(found));
            waker();
        });
    }

    pub fn close_report(&mut self) {
        let Some(report) = self.report.take() else { return };
        report.gate.closed.store(true, Ordering::SeqCst);
        let (range, basis) = (report.range.clone(), report.basis.clone());
        self.shared().update(|c| {
            c.insert("reportRange".into(), json!(range));
            c.insert("reportBasis".into(), json!(basis));
        });
        self.shared().save();
    }

    fn people_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.report.as_mut().and_then(|r| r.picker.as_mut()) else { return };
        let builder =
            ViewportBuilder::default().with_title("Jira Overlay — Report People").with_inner_size([380.0, 460.0]);
        let mut result: Option<Option<Vec<Person>>> = None;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("report-people"), builder, |ui, _| {
            egui::Frame::new().fill(c::bg()).inner_margin(egui::Margin::symmetric(16, 14)).show(ui, |ui| {
                widgets::label(ui, "Tick everyone the report should cover", theme::regular(9.0), c::fg());
                ui.add_space(8.0);
                let list_h = (ui.available_height() - 44.0).max(60.0);
                egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                    if picker.rows.is_empty() {
                        widgets::label(ui, "Looking up assignable users…", theme::regular(9.0), c::fg_dim());
                    }
                    for (i, (person, ticked)) in picker.rows.iter_mut().enumerate() {
                        ui.push_id(i, |ui| ui.add(Check::new(ticked, person.name.as_str())));
                    }
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if widgets::flat_button(
                        ui,
                        "Save",
                        theme::bold(9.0),
                        (c::white(), c::accent(), c::accent_hi()),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        result = Some(Some(picker.chosen()));
                    }
                    ui.add_space(8.0);
                    if widgets::flat_button(
                        ui,
                        "Cancel",
                        theme::regular(9.0),
                        (c::fg(), c::input(), c::chip()),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        result = Some(None);
                    }
                });
            });
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                result = Some(None);
            }
        });
        let Some(result) = result else { return };
        let cfg = self.config();
        let (svc, tx, waker) = (self.svc.clone(), self.tx.clone(), self.waker.clone());
        let Some(report) = self.report.as_mut() else { return };
        report.picker = None;
        if let Some(people) = result {
            report.people = people.clone();
            let list: Vec<Value> = people.iter().map(Person::to_json).collect();
            self.st.shared.update(|c| c.insert("reportUsers".into(), Value::Array(list)));
            self.st.shared.save();
            report.refresh(&cfg, &svc, &tx, &waker);
        }
    }
}

/// A popup window's glass background, border and contents, grown in from
/// its anchored corner by `enter` (0.97..1); returns whether the pointer is
/// over it.
fn popup_frame(ui: &mut Ui, enter: f32, above: bool, contents: impl FnOnce(&mut Ui)) -> bool {
    let full = ui.max_rect();
    // The settled surface stays put underneath the growing content.
    ui.painter().rect_filled(full, CornerRadius::ZERO, c::surface());
    let origin = if above { full.right_bottom() } else { full.right_top() };
    widgets::scaled(ui, origin, enter, |ui| {
        widgets::glass(ui.painter(), full, theme::lerp(c::surface(), c::bg_top(), 0.5), c::surface());
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::top_down(egui::Align::Min)));
        child.spacing_mut().item_spacing = Vec2::ZERO;
        contents(&mut child);
    });
    ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| full.contains(p))
}

/// One snooze-menu choice: a full-width row that highlights on hover.
fn menu_row(ui: &mut Ui, label: &str, text: &str, until: &str) -> egui::Response {
    let font = theme::regular(9.0);
    let h = widgets::text_size(ui, text, &font).y + 12.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(190.0, h), Sense::click());
    let t = widgets::hover_t(ui, &resp);
    let p = ui.painter();
    if t > 0.0 {
        p.rect_filled(rect, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::accent_soft(), t));
        let bar = Rect::from_min_size(pos2(rect.left() + 2.0, rect.top() + 6.0), vec2(2.5, rect.height() - 12.0));
        p.rect_filled(bar, CornerRadius::same(2), theme::alpha(c::accent(), t));
    }
    let colour = theme::lerp(c::fg(), c::fg_bright(), t);
    p.text(pos2(rect.left() + 10.0 + 2.0 * t, rect.center().y), Align2::LEFT_CENTER, text, font, colour);
    widgets::figures(
        p,
        pos2(rect.right() - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        until,
        &theme::display(7.5),
        c::fg_dim(),
    );
    widgets::describe(&resp, Role::Button, label);
    resp
}

/// The popup's rows, each in its fixed slot ([`metrics`]): a title strip,
/// then tickets (or skeleton rows while loading; `reveal` cross-fades the
/// one into the other) and, for alerts, the Dismiss strip.
fn popup_contents(
    ui: &mut Ui,
    width: f32,
    header: &str,
    body: &Body,
    reveal: f32,
    open: &mut Option<String>,
    dismiss: Option<&mut bool>,
) {
    let head_font = theme::display_cond(7.5);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, metrics::HEAD), Sense::hover());
    let title = header.trim();
    let p = ui.painter();
    let shown = widgets::tracked_elided(p, &title.to_uppercase(), &head_font, widgets::TRACKING, width - 40.0);
    let dot = pos2(rect.left() + 16.0, rect.center().y - 0.5);
    widgets::glow(p, Rect::from_center_size(dot, vec2(4.0, 4.0)), 4, c::glow(), 10);
    p.circle_filled(dot, 3.0, c::accent());
    let at = pos2(rect.left() + 26.0, rect.center().y);
    widgets::tracked(p, at, Align2::LEFT_CENTER, &shown, &head_font, c::fg_dim(), widgets::TRACKING);
    widgets::hfade(p, rect.left() + 12.0, rect.right() - 12.0, rect.bottom() - 0.5, c::divider());
    widgets::describe(&resp, Role::Label, title);

    let phase = if reveal < 1.0 || matches!(body, Body::Loading(_)) { widgets::shimmer_phase(ui.ctx()) } else { 0.0 };
    match body {
        Body::Loading(n) => {
            for i in 0..*n {
                let (rect, _) = ui.allocate_exact_size(vec2(width, metrics::TICKET), Sense::hover());
                skeleton_row(ui.painter(), rect, i, phase, 1.0);
            }
        }
        Body::Lines(lines) => {
            let mut ticket_i = 0;
            for line in lines {
                match line {
                    PopupLine::Header(name) => {
                        let (rect, resp) = ui.allocate_exact_size(vec2(width, metrics::GROUP), Sense::hover());
                        let font = theme::display_cond(7.0);
                        let p = ui.painter();
                        let shown =
                            widgets::tracked_elided(p, &name.to_uppercase(), &font, widgets::TRACKING, width - 32.0);
                        let at = pos2(rect.left() + 16.0, rect.center().y + 2.0);
                        widgets::tracked(p, at, Align2::LEFT_CENTER, &shown, &font, c::info(), widgets::TRACKING);
                        widgets::describe(&resp, Role::Label, &format!("  {name}  "));
                    }
                    PopupLine::Ticket { key, summary, detail, suggestion } => {
                        let (rect, resp) = ui.allocate_exact_size(vec2(width, metrics::TICKET), Sense::click());
                        if reveal < 1.0 {
                            skeleton_row(ui.painter(), rect, ticket_i, phase, 1.0 - reveal);
                        }
                        ticket_row(ui, rect, &resp, (key, summary, detail.as_deref(), suggestion.as_ref()), reveal);
                        widgets::describe(&resp, Role::Button, &format!("{key} {summary}"));
                        if resp.clicked() {
                            *open = Some(key.clone());
                        }
                        ticket_i += 1;
                    }
                    PopupLine::More(n) => {
                        let (rect, resp) = ui.allocate_exact_size(vec2(width, metrics::MORE), Sense::hover());
                        let text = format!("…and {n} more");
                        let at = pos2(rect.left() + 16.0, rect.center().y);
                        ui.painter().text(at, Align2::LEFT_CENTER, &text, theme::regular(7.5), c::fg_dim());
                        widgets::describe(&resp, Role::Label, &format!("  {text}  "));
                    }
                    PopupLine::Note(text) => {
                        let (rect, resp) = ui.allocate_exact_size(vec2(width, metrics::NOTE), Sense::hover());
                        let at = pos2(rect.left() + 16.0, rect.center().y);
                        let colour = theme::alpha(c::fg_dim(), reveal);
                        ui.painter().text(at, Align2::LEFT_CENTER, text, theme::regular(8.5), colour);
                        widgets::describe(&resp, Role::Label, text);
                    }
                }
            }
        }
    }
    let Some(dismiss) = dismiss else {
        ui.add_space(metrics::PAD);
        return;
    };
    let (strip, _) = ui.allocate_exact_size(vec2(width, metrics::DISMISS), Sense::hover());
    widgets::hfade(ui.painter(), strip.left() + 12.0, strip.right() - 12.0, strip.top() + 4.5, c::divider());
    let button = Rect::from_min_max(
        pos2(strip.left() + 8.0, strip.top() + 10.0),
        pos2(strip.right() - 8.0, strip.bottom() - 6.0),
    );
    let resp = Clickable {
        text: "✓  Dismiss — hide until new tickets",
        font: theme::regular(8.5),
        color: c::ok(),
        hover_color: c::ok(),
        bg: None,
        hover_bg: Some(c::chip()),
        pad: vec2(8.0, 5.0),
        label: None,
        min_size: vec2(0.0, 26.0),
    };
    if resp.show_at(ui, button, Id::unique("dismiss")).clicked() {
        *dismiss = true;
    }
}

/// One ticket: key, summary, then age · assignee and the learner's hint;
/// on hover a tint, an accent bar and a slight indent ease in.
fn ticket_row(
    ui: &Ui,
    rect: Rect,
    resp: &egui::Response,
    (key, summary, detail, suggestion): (&str, &str, Option<&str>, Option<&(String, bool)>),
    alpha: f32,
) {
    let t = widgets::hover_t(ui, resp);
    let p = ui.painter();
    let row = rect.shrink2(vec2(6.0, 2.0));
    if t > 0.0 {
        p.rect_filled(row, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::chip(), t * alpha));
        let bar = Rect::from_min_size(pos2(row.left() + 1.0, row.top() + 7.0), vec2(2.5, row.height() - 14.0));
        p.rect_filled(bar, CornerRadius::same(2), theme::alpha(c::accent(), t * alpha));
    }
    let a = |c: Color32| theme::alpha(c, alpha);
    let text = row.shrink2(vec2(8.0 + 2.0 * t, 4.0));
    let (top, bottom) = (text.top() + text.height() * 0.28, text.top() + text.height() * 0.78);
    let key_font = theme::display(8.5);
    let text_font = theme::regular(8.5);
    let small = theme::regular(7.5);
    let text_x = text.left() + KEY_W;
    let avail = (text.right() - text_x).max(0.0);
    p.text(pos2(text.left(), top), Align2::LEFT_CENTER, key, key_font, a(theme::lerp(c::accent(), c::accent_hi(), t)));
    let summary_shown = widgets::elided(ui, summary, &text_font, avail);
    p.text(
        pos2(text_x, top),
        Align2::LEFT_CENTER,
        &summary_shown,
        text_font,
        a(theme::lerp(c::fg(), c::fg_bright(), t)),
    );
    let mut x = text_x;
    if let Some(detail) = detail {
        let shown = widgets::elided(ui, detail, &small, avail);
        let drawn = p.text(pos2(x, bottom), Align2::LEFT_CENTER, &shown, small.clone(), a(c::fg_dim()));
        x = drawn.right() + 12.0;
    }
    if let Some((hint, review)) = suggestion {
        // The hint carries its own "→" or (text-style) "⚠"; cut to the
        // popup's width rather than clipped at its edge.
        let colour = if *review { c::warn() } else { c::ok() };
        let shown = widgets::elided(ui, hint, &small, (text.right() - x).max(0.0));
        let drawn = p.text(pos2(x, bottom), Align2::LEFT_CENTER, &shown, small, a(colour));
        // Readable by screen readers (hover-only: the row keeps the click).
        let note = ui.interact(drawn, ui.scope_id().with(("hint", key)), Sense::hover());
        widgets::describe(&note, Role::Label, hint);
    }
}

/// A placeholder ticket: key, summary and detail bars of varied lengths.
fn skeleton_row(p: &egui::Painter, rect: Rect, i: usize, phase: f32, alpha: f32) {
    let text = rect.shrink2(vec2(14.0, 6.0));
    let (top, bottom) = (text.top() + text.height() * 0.28, text.top() + text.height() * 0.78);
    let x = text.left() + KEY_W;
    let lengths = [0.86, 0.64, 0.75, 0.58, 0.8, 0.69, 0.9, 0.62];
    let len = lengths[i % lengths.len()];
    let bar = |x0: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(x0, y - h / 2.0), vec2(w.max(0.0), h));
    widgets::skeleton_bar(p, bar(text.left(), top, 48.0, 9.0), phase, alpha);
    widgets::skeleton_bar(p, bar(x, top, (text.right() - x) * len, 9.0), phase, alpha);
    widgets::skeleton_bar(p, bar(x, bottom, (text.right() - x) * (len * 0.45), 7.0), phase, alpha * 0.8);
}

fn report_contents(ui: &mut Ui, r: &mut ReportWindow, act: &mut ReportActions) {
    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
    widgets::label(ui, &theme::track("TEAM REPORT"), theme::bold(9.0), c::accent());
    widgets::label(ui, &r.subtitle, theme::regular(9.0), c::fg_dim());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for (label, _) in report::REPORT_RANGES {
            if widgets::radio_value(ui, &mut r.range, label.to_owned(), label).clicked() {
                act.refresh = true;
            }
        }
    });
    if r.range == "Custom" {
        ui.horizontal(|ui| {
            for (text, value) in [("From", &mut r.from), ("To", &mut r.to)] {
                widgets::label(ui, text, theme::regular(8.0), c::fg_dim());
                let resp = ui.add(egui::TextEdit::singleline(value).desired_width(90.0));
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    act.refresh = true;
                }
            }
            widgets::label(ui, "yyyy-mm-dd", theme::regular(8.0), c::fg_dim());
        });
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        widgets::label(ui, "Count by", theme::regular(8.0), c::fg_dim());
        for (label, value) in report::REPORT_BASES {
            if widgets::radio_value(ui, &mut r.basis, value.to_owned(), label).clicked() {
                act.refresh = true;
            }
        }
    });
    widgets::divider(ui, 8.0, 8.0);
    let list_h = (ui.available_height() - 60.0).max(80.0);
    egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
        if r.rows.is_empty() {
            widgets::label(ui, "Nothing to show yet.", theme::regular(9.0), c::fg_dim());
        }
        for row in &r.rows {
            rank_row(ui, row);
        }
    });
    widgets::divider(ui, 12.0, 8.0);
    ui.horizontal(|ui| {
        for (text, flag) in
            [("People…", &mut act.people), ("Export CSV", &mut act.export), ("Refresh", &mut act.refresh)]
        {
            let resp = Clickable {
                text,
                font: theme::regular(9.0),
                color: c::fg(),
                hover_color: c::fg_bright(),
                bg: Some(c::input()),
                hover_bg: Some(c::chip()),
                pad: vec2(12.0, 6.0),
                label: None,
                min_size: vec2(0.0, 28.0),
            }
            .show(ui);
            if resp.clicked() {
                *flag = true;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, warn) = &r.status;
            widgets::label(ui, text, theme::regular(8.0), if *warn { c::warn() } else { c::fg_dim() });
        });
    });
}

fn rank_row(ui: &mut Ui, row: &RankRow) {
    let first = row.place == 1;
    let font = theme::regular(9.0);
    let h = widgets::text_size(ui, &row.name, &font).y + 6.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let label = [row.name.as_str(), row.count.as_str(), row.sla.as_str(), row.median.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    widgets::describe(&resp, Role::Label, &label);
    let p = ui.painter();
    let cy = rect.center().y;
    p.text(pos2(rect.left(), cy), Align2::LEFT_CENTER, format!("{}.", row.place), font.clone(), c::fg_dim());
    let name_rect = Rect::from_min_max(pos2(rect.left() + 26.0, rect.top()), pos2(rect.left() + 176.0, rect.bottom()));
    p.with_clip_rect(name_rect).text(
        pos2(name_rect.left(), cy),
        Align2::LEFT_CENTER,
        &row.name,
        font.clone(),
        if first { c::fg_bright() } else { c::fg() },
    );
    let chip = Rect::from_min_max(pos2(rect.right() - 52.0, rect.top() + 1.0), pos2(rect.right(), rect.bottom() - 1.0));
    p.rect_filled(chip, CornerRadius::same(3), c::badge());
    p.text(
        chip.center(),
        Align2::CENTER_CENTER,
        &row.count,
        theme::bold(9.0),
        if first { c::accent() } else { c::fg() },
    );
    p.text(pos2(chip.left() - 8.0, cy), Align2::RIGHT_CENTER, &row.share, theme::regular(8.0), c::fg_dim());
    // Per-person SLA % and median time to resolution, before the share.
    let stats_text = [row.sla.as_str(), row.median.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>();
    let stats_right = chip.left() - 48.0;
    let mut track_right = stats_right;
    if !stats_text.is_empty() {
        let text = stats_text.join(" · ");
        let drawn = p.text(pos2(stats_right, cy), Align2::RIGHT_CENTER, &text, theme::regular(8.0), c::fg());
        track_right = drawn.left() - 8.0;
    }
    let track = Rect::from_min_max(pos2(name_rect.right() + 8.0, cy - 3.0), pos2(track_right, cy + 3.0));
    if track.width() > 0.0 {
        p.rect_filled(track, CornerRadius::ZERO, c::input());
        if row.bar > 0.0 {
            let bar = Rect::from_min_size(track.min, vec2(track.width() * row.bar, track.height()));
            p.rect_filled(bar, CornerRadius::ZERO, if first { c::accent() } else { c::info() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: platform::WorkArea = platform::WorkArea { left: 0, top: 0, right: 1920, bottom: 1032 };

    fn ticket(key: &str) -> PopupLine {
        PopupLine::Ticket { key: key.into(), summary: "s".into(), detail: Some("2h".into()), suggestion: None }
    }

    #[test]
    fn popup_width_is_fixed_by_the_overlay_alone() {
        assert_eq!(popup_width(260.0), POPUP_W);
        assert_eq!(popup_width(200.0), POPUP_W, "narrow overlays still get a readable popup");
        assert_eq!(popup_width(440.0), 440.0, "a wider overlay's own width");
        assert_eq!(popup_width(4000.0), POPUP_MAX_W);
        let loading = popup_size(260.0, &Body::Loading(3), false);
        let loaded = popup_size(260.0, &Body::Lines(vec![ticket("A"), ticket("B"), ticket("C")]), false);
        assert_eq!(loading, loaded, "skeleton rows reserve exactly the loaded rows' height");
        let note = popup_size(260.0, &Body::Lines(vec![PopupLine::Note("No tickets".into())]), false);
        assert_eq!(note.x, loading.x, "an empty queue changes the height only");
    }

    #[test]
    fn loading_and_loaded_popups_share_x_and_width_and_their_anchored_edge() {
        for (overlay, ppp) in [
            (placement::Rect { x: 1650, y: 700, w: 260, h: 300 }, 1.0),
            (placement::Rect { x: 1400, y: 10, w: 390, h: 450 }, 1.5),
            (placement::Rect { x: 0, y: 500, w: 200, h: 200 }, 1.0),
        ] {
            let loading = popup_size(overlay.w as f32 / ppp, &Body::Loading(loading_rows(Some(2))), false);
            let lines = Body::Lines(vec![ticket("A"), PopupLine::More(4)]);
            let loaded = popup_size(overlay.w as f32 / ppp, &lines, false);
            let (a, above_a) = popup_rect(overlay, loading, ppp, AREA);
            let (b, above_b) = popup_rect(overlay, loaded, ppp, AREA);
            assert_eq!((a.x, a.w), (b.x, b.w), "{overlay:?}");
            assert_eq!(above_a, above_b);
            if above_a {
                assert_eq!(a.y + a.h, b.y + b.h, "above: the bottom edge stays put");
            } else {
                assert_eq!(a.y, b.y, "below: the top edge stays put");
            }
            assert!(a.x >= AREA.left && a.x + a.w <= AREA.right);
        }
    }

    #[test]
    fn loading_rows_match_what_the_preview_will_show() {
        assert_eq!(loading_rows(Some(0)), 1);
        assert_eq!(loading_rows(Some(5)), 5);
        assert_eq!(loading_rows(Some(99_999)), preview::LIMIT);
        assert_eq!(loading_rows(None), 3);
        let alert = popup_height(&Body::Lines(vec![PopupLine::Header("Q".into()), ticket("A")]), true);
        assert_eq!(alert, metrics::HEAD + metrics::GROUP + metrics::TICKET + metrics::DISMISS);
    }
}
