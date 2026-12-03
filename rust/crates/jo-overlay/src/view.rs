//! The overlay window's contents: header, queue rows, completed/SLA line,
//! footer and the inline Settings panel.

use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Layout, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2,
    vec2,
};

use crate::app::OverlayApp;
use crate::counter;
use crate::hotkey;
use crate::motion;
use crate::placement;
use crate::platform;
use crate::profile::{self, Profile, Token, token};
use crate::reveal;
use crate::settings::{AT_RISK_CHOICES, REFRESH_CHOICES};
use crate::state::{RowView, Tone};
use crate::theme::{self, Icon, c};
use crate::util;
use crate::widgets::{self, Check, IconButton};

/// The overlay's layout grid (points). Every label starts on the inner
/// left edge and every right-hand item (count chips, the SLA figure, the
/// status time, the gear's glyph) ends on the inner right edge.
pub mod grid {
    /// Frame padding, horizontal and vertical.
    pub const PAD_X: f32 = 13.0;
    pub const PAD_Y: f32 = 9.0;
    /// The title strip.
    pub const HEADER_H: f32 = 22.0;
    /// Queue rows (the row pitch: there is no gap) and their count chips.
    pub const ROW_H: f32 = 21.0;
    pub const ROW_H_COMPACT: f32 = 17.0;
    pub const CHIP_H: f32 = 16.0;
    pub const CHIP_H_COMPACT: f32 = 14.0;
    /// "✓ 17 completed today … SLA 88%", and the at-risk line under it.
    pub const STATUS_H: f32 = 20.0;
    pub const RISK_H: f32 = 18.0;
    /// The footer strip, its icon chips and their (larger) hit areas.
    pub const FOOTER_H: f32 = 24.0;
    pub const ICON_CHIP: f32 = 22.0;
    pub const ICON_HIT: f32 = 26.0;
    pub const ICON: f32 = 14.0;
    /// How far row tints reach past the text edges, into the padding.
    pub const TINT_OUT: f32 = 6.0;
    /// Where text follows a leading icon (the tick, the warning sign).
    pub const ICON_TEXT: f32 = 16.0;
    /// The title's dot and the gap after it, before the name.
    pub const TITLE_LEAD: f32 = 9.0;
}

/// The list's one quick fade-in when the overlay appears or its rows change.
const REVEAL: f32 = 0.15;
/// Soft fade at a scrolled list's edges (points).
const EDGE_FADE: f32 = 14.0;

/// The rows area's height cap (points): the overlay may grow to the work
/// area less margins, less the header, status line and footer around the
/// rows; beyond that the rows scroll.
pub fn rows_cap(work_area_h: f32, chrome_h: f32) -> f32 {
    (work_area_h - 2.0 * placement::CORNER_INSET - 24.0 - chrome_h).max(grid::ROW_H * 3.0)
}

/// A count as drawn: digits, never wider than "99,999+".
pub fn count_text(count: u64) -> String {
    match count {
        0..=9_999 => count.to_string(),
        10_000..=99_999 => format!("{},{:03}", count / 1000, count % 1000),
        _ => "99,999+".to_owned(),
    }
}

pub fn tone_color(tone: Tone) -> Color32 {
    match tone {
        Tone::Dim => c::fg_dim(),
        Tone::Ok => c::ok(),
        Tone::Warn => c::warn(),
        Tone::Alert => c::alert(),
    }
}

/// Things a frame asked for, applied once drawing is done.
#[derive(Default)]
pub struct Actions {
    pub open_url: Option<String>,
    /// A ticket to show in quick view.
    pub open_ticket: Option<String>,
    pub search: bool,
    /// "All | Mine" was switched.
    pub view: Option<bool>,
    pub open_desk: bool,
    pub open_completed: bool,
    pub open_at_risk: bool,
    pub settings: bool,
    pub refresh: bool,
    pub snooze: bool,
    pub hide: bool,
    pub quit: bool,
    pub snap_nearest: bool,
    pub check_updates: bool,
    pub open_download: bool,
    pub install_now: bool,
    pub diagnostics: bool,
    pub reconfigure: bool,
    pub inspect_desk: bool,
    pub learner_report: bool,
    pub save: bool,
    pub cancel: bool,
    /// The press landed somewhere that drags the window.
    pub drag_press: bool,
}

