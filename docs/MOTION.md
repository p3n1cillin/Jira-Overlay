# Motion and visual effects

How the native overlay moves, why it is built this way, what has been measured, and what has not. Measurements were taken on 2026-12-01 on one PC: Windows 11 (build 26300), Intel UHD Graphics 630, 1920×1080 at 60 Hz and 100% scaling, unlocked before and after every run, with made-up data only.

## Architecture

| Part | File (`rust/crates/jo-overlay/src`) | What it does |
|---|---|---|
| Engine | `motion.rs` | Curves, springs, retargeting, keyframes, sequences, staggering; values that follow the interface's state |
| Tokens and profiles | `profile.rs` | Every duration, curve, spring and distance; the user's profile; what Windows allows |
| Window movement | `glide.rs` | Throwing into a corner, the corners' pull, coming from and going to the screen's edge |
| Changes of size | `reveal.rs` | Old text out, bare panel resizes, new text in; pictures of closed content |
| Pop-up windows | `popwin.rs` | Opening, closing, keyboard focus |
| Cards | `cards.rs`, `notify.rs` | Notification stack, entrances and exits |
| Live numbers | `counter.rs` | Rolling digits |
| Controls | `widgets.rs` | Hover, press, focus, ticks, spinner, skeletons, notes, arrivals |
| Colour | `theme.rs` | Palettes, blending between them, Windows contrast themes, shadows |
| Frames | `graphics.rs` | OpenGL or Direct3D 12, and one wait for the display per frame |

The renderer is unchanged (egui on OpenGL, with Direct3D 12 as the fallback), and no library was added. egui redraws a whole window at a time, so there are no dirty regions to manage: the saving comes from drawing no frames at all when nothing moves.

### Principles

* **Time, not frames.** Everything is a function of elapsed time. Springs use the exact solution of the damped oscillator, so the result is the same at any frame rate and after a dropped frame.
* **Interruptible.** A new target starts from the value on screen, and a spring keeps its speed.
* **Input first.** A control's hit area, a row's destination, the selected search result, a number's accessible name and the data itself change at once. Only the drawing takes time.
* **Never untrue.** A rolling number only ever draws values the data really had. Deadlines and counts are never interpolated.
* **Quiet.** A value asks for frames only while it moves. Values nothing has drawn for 10 seconds are forgotten.

### Why the window never resizes with text in view

Windows shows a resized window in its new place before the app's next frame arrives. In a bottom corner, the text near the bottom then jumps at every step. Measured: up to 8 px growing and 6 px shrinking. These were tried and did not fix it: pinning the footer to the window's bottom, a background-coloured window brush, `SWP_NOCOPYBITS`, vsync off, and waiting for `DwmFlush` (which made it much worse, up to 199 px). So `reveal.rs` fades the text out, resizes the bare panel and fades the new text in. Moving a window without resizing it does not have this problem. It is also why the window itself is never scaled.

### One wait per frame

With vsync, each OpenGL window waits for the display on its own, one after another. `graphics::pace` instead waits once (`DwmFlush`) at the start of a frame, and every window is then drawn without waiting. The first frame after a pause never waits. If Windows does not wait (some locked or remote sessions), the app sleeps so that frames are at least 8 ms apart. Direct3D paces itself and is unchanged. Windows that draw by themselves (below) share the wait: one that draws within 12 ms of another window's wait uses that one, and a window drawing on its own still waits for each refresh, so nothing draws without limit.

### Settled cards draw by themselves

An egui "immediate" window is redrawn whenever its parent is. Each card used to be redrawn in every frame of the overlay, although only its position and opacity changed, and Windows does both. A card is now drawn with the overlay until it has been painted twice, so it never first appears blank. After that it is a "deferred" window: redrawn when its time, icon or colours change, or the pointer is over it. A click wakes the overlay, which acts on it. The "+N more" card and the pop-ups are still drawn with the overlay.

## Using the API

