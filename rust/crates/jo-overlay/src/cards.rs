//! The notification cards on screen: one borderless, topmost window per
//! card that never takes the focus, stacked beside the overlay on its
//! monitor (newest nearest the overlay), plus a "+N more" card. Each fades
//! and slides in and out; the stack's timers stand still while the pointer
//! is over it (see `notify` for the model).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder,
    ViewportId, pos2, vec2,
};

use crate::app::OverlayApp;
use crate::motion::{Drive, Motion};
use crate::notify::{self, Card, CardStack, Kind, Notice, Target, Tone};
use crate::placement;
use crate::platform::{self, WorkArea};
use crate::profile::{self, Physics, token};
use crate::theme::{self, Icon, c};
use crate::widgets;

/// A card's width and its rows (points).
pub const CARD_W: f32 = 300.0;
const PAD_X: f32 = 12.0;
const PAD_TOP: f32 = 9.0;
const HEAD_H: f32 = 16.0;
const TITLE_H: f32 = 19.0;
const LINE_H: f32 = 16.0;
const PAD_BOTTOM: f32 = 9.0;
/// The "+N more" card's height.
pub const MORE_H: f32 = 28.0;
/// Space between cards, and between the stack and the overlay.
pub const GAP: f32 = 8.0;

/// A card's height for its body lines.
pub fn card_height(lines: usize) -> f32 {
    PAD_TOP + HEAD_H + 3.0 + TITLE_H + lines.min(notify::MAX_LINES) as f32 * LINE_H + PAD_BOTTOM
}

/// Where the stack goes: beside the overlay (`anchor`, physical pixels) on
/// its monitor's work area, lined up with the overlay's outer edge (the one
/// nearer the screen's side), growing away from the screen edge the overlay
/// sits nearer. `beside`: leave the overlay itself
/// clear (it is showing); otherwise the stack starts where it would be.
/// Returns each card's rectangle (physical pixels), nearest first.
pub fn stack_rects(
    anchor: placement::Rect,
    beside: bool,
    heights: &[f32],
    ppp: f32,
    area: WorkArea,
) -> Vec<placement::Rect> {
    let px = |v: f32| (v * ppp).round() as i32;
    let w = px(CARD_W);
    let on_right = anchor.x + anchor.w / 2 >= (area.left + area.right) / 2;
    let x = if on_right { anchor.x + anchor.w - w } else { anchor.x };
    let x = x.clamp(area.left, (area.right - w).max(area.left));
    let middle = (area.top + area.bottom) / 2;
    let upward = anchor.y + anchor.h / 2 >= middle;
    let gap = px(GAP);
    let mut out = Vec::with_capacity(heights.len());
    if upward {
        let mut bottom = if beside { anchor.y - gap } else { anchor.y + anchor.h };
        for h in heights {
            let h = px(*h);
            out.push(placement::Rect { x, y: (bottom - h).max(area.top), w, h });
            bottom -= h + gap;
        }
    } else {
        let mut top = if beside { anchor.y + anchor.h + gap } else { anchor.y };
        for h in heights {
            let h = px(*h);
            out.push(placement::Rect { x, y: top.min(area.bottom - h), w, h });
            top += h + gap;
        }
    }
    out
}

/// What a card shows, and what happened to it. Shared with the card's own
/// frames: once it has settled it draws by itself (see [`SETTLED`]).
#[derive(Debug)]
struct Face {
    notice: Notice,
    icon: egui::TextureId,
    now: chrono::DateTime<chrono::Utc>,
    /// Everything else its picture depends on: when it changes, the card
    /// needs a new one.
    look: (String, c::Palette),
    paints: u64,
    clicked: bool,
    closed: bool,
    pointer_in: bool,
}

/// A card is drawn along with the overlay until it has been painted this
/// often. A window that draws by itself cannot paint before Windows shows
/// it, so it would first appear blank. After that it moves and fades without
/// being redrawn: every card used to be redrawn in each frame, although
/// only its place and opacity changed.
const SETTLED: u64 = 2;

type SharedFace = Arc<Mutex<Face>>;

