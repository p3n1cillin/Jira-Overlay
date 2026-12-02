//! The motion engine: every animated value in the overlay goes through it.
//!
//! * Time is absolute (seconds), never "per frame", so a movement looks the
//!   same at 30, 60 or 144 Hz and after a dropped frame.
//! * Springs use the exact solution of the damped oscillator rather than
//!   stepping it, so they cannot blow up and do not depend on frame times.
//! * Retargeting starts from the value on screen (and, for springs, its
//!   velocity): an interrupted or reversed movement never jumps.
//! * [`follow`] asks for frames only while its value moves, and values
//!   nothing has drawn for a while are forgotten.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, Id, Pos2, Rect, Vec2};

// ── Values ───────────────────────────────────────────────────────────────

/// Something that can be animated, as up to four independent numbers.
pub trait Animate: Copy {
    fn parts(self) -> [f32; 4];
    fn from_parts(parts: [f32; 4]) -> Self;

    fn mix(self, to: Self, t: f32) -> Self {
        let (a, b) = (self.parts(), to.parts());
        Self::from_parts(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t))
    }
}

impl Animate for f32 {
    fn parts(self) -> [f32; 4] {
        [self, 0.0, 0.0, 0.0]
    }
    fn from_parts(p: [f32; 4]) -> Self {
        p[0]
    }
}

impl Animate for Vec2 {
    fn parts(self) -> [f32; 4] {
        [self.x, self.y, 0.0, 0.0]
    }
    fn from_parts(p: [f32; 4]) -> Self {
        Self::new(p[0], p[1])
    }
}

impl Animate for Pos2 {
    fn parts(self) -> [f32; 4] {
        [self.x, self.y, 0.0, 0.0]
    }
    fn from_parts(p: [f32; 4]) -> Self {
        Self::new(p[0], p[1])
    }
}

impl Animate for Rect {
    fn parts(self) -> [f32; 4] {
        [self.min.x, self.min.y, self.max.x, self.max.y]
    }
    fn from_parts(p: [f32; 4]) -> Self {
        Self::from_min_max(Pos2::new(p[0], p[1]), Pos2::new(p[2], p[3]))
    }
}

/// Premultiplied, so fading to transparent never passes through a dark edge.
impl Animate for Color32 {
    fn parts(self) -> [f32; 4] {
        self.to_array().map(f32::from)
    }
    fn from_parts(p: [f32; 4]) -> Self {
        let [r, g, b, a] = p.map(|v| v.round().clamp(0.0, 255.0) as u8);
        Self::from_rgba_premultiplied(r, g, b, a)
    }
}

// ── Easing ───────────────────────────────────────────────────────────────

/// A timing curve over `0..=1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    /// CSS-style control points; `y` may leave `0..=1` (controlled overshoot).
    Bezier(f32, f32, f32, f32),
}

impl Easing {
    /// Leaving: under way from its first frame, because someone just closed
    /// it (a slow start reads as lag), then eases away.
    pub const LEAVE: Self = Self::Bezier(0.25, 0.4, 0.45, 1.0);
    /// Fading in. [`Self::OUT`] covers a third of the way in its first
    /// frame: crisp for a position, but a visible pop for opacity.
    pub const FADE: Self = Self::Bezier(0.3, 0.3, 0.4, 1.0);
    /// Picking up speed.
    pub const IN: Self = Self::Bezier(0.4, 0.0, 1.0, 1.0);
    /// Arriving: fast response, soft landing.
    pub const OUT: Self = Self::Bezier(0.16, 1.0, 0.3, 1.0);
    /// Moving between two places that both stay on screen.
    pub const IN_OUT: Self = Self::Bezier(0.65, 0.0, 0.35, 1.0);
    /// Colours and opacity.
    pub const STANDARD: Self = Self::Bezier(0.2, 0.0, 0.0, 1.0);

