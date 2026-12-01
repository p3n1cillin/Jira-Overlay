# Security Policy

## Security-hardened release and deployment hold

Version 2026.11.24 is the security-hardened release. It removes scheduled
task launching, background executable updates and temporary PowerShell installer
helpers. Fresh installs default to no Windows startup and no initial launch.
Existing incident holds must remain in place until explicit approval to resume.

Signing is optional by explicit project-owner decision. To enable signing, configure
`JIRA_SIGNING_THUMBPRINT`, an absolute `JIRA_SIGNTOOL` path, and an approved HTTPS
`JIRA_TIMESTAMP_URL` in the build environment. The certificate/private key must
be provisioned through the organisation's approved signing service or certificate
store; the project never creates a trusted identity or installs certificates.
When configured, the release workflow verifies both signatures. Unsigned builds
remain unsigned and subject to normal endpoint/application-control policy.

Do not assume an endpoint alert is benign from the application's intended use.
Investigate its full evidence, preserve artifacts and obtain the security owner's
classification. No blanket Defender exclusions, alert suppression, policy
overrides or zero-alert promises are part of this project. A valid signature on
the Python interpreter is not a signature on application scripts or behaviour.

## Supported versions

This project supports the latest stable release and current `main`; it does
not maintain older release branches. Install stable updates from the public
release channel, or pull current `main` if using a Git checkout.

Updates trust HTTPS and the publisher account at
`https://github.com/p3n1cillin/Jira-Overlay`. GitHub's SHA-256 asset digest and
the package manifest protect integrity, not against a compromised publisher
account. Packages contain code only. The updater does not send Jira credentials
or ticket data, and never replaces personal configuration or learner files.
The GitHub check stays notify-only: nothing downloaded from GitHub is executed.

## Signed automatic updates from an IT share (native build, opt-in)

The native build can install updates by itself, but only from a folder or file
share that the organisation's IT runs, and only when **both** are true:

- an update source is configured: `updateSource` in `jira_config.json`, or the
  install-time preset `/UPDATESOURCE="\\server\share\folder"` (stored in
  `update_source.txt`; an empty `updateSource` overrides it and turns it off);
- the installed build trusts an Ed25519 public key: `build_installer_rust.py
  --update-key` compiles the key(s) into `JiraOverlay.exe` (a copy of
  `update-signing.pub` is installed beside it for reference).

