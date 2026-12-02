//! Opens the native windows: OpenGL first, Direct3D 12 where it is missing.
//!
//! OpenGL 2.0+ needs a graphics driver. Virtual machines, some remote
//! sessions and the basic display driver only have Windows' built-in OpenGL
//! 1.1; there Direct3D 12 works, in software (WARP) if need be.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::egui::ViewportId;
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::{AppCreator, NativeOptions, Renderer, wgpu};

thread_local! {
    /// Frames are paced by [`pace`] rather than by each window's own wait,
    /// and which window waited last, and when. (Both belong to the UI thread.)
    static PACED: Cell<bool> = const { Cell::new(false) };
    static LAST: Cell<Option<(ViewportId, Instant)>> = const { Cell::new(None) };
}

/// A frame this soon after the last one is part of a run of them.
const RUN: Duration = Duration::from_millis(20);
/// No display refreshes this fast: Windows isn't pacing us...
const TOO_SOON: Duration = Duration::from_millis(2);
/// ...so frames are at least this far apart instead.
const UNPACED: Duration = Duration::from_millis(8);

/// `options` for OpenGL, with frames paced by [`pace`].
///
/// With vsync, every OpenGL window waits for the display separately, one
/// after another: with three notification cards up, frames took 23-32 ms
/// instead of 16.7 (measured). Without it they are all drawn at once, after
/// a single wait; Windows composes them together, so nothing tears.
pub fn opengl(options: NativeOptions) -> NativeOptions {
    PACED.set(true);
    let mut options = NativeOptions { renderer: Renderer::Glow, ..options };
    options.glow_options.vsync = false;
    options
}

/// `options` for Direct3D 12, which paces its own frames.
pub fn direct3d_12(options: NativeOptions) -> NativeOptions {
    PACED.set(false);
    NativeOptions { renderer: Renderer::Wgpu, wgpu_options: direct3d(), ..options }
}

/// Windows that draw this soon after another one's wait share it.
const SHARED: Duration = Duration::from_millis(12);

/// What a window's frame does about waiting for the display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Another window has just waited for this refresh: draw along with it.
    Share,
    /// One of a run of frames: wait.
    Wait,
    /// The first after a pause: draw at once.
    Go,
}

/// `last`: who waited last, and how long ago.
fn turn(id: ViewportId, last: Option<(ViewportId, Duration)>) -> Turn {
    match last {
        Some((by, since)) if by != id && since < SHARED => Turn::Share,
        Some((_, since)) if since < RUN => Turn::Wait,
        _ => Turn::Go,
    }
}

/// How long to sleep when the wait ended `since` after the last frame.
fn rest(since: Duration) -> Duration {
    if since < TOO_SOON { UNPACED - since } else { Duration::ZERO }
}

/// Call first in every frame: within a run of frames, wait once for the
/// display. The first frame after a pause never waits, so input is answered
/// at once.
pub fn pace() {
    pace_window(ViewportId::ROOT);
}

/// As [`pace`], for a window that draws by itself (call it first in its
/// frames). Were each to wait in turn, they would slow each other down; were
/// none to, a window animating on its own would draw without limit.
pub fn pace_window(id: ViewportId) {
    if !PACED.get() {
        return;
    }
    let last = LAST.get();
    let turn = turn(id, last.map(|(by, at)| (by, at.elapsed())));
    if turn == Turn::Share {
        return;
    }
    if turn == Turn::Wait {
        // SAFETY: no preconditions. It fails at once when Windows isn't
        // composing (some locked or remote sessions), hence the rest.
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
        let rest = last.map_or(Duration::ZERO, |(_, at)| rest(at.elapsed()));
        if !rest.is_zero() {
            std::thread::sleep(rest);
        }
    }
    LAST.set(Some((id, Instant::now())));
}

/// Whether `err` means OpenGL itself is unusable, which eframe reports
/// before it creates the app.
fn opengl_unavailable(err: &eframe::Error) -> bool {
    matches!(err, eframe::Error::OpenGL(_) | eframe::Error::Glutin(_) | eframe::Error::NoGlutinConfigs(..))
}