impl OverlayApp<'_> {
    /// The root viewport's whole frame.
    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        self.painted_frame();
        self.ensure_style(&ctx);
        self.ppp = ctx.pixels_per_point();
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            // Alt+F4 on the overlay is a Quit, as WM_DELETE_WINDOW was.
            self.quit(&ctx);
        }

        // Window drag: tracked in screen pixels, because the window moves
        // under the pointer and egui's own positions are window-relative.
        self.suppress_click = false;
        let (pressed, released, down) =
            ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.primary_down()));
        if self.drag.is_some() {
            let native_down = self.hwnd.is_none() || crate::platform::primary_mouse_down();
            self.update_drag(pressed, released, down, native_down);
        }

        let full = ui.max_rect();
        let bg = ui.interact(full, Id::unique("overlay-background"), Sense::click());
        // A flat surface (the gradient is a shade at most) in a 1 px border.
        widgets::vgradient(ui.painter(), full, c::bg_top(), c::bg());
        ui.painter().rect_stroke(full, CornerRadius::ZERO, Stroke::new(1.0, c::border()), StrokeKind::Inside);
        let pad = vec2(grid::PAD_X, grid::PAD_Y);
        // Opening Settings, the content rises into place as the window fades in.
        let inner = Rect::from_min_max(full.min + pad, full.max - pad).translate(vec2(0.0, self.settings_slide(now)));
        let mut actions = Actions { drag_press: bg.is_pointer_button_down_on(), ..Default::default() };
        if bg.double_clicked() {
            actions.snap_nearest = true;
        }

        let mut body = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(egui::Align::Min)));
        body.spacing_mut().item_spacing = vec2(0.0, 0.0);
        self.header(&mut body, &mut actions);
        widgets::divider(&mut body, 5.0, 5.0);
        let in_settings = self.showing_settings();
        // Settings and the compact view fade in as they take over, unless
        // the window's own fade is already doing it.
        let settings_t = ctx.animate_bool_with_time_and_easing(
            Id::unique("settings-fade"),
            in_settings,
            theme::secs(0.15),
            theme::ease_out,
        );
        if in_settings {
            let opening = self.opening.is_some();
            body.multiply_opacity(if opening { 1.0 } else { settings_t.max(0.05) });
            self.settings_view(&mut body, &mut actions);
        } else {
            let closing = self.opening.is_some();
            body.multiply_opacity(if closing { 1.0 } else { (1.0 - settings_t).max(0.05) });
            let top = body.cursor().top();
            let layer = body.layer_id();
            let start = reveal::mark(&ctx, layer);
            let mut below = Actions::default();
            self.compact(&mut body, &mut below, now);
            let used = body.cursor().top() - top;
            // Header and divider above, the padding around (the window
            // adds 2 points to what it is given).
            let header_h = top - inner.top();
            let content = used + header_h + 2.0 * grid::PAD_Y - 2.0;
            self.chrome_h = content - self.rows_h;
            // Nothing that isn't on show can be clicked.
            if !self.morph.hides_text() {
                let Actions { view, settings, drag_press, snap_nearest, open_desk, .. } = actions;
                actions = Actions {
                    view,
                    settings,
                    open_desk: open_desk || below.open_desk,
                    drag_press: drag_press || below.drag_press,
                    snap_nearest: snap_nearest || below.snap_nearest,
                    ..below
                };
            }
            self.morph_compact(&ctx, layer, start, content, now);
        }

        if pressed && actions.drag_press && (!in_settings || self.drag.is_none()) {
            self.begin_drag();
        }
        self.prewarm_settings(ui, now);
        self.apply_actions(&ctx, actions);
        self.secondary_windows(&ctx);
    }

    fn apply_actions(&mut self, ctx: &egui::Context, a: Actions) {
        let now = Instant::now();
        let click_ok = !self.suppress_click;
        if let Some(url) = a.open_url.filter(|_| click_ok) {
            self.svc.platform.open_url(&url);
        }
        if let Some(key) = a.open_ticket.filter(|_| click_ok) {
            self.open_ticket(&key);
        }
        if a.search {
            self.open_search();
        }
        if let Some(mine) = a.view {
            self.set_mine_view(mine);
        }
        if a.open_desk && click_ok {
            self.open_service_desk();
        }
        if a.open_completed && click_ok {
            self.open_completed_today();
        }
        if a.open_at_risk && click_ok {
            self.open_at_risk();
        }
        if a.snap_nearest {
            self.snap_to_nearest();
        }
        if a.settings {
            self.toggle_settings();
        }
        if a.refresh {
            self.refresh();
        }
        if a.snooze {
            self.snooze_cycle();
        }
        if a.hide {
            self.hide_by_user(now);
        }
        if a.check_updates {
            self.check_updates(true);
        }
        if a.open_download {
            self.open_update_download();
        }
        if a.install_now {
            self.install_share_update();
        }
        if a.diagnostics {
            self.open_diagnostics();
        }
        if a.reconfigure {
            self.reconfigure(ctx);
        }
        if a.inspect_desk {
            self.inspect_desk();
        }
        if a.learner_report {
            self.open_learner_report(ctx);
        }
        if a.save {
            self.save_settings();
        }
        if a.cancel {
            self.close_settings();
        }
        if a.quit {
            self.quit(ctx);
        }
    }

    fn header(&mut self, ui: &mut Ui, a: &mut Actions) {
        let width = ui.available_width();
        let title_font = theme::title();
        let (row, header) = ui.allocate_exact_size(vec2(width, grid::HEADER_H), Sense::click());
        if header.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if header.double_clicked() {
            a.snap_nearest = true;
        }
        // The gear's glyph ends on the right edge; its hit area is larger.
        let gear_glyph = grid::ICON;
        let gear_centre = pos2(row.right() - gear_glyph / 2.0, row.center().y);
        let gear_rect = Rect::from_center_size(gear_centre, Vec2::splat(grid::ICON_HIT));
        let update = if self.share.active() { self.share.staged().is_some() } else { self.updates.can_open() };
        let tip = if update { "Settings — an update is available" } else { "Settings" };
        let gear = IconButton {
            icon: if self.showing_settings() { Icon::Close } else { Icon::Settings },
            label: "Settings",
            color: c::fg_dim(),
            hover_color: c::fg_bright(),
            chip: Vec2::splat(grid::ICON_CHIP),
            glyph: gear_glyph,
            active: None,
        };
        // The gear turns into the ✕ and back.
        let to = if self.showing_settings() { 1.0 } else { 0.0 };
        let swap = motion::follow(ui.ctx(), Id::unique("gear-swap"), to, token::REST_T, Token::Navigate.drive());
        let gear_resp = gear
            .show_with(ui, gear_rect, Id::unique("gear"), |p, centre, size, colour| {
                let turn = swap * std::f32::consts::FRAC_PI_2;
                for (icon, shown, turn) in
                    [(Icon::Settings, 1.0 - swap, turn), (Icon::Close, swap, turn - std::f32::consts::FRAC_PI_2)]
                {
                    if shown > 0.0 {
                        widgets::paint_icon_turned(p, icon, centre, size, theme::alpha(colour, shown), turn);
                    }
                }
            })
            .on_hover_text(tip);
        if update && !self.st.in_settings {
            // The update notice: a small accent dot on the gear.
            let dot = gear_centre + vec2(5.0, -5.0);
            ui.painter().circle(dot, 2.5, c::accent(), Stroke::new(1.5, c::bg_top()));
        }
        if gear_resp.clicked() {
            a.settings = true;
        }
        if !self.showing_settings() {
            let switch_right = gear_rect.left() + (grid::ICON_HIT - grid::ICON_CHIP) / 2.0 - 4.0;
            if let Some(mine) = self.view_switch(ui, switch_right, row.center().y) {
                a.view = Some(mine);
            }
        }
        // The title: a small dot, then the name in letter-spaced semibold
        // caps (unspaced, then cut, when it would not fit; see `title_text`).
        let title = self.title_text(ui);
        let name = title.trim_start_matches("● ");
        let spacing = if name.contains('\u{2009}') { theme::TITLE_TRACKING } else { 0.0 };
        let name = name.replace('\u{2009}', "");
        let galley = widgets::spaced_galley(ui.painter(), &name, &title_font, c::accent(), spacing);
        let at = optical_left(row, &title_font);
        let title_rect = Rect::from_min_size(
            pos2(row.left(), at.y - galley.size().y / 2.0),
            vec2(grid::TITLE_LEAD + galley.size().x, galley.size().y),
        );
        let title_resp = ui.interact(title_rect, Id::unique("title"), Sense::click());
        let t = widgets::hover_t(ui, &title_resp);
        let color = theme::lerp(c::accent(), c::accent_hi(), t);
        let p = ui.painter();
        p.circle_filled(pos2(row.left() + 2.5, row.center().y), 2.5, color);
        p.galley(pos2(row.left() + grid::TITLE_LEAD, title_rect.top()), galley, color);
        widgets::describe(&title_resp, Role::Button, "Open service desk in Jira");
        let title_resp = title_resp.on_hover_text("Open service desk in Jira");
        if title_resp.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if title_resp.double_clicked() {
            a.snap_nearest = true;
        } else if title_resp.clicked() {
            a.open_desk = true;
        }
    }

    fn compact(&mut self, ui: &mut Ui, a: &mut Actions, now: Instant) {
        let full = ui.max_rect();
        let (top, width) = (ui.cursor().min, ui.available_width());
        // Room for any height: a list that scrolls must get its full height
        // at once, not be limited by the window before it has grown.
        let room = Rect::from_min_size(top, vec2(width, 100_000.0));
        let mut list = ui.new_child(UiBuilder::new().max_rect(room).layout(Layout::top_down(egui::Align::Min)));
        list.spacing_mut().item_spacing = Vec2::ZERO;
        self.body(&mut list, full, a, now);
        let height = list.cursor().top() - top.y;
        ui.allocate_space(vec2(width, height));
        widgets::divider(ui, 5.0, 4.0);
        self.status_row(ui, a);
        self.at_risk_row(ui, a, now);
        widgets::divider(ui, 4.0, 3.0);
        self.footer(ui, a, now);
    }

    /// The error, the Mine list or the queue rows.
    fn body(&mut self, ui: &mut Ui, full: Rect, a: &mut Actions, now: Instant) {
        let width = ui.available_width();
        if let Some(err) = self.st.body_error.clone() {
            // The rows are gone: so are their popups (a preview left open
            // here never closed, as nothing was hovered any more).
            self.close_preview();
            self.st.tooltip_open = false;
            let resp = error_card(ui, &err);
            if resp.is_pointer_button_down_on() {
                a.drag_press = true;
            }
        } else if self.mine.showing() {
            self.close_preview();
            self.st.tooltip_open = false;
            let rows_top = ui.cursor().top();
            self.mine_list(ui, a);
            self.rows_h = ui.cursor().top() - rows_top;
        } else {
            if let Some(note) = self.st.empty_note {
                let rect = centered_text(ui, note, theme::regular(8.5), c::fg_dim(), 6.0);
                let resp = ui.interact(rect, Id::unique("empty-note"), Sense::click());
                widgets::describe(&resp, Role::Label, note);
                if resp.is_pointer_button_down_on() {
                    a.drag_press = true;
                }
            }
            // Borrowed for the frame (handed back below), not cloned.
            let rows = std::mem::take(&mut self.st.rows);
            let compact = self.shared().read(|c| jo_core::config::is_true(c, "compactRows"));
            let row_h = if compact { grid::ROW_H_COMPACT } else { grid::ROW_H };
            let list_h = rows.len() as f32 * row_h;
            let r = self.rect;
            let area = self.work_area_at(r.x + r.w / 2, r.y + r.h / 2);
            let cap = rows_cap((area.bottom - area.top) as f32 / self.ppp, self.chrome_h);
            let mut hovered = (false, None);
            let rows_top = ui.cursor().top();
            if list_h <= cap + 0.5 {
                self.rows_list(ui, &rows, compact, a, now, &mut hovered);
            } else {
                // Many queues: a fixed-height list that scrolls, with soft
                // fades where rows run under its edges.
                let out = egui::ScrollArea::vertical()
                    .id_salt("queue-rows")
                    .max_height(cap)
                    .auto_shrink([false, true])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ui.set_width(width - 8.0);
                        self.rows_list(ui, &rows, compact, a, now, &mut hovered);
                    });
                let view = out.inner_rect;
                let max = (out.content_size.y - view.height()).max(0.0);
                let (top, bottom) = (
                    out.state.clamped_offset().y.min(EDGE_FADE) / EDGE_FADE,
                    (max - out.state.clamped_offset().y).clamp(0.0, EDGE_FADE) / EDGE_FADE,
                );
                let bg_at = |y: f32| {
                    theme::lerp(c::bg_top(), c::bg(), ((y - full.top()) / full.height().max(1.0)).clamp(0.0, 1.0))
                };
                let p = ui.painter();
                if top > 0.0 {
                    let band = Rect::from_min_max(view.left_top(), pos2(view.right(), view.top() + EDGE_FADE));
                    widgets::vgradient(
                        p,
                        band,
                        theme::alpha(bg_at(band.top()), top),
                        theme::alpha(bg_at(band.top()), 0.0),
                    );
                }
                if bottom > 0.0 {
                    let band = Rect::from_min_max(pos2(view.left(), view.bottom() - EDGE_FADE), view.right_bottom());
                    let colour = bg_at(band.bottom());
                    widgets::vgradient(p, band, theme::alpha(colour, 0.0), theme::alpha(colour, bottom));
                }
            }
            self.rows_h = ui.cursor().top() - rows_top;
            // A poll can't land mid-frame, so nothing replaced them meanwhile.
            self.st.rows = rows;
            let (alert_hovered, plain_hovered) = hovered;
            self.alert_hover(ui, alert_hovered);
            self.preview_hover(ui.ctx(), plain_hovered, now);
        }
    }

    /// The queue rows: the list fades in once when the overlay appears or
    /// the list changes; a row tints on hover; a changed count's chip tints
    /// briefly and fades back.
    fn rows_list(
        &mut self,
        ui: &mut Ui,
        rows: &[RowView],
        compact: bool,
        a: &mut Actions,
        now: Instant,
        hovered: &mut (bool, Option<(String, String)>),
    ) {
        let ctx = ui.ctx().clone();
        let width = ui.available_width();
        let (row_h, chip_h) =
            if compact { (grid::ROW_H_COMPACT, grid::CHIP_H_COMPACT) } else { (grid::ROW_H, grid::CHIP_H) };
        // The whole list comes in only when the overlay itself does; after
        // that, only a row that is new fades in.
        let shows = self.st.shows;
        let (_, shown) = theme::transition(&ctx, Id::unique("rows-reveal"), shows, None, REVEAL, theme::ease_out);
        let list_top = ui.cursor().top();
        let radius = CornerRadius::same(theme::R_BUTTON);
        let name_font = theme::regular(9.0);
        let count_font = theme::bold(8.0);
        for row in rows {
            let (place, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
            // A row that changed places glides there; its hit area is
            // already there. Measured from the list, so scrolling is free.
            let id = Id::unique(("queue-row", &row.name));
            let y = place.top() - list_top;
            let drawn = motion::follow(&ctx, id.with("y"), y, token::REST_PX, Token::Layout.drive());
            let entered = motion::follow_from(&ctx, id.with("in"), 0.0, 1.0, token::REST_T, Token::Part.drive());
            let rect = place.translate(vec2(0.0, drawn - y));
            if !ui.is_rect_visible(rect) && !ui.is_rect_visible(place) {
                continue;
            }
            let hover = widgets::hover_t(ui, &resp);
            let mut p = ui.painter().clone();
            p.set_opacity(shown * entered);
            // Tints reach a little past the text edges, into the padding.
            let tint = rect.expand2(vec2(grid::TINT_OUT, 0.0));
            if hover > 0.0 {
                p.rect_filled(tint, radius, theme::alpha(c::hover(), hover));
            }
            if row.is_alert && row.count > 0 {
                // Tickets waiting: a slim accent bar in the gutter, and a
                // gentle accent wash for a moment when new ones arrive.
                let swell = self.st.pulse_t(&row.name, now).map_or(0.0, |t| theme::pulse(t, 2.0));
                if swell > 0.0 {
                    p.rect_filled(tint, radius, theme::alpha(c::accent(), 0.10 * swell));
                }
                let inset = (row_h * 0.22).round();
                let bar = Rect::from_min_max(
                    pos2(tint.left(), rect.top() + inset),
                    pos2(tint.left() + 2.0, rect.bottom() - inset),
                );
                p.rect_filled(bar, CornerRadius::same(1), c::accent());
            }
            // The count chip: right edge on the grid, digits in fixed cells.
            let count = count_text(row.count);
            let figures = widgets::figures_width(&p, &count, &count_font);
            let chip_w = (figures + 12.0).max(24.0).round();
            let chip_w = motion::follow(&ctx, id.with("chip-w"), chip_w, token::REST_PX, Token::Count.drive());
            let chip = Rect::from_min_size(
                pos2(rect.right() - chip_w, (rect.center().y - chip_h / 2.0).round()),
                vec2(chip_w, chip_h),
            );
            // A changed count: the chip's fill tints and eases back.
            let flash = self.st.flash_t(&row.name, now).map_or(0.0, |t| 1.0 - theme::ease_out(t));
            let (fill, fg) = match (row.is_alert, row.count > 0) {
                (true, true) => (theme::lerp(c::accent(), c::accent_hi(), flash), c::white()),
                (false, true) => (theme::lerp(c::badge(), c::flash(), flash), c::fg_bright()),
                (_, false) => (theme::lerp(c::badge(), c::flash(), flash), c::fg_dim()),
            };
            let [fill, fg] = [("fill", fill), ("fg", fg)]
                .map(|(part, colour)| motion::follow(&ctx, id.with(part), colour, 0.5, Token::Hover.drive()));
            p.rect_filled(chip, CornerRadius::same(theme::R_CHIP), fill);
            let centre = optical_centre(chip, &count_font);
            let number = (row.count, count.as_str());
            counter::roll(&ctx, &p, id.with("count"), centre, Align2::CENTER_CENTER, number, &count_font, fg);
            // The name: cut to the room the chip leaves, full name on hover.
            let room = (chip.left() - 8.0 - rect.left()).max(20.0);
            let label = widgets::elided(ui, &row.name, &name_font, room);
            let base = if row.is_alert { c::info() } else { c::fg() };
            let name_color = theme::lerp(base, c::fg_bright(), hover * 0.7);
            p.text(optical_left(rect, &name_font), Align2::LEFT_CENTER, &label, name_font.clone(), name_color);
            widgets::describe_with(&resp, Role::Button, || format!("{} {}", row.name, row.count));
            let resp = if label != row.name { resp.on_hover_text(&row.name) } else { resp };
            if resp.is_pointer_button_down_on() {
                a.drag_press = true;
            }
            if resp.clicked() {
                a.open_url = Some(self.row_url(&row.id));
            }
            if resp.hovered() {
                if row.is_alert {
                    hovered.0 = true;
                } else {
                    hovered.1 = Some((row.id.clone(), row.name.clone()));
                }
            }
        }
    }

    /// The Mine list where the queue rows go: capped like them, scrolling
    /// when long.
    fn mine_list(&mut self, ui: &mut Ui, a: &mut Actions) {
        let compact = self.shared().read(|c| jo_core::config::is_true(c, "compactRows"));
        let row_h = if compact { grid::ROW_H_COMPACT } else { grid::ROW_H };
        let n = self.mine.list.as_ref().map_or(0, |l| l.tickets.len());
        let r = self.rect;
        let area = self.work_area_at(r.x + r.w / 2, r.y + r.h / 2);
        let cap = rows_cap((area.bottom - area.top) as f32 / self.ppp, self.chrome_h);
        let mut drag = false;
        let width = ui.available_width();
        let clicked = if n as f32 * row_h <= cap + 0.5 {
            self.mine_rows(ui, row_h, &mut drag)
        } else {
            egui::ScrollArea::vertical()
                .id_salt("mine-rows")
                .max_height(cap)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    ui.set_width(width - 8.0);
                    self.mine_rows(ui, row_h, &mut drag)
                })
                .inner
        };
        a.drag_press |= drag;
        if let Some(key) = clicked {
            a.open_ticket = Some(key);
        }
    }

    /// The status line under the rows: "✓ 17 completed today" (opening the
    /// same JQL in Jira) on the left, "SLA 88%" on the right edge when the
    /// desk reports SLAs. The SLA trend is in its tooltip.
    fn status_row(&mut self, ui: &mut Ui, a: &mut Actions) {
        let width = ui.available_width();
        let figure_font = theme::bold(8.5);
        let label_font = theme::regular(8.5);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, grid::STATUS_H), Sense::click());
        let hover = widgets::hover_t(ui, &resp);
        let p = ui.painter().clone();
        if hover > 0.0 {
            let tint = rect.expand2(vec2(grid::TINT_OUT, 0.0));
            p.rect_filled(tint, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::done_hover(), hover));
        }
        let y = optical_left(rect, &label_font).y;
        let mut right = rect.right();
        // SLA: "SLA" and the figure, coloured by threshold, on the right edge
        // (the caption goes first when space runs short).
        let sla_pct = self.st.sla.as_ref().and(self.st.snap.sla_compliance);
        if let (Some((_, tone)), Some(pct)) = (&self.st.sla, sla_pct) {
            let pct_text = format!("{pct}%");
            let id = Id::unique("sla-figure");
            let tone = motion::follow(ui.ctx(), id.with("tone"), tone_color(*tone), 0.5, Token::Part.drive());
            let number = (u64::try_from(pct).unwrap_or(0), pct_text.as_str());
            let at = pos2(right, y);
            let drawn = counter::roll(ui.ctx(), &p, id, at, Align2::RIGHT_CENTER, number, &figure_font, tone);
            right = drawn.rect.left() - 4.0;
            let caption = widgets::text_size(ui, "SLA", &label_font).x;
            if right - caption > rect.left() + 96.0 {
                let sla = p.text(pos2(right, y), Align2::RIGHT_CENTER, "SLA", label_font.clone(), c::fg_dim());
                right = sla.left();
            }
            right -= 10.0;
        }
        // Completed: the tick, the figure, then "completed today" if it
        // fits, else "done". Its accessible name is the long form.
        let mut name = "Completed today —".to_owned();
        if let Some((n, day)) = self.st.done.clone() {
            let figure = count_text(n);
            let tick = pos2(rect.left() + 5.5, rect.center().y);
            widgets::paint_check(&p, tick, 11.0, c::ok());
            let fig = counter::roll(
                ui.ctx(),
                &p,
                Id::unique("completed-figure"),
                pos2(rect.left() + grid::ICON_TEXT, y),
                Align2::LEFT_CENTER,
                (n, &figure),
                &figure_font,
                c::fg_bright(),
            )
            .rect;
            let long = if day == "today" { "completed today".to_owned() } else { format!("completed {day}") };
            let short = if day == "today" { "done".to_owned() } else { format!("done {day}") };
            let x = fig.right() + 4.0;
            name = format!("{figure} {long}");
            let label = if x + widgets::text_size(ui, &long, &label_font).x <= right { long } else { short };
            let label = widgets::elided(ui, &label, &label_font, (right - x).max(10.0));
            p.text(pos2(x, y), Align2::LEFT_CENTER, &label, label_font.clone(), c::fg_dim());
        } else {
            p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, "Completed today —", label_font.clone(), c::fg_dim());
        }
        widgets::describe(&resp, Role::Button, &name);
        // The trend only with an SLA figure (SLA off or unknown: no trend).
        let trend = self.st.snap.sla_trend.filter(|_| self.st.sla.is_some());
        let resp = resp.on_hover_ui(|ui| {
            widgets::label(ui, "Open completed tickets in Jira", theme::regular(8.5), c::fg());
            if let Some(t) = trend {
                let weekends_off = crate::stats::weekends_off(&self.config());
                ui.add_space(4.0);
                widgets::label(ui, "SLA on tickets completed before today", theme::regular(7.5), c::fg_dim());
                let tone = |pct: u8| tone_color(crate::state::sla_tone(i64::from(pct)));
                widgets::trend_bars(ui, &trend_rows(&t, weekends_off), tone);
            }
        });
        if resp.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if resp.clicked() {
            a.open_completed = true;
        }
    }

    /// "⚠ 1 ticket near SLA breach": its own slim line under the status
    /// line, only while an open ticket's SLA is about to breach; it opens
    /// those tickets in Jira.
    fn at_risk_row(&mut self, ui: &mut Ui, a: &mut Actions, now: Instant) {
        let Some((count, breach_at)) =
            self.st.at_risk.as_ref().and(self.st.snap.at_risk.as_ref()).map(|r| (r.count, r.breach_at_ms))
        else {
            return;
        };
        let width = ui.available_width();
        let font = theme::regular(8.5);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, grid::RISK_H), Sense::click());
        let hover = widgets::hover_t(ui, &resp);
        let swell = self.st.risk_pulse_t(now).map_or(0.0, |t| theme::pulse(t, 2.0));
        let p = ui.painter();
        let wash = (0.12 * swell).max(0.10 * hover);
        if wash > 0.0 {
            let tint = rect.expand2(vec2(grid::TINT_OUT, 0.0));
            p.rect_filled(tint, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::warn(), wash));
        }
        let colour = theme::lerp(c::warn(), c::fg_bright(), hover * 0.4);
        widgets::paint_warning(p, pos2(rect.left() + 5.5, rect.center().y), 11.0, colour);
        let text = at_risk_line(count, breach_at, chrono::Utc::now().timestamp_millis());
        let shown = widgets::elided(ui, &text, &font, rect.width() - grid::ICON_TEXT);
        let y = optical_left(rect, &font).y;
        p.text(pos2(rect.left() + grid::ICON_TEXT, y), Align2::LEFT_CENTER, &shown, font, colour);
        widgets::describe_with(&resp, Role::Button, || format!("⚠ {text}"));
        let resp = resp.on_hover_text("Open the tickets whose SLA is about to breach in Jira");
        if resp.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if resp.clicked() {
            a.open_at_risk = true;
        }
    }

    /// Hovering an alert queue row opens the ticket popup; it closes once
    /// the pointer leaves both the overlay and the popup (gap included).
    /// Judged from the real cursor: egui's own hover position is empty
    /// whenever the pointer is over the popup window, which used to close
    /// it under the pointer and reopen it, over and over.
    fn alert_hover(&mut self, ui: &Ui, hovered: bool) {
        if hovered && !self.alert_row_hovered && !self.st.tooltip_open && !self.st.snap.new_issues.is_empty() {
            self.st.tooltip_open = true;
            self.popup_pointer_inside = true;
            self.close_preview();
        }
        if self.st.tooltip_open && !hovered {
            match (self.hwnd, platform::cursor_pos()) {
                (Some(_), Some(cursor)) => {
                    let mut rects = vec![self.rect];
                    if let Some((x, y, w, h)) =
                        self.pops.hwnd(crate::popwin::Pop::Alert).and_then(platform::window_rect)
                    {
                        rects.push(placement::Rect { x, y, w, h });
                    }
                    let margin = (8.0 * self.ppp).round() as i32;
                    let inside = placement::near_any(cursor, &rects, margin);
                    if self.popup_pointer_inside && !inside {
                        self.st.tooltip_open = false;
                    }
                    self.popup_pointer_inside = inside;
                }
                // Headless (tests): leaving the row for outside the overlay.
                _ => {
                    if self.alert_row_hovered && ui.ctx().input(|i| i.pointer.hover_pos()).is_none() {
                        self.st.tooltip_open = false;
                    }
                }
            }
        }
        self.alert_row_hovered = hovered;
    }

    /// Resting on an ordinary queue row opens its preview after a short
    /// dwell (one fetch per queue per minute at most); it closes once the
    /// pointer has left both the row and the popup for a moment.
    fn preview_hover(&mut self, ctx: &egui::Context, hovered: Option<(String, String)>, now: Instant) {
        use crate::app::{PREVIEW_DWELL, PREVIEW_GRACE};
        match hovered {
            Some((id, name)) => {
                self.preview_inside = Some(now);
                if self.preview_queue.as_ref().is_some_and(|(q, _)| *q == id) {
                    return;
                }
                let since = match &self.preview_dwell {
                    Some((q, since)) if *q == id => *since,
                    _ => {
                        self.preview_dwell = Some((id.clone(), now));
                        now
                    }
                };
                let rested = now.saturating_duration_since(since);
                if rested >= PREVIEW_DWELL {
                    self.preview_dwell = None;
                    self.st.tooltip_open = false;
                    self.preview_size = None;
                    self.request_preview(&id, &name);
                    self.preview_queue = Some((id, name));
                } else {
                    ctx.request_repaint_after(PREVIEW_DWELL - rested);
                }
            }
            None => {
                self.preview_dwell = None;
                if self.preview_queue.is_some() {
                    let away = self.preview_inside.map_or(PREVIEW_GRACE, |t| now.saturating_duration_since(t));
                    if away >= PREVIEW_GRACE {
                        self.close_preview();
                    } else {
                        ctx.request_repaint_after(PREVIEW_GRACE - away);
                    }
                }
            }
        }
    }

    pub fn close_preview(&mut self) {
        self.preview_queue = None;
        self.preview_dwell = None;
        self.preview_size = None;
    }

    fn footer(&mut self, ui: &mut Ui, a: &mut Actions, now: Instant) {
        let width = ui.available_width();
        // Snoozed: the moon says what the status line says, counting down.
        let snooze_tip = self.st.snooze_text().map(|t| format!("{t} — click to resume alerts"));
        let snoozed = snooze_tip.is_some();
        let buttons = [
            (Icon::Refresh, "Refresh now", c::fg_bright()),
            (Icon::Search, "Search tickets", c::fg_bright()),
            (Icon::Snooze, "Snooze alerts", c::fg_bright()),
            (Icon::Hide, "Hide until new tickets arrive", c::fg_bright()),
            (Icon::Close, "Quit", c::alert()),
        ];
        let (row, _) = ui.allocate_exact_size(vec2(width, grid::FOOTER_H), Sense::hover());
        // The first glyph starts on the left edge; the hit areas are
        // generous squares centred on each glyph, side by side.
        let first = row.left() + grid::ICON / 2.0 - 1.0;
        let mut buttons_end = row.left();
        for (i, (icon, tip, hover)) in buttons.into_iter().enumerate() {
            let centre = pos2(first + i as f32 * grid::ICON_HIT, row.center().y);
            let rect = Rect::from_center_size(centre, Vec2::splat(grid::ICON_HIT));
            buttons_end = rect.right();
            let active = icon == Icon::Snooze && snoozed;
            // Its accessible name is the tooltip it shows.
            let tip = match &snooze_tip {
                Some(snoozing) if active => snoozing.as_str(),
                _ => tip,
            };
            let button = IconButton {
                icon,
                label: tip,
                color: if active { c::warn() } else { c::fg_dim() },
                hover_color: hover,
                chip: Vec2::splat(grid::ICON_CHIP),
                glyph: grid::ICON,
                active: active.then(|| theme::alpha(c::warn(), 0.16)),
            };
            let busy =
                icon == Icon::Refresh && self.refreshing.is_some_and(|at| at.elapsed() < crate::app::REFRESH_MAX);
            let turn =
                if icon == Icon::Refresh { widgets::spin(ui.ctx(), Id::unique("refresh-spin"), busy) } else { 0.0 };
            let resp = button
                .show_with(ui, rect, Id::unique(("footer", icon_key(icon))), |p, centre, size, colour| {
                    widgets::paint_icon_turned(p, icon, centre, size, colour, turn);
                })
                .on_hover_text(tip);
            if icon == Icon::Snooze {
                self.snooze_anchor = Rect::from_center_size(centre, Vec2::splat(grid::ICON_CHIP));
            }
            if resp.clicked() {
                match icon {
                    Icon::Refresh => a.refresh = true,
                    Icon::Snooze => a.snooze = true,
                    Icon::Hide => a.hide = true,
                    Icon::Close => a.quit = true,
                    Icon::Search => a.search = true,
                    Icon::Settings => {}
                }
            }
        }
        // The status gets the space the buttons leave, cut to fit (a long
        // "Alert queue not found: …" ran under the buttons), ending on the
        // right edge. "● Live" draws its dot as a shape that brightens for a
        // moment after a fresh poll.
        let (text, tone) = &self.st.status;
        // A different kind of status fades in; a ticking clock does not.
        let kind: String = text.chars().take_while(|ch| !ch.is_ascii_digit()).collect();
        let arrived = widgets::arrival(ui.ctx(), Id::unique("status-kind"), &kind);
        let colour = motion::follow(ui.ctx(), Id::unique("status-tone"), tone_color(*tone), 0.5, Token::Part.drive());
        let colour = theme::alpha(colour, arrived);
        let status_font = theme::regular(7.5);
        let (dot, body) = match text.strip_prefix("● ") {
            Some(rest) => (true, rest),
            None => (false, text.as_str()),
        };
        let dot_w = if dot { 9.0 } else { 0.0 };
        let avail = (row.right() - buttons_end - 2.0 - dot_w).max(0.0);
        let shown = widgets::elided(ui, body, &status_font, avail);
        let y = optical_left(row, &status_font).y;
        let drawn = ui.painter().text(pos2(row.right(), y), Align2::RIGHT_CENTER, &shown, status_font, colour);
        let mut status = drawn;
        if dot {
            let centre = pos2(drawn.left() - 6.0, row.center().y);
            let fresh = self.st.live_pulse_t(now).map_or(0.0, |t| 1.0 - theme::ease_out(t));
            ui.painter().circle_filled(centre, 2.5, theme::lerp(colour, c::fg_bright(), 0.5 * fresh));
            status = status.union(Rect::from_center_size(centre, vec2(5.0, 5.0)));
        }
        let resp = ui.interact(status, Id::unique("status-line"), Sense::hover());
        widgets::describe(&resp, Role::Label, text);
        if shown != body {
            resp.on_hover_text(text.as_str());
        }
    }

    /// Once, a few seconds after start-up while nothing animates: lay the
    /// Settings view out unseen (no paint, no input) so its glyphs and sizes
    /// are rasterised and the font atlas re-uploaded now, not on the frames
    /// of the first open (that cost made the first opening judder).
    pub fn prewarm_settings(&mut self, ui: &mut Ui, now: Instant) {
        let due = self.prewarm_at.is_some_and(|at| now >= at);
        let busy = self.st.in_settings
            || self.settings.is_some()
            || self.opening.is_some()
            || self.st.fade.is_some()
            || self.drag.is_some();
        if !due || busy {
            return;
        }
        self.prewarm_at = None;
        self.settings = Some(self.build_settings());
        let r = self.rect;
        let area = self.work_area_at(r.x + r.w / 2, r.y + r.h / 2);
        let target = crate::placement::settings_target(r, area, self.ppp);
        let size = vec2(target.w as f32, target.h as f32) / self.ppp.max(0.1);
        let top = grid::PAD_Y + grid::HEADER_H + 10.0;
        let rect = Rect::from_min_size(
            ui.max_rect().min + vec2(grid::PAD_X, top),
            vec2(size.x - 2.0 * grid::PAD_X, (size.y - top - grid::PAD_Y).max(40.0)),
        );
        let mut ghost =
            ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::top_down(egui::Align::Min)).invisible());
        ghost.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let mut ignored = Actions::default();
        self.settings_view(&mut ghost, &mut ignored);
        self.settings = None;
    }

    fn settings_view(&mut self, ui: &mut Ui, a: &mut Actions) {
        let footer_h = 40.0;
        let avail = ui.available_height();
        let can_open = self.updates.can_open();
        let update_status = self.updates.status.clone();
        let share = self.share.active().then(|| {
            let source = self.share.source.as_ref().map(|p| p.display().to_string());
            (source, self.share.status.clone(), self.share.problem.is_none() && !self.share.busy)
        });
        let hotkey_problem = self.hotkey.as_ref().and_then(|h| h.status().problem());
        let search_problem = self.search_hotkey.as_ref().and_then(|h| h.status().problem());
        let sla_on = crate::stats::sla_wanted(&self.config());
        let stats_left = self.stats_due.map(|due| due.saturating_duration_since(Instant::now()));
        let Some(panel) = self.settings.as_mut() else { return };
        egui::ScrollArea::vertical()
            .id_salt("settings-scroll")
            .max_height((avail - footer_h).max(40.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
                // Clear of the (floating) scroll bar.
                ui.set_max_width(ui.available_width() - 10.0);
                let f = &mut panel.form;
                let dim8 = |ui: &mut Ui, text: &str| widgets::label(ui, text, theme::regular(8.0), c::fg_dim());
                let fg8 = |ui: &mut Ui, text: &str| widgets::label(ui, text, theme::regular(8.0), c::fg());

                widgets::section(ui, "Desk setup");
                let pending = panel.desk_inspection.is_some();
                if widgets::flat_button(
                    ui,
                    if pending { "Inspecting your desk…" } else { "Set up for my desk" },
                    theme::bold(9.0),
                    (c::fg(), c::input(), c::chip()),
                    None,
                    !pending,
                )
                .clicked()
                {
                    a.inspect_desk = true;
                }
                if let Some((message, problem)) = panel.desk_setup_message {
                    widgets::label(ui, message, theme::regular(8.0), if problem { c::warn() } else { c::fg_dim() });
                }

                widgets::section(ui, "Stats refresh interval");
                dim8(ui, REFRESH_NOTE);
                ui.horizontal(|ui| {
                    for (secs, label) in REFRESH_CHOICES {
                        widgets::radio_value(ui, &mut f.refresh, secs, label);
                    }
                });
                dim8(ui, &next_stats_text(stats_left));

                widgets::section(ui, "Alerts");
                ui.add(Check::new(&mut f.notifications, "Show notification cards"));
                ui.add(Check::new(&mut f.sound, "Sound alert"));
                fg8(ui, "Show / hide hotkey:");
                ui.horizontal(|ui| {
                    let mut choices: Vec<String> = hotkey::CHOICES.iter().map(|c| (*c).to_owned()).collect();
                    if !choices.contains(&f.hotkey) {
                        choices.insert(0, f.hotkey.clone());
                    }
                    egui::ComboBox::from_id_salt("hotkey-choice").icon(widgets::chevron).selected_text(f.hotkey.clone()).show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut f.hotkey, choice.clone(), choice);
                        }
                    });
                });
                if let Some(problem) = &hotkey_problem {
                    widgets::label(ui, problem, theme::regular(8.0), c::warn());
                }
                fg8(ui, "Quick search hotkey:");
                ui.horizontal(|ui| {
                    let mut choices: Vec<String> = hotkey::SEARCH_CHOICES.iter().map(|c| (*c).to_owned()).collect();
                    if !choices.contains(&f.search_hotkey) {
                        choices.insert(0, f.search_hotkey.clone());
                    }
                    egui::ComboBox::from_id_salt("search-hotkey-choice").icon(widgets::chevron).selected_text(f.search_hotkey.clone()).show_ui(
                        ui,
                        |ui| {
                            for choice in choices {
                                ui.selectable_value(&mut f.search_hotkey, choice.clone(), choice);
                            }
                        },
                    );
                });
                if let Some(problem) = &search_problem {
                    widgets::label(ui, problem, theme::regular(8.0), c::warn());
                }
                ui.add_space(4.0);
                fg8(ui, "Cards about my tickets:");
                ui.add_enabled_ui(f.notifications, |ui| {
                    for (i, (key, label)) in crate::settings::SMART_ALERTS.iter().enumerate() {
                        let enabled = *key != "alertMineAtRisk" || (sla_on && f.at_risk_minutes > 0);
                        ui.push_id(("smart", i), |ui| ui.add_enabled(enabled, Check::new(&mut f.smart[i], *label)));
                    }
                });

                widgets::section(ui, "Appearance");
                egui::Grid::new("appearance").num_columns(2).spacing(vec2(8.0, 4.0)).show(ui, |ui| {
                    // Edited through copies: a value off the slider's grid (a
                    // hand-edited 0.93) must survive an untouched save.
                    ui.label("Transparency");
                    let mut alpha = f.alpha;
                    let slider = egui::Slider::new(&mut alpha, util::ALPHA_RANGE)
                        .step_by(0.05)
                        .fixed_decimals(2)
                        .clamping(egui::SliderClamping::Never);
                    if ui.add(slider).changed() {
                        f.alpha = alpha;
                    }
                    ui.end_row();
                    ui.label("Width");
                    let mut width = f.width;
                    let slider =
                        egui::Slider::new(&mut width, util::WIDTH_SLIDER).step_by(10.0).clamping(egui::SliderClamping::Never);
                    if ui.add(slider).changed() {
                        f.width = width;
                    }
                    ui.end_row();
                });
                ui.add(Check::new(&mut f.always_visible, "Always show (dashboard mode)"));
                ui.add(Check::new(&mut f.compact_rows, "Compact rows (for long queue lists)"));
                ui.horizontal(|ui| {
                    widgets::label(ui, "Theme", theme::regular(9.0), c::fg());
                    for choice in theme::THEME_CHOICES {
                        widgets::radio_value(ui, &mut f.theme, choice.to_owned(), choice);
                    }
                });
                fg8(ui, "Motion and effects");
                ui.horizontal_wrapped(|ui| {
                    for profile in Profile::ALL {
                        widgets::radio_value(ui, &mut f.effects.profile, profile, profile.name());
                    }
                });
                fg8(ui, "Animation speed");
                ui.horizontal_wrapped(|ui| {
                    for (speed, _) in profile::SPEEDS {
                        widgets::radio_value(ui, &mut f.effects.speed, speed, speed);
                    }
                });
                ui.add(Check::new(&mut f.effects.shadows, "Shadows under menus and pop-ups"));
                dim8(ui, "Windows' animation and contrast settings always apply. Remote Desktop and battery saver keep effects light.");

                widgets::section(ui, "Queue filtering");
                fg8(ui, "Hide queues whose name contains:");
                let field = ui.add(egui::TextEdit::singleline(&mut f.skip_keywords).desired_width(f32::INFINITY));
                widgets::field_ring(ui, &field);
                fg8(ui, "Hide queues with more than N tickets (0 = no limit):");
                ui.horizontal(|ui| {
                    let field = ui.add(egui::TextEdit::singleline(&mut f.max_queue).desired_width(80.0));
                    widgets::field_ring(ui, &field);
                    if ui.small_button("▲").clicked() {
                        f.step_max_queue(true);
                    }
                    if ui.small_button("▼").clicked() {
                        f.step_max_queue(false);
                    }
                });

                if !f.queue_names.is_empty() {
                    widgets::section(ui, "Queues to show");
                    for i in 0..f.queue_names.len() {
                        let name = f.queue_names[i].clone();
                        ui.push_id(("show", i), |ui| ui.add(Check::new(&mut f.show[i], name)));
                    }
                }
                widgets::section(ui, "Tray badge shows");
                for i in 0..f.queue_names.len() {
                    let name = f.queue_names[i].clone();
                    ui.push_id(("tray", i), |ui| widgets::radio_value(ui, &mut f.tray_badge, name.clone(), name));
                }
                widgets::section(ui, "Alert queues (trigger overlay + notifications)");
                for i in 0..f.queue_names.len() {
                    let name = f.queue_names[i].clone();
                    ui.push_id(("alert", i), |ui| ui.add(Check::new(&mut f.alerts[i], name)));
                }

                widgets::section(ui, "SLA & completed today");
                ui.add(Check::new(&mut f.sla_enabled, "Show SLA compliance"));
                ui.add(Check::new(&mut f.weekends_off, "We don't work weekends (Sat/Sun show Friday)"));
                widgets::label(ui, "SLA field names (comma-separated; any breach counts):", theme::regular(9.0), c::fg());
                let field = ui.add_enabled(f.sla_enabled, egui::TextEdit::singleline(&mut f.sla_field).desired_width(f32::INFINITY));
                widgets::field_ring(ui, &field);
                dim8(ui, "Plenty of teams have SLAs and don't track them.\nTurn this off and the overlay stops asking Jira about them entirely.");
                fg8(ui, "Extra JQL filter (e.g. \"assignee is not EMPTY\"):");
                let field = ui.add(egui::TextEdit::singleline(&mut f.completed_filter).desired_width(f32::INFINITY));
                widgets::field_ring(ui, &field);
                fg8(ui, "Warn when an open ticket's SLA has less than:");
                ui.add_enabled_ui(f.sla_enabled, |ui| {
                    ui.horizontal(|ui| {
                        for (minutes, label) in AT_RISK_CHOICES {
                            widgets::radio_value(ui, &mut f.at_risk_minutes, minutes, label);
                        }
                    });
                    let can_toast = f.at_risk_minutes > 0;
                    ui.add_enabled(can_toast, Check::new(&mut f.at_risk_toast, "Notify when a ticket becomes at risk"));
                });

                widgets::section(ui, "System");
                if let Some((source, status, can_install)) = &share {
                    match source {
                        Some(source) => {
                            dim8(
                            ui,
                            &format!(
                                "Signed updates from {source} install automatically when you're away, or at the next start-up."
                            ),
                        );
                        }
                        None => {
                            widgets::label(ui, status, theme::regular(8.0), c::warn());
                        }
                    }
                    if source.is_some() {
                        dim8(ui, status);
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(*can_install, egui::Button::new("Check for updates")).clicked() {
                            a.check_updates = true;
                        }
                        if ui.add_enabled(*can_install, egui::Button::new("Install now")).clicked() {
                            a.install_now = true;
                        }
                    });
                } else {
                    ui.add(Check::new(&mut f.check_updates, "Check for application updates"));
                    dim8(ui, "New versions are announced here. Run the installer from the release page to update.");
                    dim8(ui, &update_status);
                    if ui.button("Check for updates").clicked() {
                        a.check_updates = true;
                    }
                    if ui.add_enabled(can_open, egui::Button::new("Open update download")).clicked() {
                        a.open_download = true;
                    }
                }
                ui.add(Check::new(&mut f.startup, "Run on Windows startup"));
                dim8(ui, &format!("Jira Overlay {}", jo_core::VERSION));
                if let Some((healthy, message)) = &panel.recovery {
                    widgets::label(ui, message, theme::regular(8.0), if *healthy { c::fg_dim() } else { c::warn() });
                    if ui.button("Open local diagnostic logs").clicked() {
                        a.diagnostics = true;
                    }
                }
                ui.add_space(4.0);
                if ui.button("Reconfigure credentials…").clicked() {
                    a.reconfigure = true;
                }

                if let Some(lines) = &panel.learner {
                    widgets::section(ui, "Triage learner");
                    ui.horizontal(|ui| {
                        let (dot, head) = if lines.healthy { (c::ok(), c::fg_bright()) } else { (c::alert(), c::alert()) };
                        widgets::label(ui, "●", theme::regular(10.0), dot);
                        widgets::label(ui, &lines.headline, theme::bold(9.0), head);
                    });
                    if let Some(details) = &lines.details {
                        dim8(ui, details);
                    }
                    if let Some(drift) = &lines.drift {
                        widgets::label(ui, drift, theme::regular(8.0), c::warn());
                    }
                    if let Some(view) = &panel.accuracy {
                        accuracy_table(ui, view);
                    }
                    if widgets::flat_button(
                        ui,
                        "Open learner report",
                        theme::bold(9.0),
                        (c::fg(), c::input(), c::chip()),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        a.learner_report = true;
                    }
                }

                widgets::section(ui, "Shared learning (optional)");
                dim8(ui, "Teammates on the same desk can pool what their learners learn. Give everyone the same folder; leave it empty to keep learning to yourself.");
                fg8(ui, "Team folder:");
                let field = ui.add(
                    egui::TextEdit::singleline(&mut f.team_folder)
                        .hint_text(r"\\server\share\Team")
                        .desired_width(f32::INFINITY),
                );
                widgets::field_ring(ui, &field);
                dim8(ui, "It will hold ticket summaries, descriptions and reporter names from your desk: use a folder only your team can open.");
                if let Some(problem) = crate::settings::team_folder_problem(&f.team_folder) {
                    widgets::label(ui, problem, theme::regular(8.0), c::warn());
                }
                if let Some((line, problem)) = panel.learner.as_ref().and_then(|l| l.team.as_ref()) {
                    widgets::label(ui, line, theme::regular(8.0), if *problem { c::warn() } else { c::fg_dim() });
                }
                ui.add_space(6.0);
            });

        ui.add_space(6.0);
        let half = (ui.available_width() - 4.0) / 2.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            let save = widgets::flat_button(
                ui,
                "✓  Save",
                theme::bold(9.0),
                (c::white(), c::accent(), c::accent_hi()),
                Some(half),
                true,
            );
            if save.clicked() {
                a.save = true;
            }
            let cancel = widgets::flat_button(
                ui,
                "✕  Cancel",
                theme::regular(9.0),
                (c::fg(), c::input(), c::chip()),
                Some(half),
                true,
            );
            if cancel.clicked() {
                a.cancel = true;
            }
        });
    }
}