Without either, behaviour is unchanged (GitHub notify-only). Nothing is
hard-coded: the source, the keys and the schedule come from the deployment.
How IT publishes and presets the source is in
[docs/INSTALLATION.md](docs/INSTALLATION.md#automatic-updates-from-an-it-share-optional).

### Threat model

The share is **not** trusted: assume anyone who can write to it may replace
any file. The trust anchor is the key compiled into the executable, which only
an installer build (or a signed update) can change. Automatic updates act only
for the folder the running executable is installed in: never for `--root`, and
never for a copy of the executable placed beside a different key file. Each release is
`latest.json` (product, version, installer name, size, SHA-256, published
time), `latest.json.sig` (an Ed25519 signature over the manifest's exact bytes)
and `JiraOverlay-<version>-Setup.exe`.

| Attack | Defence |
| --- | --- |
| Replace or modify the installer | Size and SHA-256 come from the signed manifest; a mismatch is never staged (`JIRA-U311`). The staged copy is hashed again immediately before setup starts, under a handle that denies writes, renames and deletes (`JIRA-U320`). |
| Forge or edit the manifest, or remove the signature | Strict Ed25519 verification (`verify_strict`) over the exact bytes, before the JSON is even parsed (`JIRA-U303`). |
| Replay an older signed release (downgrade) | Only a version strictly newer than the running build is accepted; setup also refuses downgrades. |
| Withhold updates (freeze) or delete files | Signing cannot prevent this; it only delays updates. Deleting `latest.json` from a reachable share withdraws the release: PCs discard a staged copy instead of installing it. Watch `app_update_status.json`. |
| Path or name tricks | The installer must be the bare name `JiraOverlay-<version>-Setup.exe` for the signed version; the source must be an absolute UNC or drive path; staging folders refuse links/junctions. |
| Resource exhaustion or a release that keeps failing | Manifest ≤ 16 KB, signature ≤ 1 KB, key file ≤ 4 KB, installer ≤ 150 MB. A failed version backs off for 6 hours and is not retried automatically after 3 failed installs; a start-up install whose setup never appears is abandoned after 30 s and the apps start normally. |
| Stolen signing key | Anyone holding it and able to write to the share can run code on every client. Hence the key custody and ACL rules below. |
| Local attacker who can write the installation folder | Out of scope: they could replace `JiraOverlay.exe` directly. Setup installs only inside `%LOCALAPPDATA%`, which other accounts cannot read or change. The staged installer must be a plain file (links are refused). The security hold file still blocks staging and installing. |

### Defender-relevant behaviour

The earlier Python auto-updater was flagged by Defender for a PowerShell
monitor with an execution-policy override, scheduled-task registration and a
silent installer launched from a script chain. The share updater avoids all of
these:

- no PowerShell, script host, scheduled task, service, execution-policy change,
  remote-memory API or forced termination;
- the installer is copied into the app-owned `<install>\.app-updates\staged\`
  folder, never `%TEMP%`, and only after its signature and hash verify;
- `JiraOverlay.exe` starts it directly as an ordinary child process with fixed
  arguments (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOMIGRATE /RELAUNCH
  /DIR=... /LOG=...`); setup's log stays in `.app-updates`;
- setup closes the apps through the existing per-installation stop event and
  waits for them to save; `/RELAUNCH` starts `JiraOverlay.exe --resume` as the
  same user only after a successful install and never under the security hold;
- updates install when the user has been idle for 10 minutes, or at the next
  start-up before the apps open, or when the user chooses to install now.

Inno Setup itself still unpacks its setup engine and the lifecycle helper into
a temporary folder, exactly as a manual install does. This removes the
behaviours behind the earlier alert; it is not a promise of zero alerts.
Authenticode-signing the installer (see above) is still recommended so endpoint
policy can identify the publisher. Never add folder exclusions for it.

### Share permissions

- **Users:** Read (and list) on the release folder only. Clients never write to it.
- **IT release managers:** Modify. Nobody else gets write, including through
  inherited "Everyone/Authenticated Users: Change" permissions on a parent share.
- Audit writes to the folder if your file server supports it.

Signatures keep a widely writable share from distributing tampered code, but
write access still lets anyone delete or withhold releases.

### Signing-key custody and rotation

- Create the key pair with `jo-release keygen` on the release manager's PC. The
  private key (`%USERPROFILE%\.jira-overlay-signing\update-signing.key`) is
  created with a DACL that allows only the current user; keygen never
  overwrites a key.
- Back the private key up offline straight away, e.g. as an attachment in the
  IT KeePass vault. Without it, clients can only be moved to a new key by a
  manual reinstall.
- Never copy the private key to the share, the repository, a build agent's
  workspace or an installer. `build_installer_rust.py` refuses a private key.
- **Rotation:** create the new key; build a release whose `update-signing.pub`
  lists the old and the new key (one per line) and publish it signed with the
  old key; once every client runs it, sign with the new key; later builds can
  drop the old key.
- **Suspected compromise:** stop publishing, place the security hold where
  needed, build with only a new key and redeploy it manually (an attacker
  holding the old key could otherwise race a signed rotation).

## Reporting a vulnerability

Please **don't** open a public issue for a security problem — that gives
anyone running an older copy a working exploit before a fix exists.

Instead, use GitHub's private reporting:
**Security → Advisories → Report a vulnerability** on this repository.
If that's not available to you for any reason, open an issue asking for a
private contact channel rather than describing the problem itself.

Please include:
- What the issue is and why it's exploitable
- Steps to reproduce it, or a proof of concept
- What you think the impact is (what an attacker gains, and what they'd
  need already — local access, a tampered config, a MITM position — to
  get there)

There's no funded team behind this project, so response times are
best-effort, not contractual. A genuine report will still get a real look
and a fix, not silence.

## What's already been hardened

The [Security section of the README](README.md#security) documents what's
already been checked and closed: credential encryption at rest, JQL
injection, PATH-based binary hijacking, and a TOCTOU hole in how config
and state files are written. That list is the actual result of a real
review, not a claim — if you find something it missed, that's exactly what
this policy is for.
