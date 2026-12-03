# Vendored crates

## eframe 0.37.0

`eframe/` is the published eframe 0.37.0 crate (MIT OR Apache-2.0, by Emil Ernerfeldt and the egui
contributors; see `eframe/Cargo.toml`), used through `[patch.crates-io]` in `rust/Cargo.toml`.
Only the build files were left out (`Cargo.toml.orig`, `Cargo.lock`, `.cargo_vcs_info.json`).

The change in `eframe/src/native/run.rs` (`new_events`) is the fix eframe 0.38.0 made:
`check_redraw_requests` now runs with the event loop current.

Why: on Windows, eframe draws a hidden or minimized window from a timer, outside the event loop.
If the app opens a new pop-up (`show_viewport_immediate`) in that frame, eframe cannot create its
window, never calls the pop-up's drawing code, and egui panics ("egui backend is implemented
incorrectly - the user callback was never called", `context.rs:4714`). Release 2026.12.01 stopped
this way once in normal use. A test program reproduced it every time with both OpenGL and
Direct3D 12 while the main window was hidden, and not with the fix.

The overdue-redraw fallback in the same file runs the UI for a visible Windows window.
This lets a window consume input if a requested paint event fails to arrive.

Recheck both behaviours before removing this folder and the `[patch.crates-io]` entry.
