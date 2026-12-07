# Changelog

Notable changes, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versions are dates (`YYYY.MM.DD`, optionally `.N` for same-day bundles) — see `app_release.py`, and
Settings, for what a running install is actually on.

## [2026.12.07]

### Fixed

- The overlay could open behind other windows, so only notification cards appeared and clicking the tray icon seemed to do nothing. It now returns to the top whenever it shows, and while it is showing.

## [2026.12.03.2]

### Fixed

- The overlay restores its saved position and opacity when Windows changes its native window state. A visible overlay can process button clicks even when a Windows redraw event is delayed.
- Paste from the Windows clipboard works in Settings. The shared-learning folder field accepts the quoted path copied by File Explorer.
- Silent installs and automatic updates no longer hit a "List index out of bounds" error in Setup (since 2026.12.02.1 it was logged and skipped). The one-click Install press is now made only when Setup is visible. The installer smoke test now fails on any Setup script error, on an install that runs twice, and on files installed before Setup has closed the apps.

## [2026.12.03.1]

### Fixed

- Shared learning saves received examples as a batch and recovers them on restart if the learner stopped before saving its model.
- A failed upload or unreadable teammate file leaves the learner able to import available examples. The Learner Report shows how many decisions were sent and received, how many teammate files were skipped, and whether its own upload failed.
- Desk setup leaves mixed or ambiguous queues visible. It hides queues whose Jira filters require a closed or resolved ticket.
- The overlay keeps its controls above the taskbar and finishes a drag even if Windows misses the mouse release. Hide stays in effect across polling, including in dashboard mode.

## [2026.12.03]

### Added

- Fresh installs use the service desk's queues and recent ticket activity to suggest alert queues, a tray badge, closed queues to hide, SLA fields and weekend settings. **Set up for my desk** in Settings fills the form for review before saving.
- Optional shared learning pools labelled routing examples among teammates on the same Jira project. Set **Team folder** in Settings to a folder only your team can access.
- Open **Learner report** from the tray or Settings for recent accuracy by route, drift, model provenance, shared learning and the saved report's sections in the app.

### Fixed

- All Jira Overlay windows use the app icon, including setup, reports and their pickers.

## [2026.12.02.1]

### Changed
- One-click setup: double-click the installer and it does the rest. There are no pages to click through. If Jira Overlay is running, setup asks it to save and quit, waits up to a minute, then closes whatever is still running from that installation. It installs over it and starts the new version. A copy running from another folder is never closed. Upgrades keep the Windows startup choice. Fresh installs leave startup off; turn it on in Settings.
- The app, the installer and the guides no longer say that installing, starting or updating needs IT approval.

### Known issues
- The OpenGL stress-test crash (`0xC0000005`) is in Intel's OpenGL driver (`ig9icd64.dll`, Intel UHD Graphics 630, driver 31.0.101.2141), on one of the driver's own threads. No app code was on its stack. It was caught by the new crash record during a 30-minute stress test, three seconds after Windows logged the display waking. The installed overlay has never stopped this way in normal use: its records since 21 October show no such exit. If it happens, the overlay is restarted within seconds and the crash is recorded. A newer Intel driver may fix it.

## [2026.12.02]

