//! How the compact view changes size: the old text fades out where it is,
//! the bare panel resizes, then the new text fades in, rising slightly.
//!
//! Windows shows a resized window at its new place before the app's next
//! frame reaches the screen. With the overlay in a bottom corner, text
//! near its bottom then jumps for a moment at every step (measured: 8 px
//! growing, 6 px shrinking; pinning the footer, syncing to DWM and turning
//! vsync off did not help). So nothing but the header, which moves with
//! the window's top edge, is visible while the window changes size.

use std::time::{Duration, Instant};

use eframe::egui::{
    Color32, Context, LayerId, Pos2, Ui, emath::Rot2, emath::TSTransform, epaint, layers::ShapeIdx, vec2,
};

use crate::placement::{Rect, ease_in_out, ease_out, lerp_rect};

pub const OUT: Duration = Duration::from_millis(80);
pub const RESIZE: Duration = Duration::from_millis(160);
pub const IN: Duration = Duration::from_millis(150);
/// Frames painted at the new size before the text returns, and the wait's
/// limit (a size Windows adjusted never "matches").
pub const HOLD_FRAMES: u8 = 2;
pub const HOLD_MAX: Duration = Duration::from_millis(100);
/// How far (points) the new text rises as it fades in.
pub const RISE: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Out,
    Resize,
    Hold,
    In,
}

/// What to show below the header this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Text {
    /// The previous content, at this opacity.
    Old(f32),
    Hidden,
    /// The new content, this opaque and this far below its place (points).
    New(f32, f32),
}

#[derive(Clone, Copy, Debug)]
struct Run {
    phase: Phase,
    began: Instant,
    from: Rect,
    to: Rect,
    /// How opaque the old text was when it started to fade out.
    opacity: f32,
    frames: u8,
}

/// The compact view's change of content or size, if one is running.
#[derive(Clone, Copy, Debug, Default)]
pub struct Morph(Option<Run>);

fn progress(began: Instant, now: Instant, length: Duration) -> f32 {
    let length = length.as_secs_f32() * crate::profile::current().pace;
    if length <= 0.0 { 1.0 } else { (now.saturating_duration_since(began).as_secs_f32() / length).min(1.0) }
}

impl Morph {
    pub fn running(&self) -> bool {
        self.0.is_some()
    }

    pub fn phase(&self) -> Option<Phase> {
        self.0.map(|r| r.phase)
    }

    /// Where the window is heading.
    pub fn target(&self) -> Option<Rect> {
        self.0.map(|r| r.to)
    }

    /// The new content is not on show yet: clicks must not reach it.
    pub fn hides_text(&self) -> bool {
        self.phase().is_some_and(|p| p != Phase::In)
    }

    pub fn stop(&mut self) {
        self.0 = None;
    }

    /// The content changed, or needs the window at `to`; it is at
    /// `current`. A change already under way carries on from where it is.
    pub fn start(&mut self, current: Rect, to: Rect, now: Instant) {
        let fade = |opacity| Run { phase: Phase::Out, began: now, from: current, to, opacity, frames: 0 };
        self.0 = Some(match self.0 {
            None => fade(1.0),
            Some(r) if r.phase == Phase::In => fade(ease_out(progress(r.began, now, IN))),
            Some(r) if r.phase == Phase::Out => Run { to, ..r },
            // The text is hidden already: only the window has further to go.
            Some(r) if r.to == to => r,
            Some(r) => Run { phase: Phase::Resize, began: now, from: current, to, ..r },
        });
    }

