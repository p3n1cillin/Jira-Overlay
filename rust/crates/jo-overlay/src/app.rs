//! The overlay application: event handling, timers, window management and
//! actions. Rendering lives in `view`, secondary windows in `windows`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportCommand};
use jo_core::config::{self, Config};
use serde_json::json;

use crate::Exit;
use crate::autoconfig;
use crate::cards::CardsUi;
use crate::finder::{MineUi, SearchUi};
use crate::glide::{self, Glide};
use crate::hotkey::{self, Hotkey};
use crate::learner::{self, AccuracyView, LearnerLines};
use crate::learner_report::LearnerReport;
use crate::model::{Desk, Issue};
use crate::motion::{Drive, Easing, Motion};
use crate::notify::{Kind, Line, Notice, Target, Tone};
use crate::placement::{self, Rect};
use crate::platform::{self, Platform};
use crate::poll::{self, MakeTransport, PollCmd, PollEvent, Poller, Shared};
use crate::popwin::{Pop, PopWins};
use crate::profile::Token;
use crate::quickview::QuickView;
use crate::report::{Outcome, Person};
use crate::reveal::{self, Morph, Painted};
use crate::settings::SettingsForm;
use crate::state::{self, OverlayState};
use crate::tray::Tray;
use crate::updates_ui::{self, LatestRelease, ShareUi, UpdateUi};
use crate::util;
use crate::windows::{AlertPicker, DeskPicker, ReportWindow};

/// Records why the process is ending (`Session::reason`).
pub type RecordReason<'a> = Box<dyn Fn(&str, bool) + 'a>;

/// Wakes the UI thread from any thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Everything outside the process the overlay talks to.
#[derive(Clone)]
pub struct Services {
    pub platform: Arc<dyn Platform>,
    pub make_transport: MakeTransport,
    pub latest_release: LatestRelease,
}

/// Messages to the UI thread.
pub enum UiEvent {
    Poll(PollEvent),
    UpdateChecked {
        release: Option<String>,
        error: Option<String>,
        manual: bool,
    },
    /// A share update check finished.
    ShareChecked(Box<updates_ui::ShareChecked>),
    /// Applying a staged update or "Install now" finished.
    ShareInstalled(Result<Option<String>, String>),
    ReportDone(Outcome),
    PeopleFound(Vec<Person>),
    Menu(tray_icon::menu::MenuId),
    TrayHover,
    TrayClick,
    /// A second launch asked the running overlay to show itself.
    Show,
    /// The global show/hide hotkey was pressed.
    Hotkey,
    /// The global quick-search hotkey was pressed.
    SearchHotkey,
    /// A quick-view fetch finished.
    Ticket {
        key: String,
        result: Box<Result<crate::ticket::Detail, crate::ticket::Problem>>,
    },
    /// A quick search finished (only the latest `seq` is shown).
    Searched {
        seq: u64,
        result: Result<Vec<crate::search::Hit>, crate::search::Failure>,
    },
    /// The Mine thread reported.
    Mine(Box<crate::mine::MineUpdate>),
    /// A hover-preview fetch finished (`None`: it failed).
    Preview {
        queue_id: String,
        issues: Option<Vec<Issue>>,
    },
    /// Setup/the updater asked this installation's apps to stop.
    StopForUpdate,
    /// The Settings panel's file/registry/process reads, done off this thread.
    SettingsFacts(Box<SettingsFacts>),
}

/// What the Settings panel shows that costs file, registry or process
/// probes: read on a background thread, cached, and refreshed whenever
/// Settings open (never on the opening frame).
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsFacts {
    pub learner: Option<LearnerLines>,
    pub accuracy: Option<AccuracyView>,
    pub recovery: Option<(bool, String)>,
    pub startup: bool,
}

impl SettingsFacts {
    pub fn read(root: &Path, platform: &dyn Platform) -> Self {
        let recovery = jo_core::updates::native_install(root).then(|| {
            jo_core::lifecycle::recovery_status(root, |name| jo_core::ipc::component_running(name).unwrap_or(false))
        });
        let status = learner::load_status(&root.join(learner::STATUS_FILE));
        Self {
            learner: status.as_ref().map(learner::learner_lines),
            accuracy: status.as_ref().map(learner::accuracy_view).filter(|v| !v.is_empty()),
            recovery,
            startup: platform.startup_enabled(),
        }
    }
}

/// Frames a newly mapped overlay paints, still invisible, before its
/// entrance starts: mapping a window and its first paint take long enough
/// that most of the fade used to be over before anything was on screen
/// (measured: 245 of 255 steps of opacity in one jump).
const ARRIVE_FRAMES: u8 = 2;
/// The wait's limit: it always appears, however slow the frames are.
const ARRIVE_MAX: Duration = Duration::from_millis(250);

/// A refresh that hasn't answered by now no longer spins its icon.
pub const REFRESH_MAX: Duration = Duration::from_secs(30);

/// How long after start-up the Settings view is laid out once, unseen, so
/// its glyphs are rasterised before the first real open.
pub const PREWARM_AFTER: Duration = Duration::from_secs(3);

/// The settings panel while it is open.
pub struct SettingsPanel {
    pub form: SettingsForm,
    pub desk_inspection: Option<u64>,
    pub desk_setup_message: Option<(&'static str, bool)>,
    pub learner: Option<LearnerLines>,
    /// The learner's 7/30-day accuracy table, when it reported one.
    pub accuracy: Option<AccuracyView>,
    /// `(healthy, message)` for native installs.
    pub recovery: Option<(bool, String)>,
    /// The Windows startup setting as read when the panel was built (a
    /// fresher reading only replaces an untouched checkbox).
    pub startup_read: bool,
}

/// Opening and closing Settings fades through instead of resizing the window: growing a
/// GL window frame by frame exposes unpainted area at every step (DWM shows
/// it black or stale until the next swap), which reads as judder. So the
/// overlay fades out, the window jumps to the settings rect while
/// invisible, holds until a frame has been painted at the new size, then
/// fades in with the Settings content sliding up a few points.
/// (On the Balanced profile; see [`at_pace`].)
pub const OPEN_OUT: Duration = Duration::from_millis(90);
pub const OPEN_IN: Duration = Duration::from_millis(160);
/// A duration at the current profile's pace.
fn at_pace(duration: Duration) -> Duration {
    duration.mul_f32(crate::profile::current().pace)
}

/// `0..=1` through `duration` (all the way with motion off).
fn through(began: Instant, duration: Duration, now: Instant) -> f32 {
    let duration = at_pace(duration).as_secs_f32();
    if duration <= 0.0 { 1.0 } else { now.saturating_duration_since(began).as_secs_f32() / duration }
}

/// Frames painted at the new size before the fade-in starts (the first one
/// must have been presented before any alpha goes up).
pub const OPEN_HOLD_FRAMES: u8 = 2;
/// The hold's safety limit (a size Windows adjusted never "matches").
pub const OPEN_HOLD_MAX: Duration = Duration::from_millis(150);
/// How far (points) the Settings content rises as it fades in.
pub const OPEN_SLIDE: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenPhase {
    /// Fading the compact overlay out where it is.
    Out,
    /// Invisible at the settings rect, waiting for a frame at that size.
    Hold,
    /// Fading in with the Settings content.
    In,
}

/// The Settings fade-through (see [`OPEN_OUT`]).
#[derive(Clone, Copy, Debug)]
pub struct SettingsOpen {
    pub phase: OpenPhase,
    /// When the current phase began.
    pub began: Instant,
    /// The alpha the fade-out starts from.
    pub from_alpha: f32,
    /// The rect the window jumps to.
    pub target: Rect,
    frames_at_size: u8,
    /// To the Settings, or back from them.
    pub to_settings: bool,
    /// The alpha the fade-in ends at (Settings are opaque; the overlay has
    /// its own transparency) and the one it starts from.
    to_alpha: f32,
    in_from: f32,
    /// Where the content was when its fade-out began (points below its
    /// place): it stays there.
    held: f32,
    /// The new content rises into place (not content that never left).
    rises: bool,
}

/// What one frame of the fade-through asks of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpenFrame {
    pub alpha: f32,
    /// Move/resize to the target now (once, at alpha 0).
    pub jump: bool,
    /// The transition is over (alpha 1, settings rect).
    pub done: bool,
}

impl SettingsOpen {
    /// From a visible overlay at `from_alpha`, or (`already_there`: the
    /// window is invisible and already at `target`) straight to the hold.
    pub fn new(from_alpha: f32, target: Rect, now: Instant, already_there: bool) -> Self {
        let phase = if already_there { OpenPhase::Hold } else { OpenPhase::Out };
        Self {
            phase,
            began: now,
            from_alpha,
            target,
            frames_at_size: 0,
            to_settings: true,
            to_alpha: 1.0,
            in_from: 0.0,
            held: 0.0,
            rises: true,
        }
    }

    /// Back to content that was fading out, in a window that has not moved
    /// yet: in again from `alpha`.
    pub fn resumed(alpha: f32, target: Rect, now: Instant) -> Self {
        Self { phase: OpenPhase::In, in_from: alpha, rises: false, ..Self::new(alpha, target, now, true) }
    }