This release also brings everything in 2026.12.01.3, which was not released on its own: smoother movement throughout, *Motion and effects* in Settings, text that no longer jumps while the window changes size, and settings kept between versions. 2026.12.01.3 is described in the [full changelog](https://github.com/p3n1cillin/Jira-Overlay/blob/main/CHANGELOG.md).

### Fixed
- The overlay could stop, and be restarted automatically a few seconds later, if a pop-up window had to be created while the overlay was hidden. This is what stopped release 2026.12.01 once in normal use (a panic in egui, `context.rs:4714`). The cause was in eframe 0.37.0: on Windows it draws a hidden window from a timer, where it cannot create windows. The fix eframe made in 0.38.0 is applied to the copy of eframe 0.37.0 in `rust/vendor`. A new developer check, `hidden_popup_check`, panicked every time without it, with OpenGL and Direct3D 12, and passes with it.

### Added
- If Windows itself stops the overlay (an access violation, for example), where it was is added to `.app-lifecycle\overlay.fault.log`: the error code, the address it touched and the call stack as module names and offsets. No paths, memory contents or Jira data. A panic was already recorded there; this kind of stop was not recorded anywhere.

### Known issues
- With OpenGL, one of six 30-minute stress tests of 2026.12.01.3 crashed (`0xC0000005`, an access violation). Its output had no panic, so it is not the crash fixed above. The cause is still not known. If it happens again, the new record shows where.
- With Direct3D 12, memory rises during long bursts of notification cards, as described under 2026.12.01.3.

## [2026.12.01.3]

Smoother movement throughout, on one shared motion system. How it works, what was measured and what was not: [docs/MOTION.md](docs/MOTION.md).

### Added
- *Motion and effects* in Settings: Disabled, Minimal, Balanced (the default) or Premium, with an animation speed and a switch for shadows. Windows' animation setting always wins, and Remote Desktop and battery saver keep effects light.
- Windows contrast themes: the overlay uses the theme's own colours.
- Queue counts, completed today and the SLA figure roll to their new value. Only the digits that changed move, and only real values are ever shown.
- Let go of the overlay near a corner and it glides in at the speed you were moving it. You can catch it on the way. Corners pull gently when it is close.

### Changed
- Switching between All and Mine, and other changes of size: the old text fades out, the panel resizes, then the new text fades in. Text no longer jumps while the window changes size. Long lists reach their full height in one step.
- The overlay comes in from its own screen edge and goes back to it.
- The alert, preview, search and quick-view pop-ups, and the snooze menu, now fade out when closed. Keyboard focus goes back to the window you were using at once, and clicks pass through a pop-up that is closing.
- Light and dark themes blend into each other. Queue rows, Mine tickets and team-report rows glide to new places. Buttons, ticks, focus rings, drop-down arrows and the refresh icon respond smoothly, and loading content fades into place.

### Settings between versions
- Settings have always carried over when you upgrade. Now, pressing Save also stores the newer settings you left at their defaults (theme, motion, hotkeys, smart alerts and so on), so a later version with other defaults cannot change them. Values already stored, edits made by hand and choices only a newer version knows are left alone unless you change them. Tested from this version to an older one and back.
- After Save, the queue rows stay on screen until new ones arrive. They used to disappear until Jira answered.

### Fixed
- Closing Settings no longer resizes the window while it can be seen. It fades out, changes size while invisible, and fades back in, as opening does. Both can be reversed part way.
- The overlay could pop in instead of fading in, because most of the fade was over before its window was on screen.
- With several windows open (a burst of notification cards), OpenGL waited for the display once for each window. Frames now wait once in all. A card that has settled is redrawn only when its own content changes, not in every frame of the overlay. Some frames may still be late while card windows are being created.
- Notification cards moved at a speed that depended on the frame rate, and closing one as it arrived changed its speed abruptly.

### Developer tools
- `installer/smoke_test_native.py --upgrade-installed` safely tests installing a build over the copy a PC really uses: an upgrade, a repair, and refusing an older build. It backs up the app's data first and checks that it is identical after every install. (The installer could already do all this; the test could not be run on a PC with the app installed.)
- `motion_check` and `motion_playground` (see [docs/MOTION.md](docs/MOTION.md)). Neither is part of the app. Defender flagged an early build of `motion_check`. It no longer checks whether the PC is idle or takes the keyboard, and both tools now say what they are in their file properties.

### Known issues
- With OpenGL, one of six 30-minute stress tests crashed (`0xC0000005`). The cause, and whether it is new, are not known. See [docs/MOTION.md](docs/MOTION.md).
- Release 2026.12.01 stopped once in normal use when egui could not draw a pop-up window, and was restarted automatically. The cause is not known, and this version may be affected too.
- With Direct3D 12, used only where OpenGL 2.0 is missing, memory rises during long bursts of notification cards. In one side-by-side test, the code from before this work grew by about as much (7.2 MB, against 8.0 MB in four minutes). The cause has not been found.

## [2026.12.01]

First native release. Jira Overlay is now a single native Windows program (`JiraOverlay.exe`, written in Rust) instead of Python scripts with a private Python runtime. The installer is well under half the size (8.0 MB instead of 20.6 MB). Upgrading keeps everything: credentials, settings, queues, the learner's models, history and reports. The learner makes exactly the same predictions from the same data (checked decision-for-decision against the Python build).

### Works without OpenGL 2.0
- On PCs without OpenGL 2.0 (virtual machines, some remote sessions, the basic display driver), the overlay and Setup stopped at "cannot start". They now use Direct3D 12 there, in software if there is no graphics card. Other PCs still use OpenGL.

### Look and feel
- The tray icon is just the count (no badge), in the taskbar's colours, centred exactly; red while alerting.
- A tidier, compact overlay with a live clock and SLA countdowns, smoother Settings opening, and a cleaner refresh icon.
- The SLA trend tooltip fits inside the overlay.

### Signed automatic updates from an IT share (native build, opt-in)
- The native build can install updates from a folder or file share the organisation controls. It is off unless the installed build carries a trusted Ed25519 public key (`update-signing.pub`, staged by `build_installer_rust.py --update-key` or `JIRA_UPDATE_PUBKEY`) and an update source is set (`updateSource` in `jira_config.json`, or setup's new `/UPDATESOURCE="..."` preset). Without both, behaviour is unchanged: GitHub checks stay notify-only.
- An update is accepted only when `latest.json` carries a valid signature from a trusted key over its exact bytes, names a strictly newer version and a bare `JiraOverlay-<version>-Setup.exe`, and the installer's size (at most 150 MB) and SHA-256 match. Tampered, unsigned, wrongly signed, older or malformed releases are rejected with `JIRA-U3xx` codes and a 6-hour back-off.
- The installer is staged in the app-owned `.app-updates\staged` folder (never `%TEMP%`), re-verified under a write-denying handle and started directly; no PowerShell, script host, scheduled task, service or policy change is involved. It installs when the user has been idle for 10 minutes with no alert showing, or at the next start before the apps open, or on `JiraOverlay.exe --update-now`.
- Setup gains `/RELAUNCH` (start the apps as the same user after a successful install; never under the security hold or with `/NOLAUNCH`) and `/UPDATESOURCE` (`JIRA-I140` when invalid). Each install replaces `update-signing.pub` with the build's own key file.
- New non-shipped `jo-release` tool: `keygen` (private key DACL restricted to the current user, never overwritten), `publish` (atomic, signature before manifest, read back with the public key) and `verify`.
- The native smoke test covers relaunch, the source preset, rejection of a tampered installer and of unsigned or wrongly signed manifests, and a silent update of a running older build to a newer one that keeps personal data.
- Settings shows the update folder, its status, *Check for updates* and *Install now*. While a folder is configured, GitHub notices are not shown: only releases published to that folder are offered.
- A release that fails holds back only that version for 6 hours; a newer fixed release installs at once. A silent update that fails after closing the apps starts the installed version again.
- Security audit (2026-11-30) fixes: trusted update keys are compiled into the executable and automatic updates act only for the executable's own installation folder; deleting `latest.json` withdraws a staged release; a version stops being retried after 3 failed installs; a start-up install whose setup never starts no longer keeps the apps closed; reporting a failure no longer resets its back-off; the staged installer must be a plain file; Jira redirects are refused (a redirected search POST could otherwise reach another path); config backups never keep a plain-text token and *Reconfigure credentials* removes `.bak`/`.bad` copies; the security hold stops every role, including the offline tools, and counts beside the executable too; DLLs load from System32 only and the C runtime is linked statically; setup installs only inside `%LOCALAPPDATA%`; a startup entry that starts this executable with other arguments is removed when startup is turned off.
- Setup run from a published update folder (one holding `latest.json` and its signature) presets that folder when no preset exists, so any desk can install from its own share without flags.

### Native build: notifications, quick view, search and Mine
- Jira Overlay's own notification cards replace Windows toasts entirely (no PowerShell). Up to three stack beside the overlay, pause while hovered, honour snooze and Windows' busy/presentation/quiet-time states, and use the Windows notification sound when *Sound alert* is on.
- Read-only ticket quick view: status, SLA countdowns, description, the last 10 comments (public/internal), links and attachments, with *Open in Jira*, *Copy key* and *Copy link*.
- Quick search (Ctrl+Alt+K, configurable): a key or number opens the ticket, `jql:` runs JQL as typed, anything else searches the desk's text.
- *Mine* view (your open tickets, nearest SLA breach first) and smart alerts: newly assigned, customer replies, mentions, and your tickets nearing breach. Each can be switched off.
- The executable, installer and cards carry the new app icon; `JiraOverlay.exe` has version information.

## [2026.11.24]

First stable release of the security-hardened build reviewed as 2026.10.22.1, plus the tray, SLA and installer fixes below.

### Security architecture
- Retired scheduled-task registration/execution and temporary PowerShell updater helpers. User-session recovery is launched normally from Windows, with no task/service persistence.
- Background checks notify only, including when older settings enabled automatic installation. Explicit update navigation opens the configured release page; downloaded code is never executed by the app.
- Native installer lifecycle operations use a build-time compiled .NET Framework helper, cooperative IPC and ownership-validated legacy-task retirement. No script-policy override, runtime compilation, remote-memory operation or forced process termination is used. Older apps without shutdown IPC require manual Quit.
- Fresh installs leave Windows startup and initial launch unchecked. Unchanged startup settings are not repeatedly rewritten. A local security-hold file is preserved and prevents launch.
- Existing installations and retained datasets are repaired in place without selecting a previous folder or merging learners. Separate ZIP import is an explicit, unchecked option for empty destinations; no old folder is auto-selected.
- Signing is optional by project-owner decision. When configured, both the lifecycle helper and installer are signed and verified against the approved identity. Unsigned builds are identified honestly; checksums alone are not publisher authentication. Defender validation and investigation are not replaced by signing.

### Tray
- One tray icon. The triage learner no longer adds its own purple icon: it runs in the background, saves and quits when the overlay is quit, and is relaunched with the overlay. Its report opens from the overlay's tray menu (*Learner report*).

### SLA compliance
- Fixed: the overlay's SLA % never counted a breach. It queried `slaBreached()`, which is not a Jira Service Management function; Jira accepted the query and matched nothing, so every day read 100%. It now uses `everBreached()`.
- The SLA field setting accepts several comma-separated names, and a ticket counts as missed if any of them breached, the same rule as Jira's SLA compliance report. The default is unchanged (`Time to resolution`), so it works with any service desk.
- New opt-in setting, *We don't work weekends*: on Saturday and Sunday the completed and SLA figures keep showing Friday (labelled "Fri"), and Monday includes anything closed over the weekend. Off by default for desks that work weekends.

## [2026.10.22]

### Reliability and diagnostics
- Upgrades preserve the live Windows startup setting rather than restoring the installer's older selection. Fresh installs still offer startup by default; explicit deployment opt-outs remain respected.
- Settings shows whether automatic recovery is actually running, a companion is deliberately closed, or restart backoff/setup is pending, with one-click access to the local diagnostic logs. A saved PID alone is never treated as proof of a running guardian.
- Duplicate guardian launches cannot overwrite the active guardian's diagnostics. Recovered components clear stale exit codes, guardian readiness is recorded correctly, and failed/repeated launches release diagnostic streams without accumulating closed handles.
- Reporting regression checks locate concurrent queries by identity instead of assuming execution order, eliminating false failures without serialising reporting requests.
- Added isolated recovery/status/UI tests and native enabled/disabled-startup repair/upgrade coverage. No routing thresholds, learned models, tenant defaults or personal data formats changed.

## [2026.10.21]

### Independent launch and recovery
- Managed installations launch through a per-user, demand-only Windows task instead of remaining descendants of a developer terminal or Codex session. No password, administrator service or separate logon trigger is used; the existing Windows startup preference remains authoritative.
- A guardian recovers unexpectedly exited overlay/learner processes with bounded backoff, captures child exit codes and never force-kills a running writer. First-run credentials must exist before the learner is launched.
- Deliberate Quit is persisted separately for each companion and is not undone by recovery. Normal launching explicitly starts both again; update relaunch preserves those choices.
- Updates and uninstall request shutdown of the guardian as well as the companions, waiting for active saves and all private-runtime users before replacing/removing files. Uninstall removes its own recovery task, retaining personal data and diagnostics.
- Bounded local lifecycle/fault/stderr logs record starts, clean exits, update shutdowns and unexpected termination without serialising Jira credentials, ticket data or exception text into lifecycle records.
- Restricted Task Scheduler policy leaves normal launching available and records `JIRA-R101` rather than making the application unusable.

## [2026.10.20.5]

### Automatic updates
- Published installs automatically download and verify newer stable releases, save/close both apps, install and relaunch. Automatic installation is on by default, with a Settings opt-out; disabling checking disables automatic installation too. Manual updates retain confirmation.
- Native updates are supervised by an external Windows process, not the private Python runtime being replaced. Setup shows progress, suppresses confirmation prompts and never automatically reboots Windows.
- Durable update status and a six-hour per-version retry delay prevent repeated failed downloads/installation on every app launch. Manual retries and newer releases remain available.
- Installer failures attempt to relaunch the retained/rolled-back app; failure reasons/codes are shown once and kept in local diagnostics. ZIP updates also report helper failure without leaving controls stuck busy.
- Git and organised source trees remain excluded. Credentials, tenant-specific configuration, personal learner data, existing startup preference and older ZIP updater compatibility are preserved.
- Added supervisor/checksum/failure/relaunch/opt-out regression tests and a native CI upgrade launched from the private interpreter, which exits before its own runtime is replaced.

## [2026.10.20.4]

### Installer recovery
- Setup automatically requests shutdown for supported builds, and closes identifiable older builds through their Tk/pystray window loops. Matching checks the script path, Windows user and session; unrelated Python programs are never terminated.
- Unidentifiable running copies produce an immediate instruction to Quit both tray icons and Retry, including during a fresh install, instead of an invisible ten-minute wait.
- Supported copies receive a safe shutdown request; a bounded wait reports progress and explains how to retry if the learner is still saving. No learner is force-killed.
- Preparation has a staged progress bar, helper output is captured, and setup logs are enabled by default. Stable JIRA-Ixxx failure codes distinguish path validation, app shutdown, data migration, startup registration and helper/policy failures.
- Migration checks only the personal files being imported, avoiding unrelated old virtual environments and backup trees. Originals and credentials are preserved.
- Regression coverage includes actual running legacy Tk/pystray loops, cooperative and slow shutdown processes, automatic old-build quit, plus blocked native installation retries.

## [2026.10.20.3]

### Reliability
- One coordinated Windows startup command starts the learner only after credentials are ready. Startup detection checks the actual install/interpreter paths; enabling creates a missing Run key and retires the old independent learner command.
- Workflow/field discovery retries automatically with bounded, interruptible backoff instead of leaving an inactive tray process after a transient outage. Failed field discovery no longer persists empty defaults.
- Learner status/report surfaces discovery and polling failures immediately, then clears the warning after a completed learning poll.
- Malformed, repeated and incomplete Jira pages retain valid records but cannot advance a full-poll checkpoint. Repeated changelog pages terminate safely, and explicit historical sampling caps are distinguished from transport failures.
- Interrupted historical reads retain learning progress and retry automatically without replaying already learned transitions.
- Retry-After supports HTTP dates and fractional seconds; cancellation prevents new requests after shutdown.

### Compatibility
- No site-specific routes, tenant IDs, accuracy thresholds or model weights changed. Existing models, user configuration, private histories and legacy ZIP updater compatibility are preserved.

## [2026.10.20.2]

### Added
- One self-contained Windows Setup EXE for fresh installs, repairs and upgrades; includes a private Python/Tk runtime and locked dependencies (no Python installation or administrator account required).
- Standard Start menu shortcuts and one uninstaller in Windows Installed apps. Uninstall removes installed program files and owned startup entries, retaining credentials and learner data for reinstallation.
- Optional verified migration from old ZIP/clone folders, with automatic discovery from Windows startup entries. Originals and their historical backups are never deleted; existing personal datasets are never merged or overwritten.
- First-run launch ordering starts the learner only after the overlay has collected the fresh user's credentials, avoiding a missing-configuration error during setup.
- Native installations use the same verified installer for in-app upgrades, including runtime updates. Older ZIP installations retain their code-only updater.
- Windows installer lifecycle regression tests and automated fresh-install, upgrade, uninstall and reinstall smoke tests.

### Safety
- Per-user installation only, graceful shutdown without force-killing learners, Git checkout/junction protection, and no service-desk-specific defaults.
- The executable is currently unsigned; checksums verify downloads but are not a publisher signature.

### Project organisation
- Grouped shared application modules under `app/`, separated installer, tools, tests and documentation, and documented stable compatibility entry points/data paths.
- Added one repeatable verification command and narrowly scoped generated-cache cleanup; personal models, history and backups are never classified as dead files.
- Source layout and published flat ZIP compatibility are handled centrally, keeping already-released updater clients working.

## [2026.10.20.1]

### Added
- Public, versioned application releases from p3n1cillin/Jira-Overlay with a clean code-only ZIP and SHA-256 checksums.
- Background update notices, a manual check in Settings/tray and a confirmed update-and-restart flow for ZIP installations.
- Verified staging, graceful learner shutdown, code backups, automatic rollback on copy failure and interrupted-update recovery.
- A one-time migration helper (`update.bat`) for older installations, plus rollback support.

### Changed
- Overlay and learner now share one release version. Git checkouts receive notices but are never overwritten by the updater.
- This first bundled release also includes the September/October learner, integrity, reporting and review improvements below.

## [2026.10.20]

### Added
- Bounded, data-learned route-balance ranking candidates, neutral without sufficient evidence and subject to chronological validation.
- Gradual drift diagnostics comparing a recent week with the preceding disjoint three weeks, by route, request type and confident band.
- Prioritised, diverse mistake-review samples, private Markdown worksheets and explicit local human verdicts.
- Regression tests for route-name invariance, pre-learning feedback, accuracy safeguards, drift boundaries and human-review provenance.

### Changed
- Candidate selection scores the recent training tail rather than letting old successes dominate.
- Gate adoption also protects overall and confident accuracy from material regression.

## [2026.10.07]

### Fixed
- Nightly model refits retain mistake weighting and match chronological replay.
- Time-sensitive learner fixtures use relative dates rather than expiring.
- Historical suggestions with unrecorded review flags are not counted as confident.

### Added
- Rolling 7/30-day route performance and evidence-based coverage diagnostics.
- Automated local mistake analysis, kept separate from human annotations and labels.
- Refit-equivalence, coverage, and arbitrary service-desk naming regression tests.

### Changed
- Request-type reporting uses observed portal names rather than a site-specific maintenance bucket.
- Mistake analysis supports every outcome; offline handoff roles use discovered configuration or explicit record evidence, not English status-name prefixes.

## [2026.09.07]

### Fixed
- Route-table counters no longer overwrite the overall status accuracy.
- A missing individual ticket no longer leaves a permanent project-outage
  warning; successful searches clear prior access warnings.
- Interrupted routing searches retain their checkpoint and scans paginate
  beyond 500 tickets. The checkpoint uses scan start time.
- Cumulative route metrics survive log rotation and restart, including
  equal-size replacement files and interrupted replacement.

### Added
- Intake feature snapshots, mistake review with local annotations, separate
  routine-maintenance metrics, and sample-size-aware confidence guards.
- Route-threshold experiments with a separate final evaluation window.
- Last-successful-poll status, stale-heartbeat detection in the overlay,
  daily verified recovery archives, and recovery instructions.
- Windows CI and cross-component integrity regression coverage.

### Changed
- Extracted Jira transport, evaluation, reporting helpers, and backup storage
  into modules. Offline and live tuning now share the same acceptance gate.
- Tuning records why a challenger was accepted or rejected and the comparison
  scores. Offline evaluation defaults to current live history.

## [2026.08.26]

### Added
- Launching the overlay a second time no longer exits silently — it signals
  the running instance, which shows itself (a named Windows event handed to
  the main thread through the existing queue).
- Notifications say where a ticket landed: every alert names its queue —
  a summary-less alert becomes "New ticket in Escalations", and a summary
  carries an extra `In <queue>` line. The hover popup groups tickets under
  per-queue headings (when more than one alert queue is configured) and
  lists a ticket matching several alert queues only once.
- `triage_eval.py build` guards every per-issue pass like the learner's own
  backfill — one malformed ticket no longer aborts the whole dataset build —
  writes the dataset atomically, and cuts off on the Jira account's timezone.
- Learning windows and cutoffs in the triage learner are now built in the
  Jira account's own profile timezone (read once from `/myself`), not the
  workstation's — a machine/Jira timezone mismatch or DST difference no
  longer silently shifts every learning window. `tzdata` (the IANA database,
  absent on Windows) is installed alongside the other dependencies.
- The overlay's error log rotates at 5 MB, and the learner's activity log at
  20 MB, so neither grows unbounded.

### Changed
- Alert-queue issue pulls run four-wide instead of queue-after-queue, so a
  desk watching several queues fits comfortably inside the 5-second live
  poll. Each pull slot keeps its own connection pool for the life of the
  app — a shared `requests.Session` across threads races its cookie jar,
  and per-call sessions would re-handshake TLS every poll.
- The first-run alert-queue picker offers checkboxes for several queues
  instead of forcing a single choice — adding the second alert queue no
  longer requires a trip into Settings.
- The team report counts everyone four-wide instead of one HTTP round-trip
  per person — a ten-person desk's ranking lands in about a quarter of the
  time. Each worker keeps its own connection pool: a shared
  `requests.Session` across threads races its cookie jar.
- Error back-off carries ±15% jitter, so a fleet of overlays recovering
  from a shared outage doesn't retry in lockstep and knock the server back
  over.
- The team report reads its "Count by" setting on the main thread before the
  background count starts; reading a Tk variable on a worker thread could
  crash or deadlock the count.
- Config saves are serialised across threads — a fetch-thread save could
  previously interleave with a main-thread save and lose keys.
- Slow-loop routing searches fetch up to 500 issues per cycle instead of 50:
  after the machine was asleep for days, transitions past the first page were
  silently lost for good. Intake predictions likewise cover 500 tickets, and
  the People picker paginates past the first 200 assignable users.
- Fallback issue counting (older Jira without approximate-count) follows
  pagination instead of capping every figure at "200+".
- Opening the People picker no longer blocks the UI on the Jira lookup; the
  list fills in when it returns, keeping whatever was already ticked.
- Both apps close their HTTP sessions on shutdown.

### Fixed
- One malformed record in the learner's activity log tail could kill every
  future report permanently (the log is append-only, so the bad line never
  aged out).
- A fragile single-instance mutex check in the learner could read a stale
  last-error and let two instances run.
- An unwritable learner log file crashed error paths instead of being
  tolerated like the overlay's.
- `suggestionsFile` in the config is now treated as a bare filename — a
  hand-edited path traversal value can no longer point the overlay at
  arbitrary files to display as suggestions.

## [2026.08.24]

### Added
- Route-level recall, precision, confident precision, and macro-F1 reporting.
- A specialist handoff classifier that is deployed only when chronological
  validation proves it improves on the incumbent model.
- Automatic human-review guards for dormant routes and routes whose recent
  confident precision is below 95%.

### Changed
- Nightly tuning now validates across three recent windows, uses a separate
  champion/challenger gate, and keeps the newest window untouched for the
  final report.
- Tuning ranks candidates by macro F1 and precision as well as recall, so a
  rare route cannot improve its headline score by creating false positives.
- Safety policy changes are applied immediately to suggestions already shown
  in the overlay without rewriting their original scoring record.

### Fixed
- Status, suggestion, and report writes now tolerate transient Windows file
  locks without leaving partial JSON.
- Legacy IPS outcome wording is normalised in confusion reporting.
- Schema migration can save state safely before the learner is constructed.

## [2026.08.21]

### Fixed
- Three more places where one bad ticket among many could silently stall
  progress for everything after it, in `predict_intake` (the fast, ~12s
  loop), `resolve_and_learn`, and `ensure_workflow_known`'s one-time
  startup scan — the same class of bug fixed for `backfill()` in
  2026.08.19, now closed everywhere a per-issue loop had no guard around
  it. `predict_intake` in particular sees customer-submitted requests
  directly, not just hand-edited config.
- JQL injection in `triage_eval.py`'s own query building — a copy of the
  same query shape used in `triage_learner.pyw`, minus the escaping.
- The offline evaluator's fallback Python installer now runs only after
  its Authenticode signature checks out; `setup.bat` now launches
  PowerShell by fully-qualified path instead of trusting `PATH`, closing
  the last easy instance of the PATH-hijacking class fixed elsewhere in
  2026.08.19 (`launch.bat`'s `pythonw` call is the one place this can't
  be done safely — Python's own install location varies too much to pin).
- A Settings-panel hover state that was configured but invisible:
  every checkbox and radio button set its "active" colour to the same
  colour as its resting state.
- Two icons (a key, a lightbulb) that couldn't take the colour their own
  label was built around, being fixed-colour emoji rather than glyphs
  drawn in the app's own font.

## [2026.08.19]

### Added
- The learner explains its confident suggestions: the words in a ticket
  that most favoured the winning outcome, and who raised it when their
  own history backs it up.
- Nightly self-tune drift detection, calibrated against real per-class
  sample sizes so it doesn't fire on small-bucket noise.
- Model provenance, a health/refusal banner, and a machine-readable
  `triage_status.json` in the learner's report.
- A **Triage learner** section in Settings — health, provenance, drift —
  so a problem there is visible without opening a report file.
- A version identifier for both apps (`APP_VERSION`), shown in Settings
  and the report.
- `LICENSE`, `SECURITY.md`, `pyproject.toml` (ruff config), and a real
  `requirements.txt`.

### Changed
- The API token is no longer stored as plain text — encrypted at rest
  with Windows DPAPI, tied to the Windows login that saved it.
- A UI consistency pass: rounded corners, colours, and window titles
  brought in line across every window, not just the main one; a
  systematic 4px misalignment between section headings and their own
  content, present throughout Settings, fixed at the source.

### Fixed
- Several places where Jira data with an explicit `null` (present, not
  missing) instead of an omitted field reached a loop or a `len()` call
  unguarded — including one that could have stopped the learner from
  starting at all on any restart, from a single malformed history entry
  among hundreds.
- JQL injection: an unvalidated project key or an unescaped status name
  reaching a query, closed with an identifier allowlist and consistent
  literal-quoting.
- PATH-based binary hijacking: Notepad and PowerShell are now launched by
  fully-qualified `System32` path, not a bare name.
- A TOCTOU hole in both apps' atomic file writes — a predictable temp
  name that could be pre-planted and written through rather than replaced.
- The test suite no longer launches a real Notepad window (it mocks the
  process call instead), and no longer force-kills every `notepad.exe` on
  the machine as cleanup.

## [2026.08.18]

First dated version. Baseline for everything above.