/// The learner's 7/30-day accuracy, overall and per suggested route, with
/// drift warnings and the routes it currently forces to review. A fixed
/// grid: the route column takes what the numbers leave (long names end in
/// an ellipsis, full name on hover); the numbers are right-aligned and never
/// wrap.
pub(crate) fn accuracy_table(ui: &mut Ui, view: &crate::learner::AccuracyView) {
    use crate::learner::cell_text;
    ui.add_space(6.0);
    let small = theme::regular(8.0);
    let head = theme::bold(8.0);
    let mut rows: Vec<(String, [String; 2], bool)> =
        vec![("Overall".to_owned(), [cell_text(&view.overall[0]), cell_text(&view.overall[1])], true)];
    rows.extend(
        view.routes.iter().map(|(route, cells)| (route.clone(), [cell_text(&cells[0]), cell_text(&cells[1])], false)),
    );
    let width = ui.available_width();
    let gap = 12.0;
    let num_w = rows
        .iter()
        .flat_map(|(_, cells, _)| cells.iter())
        .map(|t| widgets::text_size(ui, t, &head).x)
        .chain(["7 days", "30 days"].iter().map(|t| widgets::text_size(ui, t, &head).x))
        .fold(0.0, f32::max)
        + 2.0;
    let route_w = (width - 2.0 * (num_w + gap) - 8.0).max(60.0);
    let line_h = widgets::text_size(ui, "Ag", &small).y + 6.0;
    let cols = |rect: Rect| {
        let first = rect.left() + 4.0 + route_w + gap + num_w;
        [first, first + gap + num_w]
    };

    // Header.
    let (rect, _) = ui.allocate_exact_size(vec2(width, line_h), Sense::hover());
    let p = ui.painter();
    p.text(pos2(rect.left() + 4.0, rect.center().y), Align2::LEFT_CENTER, "Accuracy", head.clone(), c::fg_dim());
    for (x, label) in cols(rect).into_iter().zip(["7 days", "30 days"]) {
        p.text(pos2(x, rect.center().y), Align2::RIGHT_CENTER, label, head.clone(), c::fg_dim());
    }
    let header = ui.interact(rect, ui.scope_id().with("accuracy-head"), Sense::hover());
    widgets::describe(&header, Role::Label, "Accuracy · 7 days · 30 days");
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, c::divider()));

    for (i, (route, cells, overall)) in rows.iter().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(width, line_h), Sense::hover());
        let p = ui.painter();
        if i % 2 == 1 {
            p.rect_filled(rect, CornerRadius::same(theme::R_CHIP), theme::alpha(c::input(), 0.7));
        }
        let (font, colour) = if *overall { (head.clone(), c::fg_bright()) } else { (small.clone(), c::fg()) };
        let shown = widgets::elided(ui, route, &font, route_w);
        let route_rect = Rect::from_min_size(rect.min, vec2(route_w + 4.0, rect.height()));
        p.text(pos2(rect.left() + 4.0, rect.center().y), Align2::LEFT_CENTER, &shown, font.clone(), colour);
        let cell = ui.interact(route_rect, ui.scope_id().with(("accuracy-route", i)), Sense::hover());
        widgets::describe(&cell, Role::Label, route);
        if shown != *route {
            cell.on_hover_text(route.as_str());
        }
        for (j, (x, text)) in cols(rect).into_iter().zip(cells.iter()).enumerate() {
            let drawn = ui.painter().text(pos2(x, rect.center().y), Align2::RIGHT_CENTER, text, font.clone(), colour);
            let cell = ui.interact(drawn, ui.scope_id().with(("accuracy-cell", i, j)), Sense::hover());
            widgets::describe(&cell, Role::Label, text);
        }
    }
    ui.add_space(4.0);
    widgets::label(ui, "Per route: how often a suggestion of that route was right.", small.clone(), c::fg_dim());
    for warning in &view.warnings {
        widgets::label(ui, &format!("⚠\u{FE0E} {warning}"), small.clone(), c::warn());
    }
    for (route, reason) in &view.forced_review {
        let text = if reason.is_empty() {
            format!("{route}: always suggested for review")
        } else {
            format!("{route}: always suggested for review — {reason}")
        };
        widgets::label(ui, &text, small.clone(), c::fg_dim());
    }
}