    /// Advance one frame; `at_size`: this frame is being painted at the
    /// target size.
    pub fn step(&mut self, now: Instant, at_size: bool) -> OpenFrame {
        let progress =
            |began: Instant, d: Duration| now.saturating_duration_since(began).as_secs_f32() / d.as_secs_f32();
        if self.phase == OpenPhase::Out {
            let t = through(self.began, OPEN_OUT, now);
            let alpha = (self.from_alpha * (1.0 - Easing::LEAVE.at(t))).clamp(0.0, 1.0);
            // The eased tail is invisible well before the end: jump once
            // the layered alpha would round to 0 anyway.
            if t < 1.0 && alpha * 255.0 >= 0.5 {
                return OpenFrame { alpha, jump: false, done: false };
            }
            self.phase = OpenPhase::Hold;
            self.began = now;
            self.frames_at_size = 0;
            return OpenFrame { alpha: 0.0, jump: true, done: false };
        }
        if self.phase == OpenPhase::Hold {
            if at_size {
                self.frames_at_size = self.frames_at_size.saturating_add(1);
            }
            if self.frames_at_size < OPEN_HOLD_FRAMES && progress(self.began, OPEN_HOLD_MAX) < 1.0 {
                return OpenFrame { alpha: 0.0, jump: false, done: false };
            }
            // The fade-in starts from 0 on this frame: on a real window the
            // surface at the new size reaches the screen a frame after egui
            // first lays out at that size (measured: fading in one frame
            // earlier showed the old-size surface over black at 25%).
            self.phase = OpenPhase::In;
            self.began = now;
        }
        let t = through(self.began, OPEN_IN, now);
        if t >= 1.0 {
            return OpenFrame { alpha: self.to_alpha, jump: false, done: true };
        }
        let alpha = self.in_from + (self.to_alpha - self.in_from) * Easing::FADE.at(t);
        OpenFrame { alpha: alpha.clamp(0.0, 1.0), jump: false, done: false }
    }

    /// The window shows the Settings content: the old content until the
    /// fade-out ends, the new from then on.
    pub fn shows_settings(&self) -> bool {
        (self.phase != OpenPhase::Out) == self.to_settings
    }

    /// How far below its resting place the content is drawn.
    pub fn slide(&self, now: Instant) -> f32 {
        match self.phase {
            OpenPhase::Out => self.held,
            _ if !self.rises => 0.0,
            OpenPhase::Hold => crate::profile::distance(OPEN_SLIDE),
            OpenPhase::In => {
                let t = through(self.began, OPEN_IN, now);
                crate::profile::distance(OPEN_SLIDE) * (1.0 - placement::ease_out(t.min(1.0)))
            }
        }
    }
}

/// A press that may become a window drag.
#[derive(Clone, Copy)]
pub struct Drag {
    pub cursor0: (i32, i32),
    pub win0: (i32, i32),
    pub moved: bool,
}

pub struct OverlayApp<'a> {
    pub st: OverlayState,
    pub svc: Services,
    pub root: PathBuf,
    pub tx: Sender<UiEvent>,
    rx: Receiver<UiEvent>,
    pub waker: Waker,
    poll: Option<Sender<PollCmd>>,
    record_reason: RecordReason<'a>,
    pub exit: Exit,
    pub closing: bool,
    pub updates: UpdateUi,
    /// Signed automatic updates from the IT update folder.
    pub share: ShareUi,
    report_previous_at: Option<Instant>,
    /// When the next stats (slow-path) refresh is due (`None`: unknown,
    /// or one was just asked for).
    pub stats_due: Option<Instant>,
    pub hwnd: Option<isize>,
    applied_mapped: bool,
    applied_alpha: f32,
    /// How the window moves as a whole, and how far from `rect` it is
    /// drawn as it comes and goes (physical pixels).
    pub glide: Glide,
    applied_offset: i32,
    /// Just mapped: since when, and the frames painted since. Its entrance
    /// waits for them (see [`ARRIVE_FRAMES`]).
    unseen: Option<(Instant, u8)>,
    /// 0 dark, 1 light, and between them while the theme changes.
    /// A refresh the user asked for is under way, since when.
    pub refreshing: Option<Instant>,
    theme_blend: Motion<f32>,
    /// The pop-up windows beside the overlay.
    pub pops: PopWins,
    /// The app icon in the quick view's header.
    pub panel_icon: Option<(egui::TextureHandle, u32)>,
    /// The display scale last frame (0 before the first).
    applied_ppp: f32,
    /// The overlay's rectangle in physical pixels (kept even without a real window).
    pub rect: Rect,
    /// Fonts and visuals are installed on the first frame.
    styled: bool,
    pub settings: Option<SettingsPanel>,
    next_desk_inspection: u64,
    /// Opening Settings (the fade-through).
    pub opening: Option<SettingsOpen>,
    queue_geom: Option<Rect>,
    pub drag: Option<Drag>,
    pub suppress_click: bool,
    pub snooze_popup: bool,
    pub alert_picker: Option<AlertPicker>,
    pub desk_picker: Option<DeskPicker>,
    pub report: Option<ReportWindow>,
    pub(crate) learner_report: Option<LearnerReport>,
    pub tray: Option<Tray>,
    /// Height the compact content needed last frame (points).
    pub content_height: f32,
    /// Of which the queue rows (shown or scrolled) took this much, and
    /// everything around them the rest (points).
    pub rows_h: f32,
    pub chrome_h: f32,
    /// The change of content or size under way (see [`reveal`]).
    pub morph: Morph,
    /// What the compact view last showed below the header, and which view
    /// it was: (Mine, an error).
    painted: Painted,
    painted_view: (bool, bool),
    /// Animate those changes (headless there is no window to resize, so
    /// tests opt in).
    pub smooth_resize: bool,
    pub ppp: f32,
    /// Whether an alert queue row was hovered last frame.
    pub alert_row_hovered: bool,
    /// Where the snooze button was drawn (the snooze menu opens above it).
    pub snooze_anchor: egui::Rect,
    /// Measured size of the alert popup (points) and its window.
    pub popup_size: Option<egui::Vec2>,
    /// The pointer was over the overlay or the alert popup last frame.
    pub popup_pointer_inside: bool,
    /// The global hotkey thread (real app only).
    pub hotkey: Option<Hotkey>,
    /// Hover previews: per-queue cache and the queue shown, `(id, name)`.
    pub preview: crate::preview::Cache,
    pub preview_queue: Option<(String, String)>,
    /// The row being hovered and since when (a short dwell before fetching).
    pub preview_dwell: Option<(String, Instant)>,
    /// Last time the pointer was on a previewed row or in its popup.
    pub preview_inside: Option<Instant>,
    pub preview_size: Option<egui::Vec2>,
    preview_client: Option<Arc<jo_jira::Jira>>,
    /// Re-read the Windows app theme at this time (and after Settings).
    next_theme_check: Instant,
    pub theme_dirty: bool,
    /// The latest background read for the Settings panel.
    pub settings_facts: Option<SettingsFacts>,
    facts_pending: bool,
    /// When to lay the Settings view out once, unseen (real window only).
    pub prewarm_at: Option<Instant>,
    /// The fitted header title for `(desk name, width, scale)`.
    pub(crate) title_cache: Option<((String, i64, u32), String)>,
    /// Notification cards.
    pub cards: CardsUi,
    /// The ticket quick view, its cache and client.
    pub quick: Option<QuickView>,
    pub tickets: crate::ticket::Cache,
    pub(crate) ticket_client: Option<Arc<jo_jira::Jira>>,
    /// Quick search and its client.
    pub search: Option<SearchUi>,
    pub(crate) search_client: Option<Arc<jo_jira::Jira>>,
    /// The global quick-search hotkey thread (real app only).
    pub search_hotkey: Option<Hotkey>,
    /// "Mine": the user's tickets and smart alerts.
    pub mine: MineUi,
    /// New windows (cards, quick view, search) may be created this frame:
    /// the overlay's own window was showing as it began (see `wake_hidden`).
    pub(crate) can_create: bool,
}

/// Construction options (tests skip the tray and the poller thread).
pub struct Options {
    pub hwnd: Option<isize>,
    pub tray: bool,
    pub poller: bool,
    /// Register the global show/hide hotkey.
    pub hotkey: bool,
}

/// How long the pointer rests on a row before its preview is fetched.
pub const PREVIEW_DWELL: Duration = Duration::from_millis(300);
/// How long a preview survives the pointer leaving row and popup.
pub const PREVIEW_GRACE: Duration = Duration::from_millis(450);
/// How often the Windows light/dark setting is re-read.
pub const THEME_EVERY: Duration = Duration::from_secs(30);

