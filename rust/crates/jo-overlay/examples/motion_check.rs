//! Developer check (never part of the app): runs the real overlay on the
//! real screen with made-up data, no network and a temporary folder, and
//! measures how it moves.
//!
//!     cargo run --release -p jo-overlay --example motion_check -- [--wgpu] [--profile Premium]
//!         [--corner top-right]
//!
//! `--soak <seconds>` instead runs rapid, overlapping changes for that long,
//! then checks that everything settled and went quiet. `--only <kind>` makes
//! only one kind of change (see [`KINDS`]), to find what a problem needs.
//!
//! It reads its own windows' positions and opacity and its own frame times;
//! it captures no pixels, never takes the keyboard, and does not look at
//! whether anyone is using the PC.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportBuilder};
use jo_overlay::app::{Options, OverlayApp, Services, UiEvent};
use jo_overlay::model::{Issue, Queue, Snapshot};
use jo_overlay::notify::{Kind, Notice, Target};
use jo_overlay::placement::Rect;
use jo_overlay::poll::PollEvent;
use jo_overlay::popwin::Pop;
use jo_overlay::{graphics, mine, platform};
use serde_json::json;
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::WindowsAndMessaging::{GetLayeredWindowAttributes, LAYERED_WINDOW_ATTRIBUTES_FLAGS};

struct Offline;
impl jo_jira::Transport for Offline {
    fn send(&self, _: &jo_jira::Request) -> Result<jo_jira::Response, jo_jira::TransportError> {
        Err(jo_jira::TransportError("offline check".into()))
    }
}

