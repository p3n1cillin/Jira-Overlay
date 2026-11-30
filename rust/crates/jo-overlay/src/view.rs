//! The overlay window's contents: header, queue rows, completed/SLA line,
//! footer and the inline Settings panel.

use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Layout, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2,
    vec2,
};

use crate::app::OverlayApp;
use crate::hotkey;
use crate::placement;
use crate::platform;
use crate::settings::{AT_RISK_CHOICES, REFRESH_CHOICES};
use crate::state::{RowView, Tone};
use crate::theme::{self, Icon, c};
use crate::util;
use crate::widgets::{self, Check, IconButton};

/// Row heights (points, text included): comfortable and "Compact rows".
pub const ROW_H: f32 = 26.0;
pub const ROW_H_COMPACT: f32 = 20.0;
/// The rows' stagger-in on show: per-row delay (capped) and duration.
const REVEAL_STEP: f32 = 0.035;
const REVEAL_MAX_STEPS: usize = 10;
const REVEAL: f32 = 0.28;
/// Soft fade at a scrolled list's edges (points).
const EDGE_FADE: f32 = 18.0;

/// The rows area's height cap (points): the overlay may grow to the work
/// area less margins, less the header, status line and footer around the
/// rows; beyond that the rows scroll.
pub fn rows_cap(work_area_h: f32, chrome_h: f32) -> f32 {
    (work_area_h - 2.0 * placement::CORNER_INSET - 24.0 - chrome_h).max(ROW_H * 3.0)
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
    pub diagnostics: bool,
    pub reconfigure: bool,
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
        self.ensure_style(&ctx);
        self.ppp = ctx.pixels_per_point();
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            // Alt+F4 on the overlay is a Quit, as WM_DELETE_WINDOW was.
            self.quit(&ctx);
        }
        self.tick_geometry();

        // Window drag: tracked in screen pixels, because the window moves
        // under the pointer and egui's own positions are window-relative.
        self.suppress_click = false;
        let (pressed, released, down) =
            ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.primary_down()));
        if self.drag.is_some() && down {
            self.drag_motion();
        }
        if released {
            self.end_drag();
        }

        let full = ui.max_rect();
        let bg = ui.interact(full, Id::unique("overlay-background"), Sense::click());
        widgets::glass(ui.painter(), full, c::bg_top(), c::bg());
        let inner = Rect::from_min_max(full.min + vec2(14.0, 10.0), full.max - vec2(14.0, 10.0));
        let mut actions = Actions { drag_press: bg.is_pointer_button_down_on(), ..Default::default() };
        if bg.double_clicked() {
            actions.snap_nearest = true;
        }

        let mut body = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(egui::Align::Min)));
        body.spacing_mut().item_spacing = vec2(0.0, 0.0);
        self.header(&mut body, &mut actions);
        widgets::divider(&mut body, 8.0, 6.0);
        let in_settings = self.st.in_settings && self.settings.is_some();
        // Settings and the compact view fade in as they take over.
        let settings_t = ctx.animate_bool_with_time_and_easing(
            Id::unique("settings-fade"),
            in_settings,
            theme::secs(0.22),
            theme::ease_out,
        );
        if in_settings {
            body.multiply_opacity(settings_t.max(0.05));
            self.settings_view(&mut body, &mut actions);
        } else {
            body.multiply_opacity((1.0 - settings_t).max(0.05));
            let top = body.cursor().top();
            self.compact(&mut body, &mut actions, now);
            let used = body.cursor().top() - top;
            // header + divider above, frame insets around.
            let header_h = top - inner.top();
            let content = used + header_h + 22.0;
            self.chrome_h = content - self.rows_h;
            self.after_compact_frame(content);
        }

        if pressed && actions.drag_press && (!in_settings || self.drag.is_none()) {
            self.begin_drag();
        }
        self.apply_actions(&ctx, actions);
        self.secondary_windows(&ctx);
    }

    fn apply_actions(&mut self, ctx: &egui::Context, a: Actions) {
        let now = Instant::now();
        let click_ok = !self.suppress_click;
        if let Some(url) = a.open_url.filter(|_| click_ok) {
            self.svc.platform.open_url(&url);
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
        if a.diagnostics {
            self.open_diagnostics();
        }
        if a.reconfigure {
            self.reconfigure(ctx);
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
        let title_font = theme::display_cond(8.5);
        let gear_size = vec2(28.0, 26.0);
        let title = self.title_text(ui);
        let title_size = widgets::text_size(ui, &title, &title_font);
        let height = gear_size.y.max(title_size.y);
        let (row, header) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        if header.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if header.double_clicked() {
            a.snap_nearest = true;
        }
        let gear_rect = Rect::from_min_size(pos2(row.right() - gear_size.x + 4.0, row.top()), gear_size);
        let update = self.updates.can_open();
        let tip = if update { "Settings — an update is available" } else { "Settings" };
        let gear = IconButton {
            icon: if self.st.in_settings { Icon::Close } else { Icon::Settings },
            label: "Settings",
            color: c::fg_dim(),
            hover_color: c::fg_bright(),
            size: gear_size,
            active: None,
        };
        let gear_resp = gear.show_at(ui, gear_rect, Id::unique("gear")).on_hover_text(tip);
        if update && !self.st.in_settings {
            // The update notice: a small accent dot on the gear.
            let dot = gear_rect.right_top() + vec2(-8.0, 7.0);
            ui.painter().circle(dot, 3.0, c::accent(), Stroke::new(1.5, c::bg_top()));
        }
        if gear_resp.clicked() {
            a.settings = true;
        }
        let title_rect = Rect::from_min_size(pos2(row.left(), row.center().y - title_size.y / 2.0), title_size);
        let title_resp = ui.interact(title_rect, Id::unique("title"), Sense::click());
        let t = widgets::hover_t(ui, &title_resp);
        let color = theme::lerp(c::accent(), c::accent_hi(), t);
        // The "●" is drawn as a glowing dot; the name follows in its place,
        // letter-spaced when it fits that way (see `title_text`).
        let name = title.trim_start_matches("● ");
        let lead = widgets::text_size(ui, "● ", &title_font).x;
        let spaced = name.contains('\u{2009}');
        let name = name.replace('\u{2009}', "");
        let dot = pos2(title_rect.left() + 3.5, title_rect.center().y);
        let p = ui.painter();
        widgets::glow(p, Rect::from_center_size(dot, vec2(6.0, 6.0)), 6, theme::alpha(c::glow(), 0.8 + 0.4 * t), 14);
        p.circle_filled(dot, 3.5, color);
        let at = pos2(title_rect.left() + lead, title_rect.center().y);
        let spacing = if spaced { widgets::TRACKING } else { 0.0 };
        widgets::tracked(p, at, Align2::LEFT_CENTER, &name, &title_font, color, spacing);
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
        } else {
            if let Some(note) = self.st.empty_note {
                let rect = centered_text(ui, note, theme::regular(8.5), c::fg_dim(), 8.0);
                let resp = ui.interact(rect, Id::unique("empty-note"), Sense::click());
                widgets::describe(&resp, Role::Label, note);
                if resp.is_pointer_button_down_on() {
                    a.drag_press = true;
                }
            }
            let rows = self.st.rows.clone();
            let compact = jo_core::config::is_true(&self.config(), "compactRows");
            let (row_h, gap) = if compact { (ROW_H_COMPACT, 1.0) } else { (ROW_H, 2.0) };
            let list_h = rows.len() as f32 * (row_h + gap);
            let r = self.rect;
            let area = self.work_area_at(r.x + r.w / 2, r.y + r.h / 2);
            let cap = rows_cap((area.bottom - area.top) as f32 / self.ppp, self.chrome_h);
            let mut hovered = (false, None);
            let rows_top = ui.cursor().top();
            if list_h <= cap + 0.5 {
                self.rows_list(ui, &rows, (row_h, gap), a, now, &mut hovered);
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
                        self.rows_list(ui, &rows, (row_h, gap), a, now, &mut hovered);
                    });
                let view = out.inner_rect;
                let max = (out.content_size.y - view.height()).max(0.0);
                let (top, bottom) = (
                    out.state.clamped_offset().y.min(EDGE_FADE) / EDGE_FADE,
                    (max - out.state.clamped_offset().y).clamp(0.0, EDGE_FADE) / EDGE_FADE,
                );
                let full = ui.max_rect();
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
            let (alert_hovered, plain_hovered) = hovered;
            self.alert_hover(ui, alert_hovered);
            self.preview_hover(ui.ctx(), plain_hovered, now);
        }

        widgets::divider(ui, 6.0, 4.0);
        self.status_row(ui, a, now);
        widgets::divider(ui, 4.0, 4.0);
        self.footer(ui, a, now);
    }

    /// The queue rows: each staggers in when the overlay appears or the
    /// list changes, tints and indents on hover, and rolls its count when it
    /// changes (with a soft glow easing away).
    fn rows_list(
        &mut self,
        ui: &mut Ui,
        rows: &[RowView],
        (row_h, gap): (f32, f32),
        a: &mut Actions,
        now: Instant,
        hovered: &mut (bool, Option<(String, String)>),
    ) {
        let ctx = ui.ctx().clone();
        let width = ui.available_width();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        let key = (names.join("\u{1f}"), self.st.shows);
        let steps = rows.len().min(REVEAL_MAX_STEPS).saturating_sub(1) as f32;
        let total = REVEAL + REVEAL_STEP * steps;
        let (_, reveal) = theme::transition(&ctx, Id::unique("rows-reveal"), key, None, total, |t| t);
        let elapsed = reveal * total;
        let radius = CornerRadius::same(theme::R_BUTTON);
        let name_font = theme::regular(9.0);
        let count_font = theme::display(8.5);
        for (i, row) in rows.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
            ui.add_space(gap);
            let delay = REVEAL_STEP * i.min(REVEAL_MAX_STEPS) as f32;
            let shown = if reveal >= 1.0 { 1.0 } else { theme::ease_out_expo((elapsed - delay) / REVEAL) };
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let hover = widgets::hover_t(ui, &resp);
            let mut p = ui.painter().clone();
            p.set_opacity(shown);
            let slide = vec2(8.0 * (1.0 - shown), 0.0);
            let rect_s = rect.translate(slide);
            if hover > 0.0 {
                p.rect_filled(rect_s, radius, theme::alpha(c::hover(), hover));
            }
            // A changed count: a soft accent wash and glow easing away.
            let flash = self.st.flash_t(&row.name, now).map(|t| 1.0 - theme::ease_out(t));
            if let Some(k) = flash {
                p.rect_filled(rect_s, radius, theme::alpha(c::flash(), 0.55 * k));
            }
            let live_alert = row.is_alert && row.count > 0;
            if live_alert {
                // Tickets waiting: an accent bar that glows for a few
                // seconds when new ones arrive.
                let swell = self.st.pulse_t(&row.name, now).map_or(0.0, |t| theme::pulse(t, 2.0));
                let bar = Rect::from_min_size(
                    pos2(rect_s.left() + 1.0, rect_s.top() + 5.0),
                    vec2(3.0, rect_s.height() - 10.0),
                );
                if swell > 0.0 {
                    widgets::glow(&p, bar, 2, theme::alpha(c::glow(), swell * 1.6), 12);
                    p.rect_filled(rect_s, radius, theme::alpha(c::accent(), 0.10 * swell));
                }
                p.rect_filled(bar, CornerRadius::same(2), c::accent());
            }
            // The count chip: digits in fixed cells, rolling on a change.
            let count = count_text(row.count);
            let digits = widgets::text_size(ui, "0", &count_font).x * count.len() as f32;
            let chip_size = vec2((digits + 14.0).max(28.0), (row_h - 8.0).clamp(14.0, 19.0));
            let chip = Rect::from_min_size(
                pos2(rect_s.right() - 4.0 - chip_size.x, rect_s.center().y - chip_size.y / 2.0),
                chip_size,
            );
            let chip_r = CornerRadius::same(theme::R_CHIP);
            let (chip_fg, alert_chip) = match (row.is_alert, row.count > 0) {
                (true, true) => (c::white(), true),
                (false, true) => (c::fg_bright(), false),
                (_, false) => (c::fg_dim(), false),
            };
            if let Some(k) = flash {
                widgets::glow(&p, chip, theme::R_CHIP, theme::alpha(c::glow(), k * 1.8), 14);
            }
            if alert_chip {
                p.rect_filled(chip, chip_r, c::accent());
                let top = Rect::from_min_max(chip.left_top(), pos2(chip.right(), chip.center().y));
                p.rect_filled(
                    top.shrink2(vec2(2.0, 0.0)).translate(vec2(0.0, 1.0)),
                    CornerRadius::same(3),
                    theme::alpha(c::accent_hi(), 0.45),
                );
            } else {
                p.rect_filled(chip, chip_r, c::badge());
                p.rect_stroke(chip, chip_r, Stroke::new(1.0, theme::alpha(c::border_hi(), 0.5)), StrokeKind::Inside);
            }
            let (from, t) = theme::transition(
                &ctx,
                Id::unique(("row-count", &row.id)),
                row.count,
                None,
                0.45,
                theme::ease_out_expo,
            );
            widgets::rolling_figures(
                &p,
                chip,
                chip.center(),
                &count_text(from),
                &count,
                row.count > from,
                t,
                &count_font,
                chip_fg,
            );
            // The name: cut to the room the chip leaves, full name on hover.
            let name_x = rect_s.left() + 10.0 + 3.0 * hover;
            let room = (chip.left() - 8.0 - name_x).max(20.0);
            let label = widgets::elided(ui, &row.name, &name_font, room);
            let base = if row.is_alert { c::info() } else { c::fg() };
            let name_color = theme::lerp(base, c::fg_bright(), hover * 0.7);
            p.text(pos2(name_x, rect_s.center().y), Align2::LEFT_CENTER, &label, name_font.clone(), name_color);
            widgets::describe(&resp, Role::Button, &format!("{} {}", row.name, row.count));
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

    /// The one status line under the rows: the completed figure (opening
    /// the same JQL in Jira), the at-risk pill and the SLA ring gauge. The
    /// SLA parts appear only when the desk reports SLAs.
    fn status_row(&mut self, ui: &mut Ui, a: &mut Actions, now: Instant) {
        let ctx = ui.ctx().clone();
        let width = ui.available_width();
        let figure_font = theme::display(9.5);
        let label_font = theme::regular(8.5);
        let small = theme::display(7.5);
        let h = widgets::text_size(ui, "0", &figure_font).y.max(20.0) + 6.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
        let hover = widgets::hover_t(ui, &resp);
        let p = ui.painter().clone();
        if hover > 0.0 {
            p.rect_filled(rect, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::done_hover(), hover));
        }
        let cy = rect.center().y;
        let mut right = rect.right() - 6.0;
        // What fits, narrowest last: the "SLA" caption goes first, then the
        // pill's words (the warning triangle and figure stay).
        // As `widgets::figures` lays them out: digits in equal cells.
        let figure_w =
            |t: &str| {
                let digit = widgets::text_size(ui, "0", &figure_font).x;
                t.chars()
                    .map(|ch| {
                        if ch.is_ascii_digit() {
                            digit
                        } else {
                            widgets::text_size(ui, &ch.to_string(), &figure_font).x
                        }
                    })
                    .sum::<f32>()
            };
        let done_min = match &self.st.done {
            Some((n, _)) => 24.0 + figure_w(&count_text(*n)) + 5.0 + widgets::text_size(ui, "done", &label_font).x,
            None => 90.0,
        };
        let sla_pct = self.st.sla.as_ref().and(self.st.snap.sla_compliance);
        let sla_w = sla_pct.map_or(0.0, |pct| figure_w(&format!("{pct}%")) + 22.0);
        let caption_w = widgets::text_size(ui, "SLA", &small).x + 10.0;
        let risk_n = self.st.at_risk.as_ref().and(self.st.snap.at_risk.as_ref()).map(|r| count_text(r.count));
        let risk_full = risk_n.as_ref().map(|n| format!("{n} at risk"));
        let pill_w = |t: &str| widgets::text_size(ui, t, &small).x + 26.0;
        let room = rect.width() - 6.0 - done_min;
        let mut caption = sla_pct.is_some();
        let mut long_pill = true;
        let need = |caption: bool, long: bool| {
            let pill = match (&risk_n, &risk_full) {
                (Some(n), Some(full)) => pill_w(if long { full } else { n }) + 8.0,
                _ => 0.0,
            };
            sla_w + if caption { caption_w } else { 0.0 } + pill
        };
        if need(caption, long_pill) > room {
            caption = false;
        }
        if need(caption, long_pill) > room {
            long_pill = false;
        }
        // SLA: a ring filling to the percentage (swept in), coloured by threshold.
        if let (Some((_, tone)), Some(pct)) = (&self.st.sla, sla_pct) {
            let colour = tone_color(*tone);
            let pct_text = format!("{pct}%");
            let drawn = widgets::figures(&p, pos2(right, cy), Align2::RIGHT_CENTER, &pct_text, &figure_font, colour);
            let (from, t) = theme::transition(&ctx, Id::unique("sla-ring"), pct, Some(0), 0.9, theme::ease_out_expo);
            let shown = from as f32 + (pct - from) as f32 * t;
            let centre = pos2(drawn.left() - 10.0, cy);
            widgets::ring(&p, centre, 6.0, 2.2, shown / 100.0, colour, theme::alpha(colour, 0.18));
            right = centre.x - 10.0;
            if caption {
                let sla = p.text(pos2(right, cy), Align2::RIGHT_CENTER, "SLA", small.clone(), c::fg_dim());
                right = sla.left();
            }
            right -= 8.0;
        }
        // At risk: a warm pill, glowing once when it first appears.
        let mut risk_rect = None;
        if let (Some(risk), Some(n), Some(full)) = (&self.st.at_risk, &risk_n, &risk_full) {
            let text = if long_pill { full.clone() } else { n.clone() };
            let pill = Rect::from_min_max(pos2(right - pill_w(&text), cy - 9.0), pos2(right, cy + 9.0));
            right = pill.left() - 8.0;
            risk_rect = Some((pill, risk.clone(), text));
        }
        // Completed: the figure, then "completed today" if it fits, else "done".
        if let Some((n, day)) = self.st.done.clone() {
            let figure = count_text(n);
            widgets::paint_check(&p, pos2(rect.left() + 12.0, cy), 13.0, theme::lerp(c::fg_dim(), c::ok(), hover));
            let fig = widgets::figures(
                &p,
                pos2(rect.left() + 24.0, cy),
                Align2::LEFT_CENTER,
                &figure,
                &figure_font,
                c::fg_bright(),
            );
            let long = if day == "today" { "completed today".to_owned() } else { format!("completed {day}") };
            let short = if day == "today" { "done".to_owned() } else { format!("done {day}") };
            let x = fig.right() + 5.0;
            let label = if x + widgets::text_size(ui, &long, &label_font).x <= right { long } else { short };
            let label = widgets::elided(ui, &label, &label_font, (right - x).max(10.0));
            p.text(pos2(x, cy + 0.5), Align2::LEFT_CENTER, &label, label_font.clone(), c::fg_dim());
        } else {
            p.text(
                pos2(rect.left() + 8.0, cy),
                Align2::LEFT_CENTER,
                "Completed today —",
                label_font.clone(),
                c::fg_dim(),
            );
        }
        widgets::describe(&resp, Role::Button, &self.st.done_text);
        let trend = self.st.snap.sla_trend.as_ref().filter(|_| self.st.sla.is_some()).map(|t| (t.five, t.twenty));
        let resp = resp.on_hover_ui(|ui| {
            widgets::label(ui, "Open completed tickets in Jira", theme::regular(8.5), c::fg());
            if let Some((five, twenty)) = trend {
                ui.add_space(4.0);
                widgets::label(ui, "SLA over the last working days", theme::regular(7.5), c::fg_dim());
                let tone = |pct: u8| tone_color(crate::state::sla_tone(i64::from(pct)));
                widgets::trend_bars(
                    ui,
                    &[
                        ("5 days", five.map(|v| v.clamp(0, 100) as u8)),
                        ("20 days", twenty.map(|v| v.clamp(0, 100) as u8)),
                    ],
                    tone,
                );
            }
        });
        if resp.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if resp.clicked() {
            a.open_completed = true;
        }
        if let Some((pill, risk, text)) = risk_rect {
            // Drawn after the row so it sits on top and takes the click.
            let risk_resp = ui.interact(pill, Id::unique("at-risk"), Sense::click());
            let hover = widgets::hover_t(ui, &risk_resp);
            let swell = self.st.risk_pulse_t(now).map_or(0.0, |t| theme::pulse(t, 2.0));
            let p = ui.painter();
            let radius = CornerRadius::same(9);
            if swell > 0.0 {
                widgets::glow(p, pill, 9, theme::alpha(c::warn(), 0.35 * swell), 14);
            }
            p.rect_filled(pill, radius, theme::alpha(c::warn(), 0.12 + 0.10 * hover));
            p.rect_stroke(
                pill,
                radius,
                Stroke::new(1.0, theme::alpha(c::warn(), 0.45 + 0.3 * hover)),
                StrokeKind::Inside,
            );
            let colour = theme::lerp(c::warn(), c::fg_bright(), hover * 0.5);
            widgets::paint_warning(p, pos2(pill.left() + 11.0, pill.center().y), 11.0, colour);
            p.text(pos2(pill.left() + 20.0, pill.center().y), Align2::LEFT_CENTER, &text, small.clone(), colour);
            widgets::describe(&risk_resp, Role::Button, &risk);
            let risk_resp = risk_resp.on_hover_text("Open the tickets whose SLA is about to breach in Jira");
            if risk_resp.is_pointer_button_down_on() {
                a.drag_press = true;
            }
            if risk_resp.clicked() {
                a.open_at_risk = true;
            }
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
                    if let Some((x, y, w, h)) = self.popup_hwnd.and_then(platform::window_rect) {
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
        self.preview_hwnd = None;
        self.preview_since = None;
    }

    fn footer(&mut self, ui: &mut Ui, a: &mut Actions, now: Instant) {
        let width = ui.available_width();
        let snoozed = self.now_snoozed();
        let buttons = [
            (Icon::Refresh, "Refresh now", c::fg_bright()),
            (Icon::Snooze, "Snooze alerts", c::fg_bright()),
            (Icon::Hide, "Hide until new tickets arrive", c::fg_bright()),
            (Icon::Close, "Quit", c::alert()),
        ];
        let size = vec2(28.0, 28.0);
        let (row, _) = ui.allocate_exact_size(vec2(width, size.y), Sense::hover());
        let mut x = row.left() - 4.0;
        for (icon, tip, hover) in buttons {
            let rect = Rect::from_min_size(pos2(x, row.center().y - size.y / 2.0), size);
            x += size.x + 2.0;
            let active = icon == Icon::Snooze && snoozed;
            let button = IconButton {
                icon,
                label: tip,
                color: if active { c::warn() } else { c::fg_dim() },
                hover_color: hover,
                size,
                active: active.then(|| theme::alpha(c::warn(), 0.16)),
            };
            let tip = if active { "Snoozed — click to resume alerts" } else { tip };
            let resp = button.show_at(ui, rect, Id::unique(("footer", icon_key(icon)))).on_hover_text(tip);
            if icon == Icon::Snooze {
                self.snooze_anchor = rect;
            }
            if resp.clicked() {
                match icon {
                    Icon::Refresh => a.refresh = true,
                    Icon::Snooze => a.snooze = true,
                    Icon::Hide => a.hide = true,
                    Icon::Close => a.quit = true,
                    Icon::Settings => {}
                }
            }
        }
        // The status gets the space the buttons leave, cut to fit (a long
        // "Alert queue not found: …" ran under the buttons). "● Live" draws
        // its dot as a shape that pulses once after a fresh poll.
        let (text, tone) = &self.st.status;
        let colour = tone_color(*tone);
        let status_font = theme::regular(7.5);
        let (dot, body) = match text.strip_prefix("● ") {
            Some(rest) => (true, rest),
            None => (false, text.as_str()),
        };
        let dot_w = if dot { 11.0 } else { 0.0 };
        let avail = (row.right() - x - 6.0 - dot_w).max(0.0);
        let shown = widgets::elided(ui, body, &status_font, avail);
        let drawn =
            ui.painter().text(pos2(row.right(), row.center().y), Align2::RIGHT_CENTER, &shown, status_font, colour);
        let mut status = drawn;
        if dot {
            let centre = pos2(drawn.left() - 6.0, row.center().y);
            if let Some(t) = self.st.live_pulse_t(now) {
                let e = theme::ease_out(t);
                ui.painter().circle_stroke(
                    centre,
                    3.0 + 6.0 * e,
                    Stroke::new(1.5, theme::alpha(colour, 0.6 * (1.0 - e))),
                );
            }
            ui.painter().circle_filled(centre, 3.0, colour);
            status = status.union(Rect::from_center_size(centre, vec2(6.0, 6.0)));
        }
        let resp = ui.interact(status, Id::unique("status-line"), Sense::hover());
        widgets::describe(&resp, Role::Label, text);
        if shown != body {
            resp.on_hover_text(text.as_str());
        }
    }

    fn settings_view(&mut self, ui: &mut Ui, a: &mut Actions) {
        let footer_h = 40.0;
        let avail = ui.available_height();
        let can_open = self.updates.can_open();
        let update_status = self.updates.status.clone();
        let hotkey_problem = self.hotkey.as_ref().and_then(|h| h.status().problem());
        let Some(panel) = self.settings.as_mut() else { return };
        egui::ScrollArea::vertical()
            .id_salt("settings-scroll")
            .max_height((avail - footer_h).max(40.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                // Clear of the (floating) scroll bar.
                ui.set_max_width(ui.available_width() - 10.0);
                let f = &mut panel.form;
                let dim8 = |ui: &mut Ui, text: &str| widgets::label(ui, text, theme::regular(8.0), c::fg_dim());
                let fg8 = |ui: &mut Ui, text: &str| widgets::label(ui, text, theme::regular(8.0), c::fg());

                widgets::section(ui, "Stats refresh interval");
                dim8(ui, "Queue counts update live every 5 s.  This controls how often\nSLA % and Completed Today refresh (heavier queries).");
                ui.horizontal(|ui| {
                    for (secs, label) in REFRESH_CHOICES {
                        widgets::radio_value(ui, &mut f.refresh, secs, label);
                    }
                });

                widgets::section(ui, "Alerts");
                ui.add(Check::new(&mut f.notifications, "Desktop notification"));
                ui.add(Check::new(&mut f.sound, "Sound alert"));
                fg8(ui, "Show / hide hotkey:");
                ui.horizontal(|ui| {
                    let mut choices: Vec<String> = hotkey::CHOICES.iter().map(|c| (*c).to_owned()).collect();
                    if !choices.contains(&f.hotkey) {
                        choices.insert(0, f.hotkey.clone());
                    }
                    egui::ComboBox::from_id_salt("hotkey-choice").selected_text(f.hotkey.clone()).show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut f.hotkey, choice.clone(), choice);
                        }
                    });
                });
                if let Some(problem) = &hotkey_problem {
                    widgets::label(ui, problem, theme::regular(8.0), c::warn());
                }

                widgets::section(ui, "Appearance");
                egui::Grid::new("appearance").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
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

                widgets::section(ui, "Queue filtering");
                fg8(ui, "Hide queues whose name contains:");
                ui.add(egui::TextEdit::singleline(&mut f.skip_keywords).desired_width(f32::INFINITY));
                fg8(ui, "Hide queues with more than N tickets (0 = no limit):");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut f.max_queue).desired_width(80.0));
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
                ui.add_enabled(f.sla_enabled, egui::TextEdit::singleline(&mut f.sla_field).desired_width(f32::INFINITY));
                dim8(ui, "Plenty of teams have SLAs and don't track them.\nTurn this off and the overlay stops asking Jira about them entirely.");
                fg8(ui, "Extra JQL filter (e.g. \"assignee is not EMPTY\"):");
                ui.add(egui::TextEdit::singleline(&mut f.completed_filter).desired_width(f32::INFINITY));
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
                ui.add(Check::new(&mut f.check_updates, "Check for application updates"));
                dim8(ui, "Updates notify only. Installation requires user/IT approval.");
                dim8(ui, &update_status);
                if ui.button("Check for updates").clicked() {
                    a.check_updates = true;
                }
                if ui.add_enabled(can_open, egui::Button::new("Open update download")).clicked() {
                    a.open_download = true;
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
fn accuracy_table(ui: &mut Ui, view: &crate::learner::AccuracyView) {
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

/// A stable id per footer icon.
fn icon_key(icon: Icon) -> &'static str {
    match icon {
        Icon::Refresh => "refresh",
        Icon::Snooze => "snooze",
        Icon::Hide => "hide",
        Icon::Close => "quit",
        Icon::Settings => "settings",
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
        assert_eq!(rows_cap(200.0, 400.0), ROW_H * 3.0, "never fewer than three rows");
    }
}
