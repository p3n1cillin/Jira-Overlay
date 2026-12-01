//! Design tokens, typography, motion curves and icon names.
//!
//! Type: one family throughout, Segoe UI Variable Text (regular and
//! semibold, selected through its variation axes and memory-mapped from the
//! Windows font folder), falling back to static Segoe UI (and egui's
//! bundled fonts) when a file is missing. Titles and section heads are the
//! semibold in letter-spaced caps; counts are the semibold in fixed digit
//! cells (see `widgets::figures`).

use std::sync::Arc;

use eframe::egui::epaint::text::{FontTweak, VariationCoords};
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};

/// Colour roles. The dark palette is a deep, low-chroma base that lets one
/// accent carry the interface; the light palette mirrors each role.
pub mod c {
    use std::cell::Cell;

    use eframe::egui::Color32;

    const fn rgb(hex: u32) -> Color32 {
        Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }

    /// Every colour role the overlay paints with.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Palette {
        /// The overlay's base (the bottom of its barely-there gradient).
        pub bg: Color32,
        /// The top of the background gradient: a shade off `bg`.
        pub bg_top: Color32,
        pub bg_dark: Color32,
        pub border: Color32,
        pub divider: Color32,
        pub input: Color32,
        /// Text-field and unchecked-box fill.
        pub field: Color32,
        /// Popups and menus.
        pub surface: Color32,
        /// Outline of unchecked boxes, radios, fields and outlined buttons
        /// (at least 3:1 against the background, as WCAG asks of controls).
        pub control: Color32,
        pub fg: Color32,
        pub fg_bright: Color32,
        /// Secondary text: still at least 4.5:1 on the background and popups.
        pub fg_dim: Color32,
        pub accent: Color32,
        pub accent_hi: Color32,
        /// Accent-tinted fill (pressed buttons, selections).
        pub accent_soft: Color32,
        pub alert: Color32,
        pub warn: Color32,
        pub ok: Color32,
        pub info: Color32,
        pub hover: Color32,
        pub chip: Color32,
        pub badge: Color32,
        pub flash: Color32,
        pub done_hover: Color32,
        /// Drop shadow under popups and menus (premultiplied).
        pub shadow: Color32,
        /// Skeleton placeholder bars and the shimmer sweeping across them.
        pub skeleton: Color32,
        pub shimmer: Color32,
        /// Text on the accent fill (both palettes).
        pub white: Color32,
    }

    pub const DARK: Palette = Palette {
        bg: rgb(0x11151d),
        bg_top: rgb(0x131822),
        bg_dark: rgb(0x0c0f15),
        border: rgb(0x2a3441),
        divider: rgb(0x1f2731),
        input: rgb(0x1a212b),
        field: rgb(0x0d1117),
        surface: rgb(0x1a212b),
        control: rgb(0x55657c),
        fg: rgb(0xa9b4c4),
        fg_bright: rgb(0xf2f5fa),
        fg_dim: rgb(0x8590a2),
        accent: rgb(0x4d9dff),
        accent_hi: rgb(0x74b4ff),
        accent_soft: rgb(0x1d3150),
        alert: rgb(0xff6363),
        warn: rgb(0xf7c065),
        ok: rgb(0x41d392),
        info: rgb(0x5fc8e8),
        hover: rgb(0x1e2733),
        chip: rgb(0x26313f),
        badge: rgb(0x222b37),
        flash: rgb(0x28405e),
        done_hover: rgb(0x16281f),
        shadow: Color32::from_rgba_premultiplied(0, 0, 0, 120),
        skeleton: rgb(0x222b38),
        shimmer: rgb(0x29333f),
        white: Color32::WHITE,
    };

    /// The same roles on a light base; status colours are darkened so they
    /// keep 4.5:1 against the light background.
    pub const LIGHT: Palette = Palette {
        bg: rgb(0xf7f8fa),
        bg_top: rgb(0xfafbfc),
        bg_dark: rgb(0xeef1f5),
        border: rgb(0xc5cdd8),
        divider: rgb(0xdde3ea),
        input: rgb(0xebeef3),
        field: rgb(0xffffff),
        surface: rgb(0xffffff),
        control: rgb(0x74808f),
        fg: rgb(0x3d4655),
        fg_bright: rgb(0x111722),
        fg_dim: rgb(0x5f6877),
        accent: rgb(0x1863d0),
        accent_hi: rgb(0x2a74e0),
        accent_soft: rgb(0xdce8fb),
        alert: rgb(0xbd2f2f),
        warn: rgb(0x8f5c05),
        ok: rgb(0x11754c),
        info: rgb(0x096e90),
        hover: rgb(0xe6ebf1),
        chip: rgb(0xdbe2eb),
        badge: rgb(0xe2e7ee),
        flash: rgb(0xcde0fa),
        done_hover: rgb(0xe0f2e9),
        shadow: Color32::from_rgba_premultiplied(4, 6, 10, 46),
        skeleton: rgb(0xe4e9ef),
        shimmer: rgb(0xeef1f5),
        white: Color32::WHITE,
    };

    thread_local! {
        // Per thread: the UI thread paints, and parallel tests never see
        // each other's choice.
        static LIGHT_ON: Cell<bool> = const { Cell::new(false) };
        static NOW: Cell<Palette> = const { Cell::new(DARK) };
        static CONTRAST: Cell<Option<Palette>> = const { Cell::new(None) };
    }

    /// Whether to animate (see `profile::Effects`).
    pub fn motion() -> bool {
        crate::profile::current().motion
    }

    /// Switch all motion off, or back to the default profile.
    #[cfg(test)]
    pub fn set_motion(on: bool) {
        use crate::profile::{self, Effects};
        profile::apply(if on { Effects::default() } else { Effects::none() });
    }

    pub fn set_light(light: bool) {
        LIGHT_ON.with(|l| l.set(light));
        NOW.with(|now| now.set(if light { LIGHT } else { DARK }));
    }

    impl Palette {
        /// Every role `t` of the way (0..=1) to `to`.
        pub fn mix(&self, to: &Self, t: f32) -> Self {
            use crate::motion::Animate;
            macro_rules! mix {
                ($($role:ident),*) => { Self { $($role: self.$role.mix(to.$role, t)),* } };
            }
            mix!(
                bg,
                bg_top,
                bg_dark,
                border,
                divider,
                input,
                field,
                surface,
                control,
                fg,
                fg_bright,
                fg_dim,
                accent,
                accent_hi,
                accent_soft,
                alert,
                warn,
                ok,
                info,
                hover,
                chip,
                badge,
                flash,
                done_hover,
                shadow,
                skeleton,
                shimmer,
                white
            )
        }
    }

    /// Paint between the palettes: 0 is dark, 1 is light (which is exactly
    /// what [`set_light`] paints).
    pub fn set_blend(light: f32) {
        let light = light.clamp(0.0, 1.0);
        LIGHT_ON.with(|l| l.set(light >= 0.5));
        NOW.with(|now| {
            now.set(match light {
                0.0 => DARK,
                1.0 => LIGHT,
                t => DARK.mix(&LIGHT, t),
            });
        });
    }

    pub fn is_light() -> bool {
        match CONTRAST.with(Cell::get) {
            Some(p) => u16::from(p.bg.r()) + u16::from(p.bg.g()) + u16::from(p.bg.b()) > 3 * 127,
            None => LIGHT_ON.with(Cell::get),
        }
    }

    pub fn palette() -> Palette {
        CONTRAST.with(Cell::get).unwrap_or_else(|| NOW.with(Cell::get))
    }

    /// The colours a Windows contrast theme sets.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct System {
        pub window: Color32,
        pub text: Color32,
        pub highlight: Color32,
        pub highlight_text: Color32,
    }

    impl System {
        /// Every role in the user's own contrast colours. Nothing is dimmed
        /// or told apart by colour alone (warnings keep their icon and
        /// words), every edge is drawn at full strength, and fills are only
        /// tinted as far as the text on them stays readable.
        pub fn palette(self) -> Palette {
            use crate::motion::Animate;
            let Self { window, text, highlight, highlight_text } = self;
            let tint = window.mix(text, 0.18);
            Palette {
                bg: window,
                bg_top: window,
                bg_dark: window,
                border: text,
                divider: text,
                input: window,
                field: window,
                surface: window,
                control: text,
                fg: text,
                fg_bright: text,
                fg_dim: text,
                accent: highlight,
                accent_hi: highlight,
                accent_soft: tint,
                alert: text,
                warn: text,
                ok: text,
                info: highlight,
                hover: tint,
                chip: tint,
                badge: tint,
                flash: tint,
                done_hover: tint,
                shadow: Color32::TRANSPARENT,
                skeleton: tint,
                shimmer: tint,
                white: highlight_text,
            }
        }
    }

    /// Paint with a contrast theme (`None`: the overlay's own palettes).
    pub fn set_contrast(palette: Option<Palette>) {
        CONTRAST.with(|c| c.set(palette));
    }

    pub fn bg() -> Color32 {
        palette().bg
    }
    pub fn bg_top() -> Color32 {
        palette().bg_top
    }
    pub fn skeleton() -> Color32 {
        palette().skeleton
    }
    pub fn shimmer() -> Color32 {
        palette().shimmer
    }
    pub fn bg_dark() -> Color32 {
        palette().bg_dark
    }
    pub fn border() -> Color32 {
        palette().border
    }
    pub fn divider() -> Color32 {
        palette().divider
    }
    pub fn input() -> Color32 {
        palette().input
    }
    pub fn field() -> Color32 {
        palette().field
    }
    pub fn surface() -> Color32 {
        palette().surface
    }
    pub fn control() -> Color32 {
        palette().control
    }
    pub fn accent_soft() -> Color32 {
        palette().accent_soft
    }
    pub fn shadow() -> Color32 {
        palette().shadow
    }
    pub fn fg() -> Color32 {
        palette().fg
    }
    pub fn fg_bright() -> Color32 {
        palette().fg_bright
    }
    pub fn fg_dim() -> Color32 {
        palette().fg_dim
    }
    pub fn accent() -> Color32 {
        palette().accent
    }
    pub fn accent_hi() -> Color32 {
        palette().accent_hi
    }
    pub fn alert() -> Color32 {
        palette().alert
    }
    pub fn warn() -> Color32 {
        palette().warn
    }
    pub fn ok() -> Color32 {
        palette().ok
    }
    pub fn info() -> Color32 {
        palette().info
    }
    pub fn hover() -> Color32 {
        palette().hover
    }
    pub fn chip() -> Color32 {
        palette().chip
    }
    pub fn badge() -> Color32 {
        palette().badge
    }
    pub fn flash() -> Color32 {
        palette().flash
    }
    pub fn done_hover() -> Color32 {
        palette().done_hover
    }
    pub fn white() -> Color32 {
        palette().white
    }
}