    /// Advance to `now`: where the window belongs (if it should move) and
    /// what to show. `at_size`: this frame is painted at the final size.
    pub fn step(&mut self, now: Instant, at_size: bool) -> (Option<Rect>, Text) {
        let Some(mut r) = self.0 else { return (None, Text::New(1.0, 0.0)) };
        let mut rect = None;
        if r.phase == Phase::Out {
            let t = progress(r.began, now, OUT);
            if t < 1.0 {
                return (None, Text::Old(r.opacity * (1.0 - ease_out(t))));
            }
            // This frame is the first without text; the window moves from the next.
            (r.phase, r.began) = (if r.from == r.to { Phase::In } else { Phase::Resize }, now);
            self.0 = Some(r);
            return (
                None,
                if r.phase == Phase::In { Text::New(0.0, crate::profile::distance(RISE)) } else { Text::Hidden },
            );
        }
        if r.phase == Phase::Resize {
            let t = progress(r.began, now, RESIZE);
            rect = Some(if t < 1.0 { lerp_rect(r.from, r.to, ease_in_out(t)) } else { r.to });
            if t >= 1.0 {
                (r.phase, r.began, r.frames) = (Phase::Hold, now, 0);
            }
            self.0 = Some(r);
            return (rect, Text::Hidden);
        }
        if r.phase == Phase::Hold {
            r.frames = r.frames.saturating_add(u8::from(at_size));
            if r.frames < HOLD_FRAMES && progress(r.began, now, HOLD_MAX) < 1.0 {
                self.0 = Some(r);
                return (rect, Text::Hidden);
            }
            (r.phase, r.began) = (Phase::In, now);
            self.0 = Some(r);
        }
        let t = progress(r.began, now, IN);
        if t >= 1.0 {
            self.0 = None;
        }
        let shown = ease_out(t);
        (rect, Text::New(shown, crate::profile::distance(RISE) * (1.0 - shown)))
    }
}

/// The painted content below the header, kept so it can fade out after
/// what it showed is gone.
#[derive(Clone, Default)]
pub struct Painted(Vec<epaint::ClippedShape>);

impl Painted {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Everything `ui`'s layer has painted so far.
    pub fn of(ui: &Ui) -> Self {
        Self(ui.ctx().graphics_mut(|g| g.entry(ui.layer_id()).all_entries().cloned().collect()))
    }

    /// Paint it again, as it was.
    pub fn paint(&self, ui: &Ui) {
        ui.ctx().graphics_mut(|g| {
            let list = g.entry(ui.layer_id());
            for shape in &self.0 {
                list.add(shape.clip_rect, shape.shape.clone());
            }
        });
    }
}

fn fade(shape: &mut epaint::ClippedShape, opacity: f32) {
    epaint::shape_transform::adjust_colors(&mut shape.shape, move |color| {
        if *color != Color32::PLACEHOLDER {
            *color = color.gamma_multiply(opacity);
        }
    });
}

/// Turn the lines and polygons `layer` painted since `start` by `angle`
/// (radians, clockwise) about `centre`: what icons are made of. Circles
/// turn about their own middle only.
pub fn turn_lines(ctx: &Context, layer: LayerId, start: ShapeIdx, centre: Pos2, angle: f32) {
    let rotation = Rot2::from_angle(angle);
    let turn = |p: &mut Pos2| *p = centre + rotation * (*p - centre);
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        let end = list.next_idx();
        for i in start.0..end.0 {
            list.mutate_shape(ShapeIdx(i), |shape| match &mut shape.shape {
                epaint::Shape::Path(path) => path.points.iter_mut().for_each(turn),
                epaint::Shape::LineSegment { points, .. } => points.iter_mut().for_each(turn),
                epaint::Shape::Circle(circle) => turn(&mut circle.center),
                _ => {}
            });
        }
    });
}

/// Where in `layer` the next shape goes.
pub fn mark(ctx: &Context, layer: LayerId) -> ShapeIdx {
    ctx.graphics_mut(|g| g.entry(layer).next_idx())
}

