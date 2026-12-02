//! Jira Overlay's own notification cards (they replace Windows toasts): what
//! a card says, where clicking it leads, and the stack's timers. UI-free;
//! `cards` draws the stack.
//!
//! At most [`MAX_VISIBLE`] cards show at once, newest nearest the overlay,
//! with a "+N more" card for the rest. Each visible card dismisses itself
//! after [`SHOW_FOR`]; the timers stand still while the pointer is over the
//! stack. Cards fade/slide in and out over [`ANIM`] (instantly without
//! motion). A card whose dedupe id is already showing is not added again.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use crate::profile::Token;

/// How long a visible card stays (while the pointer is elsewhere).
pub const SHOW_FOR: Duration = Duration::from_secs(7);
/// The fade/slide in and out.
#[cfg(test)]
pub const ANIM: Duration = Duration::from_millis(240);
/// Cards shown at once; the rest wait behind a "+N more" card.
pub const MAX_VISIBLE: usize = 3;
/// Cards kept waiting at most (the oldest waiting ones go first).
pub const MAX_QUEUED: usize = 12;

/// What raised a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// New tickets in an alert queue.
    NewTicket,
    /// Tickets that arrived while snoozed.
    CatchUp,
    /// The team's tickets newly near SLA breach.
    AtRisk,
    /// A ticket newly assigned to you.
    Assigned,
    /// Someone else (usually the customer) commented on your ticket.
    Reply,
    /// You were mentioned in a comment.
    Mention,
    /// One of your tickets is near SLA breach.
    MineAtRisk,
    /// A newer version of the app was published.
    Update,
    /// A fresh install filled its Settings from the desk.
    Setup,
}

/// Where clicking a card leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// That ticket in quick view.
    Ticket(String),
    /// The overlay, with the alert queue's ticket list open.
    AlertQueue,
    /// The overlay in its "Mine" view.
    Mine,
    /// A Jira page (checked against the configured site before opening).
    Url(String),
    /// The overlay itself (the "+N more" card).
    Overlay,
    /// The Settings panel (where updates are opened).
    Settings,
}

/// A body line's colour role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Dim,
    Ok,
    Warn,
}

/// One body line: an optional ticket key (drawn in the accent) and text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub key: Option<String>,
    pub text: String,
    pub tone: Tone,
}

/// Cards draw one line each, so every text that may hold Jira data is
/// made a single safe line here (see [`crate::util::display_text`]).
impl Line {
    pub fn ticket(key: &str, summary: Option<&str>) -> Self {
        let text = summary.map(crate::util::display_text).filter(|s| !s.is_empty());
        Self {
            key: Some(crate::util::display_text(key)),
            text: text.unwrap_or_else(|| "(no summary)".to_owned()),
            tone: Tone::Plain,
        }
    }

    pub fn text(text: impl Into<String>, tone: Tone) -> Self {
        Self { key: None, text: crate::util::display_text(&text.into()), tone }
    }

    /// The line as one string (screen readers, tests).
    pub fn plain(&self) -> String {
        match &self.key {
            Some(key) => format!("{key} {}", self.text),
            None => self.text.clone(),
        }
    }
}

/// Body lines a card holds at most.
pub const MAX_LINES: usize = 2;

/// One notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: Kind,
    pub title: String,
    /// At most [`MAX_LINES`].
    pub lines: Vec<Line>,
    pub target: Target,
    /// Cards with the same id never show twice at once.
    pub dedupe: String,
    pub at: DateTime<Utc>,
}

impl Notice {
    pub fn new(kind: Kind, title: impl Into<String>, mut lines: Vec<Line>, target: Target, dedupe: String) -> Self {
        lines.truncate(MAX_LINES);
        let title = crate::util::display_text(&title.into());
        Self { kind, title, lines, target, dedupe, at: Utc::now() }
    }