/// Linear-interpolate two opaque colours (t in 0..1), truncating like the
/// Python `_lerp_hex`.
pub fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |p: u8, q: u8| (f32::from(p) + (f32::from(q) - f32::from(p)) * t) as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Half a point added to every Tk size: the original 7-9 pt type was hard
/// to read on a dense desktop.
pub const TYPE_BUMP: f32 = 0.5;

/// Tk point sizes (plus [`TYPE_BUMP`]) on a 96-DPI display, in egui points.
pub fn pt(size: f32) -> f32 {
    (size + TYPE_BUMP) * 96.0 / 72.0
}

/// A one-off duration at the current profile's pace (zero with motion off).
/// Prefer a `profile::Token`.
pub fn secs(duration: f32) -> f32 {
    duration * crate::profile::current().pace
}

/// Cubic ease-out (fast start, gentle landing).
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// A change of `value`: the value it changed from and the eased progress
/// (`0..=1`) of a `duration`-second transition. The first value seen is
/// already settled, unless `initial` gives one to animate from. Requests
/// repaints only while running, so it stops by itself; with motion off it
/// is always settled.
pub fn transition<T>(
    ctx: &egui::Context,
    id: egui::Id,
    value: T,
    initial: Option<T>,
    duration: f32,
    ease: fn(f32) -> f32,
) -> (T, f32)
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    #[derive(Clone)]
    struct Change<T> {
        from: T,
        to: T,
        at: f64,
    }
    let now = ctx.input(|i| i.time);
    let duration = secs(duration);
    let previous = ctx.data(|d| d.get_temp::<Change<T>>(id));
    let change = match previous {
        Some(c) if c.to == value => c,
        Some(c) => Change { from: c.to, to: value, at: now },
        None => match initial {
            Some(from) => Change { from, to: value, at: now },
            None => Change { from: value.clone(), to: value, at: f64::NEG_INFINITY },
        },
    };
    let t = if duration <= 0.0 { 1.0 } else { ((now - change.at) as f32 / duration).clamp(0.0, 1.0) };
    if t < 1.0 {
        ctx.request_repaint();
    }
    let from = change.from.clone();
    ctx.data_mut(|d| d.insert_temp(id, change));
    (from, ease(t))
}

