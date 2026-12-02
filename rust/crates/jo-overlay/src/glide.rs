//! How the overlay's window moves as a whole: thrown into its corner when
//! a drag ends, drawn gently towards a corner while dragged near it, and in
//! from (and out to) its screen edge as it shows and hides.
//!
//! The window only ever moves here, never resizes: Windows moves the
//! finished picture in one piece, whereas resizing shows stale text for a
//! frame (see `reveal`). That is also why the window itself never scales.

use std::time::Instant;

use eframe::egui::{Vec2, vec2};

use crate::motion::Motion;
use crate::placement::{self, Rect};
use crate::platform::WorkArea;
use crate::profile::{self, Physics, Token, token};

/// The release speed is measured over this long (seconds)...
const WINDOW: f64 = 0.08;
/// ...and a pointer still for this long before letting go throws nothing.
const STILL: f64 = 0.05;
/// The fastest throw (physical pixels per second, at 100%).
const MAX_THROW: f32 = 3000.0;
/// How much of the way to a corner its pull draws a window right beside it.
const PULL: f32 = 0.35;

pub struct Glide {
    started: Instant,
    /// The window's corner position on its way somewhere.
    place: Option<Motion<Vec2>>,
    /// Recent drag positions.
    samples: Vec<(f64, Vec2)>,
    /// 0 hidden, 1 shown.
    presence: Motion<f32>,
}

impl Default for Glide {
    fn default() -> Self {
        let presence = Motion::new(0.0, token::REST_T);
        Self { started: Instant::now(), place: None, samples: Vec::new(), presence }
    }
}

fn at(x: i32, y: i32) -> Vec2 {
    vec2(x as f32, y as f32)
}

fn round(v: Vec2) -> (i32, i32) {
    (v.x.round() as i32, v.y.round() as i32)
}

impl Glide {
    fn time(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.started).as_secs_f64()
    }

    // ── Dragging ──

    /// A drag starts: whatever was moving is caught where it is.
    pub fn grab(&mut self) {
        self.place = None;
        self.samples.clear();
    }

    /// The window was dragged to `x`, `y`.
    pub fn track(&mut self, x: i32, y: i32, now: Instant) {
        let t = self.time(now);
        self.samples.retain(|(s, _)| t - s <= WINDOW);
        self.samples.push((t, at(x, y)));
    }

    /// How fast the drag was going when it ended (pixels per second).
    pub fn throw(&self, now: Instant, ppp: f32) -> Vec2 {
        let t = self.time(now);
        let recent: Vec<_> = self.samples.iter().filter(|(s, _)| t - s <= WINDOW).collect();
        let (Some((t0, first)), Some((t1, last))) = (recent.first(), recent.last()) else { return Vec2::ZERO };
        if t1 - t0 < 0.004 || t - t1 > STILL {
            return Vec2::ZERO;
        }
        let v = (*last - *first) / (t1 - t0) as f32;
        let most = MAX_THROW * ppp.max(0.5);
        if v.length() > most { v * (most / v.length()) } else { v }
    }

    // ── Settling ──

    /// Move from `from` to `to`, starting at `velocity`. Returns false when
    /// motion is off: the caller places the window itself.
    pub fn settle(&mut self, from: (i32, i32), to: (i32, i32), velocity: Vec2, now: Instant) -> bool {
        self.samples.clear();
        if !profile::current().motion {
            self.place = None;
            return false;
        }
        let mut place = Motion::new(at(from.0, from.1), 0.4);
        place.fling(at(to.0, to.1), velocity, Physics::Snap.spring(), self.time(now));
        self.place = Some(place);
        true
    }

    pub fn running(&self) -> bool {
        self.place.is_some()
    }

    /// Where the window is heading.
    pub fn target(&self) -> Option<(i32, i32)> {
        self.place.as_ref().map(|p| round(p.target()))
    }

    pub fn stop(&mut self) {
        self.place = None;
    }

    /// Where the window belongs now, while it moves (the last call gives
    /// exactly the target).
    pub fn step(&mut self, now: Instant) -> Option<(i32, i32)> {
        let t = self.time(now);
        let place = self.place.as_ref()?;
        let position = round(place.value(t));
        if !place.moving(t) {
            self.place = None;
        }
        Some(position)
    }

    // ── Showing and hiding ──

    pub fn show(&mut self, shown: bool, now: Instant) {
        let t = self.time(now);
        let token = if shown { Token::WindowIn } else { Token::WindowOut };
        self.presence.go(if shown { 1.0 } else { 0.0 }, token.drive(), t);
    }

    pub fn arriving(&self, now: Instant) -> bool {
        self.presence.moving(self.time(now))
    }

    /// Nothing is on screen yet: stay put until [`Self::show`] is asked again.
    pub fn wait(&mut self, now: Instant) {
        self.presence.cancel(self.time(now));
    }

    /// Not (or no longer) fully in its place.
    pub fn away(&self, now: Instant) -> bool {
        self.presence.value(self.time(now)) < 1.0
    }

    /// How far below (or above) its place the window is drawn while it
    /// comes and goes: towards the screen edge it is nearer, and never past
    /// the end of the work area (the taskbar, or another monitor).
    pub fn offset(&self, rect: Rect, area: WorkArea, ppp: f32, now: Instant) -> i32 {
        let away = 1.0 - self.presence.value(self.time(now)).clamp(0.0, 1.0);
        let reach = profile::distance(token::EDGE) * ppp * away;
        let below = rect.y + rect.h / 2 >= (area.top + area.bottom) / 2;
        let room = if below { area.bottom - (rect.y + rect.h) } else { rect.y - area.top };
        let offset = (reach.round() as i32).min(room.max(0));
        if below { offset } else { -offset }
    }
}