fn face(shared: &SharedFace) -> MutexGuard<'_, Face> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Draw the card `shared` in its window.
fn draw_card(ui: &mut Ui, id: u64, shared: &SharedFace) {
    let mut face = face(shared);
    let face = &mut *face;
    face.paints += 1;
    let mut act = (false, false);
    face.pointer_in = card_frame(ui, kind_colour(face.notice.kind), |ui| {
        card_contents(ui, id, &face.notice, face.icon, face.now, &mut act);
    });
    if act.0 || act.1 {
        face.clicked |= act.0;
        face.closed |= act.1;
        // The overlay acts on it, and may not be drawing.
        ui.ctx().request_repaint_of(ViewportId::ROOT);
    }
}

/// One card window's state.
#[derive(Debug)]
struct CardWin {
    /// (The "+N more" card has none: it is always drawn with the overlay.)
    face: Option<SharedFace>,
    hwnd: Option<isize>,
    /// Where it is drawn (physical pixels, on a spring to its slot).
    y: Motion<f32>,
    /// The slot it is heading for, or about to (cards further along the
    /// stack set off slightly later), and when.
    slot: (f32, f64),
    alpha: f32,
}

impl CardWin {
    fn new(y: i32) -> Self {
        Self { face: None, hwnd: None, y: Motion::new(y as f32, 0.4), slot: (y as f32, 0.0), alpha: -1.0 }
    }

    /// Head for `to`, setting off `delay` seconds from `now`.
    fn head_for(&mut self, to: i32, delay: f32, now: f64) {
        let to = to as f32;
        let drive = Physics::Stack.drive();
        if self.slot.0 != to {
            self.slot = (to, if drive == Drive::Cut { now } else { now + f64::from(delay) });
        }
        if now >= self.slot.1 || drive == Drive::Cut {
            self.y.go(to, drive, now);
        }
    }

    fn moving(&self, now: f64) -> bool {
        self.y.moving(now) || self.y.target() != self.slot.0
    }
}

/// The cards and their windows.
#[derive(Default)]
pub struct CardsUi {
    pub stack: CardStack,
    wins: HashMap<u64, CardWin>,
    more: Option<CardWin>,
    /// Card rectangles last frame (pointer pause), physical pixels.
    rects: Vec<placement::Rect>,
    /// The pointer was over a card window last frame (headless check).
    pointer_in: bool,
    /// When the first card was drawn: the windows' clock starts here.
    started: Option<Instant>,
    /// Clicks and closes from the last frame, applied after drawing.
    clicked: Option<u64>,
    closed: Option<u64>,
    more_clicked: bool,
    icon: Option<(egui::TextureHandle, u32)>,
    /// Tests: cards draw by themselves once painted, window or not.
    #[cfg(test)]
    pub windowless: bool,
}

impl CardsUi {
    fn has_window(&self, win: &CardWin) -> bool {
        #[cfg(test)]
        if self.windowless {
            return true;
        }
        win.hwnd.is_some()
    }

    /// How often each card on screen has been drawn (diagnostics).
    pub fn paints(&self) -> Vec<(u64, u64)> {
        let mut all: Vec<(u64, u64)> =
            self.wins.iter().filter_map(|(id, w)| w.face.as_ref().map(|f| (*id, face(f).paints))).collect();
        all.sort_unstable();
        all
    }

    /// Seconds on the windows' clock.
    fn time(&self, now: Instant) -> f64 {
        self.started.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64())
    }

    fn moving(&self, now: Instant) -> bool {
        let t = self.time(now);
        self.wins.values().chain(&self.more).any(|w| w.moving(t))
    }

    /// A card window exists for every card shown (none needs creating).
    pub fn all_created(&self) -> bool {
        let more = self.stack.more() == 0 || self.more.as_ref().is_some_and(|m| m.hwnd.is_some());
        more && self.stack.visible().iter().all(|c| self.wins.get(&c.id).is_some_and(|w| w.hwnd.is_some()))
    }
}

/// The kind's colour: the slim bar down the card's left edge.
fn kind_colour(kind: Kind) -> Color32 {
    match kind {
        Kind::NewTicket | Kind::CatchUp | Kind::Assigned => c::accent(),
        Kind::AtRisk | Kind::MineAtRisk => c::warn(),
        Kind::Reply | Kind::Mention => c::info(),
        Kind::Update | Kind::Setup => c::ok(),
    }
}