/// A soft attention pulse over `0..1`: `cycles` swells that fade out and
/// end at rest.
pub fn pulse(t: f32, cycles: f32) -> f32 {
    if !(0.0..1.0).contains(&t) {
        return 0.0;
    }
    let wave = (t * cycles * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2).sin() * 0.5 + 0.5;
    wave * (1.0 - t)
}

/// `color` at `alpha` (0..1).
pub fn alpha(color: Color32, alpha: f32) -> Color32 {
    color.gamma_multiply(alpha.clamp(0.0, 1.0))
}

/// One radius family: chips, buttons and fields, popups and menus.
pub const R_CHIP: u8 = 4;
pub const R_BUTTON: u8 = 5;
pub const R_POPUP: u8 = 7;

/// Letter spacing (points) of the caps titles and section heads.
pub const TITLE_TRACKING: f32 = 0.6;

pub fn regular(size: f32) -> FontId {
    FontId::new(pt(size), FontFamily::Proportional)
}

/// Body semibold (Segoe UI Variable at weight 600, else Segoe UI Semibold):
/// titles, section heads, counts and figures.
pub fn bold(size: f32) -> FontId {
    FontId::new(pt(size), FontFamily::Name("bold".into()))
}

/// The desk title: semibold caps at 8.5 pt.
pub fn title() -> FontId {
    bold(8.0)
}

