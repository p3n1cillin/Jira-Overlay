//! Developer playground (never part of the app): the overlay's own motion
//! engine, controls and effects, to look at and tune.
//!
//!     cargo run --release -p jo-overlay --example motion_playground
//!
//! Slow motion slows egui's clock, so everything the engine times (hover,
//! numbers, spinners, themes) slows together. It uses no configuration, no
//! network and no Jira data.

use std::collections::VecDeque;
use std::time::Instant;

use eframe::egui::{self, Align2, Color32, CornerRadius, Id, Rect, Sense, Stroke, Ui, ViewportBuilder, pos2, vec2};
use jo_overlay::motion::{self, Drive, Easing, Keyframes, Motion, Spring, Timeline, Timing, stagger};
use jo_overlay::profile::{self, Choice, Effects, Environment, Physics, Profile, SPEEDS, Token, token};
use jo_overlay::theme::{self, Icon, c};
use jo_overlay::widgets::{self, Check, IconButton};
use jo_overlay::{counter, graphics, platform};

const CURVES: [(&str, Easing); 6] = [
    ("Linear", Easing::Linear),
    ("Out", Easing::OUT),
    ("In-out", Easing::IN_OUT),
    ("Standard", Easing::STANDARD),
    ("Fade", Easing::FADE),
    ("Leave", Easing::LEAVE),
];

struct Playground {
    styled: bool,
    choice: Choice,
    /// Pretend Windows or the session limits things.
    env: Environment,
    /// Slow motion: egui's clock runs at this speed.
    speed: f32,
    real: f64,
    scaled: f64,
    bezier: [f32; 4],
    stiffness: f32,
    damping: f32,
    mass: f32,
    dot: Motion<f32>,
    at_end: bool,
    /// When the last replay started (egui's clock).
    replayed: f64,
    cards: usize,
    count: u64,
    tick: bool,
    pick: usize,
    busy: bool,
    loaded: bool,
    note: bool,
    enabled: bool,
    field: String,
    light: Motion<f32>,
    /// Milliseconds of work in, and between, recent frames.
    work: VecDeque<f32>,
    gaps: VecDeque<f32>,
    last: Option<Instant>,
    frames: u64,
}

fn plot(ui: &mut Ui, size: egui::Vec2, colour: Color32, y: impl Fn(f32) -> f32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect(
        rect,
        CornerRadius::same(theme::R_CHIP),
        c::field(),
        Stroke::new(1.0, c::divider()),
        egui::StrokeKind::Inside,
    );
    // Room above and below for overshoot.
    let at = |x: f32, v: f32| pos2(rect.left() + rect.width() * x, rect.bottom() - rect.height() * (0.15 + 0.7 * v));
    for level in [0.0, 1.0] {
        p.line_segment([at(0.0, level), at(1.0, level)], Stroke::new(1.0, c::divider()));
    }
    let line: Vec<_> = (0..=80).map(|i| i as f32 / 80.0).map(|x| at(x, y(x))).collect();
    p.with_clip_rect(rect).add(egui::Shape::line(line, Stroke::new(1.5, colour)));
}

impl Playground {
    fn effects(&self) -> Effects {
        Effects::resolve(self.choice, self.env)
    }