    pub fn at(self, t: f32) -> f32 {
        let t = if t.is_nan() { 1.0 } else { t.clamp(0.0, 1.0) };
        match self {
            Self::Linear => t,
            _ if t <= 0.0 || t >= 1.0 => t,
            Self::Bezier(x1, y1, x2, y2) => {
                let axis = |a: f32, b: f32, s: f32| {
                    let r = 1.0 - s;
                    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
                };
                // x(s) never decreases for x1, x2 in 0..=1: bisection always
                // finds s, whatever the slope (Newton stalls on flat curves).
                let (x1, x2) = (x1.clamp(0.0, 1.0), x2.clamp(0.0, 1.0));
                let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
                for _ in 0..22 {
                    let mid = (lo + hi) / 2.0;
                    if axis(x1, x2, mid) < t { lo = mid } else { hi = mid }
                }
                axis(y1, y2, (lo + hi) / 2.0)
            }
        }
    }
}

/// How one change is timed: a curve over `seconds`, after `delay`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub delay: f32,
    pub seconds: f32,
    pub easing: Easing,
}

impl Timing {
    pub const fn new(seconds: f32, easing: Easing) -> Self {
        Self { delay: 0.0, seconds, easing }
    }

    pub const fn after(self, delay: f32) -> Self {
        Self { delay, ..self }
    }

    pub fn end(self) -> f32 {
        self.delay.max(0.0) + self.seconds.max(0.0)
    }

    /// Eased progress `elapsed` seconds after the start.
    pub fn at(self, elapsed: f64) -> f32 {
        let run = elapsed - f64::from(self.delay.max(0.0));
        if run < 0.0 {
            0.0
        } else if self.seconds <= 0.0 {
            1.0
        } else {
            self.easing.at((run / f64::from(self.seconds)) as f32)
        }
    }
}

// ── Springs ──────────────────────────────────────────────────────────────

/// A damped spring. Build one with [`Spring::new`] (physical values) or
/// [`Spring::response`] (how long it takes and how much it bounces).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl Spring {
    /// Values that could never settle are raised to ones that do.
    pub fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        let sane = |v: f32, least: f32| if v.is_finite() { v.max(least) } else { least };
        let (stiffness, mass) = (sane(stiffness, 1.0), sane(mass, 0.01));
        let least = 0.2 * (stiffness * mass).sqrt(); // a damping ratio of 0.1
        Self { stiffness, damping: sane(damping, least), mass }
    }

    /// `seconds`: one undamped period (roughly how long it takes to
    /// arrive); `ratio`: 1 arrives without overshoot (critically damped),
    /// less overshoots a little, more is slower.
    pub fn response(seconds: f32, ratio: f32) -> Self {
        let omega = std::f32::consts::TAU / seconds.max(0.01);
        Self::new(omega * omega, 2.0 * ratio * omega, 1.0)
    }

    pub fn ratio(self) -> f32 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }

    /// Offset from the target and velocity, `t` seconds after `offset` and
    /// `velocity`. Exact for any `t`, however long.
    pub fn solve(self, offset: f32, velocity: f32, t: f64) -> (f32, f32) {
        let (x, v, t) = (f64::from(offset), f64::from(velocity), t.max(0.0));
        let w = (f64::from(self.stiffness) / f64::from(self.mass)).sqrt();
        let z = f64::from(self.damping) / (2.0 * (f64::from(self.stiffness) * f64::from(self.mass)).sqrt());
        let (x, v) = if (z - 1.0).abs() < 1e-4 {
            let b = v + w * x;
            let e = (-w * t).exp();
            (e * (x + b * t), e * (b - w * (x + b * t)))
        } else if z < 1.0 {
            let d = w * (1.0 - z * z).sqrt();
            let b = (v + z * w * x) / d;
            let e = (-z * w * t).exp();
            let (sin, cos) = (d * t).sin_cos();
            (e * (x * cos + b * sin), e * ((b * d - z * w * x) * cos - (x * d + z * w * b) * sin))
        } else {
            let s = (z * z - 1.0).sqrt();
            let (r1, r2) = (-w * (z - s), -w * (z + s));
            let b = (v - r1 * x) / (r2 - r1);
            let a = x - b;
            let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
            (a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
        };
        (x as f32, v as f32)
    }
}