/// Section heads (Settings, popups): the title style, a size smaller.
pub fn heading() -> FontId {
    bold(7.0)
}

/// Letter-space a short label with thin spaces (Python `_track`).
pub fn track(text: &str) -> String {
    text.chars().map(String::from).collect::<Vec<_>>().join("\u{2009}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Refresh,
    Snooze,
    Hide,
    Close,
    Settings,
    Search,
}

/// The first of `names` found in the Windows font folder, mapped read-only.
pub fn system_font(names: &[&str]) -> Option<&'static [u8]> {
    let dir = std::env::var_os("SystemRoot")
        .map_or_else(|| std::path::PathBuf::from(r"C:\Windows"), std::path::PathBuf::from)
        .join("Fonts");
    names.iter().find_map(|n| mapped_file(&dir.join(n)))
}

/// A file's bytes for the life of the process, memory-mapped read-only
/// rather than copied: font files are megabytes each, and mapped pages are
/// shared with every other process using the font instead of counting as
/// this process's private memory. Each path is mapped once. Falls back to
/// reading (and leaking) a copy if mapping fails.
pub fn mapped_file(path: &std::path::Path) -> Option<&'static [u8]> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static MAPPED: Mutex<Option<HashMap<std::path::PathBuf, &'static [u8]>>> = Mutex::new(None);
    let mut cache = MAPPED.lock().unwrap_or_else(|p| p.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(bytes) = cache.get(path) {
        return Some(bytes);
    }
    let bytes = map_read_only(path).or_else(|| std::fs::read(path).ok().map(|v| &*Box::leak(v.into_boxed_slice())))?;
    cache.insert(path.to_path_buf(), bytes);
    Some(bytes)
}

fn map_read_only(path: &std::path::Path) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY};
    let file = std::fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok().filter(|n| *n > 0)?;
    // SAFETY: the mapping and view are created from a file we hold open;
    // the view is never unmapped, so the slice stays valid for the life of
    // the process. Windows refuses to truncate a file while a view of it
    // exists, and system fonts are not writable by this user.
    unsafe {
        let mapping = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, None).ok()?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        let _ = CloseHandle(mapping); // the view keeps the section alive
        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(view.Value.cast::<u8>(), len))
    }
}

/// One face of a (possibly variable) system font: its files in order of
/// preference and the variation axes it is drawn at.
pub struct Face {
    pub name: &'static str,
    pub files: &'static [&'static str],
    pub axes: &'static [(&'static [u8; 4], f32)],
}

/// Body: Segoe UI Variable Text (optical size for small text), else Segoe UI.
pub const BODY: Face = Face { name: "body", files: &["SegUIVar.ttf"], axes: &[(b"wght", 400.0), (b"opsz", 10.5)] };
const BODY_STATIC: Face = Face { name: "body-static", files: &["segoeui.ttf"], axes: &[] };
const SEMIBOLD: Face = Face { name: "semibold", files: &["SegUIVar.ttf"], axes: &[(b"wght", 600.0), (b"opsz", 10.5)] };
const SEMIBOLD_STATIC: Face = Face { name: "semibold-static", files: &["seguisb.ttf", "segoeuib.ttf"], axes: &[] };
const SYMBOL: Face = Face { name: "symbol", files: &["seguisym.ttf"], axes: &[] };

/// The font families: each is its preferred faces, then Segoe UI, Segoe UI
/// Symbol and egui's bundled fonts, so a missing file only changes the look.
fn families(found: &dyn Fn(&Face) -> bool, defaults: &[String]) -> Vec<(FontFamily, Vec<String>)> {
    let pick = |faces: &[&Face]| -> Vec<String> {
        let mut list: Vec<String> = faces.iter().filter(|f| found(f)).map(|f| f.name.to_owned()).collect();
        for fallback in [&BODY_STATIC, &SYMBOL] {
            if found(fallback) && !list.iter().any(|n| n == fallback.name) {
                list.push(fallback.name.to_owned());
            }
        }
        list.extend(defaults.iter().cloned());
        list
    };
    vec![
        (FontFamily::Proportional, pick(&[&BODY])),
        (FontFamily::Name("bold".into()), pick(&[&SEMIBOLD, &SEMIBOLD_STATIC])),
    ]
}