```rust
// A value that follows state. First seen, it is already there.
let t = motion::follow(ctx, id, if on { 1.0 } else { 0.0 }, token::REST_T, Token::Toggle.drive());

// Something new: comes in from `initial`.
let shown = motion::follow_from(ctx, id, 0.0, 1.0, token::REST_T, Token::Part.drive());

// A shared element is one id whose target is its new Rect (within one window).
let rect = motion::follow(ctx, id, new_rect, token::REST_PX, Token::Layout.drive());

// Replaced content, and short notes.
ui.multiply_opacity(widgets::arrival(ctx, id, what_it_is));
let note = widgets::passing_note(ctx, id, text);
```

`Motion<T>` is the same thing without egui, for windows: `go` (retarget), `fling` (with a velocity) and `cancel`. `Timeline` lays out sequences (`then`) and groups (`with`); `Keyframes` and `stagger` do what they say.

## Tokens

Durations are for the Balanced profile. A test holds each to its guideline range.

| Token | ms | Curve | For |
|---|---|---|---|
| `Press` / `Release` | 50 / 150 | out | A control going down, and back up |
| `Hover` | 110 | standard | Hover and focus tints |
| `Toggle` | 160 | out | Ticks, radios, arrows |
| `Part` | 170 | out | A small part or new content |
| `Count` | 200 | in-out | Rolling numbers |
| `MenuIn` / `MenuOut` | 160 / 120 | fade / leave | Menus and pop-ups |
| `Navigate` | 220 | in-out | The gear turning into the ✕ |
| `WindowIn` / `WindowOut` | 240 / 180 | out (opacity: fade) / leave | The overlay and cards |
| `Layout` | 260 | in-out | Rows and report bars |
| `Theme` | 280 | standard | Light to dark |

* **Out** suits positions. Used for opacity, it covered a third of the fade in its first frame, so opacity uses **fade**: no frame at 60 Hz covers more than about a fifth.
* **Leave** is at least 10% done after one frame. A slow start reads as lag when you close something.
* **Springs:** `Snap` (320 ms, the dragged window) and `Stack` (300 ms, cards). Both are critically damped, except on Premium, where they overshoot slightly.
* **Distances:** text rises 4 pt, menus 4 pt, windows and cards 14 pt, and a pressed button shrinks by 3.5%. Staggered items start 20 ms apart, and the last waits at most 120 ms.
* **On their own timings,** scaled by the profile: changes of size (80 ms out, 160 ms resize, 150 ms in) and opening or closing Settings (90 ms out, 160 ms in).
* **Not scaled by the profile** (switched off with motion): a changed row's highlight (392 ms), a new alert's pulse (2.4 s), the at-risk line's pulse (1.8 s), the Live dot's pulse (0.9 s), the rows' first fade-in (150 ms, scaled) and egui's own fade for tooltips and drop-down lists (140 ms, scaled).

## Profiles and accessibility

Settings → Appearance → *Motion and effects*. Stored as `motionProfile`, `motionSpeed` and `windowShadows`, and written only once changed.

| | Motion | Pace | Distance | Overshoot | Shadows |
|---|---|---|---|---|---|
| Disabled | off | – | – | – | off |
| Minimal | on | ×0.7 | ×0.5 | no | on |
| **Balanced** (default) | on | ×1 | ×1 | no | on |
| Premium | on | ×1.1 | ×1.35 | slight | on |

*Animation speed* (Slower ×1.4, Normal, Faster ×0.7) multiplies the pace. Windows always wins, without a restart (checked when the overlay re-reads the theme):

| Windows setting or session | Effect |
|---|---|
| Animation effects off | No motion, on any profile |
| A contrast theme | The user's own contrast colours everywhere, at once (never blended); no shadows |
| Remote Desktop, or battery saver | Minimal at most; no shadows |

There is no separate blur or intensity control: nothing in the overlay blurs. Overlay transparency keeps its own slider, as before.

## Materials: tried and not used

Mica and Acrylic were tested behind a transparent window, over a red and blue striped window of our own. Windows accepted every request. What was on screen:

| Window | Result |
|---|---|
| No material (control) | The stripes, sharp |
| OpenGL, Acrylic (not layered; layered at 1.0 and at 0.9) | Flat grey (84, 84, 84), no blur and no tint from behind |
| OpenGL, Mica (not layered) | Flat grey (32, 32, 32) |
| Direct3D 12, Acrylic (not layered and layered) | Plain white |