fn tone_colour(tone: Tone) -> Color32 {
    match tone {
        Tone::Plain => c::fg(),
        Tone::Dim => c::fg_dim(),
        Tone::Ok => c::ok(),
        Tone::Warn => c::warn(),
    }
}

/// The app icon as a texture `px` pixels square (re-rendered per scale).
pub fn icon_texture(ctx: &egui::Context, slot: &mut Option<(egui::TextureHandle, u32)>, px: u32) -> egui::TextureId {
    if slot.as_ref().is_none_or(|(_, s)| *s != px) {
        let image = egui::ColorImage::from_rgba_unmultiplied([px as usize; 2], &crate::app_icon::rgba(px));
        *slot = Some((ctx.load_texture("app-icon", image, egui::TextureOptions::LINEAR), px));
    }
    slot.as_ref().map(|(t, _)| t.id()).unwrap_or_default()
}

impl OverlayApp<'_> {
    /// Show a notification card (unless Windows asks for quiet).
    pub fn raise(&mut self, notice: Notice) -> bool {
        if self.svc.platform.do_not_disturb() {
            return false;
        }
        self.cards.stack.push(notice).is_some()
    }

    /// Per frame, shown or hidden: collect new cards, run the timers.
    /// Returns when the cards next need a frame.
    pub fn cards_logic(&mut self, now: Instant) -> Option<Instant> {
        for notice in std::mem::take(&mut self.st.notices) {
            self.raise(notice);
        }
        let hovered = self.cards_hovered();
        self.cards.stack.tick(now, hovered);
        if self.cards.stack.is_empty() {
            self.cards.wins.clear();
            self.cards.more = None;
            self.cards.rects.clear();
            return None;
        }
        if self.cards.stack.animating(now) || self.cards.moving(now) {
            return Some(now);
        }
        // Relative times ("1m ago") move on once a minute while one shows.
        let minute = now + Duration::from_secs(60);
        [self.cards.stack.next_deadline(now), Some(minute)].into_iter().flatten().min()
    }

    /// The pointer is over the stack (the real cursor against the card
    /// windows, or egui's hover in a headless test).
    fn cards_hovered(&self) -> bool {
        if self.cards.rects.is_empty() {
            return false;
        }
        match (self.hwnd, platform::cursor_pos()) {
            (Some(_), Some(cursor)) => placement::near_any(cursor, &self.cards.rects, (GAP * self.ppp / 2.0) as i32),
            _ => self.cards.pointer_in,
        }
    }

    /// Act on a card click.
    pub fn card_target(&mut self, target: Target) {
        let now = Instant::now();
        match target {
            Target::Ticket(key) => self.open_ticket(&key),
            Target::AlertQueue => {
                self.st.user_show(now);
                if !self.st.snap.new_issues.is_empty() {
                    self.st.tooltip_open = true;
                    self.popup_pointer_inside = true;
                }
            }
            Target::Mine => {
                self.st.user_show(now);
                self.set_mine_view(true);
            }
            Target::Url(url) => self.open_site_url(&url),
            Target::Overlay => self.st.user_show(now),
            Target::Settings => {
                if !self.st.in_settings {
                    self.toggle_settings();
                }
            }
        }
    }

    /// Draw every card window (and drop the windows of cards now gone).
    pub fn card_windows(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.cards.started.get_or_insert(now);
        let clock = self.cards.time(now);
        let mut visible: Vec<Card> = self.cards.stack.visible().into_iter().cloned().collect();
        let leaving: Vec<Card> = self.cards.stack.leaving().into_iter().cloned().collect();
        let more = self.cards.stack.more();
        let mut heights: Vec<f32> = visible.iter().map(|c| card_height(c.notice.lines.len())).collect();
        if more > 0 {
            heights.push(MORE_H);
        }
        let anchor = self.rect;
        let area = self.work_area_at(anchor.x + anchor.w / 2, anchor.y + anchor.h / 2);
        let rects = stack_rects(anchor, self.st.mapped && self.st.visible, &heights, self.ppp, area);
        self.cards.rects = rects.clone();
        // Slide towards the screen edge the overlay sits nearer.
        let toward_edge = if anchor.x + anchor.w / 2 >= (area.left + area.right) / 2 { 1.0 } else { -1.0 };
        let ppp = self.ppp;

        let mut pointer_in = false;
        let wanted: Vec<u64> = visible.iter().chain(&leaving).map(|c| c.id).collect();
        self.cards.wins.retain(|id, _| wanted.contains(id));
        let icon_px = (14.0 * ppp).round() as u32;
        let icon = icon_texture(ctx, &mut self.cards.icon, icon_px.max(8));
        let rel_now = chrono::Utc::now();

        // Leaving cards stay where they were while they fade out.
        let mut placed: Vec<(Card, placement::Rect)> = visible.drain(..).zip(rects.iter().copied()).collect();
        for card in leaving {
            if let Some(w) = self.cards.wins.get(&card.id) {
                let h = (card_height(card.notice.lines.len()) * ppp).round() as i32;
                let x = rects.first().map_or(anchor.x, |r| r.x);
                placed.push((
                    card,
                    placement::Rect { x, y: w.y.value(clock).round() as i32, w: (CARD_W * ppp).round() as i32, h },
                ));
            }
        }
        for (place, (card, target)) in placed.into_iter().enumerate() {
            if !self.can_create && !self.cards.wins.get(&card.id).is_some_and(|w| w.hwnd.is_some()) {
                continue; // its window comes with the next frame (see `wake_hidden`)
            }
            let alpha = self.cards.stack.alpha(&card, now);
            let entry = self.cards.wins.entry(card.id).or_insert(CardWin::new(target.y));
            if card.leaving.is_none() {
                entry.head_for(target.y, place as f32 * token::STAGGER, clock);
            } else {
                entry.y.cancel(clock); // it fades where it is
                entry.slot = (entry.y.target(), clock);
            }
            let slide = (1.0 - alpha) * profile::distance(token::EDGE) * ppp * toward_edge;
            let y = entry.y.value(clock).round() as i32;
            let at = placement::Rect { x: target.x + slide.round() as i32, y, ..target };
            let size = vec2(target.w as f32, target.h as f32) / ppp;
            let title = format!("Jira Overlay — Card {}", card.id);
            let builder = card_builder(&title, size, at, ppp, entry.hwnd.is_some());
            if let Some(h) = entry.hwnd {
                if platform::window_rect(h) != Some((at.x, at.y, at.w, at.h)) {
                    platform::set_window_rect(h, at.x, at.y, at.w, at.h);
                }
                if (entry.alpha - alpha).abs() > 0.004 {
                    platform::set_alpha(h, alpha);
                    entry.alpha = alpha;
                }
            }
            let look = (notify::relative_time(card.notice.at, rel_now), c::palette());
            let shared = entry
                .face
                .get_or_insert_with(|| {
                    Arc::new(Mutex::new(Face {
                        notice: card.notice.clone(),
                        icon,
                        now: rel_now,
                        look: look.clone(),
                        paints: 0,
                        clicked: false,
                        closed: false,
                        pointer_in: false,
                    }))
                })
                .clone();
            let (painted, stale) = {
                let mut face = face(&shared);
                let stale = face.icon != icon || face.look != look;
                (face.icon, face.look, face.now) = (icon, look, rel_now);
                (face.paints, stale)
            };
            let id = ViewportId::from_hash_of(("card", card.id));
            let settled = painted >= SETTLED && self.cards.has_window(&self.cards.wins[&card.id]);
            let entry = self.cards.wins.get_mut(&card.id).expect("just used");
            if settled {
                let drawn = shared.clone();
                ctx.show_viewport_deferred(id, builder, move |ui, _| {
                    crate::graphics::pace_window(id);
                    draw_card(ui, card.id, &drawn);
                });
                if stale {
                    ctx.request_repaint_of(id);
                }
            } else {
                ctx.show_viewport_immediate(id, builder, |ui, _| draw_card(ui, card.id, &shared));
                ctx.request_repaint(); // until it has settled
            }
            let act = {
                let mut face = face(&shared);
                pointer_in |= face.pointer_in;
                (std::mem::take(&mut face.clicked), std::mem::take(&mut face.closed))
            };
            if entry.hwnd.is_none()
                && let Some(h) = platform::find_own_window(&title)
            {
                entry.hwnd = Some(h);
                platform::set_no_activate(h);
                platform::round_corners(h, false);
                platform::set_alpha(h, alpha);
                entry.alpha = alpha;
                platform::set_window_rect(h, at.x, at.y, at.w, at.h);
                platform::set_mapped(h, true);
                ctx.request_repaint();
            }
            if card.leaving.is_none() {
                if act.1 {
                    self.cards.closed = Some(card.id);
                } else if act.0 {
                    self.cards.clicked = Some(card.id);
                }
            }
        }

        // "+N more".
        if more > 0 && (self.can_create || self.cards.more.as_ref().is_some_and(|m| m.hwnd.is_some())) {
            let target = *rects.last().expect("a rect for the more card");
            let entry = self.cards.more.get_or_insert(CardWin::new(target.y));
            entry.head_for(target.y, rects.len() as f32 * token::STAGGER, clock);
            let at = placement::Rect { y: entry.y.value(clock).round() as i32, ..target };
            let title = "Jira Overlay — More cards";
            let builder = card_builder(title, vec2(CARD_W, MORE_H), at, ppp, entry.hwnd.is_some());
            if let Some(h) = entry.hwnd {
                if platform::window_rect(h) != Some((at.x, at.y, at.w, at.h)) {
                    platform::set_window_rect(h, at.x, at.y, at.w, at.h);
                }
                if entry.alpha < 1.0 {
                    platform::set_alpha(h, 1.0);
                    entry.alpha = 1.0;
                }
            }
            let mut clicked = false;
            let inside = ctx.show_viewport_immediate(ViewportId::from_hash_of("card-more"), builder, |ui, _| {
                card_frame(ui, c::border(), |ui| clicked = more_contents(ui, more))
            });
            pointer_in |= inside;
            if entry.hwnd.is_none()
                && let Some(h) = platform::find_own_window(title)
            {
                entry.hwnd = Some(h);
                platform::set_no_activate(h);
                platform::round_corners(h, false);
                platform::set_window_rect(h, at.x, at.y, at.w, at.h);
                platform::set_mapped(h, true);
            }
            self.cards.more_clicked |= clicked;
        } else if more == 0 {
            self.cards.more = None;
        }
        self.cards.pointer_in = pointer_in;
        self.apply_card_clicks(now);
    }

    fn apply_card_clicks(&mut self, now: Instant) {
        if let Some(id) = self.cards.closed.take() {
            self.cards.stack.dismiss(id, now);
        }
        if let Some(id) = self.cards.clicked.take()
            && let Some(target) = self.cards.stack.activate(id, now)
        {
            self.card_target(target);
        }
        if std::mem::take(&mut self.cards.more_clicked) {
            let target = self.cards.stack.activate_more(now);
            self.card_target(target);
        }
    }
}

