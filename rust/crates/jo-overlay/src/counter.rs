//! Live numbers that roll to their new value.
//!
//! Only digits that changed move: up for an increase, down for a decrease.
//! Every number drawn is one the data really had (the old value giving way
//! to the new one), never one counted through on the way, and what screen
//! readers get is always the current value.

use std::collections::BTreeMap;

use eframe::egui::{Align2, Color32, Context, FontId, Id, Painter, Pos2, Rect, pos2};

use crate::motion;
use crate::profile::{Token, token};
use crate::{theme, widgets};

/// The values a number has had, as places on a reel: the next one up for
/// an increase, the one below for a decrease.
#[derive(Clone, Debug, PartialEq)]
struct Reel {
    value: u64,
    place: i32,
    texts: BTreeMap<i32, String>,
    /// Which way it last changed.
    rose: bool,
}

impl Reel {
    fn new(value: u64, text: &str) -> Self {
        Self { value, place: 0, texts: BTreeMap::from([(0, text.to_owned())]), rose: true }
    }

    /// Move to `value`; `offset` is where the reel is drawn now, so that
    /// everything from there to the new place is kept.
    fn turn(&mut self, value: u64, text: &str, offset: f32) {
        if value != self.value {
            self.rose = value > self.value;
            self.place += if self.rose { 1 } else { -1 };
            self.value = value;
        }
        if self.texts.get(&self.place).is_none_or(|t| t != text) {
            self.texts.insert(self.place, text.to_owned());
        }
        let (low, high) = ((offset.floor() as i32).min(self.place), (offset.ceil() as i32).max(self.place));
        self.texts.retain(|place, _| (low..=high).contains(place));
    }

    fn text(&self, place: i32) -> &str {
        self.texts.get(&place).or_else(|| self.texts.get(&self.place)).map_or("", String::as_str)
    }
}

/// `a` and `b` paired from the right, as numbers line up.
fn pairs(a: &str, b: &str) -> Vec<(Option<char>, Option<char>)> {
    let (mut a, mut b) = (a.chars().rev(), b.chars().rev());
    std::iter::from_fn(|| match (a.next(), b.next()) {
        (None, None) => None,
        pair => Some(pair),
    })
    .collect()
}

/// What [`roll`] drew.
pub struct Rolled {
    /// Where the current value sits (as `widgets::figures`).
    pub rect: Rect,
    /// The last change was an increase.
    pub rose: bool,
}