// ── One moving value ─────────────────────────────────────────────────────

/// How a value gets to its next target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drive {
    /// Be there at once.
    Cut,
    Ease(Timing),
    Spring(Spring),
}

/// A value on its way somewhere. Ask for it with [`Motion::value`].
#[derive(Clone, Copy, Debug)]
pub struct Motion<T> {
    from: T,
    to: T,
    /// Units per second at `began` (springs only).
    velocity: [f32; 4],
    began: f64,
    drive: Drive,
    /// Close enough to the target to stop, in the value's own units.
    rest: f32,
}

impl<T: Animate> Motion<T> {
    /// At rest at `value`; `rest` is a difference nobody could see (half a
    /// pixel, 1/500 of an opacity).
    pub fn new(value: T, rest: f32) -> Self {
        Self { from: value, to: value, velocity: [0.0; 4], began: 0.0, drive: Drive::Cut, rest: rest.max(1e-6) }
    }

    pub fn target(&self) -> T {
        self.to
    }

    fn state(&self, now: f64) -> ([f32; 4], [f32; 4]) {
        let (from, to, t) = (self.from.parts(), self.to.parts(), (now - self.began).max(0.0));
        match self.drive {
            Drive::Cut => (to, [0.0; 4]),
            Drive::Ease(timing) => {
                let k = timing.at(t);
                let at = |k: f32, i: usize| if k >= 1.0 { to[i] } else { from[i] + (to[i] - from[i]) * k };
                // The slope, so a spring can take over a curve mid-flight.
                let h = 1e-3;
                let back = t.min(h);
                let slope = if t >= f64::from(timing.end()) {
                    0.0
                } else {
                    (timing.at(t + h) - timing.at(t - back)) / (h + back) as f32
                };
                (std::array::from_fn(|i| at(k, i)), std::array::from_fn(|i| (to[i] - from[i]) * slope))
            }
            Drive::Spring(spring) => {
                let (mut x, mut v) = ([0.0; 4], [0.0; 4]);
                for i in 0..4 {
                    let (offset, velocity) = spring.solve(from[i] - to[i], self.velocity[i], t);
                    (x[i], v[i]) = (to[i] + offset, velocity);
                }
                (x, v)
            }
        }
    }

    pub fn value(&self, now: f64) -> T {
        if self.moving(now) { T::from_parts(self.state(now).0) } else { self.to }
    }

    /// Units per second now (zero at rest).
    pub fn velocity(&self, now: f64) -> [f32; 4] {
        if self.moving(now) { self.state(now).1 } else { [0.0; 4] }
    }

    pub fn moving(&self, now: f64) -> bool {
        match self.drive {
            Drive::Cut => false,
            Drive::Ease(timing) => now - self.began < f64::from(timing.end()),
            Drive::Spring(_) => {
                let (x, v) = self.state(now);
                let to = self.to.parts();
                // Slow as well as close: passing through the target is not
                // arriving. 20 rests a second is under half a rest per frame.
                (0..4).any(|i| (x[i] - to[i]).abs() > self.rest || v[i].abs() > self.rest * 20.0)
            }
        }
    }

    /// Head for `to`, from the value (and speed) it has now. The same
    /// target again changes nothing, so this can be called every frame.
    pub fn go(&mut self, to: T, drive: Drive, now: f64) {
        if self.to.parts() == to.parts() && (drive != Drive::Cut || !self.moving(now)) {
            return;
        }
        let (value, velocity) = (self.value(now), self.velocity(now));
        *self = Self { from: value, to, velocity, began: now, drive, rest: self.rest };
    }

    /// As [`Self::go`], thrown with `velocity` (a released drag).
    pub fn fling(&mut self, to: T, velocity: T, spring: Spring, now: f64) {
        let value = self.value(now);
        *self = Self {
            from: value,
            to,
            velocity: velocity.parts(),
            began: now,
            drive: Drive::Spring(spring),
            rest: self.rest,
        };
    }

