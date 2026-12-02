//! Developer check (not part of the app): can a new pop-up open while the main
//! window is hidden? eframe 0.37.0 panics then (egui `context.rs:4714`, "the
//! user callback was never called"), which stopped release 2026.12.01 once.
//! The vendored eframe (`rust/vendor`) has the fix; run this after changing
//! eframe. No data, no network; small windows appear for about 6 seconds.
//!
//! `hidden_popup_check [--wgpu] [--shown]`: exit code 0 if every pop-up
//! opened, 1 if one did not, 2 if it panicked or stopped responding.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportBuilder, ViewportCommand, ViewportId};

/// A new pop-up window this often, from 1.5 s to 6 s.
const NEW_EVERY: u32 = 20;
static DONE: AtomicBool = AtomicBool::new(false);

struct Check {
    start: Instant,
    hide: bool,
    hidden: bool,
    passes: u32,
    drawn: u32,
}

impl eframe::App for Check {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui.label("main window");
        let t = self.start.elapsed().as_secs_f32();
        if self.hide && !self.hidden && t > 0.5 {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.hidden = true;
        }
        if t > 1.5 {
            let id = ViewportId::from_hash_of(("pop-up", self.passes / NEW_EVERY));
            let builder = ViewportBuilder::default()
                .with_title("hidden_popup_check pop-up")
                .with_decorations(false)
                .with_taskbar(false)
                .with_inner_size([140.0, 40.0])
                .with_position([300.0, 300.0]);
            let mut drawn = false;
            ctx.show_viewport_immediate(id, builder, |ui, _| {
                ui.label("pop-up");
                drawn = true;
            });
            self.passes += 1;
            self.drawn += u32::from(drawn);
        }
        if t > 6.0 {
            let windows = self.passes.div_ceil(NEW_EVERY);
            let ok = self.passes > 0 && self.drawn == self.passes;
            println!("{} new pop-up windows, {} of {} pop-up frames drawn", windows, self.drawn, self.passes);
            println!("RESULT: {}", if ok { "PASS" } else { "FAIL" });
            DONE.store(true, Ordering::SeqCst);
            std::process::exit(if ok { 0 } else { 1 });
        }
        ctx.request_repaint_after(Duration::from_millis(30));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let renderer = if has("--wgpu") { eframe::Renderer::Wgpu } else { eframe::Renderer::Glow };
    let hide = !has("--shown");
    println!("renderer {renderer:?}, main window {}", if hide { "hidden" } else { "shown" });
    // A panic inside the event loop can leave the process hanging.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        println!("RESULT: FAIL (panicked)");
        std::process::exit(2);
    }));
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        if !DONE.load(Ordering::SeqCst) {
            println!("RESULT: FAIL (no result in 30 s)");
            std::process::exit(2);
        }
    });
    let options = eframe::NativeOptions {
        renderer,
        viewport: ViewportBuilder::default()
            .with_title("hidden_popup_check")
            .with_inner_size([200.0, 80.0])
            .with_position([100.0, 100.0]),
        ..Default::default()
    };
    let start = Instant::now();
    let made = eframe::run_native(
        "hidden_popup_check",
        options,
        Box::new(move |_| Ok(Box::new(Check { start, hide, hidden: false, passes: 0, drawn: 0 }))),
    );
    if let Err(err) = made {
        println!("could not run: {err}");
        std::process::exit(2);
    }
}
