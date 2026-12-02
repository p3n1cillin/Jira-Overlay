//! Motion and effects settings: the user's profile, what Windows and this
//! session allow, and the design tokens every animation takes its timing
//! from. Nothing else in the overlay chooses a duration, curve or spring.

use std::cell::Cell;

use jo_core::config::{self, Config};

use crate::motion::{Drive, Easing, Spring, Timing};

/// How much movement and decoration the user wants (`motionProfile`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    /// No non-essential motion and no decorative effects.
    Disabled,
    /// Fast, subtle transitions.
    Minimal,
    #[default]
    Balanced,
    /// Fuller movement, with springs that overshoot slightly.
    Premium,
}

impl Profile {
    pub const ALL: [Self; 4] = [Self::Disabled, Self::Minimal, Self::Balanced, Self::Premium];

    pub fn name(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Minimal => "Minimal",
            Self::Balanced => "Balanced",
            Self::Premium => "Premium",
        }
    }

    pub fn from_name(name: &str) -> Self {
        Self::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(name.trim())).unwrap_or_default()
    }
}

/// `motionSpeed` choices: a multiplier on every duration.
pub const SPEEDS: [(&str, f32); 3] = [("Slower", 1.4), ("Normal", 1.0), ("Faster", 0.7)];

/// The user's choices, from the config (absent keys mean the defaults).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    pub profile: Profile,
    pub speed: &'static str,
    /// `windowShadows`: shadows under menus and pop-ups.
    pub shadows: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Self { profile: Profile::default(), speed: "Normal", shadows: true }
    }
}

impl Choice {
    pub fn from_config(cfg: &Config) -> Self {
        let speed = config::get_str(cfg, "motionSpeed", "Normal");
        Self {
            profile: Profile::from_name(config::get_str(cfg, "motionProfile", Profile::default().name())),
            speed: SPEEDS.iter().find(|(n, _)| n.eq_ignore_ascii_case(speed.trim())).map_or("Normal", |(n, _)| n),
            shadows: config::truthy(cfg, "windowShadows", true),
        }
    }
}

/// What Windows and this session allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Environment {
    /// Windows' "Animation effects".
    pub animations: bool,
    pub high_contrast: bool,
    /// A Remote Desktop session: every changed pixel is sent over the network.
    pub remote: bool,
    pub battery_saver: bool,
}

impl Environment {
    /// Everything allowed (tests, and the fallback when nothing can be read).
    pub const FULL: Self = Self { animations: true, high_contrast: false, remote: false, battery_saver: false };
}

/// What to do about it all: the choices after the environment's limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effects {
    pub profile: Profile,
    pub motion: bool,
    /// Multiplies every duration.
    pub pace: f32,
    /// Multiplies every distance and change of scale.
    pub travel: f32,
    /// Springs may overshoot slightly.
    pub bounce: bool,
    /// Pop-up and menu shadows.
    pub shadows: bool,
    /// Paint with the user's Windows contrast theme.
    pub high_contrast: bool,
}

impl Effects {
    pub fn resolve(choice: Choice, env: Environment) -> Self {
        let constrained = env.remote || env.battery_saver;
        let mut profile = choice.profile;
        if constrained {
            profile = profile.min(Profile::Minimal);
        }
        let motion = env.animations && profile != Profile::Disabled;
        let (pace, travel) = match profile {
            Profile::Disabled => (0.0, 0.0),
            Profile::Minimal => (0.7, 0.5),
            Profile::Balanced => (1.0, 1.0),
            Profile::Premium => (1.1, 1.35),
        };
        let speed = SPEEDS.iter().find(|(n, _)| *n == choice.speed).map_or(1.0, |(_, s)| *s);
        let decorated = profile != Profile::Disabled && !env.high_contrast;
        Self {
            profile,
            motion,
            pace: if motion { pace * speed } else { 0.0 },
            travel: if motion { travel } else { 0.0 },
            bounce: motion && profile == Profile::Premium,
            shadows: decorated && choice.shadows && !constrained,
            high_contrast: env.high_contrast,
        }
    }

    /// No motion, no decoration.
    pub fn none() -> Self {
        Self::resolve(Choice { profile: Profile::Disabled, ..Choice::default() }, Environment::FULL)
    }
}

impl Default for Effects {
    fn default() -> Self {
        Self::resolve(Choice::default(), Environment::FULL)
    }
}

thread_local! {
    // Per thread, like the palette: the UI thread paints, and parallel
    // tests never see each other's choice.
    static EFFECTS: Cell<Option<Effects>> = const { Cell::new(None) };
}

/// Set this thread's effects; true when they changed.
pub fn apply(effects: Effects) -> bool {
    let changed = current() != effects;
    EFFECTS.with(|e| e.set(Some(effects)));
    changed
}

pub fn current() -> Effects {
    EFFECTS.with(Cell::get).unwrap_or_default()
}

// ── Tokens ───────────────────────────────────────────────────────────────

