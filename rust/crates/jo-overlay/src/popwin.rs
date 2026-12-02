//! The pop-up windows beside the overlay: how they open, close and hand
//! the keyboard focus back.
//!
//! A closed pop-up is gone at once as far as the app is concerned. Only its
//! last picture stays, fading out: clicks pass through it, nothing of it
//! runs, and the keyboard is already back with the window that had it.
//! Opened again meanwhile, it carries on from how visible it still is.

use std::collections::BTreeMap;
use std::time::Instant;

use eframe::egui::{Context, Vec2, ViewportBuilder, ViewportId, pos2, vec2};

use crate::motion::{Drive, Motion};
use crate::placement::Rect;
use crate::platform;
use crate::profile::{self, Token, token};
use crate::reveal::Painted;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pop {
    Alert,
    Preview,
    Search,
    QuickView,
}

impl Pop {
    pub fn title(self) -> &'static str {
        match self {
            Self::Alert => crate::windows::POPUP_TITLE,
            Self::Preview => crate::windows::PREVIEW_TITLE,
            Self::Search => crate::finder::SEARCH_TITLE,
            Self::QuickView => crate::quickview::TITLE,
        }
    }

    pub fn id(self) -> ViewportId {
        ViewportId::from_hash_of(match self {
            Self::Alert => "alert-popup",
            Self::Preview => "queue-preview",
            Self::Search => "quick-search",
            Self::QuickView => "quick-view",
        })
    }

    /// The user opened it to type or read: it takes the keyboard focus.
    /// The others never do.
    fn takes_focus(self) -> bool {
        matches!(self, Self::Search | Self::QuickView)
    }
}

/// Which way the overlay is from the pop-up, as a unit step: it comes from
/// there, and goes back.
pub fn toward(target: Rect, overlay: Rect) -> (i32, i32) {
    if target.y + target.h <= overlay.y {
        (0, 1)
    } else if target.y >= overlay.y + overlay.h {
        (0, -1)
    } else if target.x + target.w / 2 < overlay.x + overlay.w / 2 {
        (1, 0)
    } else {
        (-1, 0)
    }
}

/// How a pop-up comes in (its slide follows its opacity).
fn arriving() -> Drive {
    if profile::current().motion { Drive::Ease(Token::MenuIn.fade()) } else { Drive::Cut }
}

struct Win {
    hwnd: Option<isize>,
    /// 0 gone, 1 fully shown.
    presence: Motion<f32>,
    alpha: f32,
    place: Rect,
    toward: (i32, i32),
    ppp: f32,
    /// Opened by its owner this frame.
    seen: bool,
    closing: bool,
    /// The window that had the keyboard before this one took it.
    previous: Option<isize>,
    picture: Painted,
}

impl Win {
    /// Put the window where it belongs now, as visible as it is now.
    fn drive(&mut self, time: f64) {
        let Some(h) = self.hwnd else { return };
        let shown = self.presence.value(time).clamp(0.0, 1.0);
        let away = ((1.0 - shown) * profile::distance(token::MENU) * self.ppp).round() as i32;
        let (x, y) = (self.place.x + self.toward.0 * away, self.place.y + self.toward.1 * away);
        let (w, height) = (self.place.w, self.place.h);
        if platform::window_rect(h) != Some((x, y, w, height)) {
            platform::set_window_rect(h, x, y, w, height);
        }
        if (self.alpha - shown).abs() > 0.002 || (self.alpha != shown && (shown == 0.0 || shown == 1.0)) {
            platform::set_alpha(h, shown);
            self.alpha = shown;
        }
    }
}

pub struct PopWins {
    started: Instant,
    wins: BTreeMap<Pop, Win>,
}

impl Default for PopWins {
    fn default() -> Self {
        Self { started: Instant::now(), wins: BTreeMap::new() }
    }
}