    /// Title and lines as text (screen readers, tests).
    pub fn text(&self) -> String {
        std::iter::once(self.title.clone()).chain(self.lines.iter().map(Line::plain)).collect::<Vec<_>>().join("\n")
    }
}

/// `"now"`, `"1m ago"`, `"3h ago"`: when a card's event happened.
pub fn relative_time(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - at).num_seconds().max(0);
    match secs {
        0..60 => "now".to_owned(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86_400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// One card in the stack.
#[derive(Clone, Debug)]
pub struct Card {
    pub id: u64,
    pub notice: Notice,
    /// Display time left (counts down only while visible and not hovered).
    left: Duration,
    /// When it became visible (its entrance), once it has.
    pub shown_at: Option<Instant>,
    /// When it started leaving (its exit).
    pub leaving: Option<Instant>,
    /// How visible it was then.
    left_at: f32,
}

impl Card {
    /// Start leaving, from however visible it is now.
    fn leave(&mut self, now: Instant) {
        if self.leaving.is_none() {
            self.left_at = self.alpha(now);
            self.leaving = Some(now);
        }
    }

    /// Opacity now: in after it appears, out as it leaves.
    pub fn alpha(&self, now: Instant) -> f32 {
        let since = |at: Instant| now.saturating_duration_since(at).as_secs_f64();
        match (self.leaving, self.shown_at) {
            (Some(at), _) => self.left_at * (1.0 - Token::WindowOut.timing().at(since(at))),
            (None, Some(at)) => Token::WindowIn.fade().at(since(at)),
            (None, None) => 0.0,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        let running = |at: Instant, token: Token| now.saturating_duration_since(at).as_secs_f32() < token.seconds();
        match self.leaving {
            Some(at) => running(at, Token::WindowOut),
            None => self.shown_at.is_some_and(|at| running(at, Token::WindowIn)),
        }
    }
}

/// The cards, oldest first.
#[derive(Debug)]
pub struct CardStack {
    cards: Vec<Card>,
    next_id: u64,
    last_tick: Option<Instant>,
    /// The pointer is over the stack: timers stand still.
    pub hovered: bool,
}

impl Default for CardStack {
    fn default() -> Self {
        Self { cards: Vec::new(), next_id: 1, last_tick: None, hovered: false }
    }
}

impl CardStack {
    /// Add a card; `None` when one with the same dedupe id is still up.
    pub fn push(&mut self, notice: Notice) -> Option<u64> {
        if self.cards.iter().any(|c| c.leaving.is_none() && c.notice.dedupe == notice.dedupe) {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.cards.push(Card { id, notice, left: SHOW_FOR, shown_at: None, leaving: None, left_at: 0.0 });
        // Too many waiting: the oldest waiting ones go (never a visible one).
        while self.live().count() > MAX_VISIBLE + MAX_QUEUED {
            let visible: Vec<u64> = self.visible().iter().map(|c| c.id).collect();
            match self.cards.iter().position(|c| c.leaving.is_none() && !visible.contains(&c.id)) {
                Some(i) => {
                    self.cards.remove(i);
                }
                None => break,
            }
        }
        Some(id)
    }

    fn live(&self) -> impl DoubleEndedIterator<Item = &Card> {
        self.cards.iter().filter(|c| c.leaving.is_none())
    }

    /// The cards shown, newest first (at most [`MAX_VISIBLE`]; leaving ones
    /// are in [`Self::leaving`]).
    pub fn visible(&self) -> Vec<&Card> {
        self.live().rev().take(MAX_VISIBLE).collect()
    }

    /// Cards fading out.
    pub fn leaving(&self) -> Vec<&Card> {
        self.cards.iter().filter(|c| c.leaving.is_some()).collect()
    }

    /// Cards waiting behind the visible ones ("+N more").
    pub fn more(&self) -> usize {
        self.live().count().saturating_sub(MAX_VISIBLE)
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn get(&self, id: u64) -> Option<&Card> {
        self.cards.iter().find(|c| c.id == id)
    }

    /// Advance the timers to `now`. Visible cards count down unless the
    /// pointer is over the stack; a card that runs out starts leaving, and
    /// one that has finished leaving is gone.
    pub fn tick(&mut self, now: Instant, hovered: bool) {
        let dt = self.last_tick.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        self.last_tick = Some(now);
        self.hovered = hovered;
        let visible: Vec<u64> = self.visible().iter().map(|c| c.id).collect();
        for card in self.cards.iter_mut().filter(|c| c.leaving.is_none()) {
            if !visible.contains(&card.id) {
                card.shown_at = None; // pushed back: it comes in again later
            } else if card.shown_at.is_none() {
                card.shown_at = Some(now); // its time starts now
            } else if !hovered {
                card.left = card.left.saturating_sub(dt);
                if card.left.is_zero() {
                    card.leave(now);
                }
            }
        }
        self.cards.retain(|c| c.leaving.is_none() || c.animating(now));
        // A card leaving makes room: the next one comes in at once.
        let visible: Vec<u64> = self.visible().iter().map(|c| c.id).collect();
        for card in self.cards.iter_mut().filter(|c| visible.contains(&c.id) && c.shown_at.is_none()) {
            card.shown_at = Some(now);
        }
    }

    /// Close one card (its ✕, or it was clicked).
    pub fn dismiss(&mut self, id: u64, now: Instant) {
        if let Some(card) = self.cards.iter_mut().find(|c| c.id == id && c.leaving.is_none()) {
            card.leave(now);
        }
        self.tick(now, self.hovered);
    }

    /// A card was clicked: it closes and its target is returned.
    pub fn activate(&mut self, id: u64, now: Instant) -> Option<Target> {
        let target = self.cards.iter().find(|c| c.id == id && c.leaving.is_none())?.notice.target.clone();
        self.dismiss(id, now);
        Some(target)
    }

    /// The "+N more" card was clicked: everything closes and the overlay
    /// comes up (where the queues and "Mine" are).
    pub fn activate_more(&mut self, now: Instant) -> Target {
        self.clear(now);
        Target::Overlay
    }

    /// Close every card.
    pub fn clear(&mut self, now: Instant) {
        for card in &mut self.cards {
            card.leave(now);
        }
        self.tick(now, self.hovered);
    }

    /// A card's opacity now.
    pub fn alpha(&self, card: &Card, now: Instant) -> f32 {
        card.alpha(now)
    }

    /// Something is mid-animation (fading in or out).
    pub fn animating(&self, now: Instant) -> bool {
        self.cards.iter().any(|c| c.animating(now))
    }

    /// When the next visible card times out (`None` while hovered or empty).
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if self.hovered {
            return None;
        }
        self.visible().iter().filter(|c| c.shown_at.is_some()).map(|c| now + c.left).min()
    }

    #[cfg(test)]
    pub fn left(&self, id: u64) -> Option<Duration> {
        self.get(id).map(|c| c.left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_card_as_it_arrives_never_jumps() {
        for ms in (1..240).step_by(17) {
            let t0 = Instant::now();
            let mut stack = CardStack::default();
            let id = stack.push(notice("a")).unwrap();
            stack.tick(t0, false);
            let now = t0 + Duration::from_millis(ms);
            let before = stack.get(id).unwrap().alpha(now);
            stack.dismiss(id, now);
            let card = stack.get(id).unwrap();
            assert!((card.alpha(now) - before).abs() < 1e-3, "{ms} ms: {before}");
            let soon = card.alpha(now + Duration::from_millis(60));
            assert!(soon <= before && soon > before * 0.2, "{ms} ms: it only fades, and gently: {before} to {soon}");
        }
    }

    fn notice(id: &str) -> Notice {
        Notice::new(
            Kind::Assigned,
            format!("Assigned to you — {id}"),
            vec![Line::ticket(id, Some("Printer on fire"))],
            Target::Ticket(id.to_owned()),
            format!("assigned:{id}"),
        )
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn card_text_from_jira_is_one_safe_line() {
        let line = Line::ticket("SD-1\u{200B}", Some("Reset\u{202E}gpj.exe\npassword\t now"));
        assert_eq!((line.key.as_deref(), line.text.as_str()), (Some("SD-1"), "Resetgpj.exe password now"));
        assert_eq!(Line::ticket("SD-2", Some("\u{2066}\u{2069} ")).text, "(no summary)");
        assert_eq!(Line::text("Ana\u{0}: hi\r\nthere", Tone::Dim).text, "Ana: hi there");
        let n = Notice::new(Kind::Mention, "Eve\u{202E}\n mentioned you", vec![], Target::Mine, "m".into());
        assert_eq!(n.title, "Eve mentioned you");
    }

    #[test]
    fn three_show_newest_first_and_the_rest_wait_behind_more() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        for i in 1..=5 {
            stack.push(notice(&format!("SD-{i}")));
        }
        stack.tick(t0, false);
        let shown: Vec<&str> = stack.visible().iter().map(|c| c.notice.dedupe.as_str()).collect();
        assert_eq!(shown, ["assigned:SD-5", "assigned:SD-4", "assigned:SD-3"], "newest first");
        assert_eq!(stack.more(), 2);
        assert!(stack.visible().iter().all(|c| c.shown_at.is_some()));

        // The visible ones time out; the waiting ones then come in.
        stack.tick(t0 + SHOW_FOR, false);
        assert_eq!(stack.visible().len(), 2, "SD-2 and SD-1 come in as the first three leave");
        assert_eq!(stack.leaving().len(), 3);
        assert_eq!(stack.more(), 0);
        stack.tick(t0 + SHOW_FOR + ANIM, false);
        assert!(stack.leaving().is_empty(), "gone once faded out");
        stack.tick(t0 + SHOW_FOR * 2 + ANIM, false);
        stack.tick(t0 + SHOW_FOR * 2 + ANIM * 2, false);
        assert!(stack.is_empty(), "everything dismisses itself");
    }

    #[test]
    fn waiting_cards_keep_their_full_time() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        let ids: Vec<u64> = (1..=4).map(|i| stack.push(notice(&format!("SD-{i}"))).unwrap()).collect();
        stack.tick(t0, false);
        stack.tick(t0 + ms(6000), false);
        assert_eq!(stack.left(ids[0]), Some(SHOW_FOR), "a waiting card's clock hasn't started");
        assert_eq!(stack.left(ids[3]), Some(ms(1000)));
    }

    #[test]
    fn hovering_pauses_every_timer() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        let id = stack.push(notice("SD-1")).unwrap();
        stack.tick(t0, false);
        stack.tick(t0 + ms(3000), false);
        assert_eq!(stack.next_deadline(t0 + ms(3000)), Some(t0 + ms(7000)));
        stack.tick(t0 + ms(3100), true);
        assert_eq!(stack.next_deadline(t0 + ms(3100)), None, "no deadline while hovered");
        stack.tick(t0 + ms(60_000), true);
        assert!(stack.get(id).is_some_and(|c| c.leaving.is_none()), "a minute of hovering and it is still up");
        // The pointer leaves: the clock resumes where it stood.
        stack.tick(t0 + ms(60_100), false);
        assert_eq!(stack.left(id), Some(ms(3900)));
        stack.tick(t0 + ms(64_000), false);
        assert!(stack.get(id).unwrap().leaving.is_some(), "then it times out");
    }

    #[test]
    fn duplicates_are_dropped_while_the_card_is_up() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        assert!(stack.push(notice("SD-1")).is_some());
        assert!(stack.push(notice("SD-1")).is_none(), "the same alert twice: one card");
        assert_eq!(stack.len(), 1);
        stack.clear(t0 + ms(20));
        assert!(stack.push(notice("SD-1")).is_some(), "once it has gone it may come back");
    }

    #[test]
    fn clicks_route_to_their_target_and_close_the_card() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        let one = stack.push(notice("SD-1")).unwrap();
        let many = stack
            .push(Notice::new(Kind::NewTicket, "3 new tickets", vec![], Target::AlertQueue, "new:a,b,c".into()))
            .unwrap();
        assert_eq!(stack.activate(one, t0), Some(Target::Ticket("SD-1".into())));
        assert_eq!(stack.activate(one, t0), None, "a closing card can't be clicked again");
        assert_eq!(stack.activate(many, t0), Some(Target::AlertQueue));
        for i in 2..=6 {
            stack.push(notice(&format!("SD-{i}")));
        }
        assert_eq!(stack.more(), 2);
        assert_eq!(stack.activate_more(t0), Target::Overlay);
        assert!(stack.visible().is_empty() && stack.more() == 0, "\"+N more\" clears the stack");
    }

    #[test]
    fn the_queue_is_bounded() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        for i in 0..40 {
            stack.push(notice(&format!("SD-{i}")));
        }
        stack.tick(t0, false);
        assert_eq!(stack.visible().len() + stack.more(), MAX_VISIBLE + MAX_QUEUED);
        let shown: Vec<&str> = stack.visible().iter().map(|c| c.notice.dedupe.as_str()).collect();
        assert_eq!(shown, ["assigned:SD-39", "assigned:SD-38", "assigned:SD-37"]);
    }

    #[test]
    fn fades_follow_the_profile_and_reduced_motion_is_instant() {
        let t0 = Instant::now();
        let mut stack = CardStack::default();
        let id = stack.push(notice("SD-1")).unwrap();
        stack.tick(t0, false);
        let alpha = |s: &CardStack, at: Instant| s.alpha(s.get(id).unwrap(), at);
        assert_eq!(alpha(&stack, t0), 0.0);
        let half = alpha(&stack, t0 + ANIM / 2);
        assert!(half > 0.5 && half < 1.0, "well under way half way through: {half}");
        assert_eq!(alpha(&stack, t0 + ANIM), 1.0);
        assert!(stack.animating(t0 + ms(70)) && !stack.animating(t0 + ANIM));
        stack.dismiss(id, t0 + ms(1000));
        assert!(alpha(&stack, t0 + ms(1070)) < 0.5);
        stack.tick(t0 + ms(1000) + ANIM, false);
        assert!(stack.is_empty());

        crate::theme::c::set_motion(false);
        let mut still = CardStack::default();
        let id = still.push(notice("SD-2")).unwrap();
        still.tick(t0, false);
        assert_eq!(still.alpha(still.get(id).unwrap(), t0), 1.0, "no fade");
        assert!(!still.animating(t0));
        still.dismiss(id, t0);
        assert!(still.is_empty(), "gone at once");
        crate::theme::c::set_motion(true);
    }

    #[test]
    fn relative_times_and_line_limits() {
        let now = Utc::now();
        assert_eq!(relative_time(now, now), "now");
        assert_eq!(relative_time(now - chrono::Duration::seconds(59), now), "now");
        assert_eq!(relative_time(now - chrono::Duration::minutes(5), now), "5m ago");
        assert_eq!(relative_time(now - chrono::Duration::hours(3), now), "3h ago");
        assert_eq!(relative_time(now + chrono::Duration::minutes(5), now), "now", "clock skew");
        let lines = (0..5).map(|i| Line::text(format!("line {i}"), Tone::Dim)).collect();
        let n = Notice::new(Kind::Reply, "t", lines, Target::Mine, "x".into());
        assert_eq!(n.lines.len(), MAX_LINES);
        assert_eq!(Line::ticket("SD-1", Some("  ")).text, "(no summary)");
        assert_eq!(n.text(), "t\nline 0\nline 1");
    }
}