/// Every kind of movement, by what it means rather than how long it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    /// A control answering a press. Immediate.
    Press,
    /// And springing back when let go.
    Release,
    /// Hover and focus tints.
    Hover,
    /// Ticks, radios, switches, selection.
    Toggle,
    /// A small part appearing, leaving or changing.
    Part,
    /// A number rolling to its new value.
    Count,
    MenuIn,
    /// Leaving is quicker than arriving: it is no longer needed.
    MenuOut,
    /// Between views.
    Navigate,
    WindowIn,
    WindowOut,
    /// Rows and cards moving to new places.
    Layout,
    /// A whole-window change of colours.
    Theme,
}

impl Token {
    pub const ALL: [Self; 13] = [
        Self::Press,
        Self::Release,
        Self::Hover,
        Self::Toggle,
        Self::Part,
        Self::Count,
        Self::MenuIn,
        Self::MenuOut,
        Self::Navigate,
        Self::WindowIn,
        Self::WindowOut,
        Self::Layout,
        Self::Theme,
    ];

    /// The Balanced timing.
    pub const fn base(self) -> Timing {
        match self {
            Self::Press => Timing::new(0.05, Easing::OUT),
            Self::Release => Timing::new(0.15, Easing::OUT),
            Self::Hover => Timing::new(0.11, Easing::STANDARD),
            Self::Toggle => Timing::new(0.16, Easing::OUT),
            Self::Part => Timing::new(0.17, Easing::OUT),
            Self::Count => Timing::new(0.2, Easing::IN_OUT),
            Self::MenuIn => Timing::new(0.16, Easing::OUT),
            Self::MenuOut => Timing::new(0.12, Easing::LEAVE),
            Self::Navigate => Timing::new(0.22, Easing::IN_OUT),
            Self::WindowIn => Timing::new(0.24, Easing::OUT),
            Self::WindowOut => Timing::new(0.18, Easing::LEAVE),
            Self::Layout => Timing::new(0.26, Easing::IN_OUT),
            Self::Theme => Timing::new(0.28, Easing::STANDARD),
        }
    }

    /// The timing under this thread's [`Effects`] (zero length: no motion).
    pub fn timing(self) -> Timing {
        let base = self.base();
        Timing { seconds: base.seconds * current().pace, ..base }
    }

    pub fn seconds(self) -> f32 {
        self.timing().seconds
    }

    /// As [`Self::timing`], for the opacity of something appearing: it
    /// takes as long, without the jump a moving thing starts with.
    pub fn fade(self) -> Timing {
        Timing { easing: Easing::FADE, ..self.timing() }
    }

    pub fn drive(self) -> Drive {
        if current().motion { Drive::Ease(self.timing()) } else { Drive::Cut }
    }
}

/// Movements with momentum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Physics {
    /// A dragged window settling into its corner.
    Snap,
    /// Notification cards moving up and down their stack.
    Stack,
}

impl Physics {
    pub const ALL: [Self; 2] = [Self::Snap, Self::Stack];

    /// The spring under this thread's [`Effects`], whether or not motion is
    /// on (see [`Self::drive`]).
    pub fn spring(self) -> Spring {
        let effects = current();
        let (seconds, bouncy) = match self {
            Self::Snap => (0.32, 0.82),
            Self::Stack => (0.30, 0.90),
        };
        Spring::response(seconds * effects.pace.max(0.1), if effects.bounce { bouncy } else { 1.0 })
    }

    pub fn drive(self) -> Drive {
        if current().motion { Drive::Spring(self.spring()) } else { Drive::Cut }
    }
}

/// Distances (points), scales and opacities. Scale the distances with
/// [`distance`].
pub mod token {
    /// New text rising into place.
    pub const RISE: f32 = 4.0;
    /// A menu or tooltip opening from its button.
    pub const MENU: f32 = 4.0;
    /// A view sliding in from the side it lives on.
    pub const VIEW: f32 = 10.0;
    /// The overlay and cards coming in from the screen's edge.
    pub const EDGE: f32 = 14.0;
    /// How much a pressed control shrinks, as a fraction of its size.
    pub const PRESS: f32 = 0.035;
    /// Seconds between staggered items, and the most the last one waits.
    pub const STAGGER: f32 = 0.02;
    pub const STAGGER_MOST: f32 = 0.12;
    /// The opacity of something switched off.
    pub const DISABLED: f32 = 0.55;
    /// Differences nobody can see: pixels, and opacity.
    pub const REST_PX: f32 = 0.1;
    pub const REST_T: f32 = 0.002;
}