/// Draw `text`, the way `value` is written, as `widgets::figures` does,
/// rolling from the previous value when it changes.
#[expect(clippy::too_many_arguments, reason = "as `widgets::figures`, plus the number's identity and value")]
pub fn roll(
    ctx: &Context,
    p: &Painter,
    id: Id,
    pos: Pos2,
    align: Align2,
    (value, text): (u64, &str),
    font: &FontId,
    color: Color32,
) -> Rolled {
    let offset_id = id.with("reel-offset");
    let before = ctx.data(|d| d.get_temp::<Reel>(id));
    let mut reel = before.clone().unwrap_or_else(|| Reel::new(value, text));
    let was = ctx.data(|d| d.get_temp::<f32>(offset_id)).unwrap_or(reel.place as f32);
    reel.turn(value, text, was);
    let offset = motion::follow(ctx, offset_id, reel.place as f32, token::REST_T, Token::Count.drive());
    if before.as_ref() != Some(&reel) || was != offset {
        ctx.data_mut(|d| {
            d.insert_temp(id, reel.clone());
            d.insert_temp(offset_id, offset);
        });
    }
    let rose = reel.rose;
    let low = offset.floor();
    let t = offset - low;
    if t <= 0.0 && low as i32 == reel.place {
        return Rolled { rect: widgets::figures(p, pos, align, text, font, color), rose };
    }

    let cell = |ch: char| widgets::figures_width(p, &ch.to_string(), font);
    let height = p.layout_no_wrap("0".to_owned(), font.clone(), color).size().y;
    let rect = align.anchor_size(pos, eframe::egui::vec2(widgets::figures_width(p, text, font), height));
    // Inside the line's own height, whatever the neighbours are.
    let reach = height * 0.6;
    let mut clip = p.clip_rect();
    clip.min.y = clip.min.y.max(rect.top());
    clip.max.y = clip.max.y.min(rect.bottom());
    let p = p.with_clip_rect(clip);
    let draw = |ch: char, right: f32, dy: f32, opacity: f32| {
        let at = pos2(right - cell(ch) / 2.0, rect.center().y + dy);
        p.text(at, Align2::CENTER_CENTER, ch, font.clone(), theme::alpha(color, opacity));
    };
    let mut right = rect.right();
    for (old, new) in pairs(reel.text(low as i32), reel.text(low as i32 + 1)) {
        if old == new {
            old.into_iter().for_each(|ch| draw(ch, right, 0.0, 1.0));
        } else {
            old.into_iter().for_each(|ch| draw(ch, right, -t * reach, 1.0 - t));
            new.into_iter().for_each(|ch| draw(ch, right, (1.0 - t) * reach, t));
        }
        right -= old.into_iter().chain(new).map(cell).fold(0.0, f32::max);
    }
    Rolled { rect, rose }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Shape};

    #[test]
    fn numbers_line_up_from_the_right() {
        assert_eq!(pairs("9", "10"), [(Some('9'), Some('0')), (None, Some('1'))]);
        assert_eq!(pairs("98%", "7%"), [(Some('%'), Some('%')), (Some('8'), Some('7')), (Some('9'), None)]);
    }

    #[test]
    fn the_reel_turns_up_and_down_and_back() {
        let mut reel = Reel::new(3, "3");
        reel.turn(3, "3", 0.0);
        assert_eq!((reel.place, reel.texts.len()), (0, 1), "the same value does nothing");
        reel.turn(40, "40", 0.0);
        assert_eq!((reel.place, reel.text(0), reel.text(1), reel.rose), (1, "3", "40", true));
        reel.turn(3, "3", 0.4);
        assert_eq!((reel.place, reel.text(0), reel.text(1), reel.rose), (0, "3", "40", false), "straight back");
        for value in 4..500 {
            reel.turn(value, &value.to_string(), reel.place as f32);
        }
        assert!(reel.texts.len() <= 2 && reel.text(reel.place) == "499", "old values are dropped");
    }

    /// The characters painted at `time` for `value`: (character, x, y, alpha).
    fn painted(ctx: &Context, time: f64, value: u64) -> Vec<(String, f32, f32, u8)> {
        let mut seen = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| {
            let font = FontId::proportional(12.0);
            let layer = ui.layer_id();
            let start = crate::reveal::mark(ui.ctx(), layer);
            let number = (value, value.to_string());
            let at = pos2(100.0, 50.0);
            let id = Id::unique("n");
            roll(ui.ctx(), ui.painter(), id, at, Align2::RIGHT_CENTER, (number.0, &number.1), &font, Color32::WHITE);
            seen = ui.ctx().graphics_mut(|g| {
                let shapes = g.entry(layer).all_entries().skip(start.0);
                let texts = shapes.filter_map(|s| if let Shape::Text(t) = &s.shape { Some(t.clone()) } else { None });
                texts
                    .map(|t| {
                        let colour = t.galley.job.sections.first().map_or(t.fallback_color, |s| s.format.color);
                        (t.galley.text().to_owned(), t.pos.x, t.pos.y, colour.a())
                    })
                    .collect()
            });
        });
        out.textures_delta.clear();
        seen
    }

    fn characters(seen: &[(String, f32, f32, u8)]) -> String {
        let mut all: Vec<char> = seen.iter().flat_map(|s| s.0.chars()).collect();
        all.sort_unstable();
        all.into_iter().collect()
    }

    #[test]
    fn only_real_values_and_only_changed_digits_are_ever_drawn() {
        let ctx = Context::default();
        painted(&ctx, 0.0, 128);
        let rest = painted(&ctx, 1.0, 128);
        assert_eq!(characters(&rest), "128");
        let opaque =
            |seen: &[(String, f32, f32, u8)]| characters(&seen.iter().filter(|s| s.3 > 0).cloned().collect::<Vec<_>>());
        assert_eq!(opaque(&painted(&ctx, 2.0, 157)), "128", "the first frame still shows the old value, not a flash");
        for i in 1..19 {
            let seen = painted(&ctx, 2.0 + f64::from(i) * 0.01, 157);
            assert_eq!(characters(&seen), "12578", "{i}: the old and new digits together");
            assert!(seen.iter().all(|s| "12578".contains(&s.0)), "{i}: never a digit between them: {seen:?}");
            let one: Vec<_> = seen.iter().filter(|s| s.0 == "1").collect();
            let still = rest.iter().find(|s| s.0 == "1").unwrap();
            assert!(one.len() == 1 && (one[0].1, one[0].2) == (still.1, still.2), "the 1 stands still");
        }
        assert_eq!(characters(&painted(&ctx, 3.0, 157)), "157", "and it ends on exactly the new value");
    }

    #[test]
    fn increases_rise_decreases_fall_and_motion_off_is_instant() {
        let y = |seen: &[(String, f32, f32, u8)], ch: &str| seen.iter().find(|s| s.0 == ch).unwrap().2;
        for (from, to, up) in [(3, 5, true), (5, 3, false)] {
            let ctx = Context::default();
            painted(&ctx, 0.0, from);
            let settled = y(&painted(&ctx, 1.0, from), &from.to_string());
            painted(&ctx, 2.0, to);
            let mid = painted(&ctx, 2.1, to);
            let new = y(&mid, &to.to_string());
            assert_eq!(new > settled, up, "{from} to {to}: the new digit arrives from the right side");
        }
        crate::theme::c::set_motion(false);
        let ctx = Context::default();
        painted(&ctx, 0.0, 3);
        assert_eq!(characters(&painted(&ctx, 1.0, 987)), "789");
        crate::theme::c::set_motion(true);
    }
}