impl<'a> OverlayApp<'a> {
    pub fn new(
        ctx: &egui::Context,
        root: &Path,
        cfg: Config,
        svc: Services,
        record_reason: RecordReason<'a>,
        options: Options,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        let waker: Waker = Arc::new(move || repaint.request_repaint());
        let share = ShareUi::new(root, &cfg, Instant::now());
        let shared = Arc::new(Shared::new(root, cfg));
        let now = Instant::now();
        let mut app = Self {
            st: OverlayState::new(shared.clone()),
            svc,
            root: root.to_path_buf(),
            tx,
            rx,
            waker,
            poll: None,
            record_reason,
            exit: Exit::Quit,
            closing: false,
            updates: UpdateUi::new(now),
            share,
            report_previous_at: Some(now + updates_ui::REPORT_PREVIOUS_AFTER),
            stats_due: None,
            hwnd: options.hwnd,
            applied_mapped: false,
            applied_alpha: -1.0,
            glide: Glide::default(),
            applied_offset: 0,
            unseen: None,
            refreshing: None,
            theme_blend: Motion::new(0.0, 0.002),
            pops: PopWins::default(),
            panel_icon: None,
            applied_ppp: 0.0,
            rect: Rect { x: 100, y: 100, w: 260, h: 60 },
            styled: false,
            settings: None,
            next_desk_inspection: 0,
            opening: None,
            queue_geom: None,
            drag: None,
            suppress_click: false,
            snooze_popup: false,
            alert_picker: None,
            desk_picker: None,
            report: None,
            learner_report: None,
            tray: None,
            content_height: 0.0,
            rows_h: 0.0,
            chrome_h: 150.0,
            morph: Morph::default(),
            painted: Painted::default(),
            painted_view: (false, false),
            smooth_resize: options.hwnd.is_some(),
            ppp: ctx.pixels_per_point(),
            alert_row_hovered: false,
            snooze_anchor: egui::Rect::NOTHING,
            popup_size: None,
            popup_pointer_inside: false,
            hotkey: None,
            preview: crate::preview::Cache::default(),
            preview_queue: None,
            preview_dwell: None,
            preview_inside: None,
            preview_size: None,
            preview_client: None,
            next_theme_check: now + THEME_EVERY,
            theme_dirty: false,
            settings_facts: None,
            facts_pending: false,
            prewarm_at: options.hwnd.map(|_| now + PREWARM_AFTER),
            title_cache: None,
            cards: CardsUi::default(),
            quick: None,
            tickets: crate::ticket::Cache::default(),
            ticket_client: None,
            search: None,
            search_client: None,
            search_hotkey: None,
            mine: MineUi::new(shared.read(|c| config::get_str(c, "overlayView", "All") == "Mine")),
            can_create: true,
        };
        app.refresh_settings_facts();
        if let Some(h) = app.hwnd {
            platform::round_corners(h, false);
            if let Some((x, y, w, hgt)) = platform::window_rect(h) {
                app.rect = Rect { x, y, w, h: hgt };
            }
        }
        if options.tray {
            app.tray = Tray::new(&app.root, app.tx.clone(), app.waker.clone());
        }
        if options.hotkey {
            let (tx, waker, root) = (app.tx.clone(), app.waker.clone(), app.root.clone());
            app.hotkey = Hotkey::start(
                &hotkey::configured(&app.config()),
                move || {
                    let _ = tx.send(UiEvent::Hotkey);
                    waker();
                },
                move |message| util::log_error(&root, message),
            );
            let (tx, waker, root) = (app.tx.clone(), app.waker.clone(), app.root.clone());
            app.search_hotkey = Hotkey::start_named(
                "quick-search",
                &hotkey::configured_search(&app.config()),
                move || {
                    let _ = tx.send(UiEvent::SearchHotkey);
                    waker();
                },
                move |message| util::log_error(&root, message),
            );
        }
        if options.poller {
            let (tx, waker) = (app.tx.clone(), app.waker.clone());
            let mine = crate::mine::MinePoller::new(shared.clone(), &app.svc.make_transport, app.mine.view.clone());
            app.mine.tx = Some(crate::mine::spawn(mine, move |update| {
                let _ = tx.send(UiEvent::Mine(Box::new(update)));
                waker();
            }));
            let (tx, waker) = (app.tx.clone(), app.waker.clone());
            let poller = Poller::new(
                shared,
                app.svc.make_transport.clone(),
                Box::new(move |e| {
                    let _ = tx.send(UiEvent::Poll(e));
                    waker();
                }),
            );
            app.poll = Some(poll::spawn(poller));
        }
        app
    }

    pub fn config(&self) -> Config {
        self.st.config()
    }

    /// Install fonts and visuals once, on the context actually rendering.
    pub fn ensure_style(&mut self, ctx: &egui::Context) {
        if !self.styled {
            crate::theme::install_fonts(ctx);
            let light = self.wants_light();
            crate::theme::c::set_light(light);
            self.theme_blend = Motion::new(f32::from(u8::from(light)), 0.002);
            let effects = self.wants_effects();
            crate::profile::apply(effects);
            crate::theme::c::set_contrast(effects.high_contrast.then(|| platform::system_colours().palette()));
            self.st.motion = crate::theme::c::motion();
            crate::theme::install_style(ctx);
            self.styled = true;
        }
    }

    /// The palette the Theme setting (and, for "System", Windows) asks for.
    pub fn wants_light(&self) -> bool {
        crate::theme::wants_light(crate::theme::theme_choice(&self.config()), crate::theme::system_prefers_light)
    }

    /// The motion and effects settings, within what Windows and this
    /// session allow (only the real window asks: tests don't depend on the
    /// machine).
    fn wants_effects(&self) -> crate::profile::Effects {
        use crate::profile::{Choice, Effects, Environment};
        let env = if self.hwnd.is_some() { platform::environment() } else { Environment::FULL };
        Effects::resolve(Choice::from_config(&self.config()), env)
    }

    /// Follow a change in Windows' appearance, accessibility, power or
    /// session state, or in the Appearance settings.
    pub fn follow_theme(&mut self, ctx: &egui::Context, now: Instant) {
        self.blend_theme(ctx);
        if !self.styled || (!self.theme_dirty && now < self.next_theme_check) {
            return;
        }
        self.theme_dirty = false;
        self.next_theme_check = now + THEME_EVERY;
        if let Some(tray) = &mut self.tray {
            tray.follow_dpi();
        }
        let wanted = self.wants_effects();
        let contrast = crate::theme::apply_contrast(ctx, wanted.high_contrast.then(platform::system_colours));
        let effects = crate::theme::apply_effects(ctx, wanted) || contrast;
        self.st.motion = crate::theme::c::motion();
        let to = f32::from(u8::from(self.wants_light()));
        let time = ctx.input(|i| i.time);
        // Nobody sees a hidden overlay change: it is simply in the new
        // theme when it next appears.
        let seen = self.st.mapped
            || self.quick.is_some()
            || self.search.is_some()
            || self.report.is_some()
            || self.learner_report.is_some();
        let drive = if seen { Token::Theme.drive() } else { Drive::Cut };
        let palette = self.theme_blend.target() != to;
        self.theme_blend.go(to, drive, time);
        self.blend_theme(ctx);
        if palette || effects {
            ctx.request_repaint();
        }
    }

    /// Paint with the theme as far as its change has got.
    fn blend_theme(&mut self, ctx: &egui::Context) {
        let time = ctx.input(|i| i.time);
        if !self.styled {
            return;
        }
        let changed = crate::theme::apply_blend(ctx, self.theme_blend.value(time));
        // For as long as it runs, not just when a colour moved: right after
        // it starts every colour can still round to the old one, and the
        // change then stalled until the next clock tick and jumped.
        if changed || self.theme_blend.moving(time) {
            ctx.request_repaint();
        }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.st.shared
    }

    pub fn send_poll(&self, cmd: PollCmd) {
        if let Some(tx) = &self.poll {
            let _ = tx.send(cmd);
        }
    }

    // ── Per-frame logic (runs whether or not the overlay is shown) ─────────

