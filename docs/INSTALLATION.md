# Install, update and uninstall

## One installer for every user

Download **JiraOverlay-<version>-Setup.exe** from
[the latest release](https://github.com/p3n1cillin/Jira-Overlay/releases/latest).
Double-click it. The same EXE installs a new user, repairs missing program files,
or upgrades an existing installation. No ZIP extraction, Python installation,
pip command or administrator account is needed. Supports Windows 10/11 x64
(including x64-compatible systems).

The program installs for the current Windows user under
`%LOCALAPPDATA%\Programs\JiraOverlay`, with its own isolated `runtime/`, a Start
menu shortcut and a single Windows Installed apps entry. A fresh user supplies
their own Jira domain, account/token and service desk at first launch. The
installer contains no credentials, tenant IDs, queue names or trained models.

Fresh installs use the selected desk to fill available defaults for alerts, the
tray badge, closed queues, SLA and weekends. Settings shows these choices and
offers **Set up for my desk** to fill the form again for review before you save.
Upgrades keep your existing desk settings.

The EXE is currently **unsigned**: Windows may show an unknown-publisher or
SmartScreen warning. Obtain it only from the repository release page; the release
includes SHA-256 checksums. There is no claim that a checksum is code signing.

## Older GitHub ZIP or clone

Setup is one click: it has no pages to fill in. To bring settings over from an old
ZIP or clone folder (the one containing `jira_overlay.pyw`, `triage_learner.pyw`
and your personal configuration), run setup with `/LEGACYDIR="<that folder>"`. The installer copies verified configuration, models,
history, reviews and reports but never imports old executable code. It will not
merge or replace a different dataset already at the destination.

Use the **same Windows account**: encrypted Jira credentials are protected by
Windows DPAPI and should not be copied between users. Original folders and their
historical `triage_backups/` stay untouched for recovery. Do not delete the old
folder until you have checked the new installation.

Setup installs over a running Jira Overlay. It asks the running app to save and
quit, waits up to a minute, then closes whatever of that installation is still
running (`JiraOverlay.exe` there, or Python running its scripts), and starts the
new version when it has finished. Unsaved learning from the last few minutes can
be lost if the app had to be closed. A copy running from another folder is never
closed: quit it from its tray icon, then **Retry**.

Setup logs are created automatically in `%TEMP%` as `Setup Log ... .txt`.
If setup closes unexpectedly, share the newest log with the maintainer (review
it for local paths first). An explicit `/LOG="path"` can select the log location.
If security software blocks the installer helper, setup stops before changing
anything. Do not disable security controls to get around it.

Preparation shows a progress bar for app shutdown, checks and verified migration;
file installation then uses the normal setup progress bar. Startup registration
and launch are automatic, respecting the user's existing startup preference.

| Failure code | Reason and next step |
| --- | --- |
| `JIRA-I101` | Unsafe/invalid destination, newer installed build, or wrong old folder. Follow the specific path message. |
| `JIRA-I110` | Windows could not verify or signal running apps. Quit both tray icons and retry. |
| `JIRA-I111` | A running copy could not be closed. Quit it from its tray icon, then retry. |
| `JIRA-I112` | Jira Overlay is still running from another folder. Quit it from its tray icon, then retry. |
| `JIRA-I113` | Legacy quit bridge failed or was blocked. Quit both tray icons, then retry. |
| `JIRA-I120` | Personal-data migration failed or would merge learners. Original data is retained; follow the specific copy/destination reason. |
| `JIRA-I130` | Windows startup registration/cleanup failed. Check the log and rerun setup to repair. |
| `JIRA-I140` | `/UPDATESOURCE` was not a UNC (`\\server\share\folder`) or drive (`X:\folder`) path, or `update_source.txt` could not be written. |
| `JIRA-I900` | The installer helper could not run or complete. The log includes its Windows/helper status. |

These diagnostic codes are displayed in the message and log; the setup process
still uses standard Inno exit statuses for deployment tools. Code `JIRA-I100`
is reserved for an unexpected failure before a lifecycle phase starts.

Git checkouts are never overwritten. A checkout can be a read-only migration
source, or developers can continue using Git and `setup.bat` instead.

## Learner report and shared learning

Open **Learner report** from the tray menu or Settings to see accuracy by route,
drift, model provenance and recent activity. The learner also keeps a local
Markdown report.

To pool labelled examples with teammates on the same Jira project, give each
learner the same full folder path under **Settings → Shared learning**. Use a
folder everyone on the team can read and write, with access limited to that team.
Examples contain ticket summaries, descriptions and reporter names. Each learner
writes its own file and checks for new examples every 15 minutes. The report
shows when the learner last synced, how many decisions it sent and received,
how many teammate files it skipped, and whether its upload failed. Clearing
the folder stops future sharing.

## Updates

Organisations can let the native build install signed updates from their own
share: see [Automatic updates from an IT share](#automatic-updates-from-an-it-share-optional).
Otherwise run the newest Setup EXE again: it reuses the installed folder, preserves personal
files, repairs managed files and updates the private runtime. Settings offers
**Check for updates** and **Update and restart** too. Native installations
download the complete installer, verify GitHub's SHA-256 digest, and run the same
upgrade flow. From **2026.10.20.5**, downloading, verification, saving/closing,
installation and relaunch happen automatically by default, without a confirmation
prompt. Setup still displays progress, never forces a running learner to exit and
never reboots Windows automatically. The installer supervisor runs outside the
private runtime to avoid locking the files being upgraded. On a failed install,
it attempts to relaunch the retained/rolled-back app and reports the reason.

Checks send no Jira credentials or ticket data. Startup preference is preserved.
Disable **Install updates automatically and restart** in Settings for notices
only; disabling **Check for application updates** also disables automatic
installation. Manual **Update and restart** remains available and asks for
confirmation. The same failed/interrupted version is not retried automatically
for six hours, including across app restarts. New releases and manual retry are
not blocked by that cooldown. A newer installed version is not downgraded, and
Git/source checkouts are never overwritten automatically.

Older builds need one last installer run (or a confirmed in-app update) to obtain
2026.10.20.5; subsequent releases can then install automatically. Local
`app_update_status.json` records only update version, phase, time, error and log
path—not Jira credentials or ticket data. Installer/monitor logs are kept in the
verified staging folder in Windows TEMP; failed updates show the diagnostic code
and log location. `JIRA-U100/U101` indicate download/preflight failure;
`U200` supervisor/policy failure; `U201` a changed installer checksum; `U202` the
installer exit status (with its `JIRA-Ixxx` reason where available); `U203` a
version verification failure; `U204` relaunch failure; `U205` a required Windows
restart. Do not disable corporate security controls to bypass a policy error.

Legacy source ZIP users can still use their transactional code-only updater and
`update.bat --rollback`. Native users should rerun the current installer to
repair the installation; do not apply a code-only rollback to its private runtime.

## Automatic updates from an IT share (optional)

The native build can update itself from a folder or file share your IT team
controls. It is off unless the installed build carries a trusted update key
**and** an update source is configured; otherwise the app only announces new
GitHub releases, as described below. Every release on the share is signed;
the app installs nothing whose signature, version or SHA-256 does not verify.
The threat model and key-custody rules are in [SECURITY.md](../SECURITY.md).

### One-time setup (IT)

1. Build the release tool (it is never shipped) and create the signing key on
   the release manager's PC:

   ```powershell
   cd rust; cargo build --release --locked -p jo-release
   .\target\release\jo-release.exe keygen
   ```

   This writes `%USERPROFILE%\.jira-overlay-signing\update-signing.key`
   (private, readable only by you) and `update-signing.pub`. Back the private
   key up offline now (for example in the IT KeePass vault).
2. Build installers that trust the key (or set `JIRA_UPDATE_PUBKEY` to the file):

   ```powershell
   python installer/build_installer_rust.py --compiler <ISCC.exe> --update-key "$env:USERPROFILE\.jira-overlay-signing\update-signing.pub"
   ```

3. Create the release folder on the share: users **Read**, IT release
   managers **Modify**, nobody else write.
4. Install (or upgrade) each user with the source preset, under the user's
   account. A drive letter works if every user has it mapped; a UNC path does
   not depend on mappings:

   ```powershell
   .\JiraOverlay-<version>-Setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOMIGRATE /NOLAUNCH /UPDATESOURCE="\\server\share\Jira Overlay"
   ```

   The preset is kept in `update_source.txt` in the installation folder and
   survives updates (an install without `/UPDATESOURCE` leaves it unchanged).
   `updateSource` in `jira_config.json` overrides it; an empty `"updateSource": ""`
   turns automatic installation off for that user.

   Without `/UPDATESOURCE`, a setup started from the published folder itself
   (one holding `latest.json` and `latest.json.sig`, for example a user
   double-clicking the installer on the share) presets that folder, unless a
   preset already exists. Nothing about the share is built into the app.

### Publishing a release

Build the installer with `--update-key` as above, then:

```powershell
jo-release publish --installer dist\native\JiraOverlay-<version>-Setup.exe --key "$env:USERPROFILE\.jira-overlay-signing\update-signing.key" --to "\\server\share\Jira Overlay"
jo-release verify --from "\\server\share\Jira Overlay" --pub "$env:USERPROFILE\.jira-overlay-signing\update-signing.pub"
```

`publish` copies the installer, writes `latest.json.sig` and then
`latest.json` atomically and reads the result back with the public key. It
refuses to publish a version older than the one on the share or to change the
bytes of a published version.

Then it removes older installers so the share doesn't fill up. It keeps the
newest three, the published one included, for a manual rollback; `--keep N`
changes that. PCs only ever download the installer `latest.json` names, and
every version stays on GitHub. Only plain files named
`JiraOverlay-<older version>-Setup.exe` are removed, and only after the
manifest verifies. `latest.json`, its signature, subfolders (such as a shared
learning folder) and any other files are never touched. To tidy an existing
share without publishing:

```powershell
jo-release prune --from "\\server\share\Jira Overlay" --pub "$env:USERPROFILE\.jira-overlay-signing\update-signing.pub"
```

To withdraw a release, publish a newer fixed one; clients that have not
installed a withdrawn release yet discard it once the share no longer offers it.

### What each PC does

- Checks the share 20 seconds after the overlay starts and then every 3 hours
  (`updateCheckHours` in `jira_config.json`, 0.25 to 168). An unreachable share
  (VPN down, laptop at home) is retried at the next check.
- Copies a newer, signed release into `<install>\.app-updates\staged\` and
  verifies its size and SHA-256. Only the newest staged installer is kept.
- Installs it silently once the user has been idle for 10 minutes and no alert
  is showing, or at the next start of Jira Overlay before the apps open. Setup
  asks the apps to save and close, installs, and starts them again. Personal
  data, credentials, the startup preference and the preset are kept.
- Settings shows the folder in use and the last outcome, with *Check for
  updates* and *Install now*. While a folder is configured, GitHub release
  notices are not shown, so users are only offered what IT has published.
- `JiraOverlay.exe --update-now` checks and installs immediately, ignoring the
  idle rule and the failure back-off; exit code 0 means setup started or the
  PC is already up to date.
- Nothing is staged or installed while the `.jira-overlay-security-hold` file
  exists. Git checkouts and portable folders are never updated.

`app_update_status.json` records the phase (`staged`, `applying`, `installed`,
`failed`), version, time and code. Setup's log is
`<install>\.app-updates\install-<version>.log`. After a failure the PC waits
six hours before trying that version again automatically; a newer release
published meanwhile installs straight away. If a silent update fails after the
apps were closed, setup starts the version that is still installed.

| Code | Meaning |
| --- | --- |
| `JIRA-U300` | The share or its `latest.json` is unreachable. Not an error; retried at the next check. |
| `JIRA-U301` | The update source or `update-signing.pub` is missing or invalid. |
| `JIRA-U302` | `latest.json` is malformed, for another product, or names an unexpected installer. |
| `JIRA-U303` | `latest.json` is unsigned or not signed by a trusted key. |
| `JIRA-U310` | Copying the installer into the staging folder failed. |
| `JIRA-U311` | The installer on the share does not match the signed size/SHA-256. Treat as tampering until explained. |
| `JIRA-U320` | The staged installer changed before setup started; it was discarded. |
| `JIRA-U321` | Windows (or application control) refused to start the staged installer. |
| `JIRA-U322` | Setup ran but the version did not change; see the setup log. |
| `JIRA-U330` | Refused by policy: security hold, setup already running, or not newer. |

## User-session recovery

From 2026.11.24, Jira Overlay no longer uses scheduled recovery tasks. Windows Start launches an ordinary guardian process, which recovers unexpectedly exited companions using bounded backoff and local diagnostics. No task, service or script host is created. Recovery lasts only while that user-launched supervisor remains alive; it is not independent of logout or the parent process. Deliberate Quit stays closed. A new manual Start launch deliberately resumes both companions.

New installs leave Windows startup off; turn it on in Settings. Upgrades keep the existing choice. Enabling startup creates an ordinary Run entry; that persistence remains visible to Defender. No zero-alert guarantee is made. Saving an unchanged startup preference does not rewrite it. A prior owned recovery task is removed only by the native installer's migration logic after validating its executable, script and working directory. Its definition is retained locally for review. No unrelated task is changed.

Background update checks notify only, including when old configuration opted into automatic installation. The app does not execute downloads. Use Settings to open the configured release page, then run the installer: it closes Jira Overlay, installs the update and starts it again. The native helper is compiled at build time and provides path validation, progress, graceful shutdown, migration and data retention without PowerShell scripts or policy overrides. Setup closes a running copy of the installation it updates, as described above.

A `.jira-overlay-security-hold` file in the installation directory prevents launch and survives repair/update. Do not remove an incident hold or restart the app until explicitly approved. `.app-lifecycle/` retains private start/exit reasons, PIDs, exit codes and fault/stderr logs. Opening the diagnostic folder does not upload it; review logs before sharing them.

Signing is optional by project-owner decision. Unsigned binaries remain subject to normal endpoint/application-control policy. The current security-review build is not deployed. Existing endpoint alerts require investigation/classification by the security owner; software changes do not retrospectively clear them. Never add blanket Python/folder exclusions, suppress EDR or bypass script policy as remediation.

## One uninstaller

Repairs and upgrades automatically use the registered destination and its existing
learner. They do not require a previous-folder selection or merge datasets. New
users also need no folder selection. **Import settings from a separate old ZIP**
is an optional, unchecked setup task for empty destinations. If personal data is
already present, it is retained and separate ZIP import is skipped. Do not delete
model/configuration files to get around a legacy `JIRA-I120` refusal. Old published
installers cannot be changed in place; cancel them and use a reviewed repair build.

Open **Windows Settings > Apps > Installed apps > Jira Overlay > Uninstall**, or
use **Start > Jira Overlay > Uninstall Jira Overlay**. Both run the same generated
uninstaller (`unins000.exe`). It safely stops the companions, removes installed
files/shortcuts and only startup entries pointing at its own folder. It does not
remove another Python installation, another user's files or an old ZIP folder.

**Credentials/settings and learner data are retained by default.** Reinstalling
into the same folder picks them up again. For a permanent personal-data removal,
first uninstall, inspect/back up the retained application folder, then delete
only that folder yourself. This intentionally requires a separate user decision.

## Managed deployment

Interactive installation is recommended for migration. For IT deployment under
the target user's account:

```powershell
.\JiraOverlay-2026.10.22-Setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOMIGRATE /NOLAUNCH
```

Optional flags: `/NOSTARTUP`, `/NOSHORTCUTS`, `/DIR="dedicated application path"`,
`/LEGACYDIR="old application folder"` (omit `/NOMIGRATE` to import it),
`/LOG="installer log path"`, and for the native build
`/UPDATESOURCE="\\server\share\folder"` (see
[Automatic updates from an IT share](#automatic-updates-from-an-it-share-optional))
and `/RELAUNCH` (start the apps after a successful install; ignored with
`/NOLAUNCH` or under the security hold). Avoid system-account deployment: this application
and its credentials are per-user. Silent uninstall uses the installed
`unins000.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART`.

Windows startup uses one overlay command; it starts the learner after credentials
are available. Enabling startup retires the old independently launched learner
command. A stale command for another folder/interpreter is not shown as enabled.
Offline workflow discovery retries automatically (up to five minutes between
attempts), and historical transport failures retain a resumable checkpoint.
Runtime problems are shown through the existing learner health display and report.