    /// Stop exactly where it is now.
    pub fn cancel(&mut self, now: f64) {
        *self = Self::new(self.value(now), self.rest);
    }
}

// ── Compositions ─────────────────────────────────────────────────────────

/// Values at points in time, each reached along its own curve.
#[derive(Clone, Debug)]
pub struct Keyframes<T> {
    first: T,
    frames: Vec<(T, Timing)>,
}

impl<T: Animate> Keyframes<T> {
    pub fn new(first: T) -> Self {
        Self { first, frames: Vec::new() }
    }

    /// Then reach `value` (a delay holds the previous one first).
    pub fn to(mut self, value: T, timing: Timing) -> Self {
        self.frames.push((value, timing));
        self
    }

    pub fn seconds(&self) -> f32 {
        self.frames.iter().map(|(_, t)| t.end()).sum()
    }

    pub fn at(&self, elapsed: f64) -> T {
        let (mut from, mut left) = (self.first, elapsed);
        for (to, timing) in &self.frames {
            if left < f64::from(timing.end()) {
                return from.mix(*to, timing.at(left));
            }
            left -= f64::from(timing.end());
            from = *to;
        }
        from
    }
}

/// Lays out changes one after another ([`Timeline::then`]) or together
/// ([`Timeline::with`]). Each returns a [`Timing`] measured from the
/// timeline's own start.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timeline {
    start: f32,
    end: f32,
}

impl Timeline {
    /// Starts once everything so far has finished.
    pub fn then(&mut self, timing: Timing) -> Timing {
        self.start = self.end;
        self.with(timing)
    }

    /// Starts together with the previous change.
    pub fn with(&mut self, timing: Timing) -> Timing {
        let placed = timing.after(self.start + timing.delay.max(0.0));
        self.end = self.end.max(placed.end());
        placed
    }

    pub fn seconds(self) -> f32 {
        self.end
    }
}

/// The delay before item `index` of `count` starts: `step` apart, squeezed
/// so that the last one never starts more than `most` after the first.
pub fn stagger(index: usize, count: usize, step: f32, most: f32) -> f32 {
    let gaps = count.saturating_sub(1).max(1) as f32;
    index.min(count.saturating_sub(1)) as f32 * step.max(0.0).min(most.max(0.0) / gaps)
}

// ── Values that follow the interface's state ─────────────────────────────

/// Seconds after which a value nothing draws any more is forgotten.
const FORGET: f64 = 10.0;

struct Entry {
    motion: Motion<[f32; 4]>,
    seen: f64,
}

impl Animate for [f32; 4] {
    fn parts(self) -> [f32; 4] {
        self
    }
    fn from_parts(parts: [f32; 4]) -> Self {
        parts
    }
}

#[derive(Default)]
struct Registry {
    entries: HashMap<Id, Entry>,
    swept: f64,
}

fn registry(ctx: &egui::Context) -> Arc<Mutex<Registry>> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Registry>>>(Id::NULL).clone())
}

/// The value of `id` on its way to `target`. First seen, it is already
/// there. Asks for another frame only while it moves.
///
/// A shared element is the same `id` with its new place (a [`Rect`]) as the
/// target: it travels there from wherever it was last drawn. Use an `id` for
/// one thing in one window, because places are relative to their window.
pub fn follow<T: Animate>(ctx: &egui::Context, id: Id, target: T, rest: f32, drive: Drive) -> T {
    follow_from(ctx, id, target, target, rest, drive)
}

/// As [`follow`], but coming in from `initial` when first seen.
pub fn follow_from<T: Animate>(ctx: &egui::Context, id: Id, initial: T, target: T, rest: f32, drive: Drive) -> T {
    let now = ctx.input(|i| i.time);
    let registry = registry(ctx);
    let (value, moving) = {
        let mut r = registry.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if now - r.swept > FORGET {
            r.swept = now;
            r.entries.retain(|_, e| now - e.seen <= FORGET);
        }
        let new = || Entry { motion: Motion::new(initial.parts(), rest), seen: now };
        let entry = r.entries.entry(id).or_insert_with(new);
        entry.seen = now;
        entry.motion.go(target.parts(), drive, now);
        (entry.motion.value(now), entry.motion.moving(now))
    };
    if moving {
        ctx.request_repaint();
    }
    T::from_parts(value)
}