/// Direct3D 12 only. Presenting through a composition visual is what
/// supports window transparency, so the overlay's fades keep working.
pub fn direct3d() -> WgpuConfiguration {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::DX12;
    setup.instance_descriptor.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    setup.power_preference = wgpu::PowerPreference::LowPower;
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

/// `eframe::run_native` with the Direct3D fallback. `create` runs at most
/// once; `log` hears why OpenGL was not used.
pub fn run<'a>(
    title: &str,
    options: &NativeOptions,
    create: AppCreator<'a>,
    log: impl FnOnce(&str),
) -> Result<(), String> {
    let create = Rc::new(RefCell::new(Some(create)));
    let attempt = |options: NativeOptions| {
        let create = create.clone();
        eframe::run_native(
            title,
            options,
            Box::new(move |cc| {
                let create = create.borrow_mut().take().ok_or("the app was already created")?;
                create(cc)
            }),
        )
    };
    let Err(opengl) = attempt(opengl(options.clone())) else { return Ok(()) };
    if !opengl_unavailable(&opengl) || create.borrow().is_none() {
        return Err(opengl.to_string());
    }
    log(&format!("OpenGL 2.0 is not available, using Direct3D 12 instead: {opengl}"));
    attempt(direct3d_12(options.clone()))
        .map_err(|direct3d| format!("{opengl}\nDirect3D 12 did not work either: {direct3d}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_runs_of_frames_wait_and_never_spin() {
        let ms = Duration::from_millis;
        let root = ViewportId::ROOT;
        assert_eq!((turn(root, None), turn(root, Some((root, ms(500))))), (Turn::Go, Turn::Go), "after a pause");
        for since in [0, 1, 16] {
            assert_eq!(turn(root, Some((root, ms(since)))), Turn::Wait, "a run of frames waits for the display");
        }
        assert_eq!(rest(ms(16)), Duration::ZERO, "60 Hz");
        assert_eq!(rest(Duration::from_micros(4100)), Duration::ZERO, "240 Hz");
        assert_eq!(rest(Duration::ZERO), ms(8), "Windows didn't wait: the app does");
        assert_eq!(rest(ms(1)), ms(7));
    }

    #[test]
    fn windows_share_one_wait_and_none_draws_without_limit() {
        let (root, card) = (ViewportId::ROOT, ViewportId::from_hash_of("card"));
        // Play `busy` windows, each wanting a frame at once, all the time:
        // how often each draws, and how many waits there are, in a second
        // at 60 Hz. Drawing takes 1 ms.
        let play = |busy: &[ViewportId]| {
            let (mut now, mut last) = (0.0_f64, None::<(ViewportId, f64)>);
            let (mut draws, mut waits) = (vec![0; busy.len()], 0);
            while now < 1000.0 {
                for (i, id) in busy.iter().enumerate() {
                    let since = last.map(|(by, at)| (by, Duration::from_secs_f64((now - at) / 1000.0)));
                    let turn = turn(*id, since);
                    if turn == Turn::Wait {
                        now = ((now / 16.667).floor() + 1.0) * 16.667;
                        waits += 1;
                    }
                    if turn != Turn::Share {
                        last = Some((*id, now));
                    }
                    draws[i] += 1;
                    now += 1.0;
                }
            }
            (draws, waits)
        };
        for busy in [vec![root], vec![card]] {
            let (draws, waits) = play(&busy);
            assert!((58..=62).contains(&draws[0]) && waits >= 58, "{busy:?} alone: {draws:?}, {waits} waits");
        }
        let (draws, waits) = play(&[root, card]);
        assert!((58..=62).contains(&waits), "one wait each refresh, not one per window: {waits}");
        assert!(draws.iter().all(|n| (58..=62).contains(n)), "and both keep up: {draws:?}");
    }

    #[test]
    fn each_renderer_paces_frames_one_way_only() {
        let gl = opengl(NativeOptions::default());
        assert!(matches!(gl.renderer, Renderer::Glow) && !gl.glow_options.vsync && PACED.get());
        let dx = direct3d_12(NativeOptions::default());
        assert!(matches!(dx.renderer, Renderer::Wgpu) && !PACED.get(), "Direct3D paces itself");
    }

    #[test]
    fn only_opengl_failures_fall_back() {
        assert!(!opengl_unavailable(&eframe::Error::AppCreation("bad config".into())));
    }

    #[test]
    fn the_fallback_is_direct3d_12_with_transparency() {
        let WgpuSetup::CreateNew(setup) = direct3d().wgpu_setup else { panic!("expected a new instance") };
        assert_eq!(setup.instance_descriptor.backends, wgpu::Backends::DX12);
        assert!(matches!(
            setup.instance_descriptor.backend_options.dx12.presentation_system,
            wgpu::Dx12SwapchainKind::DxgiFromVisual
        ));
    }
}
