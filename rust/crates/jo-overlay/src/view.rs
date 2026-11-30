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
use crate::state::{self, Tone};
use crate::theme::{self, Icon, c};
use crate::util;
use crate::widgets::{self, Check, Clickable};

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
        ui.painter().rect_filled(full, CornerRadius::ZERO, c::bg());
        ui.painter().rect_stroke(full, CornerRadius::ZERO, Stroke::new(1.0, c::border()), StrokeKind::Inside);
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
        if in_settings {
            self.settings_view(&mut body, &mut actions);
        } else {
            let top = body.cursor().top();
            self.compact(&mut body, &mut actions, now);
            let used = body.cursor().top() - top;
            // header + divider above, frame insets around.
            let header_h = top - inner.top();
            self.after_compact_frame(used + header_h + 22.0);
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
        let title_font = theme::bold(8.0);
        let gear_font = if self.has_icon_font { theme::icon_font(10.5) } else { theme::regular(11.0) };
        let icon = if self.st.in_settings { Icon::Close } else { Icon::Settings };
        let gear = Clickable {
            text: icon.glyph(self.has_icon_font),
            font: gear_font,
            color: c::fg_dim(),
            hover_color: c::fg_bright(),
            bg: None,
            hover_bg: Some(c::chip()),
            pad: vec2(6.0, 4.0),
            label: Some("Settings"),
            min_size: vec2(28.0, 26.0),
        };
        let gear_size = gear.size(ui);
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
        let gear_resp = gear.show_at(ui, gear_rect, Id::unique("gear")).on_hover_text("Settings");
        if gear_resp.clicked() {
            a.settings = true;
        }
        let title_rect = Rect::from_min_size(pos2(row.left(), row.center().y - title_size.y / 2.0), title_size);
        let title_resp = ui.interact(title_rect, Id::unique("title"), Sense::click());
        let t = widgets::hover_t(ui, &title_resp);
        let color = theme::lerp(c::accent(), c::accent_hi(), t);
        ui.painter().text(title_rect.left_center(), Align2::LEFT_CENTER, &title, title_font, color);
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
        let cfg = self.config();
        let overlay_width = util::overlay_width(&cfg);
        if let Some(err) = self.st.body_error.clone() {
            // The rows are gone: so are their popups (a preview left open
            // here never closed, as nothing was hovered any more).
            self.close_preview();
            self.st.tooltip_open = false;
            let font = theme::regular(8.0);
            let shown = widgets::elided(ui, &err, &font, width);
            let rect = centered_text(ui, &shown, font, c::alert(), 4.0);
            let resp = ui.interact(rect, Id::unique("error-label"), Sense::click());
            widgets::describe(&resp, Role::Label, &err);
            if resp.is_pointer_button_down_on() {
                a.drag_press = true;
            }
        } else {
            if let Some(note) = self.st.empty_note {
                let rect = centered_text(ui, note, theme::regular(8.0), c::fg_dim(), 6.0);
                let resp = ui.interact(rect, Id::unique("empty-note"), Sense::click());
                widgets::describe(&resp, Role::Label, note);
                if resp.is_pointer_button_down_on() {
                    a.drag_press = true;
                }
            }
            let mut alert_hovered = false;
            let mut plain_hovered: Option<(String, String)> = None;
            let rows = self.st.rows.clone();
            let radius = CornerRadius::same(theme::R_BUTTON);
            for row in &rows {
                let name_font = theme::regular(9.0);
                let chip_font = theme::bold(8.0);
                let label = state::row_label(&row.name, overlay_width);
                let text_h = widgets::text_size(ui, &label, &name_font).y;
                let (rect, resp) = ui.allocate_exact_size(vec2(width, text_h + 8.0), Sense::click());
                ui.add_space(2.0);
                let hovered = resp.hovered();
                let hover = widgets::hover_t(ui, &resp);
                let p = ui.painter();
                if hover > 0.0 {
                    p.rect_filled(rect, radius, theme::alpha(c::hover(), hover));
                }
                // A changed count: a soft accent wash easing away.
                let flash = self.st.flash_t(&row.name, now).map(|t| 1.0 - theme::ease_out(t));
                if let Some(k) = flash {
                    p.rect_filled(rect, radius, theme::alpha(c::flash(), k));
                }
                let live_alert = row.is_alert && row.count > 0;
                if live_alert {
                    // Tickets waiting: an accent bar, pulsing for a few
                    // seconds when new ones arrive.
                    let swell = self.st.pulse_t(&row.name, now).map_or(0.0, |t| theme::pulse(t, 3.0));
                    if swell > 0.0 {
                        p.rect_filled(rect, radius, theme::alpha(c::accent(), 0.16 * swell));
                    }
                    let bar = Rect::from_min_size(
                        pos2(rect.left() + 1.0, rect.top() + 4.0),
                        vec2(3.0 + 1.5 * swell, rect.height() - 8.0),
                    );
                    p.rect_filled(bar, CornerRadius::same(2), c::accent());
                }
                let base = if row.is_alert { c::info() } else { c::fg() };
                let name_color = theme::lerp(base, c::fg_bright(), hover * 0.6);
                p.text(pos2(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, &label, name_font, name_color);
                let (chip_fg, chip_bg) = match (row.is_alert, row.count > 0) {
                    (true, true) => (c::white(), c::accent()),
                    (false, true) => (c::fg_bright(), c::badge()),
                    (_, false) => (c::fg_dim(), c::badge()),
                };
                let count = row.count.to_string();
                let chip_size = (widgets::text_size(ui, &count, &chip_font) + vec2(14.0, 4.0)).max(vec2(26.0, 0.0));
                let chip = Rect::from_min_size(
                    pos2(rect.right() - 4.0 - chip_size.x, rect.center().y - chip_size.y / 2.0),
                    chip_size,
                );
                p.rect_filled(chip, CornerRadius::same(theme::R_CHIP), chip_bg);
                if let Some(k) = flash {
                    let ring = Stroke::new(1.5, theme::alpha(c::accent_hi(), k));
                    p.rect_stroke(chip, CornerRadius::same(theme::R_CHIP), ring, StrokeKind::Outside);
                }
                p.text(chip.center(), Align2::CENTER_CENTER, &count, chip_font, chip_fg);
                widgets::describe(&resp, Role::Button, &format!("{} {count}", row.name));
                if resp.is_pointer_button_down_on() {
                    a.drag_press = true;
                }
                if resp.clicked() {
                    a.open_url = Some(self.row_url(&row.id));
                }
                if row.is_alert && hovered {
                    alert_hovered = true;
                } else if hovered {
                    plain_hovered = Some((row.id.clone(), row.name.clone()));
                }
            }
            self.alert_hover(ui, alert_hovered);
            self.preview_hover(ui.ctx(), plain_hovered, now);
        }

        widgets::divider(ui, 6.0, 4.0);
        // Completed today / SLA, opening the same JQL in Jira.
        let done_font = theme::regular(9.0);
        let sla_font = theme::bold(8.0);
        let done_h = widgets::text_size(ui, &self.st.done_text, &done_font).y + 8.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, done_h), Sense::click());
        let hover = widgets::hover_t(ui, &resp);
        if hover > 0.0 {
            ui.painter().rect_filled(rect, CornerRadius::same(theme::R_BUTTON), theme::alpha(c::done_hover(), hover));
        }
        let mut right = rect.right() - 6.0;
        if let Some((text, tone)) = &self.st.sla {
            let drawn = ui.painter().text(
                pos2(right, rect.center().y),
                Align2::RIGHT_CENTER,
                text,
                sla_font.clone(),
                tone_color(*tone),
            );
            right = drawn.left() - 10.0;
        }
        let mut risk_rect = None;
        if let Some(risk) = &self.st.at_risk {
            let size = widgets::text_size(ui, risk, &sla_font);
            let r = Rect::from_min_size(pos2(right - size.x, rect.center().y - size.y / 2.0), size);
            right = r.left() - 10.0;
            risk_rect = Some((r, risk.clone()));
        }
        // The long label when it fits beside everything else, else the short one.
        let full_w = widgets::text_size(ui, &self.st.done_text, &done_font).x;
        let done = if rect.left() + 6.0 + full_w <= right { &self.st.done_text } else { &self.st.done_short };
        ui.painter().text(pos2(rect.left() + 6.0, rect.center().y), Align2::LEFT_CENTER, done, done_font, c::ok());
        widgets::describe(&resp, Role::Button, &self.st.done_text);
        let tip = match &self.st.sla_trend {
            Some(trend) => format!("Open completed tickets in Jira\nSLA over the last working days: {trend}"),
            None => "Open completed tickets in Jira".to_owned(),
        };
        let resp = resp.on_hover_text(tip);
        if resp.is_pointer_button_down_on() {
            a.drag_press = true;
        }
        if resp.clicked() {
            a.open_completed = true;
        }
        if let Some((r, risk)) = risk_rect {
            // Drawn after the row so it sits on top and takes the click.
            let risk_resp = ui.interact(r.expand(3.0), Id::unique("at-risk"), Sense::click());
            let hover = widgets::hover_t(ui, &risk_resp);
            let pill = r.expand2(vec2(5.0, 2.0));
            // A gentle attention pulse only when the label first appears.
            let swell = self.st.risk_pulse_t(now).map_or(0.0, |t| theme::pulse(t, 2.0));
            let wash = (0.22 * swell).max(0.16 * hover);
            if wash > 0.0 {
                ui.painter().rect_filled(pill, CornerRadius::same(theme::R_CHIP), theme::alpha(c::warn(), wash));
            }
            let colour = theme::lerp(c::warn(), c::fg_bright(), hover * 0.7);
            ui.painter().text(r.left_center(), Align2::LEFT_CENTER, &risk, sla_font, colour);
            widgets::describe(&risk_resp, Role::Button, &risk);
            let risk_resp = risk_resp.on_hover_text("Open the tickets whose SLA is about to breach in Jira");
            if risk_resp.is_pointer_button_down_on() {
                a.drag_press = true;
            }
            if risk_resp.clicked() {
                a.open_at_risk = true;
            }
        }
        widgets::divider(ui, 4.0, 4.0);
        self.footer(ui, a);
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

    fn footer(&mut self, ui: &mut Ui, a: &mut Actions) {
        let width = ui.available_width();
        let font = if self.has_icon_font { theme::icon_font(10.5) } else { theme::regular(11.0) };
        let snoozed = self.now_snoozed();
        let buttons = [
            (Icon::Refresh, "Refresh now", c::fg_dim(), c::fg_bright()),
            (Icon::Snooze, "Snooze alerts", if snoozed { c::warn() } else { c::fg_dim() }, c::fg_bright()),
            (Icon::Hide, "Hide until new tickets arrive", c::fg_dim(), c::fg_bright()),
            (Icon::Close, "Quit", c::fg_dim(), c::alert()),
        ];
        let button = |icon: Icon, tip: &'static str, color, hover| Clickable {
            text: icon.glyph(self.has_icon_font),
            font: font.clone(),
            color,
            hover_color: hover,
            bg: None,
            hover_bg: Some(c::chip()),
            pad: vec2(6.0, 4.0),
            label: Some(tip),
            min_size: vec2(28.0, 28.0),
        };
        let sizes: Vec<Vec2> = buttons.iter().map(|(icon, tip, c, h)| button(*icon, tip, *c, *h).size(ui)).collect();
        let height = sizes.iter().map(|s| s.y).fold(0.0, f32::max);
        let (row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let mut x = row.left() - 4.0;
        for ((icon, tip, color, hover), size) in buttons.into_iter().zip(sizes) {
            let rect = Rect::from_min_size(pos2(x, row.center().y - size.y / 2.0), size);
            x += size.x + 2.0;
            let resp =
                button(icon, tip, color, hover).show_at(ui, rect, Id::unique(("footer", tip))).on_hover_text(tip);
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
        // "Alert queue not found: …" ran under the buttons).
        let (text, tone) = &self.st.status;
        let status_font = theme::regular(7.5);
        let avail = (row.right() - x - 6.0).max(0.0);
        let shown = widgets::elided(ui, text, &status_font, avail);
        let status = ui.painter().text(
            pos2(row.right(), row.center().y),
            Align2::RIGHT_CENTER,
            &shown,
            status_font,
            tone_color(*tone),
        );
        let resp = ui.interact(status, Id::unique("status-line"), Sense::hover());
        widgets::describe(&resp, Role::Label, text);
        if shown != *text {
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

/// A centred one-line label; returns its rect.
fn centered_text(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32, pad_y: f32) -> Rect {
    let size = widgets::text_size(ui, text, &font);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), size.y + pad_y * 2.0), Sense::hover());
    ui.painter().text(row.center(), Align2::CENTER_CENTER, text, font, color);
    Rect::from_center_size(row.center(), size)
}