    pub fn logic(&mut self, ctx: &egui::Context) {
        self.ppp = ctx.pixels_per_point();
        self.can_create = self.hwnd.is_none_or(platform::is_window_visible);
        let now = Instant::now();
        while let Ok(event) = self.rx.try_recv() {
            self.handle(ctx, event, now);
        }
        if self.updates.next_check.is_some_and(|at| now >= at) {
            self.check_updates(false);
        }
        self.share_logic(now);
        if self.report_previous_at.is_some_and(|at| now >= at) {
            self.report_previous_at = None;
            let platform = self.svc.platform.clone();
            self.updates.report_previous(&self.root, platform.as_ref());
        }
        self.st.refresh_status(now);
        self.follow_theme(ctx, now);
        self.follow_scale(ctx);
        let arriving = self
            .unseen
            .is_some_and(|(since, frames)| frames < ARRIVE_FRAMES && now.saturating_duration_since(since) < ARRIVE_MAX);
        if arriving && self.st.visible {
            self.hold_entrance(now);
        } else {
            self.unseen = None;
            self.glide.show(self.st.visible, now);
        }
        let fading = self.st.tick(now);
        self.tick_opening(ctx, now);
        let cards_due = self.cards_logic(now);
        let search_due = self.search_logic(now);
        if let Some((x, y)) = self.glide.step(now) {
            let rect = Rect { x, y, ..self.rect };
            let area = self.work_area_at(x + rect.w / 2, y + rect.h / 2);
            self.set_rect(placement::within_work_area(rect, area));
        }
        let gliding = self.glide.running() || (self.glide.arriving(now) && self.st.mapped);
        let animating = fading || gliding || self.unseen.is_some() || self.opening.is_some() || self.drag.is_some();
        self.apply_window();
        self.wake_hidden(ctx);
        if let Some(pending) = self.st.tray_pending.take()
            && let Some(tray) = &mut self.tray
        {
            tray.show_state(&pending);
        }
        if animating {
            ctx.request_repaint();
        } else {
            let deadlines = [
                self.st.show_at,
                self.updates.next_check,
                Some(self.share.next_due()),
                self.report_previous_at,
                self.next_tick(now, chrono::Local::now()),
                Some(self.next_theme_check),
                // Only a shown overlay paints, so only then is it due.
                self.prewarm_at.filter(|_| self.st.visible && self.st.mapped),
                cards_due,
                search_due,
                // A quick view with a running SLA counts down every second.
                self.quick_view_ticks().then(|| crate::clock::next_second(now, chrono::Local::now())),
            ];
            if let Some(next) = deadlines.into_iter().flatten().min() {
                ctx.request_repaint_after(next.saturating_duration_since(now));
            }
        }
    }

    fn handle(&mut self, ctx: &egui::Context, event: UiEvent, now: Instant) {
        match event {
            UiEvent::Poll(PollEvent::Fetched(snapshot)) => {
                self.stats_due = snapshot.next_stats_in.map(|d| now + d);
                self.refreshing = None;
                self.st.snap = *snapshot;
                self.update_ui_logged(now);
            }
            UiEvent::Poll(PollEvent::OfferAlertPicker(names)) => {
                // Already answered (an offer can race the answer's save).
                let asked = util::truthy(self.config().get("alertQueuesAsked"));
                if self.alert_picker.is_none() && !asked && !names.is_empty() {
                    self.alert_picker = Some(AlertPicker::new(names));
                }
            }
            UiEvent::Poll(PollEvent::DeskConfigured(changes)) => {
                let Some(summary) = changes.first() else { return };
                let details = if changes.len() > 1 {
                    format!("Review all {} changes in Settings", changes.len())
                } else {
                    "Review in Settings".into()
                };
                self.raise(Notice::new(
                    Kind::Setup,
                    "Set up for your desk",
                    vec![Line::text(summary, Tone::Plain), Line::text(details, Tone::Dim)],
                    Target::Settings,
                    "desk-auto-configured".into(),
                ));
            }
            UiEvent::Poll(PollEvent::DeskProposal { request, proposal }) => {
                if let Some(panel) = &mut self.settings
                    && panel.desk_inspection == Some(request)
                {
                    panel.desk_inspection = None;
                    panel.desk_setup_message = Some(match proposal {
                        Some(p) if p.as_ref() != &autoconfig::Proposal::default() => {
                            autoconfig::apply_to_form(&p, &mut panel.form);
                            ("Filled in from your desk. Check, then Save.", false)
                        }
                        Some(_) => ("No settings could be inferred from this desk.", false),
                        None => ("Could not inspect your desk. Try again when Jira is connected.", true),
                    });
                }
            }
            UiEvent::Poll(PollEvent::PickDesk { desks, reply }) => {
                self.desk_picker = Some(DeskPicker::new(desks, reply))
            }
            UiEvent::UpdateChecked { release, error, manual } => {
                let (cfg, platform) = (self.config(), self.svc.platform.clone());
                if let Some(card) = self.updates.finished(release, error, manual, &cfg, now, platform.as_ref()) {
                    self.raise(card);
                }
            }
            UiEvent::ShareChecked(outcome) => {
                let platform = self.svc.platform.clone();
                self.share.checked(now, *outcome, platform.as_ref());
            }
            UiEvent::ShareInstalled(outcome) => {
                let platform = self.svc.platform.clone();
                self.share.installed(outcome, platform.as_ref());
            }
            UiEvent::ReportDone(outcome) => {
                if let Some(report) = &mut self.report {
                    report.done(outcome);
                }
            }
            UiEvent::PeopleFound(people) => {
                if let Some(picker) = self.report.as_mut().and_then(|r| r.picker.as_mut()) {
                    picker.discovered(people);
                }
            }
            UiEvent::Menu(id) => self.menu(ctx, &id, now),
            UiEvent::TrayHover => {
                if let Some(tray) = &mut self.tray {
                    tray.follow_dpi();
                    tray.refresh_learner_item(&self.root);
                }
            }
            UiEvent::TrayClick => self.tray_toggle(now),
            UiEvent::Show => self.st.user_show(now),
            UiEvent::Hotkey => self.tray_toggle(now),
            UiEvent::SearchHotkey => self.open_search(),
            UiEvent::Ticket { key, result } => {
                self.tickets.finish(&key, *result, now);
                ctx.request_repaint();
            }
            UiEvent::Searched { seq, result } => {
                self.search_finished(seq, result);
                ctx.request_repaint();
            }
            UiEvent::Mine(update) => {
                self.mine_update(*update);
                ctx.request_repaint();
            }
            UiEvent::Preview { queue_id, issues } => {
                self.preview.finish(&queue_id, issues, now);
                ctx.request_repaint();
            }
            UiEvent::StopForUpdate => {
                (self.record_reason)("update", false);
                self.close(ctx);
            }
            UiEvent::SettingsFacts(facts) => {
                self.facts_pending = false;
                if let Some(panel) = &mut self.settings {
                    panel.learner = facts.learner.clone();
                    panel.accuracy = facts.accuracy.clone();
                    panel.recovery = facts.recovery.clone();
                    if panel.form.startup == panel.startup_read {
                        panel.form.startup = facts.startup;
                    }
                    panel.startup_read = facts.startup;
                    ctx.request_repaint();
                }
                self.settings_facts = Some(*facts);
            }
        }
    }

    /// Open a page, but only ever one on the configured Jira site.
    pub fn open_site_url(&self, url: &str) {
        let site = format!("https://{}/", config::get_str(&self.config(), "domain", ""));
        if site.len() > "https:///".len() && url.starts_with(&site) {
            self.svc.platform.open_url(url);
        }
    }

    /// A card, the quick view or the search box needs its window while the
    /// overlay is hidden. eframe can create a window only in a frame of a
    /// window that is showing (a hidden one is drawn from a timer that has
    /// no event loop to create windows with), so the overlay's window is
    /// shown at zero opacity (invisible, letting clicks through) for the one
    /// frame that creates them; the next frame hides it again.
    fn wake_hidden(&mut self, ctx: &egui::Context) {
        let Some(h) = self.hwnd else { return };
        if self.st.mapped || self.can_create {
            return;
        }
        let waiting = !self.cards.all_created()
            || (self.quick.is_some() && !self.pops.exists(Pop::QuickView))
            || (self.search.is_some() && !self.pops.exists(Pop::Search));
        if waiting {
            platform::set_alpha(h, 0.0);
            self.applied_alpha = 0.0;
            platform::set_mapped(h, true);
            self.applied_mapped = true;
            ctx.request_repaint();
        }
    }

    /// Re-read the Settings panel's facts on a background thread.
    pub fn refresh_settings_facts(&mut self) {
        if self.facts_pending {
            return;
        }
        self.facts_pending = true;
        let (root, platform, tx, waker) =
            (self.root.clone(), self.svc.platform.clone(), self.tx.clone(), self.waker.clone());
        let spawned = std::thread::Builder::new().name("settings-facts".into()).spawn(move || {
            let facts = SettingsFacts::read(&root, platform.as_ref());
            let _ = tx.send(UiEvent::SettingsFacts(Box::new(facts)));
            waker();
        });
        if spawned.is_err() {
            self.facts_pending = false;
        }
    }