fn alpha(hwnd: isize) -> Option<u8> {
    let (mut key, mut alpha, mut flags) = (COLORREF(0), 0_u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    // SAFETY: a query with pointers to stack values; a closed window fails.
    let read =
        unsafe { GetLayeredWindowAttributes(HWND(hwnd as _), Some(&mut key), Some(&mut alpha), Some(&mut flags)) };
    read.is_ok().then_some(alpha)
}

/// One sample of a window: milliseconds, rectangle, opacity.
type Sample = (f32, (i32, i32, i32, i32), u8);

/// Samples a window about every 2 ms until told to stop (or it is gone).
struct Watch {
    began: Instant,
    stop: Arc<Mutex<bool>>,
    thread: std::thread::JoinHandle<Vec<Sample>>,
}

fn watch(hwnd: isize) -> Watch {
    let stop = Arc::new(Mutex::new(false));
    let stopped = stop.clone();
    let began = Instant::now();
    let thread = std::thread::spawn(move || {
        let (start, mut out) = (began, Vec::new());
        while !*stopped.lock().unwrap() {
            if let (Some(rect), Some(alpha)) = (platform::window_rect(hwnd), alpha(hwnd)) {
                out.push((start.elapsed().as_secs_f32() * 1000.0, rect, alpha));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    });
    Watch { began, stop, thread }
}

impl Watch {
    fn finish(self) -> Vec<Sample> {
        *self.stop.lock().unwrap() = true;
        self.thread.join().unwrap_or_default()
    }
}

/// Prints how the window moved; returns when (milliseconds) it first and
/// last did.
fn describe(name: &str, samples: &[Sample], shown: bool) -> Option<(f32, f32)> {
    let moves: Vec<_> = samples.windows(2).filter(|w| w[0].1 != w[1].1 || w[0].2 != w[1].2).collect();
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        println!("{name}: NO SAMPLES");
        return None;
    };
    if moves.is_empty() {
        println!("{name}: nothing moved ({} samples, alpha {})", samples.len(), last.2);
        return None;
    }
    let step = |f: fn(&Sample) -> i32| moves.iter().map(|w| (f(&w[1]) - f(&w[0])).abs()).max().unwrap_or(0);
    let (sx, sy, sa) = (step(|s| s.1.0), step(|s| s.1.1), step(|s| i32::from(s.2)));
    let resized = samples.windows(2).any(|w| (w[0].1.2, w[0].1.3) != (w[1].1.2, w[1].1.3));
    let turns = moves.windows(2).filter(|m| {
        let d = |w: &[Sample]| i32::from(w[1].2) - i32::from(w[0].2);
        d(m[0]) * d(m[1]) < 0
    });
    println!(
        "{name}: {:.0} ms, {} steps, biggest x {sx} y {sy} px, alpha {} -> {} (biggest {sa}, reversals {}), resized {resized}, at {:?} -> {:?}{}",
        moves[moves.len() - 1][1].0 - moves[0][0].0,
        moves.len(),
        first.2,
        last.2,
        turns.count(),
        (first.1.0, first.1.1),
        (last.1.0, last.1.1),
        if shown { "" } else { " [closed]" },
    );
    if resized {
        // A jump in size is only acceptable while nothing can be seen.
        let sizes = samples.windows(2).filter(|w| (w[0].1.2, w[0].1.3) != (w[1].1.2, w[1].1.3));
        let (mut count, mut biggest, mut seen) = (0, 0, 0);
        for w in sizes {
            let change = (w[1].1.2 - w[0].1.2).abs().max((w[1].1.3 - w[0].1.3).abs());
            count += 1;
            biggest = biggest.max(change);
            // The app sets the opacity, then the size: either sample can
            // already have the other's. Visible means visible in both.
            if w[0].2.min(w[1].2) > 2 {
                seen = seen.max(change);
            }
        }
        println!("    sizes: {count} changes, biggest {biggest} px, biggest while visible {seen} px");
    }
    if sa > 100 {
        let steps: Vec<String> = moves.iter().map(|m| format!("{:.0}ms a{} y{}", m[1].0, m[1].2, m[1].1.1)).collect();
        println!("    BIG OPACITY STEP: {}", steps.join(", "));
    }
    Some((moves[0][0].0, moves[moves.len() - 1][1].0))
}

#[derive(Default)]
struct Frames {
    starts: Vec<Instant>,
    work: Vec<f32>,
}

impl Frames {
    /// Each frame of the first `length` that came late, with the work in
    /// the frame before it (which is what can have delayed it).
    fn late(&self, from: Instant, length: Duration) {
        for i in 1..self.starts.len().min(self.work.len()) {
            let gap = (self.starts[i] - self.starts[i - 1]).as_secs_f32() * 1000.0;
            let at = self.starts[i].saturating_duration_since(from);
            if gap > 20.0 && at < length {
                println!(
                    "    late: {gap:.0} ms before the frame at {} ms (number {i}); our work in the frame before was {:.1} ms",
                    at.as_millis(),
                    self.work[i - 1]
                );
            }
        }
    }

    /// Between `from` and `to` only, when something moved: the quiet time
    /// around an animation has long gaps on purpose.
    fn report(&mut self, name: &str, during: Option<(Instant, Instant)>) {
        let within = |t: &Instant| during.is_none_or(|(from, to)| (from..=to).contains(t));
        let mut gaps: Vec<f32> = self
            .starts
            .windows(2)
            .filter(|w| within(&w[0]) && within(&w[1]))
            .map(|w| (w[1] - w[0]).as_secs_f32() * 1000.0)
            .collect();
        let mut work = std::mem::take(&mut self.work);
        self.starts.clear();
        gaps.sort_by(f32::total_cmp);
        work.sort_by(f32::total_cmp);
        let at = |v: &[f32], q: f32| v.get(((v.len().max(1) - 1) as f32 * q) as usize).copied().unwrap_or(0.0);
        println!(
            "    {name}: {} frames; our work per frame median {:.2}, 95% {:.2}, worst {:.2} ms; between frames median {:.1}, 95% {:.1}, worst {:.1} ms",
            work.len(),
            at(&work, 0.5),
            at(&work, 0.95),
            at(&work, 1.0),
            at(&gaps, 0.5),
            at(&gaps, 0.95),
            at(&gaps, 1.0),
        );
    }
}

/// The stress test's changes, as `--only` names them, and the cases of
/// `soak` that make them.
const KINDS: [(&str, &[u64]); 8] = [
    ("show", &[0, 1]),
    ("mine", &[3]),
    ("settings", &[5]),
    ("glide", &[7]),
    ("theme", &[8]),
    ("cards", &[9, 10]),
    ("counts", &[11]),
    ("nothing", &[99]),
];

struct Check {
    app: OverlayApp<'static>,
    hwnd: isize,
    start: Instant,
    step: usize,
    watch: Option<(&'static str, Watch, bool)>,
    frames: Frames,
    home: Rect,
    root: std::path::PathBuf,
    /// `--soak`: for how long, and when the next change is due.
    soak: Option<(f32, f32)>,
    only: Option<&'static [u64]>,
    changes: u64,
    settle_at: Option<f32>,
    /// How often each card had been drawn at the last look.
    paints: Vec<(u64, u64)>,
    hold_alert: bool,
    cards_at: Option<Instant>,
    /// The background colour each time it changed.
    colours: Vec<[f32; 4]>,
}

fn snapshot(counts: &[(&str, u64)], tickets: usize) -> Snapshot {
    let name = |i: usize| format!("TEST-{i}");
    Snapshot {
        queues: counts
            .iter()
            .enumerate()
            .map(|(i, (n, c))| Queue { name: (*n).into(), id: i.to_string(), issue_count: *c })
            .collect(),
        all_queue_names: counts.iter().map(|(n, _)| (*n).into()).collect(),
        new_issues: (0..tickets)
            .map(|i| Issue::from_json(&json!({"key": name(i), "fields": {"summary": "Made-up ticket"}}), "Open"))
            .collect(),
        alert_count: tickets as u64,
        completed_today: counts[0].1,
        sla_compliance: Some(97),
        ..Default::default()
    }
}

impl Check {
    /// How often each card has been drawn since the last look.
    fn drawn_since(&self) -> Vec<u64> {
        let now = self.app.cards.paints();
        now.iter().zip(&self.paints).map(|(now, then)| now.1 - then.1).collect()
    }

    fn feed(&self, counts: &[(&str, u64)], tickets: usize) {
        let _ = self.app.tx.send(UiEvent::Poll(PollEvent::Fetched(Box::new(snapshot(counts, tickets)))));
    }

    fn begin(&mut self, name: &'static str, hwnd: Option<isize>, shown: bool) {
        self.frames = Frames::default();
        self.watch = hwnd.map(|h| (name, watch(h), shown));
        if self.watch.is_none() {
            println!("{name}: NO WINDOW");
        }
    }

    fn end(&mut self) {
        if let Some((name, watch, shown)) = self.watch.take() {
            let began = watch.began;
            let at = |ms: f32| began + Duration::from_secs_f32(ms / 1000.0);
            let moved = describe(name, &watch.finish(), shown).map(|(from, to)| (at(from), at(to)));
            self.frames.report("frames", moved);
        }
    }

    /// Rapid, overlapping changes: many land in the middle of the last one.
    fn soak(&mut self, ctx: &egui::Context, seconds: f32, due: f32) -> bool {
        let t = self.start.elapsed().as_secs_f32();
        let now = Instant::now();
        if let Some(settled) = self.settle_at {
            if t < settled + 6.0 {
                ctx.request_repaint_after(Duration::from_secs_f32(settled + 6.0 - t));
                if t < settled {
                    self.frames = Frames::default(); // count only the quiet part
                }
                return true;
            }
            let rect = platform::window_rect(self.hwnd);
            let r = self.app.rect;
            println!("soak: {} changes in {seconds:.0} s", self.changes);
            println!("    window where the app thinks it is: {}", rect == Some((r.x, r.y, r.w, r.h)));
            println!(
                "    opaque: {}, shown: {}",
                alpha(self.hwnd) == Some(255),
                self.app.st.visible && self.app.st.mapped
            );
            println!("    nothing still moving: {}", !self.app.morph.running() && !self.app.glide.running());
            println!("    cards left: {}", self.app.cards.stack.len());
            println!("    quiet again: {} frames in 6 s (the clock ticks once a second)", self.frames.work.len());
            println!("    animated values kept: {}", jo_overlay::motion::tracked(ctx));
            return false;
        }
        if t >= seconds {
            // End in a known state: shown, the queues, no Settings, no cards.
            if self.app.st.in_settings {
                self.app.close_settings();
            }
            self.app.set_mine_view(false);
            self.app.st.user_show(now);
            self.app.cards.stack.clear(now);
            self.feed(&[("Open", 5), ("Waiting", 2)], 0);
            self.settle_at = Some(t + 4.0);
            ctx.request_repaint();
            return true;
        }
        if t < due {
            ctx.request_repaint_after(Duration::from_secs_f32(due - t));
            return true;
        }
        // A fixed, uneven rhythm: 20 to 320 ms apart, so it repeats exactly.
        let n = self.changes;
        self.changes += 1;
        let gap = 0.02 + (n.wrapping_mul(2_654_435_761) % 300) as f32 / 1000.0;
        self.soak = Some((seconds, t + gap));
        let kind = match self.only {
            Some(cases) => cases[n as usize % cases.len()],
            None => n.wrapping_mul(7) % 12,
        };
        match kind {
            99 => {}
            0 => self.app.st.user_hide(now),
            1 | 2 => self.app.st.user_show(now),
            3 | 4 => self.app.set_mine_view(!self.app.mine.showing()),
            5 | 6 => self.app.toggle_settings(),
            7 if !self.app.st.in_settings => {
                let r = self.app.rect;
                self.app.set_rect(Rect { x: r.x + 120, y: r.y - 60, ..r });
                self.app.snap_to_nearest();
            }
            8 => {
                let theme = if n.is_multiple_of(2) { "Light" } else { "Dark" };
                self.app.shared().update(|c| c.insert("theme".into(), json!(theme)));
                self.app.theme_dirty = true;
            }
            9 => {
                for i in 0..4 {
                    let (title, id) = (format!("Made-up ticket {i}"), format!("soak-{n}-{i}"));
                    self.app.raise(Notice::new(Kind::NewTicket, title, vec![], Target::Overlay, id));
                }
            }
            10 => self.app.cards.stack.clear(now),
            // New names every time: values kept for old ones must go.
            _ => {
                let name = format!("Queue {n}");
                let big = if n.is_multiple_of(2) { 9_999 } else { 1 };
                self.feed(&[("Open", big), (&name, n), ("Waiting", n % 7)], (n % 3) as usize);
            }
        }
        ctx.request_repaint();
        true
    }

    /// The script: each step and when it starts (seconds).
    fn script(&mut self, ctx: &egui::Context) -> bool {
        const AT: [f32; 30] = [
            0.5, 2.0, 3.0, 4.0, 5.5, 7.0, 8.0, 10.5, 10.59, 12.0, 13.0, 14.0, 16.0, 19.0, 25.0, 25.5, 27.5, 29.5, 31.0,
            33.0, 35.0, 35.09, 35.2, 37.0, 38.5, 40.0, 41.5, 42.0, 43.5, 45.5,
        ];
        let Some(at) = AT.get(self.step) else { return false };
        let early = *at - self.start.elapsed().as_secs_f32();
        if early > 0.0 {
            // One frame when the step is due (a quiet overlay draws none),
            // asked for again because egui keeps only the earliest.
            ctx.request_repaint_after(Duration::from_secs_f32(early));
            return true;
        }
        if early < -0.25 {
            println!("STEP {} RAN {:.2} s LATE: its results are not valid", self.step, -early);
        }
        let (now, hwnd) = (Instant::now(), self.hwnd);
        let busy: &[(&str, u64)] = &[("Open", 128), ("Waiting", 9), ("Escalated", 3), ("Review", 41)];
        let later: &[(&str, u64)] = &[("Waiting", 10), ("Open", 157), ("Escalated", 2), ("Review", 41)];
        // These interrupt what the step before them started.
        if ![8, 21, 22].contains(&self.step) {
            self.end();
        }
        match self.step {
            0 => self.feed(busy, 2),
            1 => self.app.st.user_hide(now),
            2 => {
                self.begin("overlay shows", Some(hwnd), true);
                self.app.st.user_show(now);
            }
            3 => {
                self.home = self.app.rect;
                self.begin("overlay hides", Some(hwnd), false);
                self.app.st.user_hide(now);
            }
            4 => {
                self.app.st.user_show(now);
            }
            5 => {
                let r = self.home;
                self.app.set_rect(Rect {
                    x: if r.x > 900 { r.x - 340 } else { r.x + 340 },
                    y: if r.y > 400 { r.y - 160 } else { r.y + 160 },
                    ..r
                });
                self.begin("glides to its corner", Some(hwnd), true);
                self.app.snap_to_nearest();
            }
            6 => {
                let landed = (self.app.rect.x, self.app.rect.y) == (self.home.x, self.home.y);
                println!("    landed exactly on its corner: {landed}");
                self.begin("counts change and rows swap", Some(hwnd), true);
                self.feed(later, 2);
            }
            7 => {
                self.begin("hidden and shown again half way", Some(hwnd), true);
                self.app.st.user_hide(now);
            }
            8 => {
                self.app.st.user_show(now);
            }
            9 => {
                self.hold_alert = true; // the pointer isn't there to keep it open
            }
            10 => {
                self.begin("alert pop-up closes", self.app.pops.hwnd(Pop::Alert), false);
                self.hold_alert = false;
                self.app.st.tooltip_open = false;
            }
            11 => {
                println!("    its window is gone: {}", !self.app.pops.exists(Pop::Alert));
                let mut cfg = self.app.shared().config();
                cfg.insert("theme".into(), json!("Light"));
                self.app.shared().update(|c| *c = cfg);
                self.app.theme_dirty = true;
                self.colours.clear();
                self.begin("theme changes", Some(hwnd), true);
            }
            12 => {
                let step = self.colours.windows(2).map(|w| (w[1][1] - w[0][1]).abs() * 255.0).fold(0.0, f32::max);
                println!("    background colours shown: {}, biggest step {step:.0} of 255", self.colours.len());
                self.begin("Mine view", Some(hwnd), true);
                self.app.set_mine_view(true);
            }
            13 => {
                self.frames = Frames::default();
            }
            14 => {
                println!("idle: {} frames in 6 s (the clock ticks once a second)", self.frames.work.len());
            }
            15 => {
                // A burst: three cards come in together.
                self.frames = Frames::default();
                self.cards_at = Some(now);
                for i in 1..=3 {
                    let (title, id) = (format!("Made-up ticket {i}"), format!("check-{i}"));
                    self.app.raise(Notice::new(Kind::NewTicket, title, vec![], Target::Overlay, id));
                }
            }
            16 => {
                let shown =
                    (1..=3).filter(|i| platform::find_own_window(&format!("Jira Overlay — Card {i}")).is_some());
                println!("three cards arrive: {} card windows", shown.count());
                let from = self.cards_at.unwrap_or(now);
                self.frames.late(from, Duration::from_millis(600));
                self.frames.report("while they come in (first 0.6 s)", Some((from, from + Duration::from_millis(600))));
                // The newest goes: the others move along.
                self.frames = Frames::default();
                self.cards_at = Some(now);
                let newest = self.app.cards.stack.visible().first().map(|c| c.id);
                if let Some(id) = newest {
                    self.begin(
                        "a card moves along the stack",
                        platform::find_own_window("Jira Overlay — Card 2"),
                        true,
                    );
                    self.app.cards.stack.dismiss(id, now);
                }
            }
            17 => {
                self.app.cards.stack.clear(now);
            }
            18 => {
                self.begin("Settings open", Some(hwnd), true);
                self.app.toggle_settings();
            }
            19 => {
                println!("    Settings are open: {}", self.app.showing_settings());
                self.begin("Settings close", Some(hwnd), true);
                self.app.toggle_settings();
            }
            20 => {
                let r = self.app.rect;
                println!("    closed, at {:?}, {} wide (was {})", (r.x, r.y), r.w, self.home.w);
                self.begin("Settings opened, closed and opened again quickly", Some(hwnd), true);
                self.app.toggle_settings();
            }
            21 | 22 => self.app.toggle_settings(),
            23 => {
                let opaque = alpha(hwnd) == Some(255);
                println!("    ends open ({}) and opaque ({opaque})", self.app.showing_settings());
                self.app.toggle_settings();
            }
            24 => {
                self.app.cards.stack.clear(now);
                for i in 1..=3 {
                    let (title, id) = (format!("Made-up ticket {i}"), format!("still-{i}"));
                    self.app.raise(Notice::new(Kind::NewTicket, title, vec![], Target::Overlay, id));
                }
            }
            25 => {
                // The three have arrived and are still; now only the theme
                // changes, which they must follow.
                self.paints = self.app.cards.paints();
                println!("cards at rest: drawn {:?} times each", self.paints.iter().map(|p| p.1).collect::<Vec<_>>());
                let theme = if jo_overlay::theme::c::is_light() { "Dark" } else { "Light" };
                self.app.shared().update(|c| c.insert("theme".into(), json!(theme)));
                self.app.theme_dirty = true;
            }
            26 => {
                println!("    drawn for the theme change: {:?} more times", self.drawn_since());
                self.paints = self.app.cards.paints();
            }
            27 => {
                println!("    drawn in 1.5 s of nothing happening: {:?} times", self.drawn_since());
                self.app.cards.stack.clear(now);
                self.app.st.user_hide(now);
            }
            28 => {
                let notice = Notice::new(Kind::NewTicket, "Hidden overlay", vec![], Target::Overlay, "hidden".into());
                self.app.raise(notice);
                println!("a card while the overlay is hidden (overlay showing: {})", platform::is_window_visible(hwnd));
            }
            29 => {
                for (id, paints) in self.app.cards.paints() {
                    let window = platform::find_own_window(&format!("Jira Overlay — Card {id}"));
                    let (shown, opacity) = (window.is_some_and(platform::is_window_visible), window.and_then(alpha));
                    println!("    window shown: {shown}, opacity {opacity:?}, drawn {paints} times");
                }
                println!("    overlay still hidden: {}", !platform::is_window_visible(hwnd));
                println!("    cards expected: 1, found: {}", self.app.cards.paints().len());
            }
            _ => return false,
        }
        self.step += 1;
        ctx.request_repaint();
        true
    }
}

impl eframe::App for Check {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        graphics::pace();
        let began = Instant::now();
        if self.hold_alert {
            // As if the pointer had not reached it yet: it closes when a
            // pointer that was inside leaves, and there is none here.
            self.app.st.tooltip_open = true;
            self.app.popup_pointer_inside = false;
        }
        self.app.logic(ctx);
        let colour = jo_overlay::clear_color();
        if self.colours.last() != Some(&colour) {
            self.colours.push(colour);
        }
        self.frames.starts.push(began);
        self.frames.work.push(began.elapsed().as_secs_f32() * 1000.0);
        let ctx = ctx.clone();
        let more = match self.soak {
            Some((seconds, due)) => self.soak(&ctx, seconds, due),
            None => self.script(&ctx),
        };
        if !more {
            let _ = std::fs::remove_dir_all(&self.root);
            std::process::exit(0);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let began = Instant::now();
        self.app.ui(ui);
        if let Some(work) = self.frames.work.last_mut() {
            *work += began.elapsed().as_secs_f32() * 1000.0;
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        jo_overlay::clear_color()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let wgpu = has("--wgpu");
    let only = after("--only").map(|kind| {
        let found = KINDS.iter().find(|(name, _)| *name == kind);
        found.unwrap_or_else(|| panic!("--only takes one of {:?}", KINDS.map(|(name, _)| name))).1
    });
    let soak: Option<f32> = after("--soak").and_then(|s| s.parse().ok());
    let corner = after("--corner").unwrap_or_else(|| "bottom-left".into());
    let profile = after("--profile").unwrap_or_else(|| "Balanced".into());
    println!(
        "corner {corner}, renderer {}, profile {profile}, {:?}",
        if wgpu { "Direct3D 12" } else { "OpenGL" },
        platform::environment()
    );
    let root = std::env::temp_dir().join(format!("jo-motion-check-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("a temporary folder");
    // Kept outside the folder above, which a finished run removes.
    let crashes = std::env::temp_dir().join(format!("jo-motion-check-{}.crash.log", std::process::id()));
    jo_overlay::crashlog::install(&crashes);
    println!("a crash is recorded in {}", crashes.display());
    let config = json!({
        "domain": "example.invalid", "email": "a@example.invalid", "token": "FAKE", "serviceDeskName": "Test desk",
        "projectKey": "TEST", "serviceDeskId": 1, "alertQueues": ["Open"], "alertQueuesAsked": true,
        "overlayWidth": 260, "alpha": 1.0, "alwaysVisible": true, "snapCorner": corner, "theme": "Dark",
        "notificationsEnabled": false, "soundEnabled": false, "motionProfile": profile,
    });
    let config = config.as_object().expect("an object").clone();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Jira Overlay motion check")
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(false)
            .with_active(false)
            .with_resizable(false)
            .with_inner_size([260.0, 60.0])
            .with_position([100.0, 100.0]),
        persist_window: false,
        ..Default::default()
    };
    // Exactly as the app sets them up.
    let options = if wgpu { graphics::direct3d_12(options) } else { graphics::opengl(options) };
    let made = eframe::run_native(
        "Jira Overlay motion check",
        options,
        Box::new(move |cc| {
            let hwnd = platform::hwnd_of(cc).expect("a window");
            let services = Services {
                platform: Arc::new(platform::Windows::new(&root)),
                make_transport: Arc::new(|| Box::new(Offline)),
                latest_release: Arc::new(|| Ok(None)),
            };
            let options = Options { hwnd: Some(hwnd), tray: false, poller: false, hotkey: false };
            let app = OverlayApp::new(&cc.egui_ctx, &root, config, services, Box::new(|_, _| {}), options);
            let me = mine::Me { account_id: "me".into(), name: "Me".into() };
            let issues: Vec<_> =
                (1..3).map(|i| json!({"key": format!("TEST-{i}"), "fields": {"summary": "Made up"}})).collect();
            let list = mine::parse_tickets(&json!({ "issues": issues }), &[], 0).map(mine::MineList::new);
            let update = mine::MineUpdate { me: Some(me), list, notices: vec![] };
            let _ = app.tx.send(UiEvent::Mine(Box::new(update)));
            Ok(Box::new(Check {
                app,
                hwnd,
                start: Instant::now(),
                step: 0,
                watch: None,
                frames: Frames::default(),
                home: Rect { x: 0, y: 0, w: 0, h: 0 },
                root: root.clone(),
                soak: soak.map(|seconds| (seconds, 2.0)),
                only,
                changes: 0,
                settle_at: None,
                paints: vec![],
                hold_alert: false,
                cards_at: None,
                colours: Vec::new(),
            }))
        }),
    );
    if let Err(err) = made {
        println!("could not run: {err}");
    }
}
