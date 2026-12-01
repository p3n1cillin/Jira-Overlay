//! Opens the native windows: OpenGL first, Direct3D 12 where it is missing.
//!
//! OpenGL 2.0+ needs a graphics driver. Virtual machines, some remote
//! sessions and the basic display driver only have Windows' built-in OpenGL
//! 1.1; there Direct3D 12 works, in software (WARP) if need be.

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::{AppCreator, NativeOptions, Renderer, wgpu};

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
    let Err(opengl) = attempt(NativeOptions { renderer: Renderer::Glow, ..options.clone() }) else { return Ok(()) };
    if !opengl_unavailable(&opengl) || create.borrow().is_none() {
        return Err(opengl.to_string());
    }
    log(&format!("OpenGL 2.0 is not available, using Direct3D 12 instead: {opengl}"));
    attempt(NativeOptions { renderer: Renderer::Wgpu, wgpu_options: direct3d(), ..options.clone() })
        .map_err(|direct3d| format!("{opengl}\nDirect3D 12 did not work either: {direct3d}"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