/// Install the overlay's faces (see the module docs). The icons are vector
/// shapes (`widgets::paint_icon`), so no icon font is loaded.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let defaults = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for face in [&BODY, &BODY_STATIC, &SEMIBOLD, &SEMIBOLD_STATIC, &SYMBOL] {
        if let Some(bytes) = system_font(face.files) {
            let coords = VariationCoords::new(face.axes.iter().map(|(tag, v)| (**tag, *v)));
            let tweak = FontTweak { coords, ..FontTweak::default() };
            fonts.font_data.insert(face.name.to_owned(), Arc::new(FontData::from_static(bytes).tweak(tweak)));
        }
    }
    let loaded: Vec<String> = fonts.font_data.keys().cloned().collect();
    let found = |face: &Face| loaded.iter().any(|n| n == face.name);
    for (family, list) in families(&found, &defaults) {
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
}

/// The shadow under a menu or pop-up (none when shadows are off).
pub fn shadow(drop: i8, blur: u8) -> egui::Shadow {
    if crate::profile::current().shadows {
        egui::Shadow { offset: [0, drop], blur, spread: 0, color: c::shadow() }
    } else {
        egui::Shadow::NONE
    }
}

/// Visuals matching the active palette, applied to every viewport.
pub fn install_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        *v = if c::is_light() { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = c::bg();
        v.window_fill = c::surface();
        v.window_stroke = egui::Stroke::new(1.0, c::border());
        v.window_corner_radius = egui::CornerRadius::same(R_POPUP);
        v.menu_corner_radius = egui::CornerRadius::same(R_POPUP);
        let shadow = shadow(6, 18);
        v.popup_shadow = shadow;
        v.window_shadow = shadow;
        v.extreme_bg_color = c::field();
        v.text_edit_bg_color = Some(c::field());
        v.faint_bg_color = c::input();
        v.override_text_color = None;
        // Selections and the focus ring: an accent tint with accent text.
        v.selection.bg_fill = c::accent_soft();
        v.selection.stroke = egui::Stroke::new(1.0, c::accent());
        v.hyperlink_color = c::accent();
        v.weak_text_color = Some(c::fg_dim());
        let radius = egui::CornerRadius::same(R_BUTTON);
        // Every control keeps a visible outline: the field fill alone
        // vanished against the panel.
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = c::bg();
        w.noninteractive.weak_bg_fill = c::bg();
        w.noninteractive.fg_stroke.color = c::fg();
        w.noninteractive.bg_stroke = egui::Stroke::new(1.0, c::divider());
        w.inactive.bg_fill = c::chip();
        w.inactive.weak_bg_fill = c::input();
        w.inactive.fg_stroke.color = c::fg();
        w.inactive.bg_stroke = egui::Stroke::new(1.0, c::control());
        w.hovered.bg_fill = c::chip();
        w.hovered.weak_bg_fill = c::chip();
        w.hovered.fg_stroke.color = c::fg_bright();
        w.hovered.bg_stroke = egui::Stroke::new(1.0, c::accent_hi());
        w.hovered.expansion = 0.0;
        w.active.bg_fill = c::accent();
        w.active.weak_bg_fill = c::accent_soft();
        w.active.fg_stroke.color = c::fg_bright();
        w.active.bg_stroke = egui::Stroke::new(1.0, c::accent());
        w.active.expansion = 0.0;
        w.open.bg_fill = c::chip();
        w.open.weak_bg_fill = c::chip();
        w.open.bg_stroke = egui::Stroke::new(1.0, c::accent());
        for state in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            state.corner_radius = radius;
        }
        style.spacing.item_spacing = egui::vec2(6.0, 3.0);
        // Tooltips and menus: the popups' tighter padding.
        style.spacing.menu_margin = egui::Margin::symmetric(8, 5);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size.y = 22.0;
        style.animation_time = secs(0.14);
        style.interaction.tooltip_delay = 0.45;
        style.text_styles.insert(egui::TextStyle::Body, regular(9.0));
        style.text_styles.insert(egui::TextStyle::Button, regular(9.0));
        style.text_styles.insert(egui::TextStyle::Small, regular(8.0));
    });
}

/// Theme setting choices: `theme` in the config (absent means "System").
pub const THEME_CHOICES: [&str; 3] = ["System", "Dark", "Light"];

/// The configured theme, normalised to one of [`THEME_CHOICES`].
pub fn theme_choice(cfg: &jo_core::config::Config) -> &'static str {
    let raw = jo_core::config::get_str(cfg, "theme", "System");
    THEME_CHOICES.iter().find(|t| t.eq_ignore_ascii_case(raw.trim())).copied().unwrap_or("System")
}