/// A borderless, topmost card window, created hidden at its place.
fn card_builder(title: &str, size: Vec2, at: placement::Rect, ppp: f32, created: bool) -> ViewportBuilder {
    let builder = crate::app_icon::viewport()
        .with_title(title)
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_resizable(false)
        .with_visible(false)
        .with_inner_size(size);
    if created { builder } else { builder.with_position(pos2(at.x as f32 / ppp, at.y as f32 / ppp)) }
}

/// The card's surface: the popup surface, a 1 px border and the kind's
/// slim bar on the left; returns whether the pointer is over it.
fn card_frame(ui: &mut Ui, bar: Color32, contents: impl FnOnce(&mut Ui)) -> bool {
    let full = ui.max_rect();
    let p = ui.painter();
    p.rect_filled(full, CornerRadius::ZERO, c::surface());
    p.rect_stroke(full, CornerRadius::ZERO, Stroke::new(1.0, c::border()), StrokeKind::Inside);
    let strip =
        Rect::from_min_max(pos2(full.left() + 1.0, full.top() + 8.0), pos2(full.left() + 3.0, full.bottom() - 8.0));
    p.rect_filled(strip, CornerRadius::same(1), bar);
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::top_down(egui::Align::Min)));
    child.spacing_mut().item_spacing = Vec2::ZERO;
    contents(&mut child);
    ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| full.contains(p))
}