/// Where a window dragged to `x`, `y` is drawn: exactly there, except
/// within `margin` of a corner, which pulls harder the nearer it gets.
pub fn attract(corners: &[(&'static str, (i32, i32)); 4], x: i32, y: i32, ppp: f32) -> (i32, i32) {
    let Some(name) = placement::snap_target(corners, x, y, ppp) else { return (x, y) };
    let Some((_, (cx, cy))) = corners.iter().find(|(n, _)| *n == name) else { return (x, y) };
    if !profile::current().motion {
        return (x, y);
    }
    let gap = (cx - x).abs().max((cy - y).abs()) as f32;
    let near = (1.0 - gap / (placement::SNAP_MARGIN * ppp).max(1.0)).clamp(0.0, 1.0);
    let pull = PULL * near * near;
    round(at(x, y) + (at(*cx, *cy) - at(x, y)) * pull)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Choice, Effects, Environment, Profile};
    use std::time::Duration;

    const AREA: WorkArea = WorkArea { left: 0, top: 0, right: 1920, bottom: 1032 };

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Drag at `speed` px/s (rightwards) for 100 ms; returns when it ended.
    fn drag(g: &mut Glide, speed: f32) -> Instant {
        let start = Instant::now();
        for i in 0..=10u64 {
            g.track((speed * i as f32 * 0.01) as i32, 0, start + ms(i * 10));
        }
        start + ms(100)
    }

    #[test]
    fn the_throw_is_the_speed_at_release() {
        let mut g = Glide::default();
        assert_eq!(g.throw(Instant::now(), 1.0), Vec2::ZERO, "no drag, no throw");
        let end = drag(&mut g, 900.0);
        let v = g.throw(end, 1.0);
        assert!((v.x - 900.0).abs() < 30.0 && v.y == 0.0, "{v:?}");
        assert_eq!(g.throw(end + ms(60), 1.0), Vec2::ZERO, "held still before letting go: placed, not thrown");
        g.grab();
        assert_eq!(g.throw(end, 1.0), Vec2::ZERO);
        let end = drag(&mut g, 50_000.0);
        assert!((g.throw(end, 1.5).length() - MAX_THROW * 1.5).abs() < 1.0, "never absurdly fast");
    }

    #[test]
    fn a_thrown_window_lands_exactly_and_can_be_caught() {
        let start = Instant::now();
        for velocity in [Vec2::ZERO, vec2(2500.0, -800.0), vec2(-3000.0, 0.0)] {
            let mut g = Glide::default();
            assert!(g.settle((1000, 500), (1650, 800), velocity, start));
            let (mut last, mut n) = ((1000, 500), 0);
            while let Some(p) = g.step(start + ms(n * 4)) {
                let jump = (p.0 - last.0).abs().max((p.1 - last.1).abs());
                assert!(jump < 60, "{velocity:?}: {jump} px in 4 ms");
                (last, n) = (p, n + 1);
                assert!(n < 400, "{velocity:?}: it never settled");
            }
            assert_eq!(last, (1650, 800), "{velocity:?}");
            assert!(!g.running());
        }
        let mut g = Glide::default();
        g.settle((0, 0), (500, 0), Vec2::ZERO, start);
        assert!(g.step(start + ms(80)).unwrap().0 > 0);
        assert_eq!(g.target(), Some((500, 0)));
        g.grab();
        assert_eq!((g.step(start + ms(90)), g.target()), (None, None), "caught: it stays where it was");
    }

    #[test]
    fn with_motion_off_the_caller_places_it_at_once() {
        profile::apply(Effects::none());
        let (mut g, now) = (Glide::default(), Instant::now());
        assert!(!g.settle((0, 0), (500, 0), vec2(900.0, 0.0), now) && !g.running());
        g.show(true, now);
        let rect = Rect { x: 1650, y: 700, w: 260, h: 320 };
        assert!(!g.arriving(now) && g.offset(rect, AREA, 1.0, now) == 0);
        let corners = placement::corners(AREA, 260, 320, 1.0);
        let (cx, cy) = corners[3].1;
        assert_eq!(attract(&corners, cx - 20, cy, 1.0), (cx - 20, cy), "and nothing pulls");
        profile::apply(Effects::default());
    }

    #[test]
    fn it_comes_from_its_own_edge_and_never_leaves_the_work_area() {
        let now = Instant::now();
        for profile in [Profile::Minimal, Profile::Balanced, Profile::Premium] {
            profile::apply(Effects::resolve(Choice { profile, ..Choice::default() }, Environment::FULL));
            for ppp in [1.0, 1.25, 1.5, 2.0] {
                for (name, (x, y)) in placement::corners(AREA, 260, 320, ppp) {
                    let (g, rect) = (Glide::default(), Rect { x, y, w: 260, h: 320 });
                    let offset = g.offset(rect, AREA, ppp, now);
                    assert_eq!(offset > 0, name.starts_with("bottom"), "{name}: {offset}");
                    assert!(offset != 0 && y + offset >= AREA.top && y + 320 + offset <= AREA.bottom, "{name} {ppp}");
                }
            }
        }
        profile::apply(Effects::default());
        let flush = Rect { x: 0, y: AREA.bottom - 320, w: 260, h: 320 };
        assert_eq!(Glide::default().offset(flush, AREA, 1.0, now), 0, "no room, no slide");
    }

    #[test]
    fn showing_and_hiding_reverse_without_a_jump() {
        let rect = Rect { x: 1650, y: 600, w: 260, h: 320 };
        let start = Instant::now();
        for turn in (0..300).step_by(9) {
            let mut g = Glide::default();
            g.show(true, start);
            let now = start + ms(turn);
            let before = g.offset(rect, AREA, 1.0, now);
            g.show(false, now);
            assert!((g.offset(rect, AREA, 1.0, now) - before).abs() <= 1, "at {turn} ms");
            assert!(g.arriving(now) || turn == 0);
            g.show(true, now + ms(20));
            assert_eq!(g.offset(rect, AREA, 1.0, now + ms(2000)), 0);
            assert!(!g.arriving(now + ms(2000)), "and it stops by itself");
        }
    }

    #[test]
    fn waiting_for_the_window_loses_none_of_the_slide() {
        let rect = Rect { x: 1650, y: 600, w: 260, h: 320 };
        let start = Instant::now();
        let mut g = Glide::default();
        g.show(true, start);
        let hidden = g.offset(rect, AREA, 1.0, start);
        g.wait(start);
        assert_eq!(g.offset(rect, AREA, 1.0, start + ms(120)), hidden, "it stays where it starts");
        assert!(g.away(start + ms(120)) && !g.arriving(start + ms(120)));
        g.show(true, start + ms(120));
        assert_eq!(g.offset(rect, AREA, 1.0, start + ms(120)), hidden);
        assert_eq!(g.offset(rect, AREA, 1.0, start + ms(2000)), 0);
    }

    #[test]
    fn corners_pull_smoothly_and_only_nearby() {
        let corners = placement::corners(AREA, 260, 320, 1.0);
        let (cx, cy) = corners[3].1;
        assert_eq!(attract(&corners, 700, 400, 1.0), (700, 400), "elsewhere it follows the pointer exactly");
        assert_eq!(attract(&corners, cx, cy, 1.0), (cx, cy));
        let mut last = None;
        for d in 0..=90 {
            let (x, _) = attract(&corners, cx - d, cy, 1.0);
            assert!((cx - d..=cx).contains(&x), "towards the corner, never past it");
            if let Some(last) = last {
                let step: i32 = last - x;
                assert!((0..=2).contains(&step), "no jump entering or leaving the pull ({step} px at {d})");
            }
            last = Some(x);
        }
        assert!(attract(&corners, cx - 10, cy, 1.0).0 > cx - 10, "and it does pull");
    }
}