    /// `_update_ui`, with a failure logged instead of stopping the app.
    pub fn update_ui_logged(&mut self, now: Instant) {
        let platform = self.svc.platform.clone();
        let st = &mut self.st;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| st.update_ui(now, platform.as_ref())));
        if let Err(panic) = outcome {
            let detail = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()));
            util::log_error(&self.root, &format!("repaint failed:\n{}", detail.unwrap_or_default()));
        }
    }

    fn menu(&mut self, ctx: &egui::Context, id: &tray_icon::menu::MenuId, now: Instant) {
        let Some(item) = self.tray.as_ref().and_then(|t| t.item(id)) else { return };
        match item {
            crate::tray::Item::ShowHide => self.tray_toggle(now),
            crate::tray::Item::TeamReport => self.open_report(ctx),
            crate::tray::Item::LearnerReport => self.open_learner_report(ctx),
            crate::tray::Item::CheckUpdates => self.check_updates(true),
            crate::tray::Item::Quit => self.quit(ctx),
        }
    }

    fn tray_toggle(&mut self, now: Instant) {
        if self.st.visible { self.hide_by_user(now) } else { self.st.user_show(now) }
    }

    /// Footer, tray or hotkey hide. Settings close at once first (back to
    /// the compact size): hiding with the panel still open left the overlay
    /// unmapped with no way to show it again.
    pub fn hide_by_user(&mut self, now: Instant) {
        self.end_drag();
        if self.st.in_settings || self.settings.is_some() || self.opening.is_some() {
            self.close_settings_now();
        }
        self.st.user_hide(now);
    }

    /// Drop the Settings panel without its collapse animation (or the rest
    /// of its opening: the alpha stays where it is for the caller's fade).
    pub fn close_settings_now(&mut self) {
        self.st.in_settings = false;
        self.st.geom_animating = false;
        self.opening = None;
        self.settings = None;
        if let Some(compact) = self.queue_geom {
            self.set_rect(compact);
        }
        self.st.resize_requested = true;
    }

    /// Push alpha/mapping to the real window (alpha first, so a show never
    /// flashes at full opacity).
    fn apply_window(&mut self) {
        let Some(h) = self.hwnd else { return };
        // About to be mapped. Whoever asked for it (a hotkey, the tray)
        // may have done so a frame ago, so its entrance can be under way.
        if self.st.mapped && !self.applied_mapped && self.st.visible {
            let now = Instant::now();
            self.unseen = self.hold_entrance(now).then_some((now, 0));
        }
        // Settings place the window themselves (with their own fade).
        let settings = self.st.in_settings || self.opening.is_some();
        let (r, now) = (self.rect, Instant::now());
        let offset = if settings || !self.glide.away(now) {
            0
        } else {
            self.glide.offset(r, self.work_area_at(r.x + r.w / 2, r.y + r.h / 2), self.ppp, now)
        };
        if offset != self.applied_offset {
            self.applied_offset = offset;
            platform::set_window_rect(h, r.x, r.y + offset, r.w, r.h);
        }
        if (self.applied_alpha - self.st.alpha).abs() > 0.001 {
            platform::set_alpha(h, self.st.alpha);
            self.applied_alpha = self.st.alpha;
        }
        if self.applied_mapped != self.st.mapped {
            platform::set_mapped(h, self.st.mapped);
            self.applied_mapped = self.st.mapped;
        }
    }

    /// Put the entrance (fade and slide) back to its start; false when the
    /// overlay isn't fading in.
    fn hold_entrance(&mut self, now: Instant) -> bool {
        let held = self.st.hold_fade_in(now);
        if held {
            self.glide.wait(now);
        }
        held
    }

    /// Moving to a monitor with another scale: winit has already resized
    /// the window to Windows' suggestion, so take the real rectangle back
    /// before refitting at the new scale (otherwise a stale cached size
    /// could match the new target and skip the refit).
    fn follow_scale(&mut self, ctx: &egui::Context) {
        let ppp = ctx.pixels_per_point();
        if (ppp - self.applied_ppp).abs() < 0.001 {
            return;
        }
        let first = self.applied_ppp == 0.0;
        self.applied_ppp = ppp;
        if first {
            return;
        }
        if let Some((x, y, w, h)) = self.hwnd.and_then(platform::window_rect) {
            self.rect = Rect { x, y: y - self.applied_offset, w, h };
        }
        self.glide.stop();
        self.ppp = ppp;
        self.st.resize_requested = true;
        self.painted.clear(); // laid out at the old scale
        if let Some(tray) = &mut self.tray {
            tray.follow_dpi();
        }
        self.popup_size = None;
        self.preview_size = None;
        ctx.request_repaint();
    }

    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
        if let Some(h) = self.hwnd {
            platform::set_window_rect(h, rect.x, rect.y + self.applied_offset, rect.w, rect.h);
        }
    }

    pub fn work_area_at(&self, x: i32, y: i32) -> platform::WorkArea {
        self.svc.platform.work_area(x, y).unwrap_or_else(|| placement::fallback_area(self.svc.platform.screen_size()))
    }

    pub fn corners(&self) -> [(&'static str, (i32, i32)); 4] {
        let r = self.rect;
        placement::corners(self.work_area_at(r.x + r.w / 2, r.y + r.h / 2), r.w, r.h, self.ppp)
    }

    /// Python `_resize` + `_reposition`: width from the config, height from
    /// the content, then placed by the saved corner/position.
    pub fn fit_and_place(&mut self) {
        if self.st.in_settings || self.opening.is_some() || self.drag.is_some_and(|d| d.moved) {
            return;
        }
        let target = self.compact_rect(self.content_height);
        if self.glide.target() == Some((target.x, target.y)) && (target.w, target.h) == (self.rect.w, self.rect.h) {
            return; // already on its way there
        }
        if target != self.rect {
            self.glide.stop();
            self.set_rect(target);
        }
    }

    /// Where the compact overlay goes when its content is `content` points tall.
    fn compact_rect(&mut self, content: f32) -> Rect {
        let cfg = self.config();
        let w = (util::overlay_width(&cfg) as f32 * self.ppp).round() as i32;
        let h = ((content + 2.0) * self.ppp).round() as i32;
        let (current, screen, ppp) = ((self.rect.x, self.rect.y), self.svc.platform.screen_size(), self.ppp);
        let platform = self.svc.platform.clone();
        let (x, y) = self
            .shared()
            .update(|c| placement::reposition(c, current, w, h, ppp, screen, &|x, y| platform.work_area(x, y)));
        Rect { x, y, w, h }
    }

    // ── Drag and snap ──────────────────────────────────────────────────────

    pub fn begin_drag(&mut self) {
        if self.hwnd.is_none() || self.opening.is_some() {
            // Headless (tests): there is no real window to move. Opening
            // Settings: the window is about to jump to its settings rect.
            return;
        }
        if let Some(cursor0) = platform::cursor_pos() {
            self.glide.grab();
            self.drag = Some(Drag { cursor0, win0: (self.rect.x, self.rect.y), moved: false });
        }
    }

    pub(crate) fn update_drag(&mut self, pressed: bool, released: bool, down: bool, native_down: bool) {
        if self.drag.is_none() {
            return;
        }
        if pressed || released || !down || !native_down {
            self.end_drag();
        } else {
            self.drag_motion();
        }
    }

    fn drag_motion(&mut self) {
        let Some(mut drag) = self.drag else { return };
        let Some((cx, cy)) = platform::cursor_pos() else { return };
        let (dx, dy) = (cx - drag.cursor0.0, cy - drag.cursor0.1);
        let threshold = 4.0 * self.ppp;
        if dx.abs() as f32 > threshold || dy.abs() as f32 > threshold {
            drag.moved = true;
        }
        if drag.moved {
            let (x, y) = (drag.win0.0 + dx, drag.win0.1 + dy);
            self.glide.track(x, y, Instant::now());
            // Follow the pointer to the next monitor, even while the window
            // itself is held inside the current monitor's work area.
            let area = self.work_area_at(cx, cy);
            let (x, y) = if self.st.in_settings {
                (x, y)
            } else {
                let corners = placement::corners(area, self.rect.w, self.rect.h, self.ppp);
                glide::attract(&corners, x, y, self.ppp)
            };
            self.set_rect(placement::within_work_area(Rect { x, y, ..self.rect }, area));
        }
        self.drag = Some(drag);
    }

    /// Release: snap to a corner within 60 px, else remember the position.
    fn end_drag(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        self.suppress_click = drag.moved;
        if !drag.moved || self.st.in_settings {
            return;
        }
        let r = self.rect;
        let area = self.work_area_at(r.x + r.w / 2, r.y + r.h / 2);
        let bounded = placement::within_work_area(r, area);
        if bounded != r {
            self.set_rect(bounded);
        }
        let corners = placement::corners(area, r.w, r.h, self.ppp);
        let snapped = placement::snap_target(&corners, self.rect.x, self.rect.y, self.ppp);
        let (x, y) = (self.rect.x, self.rect.y);
        self.shared().update(|c| placement::remember_drop(c, snapped, x, y));
        if let Some(name) = snapped
            && let Some((_, (cx, cy))) = corners.iter().find(|(n, _)| *n == name)
        {
            let now = Instant::now();
            let throw = self.glide.throw(now, self.ppp);
            self.move_to((*cx, *cy), throw, now);
        }
        self.shared().save();
    }

    /// Glide to `to` (at once with motion off), starting at `velocity`.
    fn move_to(&mut self, to: (i32, i32), velocity: egui::Vec2, now: Instant) {
        if !self.glide.settle((self.rect.x, self.rect.y), to, velocity, now) {
            self.set_rect(Rect { x: to.0, y: to.1, ..self.rect });
        }
    }

    /// Double-click on the header: snap to the nearest corner.
    pub fn snap_to_nearest(&mut self) {
        let (name, to) = placement::nearest(&self.corners(), self.rect.x, self.rect.y);
        self.move_to(to, egui::Vec2::ZERO, Instant::now());
        self.shared().update(|c| {
            c.shift_remove("lastX");
            c.shift_remove("lastY");
            c.insert("snapCorner".into(), json!(name));
        });
        self.shared().save();
    }

    // ── Actions ────────────────────────────────────────────────────────────

    pub fn row_url(&self, queue_id: &str) -> String {
        crate::links::queue(&self.config(), queue_id)
    }

    pub fn open_service_desk(&self) {
        self.svc.platform.open_url(&crate::links::desk(&self.config()));
    }

    pub fn open_completed_today(&self) {
        let cfg = self.config();
        let jql = crate::stats::completed_today_jql(&cfg, crate::stats::today());
        self.svc.platform.open_url(&crate::links::jql(&cfg, &jql));
    }

    /// The at-risk tickets in Jira (the same JQL the count used).
    pub fn open_at_risk(&self) {
        let cfg = self.config();
        if let Some(jql) = crate::stats::sla_at_risk_jql(&cfg) {
            self.svc.platform.open_url(&crate::links::jql(&cfg, &jql));
        }
    }

    pub fn ticket_url(&self, key: &str) -> String {
        crate::links::ticket(&self.config(), key)
    }

    /// Fetch a queue's newest tickets for its hover preview, off the UI
    /// thread on a dedicated client (never the poller's), unless cached.
    pub fn request_preview(&mut self, queue_id: &str, queue_name: &str) {
        if !self.preview.begin(queue_id, Instant::now()) {
            return;
        }
        let cfg = self.config();
        let jira =
            self.preview_client.get_or_insert_with(|| Arc::new(poll::client(&cfg, &self.svc.make_transport))).clone();
        let desk = util::id_text(cfg.get("serviceDeskId"));
        let (tx, waker) = (self.tx.clone(), self.waker.clone());
        let (queue_id, queue_name) = (queue_id.to_owned(), queue_name.to_owned());
        let _ = std::thread::Builder::new().name("queue-preview".into()).spawn(move || {
            let issues = crate::preview::fetch(&jira, &desk, &queue_id, &queue_name);
            let _ = tx.send(UiEvent::Preview { queue_id, issues });
            waker();
        });
    }

    /// "Refresh now": queues and stats at once (the countdown restarts
    /// when the result lands).
    pub fn refresh(&mut self) {
        self.stats_due = None;
        self.refreshing = self.poll.is_some().then(Instant::now);
        self.send_poll(PollCmd::Refresh);
    }

    /// When something on screen next changes by the clock alone: the next
    /// whole second while a text that tells the time is shown (the clock, a
    /// countdown, "Updated Nm ago", Settings' next refresh), the next whole
    /// minute while a popup lists ticket ages; never while hidden.
    pub fn next_tick(&self, now: Instant, wall: chrono::DateTime<chrono::Local>) -> Option<Instant> {
        use chrono::Timelike;
        if !(self.st.visible && self.st.mapped) {
            return None;
        }
        let at_risk_countdown =
            self.st.at_risk.is_some() && self.st.snap.at_risk.as_ref().is_some_and(|r| r.breach_at_ms.is_some());
        let second = crate::clock::next_second(now, wall);
        if self.st.status_ticks || at_risk_countdown || self.settings.is_some() || self.mine_ticks() {
            return Some(second);
        }
        if self.st.tooltip_open || self.preview_queue.is_some() {
            return Some(second + Duration::from_secs(u64::from(59 - wall.second().min(59))));
        }
        None
    }

    pub fn snooze_cycle(&mut self) {
        if self.st.is_snoozed() {
            self.st.cancel_snooze(Instant::now());
        } else {
            self.snooze_popup = true;
        }
    }

    pub fn snooze(&mut self, minutes: i64) {
        self.snooze_popup = false;
        self.st.snooze(minutes, Instant::now());
    }

    pub fn close(&mut self, ctx: &egui::Context) {
        self.closing = true;
        self.send_poll(PollCmd::Quit);
        if let Some(tx) = &self.mine.tx {
            let _ = tx.send(crate::mine::MineCmd::Quit);
        }
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Close);
    }

    /// Footer ✕ and tray Quit: a deliberate quit the guardian won't undo.
    pub fn quit(&mut self, ctx: &egui::Context) {
        (self.record_reason)("user-quit", true);
        self.close(ctx);
    }

    pub fn check_updates(&mut self, manual: bool) {
        let cfg = self.config();
        if self.share.active() {
            // IT's update folder decides what is offered; GitHub stays quiet.
            let now = Instant::now();
            self.updates.next_check = Some(now + updates_ui::RECHECK);
            if manual {
                self.share.check_now(now);
            }
            return;
        }
        if !self.updates.begin(manual, &cfg, Instant::now()) {
            return;
        }
        let (lookup, tx, waker) = (self.svc.latest_release.clone(), self.tx.clone(), self.waker.clone());
        let _ = std::thread::Builder::new().name("update-check".into()).spawn(move || {
            let (release, error) = match lookup() {
                Ok(release) => (release, None),
                Err(e) => (None, Some(e)),
            };
            let _ = tx.send(UiEvent::UpdateChecked { release, error, manual });
            waker();
        });
    }

    /// The IT update folder's schedule: check, or install a staged update
    /// once the user is away and no card is showing.
    fn share_logic(&mut self, now: Instant) {
        let cfg = self.config();
        let cards = !self.cards.stack.is_empty();
        let Some(step) = self.share.poll(now, &cfg, jo_core::autoupdate::idle_time, cards) else { return };
        let (root, tx, waker) = (self.root.clone(), self.tx.clone(), self.waker.clone());
        let _ = std::thread::Builder::new().name("share-update".into()).spawn(move || {
            let event = match step {
                jo_core::autoupdate::Step::Check => {
                    UiEvent::ShareChecked(Box::new(updates_ui::share_check(&root, &cfg)))
                }
                jo_core::autoupdate::Step::Apply(staged) => UiEvent::ShareInstalled(
                    jo_core::autoupdate::apply(&staged, &root)
                        .map(|()| Some(staged.version))
                        .map_err(|e| e.to_string()),
                ),
            };
            let _ = tx.send(event);
            waker();
        });
    }

    /// "Install now" (Settings): check the update folder and install at once.
    pub fn install_share_update(&mut self) {
        if !self.share.begin_install() {
            return;
        }
        let (root, cfg, tx, waker) = (self.root.clone(), self.config(), self.tx.clone(), self.waker.clone());
        let _ = std::thread::Builder::new().name("share-install".into()).spawn(move || {
            let outcome = jo_core::autoupdate::install_now(&root, &cfg).map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::ShareInstalled(outcome));
            waker();
        });
    }

    pub fn open_update_download(&mut self) {
        let platform = self.svc.platform.clone();
        self.updates.open_download(&self.root, false, platform.as_ref());
    }

    pub fn open_learner_report(&mut self, ctx: &egui::Context) {
        let mut report = LearnerReport::read(&self.root);
        report.focus = true;
        self.learner_report = Some(report);
        ctx.request_repaint();
    }

    pub fn open_report(&mut self, ctx: &egui::Context) {
        if let Some(report) = &mut self.report {
            report.focus = true;
            return;
        }
        let mut report = ReportWindow::new(&self.config());
        report.refresh(&self.config(), &self.svc, &self.tx, &self.waker);
        self.report = Some(report);
        ctx.request_repaint();
    }

    pub fn open_diagnostics(&self) {
        let p = &self.svc.platform;
        match jo_core::lifecycle::folder(&self.root, false) {
            Ok(path) if !path.is_dir() => p.info("Diagnostic logs", "No lifecycle logs have been recorded yet."),
            Ok(path) => {
                if p.open_folder(&path).is_err() {
                    p.error("Diagnostic logs", "Windows could not open this installation's local diagnostic folder.");
                }
            }
            Err(_) => p.error("Diagnostic logs", "Windows could not open this installation's local diagnostic folder."),
        }
    }

    /// "Reconfigure credentials…": confirm, remove the config and restart.
    pub fn reconfigure(&mut self, ctx: &egui::Context) {
        if !self.svc.platform.ask_yes_no("Reconfigure", "Clear saved credentials and restart setup?") {
            return;
        }
        // The config and its .bak/.bad copies: no token blob outlives this.
        let _ = jo_core::config::forget(&self.shared().config_path());
        self.exit = Exit::Restart;
        self.close(ctx);
    }

    // ── Inline settings ────────────────────────────────────────────────────

    pub fn toggle_settings(&mut self) {
        if self.st.in_settings {
            self.close_settings();
            return;
        }
        let now = Instant::now();
        self.st.in_settings = true;
        self.st.show_at = None;
        self.st.tooltip_open = false;
        self.snooze_popup = false;
        let was_hidden = !self.st.visible;
        if was_hidden {
            self.st.visible = true;
            self.st.alpha = 0.0;
            self.st.mapped = true;
        }
        // Never record an intermediate frame as "the compact overlay".
        if self.queue_geom.is_none() || self.opening.is_none() {
            // Mid-resize, that is where the resize is heading.
            let place = self.glide.target().unwrap_or((self.rect.x, self.rect.y));
            let settled = Rect { x: place.0, y: place.1, ..self.rect };
            self.queue_geom = Some(self.morph.target().unwrap_or(settled));
        }
        self.glide.stop();
        self.morph.stop();
        self.prewarm_at = None; // this open does that work now
        self.settings = Some(self.build_settings());
        // Fresh facts follow a moment later (the panel updates in place).
        self.refresh_settings_facts();
        let compact = self.queue_geom.unwrap_or(self.rect);
        let area = self.work_area_at(compact.x + compact.w / 2, compact.y + compact.h / 2);
        let target = placement::settings_target(compact, area, self.ppp);
        if !self.st.motion {
            self.opening = None;
            self.st.geom_animating = false;
            self.set_rect(target);
            // Settings are read, not glanced at: fully opaque whatever the
            // overlay's transparency (the desktop showed through the text).
            self.st.animate_alpha(1.0, false, now);
            return;
        }
        self.fade_through(target, true, 1.0, now);
    }

    /// Change what the window shows (the Settings or the compact view) and
    /// move it to `target`, only ever while it is invisible. It drives the
    /// alpha itself, from what it is now.
    fn fade_through(&mut self, target: Rect, to_settings: bool, to_alpha: f32, now: Instant) {
        let held = self.settings_slide(now);
        self.st.fade = None;
        let next = if self.st.alpha <= 0.001 {
            self.st.alpha = 0.0;
            self.apply_window();
            self.set_rect(target);
            SettingsOpen::new(0.0, target, now, true)
        } else if self.opening.is_some() && self.rect == target {
            SettingsOpen::resumed(self.st.alpha, target, now)
        } else {
            SettingsOpen { held, ..SettingsOpen::new(self.st.alpha, target, now, false) }
        };
        self.opening = Some(SettingsOpen { to_settings, to_alpha, ..next });
        self.st.geom_animating = true;
    }

    /// Advance the Settings fade-through (before the alpha is applied).
    fn tick_opening(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(mut open) = self.opening else { return };
        if !self.st.visible {
            // Hidden some other way meanwhile: back to compact, and the
            // hide's own fade (already running) finishes the job.
            self.close_settings_now();
            return;
        }
        if !open.to_settings && open.phase == OpenPhase::Hold {
            // Still invisible, and the compact view has been laid out: if it
            // needs another size by now (a saved width, compact rows, new
            // data), take that before anything shows.
            let fitted = self.compact_rect(self.content_height);
            if fitted != open.target {
                open.target = fitted;
                open.frames_at_size = 0;
                self.queue_geom = Some(fitted);
                self.set_rect(fitted);
            }
        }
        let size = ctx.content_rect().size() * ctx.pixels_per_point();
        let near = |a: f32, b: i32| (a.round() as i32 - b).abs() <= 2;
        // Headless (tests) there is no real surface to wait for.
        let at_size = self.hwnd.is_none() || (near(size.x, open.target.w) && near(size.y, open.target.h));
        let frame = open.step(now, at_size);
        self.st.fade = None;
        self.st.alpha = frame.alpha;
        self.st.mapped = true;
        if frame.jump {
            // Invisible first, then move: never a frame of the old content
            // stretched over the new rect.
            self.apply_window();
            self.set_rect(open.target);
        }
        if frame.done {
            self.opening = None;
            self.st.geom_animating = false;
            if !open.to_settings {
                self.settings = None;
                // The content may have changed meanwhile.
                self.st.resize_requested = true;
            }
        } else {
            self.opening = Some(open);
        }
    }

    /// The window shows the Settings panel (on the way in or out, whichever
    /// of the two views is on screen).
    pub fn showing_settings(&self) -> bool {
        self.settings.is_some() && self.opening.map_or(self.st.in_settings, |o| o.shows_settings())
    }

    /// The content's offset as it fades in (points).
    pub fn settings_slide(&self, now: Instant) -> f32 {
        self.opening.map_or(0.0, |o| o.slide(now))
    }

    /// The panel from the cached background read (read here only when none
    /// has landed yet, in the first moments after start-up).
    pub fn build_settings(&self) -> SettingsPanel {
        let cfg = self.config();
        let names = if self.st.snap.all_queue_names.is_empty() {
            self.st.snap.queues.iter().map(|q| q.name.clone()).collect()
        } else {
            self.st.snap.all_queue_names.clone()
        };
        let facts =
            self.settings_facts.clone().unwrap_or_else(|| SettingsFacts::read(&self.root, self.svc.platform.as_ref()));
        SettingsPanel {
            form: SettingsForm::from_config(&cfg, names, facts.startup),
            desk_inspection: None,
            desk_setup_message: None,
            learner: facts.learner,
            accuracy: facts.accuracy,
            recovery: facts.recovery,
            startup_read: facts.startup,
        }
    }

    pub fn close_settings(&mut self) {
        // Intent, not animation state: a second click is not another close.
        if !self.st.in_settings && self.opening.is_some_and(|o| !o.to_settings) {
            return;
        }
        self.st.in_settings = false;
        let now = Instant::now();
        // Back to the overlay's own transparency (a just-saved one included).
        let alpha = self.st.target_alpha();
        match self.queue_geom.filter(|_| self.st.motion && self.st.visible) {
            Some(compact) => self.fade_through(compact, false, alpha, now),
            None => {
                if self.st.visible {
                    self.st.animate_alpha(alpha, false, now);
                }
                self.close_settings_now();
            }
        }
    }

    pub fn save_settings(&mut self) {
        let Some(panel) = &self.settings else { return };
        let p = self.svc.platform.clone();
        if let Some(problem) = crate::settings::team_folder_problem(&panel.form.team_folder) {
            p.error("Shared learning folder", &format!("{problem}\n\nSettings have not been saved."));
            return;
        }
        if !p.set_startup(panel.form.startup) {
            p.error(
                "Windows startup",
                "Windows did not allow the startup setting to be changed. Other settings have not been saved; check your Windows permissions and try again.",
            );
            return;
        }
        let form = panel.form.clone();
        let reset_sla = self.shared().update(|c| form.apply(c));
        self.shared().save();
        if let Some(hk) = &self.hotkey {
            hk.set(&hotkey::configured(&self.config()));
        }
        if let Some(hk) = &self.search_hotkey {
            hk.set(&hotkey::configured_search(&self.config()));
        }
        if let Some(tx) = &self.mine.tx {
            let _ = tx.send(crate::mine::MineCmd::Settings);
        }
        self.theme_dirty = true;
        // The rows stay until the re-poll replaces them: clearing them left
        // the overlay empty meanwhile (for as long as Jira was offline).
        self.st.flashes.clear();
        self.stats_due = None; // a new interval applies from the re-poll
        self.send_poll(PollCmd::SettingsSaved { reset_sla });
        self.close_settings();
    }

    pub fn inspect_desk(&mut self) {
        let Some(panel) = &mut self.settings else { return };
        if panel.desk_inspection.is_some() {
            return;
        }
        self.next_desk_inspection += 1;
        let request = self.next_desk_inspection;
        if self.poll.as_ref().is_some_and(|tx| tx.send(PollCmd::InspectDesk(request)).is_ok()) {
            panel.desk_inspection = Some(request);
            panel.desk_setup_message = None;
        } else {
            panel.desk_setup_message = Some(("Could not inspect your desk. Try again when Jira is connected.", true));
        }
    }

    // ── Secondary windows' results ─────────────────────────────────────────

    /// The first-run picker closed (any way): asked and answered.
    pub fn alert_picker_closed(&mut self, chosen: Option<Vec<String>>) {
        self.alert_picker = None;
        self.shared().update(|c| {
            if let Some(chosen) = &chosen {
                c.insert("alertQueue".into(), json!(chosen.first().cloned().unwrap_or_default()));
                c.insert("alertQueues".into(), json!(chosen));
            }
            c.insert("alertQueuesAsked".into(), json!(true));
        });
        self.shared().save();
        if !config::get_str(&self.config(), "alertQueue", "").is_empty() {
            self.refresh();
        }
    }

    pub fn desk_picked(&mut self, desk: Option<Desk>) {
        if let Some(picker) = self.desk_picker.take() {
            picker.answer(desk);
        }
    }

    /// After laying out the compact view: start or advance its change of
    /// content or size, and fit the window. `start` is where `layer`'s
    /// shapes below the header begin.
    pub fn morph_compact(
        &mut self,
        ctx: &egui::Context,
        layer: egui::LayerId,
        start: egui::layers::ShapeIdx,
        content_height: f32,
        now: Instant,
    ) {
        let view = (self.mine.showing(), self.st.body_error.is_some());
        let animate = self.smooth_resize
            && self.st.motion
            && self.st.visible
            && self.st.mapped
            && !self.st.in_settings
            && self.opening.is_none()
            && !self.drag.is_some_and(|d| d.moved)
            && !self.painted.is_empty();
        if animate {
            self.content_height = content_height;
            let target = self.compact_rect(content_height);
            let heading = self.morph.target().unwrap_or(self.rect);
            if view != self.painted_view || target.h != heading.h {
                self.glide.stop(); // the change of size moves it from here
                self.morph.start(self.rect, target, now);
            }
        } else {
            self.morph.stop();
        }
        self.painted_view = view;
        if !self.morph.running() {
            self.after_compact_frame(content_height);
        }
        let size = ctx.content_rect().size() * ctx.pixels_per_point();
        let near = |a: f32, b: i32| (a.round() as i32 - b).abs() <= 2;
        let at_size =
            self.hwnd.is_none() || self.morph.target().is_some_and(|t| near(size.x, t.w) && near(size.y, t.h));
        let (rect, text) = self.morph.step(now, at_size);
        if let Some(rect) = rect.filter(|r| *r != self.rect) {
            self.set_rect(rect);
        }
        if self.morph.running() {
            ctx.request_repaint();
        }
        if self.smooth_resize {
            reveal::apply(ctx, layer, start, text, &mut self.painted);
        }
    }

    /// Fit the window after a compact frame (Python `root.after(10, _resize)`).
    pub fn after_compact_frame(&mut self, content_height: f32) {
        self.content_height = content_height;
        // Refit whenever the window's height doesn't match its content, mapped
        // or not: rows usually arrive while the overlay is still hidden, and a
        // change-only check then left it at its 60 px start-up height.
        let wanted_h = ((content_height + 2.0) * self.ppp).round() as i32;
        let mismatch = wanted_h != self.rect.h;
        if (self.st.resize_requested || mismatch) && self.drag.is_none() {
            self.st.resize_requested = false;
            self.fit_and_place();
        }
    }

    /// A frame of the overlay was painted.
    pub fn painted_frame(&mut self) {
        if let Some((_, frames)) = &mut self.unseen {
            *frames = frames.saturating_add(1);
        }
    }

    /// The header's title, fitted to the space (measured once per desk name,
    /// width and scale, not every frame).
    pub fn title_text(&mut self, ui: &egui::Ui) -> String {
        let (desk, width) = self
            .shared()
            .read(|cfg| (config::get_str(cfg, "serviceDeskName", "JIRA").to_owned(), util::overlay_width(cfg)));
        // The "All | Mine" switch takes room from the title when it shows.
        let switch = if self.showing_settings() { 0.0 } else { self.view_switch_width(ui) };
        let key = (desk, width * 1000 + switch.round() as i64, self.ppp.to_bits());
        if let Some((cached, title)) = &self.title_cache
            && *cached == key
        {
            return title.clone();
        }
        let title = self.fit_title(ui, &key.0, width, switch);
        self.title_cache = Some((key, title.clone()));
        title
    }

    fn fit_title(&self, ui: &egui::Ui, desk: &str, width: i64, switch: f32) -> String {
        // Overlay width less the padding, the gear's glyph, a gap and the
        // view switch.
        let grid = |v: f32| v as i64;
        let avail = (width - 2 * grid(crate::view::grid::PAD_X) - grid(crate::view::grid::ICON) - 10) as f32 - switch;
        let font = crate::theme::title();
        // Measured as the header draws them: the dot's lead, then the name,
        // letter-spaced when the candidate carries (thin-space) tracking.
        let measure = |t: &str| {
            let name = t.strip_prefix("● ").unwrap_or(t);
            let spacing = if name.contains('\u{2009}') { crate::theme::TITLE_TRACKING } else { 0.0 };
            let plain = name.replace('\u{2009}', "");
            crate::view::grid::TITLE_LEAD + crate::widgets::spaced_width(ui.painter(), &plain, &font, spacing)
        };
        state::fit_title(desk, avail, measure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: Rect = Rect { x: 10, y: 20, w: 400, h: 700 };

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn opening_fades_out_jumps_once_holds_then_fades_in() {
        let t0 = Instant::now();
        let mut open = SettingsOpen::new(0.8, TARGET, t0, false);
        assert_eq!(open.phase, OpenPhase::Out);
        assert!(!open.shows_settings(), "the compact view fades out where it is");
        assert_eq!(open.slide(t0), 0.0);

        // Out: from the overlay's own alpha down, never up, until the jump.
        let mut last = 0.8;
        let mut t1 = None;
        for i in 0..=OPEN_OUT.as_millis() as u64 {
            let f = open.step(t0 + ms(i), true);
            assert!(!f.done);
            if f.jump {
                // Exactly once, at alpha 0, once the alpha rounds to nothing.
                assert_eq!(f.alpha, 0.0);
                assert!(last * 255.0 < 2.0, "{i} ms: jumped while still visible ({last})");
                t1 = Some(t0 + ms(i));
                break;
            }
            assert!(f.alpha <= last + 1e-6 && f.alpha <= 0.8, "{i} ms: {} after {last}", f.alpha);
            last = f.alpha;
        }
        let t1 = t1.expect("the jump happens within the fade-out");
        assert!(t1 >= t0 + ms(60), "not cut short: {:?}", t1 - t0);
        assert_eq!(open.phase, OpenPhase::Hold);
        assert!(open.shows_settings());
        assert_eq!(open.slide(t1), OPEN_SLIDE);

        // Hold: invisible until enough frames were painted at the new size.
        assert_eq!(open.step(t1 + ms(16), false), OpenFrame { alpha: 0.0, jump: false, done: false });
        assert_eq!(open.phase, OpenPhase::Hold, "a frame at the old size doesn't count");
        let mut at = t1 + ms(16);
        for _ in 1..OPEN_HOLD_FRAMES {
            at += ms(16);
            assert_eq!(open.step(at, true).alpha, 0.0);
            assert_eq!(open.phase, OpenPhase::Hold);
        }
        // The frame that completes the hold starts the fade-in, from 0.
        let t2 = at + ms(16);
        assert_eq!(open.step(t2, true), OpenFrame { alpha: 0.0, jump: false, done: false });
        assert_eq!((open.phase, open.began), (OpenPhase::In, t2));

        // In: up to fully opaque, never down, the content rising into place.
        let (mut last, mut last_slide) = (0.0, OPEN_SLIDE);
        for i in 1..OPEN_IN.as_millis() as u64 {
            let f = open.step(t2 + ms(i), true);
            assert!(!f.jump && !f.done);
            assert!(f.alpha >= last - 1e-6 && f.alpha < 1.0, "{i} ms: {} after {last}", f.alpha);
            let slide = open.slide(t2 + ms(i));
            assert!(slide <= last_slide + 1e-6 && slide >= 0.0);
            (last, last_slide) = (f.alpha, slide);
        }
        let f = open.step(t2 + OPEN_IN, true);
        assert_eq!(f, OpenFrame { alpha: 1.0, jump: false, done: true });
        assert_eq!(open.slide(t2 + OPEN_IN), 0.0);
    }

    #[test]
    fn closing_shows_settings_only_while_they_fade_out() {
        let t0 = Instant::now();
        let closing = |o: SettingsOpen| SettingsOpen { to_settings: false, to_alpha: 0.8, ..o };
        let mut close = closing(SettingsOpen::new(1.0, TARGET, t0, false));
        assert!(close.shows_settings(), "the Settings fade out where they are");
        assert!(close.step(t0 + OPEN_OUT, true).jump);
        assert!(!close.shows_settings(), "and only the compact view is shown at its size");
        for i in 1..=u64::from(OPEN_HOLD_FRAMES) {
            assert_eq!(close.step(t0 + OPEN_OUT + ms(i), true).alpha, 0.0);
        }
        let end = close.began + OPEN_IN;
        assert!(close.step(end - ms(1), true).alpha <= 0.8, "never above its own transparency");
        assert_eq!(close.step(end, true), OpenFrame { alpha: 0.8, jump: false, done: true });

        // Back while the old content was still fading out: it returns from
        // where it was, with nothing to move or rise.
        let mut back = closing(SettingsOpen::resumed(0.4, TARGET, t0));
        assert!((back.step(t0, true).alpha - 0.4).abs() < 1e-3);
        assert!(back.slide(t0) == 0.0 && !back.step(t0 + ms(80), true).jump);
        // Away again while new content was rising: it stays where it was.
        let away = SettingsOpen { held: 3.0, ..SettingsOpen::new(0.5, TARGET, t0, false) };
        assert_eq!(away.slide(t0 + ms(30)), 3.0);
    }

    #[test]
    fn opening_never_waits_forever_for_the_new_size() {
        let t0 = Instant::now();
        let mut open = SettingsOpen::new(1.0, TARGET, t0, true);
        assert_eq!(open.phase, OpenPhase::Hold, "already invisible at the target: no fade-out");
        assert!(!open.step(t0 + ms(1), false).jump, "and no second jump");
        assert_eq!(open.phase, OpenPhase::Hold);
        open.step(t0 + OPEN_HOLD_MAX, false);
        assert_eq!(open.phase, OpenPhase::In, "a size Windows adjusted still fades in");
    }

    #[test]
    fn opening_from_a_faded_overlay_starts_from_its_alpha() {
        let t0 = Instant::now();
        let mut open = SettingsOpen::new(0.3, TARGET, t0, false);
        assert!(open.step(t0, true).alpha <= 0.3 + 1e-6, "no flash up to full opacity first");
        // A late frame (a stall) lands on the jump, not past it.
        assert_eq!(open.step(t0 + ms(500), true), OpenFrame { alpha: 0.0, jump: true, done: false });
    }
}