/// Header (icon, app name, when or ✕), title and up to two lines.
/// `act` reports `(clicked, closed)`.
fn card_contents(
    ui: &mut Ui,
    id: u64,
    n: &Notice,
    icon: egui::TextureId,
    now: chrono::DateTime<chrono::Utc>,
    act: &mut (bool, bool),
) {
    let full = ui.max_rect();
    let body = ui.interact(full, Id::unique(("card-body", id)), Sense::click());
    let hover = widgets::hover_t(ui, &body);
    let p = ui.painter().clone();
    if hover > 0.0 {
        p.rect_filled(full.shrink(1.0), CornerRadius::ZERO, theme::alpha(c::hover(), hover * 0.6));
    }
    let (left, right) = (full.left() + PAD_X, full.right() - PAD_X);
    let small = theme::regular(7.5);
    // Header.
    let head = Rect::from_min_size(pos2(left, full.top() + PAD_TOP), vec2(right - left, HEAD_H));
    let icon_rect = Rect::from_center_size(pos2(left + 7.0, head.center().y), Vec2::splat(14.0));
    p.image(icon, icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    let y = crate::view::optical_left(head, &small).y;
    p.text(pos2(left + 20.0, y), Align2::LEFT_CENTER, "Jira Overlay", small.clone(), c::fg_dim());
    let close_rect = Rect::from_center_size(pos2(right - 6.0, head.center().y), Vec2::splat(20.0));
    let close = ui.interact(close_rect, Id::unique(("card-close", id)), Sense::click());
    widgets::describe(&close, Role::Button, "Close notification");
    if body.hovered() || close.hovered() {
        let t = widgets::hover_t(ui, &close);
        if t > 0.0 {
            p.rect_filled(close_rect.shrink(2.0), CornerRadius::same(theme::R_BUTTON), theme::alpha(c::chip(), t));
        }
        widgets::paint_icon(&p, Icon::Close, close_rect.center(), 11.0, theme::lerp(c::fg_dim(), c::fg_bright(), t));
    } else {
        let when = notify::relative_time(n.at, now);
        widgets::figures(&p, pos2(right, y), Align2::RIGHT_CENTER, &when, &small, c::fg_dim());
    }
    // Title.
    let title_font = theme::bold(9.0);
    let title_rect = Rect::from_min_size(pos2(left, head.bottom() + 3.0), vec2(right - left, TITLE_H));
    let shown = widgets::elided(ui, &n.title, &title_font, right - left);
    let ty = crate::view::optical_left(title_rect, &title_font).y;
    p.text(pos2(left, ty), Align2::LEFT_CENTER, &shown, title_font, c::fg_bright());
    // Lines: an accent key, then the text, each cut to the card.
    let key_font = theme::bold(8.0);
    let text_font = theme::regular(8.5);
    for (i, line) in n.lines.iter().enumerate() {
        let row = Rect::from_min_size(pos2(left, title_rect.bottom() + i as f32 * LINE_H), vec2(right - left, LINE_H));
        let y = crate::view::optical_left(row, &text_font).y;
        let mut x = left;
        if let Some(key) = &line.key {
            let drawn = p.text(pos2(x, y), Align2::LEFT_CENTER, key, key_font.clone(), c::accent());
            x = drawn.right() + 6.0;
        }
        let shown = widgets::elided(ui, &line.text, &text_font, (right - x).max(0.0));
        p.text(pos2(x, y), Align2::LEFT_CENTER, &shown, text_font.clone(), tone_colour(line.tone));
    }
    widgets::describe_with(&body, Role::Button, || n.text().replace('\n', " · "));
    if close.clicked() {
        act.1 = true;
    } else if body.clicked() {
        act.0 = true;
    }
}

/// "+N more notifications"; true when clicked.
fn more_contents(ui: &mut Ui, more: usize) -> bool {
    let full = ui.max_rect();
    let resp = ui.interact(full, Id::unique("card-more"), Sense::click());
    let t = widgets::hover_t(ui, &resp);
    let p = ui.painter();
    if t > 0.0 {
        p.rect_filled(full.shrink(1.0), CornerRadius::ZERO, theme::alpha(c::hover(), t * 0.6));
    }
    let text = format!("+{more} more {}", if more == 1 { "notification" } else { "notifications" });
    let font = theme::regular(8.0);
    p.text(
        crate::view::optical_centre(full, &font),
        Align2::CENTER_CENTER,
        &text,
        font,
        theme::lerp(c::fg_dim(), c::fg_bright(), t),
    );
    widgets::describe(&resp, Role::Button, &text);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: WorkArea = WorkArea { left: 0, top: 0, right: 1920, bottom: 1032 };

    #[test]
    fn the_stack_grows_away_from_the_overlay_on_its_monitor() {
        let overlay = placement::Rect { x: 1650, y: 800, w: 260, h: 220 };
        let heights = [card_height(2), card_height(1), MORE_H];
        let rects = stack_rects(overlay, true, &heights, 1.0, AREA);
        assert_eq!(rects.len(), 3);
        // Bottom-right overlay: upwards, newest nearest, right edges aligned
        // (clamped onto the screen).
        assert_eq!(rects[0].y + rects[0].h, overlay.y - GAP as i32);
        assert!(rects[1].y + rects[1].h <= rects[0].y - GAP as i32 + 1);
        assert!(rects.iter().all(|r| r.x + r.w == overlay.x + overlay.w && r.w == CARD_W as i32));
        // Hidden overlay: the stack starts where it would be.
        let hidden = stack_rects(overlay, false, &heights[..1], 1.0, AREA);
        assert_eq!(hidden[0].y + hidden[0].h, overlay.y + overlay.h);
        // Top-left overlay: downwards, kept on screen.
        let top = placement::Rect { x: 10, y: 10, w: 260, h: 200 };
        let rects = stack_rects(top, true, &heights, 1.5, AREA);
        assert_eq!(rects[0].y, 10 + 200 + (GAP * 1.5).round() as i32);
        assert!(rects.iter().all(|r| r.x == top.x), "left edges aligned on the left");
        assert_eq!(rects[0].w, (CARD_W * 1.5).round() as i32, "physical pixels at 150%");
    }

    #[test]
    fn cards_move_the_same_at_any_frame_rate_and_keep_their_speed() {
        let play = |fps: u32| {
            let mut w = CardWin::new(900);
            let mut y = 0.0;
            for i in 0..=fps / 10 {
                let t = f64::from(i) / f64::from(fps);
                w.head_for(700, 0.0, t);
                y = w.y.value(t);
            }
            y
        };
        assert!((play(30) - play(120)).abs() < 0.5 && (play(60) - play(240)).abs() < 0.5);

        // A second card closes mid-move: no jump, no stop.
        let mut w = CardWin::new(900);
        w.head_for(700, 0.0, 0.0);
        let (y, speed) = (w.y.value(0.1), w.y.velocity(0.1)[0]);
        w.head_for(500, 0.0, 0.1);
        assert!((w.y.value(0.1) - y).abs() < 0.5 && (w.y.velocity(0.1)[0] - speed).abs() < 1.0);
        w.head_for(500, 0.0, 3.0);
        assert!(w.y.value(3.0) == 500.0 && !w.moving(3.0));
    }

    #[test]
    fn cards_further_along_the_stack_set_off_later_but_still_get_there() {
        let mut w = CardWin::new(900);
        w.head_for(700, 0.04, 1.0);
        assert!(w.moving(1.02) && w.y.value(1.02) == 900.0, "waiting, and asking for frames while it does");
        for t in [1.02, 1.05, 1.2, 4.0] {
            w.head_for(700, 0.04, t);
        }
        assert!(w.y.value(4.0) == 700.0 && !w.moving(4.0));
        crate::theme::c::set_motion(false);
        w.head_for(500, 0.04, 5.0);
        assert!(w.y.value(5.0) == 500.0 && !w.moving(5.0), "with motion off it is there at once");
        crate::theme::c::set_motion(true);
    }

    #[test]
    fn card_heights_follow_their_lines() {
        assert!(card_height(0) < card_height(1) && card_height(1) < card_height(2));
        assert_eq!(card_height(5), card_height(2), "two lines at most");
    }
}