    fn settings(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Profile and environment");
        ui.horizontal_wrapped(|ui| {
            for p in Profile::ALL {
                widgets::radio_value(ui, &mut self.choice.profile, p, p.name());
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (name, _) in SPEEDS {
                widgets::radio_value(ui, &mut self.choice.speed, name, name);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(Check::new(&mut self.env.animations, "Windows animations (off = reduced motion)"));
            ui.add(Check::new(&mut self.env.high_contrast, "High contrast"));
            ui.add(Check::new(&mut self.env.remote, "Remote Desktop"));
            ui.add(Check::new(&mut self.env.battery_saver, "Battery saver"));
        });
        ui.add(Check::new(&mut self.choice.shadows, "Shadows"));
        let fx = self.effects();
        widgets::label(
            ui,
            &format!(
                "In force: {} · motion {} · pace ×{:.2} · travel ×{:.2} · bounce {} · shadows {}",
                fx.profile.name(),
                fx.motion,
                fx.pace,
                fx.travel,
                fx.bounce,
                fx.shadows
            ),
            theme::regular(8.0),
            c::fg_dim(),
        );
        ui.horizontal(|ui| {
            ui.label("Playback speed");
            ui.add(egui::Slider::new(&mut self.speed, 0.05..=1.0).step_by(0.05));
            if ui.button("Replay").clicked() {
                self.replay(ui.ctx());
            }
        });
    }

    fn replay(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        self.replayed = now;
        self.at_end = !self.at_end;
        let spring = Spring::new(self.stiffness, self.damping, self.mass);
        let drive = if profile::current().motion { Drive::Spring(spring) } else { Drive::Cut };
        self.dot.go(if self.at_end { 1.0 } else { 0.0 }, drive, now);
    }

    fn curves(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Easing curves");
        ui.horizontal_wrapped(|ui| {
            for (name, easing) in CURVES {
                ui.vertical(|ui| {
                    plot(ui, vec2(92.0, 64.0), c::accent(), |x| easing.at(x));
                    widgets::label(ui, name, theme::regular(7.5), c::fg_dim());
                });
            }
        });
        let [x1, y1, x2, y2] = &mut self.bezier;
        ui.horizontal_wrapped(|ui| {
            ui.label("Custom");
            for (v, range) in [(x1, 0.0..=1.0), (y1, -0.5..=1.5), (x2, 0.0..=1.0), (y2, -0.5..=1.5)] {
                ui.add(egui::DragValue::new(v).speed(0.01).range(range));
            }
        });
        let [x1, y1, x2, y2] = self.bezier;
        plot(ui, vec2(200.0, 80.0), c::ok(), |x| Easing::Bezier(x1, y1, x2, y2).at(x));
        let k = Keyframes::new(0.0_f32)
            .to(1.0, Timing::new(0.3, Easing::OUT))
            .to(0.4, Timing::new(0.25, Easing::IN_OUT).after(0.15))
            .to(0.7, Timing::new(0.3, Easing::FADE));
        widgets::label(ui, "Keyframes (with a hold)", theme::regular(7.5), c::fg_dim());
        plot(ui, vec2(200.0, 56.0), c::warn(), |x| k.at(f64::from(x * k.seconds())));
    }

    fn springs(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Springs");
        egui::Grid::new("spring").num_columns(2).show(ui, |ui| {
            for (name, value, range) in [
                ("Stiffness", &mut self.stiffness, 20.0..=1200.0),
                ("Damping", &mut self.damping, 2.0..=90.0),
                ("Mass", &mut self.mass, 0.2..=5.0),
            ] {
                ui.label(name);
                ui.add(egui::Slider::new(value, range));
                ui.end_row();
            }
        });
        let spring = Spring::new(self.stiffness, self.damping, self.mass);
        let kind = match spring.ratio() {
            r if r < 0.995 => "overshoots",
            r if r <= 1.005 => "critically damped",
            _ => "overdamped",
        };
        widgets::label(
            ui,
            &format!("Damping ratio {:.2}: {kind}. The plot shows one second.", spring.ratio()),
            theme::regular(8.0),
            c::fg_dim(),
        );
        plot(ui, vec2(260.0, 90.0), c::accent(), |x| 1.0 - spring.solve(1.0, 0.0, f64::from(x)).0);
        // Click anywhere on the track: it retargets from where it is.
        let (track, resp) = ui.allocate_exact_size(vec2(260.0, 24.0), Sense::click());
        let now = ui.input(|i| i.time);
        if let Some(at) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
            let drive = if profile::current().motion { Drive::Spring(spring) } else { Drive::Cut };
            self.dot.go(((at.x - track.left()) / track.width()).clamp(0.0, 1.0), drive, now);
        }
        let p = ui.painter();
        p.hline(track.x_range(), track.center().y, Stroke::new(2.0, c::divider()));
        let x = track.left() + track.width() * self.dot.value(now);
        p.circle_filled(pos2(x, track.center().y), 8.0, c::accent());
        if self.dot.moving(now) {
            ui.ctx().request_repaint();
        }
        resp.on_hover_text("Click along the line, also while it moves");
        for physics in Physics::ALL {
            let s = physics.spring();
            let text =
                format!("{physics:?}: stiffness {:.0}, damping {:.1}, ratio {:.2}", s.stiffness, s.damping, s.ratio());
            widgets::label(ui, &text, theme::regular(8.0), c::fg_dim());
        }
    }

    fn sequences(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Windows, cards and sequences (Replay)");
        let now = ui.input(|i| i.time);
        let elapsed = now - self.replayed;
        let mut t = Timeline::default();
        let window = t.then(Token::WindowIn.timing());
        let fade = t.with(Token::WindowIn.fade());
        let after = t.then(Token::Part.timing());
        let (area, _) = ui.allocate_exact_size(vec2(360.0, 120.0), Sense::hover());
        let p = ui.painter().with_clip_rect(area);
        p.rect_filled(area, CornerRadius::same(theme::R_POPUP), c::bg_dark());
        // A window from its edge, then its content.
        let rise = profile::distance(token::EDGE) * (1.0 - window.at(elapsed));
        let frame = Rect::from_min_size(area.min + vec2(10.0, 10.0 + rise), vec2(120.0, 100.0));
        let shown = fade.at(elapsed);
        p.add(theme::shadow(4, 12).as_shape(frame, CornerRadius::same(theme::R_POPUP)));
        p.rect_filled(frame, CornerRadius::same(theme::R_POPUP), theme::alpha(c::surface(), shown));
        let words = theme::alpha(c::fg_bright(), after.at(elapsed));
        p.text(frame.center(), Align2::CENTER_CENTER, "then content", theme::regular(8.5), words);
        // Cards, each a little after the one before.
        let slot = (area.height() - 20.0) / self.cards.max(1) as f32;
        for i in 0..self.cards {
            let wait = stagger(i, self.cards, token::STAGGER, token::STAGGER_MOST) * profile::current().pace;
            let timing = Token::WindowIn.timing().after(wait);
            let k = timing.at(elapsed);
            let slide = (1.0 - k) * profile::distance(token::EDGE);
            let y = area.top() + 10.0 + slot * i as f32;
            let card = Rect::from_min_size(pos2(area.left() + 150.0 + slide, y), vec2(196.0, slot - 4.0));
            p.rect_filled(card, CornerRadius::same(theme::R_CHIP), theme::alpha(c::chip(), k));
        }
        if elapsed < f64::from(t.seconds().max(1.0)) {
            ui.ctx().request_repaint();
        }
        ui.horizontal(|ui| {
            ui.label("Cards");
            ui.add(egui::Slider::new(&mut self.cards, 1..=8));
        });
        egui::Grid::new("tokens").num_columns(4).spacing(vec2(14.0, 2.0)).show(ui, |ui| {
            for (i, token) in Token::ALL.into_iter().enumerate() {
                widgets::label(ui, &format!("{token:?}"), theme::regular(8.0), c::fg());
                let ms = token.seconds() * 1000.0;
                widgets::label(ui, &format!("{ms:.0} ms"), theme::regular(8.0), c::fg_dim());
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    }

    fn controls(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Controls");
        let colours = (c::white(), c::accent(), c::accent_hi());
        ui.horizontal_wrapped(|ui| {
            widgets::flat_button(ui, "Press me", theme::bold(9.0), colours, None, self.enabled);
            ui.add(Check::new(&mut self.enabled, "Enabled"));
            ui.add(Check::new(&mut self.tick, "Checkbox"));
        });
        ui.horizontal_wrapped(|ui| {
            for i in 0..3 {
                widgets::radio_value(ui, &mut self.pick, i, format!("Choice {}", i + 1));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for icon in [Icon::Search, Icon::Snooze, Icon::Settings, Icon::Close] {
                let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                let button = IconButton {
                    icon,
                    label: "Example",
                    color: c::fg_dim(),
                    hover_color: c::fg_bright(),
                    chip: vec2(24.0, 24.0),
                    glyph: 14.0,
                    active: None,
                };
                button.show_at(ui, rect, Id::unique(("icon", icon as u8)));
            }
            let field = ui.add(egui::TextEdit::singleline(&mut self.field).desired_width(110.0).hint_text("Field"));
            widgets::field_ring(ui, &field);
            let shown = format!("Choice {}", self.pick + 1);
            egui::ComboBox::from_id_salt("list").icon(widgets::chevron).selected_text(shown).show_ui(ui, |ui| {
                for i in 0..3 {
                    ui.selectable_value(&mut self.pick, i, format!("Choice {}", i + 1));
                }
            });
        });

        widgets::section(ui, "Numbers");
        ui.horizontal_wrapped(|ui| {
            for (text, by) in [("−1", -1_i64), ("+1", 1), ("+37", 37), ("+4,000", 4000)] {
                if ui.button(text).clicked() {
                    self.count = self.count.saturating_add_signed(by);
                }
            }
            if ui.button("Zero").clicked() {
                self.count = 0;
            }
            let (rect, _) = ui.allocate_exact_size(vec2(110.0, 30.0), Sense::hover());
            let text = self.count.to_string();
            let font = theme::bold(15.0);
            let (id, at, value) = (Id::unique("number"), rect.right_center(), (self.count, text.as_str()));
            counter::roll(ui.ctx(), ui.painter(), id, at, Align2::RIGHT_CENTER, value, &font, c::fg_bright());
        });
    }

    fn effects_and_loading(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Theme, shadows and colour");
        ui.horizontal(|ui| {
            if ui.button("Light / dark").clicked() {
                let to = if self.light.target() > 0.5 { 0.0 } else { 1.0 };
                self.light.go(to, Token::Theme.drive(), ui.input(|i| i.time));
            }
            for (drop, blur) in [(2, 6), (4, 12), (6, 18)] {
                let (rect, _) = ui.allocate_exact_size(vec2(64.0, 44.0), Sense::hover());
                let card = rect.shrink2(vec2(10.0, 10.0));
                let radius = CornerRadius::same(theme::R_POPUP);
                ui.painter().add(theme::shadow(drop, blur).as_shape(card, radius));
                ui.painter().rect_filled(card, radius, c::surface());
            }
        });
        widgets::label(
            ui,
            "Backdrop materials (Mica, Acrylic) are not shown: the overlay doesn't use one.",
            theme::regular(8.0),
            c::fg_dim(),
        );

        widgets::section(ui, "Loading, notes and busy states");
        ui.horizontal_wrapped(|ui| {
            ui.add(Check::new(&mut self.busy, "Busy"));
            ui.add(Check::new(&mut self.loaded, "Loaded"));
            ui.add(Check::new(&mut self.note, "Note"));
            let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
            let turn = widgets::spin(ui.ctx(), Id::unique("spin"), self.busy);
            widgets::paint_icon_turned(ui.painter(), Icon::Refresh, rect.center(), 16.0, c::accent(), turn);
            let text = self.note.then_some("Copied");
            if let Some((text, t)) = widgets::passing_note(ui.ctx(), Id::unique("note"), text) {
                widgets::label(ui, &text, theme::regular(8.5), theme::alpha(c::ok(), t));
            }
        });
        let shown = widgets::arrival(ui.ctx(), Id::unique("content"), self.loaded);
        ui.scope(|ui| {
            ui.multiply_opacity(shown);
            for width in [220.0, 160.0, 190.0] {
                if self.loaded {
                    widgets::label(ui, "Loaded content, live from its first frame", theme::regular(9.0), c::fg());
                } else {
                    let (bar, _) = ui.allocate_exact_size(vec2(width, 12.0), Sense::hover());
                    widgets::skeleton_bar(ui.painter(), bar, widgets::shimmer_phase(ui.ctx()), 1.0);
                    ui.add_space(4.0);
                }
            }
        });
    }

    fn diagnostics(&mut self, ui: &mut Ui) {
        widgets::section(ui, "Frame times (measured, real time)");
        let figures = |v: &VecDeque<f32>| {
            let mut sorted: Vec<f32> = v.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let at = |q: f32| sorted.get(((sorted.len().max(1) - 1) as f32 * q) as usize).copied().unwrap_or(0.0);
            (at(0.5), at(0.95), at(1.0))
        };
        let (w, g) = (figures(&self.work), figures(&self.gaps));
        for (name, (mid, high, worst)) in [("Work", w), ("Between frames (gaps over 100 ms are idle, and left out)", g)]
        {
            let text = format!("{name}: median {mid:.2}, 95% {high:.2}, worst {worst:.2} ms");
            widgets::label(ui, &text, theme::regular(8.0), c::fg());
        }
        let (rect, _) = ui.allocate_exact_size(vec2(360.0, 60.0), Sense::hover());
        let p = ui.painter().with_clip_rect(rect);
        p.rect_filled(rect, CornerRadius::same(theme::R_CHIP), c::field());
        let top = 34.0;
        for (ms, colour) in [(1000.0 / 60.0, c::warn()), (1000.0 / 120.0, c::ok())] {
            p.hline(rect.x_range(), rect.bottom() - rect.height() * ms / top, Stroke::new(1.0, colour));
        }
        for (values, colour) in [(&self.gaps, c::fg_dim()), (&self.work, c::accent())] {
            let points = values.iter().enumerate().map(|(i, ms)| {
                pos2(rect.left() + i as f32 * rect.width() / HISTORY as f32, rect.bottom() - rect.height() * ms / top)
            });
            p.add(egui::Shape::line(points.collect(), Stroke::new(1.0, colour)));
        }
        let text = format!(
            "Lines: 16.7 ms (60 Hz) and 8.3 ms (120 Hz). {} frames so far; {} values tracked. It draws only when something moves.",
            self.frames,
            motion::tracked(ui.ctx())
        );
        widgets::label(ui, &text, theme::regular(8.0), c::fg_dim());
        let real = platform::environment();
        widgets::label(ui, &format!("This PC: {real:?}"), theme::regular(7.5), c::fg_dim());
    }
}

const HISTORY: usize = 240;

fn keep(values: &mut VecDeque<f32>, value: f32) {
    if values.len() == HISTORY {
        values.pop_front();
    }
    values.push_back(value);
}

impl eframe::App for Playground {
    /// Slow motion: hand egui a slower clock.
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        if let Some(time) = input.time {
            self.scaled += (time - self.real).clamp(0.0, 0.25) * f64::from(self.speed);
            self.real = time;
            input.time = Some(self.scaled);
        }
    }

    fn logic(&mut self, _: &egui::Context, _: &mut eframe::Frame) {
        graphics::pace();
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let began = Instant::now();
        let ctx = ui.ctx().clone();
        if !std::mem::replace(&mut self.styled, true) {
            theme::install_fonts(&ctx);
            theme::install_style(&ctx);
        }
        theme::apply_effects(&ctx, self.effects());
        let now = ctx.input(|i| i.time);
        theme::apply_blend(&ctx, self.light.value(now));
        if self.light.moving(now) {
            ctx.request_repaint();
        }
        if let Some(gap) = self.last.replace(began).map(|last| (began - last).as_secs_f32() * 1000.0)
            && gap < 100.0
        {
            keep(&mut self.gaps, gap);
        }
        self.frames += 1;

        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, c::bg());
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                ui.columns(2, |columns| {
                    self.settings(&mut columns[0]);
                    self.curves(&mut columns[0]);
                    self.springs(&mut columns[0]);
                    self.sequences(&mut columns[1]);
                    self.controls(&mut columns[1]);
                    self.effects_and_loading(&mut columns[1]);
                    self.diagnostics(&mut columns[1]);
                });
            });
        });
        keep(&mut self.work, began.elapsed().as_secs_f32() * 1000.0);
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        jo_overlay::clear_color()
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Jira Overlay motion playground (development only)")
            .with_inner_size([900.0, 900.0]),
        persist_window: false,
        ..Default::default()
    };
    let options = graphics::opengl(options);
    let playground = Playground {
        styled: false,
        choice: Choice::default(),
        env: Environment::FULL,
        speed: 1.0,
        real: 0.0,
        scaled: 0.0,
        bezier: [0.34, 1.3, 0.64, 1.0],
        stiffness: 320.0,
        damping: 26.0,
        mass: 1.0,
        dot: Motion::new(0.0, 0.001),
        at_end: false,
        replayed: 0.0,
        cards: 4,
        count: 128,
        tick: true,
        pick: 0,
        busy: false,
        loaded: false,
        note: false,
        enabled: true,
        field: String::new(),
        light: Motion::new(0.0, token::REST_T),
        work: VecDeque::new(),
        gaps: VecDeque::new(),
        last: None,
        frames: 0,
    };
    eframe::run_native("Jira Overlay motion playground", options, Box::new(|_| Ok(Box::new(playground))))
}