/// Make what `layer` painted since `start` look like `text` says, and keep
/// the new content in `kept` for the next fade-out once it shows.
pub fn apply(ctx: &Context, layer: LayerId, start: ShapeIdx, text: Text, kept: &mut Painted) {
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        let end = list.next_idx();
        match text {
            Text::New(opacity, below) => {
                if below > 0.0 {
                    list.transform_range(start, end, TSTransform::from_translation(vec2(0.0, below)));
                }
                kept.0.clear();
                kept.0.extend(list.all_entries().skip(start.0).cloned());
                if opacity < 1.0 {
                    (start.0..end.0).for_each(|i| list.mutate_shape(ShapeIdx(i), |s| fade(s, opacity)));
                }
            }
            Text::Old(_) | Text::Hidden => {
                (start.0..end.0).for_each(|i| list.reset_shape(ShapeIdx(i)));
                if let Text::Old(opacity) = text {
                    for old in &kept.0 {
                        let mut old = old.clone();
                        fade(&mut old, opacity);
                        list.add(old.clip_rect, old.shape);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const TALL: Rect = Rect { x: 10, y: 100, w: 260, h: 500 };
    const SHORT: Rect = Rect { x: 10, y: 400, w: 260, h: 200 };

    /// Every millisecond until it ends: (ms, window, text).
    fn play(m: &mut Morph, start: Instant, from_ms: u64, mut rect: Rect) -> Vec<(u64, Rect, Text)> {
        let mut seen = Vec::new();
        for ms in from_ms..from_ms + 1000 {
            let at_size = m.target() == Some(rect);
            let (moved, text) = m.step(start + Duration::from_millis(ms), at_size);
            rect = moved.unwrap_or(rect);
            seen.push((ms, rect, text));
            if !m.running() {
                return seen;
            }
        }
        panic!("it never ended");
    }

    #[test]
    fn text_is_never_visible_while_the_window_changes_size() {
        for (from, to) in [(TALL, SHORT), (SHORT, TALL)] {
            let (mut m, start) = (Morph::default(), Instant::now());
            m.start(from, to, start);
            let seen = play(&mut m, start, 0, from);
            for w in seen.windows(2) {
                if w[0].1 != w[1].1 {
                    assert_eq!((w[0].2, w[1].2), (Text::Hidden, Text::Hidden), "moving at {} ms", w[1].0);
                }
                assert!((w[1].1.h - w[0].1.h) * (to.h - from.h).signum() >= 0, "one direction only");
                assert_eq!(w[1].1.y + w[1].1.h, from.y + from.h, "the bottom edge stays put");
            }
            for (ms, rect, text) in &seen {
                match text {
                    Text::Old(_) => assert_eq!(*rect, from, "{ms} ms: the old text only at the old size"),
                    Text::New(..) => assert_eq!(*rect, to, "{ms} ms: the new text only at the new size"),
                    Text::Hidden => {}
                }
            }
            assert_eq!(seen.last().unwrap().2, Text::New(1.0, 0.0), "fully shown and in its place");
            assert!(seen.last().unwrap().0 <= 400, "quick: {} ms", seen.last().unwrap().0);
        }
    }

    #[test]
    fn changes_follow_the_profiles_pace_and_distance() {
        use crate::profile::{self, Choice, Effects, Environment, Profile};
        let lasts = |choice: Choice| {
            profile::apply(Effects::resolve(choice, Environment::FULL));
            let (mut m, start) = (Morph::default(), Instant::now());
            m.start(TALL, SHORT, start);
            let seen = play(&mut m, start, 0, TALL);
            let rise = seen.iter().map(|s| if let Text::New(_, below) = s.2 { below } else { 0.0 });
            (seen.last().unwrap().0, rise.fold(0.0, f32::max))
        };
        let of = |profile| Choice { profile, ..Choice::default() };
        let (minimal, balanced, premium) =
            (lasts(of(Profile::Minimal)), lasts(of(Profile::Balanced)), lasts(of(Profile::Premium)));
        assert!(minimal.0 < balanced.0 && balanced.0 < premium.0, "{minimal:?} {balanced:?} {premium:?}");
        assert!(minimal.1 < balanced.1 && balanced.1 < premium.1, "{minimal:?} {balanced:?} {premium:?}");
        assert!(lasts(Choice { speed: "Faster", ..Choice::default() }).0 < balanced.0);
        profile::apply(Effects::default());
    }

    #[test]
    fn the_same_size_only_crossfades() {
        let (mut m, start) = (Morph::default(), Instant::now());
        m.start(TALL, TALL, start);
        let seen = play(&mut m, start, 0, TALL);
        assert!(seen.iter().all(|(_, rect, text)| *rect == TALL && *text != Text::Hidden));
        assert!(seen.last().unwrap().0 <= 235);
    }

    #[test]
    fn switching_back_mid_change_never_jumps() {
        for at in (0..400u64).step_by(7) {
            let (mut m, start) = (Morph::default(), Instant::now());
            m.start(TALL, SHORT, start);
            let (mut rect, mut text) = (TALL, Text::Old(1.0));
            for ms in 0..=at {
                let at_size = m.target() == Some(rect);
                let (moved, t) = m.step(start + Duration::from_millis(ms), at_size);
                (rect, text) = (moved.unwrap_or(rect), t);
            }
            m.start(rect, TALL, start + Duration::from_millis(at));
            let seen = play(&mut m, start, at, rect);
            let opacity = |t: Text| match t {
                Text::Old(o) | Text::New(o, _) => o,
                Text::Hidden => 0.0,
            };
            assert!((opacity(seen[0].2) - opacity(text)).abs() < 0.05, "{at} ms: {text:?} then {:?}", seen[0].2);
            assert!((seen[0].1.h - rect.h).abs() <= 1, "{at} ms");
            assert_eq!(seen.last().unwrap().1, TALL);
            for w in seen.windows(2).filter(|w| w[0].1 != w[1].1) {
                assert_eq!(w[1].2, Text::Hidden, "{at} ms: still no text while moving");
            }
        }
    }

    #[test]
    fn what_is_painted_below_the_header_follows_the_text() {
        use eframe::egui::{self, Shape};
        let ctx = Context::default();
        let mut kept = Painted::default();
        // Paint a header and one block below it; returns their (top, colour).
        let mut frame = |block: Color32, text: Text| {
            let mut seen = Vec::new();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
                let square = |y: f32| egui::Rect::from_min_size(egui::pos2(0.0, y), egui::Vec2::splat(10.0));
                let before = mark(&ctx, layer);
                ui.painter().rect_filled(square(0.0), 0.0, Color32::WHITE);
                let start = mark(&ctx, layer);
                ui.painter().rect_filled(square(50.0), 0.0, block);
                apply(&ctx, layer, start, text, &mut kept);
                seen = ctx.graphics_mut(|g| {
                    let shapes = g.entry(layer).all_entries().skip(before.0);
                    let rects = shapes.filter_map(|s| if let Shape::Rect(r) = &s.shape { Some(r) } else { None });
                    rects.map(|r| (r.rect.top(), r.fill)).collect()
                });
            });
            output.textures_delta.clear();
            seen
        };
        let (red, blue, header) = (Color32::RED, Color32::BLUE, (0.0, Color32::WHITE));
        assert_eq!(frame(red, Text::New(1.0, 0.0)), [header, (50.0, red)]);
        assert_eq!(frame(blue, Text::Old(0.5)), [header, (50.0, red.gamma_multiply(0.5))], "the old block, fading");
        assert_eq!(frame(blue, Text::Hidden), [header], "only the header");
        assert_eq!(frame(blue, Text::New(0.5, 4.0)), [header, (54.0, blue.gamma_multiply(0.5))], "the new one, rising");
        assert_eq!(frame(red, Text::Old(1.0)), [header, (54.0, blue)], "changed again: it fades from where it was");
    }

    #[test]
    fn a_size_windows_adjusted_does_not_hide_the_text_for_long() {
        let (mut m, start) = (Morph::default(), Instant::now());
        m.start(TALL, SHORT, start);
        let mut ms = 0;
        while m.running() {
            m.step(start + Duration::from_millis(ms), false);
            ms += 1;
            assert!(ms < 520);
        }
    }
}