impl PopWins {
    fn time(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// The pop-up's window while it is open (not while it fades out).
    pub fn hwnd(&self, pop: Pop) -> Option<isize> {
        self.wins.get(&pop).filter(|w| !w.closing).and_then(|w| w.hwnd)
    }

    /// Its window exists (open, or still fading out): showing it creates
    /// nothing.
    pub fn exists(&self, pop: Pop) -> bool {
        self.wins.get(&pop).is_some_and(|w| w.hwnd.is_some())
    }

    /// The keyboard's owner for a pop-up opened now. When that is another
    /// pop-up (a ticket opened from the search box), whoever had it before.
    fn owner(&self, foreground: Option<isize>) -> Option<isize> {
        let pop_up = self.wins.values().find(|w| w.hwnd.is_some() && w.hwnd == foreground);
        pop_up.map_or(foreground, |w| w.previous)
    }

    /// The owner wants `pop` open at `target` (physical pixels) this frame.
    /// Moves and fades its window before the frame is drawn, so that a new
    /// size never shows at an old place, and returns how to show it.
    pub fn open(&mut self, ctx: &Context, pop: Pop, target: Rect, overlay: Rect, ppp: f32) -> ViewportBuilder {
        let time = self.time();
        let opening = self.wins.get(&pop).is_none_or(|w| w.closing);
        let previous = (opening && pop.takes_focus()).then(|| self.owner(platform::foreground())).flatten();
        let win = self.wins.entry(pop).or_insert_with(|| Win {
            hwnd: None,
            presence: Motion::new(0.0, token::REST_T),
            alpha: -1.0,
            place: target,
            toward: (0, 0),
            ppp,
            seen: true,
            closing: false,
            previous: None,
            picture: Painted::default(),
        });
        (win.place, win.toward, win.ppp, win.seen) = (target, toward(target, overlay), ppp, true);
        if opening {
            win.previous = previous;
            if std::mem::take(&mut win.closing)
                && let Some(h) = win.hwnd
            {
                platform::set_click_through(h, false);
            }
        }
        if win.hwnd.is_some() {
            win.presence.go(1.0, arriving(), time);
            win.drive(time);
            if win.presence.moving(time) {
                ctx.request_repaint();
            }
        }
        builder(pop, win)
    }

    /// After `pop` was drawn: keep its picture, and take charge of its
    /// window once there is one. True when it has just appeared.
    pub fn shown(&mut self, ctx: &Context, pop: Pop, picture: Painted) -> bool {
        let time = self.time();
        let Some(win) = self.wins.get_mut(&pop) else { return false };
        win.picture = picture;
        if win.hwnd.is_some() {
            return false;
        }
        let Some(h) = platform::find_own_window(pop.title()) else { return false };
        win.hwnd = Some(h);
        platform::round_corners(h, false);
        // Transparent and in place before it is first mapped. Its time
        // starts now, not when its slow first frame began.
        win.drive(time);
        platform::set_mapped(h, true);
        if pop.takes_focus() {
            platform::focus(h);
        }
        win.presence.go(1.0, arriving(), time);
        win.drive(time);
        ctx.request_repaint();
        true
    }

    /// Once every open pop-up was drawn: fade out the pictures of the rest.
    pub fn fade_closed(&mut self, ctx: &Context) {
        let started = self.started;
        self.wins.retain(|pop, win| {
            if std::mem::take(&mut win.seen) {
                return true;
            }
            let Some(h) = win.hwnd else { return false };
            if !std::mem::replace(&mut win.closing, true) {
                platform::set_click_through(h, true);
                platform::give_focus_back(h, win.previous.take());
            }
            // Read now: handing the focus back can take a whole frame, which
            // would otherwise come out of the fade.
            let time = started.elapsed().as_secs_f64();
            win.presence.go(0.0, Token::MenuOut.drive(), time);
            if !win.presence.moving(time) {
                return false;
            }
            win.drive(time);
            ctx.show_viewport_immediate(pop.id(), builder(*pop, win), |ui, _| win.picture.paint(ui));
            ctx.request_repaint();
            true
        });
    }
}

/// A borderless, topmost window, created hidden at its place. Once it
/// exists it is only moved in physical pixels, so egui never moves it back.
fn builder(pop: Pop, win: &Win) -> ViewportBuilder {
    let size: Vec2 = vec2(win.place.w as f32, win.place.h as f32) / win.ppp;
    let builder = crate::app_icon::viewport()
        .with_title(pop.title())
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_visible(false)
        .with_inner_size(size);
    let builder = if pop.takes_focus() { builder } else { builder.with_active(false) };
    if win.hwnd.is_some() {
        builder
    } else {
        builder.with_position(pos2(win.place.x as f32 / win.ppp, win.place.y as f32 / win.ppp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OVERLAY: Rect = Rect { x: 1600, y: 700, w: 260, h: 300 };

    #[test]
    fn pop_ups_come_from_the_overlay() {
        let at = |x, y| Rect { x, y, w: 300, h: 100 };
        assert_eq!(toward(at(1560, 594), OVERLAY), (0, 1), "above it: from below");
        assert_eq!(toward(at(1560, 1006), OVERLAY), (0, -1), "below it: from above");
        assert_eq!(toward(at(1290, 800), OVERLAY), (1, 0), "to its left: from the right");
        assert_eq!(toward(at(1870, 800), OVERLAY), (-1, 0), "to its right: from the left");
    }

    fn win(hwnd: isize, previous: isize) -> Win {
        Win {
            hwnd: Some(hwnd),
            presence: Motion::new(1.0, token::REST_T),
            alpha: 1.0,
            place: OVERLAY,
            toward: (0, 1),
            ppp: 1.0,
            seen: false,
            closing: true,
            previous: Some(previous),
            picture: Painted::default(),
        }
    }

    #[test]
    fn focus_goes_back_to_the_users_own_window_never_to_a_closing_pop_up() {
        let mut pops = PopWins::default();
        assert_eq!(pops.owner(Some(77)), Some(77));
        pops.wins.insert(Pop::Search, win(5, 77));
        assert_eq!(pops.owner(Some(5)), Some(77), "a ticket opened from search: the window used before search");
        assert_eq!(pops.owner(Some(42)), Some(42));
        assert_eq!(pops.owner(None), None);
    }

    #[test]
    fn a_closing_pop_up_no_longer_counts_as_open() {
        let mut pops = PopWins::default();
        pops.wins.insert(Pop::Alert, win(5, 0));
        assert!(pops.hwnd(Pop::Alert).is_none() && pops.exists(Pop::Alert));
        pops.wins.get_mut(&Pop::Alert).unwrap().closing = false;
        assert_eq!(pops.hwnd(Pop::Alert), Some(5));
        assert!(!pops.exists(Pop::QuickView));
        assert!(Pop::Search.takes_focus() && Pop::QuickView.takes_focus());
        assert!(!Pop::Alert.takes_focus() && !Pop::Preview.takes_focus(), "an alert never takes the keyboard");
    }
}