/// The trend tooltip's rows: `("5 working days", 94%, "82 tickets")`.
pub fn trend_rows(t: &crate::model::SlaTrend, weekends_off: bool) -> Vec<(String, Option<u8>, Option<String>)> {
    use crate::stats::{TREND_DAYS, tickets_text, trend_label};
    [(TREND_DAYS[0], t.five, t.five_total), (TREND_DAYS[1], t.twenty, t.twenty_total)]
        .into_iter()
        .map(|(days, pct, total)| {
            (trend_label(days, weekends_off), pct.map(|v| v.clamp(0, 100) as u8), total.map(tickets_text))
        })
        .collect()
}

/// What the Settings refresh interval controls (and what it doesn't).
pub const REFRESH_NOTE: &str = "Queue counts and alerts refresh live every 5 s; the clock ticks every second.\nThis sets how often the heavier SLA %, completed and at-risk figures\nrefresh (the 5/20-day SLA trend at most every 15 min).";

/// Under the interval choices: when the next stats refresh is due.
pub fn next_stats_text(left: Option<std::time::Duration>) -> String {
    match left {
        Some(left) if !left.is_zero() => format!("Next stats refresh in {}", crate::clock::countdown_text(left)),
        Some(_) => "Stats refresh due with the next poll".to_owned(),
        None => "Stats refresh pending…".to_owned(),
    }
}