/// Windows' app mode: `Some(true)` for light, `None` when unreadable.
pub fn system_prefers_light() -> Option<bool> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .ok()
        .map(|v| v != 0)
}

/// The taskbar's mode (Windows' "system" mode, which can differ from the
/// app mode): `Some(true)` for light, `None` when unreadable.
pub fn taskbar_is_light() -> Option<bool> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .ok()
        .map(|v| v != 0)
}

/// Whether to paint with the light palette. `system` is only asked for
/// "System"; an unreadable registry means dark, the original look.
pub fn wants_light(choice: &str, system: impl FnOnce() -> Option<bool>) -> bool {
    match choice {
        "Light" => true,
        "Dark" => false,
        _ => system().unwrap_or(false),
    }
}

/// Switch palette (this thread) and restyle `ctx`; true when it changed.
#[cfg(test)]
pub fn apply_palette(ctx: &egui::Context, light: bool) -> bool {
    if c::is_light() == light {
        return false;
    }
    c::set_light(light);
    install_style(ctx);
    true
}

/// Paint `light` of the way (0..=1) from dark to light and restyle `ctx`;
/// true when that changed anything.
pub fn apply_blend(ctx: &egui::Context, light: f32) -> bool {
    let before = c::palette();
    c::set_blend(light);
    if c::palette() == before {
        return false;
    }
    install_style(ctx);
    true
}

/// Paint with `system`'s colours (a Windows contrast theme is on), or the
/// overlay's own (`None`), and restyle `ctx`; true when that changed
/// anything. Never blended: half way between, text can be unreadable.
pub fn apply_contrast(ctx: &egui::Context, system: Option<c::System>) -> bool {
    let before = c::palette();
    c::set_contrast(system.map(c::System::palette));
    if c::palette() == before {
        return false;
    }
    install_style(ctx);
    true
}