Layered opacity made no difference. Windows normally shows a flat colour instead of these materials behind a window that is not active, which is the likely reason: the overlay must never take the keyboard focus, so it is almost never active. The active case was not tested. The option was removed rather than left doing nothing. For the same reason there is no frosted glass or background blur.

Glows, animated gradients and accent lighting are deliberately not used: an earlier design with glows and bouncy movement was rejected by the app's owner in favour of the compact one.

## Performance

`motion_check`, release build, Balanced unless stated. "Before" is an earlier stage of this same work, not the last release: the last release was not measured with this tool.

| Measure | Before | After |
|---|---|---|
| Overlay appearing: largest step in opacity (of 255) | 245-246 | 31-35 (OpenGL and Direct3D) |
| Three cards arriving, OpenGL: median between frames | 23.0 ms | 16.6-16.8 ms |
| The same: work per frame, median | 15.2 ms | 5.3-7.5 ms |
| Alert pop-up closing, OpenGL: slowest 5% of frames, work | 17.4 ms | 2.8-3.3 ms |

| After | OpenGL | Direct3D 12 |
|---|---|---|
| Corner glide: median between frames / work per frame | 16.7 / 1.4 ms | 16.6 / 1.6 ms |
| Corner glide lands exactly | every run | every run |
| Idle, shown: frames in 6 s (the clock ticks once a second) | 12 | 12 (one run of many drew 83; the next three drew 12. Not explained: moving the mouse over the window would do it) |

**Not at target.** While three cards arrive with OpenGL, the slowest frames vary from run to run: the slowest 5% took 17-33 ms, and the worst gap was 17-116 ms (17 ms in the final run). Windows is creating three windows at that moment, which is the likely cause but is not proven. A card moving along the stack had gaps of about 33 ms in one of two runs. In later runs the worst gap was 217 and 150 ms in two of eight, and about 17-22 ms in the rest except one.

What is known about the late frames: in one run, six in a row (22-34 ms) each followed a frame with 12-16 ms of our own work, out of 16.7 available. Two smooth runs usually used about 5.5 ms. At that time every open window was redrawn in each frame. Settled cards now draw by themselves. Old and new builds were run alternately, twice each, on OpenGL with real windows and **a locked PC**. That makes the gaps between frames meaningless, but the work comparable:

| Three cards arriving | Before | After |
|---|---|---|
| Work per overlay frame, median | 1.05-1.74 ms | 0.18-0.26 ms |
| The same, slowest 5% | 6.5-8.1 ms | 4.2-4.6 ms |

The second column leaves out the cards' own frames: each was drawn 3 or 4 times in all. On both renderers, cards at rest were drawn 0 times in 1.5 s, all of them followed a theme change, and a card raised while the overlay was hidden was shown, fully opaque and drawn 4 times, with the overlay still hidden. 
Measured since on an **unlocked** PC (bottom-left corner unless stated, Balanced, the first 0.6 s of three cards arriving):

| Run | Between frames: median / slowest 5% / worst | Work per overlay frame, median |
|---|---|---|
| OpenGL, first | 16.7 / 19.7 / 22.2 ms | 5.02 ms |
| OpenGL, second | 16.6 / 16.8 / 17.5 ms | 4.54 ms |
| Direct3D 12 | 16.2 / 18.0 / 19.0 ms | 3.17 ms |
| Direct3D 12, top-right corner | 16.3 / 18.9 / 19.2 ms | 4.51 ms |
| Direct3D 12, top-left corner | 15.8 / 20.5 / **66.2** ms | 4.38 ms |
| Direct3D 12, bottom-right corner | 16.6 / 18.6 / 19.5 ms | 3.97 ms |

**Late frames can still happen.** Five of the six runs had a worst gap of 17.5-22.2 ms. The other had two of about 20 ms and one of 66 ms. The frame before the 66 ms gap took 0.1 ms of measured work, so that work does not explain it; the cause is not known. None had the 116-217 ms gaps seen in some earlier runs, but six runs are too few to say those can no longer happen. In the bottom-left Direct3D run, work per frame while the alert pop-up closed had a median of 15.4 ms (1.2-1.4 ms with OpenGL). Frames still arrived on time (worst gap 17.2 ms). Waiting for the display may be part of that figure; this was not checked.