/// "1 ticket near SLA breach", "3 tickets near SLA breach".
pub fn at_risk_text(count: u64) -> String {
    let n = count_text(count);
    if count == 1 { format!("{n} ticket near SLA breach") } else { format!("{n} tickets near SLA breach") }
}

/// The at-risk line, with the time to the nearest breach counting down
/// when Jira said (`"… · 18m left"`, `"… · due now"` once it has passed).
pub fn at_risk_line(count: u64, breach_at_ms: Option<i64>, now_ms: i64) -> String {
    let text = at_risk_text(count);
    match breach_at_ms {
        None => text,
        Some(at) if at <= now_ms => format!("{text} · due now"),
        Some(at) => {
            let left = std::time::Duration::from_millis(u64::try_from(at - now_ms).unwrap_or(0));
            format!("{text} · {} left", crate::clock::left_text(left))
        }
    }
}

/// A line of text is centred on its line box, whose ascent outweighs its
/// descent, so caps and figures sit a little low; this is the point to
/// centre a line on so they look centred in `rect` (kept on the half
/// point).
pub fn optical_centre(rect: Rect, font: &egui::FontId) -> egui::Pos2 {
    let nudge = (font.size * 0.06 * 2.0).round() / 2.0;
    pos2(rect.center().x, rect.center().y - nudge)
}