/// Use `effects` (this thread) and restyle `ctx`; true when they changed.
pub fn apply_effects(ctx: &egui::Context, effects: crate::profile::Effects) -> bool {
    if !crate::profile::apply(effects) {
        return false;
    }
    install_style(ctx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lerp_and_track() {
        assert_eq!(lerp(c::flash(), c::bg(), 0.0), c::flash());
        assert_eq!(lerp(c::flash(), c::bg(), 1.0), c::bg());
        assert_eq!(track("AB"), "A\u{2009}B");
    }

    fn luminance(c: Color32) -> f64 {
        let lin = |v: u8| {
            let s = f64::from(v) / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn both_palettes_keep_text_readable() {
        for (name, p) in [("dark", c::DARK), ("light", c::LIGHT)] {
            assert!(contrast(p.fg_bright, p.bg) >= 7.0, "{name}: headline text");
            assert!(contrast(p.fg, p.bg) >= 4.5, "{name}: body text");
            // Secondary text is small: AA's 4.5:1 on every surface it sits on.
            for (surface, colour) in [("background", p.bg), ("input", p.input), ("popup", p.surface)] {
                assert!(contrast(p.fg_dim, colour) >= 4.5, "{name}: dim text on the {surface}");
            }
            // Unchecked boxes, radios and fields stay visible.
            assert!(contrast(p.control, p.bg) >= 3.0, "{name}: control outlines");
            let roles = [("accent", p.accent), ("ok", p.ok), ("warn", p.warn), ("alert", p.alert), ("info", p.info)];
            for (role, colour) in roles {
                assert!(contrast(colour, p.bg) >= 4.5, "{name}: {role} against the background");
            }
            // The original dark accent carries white bold labels at ~2.7:1.
            assert!(contrast(p.white, p.accent) >= 2.5, "{name}: text on the accent");
        }
        assert!(luminance(c::LIGHT.bg) > luminance(c::LIGHT.fg) && luminance(c::DARK.bg) < luminance(c::DARK.fg));
    }

    #[test]
    fn contrast_themes_are_the_users_own_colours_and_always_readable() {
        let rgb = |hex: u32| Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
        // Windows 11's four contrast themes, and plain black and white.
        let themes = [
            ("Aquatic", 0x202020, 0xffffff, 0x8ee3f0, 0x263b50),
            ("Desert", 0xfffaef, 0x3d3d3d, 0x903909, 0xfff5e3),
            ("Dusk", 0x2d3236, 0xffffff, 0xabcfff, 0x212d3b),
            ("Night sky", 0x000000, 0xffffff, 0xd6b4fd, 0x2b2b2b),
            ("White", 0xffffff, 0x000000, 0x37006e, 0xffffff),
        ];
        let ctx = egui::Context::default();
        for (name, window, text, highlight, highlight_text) in themes {
            let system = c::System {
                window: rgb(window),
                text: rgb(text),
                highlight: rgb(highlight),
                highlight_text: rgb(highlight_text),
            };
            let p = system.palette();
            assert_eq!((p.bg, p.fg, p.fg_dim, p.accent), (system.window, system.text, system.text, system.highlight));
            for (role, colour) in [("text", p.fg), ("secondary", p.fg_dim), ("warning", p.warn), ("alert", p.alert)] {
                for (on, fill) in [("background", p.bg), ("pop-up", p.surface), ("chip", p.chip), ("hover", p.hover)] {
                    assert!(contrast(colour, fill) >= 4.5, "{name}: {role} on the {on}");
                }
            }
            assert!(contrast(p.white, p.accent) >= 4.5, "{name}: text on the accent");
            assert!(contrast(p.accent, p.bg) >= 4.5, "{name}: links");
            assert!(contrast(p.border, p.bg) >= 4.5 && contrast(p.control, p.bg) >= 4.5, "{name}: edges");

            assert!(apply_contrast(&ctx, Some(system)) && c::palette() == p, "{name}");
            assert!(!apply_contrast(&ctx, Some(system)), "{name}: no change, no restyle");
            assert_eq!(c::is_light(), luminance(system.window) > 0.5, "{name}");
            c::set_blend(0.5);
            assert_eq!(c::palette(), p, "{name}: a theme change never shows through");
            c::set_light(false);
        }
        assert!(apply_contrast(&ctx, None) && c::palette() == c::DARK, "and back");
    }

    #[test]
    fn a_theme_change_blends_every_role_and_ends_exactly_on_a_palette() {
        for (t, want) in [(0.0, c::DARK), (1.0, c::LIGHT), (-1.0, c::DARK), (2.0, c::LIGHT)] {
            c::set_blend(t);
            assert_eq!(c::palette(), want, "{t}");
        }
        c::set_blend(0.5);
        let (mid, d, l) = (c::palette(), c::DARK, c::LIGHT);
        for (name, m, a, b) in [
            ("bg", mid.bg, d.bg, l.bg),
            ("fg", mid.fg, d.fg, l.fg),
            ("accent", mid.accent, d.accent, l.accent),
            ("surface", mid.surface, d.surface, l.surface),
        ] {
            let g = |c: Color32| i32::from(c.g());
            assert!((g(m) - (g(a) + g(b)) / 2).abs() <= 1, "{name}: {m:?}");
        }
        assert_eq!(d.mix(&l, 1.0), l, "no role is left out");
        c::set_light(false);
        assert_eq!(c::palette(), c::DARK);
    }

    #[test]
    fn the_background_gradient_and_chips_keep_text_readable() {
        for (name, p) in [("dark", c::DARK), ("light", c::LIGHT)] {
            // A barely-there gradient: its top is a shade off the base.
            assert!(contrast(p.bg_top, p.bg) < 1.1, "{name}: the gradient stays subtle");
            // The gradient's top carries the header and first rows.
            assert!(contrast(p.fg_bright, p.bg_top) >= 7.0, "{name}: headline on the gradient top");
            assert!(contrast(p.fg, p.bg_top) >= 4.5, "{name}: body on the gradient top");
            assert!(contrast(p.fg_dim, p.bg_top) >= 4.5, "{name}: dim on the gradient top");
            assert!(contrast(p.accent, p.bg_top) >= 4.5, "{name}: accent title on the gradient top");
            for (role, colour) in [("ok", p.ok), ("warn", p.warn), ("alert", p.alert)] {
                assert!(contrast(colour, p.bg_top) >= 4.5, "{name}: {role} on the gradient top");
            }
            // Count chips: their figures on their fills.
            assert!(contrast(p.fg_bright, p.badge) >= 7.0, "{name}: counts on the chip");
            assert!(contrast(p.fg_dim, p.badge) >= 3.0, "{name}: zero counts on the chip");
            // Skeleton bars are visible but quiet on the popup surface, and
            // the shimmer crossing them is a gentle step, not a flash.
            let bar = contrast(p.skeleton, p.surface);
            assert!((1.08..2.0).contains(&bar), "{name}: skeleton on the popup ({bar:.2})");
            let shine = contrast(p.shimmer, p.skeleton);
            assert!(shine < 1.2, "{name}: a subtle shimmer ({shine:.2})");
        }
    }

    #[test]
    fn every_family_falls_back_to_something() {
        let defaults = vec!["egui-default".to_owned()];
        // Nothing found at all: egui's own fonts everywhere.
        for (_, list) in families(&|_| false, &defaults) {
            assert_eq!(list, defaults);
        }
        // Only static Segoe UI (no variable Segoe): it stands in.
        let only_static = |f: &Face| f.name == "body-static";
        for (family, list) in families(&only_static, &defaults) {
            assert_eq!(list.first().map(String::as_str), Some("body-static"), "{family:?}");
        }
        // Everything present: Segoe UI Variable leads both families, and
        // there is no other face (no display font) anywhere.
        let all = families(&|_| true, &defaults);
        let lead = |family: FontFamily| all.iter().find(|(f, _)| *f == family).unwrap().1[0].clone();
        assert_eq!(lead(FontFamily::Proportional), "body");
        assert_eq!(lead(FontFamily::Name("bold".into())), "semibold");
        assert_eq!(all.len(), 2, "body and semibold only (the icons are vector shapes)");
        assert!(title().family == FontFamily::Name("bold".into()) && heading().size < title().size);
    }

    #[test]
    fn segoe_ui_ships_with_windows() {
        // Not required (fallbacks cover its absence), but expected here.
        assert!(system_font(BODY.files).is_some() || system_font(&["segoeui.ttf"]).is_some());
    }

    #[test]
    fn transitions_settle_and_stop_by_themselves() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("t");
        let at = |time: f64| {
            let mut out = (0, 0.0);
            let mut o = ctx.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| {
                out = transition(ui.ctx(), id, if time < 1.0 { 3_u64 } else { 5 }, None, 0.4, ease_out);
            });
            o.textures_delta.clear();
            out
        };
        assert_eq!(at(0.0), (3, 1.0), "the first value is already settled");
        let (from, t) = at(1.0);
        assert_eq!(from, 3, "a change animates from the old value");
        assert!(t < 0.01, "{t}");
        let (_, mid) = at(1.2);
        assert!(mid > 0.3 && mid < 1.0, "{mid}");
        assert_eq!(at(1.5).1, 1.0, "and lands");
        c::set_motion(false);
        let id2 = egui::Id::unique("t2");
        let mut out = 0.0;
        for value in [1_u64, 2] {
            let mut o = ctx.run_ui(egui::RawInput { time: Some(9.0), ..Default::default() }, |ui| {
                out = transition(ui.ctx(), id2, value, None, 0.4, ease_out).1;
            });
            o.textures_delta.clear();
        }
        assert_eq!(out, 1.0, "reduced motion: changes apply at once");
        c::set_motion(true);
    }

    #[test]
    fn motion_helpers() {
        assert_eq!(pulse(0.0, 2.0), 0.0);
        assert_eq!(pulse(1.0, 2.0), 0.0, "a pulse ends at rest");
        assert!(pulse(0.25, 2.0) > 0.5, "and swells in between");
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        c::set_motion(false);
        assert_eq!(secs(0.2), 0.0, "reduced motion: no animation");
        c::set_motion(true);
        assert_eq!(secs(0.2), 0.2);
    }

    #[test]
    fn system_fonts_are_mapped_once() {
        let a = system_font(&["nope-not-a-font.ttf", "segoeui.ttf", "arial.ttf"]).expect("a Windows UI font");
        let b = system_font(&["segoeui.ttf", "arial.ttf"]).unwrap();
        assert_eq!(a.as_ptr(), b.as_ptr(), "the same mapping is reused");
        assert!(a.len() > 1000 && (&a[..4] == b"\0\x01\0\0" || &a[..4] == b"OTTO" || &a[..4] == b"true"));
        let dir = tempfile::tempdir().unwrap();
        assert!(mapped_file(&dir.path().join("missing.ttf")).is_none());
        let empty = dir.path().join("empty.ttf");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(mapped_file(&empty), Some(&[][..]), "an empty file falls back to a (zero-length) copy");
    }

    #[test]
    fn theme_choice_and_system_mode() {
        let cfg = |v: serde_json::Value| v.as_object().unwrap().clone();
        assert_eq!(theme_choice(&cfg(serde_json::json!({}))), "System");
        assert_eq!(theme_choice(&cfg(serde_json::json!({"theme": "light"}))), "Light");
        assert_eq!(theme_choice(&cfg(serde_json::json!({"theme": "Neon"}))), "System");
        assert_eq!(theme_choice(&cfg(serde_json::json!({"theme": 3}))), "System");
        assert!(wants_light("Light", || panic!("not asked")));
        assert!(!wants_light("Dark", || panic!("not asked")));
        assert!(wants_light("System", || Some(true)));
        assert!(!wants_light("System", || None), "unreadable registry keeps the dark look");
        // The real registry read never panics, whatever the machine has.
        let _ = system_prefers_light();

        let ctx = egui::Context::default();
        assert!(apply_palette(&ctx, true) && c::is_light() && c::bg() == c::LIGHT.bg);
        assert!(!apply_palette(&ctx, true), "no change, no restyle");
        assert!(apply_palette(&ctx, false) && c::bg() == c::DARK.bg);
    }
}