It may not be the whole explanation: one 116 ms gap followed only 1.3 ms of measured work (which leaves out the renderer's own work, Windows and other programs).

**All/Mine text stability.** An earlier pixel capture of the bottom of the window, over 31 valid switches (12 and 60 queues, both renderers), found no visible text movement except the intended rise of up to 2 px. In the same test the thin bottom border could be out of place for one frame as the panel grew, and Direct3D could show a faint line there while resizing. The changes made since have not been through that pixel capture again.

### Stress test

`motion_check --soak 150`: about 820 overlapping changes in 150 seconds (show and hide, All/Mine, Settings, throws, themes, bursts of cards, new queue names, counts between 1 and 9,999). Both renderers ended in the right place, fully shown, with nothing moving, no cards left, and 7 frames in 6 seconds of quiet.

| | Private memory | Handles |
|---|---|---|
| OpenGL | 65.6-75.6 MB, level (69.1 to 69.0) | level |
| Direct3D 12 | **306 to 326 MB, rising throughout** (see below) | level |

A longer OpenGL run (420 seconds, 1,383 changes, PC locked throughout) ended correctly too. Private memory went from 38.2 to 39.2 MB (0.13 MB a minute in the first half, -0.08 in the second) and handles from 334 to 328. A locked PC draws fewer frames, so this says nothing about smoothness.

### 30-minute stress tests: one OpenGL crash, not explained

`motion_check --soak 1800` on a PC that showed its lock screen at every check, so this says nothing about smoothness. Each group ran together. None of these runs had a Defender detection.

| Group | Copy | Result |
|---|---|---|
| 1 | **OpenGL** | **Crashed after about 16 minutes** (`0xC0000005`, an access violation) |
| 1 | Direct3D 12 | Finished, 6,025 changes |
| 2 | OpenGL, three copies of a diagnostic build of the same code | All finished, 6,115-6,129 changes each |
| 3 | OpenGL, the build that crashed | Finished, 6,117 changes |
| 3 | Direct3D 12, the same build as in group 1 | Finished, 5,997 changes |
| 3 | OpenGL, the diagnostic build | Finished, 6,109 changes |
| 4 | OpenGL, three copies of release 2026.12.01 | All finished, 9,171-9,182 changes each |
| 4 | Direct3D 12, the same build as in group 1 | Finished, 6,013 changes |

**Treat the crash as open.** One of this version's six 30-minute OpenGL runs crashed, and nothing was changed between them, so the later runs do not show that it is fixed. It is not known where it crashed, why, or whether this work introduced it. Release 2026.12.01 did not crash in three runs (group 4), but that does not show that the crash is new: at one crash in six runs, three runs would all finish about 58% of the time. The release was also tested differently. It ran a separate program with the same kinds of change in the same order and the same planned gaps, but made about half as many changes again in the same time; why was not checked. Windows kept no record of the crash. The crash may not have been reported because of how that run was started, but this was not confirmed. Groups 2, 3 and 4 asked for Windows' normal crash reporting. Group 3 tried to repeat group 1, but with that change and a third copy.

Every run that finished ended correctly: in the right place, fully shown, with nothing moving, no cards left and 7 frames in 6 seconds of quiet. In group 3, window (USER) and graphics (GDI) objects went up and down without building up, with peaks of 35 and 44 for OpenGL and 20 and 16 for Direct3D 12. The release's peaks in group 4 were 27 and 36. In group 1, OpenGL's private memory went from 41.1 to 42.8 MB in the 15 minutes before its last sample. Direct3D 12's went from 311.0 to 327.8 MB and was still rising at the end: 0.86 MB a minute in the first five minutes, then 0.38-0.67.

### A crash in release 2026.12.01 (cause found and fixed in 2026.12.02)

In normal use on the test PC, the installed 2026.12.01 overlay stopped with a panic in egui 0.37.0 (`context.rs:4714`). The guardian restarted it in about 6 seconds. egui panics there when `show_viewport_immediate` returns without having called the window's drawing code. With OpenGL, eframe returns early in that way if, for example, it cannot create the window. Which case it was is not known, because the app does not save egui's and eframe's own log messages. **This version also uses `show_viewport_immediate`, so it may be able to stop in the same way.** Nothing links this to the stress-test crash, or rules a link out.

**Found and fixed in 2026.12.02.** On Windows, eframe 0.37.0 draws a hidden window from a timer (`new_events`), outside the event loop. A new pop-up opened in such a frame cannot get a window, so its drawing code never runs, and egui panics at exactly this line. The `hidden_popup_check` developer tool hides its main window and then opens new pop-ups. Without the fix it panicked every time, with OpenGL and Direct3D 12. With it, it passed both, and it also passed with the main window shown. eframe 0.38.0 fixed this the same way, and 2026.12.02 applies that fix to a copy of 0.37.0 (`rust/vendor`). The app already avoided opening its cards, search box and quick view while hidden, so which pop-up hit it in normal use is not known. The fix covers them all.

The stress-test crash is different: it was an access violation, and its output had no panic. From 2026.12.02 the overlay, and `motion_check`, record where such a crash happened (module names and offsets only).

### The OpenGL stress-test crash: in Intel's OpenGL driver

On 2026-12-02 a locked-PC run of three 30-minute OpenGL stress tests of 2026.12.02 caught it again, after 1,371 s in one copy. The record shows an access violation reading address `0x8` in `ig9icd64.dll` (Intel's OpenGL driver; Intel UHD Graphics 630, driver 31.0.101.2141) on a thread the driver started. That thread's stack had only the driver, `OPENGL32.dll` and Windows on it, and no app code. Windows logged the session waking (Kernel-Power 566) three seconds earlier. The first crash, on 2026-12-01, had no such event nearby. The installed overlay's guardian records since 2026-10-21 show no exit like this in normal use; its only abnormal exit was the egui panic fixed above. Nothing in the app was changed for it. If it happens in use, the guardian restarts the overlay within seconds and the fault log records where.

### Direct3D 12 memory: not shown to be a regression; cause not found

Direct3D 12 is used only where OpenGL 2.0 is missing. Its memory rose throughout the 150-second run above. What has been established since:

| Test | Result | PC |
|---|---|---|
| **The same 244 bursts (976 cards) on the code before this work (`54a587a`) and on this code, side by side for 262 s** | **Before: +7.2 MB (1.16, then 1.58 MB a minute). Now: +8.0 MB (3.02, then 0.91).** Handles fell in both | locked |
| One kind of change at a time, 45 s each | Cards 13.5 MB a minute and counts 5.4; all the others 1.1-2.9, against 2.7 for making no changes | unlocked |
| Card bursts alone, 250 s | 2.75 MB a minute in the first half, 1.61 in the second | locked |
| egui alone: one window opened and closed 207 times, reusing one id or with a new id each time | 1.75 MB a minute either way | unlocked |
| egui alone: three windows left open, 250 s | 1.44, then 0.27 MB a minute | locked |

* The before-and-after comparison gives no sign that this work caused the growth. It is one run of each, on a locked PC, so it is not proof.
* New window ids are not the cause. Opening and closing windows is not enough to explain it.
* Growth slows with time in the longer runs of this code. The card run had not levelled off when it ended, so a slow leak is not ruled out.
* Runs of 40-50 seconds are too short: one-off allocations by the driver are as large as the differences being measured. In one such series, adding fades and text to moving windows appeared to *reduce* the growth. Treat the 13.5 figure with that in mind.
* Still needed: the side-by-side comparison on an unlocked PC, for longer than 10 minutes, and more than once.

Size: the program is 22,819,840 bytes, against 22,584,832 in release 2026.12.01 (+1.0%). The installer is 8.1 MB.

### Idle use, compared with the last release

The same temporary test program was built from `v2026.12.01` and from this version. Each showed the same four made-up queues on OpenGL, with default settings and no network or polling. Each run had 23 s to settle, then processor time was measured for 54 s. Frames were counted separately, over 60 s. The overlay was showing at the end of every run in the table, with the PC unlocked and no other copy of the tests running at each check.

| Run | Processor time in 54 s | Frames in 60 s | Private memory |
|---|---|---|---|
| This version, first | 47 ms | 67 | 33.9 MB |
| Release 2026.12.01, first | 47 ms | 68 | 33.5 MB |
| This version, second | 31 ms | 68 | 34.0 MB |
| Release 2026.12.01, second | **1,156 ms** | **137** | 33.8 MB |

The first three are nearly the same. The last is not: something may have disturbed it (the pointer over the overlay would do it), but that was not checked. These runs show no sign that idle use got worse, and do not show that it got better. The program asks for no frames of its own except one when the frame count starts and one when it ends, the same in both. Processor time is counted in steps of about 16 ms, so small differences mean nothing.

Two earlier runs are left out, because the PC was locked or unlocked during them and the stress tests were running. One of them, with this version, ended with the overlay not fully shown, at about the time the PC was unlocked. Nothing in the code hides the overlay when the PC is locked or unlocked, and the cause was not found.

### Idle use, installed (earlier)

**Not a fair comparison.** The PC was unlocked at the start of the second reading and locked by the end of it, at an unknown moment, and Windows draws less while locked. The app had also only just started. These figures show no sign of a regression, and do not show an improvement.

| Overlay process | CPU per 10 s | Private memory | Reading |
|---|---|---|---|
| Release 2026.12.01 | 46.9 ms | 45.0 MB | 10 s |
| 2026.12.01.1 (before the Settings changes) | 31.7 ms | 38.5 MB (38.7 at the start) | 99 s, partly locked, within 3 minutes of starting |

Over the same 99 s the guardian used 12.7 ms per 10 s and the learner 9.5 ms.

### Installer

`smoke_test_native.py --upgrade-installed` on this PC: 2026.12.01.1 installed over 2026.12.01, then over itself. Each time all 58 data files (100.5 MB) were identical, and the startup choice, update key and single uninstall entry were kept. Build 2026.12.01 was then refused (`JIRA-I101`) and nothing changed. The three apps were running 2026.12.01.1 afterwards. The same test then passed for 2026.12.01.2 over 2026.12.01.1 (which was refused afterwards as the older build), and the settings file was still identical once the new version was running. The full test (uninstall, fresh install, upgrade from Python, signed update) needs a clean account, so it runs in CI, and has not run on this build.

Build 2026.12.01.3 (rebuilt after `crates/jo-overlay/build.rs` was added) passed the same test on this PC: installed over 2026.12.01.2, then over itself, with every data file identical each time. Build 2026.12.01.2 was then refused and nothing changed.

On a clean PC (GitHub's Windows runner, commit `f4290f8`) the full installer test passed too, using test builds of the same code with a throwaway update key. It upgraded the published Python 2026.11.24 build with personal data byte-identical, then launched, stopped and relaunched the apps. It rejected a tampered installer, an unsigned manifest and one signed by an untrusted key, and accepted a properly signed update. Uninstalling kept personal data, and a fresh install left startup off. The only changes after that commit are to this file.

## Inventory

* **Screen:** measured on the real screen with `motion_check` or the pixel capture.
* **Tests:** automated tests only. Not seen moving on a real screen.
* **Built:** implemented and compiles; the behaviour has no test of its own, and it has not been seen on a real screen.
* **None:** deliberately not animated.

| Screen, interaction or state | Status | Notes |
|---|---|---|
| **Overlay window** | | |
| Appearing and hiding | Screen | All four corners on OpenGL; bottom-left on Direct3D 12 |
| Interrupted half way | Screen | Both renderers; bottom-left |
| Direction at other scaling | Tests | All four corners, 100-200%. On screen at 100% only |
| Appearing for a new ticket, hiding when none wait, always-visible, snooze and dismissal | Tests | When they happen is tested; the movement is the one above |
| Gliding to a corner (double-click) | Screen | All four corners; lands exactly |
| A dragged throw, catching it, the corners' pull | Tests | Needs a real drag to check by eye |
| Scaling the window | None | Would resize it (see above) |
| All/Mine, and its highlight | Screen | Highlight: Built |
| Other changes of size (queues, at-risk line, errors, compact rows) | Tests | Queues and the at-risk line are tested; errors and compact rows: Built |
| Rounded corners and the window's own shadow | None | Drawn by Windows |
| **Settings** | | |
| Opening, closing and quick reversal (a fade-through both ways) | Screen | OpenGL; bottom-right, top-left and top-right: the window never changed size while visible. Bottom-left and Direct3D 12 not checked. The fade curves were softened afterwards and have not been on a screen |
| Saving: the rows stay, and the overlay returns at its new size | Tests | |
| Growing smoothly out of the overlay | None | Would resize the window with text in view (see above) |
| Sections expanding and collapsing | None | There are none: Settings is one scrolling list |
| Sliders | None | They follow the pointer exactly |
| Gear turning into the ✕ | Built | |
| Drop-downs | Built | Arrow turns; the list uses egui's own fade |
| **Controls** | | |
| Buttons and icons: hover, press, release, focus | Tests | Press shrink only; the rest: Built |
| Checkbox tick drawing itself | Tests | The path only |
| Radios, disabled buttons, text-field focus | Built | |
| Toggle switches and tabs | None | There are none, except All/Mine |
| Tooltips | Built | egui's own fade, at the profile's pace; no exit animation |
| Right-click (tray) menu | None | Drawn by Windows |
| **Live data** | | |
| Queue counts, completed today and SLA % rolling | Tests | Up and down; only changed digits; only real values |
| Queue rows gliding and arriving | Built | Frame rate measured on screen; movement not |
| Rows leaving | None | They go at once, as the list changes size |
| Mine tickets gliding; time-left colours | Built | |
| Changed-row highlight; new-alert, at-risk and Live pulses | Tests | Unchanged |
| Priority | None | Not shown as a visual element |
| Ticket status changes | Built | In the quick view, as part of its content |
| SLA countdowns | None | Exact figures; only colours ease |
| Scroll position, selection, keyboard focus | Built | Kept by egui ids; a background refresh does not reset them |
| Refresh icon | Tests | Spins only during a refresh the user asked for |
| **Notifications** | | |
| Three cards arriving; a card moving along | Screen | Before cards drew by themselves. See *Not at target* |
| Settled cards drawing by themselves; a card while the overlay is hidden | Tests | Also counted with real windows on a locked PC. Not looked at yet |
| Entrance, exit, closing as it arrives | Tests | |
| "+N more" card | Built | Glides with the stack; appears and goes at once |
| Grouping, priority colours, deduplication, quiet hours | Tests | Unchanged |
| Progress bar | None | Not shown: a constantly moving bar would distract |
| Sound | None | Unchanged: it plays when the poll lands |
| **Pop-ups** | | |
| Alert pop-up closing | Screen | Both renderers |
| Alert pop-up, preview, search and quick view opening; the others closing | Built | One shared path; which way they come from is tested |
| Focus back when search closes | Screen | One run, OpenGL, before the later changes to closing |
| Clicks passing through a closing pop-up; reopening half way | Built | |
| Snooze menu | Built | |
| Queue preview loading | Tests | Unchanged |
| **Other windows** | | |
| Quick view: loading, error, another ticket, refreshing, "Copied" | Tests | The shared parts are tested |
| Search: results, dimming, moving highlight | Built | |
| Team report: results, ranking, bars, status, custom dates | Built | |
| People picker looking people up | Built | |
| First-run setup: checking, status | Built | |
| Desk picker, alert-queue picker, report and setup windows opening | None | Ordinary Windows windows, animated by Windows |
| Error and confirmation boxes | None | Windows' own |
| Triage learner information and updates (in Settings) | None | Text only |
| **States** | | |
| Offline and reconnecting | Built | Rows stay; the status fades to its new kind |
| API errors, and recovering from them | Built | As other changes of size |
| Loading | Tests | Skeletons only while something is really loading |
| No queues or no tickets | Built | As other changes of size |
| **Appearance** | | |
| Light/dark change | Screen | 17 colours on Balanced, in all 6 repeat runs after the fix |
| Accent colour change | None | There is no accent setting |
| Windows contrast themes | Tests | Not tried with one turned on in Windows |
| Windows animations off | Tests | Disabled, which takes the same path, measured on screen |
| Shadows | Built | |

## Not verified

* Item by item, by eye. The app's owner used 2026.12.01.3 and said everything looks good. That is an overall check, so the labels in the inventory above are unchanged. Settings never changed size while visible on OpenGL (bottom-left corner, two runs) or Direct3D 12 (one run in each corner), including when reversed part way. The largest opacity step was 77-95 of 255. With this build, OpenGL was run only in the bottom-left corner.
* Stability with OpenGL: one of this version's six 30-minute stress tests crashed, and the cause is not known. Nor is the cause of a crash in release 2026.12.01, which this version may share. Both are described above.
* Keyboard focus, with this version of `motion_check`: the part that checked it was removed. Anything recorded about it came from earlier runs and cannot be repeated with this tool.
* With measurements: a real drag and throw, and most of what the inventory marks *Built* or *Tests*.
* 120 Hz and other refresh rates (this display runs at 60 Hz).
* Windows 10.
* Remote Desktop, battery saver and contrast themes turned on in Windows itself. Their rules are tested; nobody's PC settings were changed.
* Two monitors with different scaling, disconnecting one, and changing the scaling while running. Positions are unit-tested.
* A PC without a graphics card. CI starts the app on one, but does not measure its movement.
* Slow hardware, other than the 100-400 ms gaps seen when this PC was busy or locked.
* Stress tests longer than 30 minutes, or of 30 minutes on an unlocked PC.
* Battery use: the test PC is a desktop with no battery.
* The cause of the Direct3D 12 memory growth above. The code before this work grew by a similar amount.
* Smoothness, from the before-and-after recordings. Three were made of 2026.12.01 and this version side by side (All and Mine, changing counts, the theme, hiding and showing). They are not in the repository. They are built from the overlay's own drawing of made-up data, with its position and opacity, and never from the screen. They cannot show late frames, or text shaking as Windows moves a window, and saving each frame affects the timing.
* Screen readers, in use. Accessible names are covered by the interface tests.
* An unexpected shutdown part way through a movement. Movement state is never saved, so there is nothing to recover.
* The motion playground's controls, one by one. It starts, responds and closes cleanly with no errors.

## Checking it yourself

Both tools are Cargo examples. They are never built into the app or its installer, and they use made-up data, no network and, for `motion_check`, a temporary folder.

```powershell
cd rust
cargo run --release -p jo-overlay --example motion_check
cargo run --release -p jo-overlay --example motion_check -- --wgpu --profile Premium
cargo run --release -p jo-overlay --example motion_check -- --soak 150
cargo run --release -p jo-overlay --example motion_check -- --soak 300 --only cards
cargo run --release -p jo-overlay --example motion_playground
```

Only trust a run if the PC was unlocked throughout: while it is locked, Windows draws far fewer frames (about 46 ms apart here). `motion_check` never takes the keyboard and does not look at whether anyone is using the PC.

### Microsoft Defender and `motion_check`

Microsoft Defender flagged an early build of `motion_check.exe` as `Trojan:Win32/Bearfoos.A!ml` when it was launched. It has not been confirmed as a false alarm. What changed:

* The check for how long the PC had been idle, and the part that took the keyboard (`--focus`), were removed. The measurements did not need them.
* Both developer tools now say what they are in their file properties (`crates/jo-overlay/build.rs`). `JiraOverlay.exe` keeps its own.

With real-time protection on and nothing allowed, three full launches of the new build had no Defender events. That is not proof: a copy of the flagged build also ran for about 11 minutes before it was flagged. A report-only scan is no use for comparing them, because it did not flag the old build either. Nor is it known which change mattered, or whether a later build will be flagged. The tools are not signed.

If it is flagged again, stop. Have it signed with an approved certificate, or send it to Microsoft as a possible false alarm. Do not add exclusions, and do not keep changing the program to get past Defender. Allowing it in Windows Security allows everything detected under that name, not just this file.

In the playground: profiles and pretend Windows limits, curves (including your own), springs you can interrupt, sequences and cards, controls, numbers, themes, shadows, loading states, slow motion and measured frame times.

## Adding motion

1. Say what it communicates. If nothing, don't animate it.
2. Use a `Token` or `Physics` value. Don't add a duration.
3. Use `motion::follow` with an id that names the thing, not its position. Make the result usable at once.
4. Never interpolate a figure or a deadline.
5. Never resize a window that has text in view. Never move the keyboard focus.
6. Ask for frames while something is *moving*, not when its output changed. A theme change once stalled because its first few frames rounded to the same colours.
7. Test an interruption, motion off, and that it goes quiet. Make sure the test fails without the change: rolling numbers once passed a test while never rolling.
8. Then run `motion_check` on an unlocked screen. Unit tests all passed while text shook by 8 px.