/// [`optical_centre`] on `rect`'s left edge.
pub fn optical_left(rect: Rect, font: &egui::FontId) -> egui::Pos2 {
    pos2(rect.left(), optical_centre(rect, font).y)
}

/// A stable id per footer icon.
fn icon_key(icon: Icon) -> &'static str {
    match icon {
        Icon::Refresh => "refresh",
        Icon::Snooze => "snooze",
        Icon::Hide => "hide",
        Icon::Close => "quit",
        Icon::Settings => "settings",
        Icon::Search => "search",
    }
}

/// A hard error in place of the rows: a tinted card with the message
/// (cut to fit, in full for screen readers and on hover).
fn error_card(ui: &mut Ui, err: &str) -> egui::Response {
    let width = ui.available_width();
    let font = theme::regular(8.5);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let p = ui.painter();
    let radius = CornerRadius::same(theme::R_BUTTON);
    p.rect_filled(rect, radius, theme::alpha(c::alert(), 0.10));
    p.rect_stroke(rect, radius, Stroke::new(1.0, theme::alpha(c::alert(), 0.35)), StrokeKind::Inside);
    widgets::paint_warning(p, pos2(rect.left() + 14.0, rect.center().y), 13.0, c::alert());
    let shown = widgets::elided(ui, err, &font, rect.width() - 34.0);
    p.text(pos2(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, &shown, font, c::alert());
    widgets::describe(&resp, Role::Label, err);
    if shown != err { resp.on_hover_text(err) } else { resp }
}

/// A centred one-line label; returns its rect.
fn centered_text(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32, pad_y: f32) -> Rect {
    let size = widgets::text_size(ui, text, &font);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), size.y + pad_y * 2.0), Sense::hover());
    ui.painter().text(row.center(), Align2::CENTER_CENTER, text, font, color);
    Rect::from_center_size(row.center(), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_the_rows_cap() {
        assert_eq!(count_text(0), "0");
        assert_eq!(count_text(9_999), "9999");
        assert_eq!(count_text(12_345), "12,345");
        assert_eq!(count_text(99_999), "99,999");
        assert_eq!(count_text(100_000), "99,999+");
        assert_eq!(rows_cap(1032.0, 150.0), 1032.0 - 20.0 - 24.0 - 150.0);
        assert_eq!(rows_cap(200.0, 400.0), grid::ROW_H * 3.0, "never fewer than three rows");
    }
}