/// A distance or scale change under this thread's [`Effects`].
pub fn distance(base: f32) -> f32 {
    base * current().travel
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(v: serde_json::Value) -> Config {
        v.as_object().unwrap().clone()
    }

    fn with(profile: Profile) -> Choice {
        Choice { profile, ..Choice::default() }
    }

    #[test]
    fn choices_come_from_the_config_and_bad_values_mean_the_default() {
        assert_eq!(Choice::from_config(&cfg(json!({}))), Choice::default());
        assert_eq!(Choice::default().profile, Profile::Balanced);
        let chosen = Choice::from_config(&cfg(json!({
            "motionProfile": " premium", "motionSpeed": "FASTER", "windowShadows": false
        })));
        let want = Choice { profile: Profile::Premium, speed: "Faster", shadows: false };
        assert_eq!(chosen, want);
        let odd = cfg(json!({"motionProfile": "Neon", "motionSpeed": 12}));
        assert_eq!(Choice::from_config(&odd), Choice::default());
        for p in Profile::ALL {
            assert_eq!(Profile::from_name(p.name()), p);
        }
    }

    #[test]
    fn windows_and_accessibility_settings_always_win() {
        for profile in Profile::ALL {
            let calm = Effects::resolve(with(profile), Environment { animations: false, ..Environment::FULL });
            assert!(!calm.motion && calm.pace == 0.0 && calm.travel == 0.0 && !calm.bounce, "{profile:?}");
            let contrast = Effects::resolve(with(profile), Environment { high_contrast: true, ..Environment::FULL });
            assert!(!contrast.shadows && contrast.high_contrast, "{profile:?}: its own colours, no decoration");
            for env in [
                Environment { remote: true, ..Environment::FULL },
                Environment { battery_saver: true, ..Environment::FULL },
            ] {
                let light = Effects::resolve(with(profile), env);
                assert!(light.profile <= Profile::Minimal && !light.shadows && !light.bounce);
                assert_eq!(light.motion, profile != Profile::Disabled, "{profile:?}: lighter, not switched off");
            }
        }
        let none = Effects::none();
        assert!(!none.motion && !none.shadows);
    }

    #[test]
    fn profiles_step_up_and_only_premium_bounces() {
        let of = |p| Effects::resolve(with(p), Environment::FULL);
        for pair in Profile::ALL.windows(2) {
            assert!(of(pair[0]).travel < of(pair[1]).travel && of(pair[0]).pace < of(pair[1]).pace);
        }
        for p in Profile::ALL {
            assert_eq!(of(p).bounce, p == Profile::Premium);
        }
        let off = Choice { shadows: false, ..with(Profile::Premium) };
        let off = Effects::resolve(off, Environment::FULL);
        assert!(off.motion && !off.shadows, "shadows can be switched off on their own");
    }

    #[test]
    fn every_token_is_in_its_guideline_range() {
        for token in Token::ALL {
            let ms = token.base().seconds * 1000.0;
            let range = match token {
                Token::Press => 0.0..=80.0,
                Token::Release | Token::Hover => 80.0..=150.0,
                Token::Toggle | Token::Part | Token::Count => 120.0..=200.0,
                Token::MenuIn | Token::MenuOut => 120.0..=220.0,
                Token::Navigate => 180.0..=300.0,
                Token::WindowIn | Token::WindowOut => 180.0..=350.0,
                Token::Layout | Token::Theme => 200.0..=400.0,
            };
            assert!(range.contains(&ms.round()), "{token:?}: {ms} ms");
        }
        // Closing something answers at once: a tenth of it within a frame.
        for token in [Token::MenuOut, Token::WindowOut] {
            assert!(token.base().at(0.0167) > 0.1, "{token:?}: {}", token.base().at(0.0167));
        }
        // Nothing pops in: at 60 Hz no frame covers more than a fifth.
        for token in [Token::MenuIn, Token::WindowIn] {
            let fade = token.fade();
            let steps = (0..20).map(|i| f64::from(i) / 60.0).map(|t| fade.at(t + 1.0 / 60.0) - fade.at(t));
            let most = steps.fold(0.0, f32::max);
            assert!(most < 0.21, "{token:?}: {most}");
        }
        assert!((0.015..=0.035).contains(&token::STAGGER));
        assert!(Token::MenuOut.base().seconds < Token::MenuIn.base().seconds);
        assert!(Token::WindowOut.base().seconds < Token::WindowIn.base().seconds);
    }

    #[test]
    fn tokens_follow_the_effects_in_force() {
        assert_eq!(current(), Effects::default(), "Balanced until told otherwise");
        assert_eq!(Token::Navigate.seconds(), Token::Navigate.base().seconds);
        assert!(apply(Effects::none()) && !apply(Effects::none()), "reports a change once");
        for token in Token::ALL {
            assert_eq!((token.drive(), token.seconds()), (Drive::Cut, 0.0));
        }
        for physics in Physics::ALL {
            assert_eq!(physics.drive(), Drive::Cut);
        }
        assert_eq!(distance(token::EDGE), 0.0);

        let faster = Choice { speed: "Faster", ..with(Profile::Premium) };
        apply(Effects::resolve(faster, Environment::FULL));
        assert!((Token::Navigate.seconds() - 0.22 * 1.1 * 0.7).abs() < 1e-5);
        for physics in Physics::ALL {
            let ratio = physics.spring().ratio();
            assert!((0.75..1.0).contains(&ratio), "{physics:?}: a small overshoot ({ratio})");
        }
        apply(Effects::default());
        for physics in Physics::ALL {
            assert!((physics.spring().ratio() - 1.0).abs() < 1e-3, "{physics:?}: none on Balanced");
        }
    }
}