/// How many values are being kept (diagnostics and tests).
pub fn tracked(ctx: &egui::Context) -> usize {
    registry(ctx).lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entries.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EASE: Drive = Drive::Ease(Timing::new(0.2, Easing::IN_OUT));

    #[test]
    fn curves_start_and_end_exactly_and_never_go_backwards() {
        for easing in
            [Easing::Linear, Easing::LEAVE, Easing::FADE, Easing::IN, Easing::OUT, Easing::IN_OUT, Easing::STANDARD]
        {
            assert_eq!((easing.at(0.0), easing.at(1.0)), (0.0, 1.0));
            assert_eq!((easing.at(-5.0), easing.at(5.0), easing.at(f32::NAN)), (0.0, 1.0, 1.0));
            let mut last = 0.0;
            for i in 0..=1000 {
                let v = easing.at(i as f32 / 1000.0);
                assert!(v >= last - 1e-5, "{easing:?} at {i}");
                last = v;
            }
        }
        assert!((Easing::Bezier(0.25, 0.1, 0.25, 1.0).at(0.5) - 0.8024).abs() < 1e-3, "CSS `ease` at half time");
        assert!(Easing::IN.at(0.3) < 0.3 && Easing::OUT.at(0.3) > 0.7);
        assert!((Easing::IN_OUT.at(0.5) - 0.5).abs() < 1e-3);
        let overshoot = Easing::Bezier(0.34, 1.4, 0.64, 1.0);
        let peak = (0..100).map(|i| overshoot.at(i as f32 / 100.0)).fold(0.0, f32::max);
        assert!((1.01..1.2).contains(&peak), "a little past the target, on purpose: {peak}");
    }

    #[test]
    fn springs_match_the_physics_at_every_damping() {
        for ratio in [0.3, 0.8, 0.99995, 1.0, 1.5, 3.0] {
            let s = Spring::response(0.4, ratio);
            assert!((s.ratio() - ratio).abs() < 1e-3);
            // A very fine numerical integration of the same spring.
            let (mut x, mut v, dt) = (100.0_f64, -300.0_f64, 1e-6);
            for _ in 0..250_000 {
                v += (-f64::from(s.stiffness) * x - f64::from(s.damping) * v) / f64::from(s.mass) * dt;
                x += v * dt;
            }
            let (ex, ev) = s.solve(100.0, -300.0, 0.25);
            assert!((f64::from(ex) - x).abs() < 0.05 && (f64::from(ev) - v).abs() < 1.5, "{ratio}: {ex} {x}, {ev} {v}");
        }
    }

    #[test]
    fn springs_do_not_depend_on_the_frame_rate() {
        for ratio in [0.7, 1.0, 1.6] {
            let s = Spring::response(0.35, ratio);
            let (want, _) = s.solve(200.0, 900.0, 0.2);
            for frames in [1, 6, 12, 24, 29] {
                let (mut x, mut v) = (200.0, 900.0);
                for _ in 0..frames {
                    (x, v) = s.solve(x, v, 0.2 / f64::from(frames));
                }
                assert!((x - want).abs() < 0.02, "{ratio} in {frames} frames: {x} {want}");
            }
        }
    }

    #[test]
    fn only_underdamped_springs_overshoot_and_all_of_them_settle() {
        let lowest = |s: Spring| (0..2000).map(|i| s.solve(1.0, 0.0, f64::from(i) / 1000.0).0).fold(1.0, f32::min);
        assert!(lowest(Spring::response(0.4, 1.0)) >= -1e-4, "critically damped");
        assert!(lowest(Spring::response(0.4, 1.5)) >= -1e-4, "overdamped");
        assert!((-0.1..-0.001).contains(&lowest(Spring::response(0.4, 0.8))), "a controlled overshoot");
        for s in [Spring::new(0.0, 0.0, 0.0), Spring::new(f32::NAN, -1.0, f32::INFINITY), Spring::new(1e6, 0.0, 1.0)] {
            let (x, v) = s.solve(1.0, 1.0, 600.0);
            assert!(x.abs() < 1e-3 && v.abs() < 1e-3, "{s:?}: {x} {v}");
        }
    }

    #[test]
    fn an_interrupted_value_carries_on_from_where_it_is() {
        let drives = [EASE, Drive::Spring(Spring::response(0.3, 0.8)), Drive::Spring(Spring::response(0.3, 1.0))];
        for first in drives {
            for second in drives {
                for ms in (0..400).step_by(13) {
                    let now = 5.0 + f64::from(ms) / 1000.0;
                    let mut m = Motion::new(0.0_f32, 0.01);
                    m.go(100.0, first, 5.0);
                    let (before, speed) = (m.value(now), m.velocity(now)[0]);
                    m.go(0.0, second, now);
                    assert!((m.value(now) - before).abs() < 0.05, "{ms} ms: {before} then {}", m.value(now));
                    if let Drive::Spring(_) = second {
                        let after = m.velocity(now)[0];
                        assert!((after - speed).abs() < 1.0, "{ms} ms: keeps its speed, {speed} then {after}");
                    }
                    assert!(!m.moving(now + 5.0) && m.value(now + 5.0) == 0.0, "{ms} ms: and still arrives");
                }
            }
        }
    }

    #[test]
    fn asking_for_the_same_target_never_restarts_it() {
        let (mut once, mut often) = (Motion::new(0.0_f32, 0.01), Motion::new(0.0_f32, 0.01));
        once.go(10.0, EASE, 0.0);
        for i in 0..30 {
            let now = f64::from(i) / 100.0;
            often.go(10.0, EASE, now);
            assert_eq!(once.value(now), often.value(now));
        }
        once.go(0.0, EASE, 1.0);
        once.go(0.0, Drive::Cut, 1.1);
        assert!(!once.moving(1.1) && once.value(1.1) == 0.0, "switching motion off finishes it at once");
    }

    #[test]
    fn a_fling_keeps_the_throw_and_cancel_stops_dead() {
        let mut m = Motion::new(Vec2::ZERO, 0.5);
        m.fling(Vec2::new(100.0, 0.0), Vec2::new(0.0, 800.0), Spring::response(0.4, 1.0), 0.0);
        assert!(m.value(0.03).y > 10.0, "it first carries on the way it was thrown: {:?}", m.value(0.03));
        assert_eq!(m.value(5.0), Vec2::new(100.0, 0.0), "and lands exactly on its target");
        let at = m.value(0.05);
        m.cancel(0.05);
        assert!(!m.moving(0.05) && m.value(9.0) == at && m.target() == at);
    }

    #[test]
    fn colours_and_rectangles_animate_and_land_exactly() {
        let (red, clear) = (Color32::from_rgb(200, 0, 0), Color32::TRANSPARENT);
        assert_eq!(red.mix(clear, 0.5), Color32::from_rgba_premultiplied(100, 0, 0, 128), "never a dark fringe");
        let spring = Drive::Spring(Spring::response(0.2, 0.5));
        let mut m = Motion::new(Color32::WHITE, 0.5);
        m.go(red, spring, 0.0);
        assert_eq!(m.value(4.0), red);
        let (a, b) = (
            Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0)),
            Rect::from_min_size(Pos2::new(50.0, 20.0), Vec2::new(30.0, 8.0)),
        );
        let mut m = Motion::new(a, 0.1);
        m.go(b, EASE, 0.0);
        let mid = m.value(0.1);
        assert!(mid.min.x > a.min.x && mid.min.x < b.min.x && mid.width() > a.width() && mid.width() < b.width());
        assert_eq!(m.value(1.0), b);
    }

    #[test]
    fn sequences_groups_staggers_and_keyframes() {
        let mut t = Timeline::default();
        let out = t.then(Timing::new(0.08, Easing::IN));
        let slide = t.then(Timing::new(0.2, Easing::IN_OUT));
        let fade = t.with(Timing::new(0.1, Easing::OUT).after(0.05));
        let last = t.then(Timing::new(0.1, Easing::OUT));
        assert_eq!((out.delay, slide.delay), (0.0, 0.08));
        assert!((fade.delay - 0.13).abs() < 1e-6, "together with the slide, plus its own delay");
        assert!((last.delay - 0.28).abs() < 1e-6 && (t.seconds() - 0.38).abs() < 1e-6, "after the longest of the two");
        assert_eq!((slide.at(0.05), slide.at(0.5)), (0.0, 1.0));

        assert_eq!(stagger(0, 5, 0.02, 0.2), 0.0);
        assert!((stagger(3, 5, 0.02, 0.2) - 0.06).abs() < 1e-6);
        assert!(stagger(99, 100, 0.03, 0.15) <= 0.1501, "a long list never makes you wait");
        assert_eq!((stagger(0, 0, 0.02, 0.2), stagger(7, 1, 0.02, 0.2)), (0.0, 0.0));

        let k = Keyframes::new(0.0_f32)
            .to(1.0, Timing::new(0.1, Easing::OUT))
            .to(0.5, Timing::new(0.1, Easing::Linear).after(0.2));
        assert!((k.seconds() - 0.4).abs() < 1e-6);
        assert_eq!((k.at(-1.0), k.at(0.0), k.at(0.15), k.at(9.0)), (0.0, 0.0, 1.0, 0.5));
        assert!((k.at(0.35) - 0.75).abs() < 1e-3);
    }

    /// One frame at `time`; returns what `ui` returns and whether another
    /// frame was asked for at once.
    fn frame<R>(ctx: &egui::Context, time: f64, ui: impl Fn(&egui::Context) -> R) -> (R, bool) {
        let mut result = None;
        let input = egui::RawInput { time: Some(time), ..Default::default() };
        let mut output = ctx.run_ui(input, |root| result = Some(ui(root.ctx())));
        output.textures_delta.clear();
        let again = output.viewport_output.values().any(|v| v.repaint_delay.is_zero());
        (result.expect("the frame ran"), again)
    }

    #[test]
    fn following_asks_for_frames_only_while_it_moves() {
        let ctx = egui::Context::default();
        let id = Id::unique("value");
        let draw = |time: f64, target: f32| frame(&ctx, time, |ctx| follow(ctx, id, target, 0.01, EASE));
        for i in 0..5 {
            draw(f64::from(i) * 0.1, 3.0); // egui's own first frames
        }
        assert_eq!(draw(1.0, 3.0), (3.0, false), "at rest: no frames");
        assert_eq!(draw(1.1, 9.0), (3.0, true), "a change starts from what is shown");
        let (mid, again) = draw(1.2, 9.0);
        assert!(mid > 3.0 && mid < 9.0 && again);
        let (back, _) = draw(1.2, 3.0);
        assert!((back - mid).abs() < 1e-3, "reversed without a jump: {mid} then {back}");
        assert_eq!(draw(2.0, 3.0).0, 3.0);
        draw(2.1, 3.0);
        assert_eq!(draw(2.2, 3.0), (3.0, false), "and quiet again once it lands");
        let cut = frame(&ctx, 2.3, |ctx| follow(ctx, id, 50.0, 0.01, Drive::Cut)).0;
        assert_eq!(cut, 50.0, "with motion off it is there at once");
    }

    #[test]
    fn values_nothing_draws_any_more_are_forgotten() {
        let ctx = egui::Context::default();
        for i in 0..500_u32 {
            let time = f64::from(i);
            frame(&ctx, time, |ctx| {
                follow(ctx, Id::unique("kept"), 1.0_f32, 0.01, EASE);
                follow_from(ctx, Id::unique(("ticket", i)), 0.0_f32, 1.0, 0.01, EASE)
            });
            assert!(tracked(&ctx) < 30, "{} values after {i} s", tracked(&ctx));
        }
    }
}
