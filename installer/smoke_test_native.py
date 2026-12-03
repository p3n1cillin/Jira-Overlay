"""End-to-end smoke test of the native (Rust) installer. The full test is for
CI runners only; a PC in use has its own, safe mode (below).

    python installer/smoke_test_native.py <native Setup.exe> <published Python Setup.exe>
        [--update-to <newer native Setup.exe> --release-tool <jo-release.exe> --signing-key <update-signing.key>]

1. Installs the published Python build with Windows startup enabled and
   seeds fake personal data.
2. Upgrades it in place with the native installer: personal data must be
   byte-identical, the private Python runtime and scripts retired, the
   version marker present, startup preserved and pointed at JiraOverlay.exe,
   and still exactly one uninstall entry.
3. Launches the native build: the security hold keeps it closed; without the
   hold the launcher starts the guardian, which starts the overlay and the
   learner; setup's stop event then closes everything without force.
   Setup's /RELAUNCH starts the apps again after a successful install, but
   not under the security hold.
4. With --update-to (both native builds made with --update-key for the test
   key): /UPDATESOURCE presets a temporary "share"; a tampered installer, an
   unsigned manifest and one signed by an untrusted key are each rejected
   with nothing installed; then `JiraOverlay.exe --update-now` updates the
   running older build to the newer one silently, keeping personal data, the
   startup preference and the preset, and relaunches it.
5. Uninstalls (program files go, personal data and no Run value remain), then
   checks a fresh native install leaves startup off.

The full test refuses to run where Jira Overlay is already installed: it
uninstalls the app and takes over its registration.

    python installer/smoke_test_native.py --upgrade-installed <newer Setup.exe>
        --update-key <its update-signing.pub> [--older <older Setup.exe>]

tests installing over the copy this PC really uses, and leaves it upgraded:
the newer build over it, the same build again (a repair) and, with --older,
that an older build is refused. It never uninstalls or force-closes
anything. The apps are asked to save and close, their data is backed up
(inside %LOCALAPPDATA%) and must be identical after every install, and the
startup choice, update folder, update key and uninstall entry must be kept.
The apps are always started again if they were running. The backup is
deleted only when everything passed.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import winreg

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT))
from source_layout import activate  # noqa: E402

activate(PROJECT)
import app_updates as updates  # noqa: E402

APP_ID = "{70CD5DF5-2577-42CC-AD73-24419C907568}_is1"
UNINSTALL = r"Software\Microsoft\Windows\CurrentVersion\Uninstall"
RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
ROOT = Path(os.environ["LOCALAPPDATA"]) / "Programs" / "JiraOverlay"
PERSONAL = {
    "jira_config.json": json.dumps({"domain": "example.invalid", "email": "smoke@example.invalid",
                                    "token": "FAKE-smoke-token", "projectKey": "SD", "serviceDeskId": 1,
                                    "serviceDeskName": "Smoke Desk", "triageStatuses": ["With DEV"]}).encode(),
    "triage_state.json": b'{"model": {}, "seenTransitions": []}',
    "triage_history.jsonl": b'{"key": "SD-1", "dest": "With DEV", "summary": "fake"}\n',
    "TRIAGE_REPORT.md": b"# fake report\n",
}


def check(name, condition, detail=""):
    print(("PASS  " if condition else "FAIL  ") + name + (f"   {detail}" if detail else ""), flush=True)
    if not condition:
        raise SystemExit(1)


def setup_exceptions(log):
    """What went wrong inside Setup that its exit code can hide: script errors
    (a silent setup suppresses their message box and carries on), and an
    install that ran more than once or without first preparing (closing the
    apps through the helper)."""
    try:
        lines = log.read_text(encoding="utf-8-sig", errors="replace").splitlines()
    except OSError:
        return []
    problems = [" ".join(lines[i:i + 3]) for i, line in enumerate(lines) if "Exception message:" in line]
    starts = [i for i, line in enumerate(lines) if "Starting the installation process" in line]
    if len(starts) > 1:
        problems.append(f"the install ran {len(starts)} times")
    if starts and not any("JIRA_PROGRESS|" in line for line in lines[:starts[0]]):
        problems.append("files were installed before setup prepared (closed the apps)")
    return problems


def run_setup(installer, *extra, launch=False, clean=True):
    """Run setup silently; `clean`: the build under test, whose log must hold
    no script error (older published builds are only run, not judged)."""
    log = Path(os.environ.get("RUNNER_TEMP", os.environ["TEMP"])) / f"setup-{time.time_ns()}.log"
    args = [str(installer), "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", *([] if launch else ["/NOLAUNCH"]),
            f"/LOG={log}", *extra]
    result = subprocess.run(args, timeout=600)
    if result.returncode != 0:
        print(log.read_text(encoding="utf-8-sig", errors="replace")[-6000:])
    if clean:
        errors = setup_exceptions(log)
        check(f"{Path(installer).name} ran without a script error", not errors, " | ".join(errors)[:600])
    return result.returncode


def run_value():
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN) as key:
            return winreg.QueryValueEx(key, "JiraOverlay")[0]
    except FileNotFoundError:
        return None


def uninstall_entries():
    found = []
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, UNINSTALL) as key:
        for i in range(winreg.QueryInfoKey(key)[0]):
            name = winreg.EnumKey(key, i)
            if name == APP_ID:
                with winreg.OpenKey(key, name) as entry:
                    found.append(winreg.QueryValueEx(entry, "InstallLocation")[0])
    return found


def digests():
    return {n: hashlib.sha256((ROOT / n).read_bytes()).hexdigest() for n in PERSONAL}


def diagnostics():
    """Lifecycle records, fault/stderr logs and error logs of the test install
    (fake data only), so a CI failure says which component did what."""
    folder = ROOT / ".app-lifecycle"
    names = sorted(p.name for p in folder.iterdir()) if folder.is_dir() else []
    print(f"----- {folder}: {names}")
    for path in [*(folder / n for n in names), ROOT / "jira_overlay_error.log", ROOT / "triage_learner.log"]:
        if path.is_file() and path.stat().st_size < 64 * 1024:
            print(f"----- {path.name}")
            print(path.read_text(encoding="utf-8", errors="replace")[-4000:])
    for mutex in updates.MUTEXES:
        print(f"----- running {mutex}: {updates.component_running(mutex)}")


def wait_for(predicate, timeout, what):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.5)
    diagnostics()
    raise SystemExit(f"FAIL  timed out waiting for {what}")


def record(role):
    try:
        return json.loads((ROOT / ".app-lifecycle" / f"{role}.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def both_running():
    return record("overlay").get("phase") == "running" and record("learner").get("phase") == "running"


def installed_version():
    match = re.search(r'VERSION = "([0-9.]+)"', (ROOT / "app_release.py").read_text(encoding="utf-8"))
    return match.group(1) if match else None


def update_status():
    try:
        return json.loads((ROOT / "app_update_status.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def update_now():
    return subprocess.run([str(ROOT / "JiraOverlay.exe"), "--update-now"], timeout=300, capture_output=True,
                          encoding="utf-8", errors="replace")


def staged_installers():
    return list((ROOT / ".app-updates" / "staged").glob("*.exe"))


def kept_personal():
    """Personal data the running apps never rewrite with a fake Jira site."""
    config = json.loads((ROOT / "jira_config.json").read_text(encoding="utf-8"))
    return ({k: config.get(k) for k in ("domain", "email", "projectKey", "serviceDeskId", "serviceDeskName")},
            hashlib.sha256((ROOT / "triage_history.jsonl").read_bytes()).hexdigest(),
            all((ROOT / name).is_file() for name in PERSONAL))


def stop_all():
    with updates.stop_apps(ROOT, timeout=120):
        pass


def relaunch_checks(native):
    hold = ROOT / ".jira-overlay-security-hold"
    hold.write_text("smoke test hold")
    check("setup with /RELAUNCH succeeds under the security hold", run_setup(native, "/RELAUNCH", launch=True) == 0)
    time.sleep(10)
    check("the security hold keeps /RELAUNCH from starting anything", not updates.apps_running())
    hold.unlink()
    check("setup with /RELAUNCH succeeds", run_setup(native, "/RELAUNCH", launch=True) == 0)
    wait_for(both_running, 90, "/RELAUNCH to start the overlay and learner")
    check("/RELAUNCH restarted guardian, overlay and learner",
          all(updates.component_running(m) for m in updates.MUTEXES))
    stop_all()


def one_click_checks(native):
    """A plain double-click (no flags) over the running app: no page waits for
    a click, the app is closed, installed over and started again."""
    subprocess.run([str(ROOT / "JiraOverlay.exe")], timeout=60)
    wait_for(both_running, 90, "the apps to start before the one-click setup")
    before = record("overlay").get("pid")
    log = Path(os.environ.get("RUNNER_TEMP", os.environ["TEMP"])) / f"setup-one-click-{time.time_ns()}.log"
    setup = subprocess.Popen([str(native), f"/LOG={log}"])
    try:
        code = setup.wait(timeout=300)
    except subprocess.TimeoutExpired:
        setup.kill()
        code = None
    if code != 0 and log.is_file():
        print(log.read_text(encoding="utf-8-sig", errors="replace")[-6000:])
    check("a plain double-click setup over the running app finishes without any clicks", code == 0, f"exit {code}")
    errors = setup_exceptions(log)
    check("the double-click setup ran without a script error", not errors, " | ".join(errors)[:600])
    wait_for(lambda: both_running() and record("overlay").get("pid") not in (None, before), 90,
             "the one-click setup to start the apps again")
    check("the one-click setup closed the running app and started the new one",
          all(updates.component_running(m) for m in updates.MUTEXES))
    stop_all()


def auto_update_checks(native, newer, tool, key):
    scratch = Path(tempfile.mkdtemp(prefix="jira-update-smoke-"))
    share = scratch / "share"
    share.mkdir()

    def release(*args):
        subprocess.run([str(tool), *map(str, args)], check=True, timeout=300)

    check("the smoke build trusts the test update key", (ROOT / "update-signing.pub").is_file())
    check("an invalid /UPDATESOURCE is refused", run_setup(native, "/UPDATESOURCE=relative\\folder") != 0)
    check("/UPDATESOURCE installs", run_setup(native, f"/UPDATESOURCE={share}") == 0)
    preset = ROOT / "update_source.txt"
    check("/UPDATESOURCE presets the update source", preset.read_text(encoding="utf-8").strip() == str(share))
    old = installed_version()
    new = re.fullmatch(r"JiraOverlay-([0-9.]+)-Setup\.exe", newer.name).group(1)

    def rejected(name, code):
        result = update_now()
        status = update_status()
        check(name, result.returncode == 1 and status.get("code") == code and installed_version() == old
              and not staged_installers(), f"{result.returncode} {result.stderr.strip()} {status}")

    release("publish", "--installer", newer, "--key", key, "--to", share)
    published = share / newer.name
    original = published.read_bytes()
    tampered = bytearray(original)
    tampered[len(tampered) // 2] ^= 0xFF
    published.write_bytes(bytes(tampered))
    rejected("a tampered installer on the share is rejected", "JIRA-U311")
    published.write_bytes(original)
    (share / "latest.json.sig").unlink()
    rejected("an unsigned manifest is rejected", "JIRA-U303")
    release("keygen", "--out", scratch / "stranger")
    release("publish", "--installer", newer, "--key", scratch / "stranger" / "update-signing.key", "--to", share)
    rejected("a manifest signed by an untrusted key is rejected", "JIRA-U303")
    release("publish", "--installer", newer, "--key", key, "--to", share)
    release("verify", "--from", share, "--pub", ROOT / "update-signing.pub")

    subprocess.run([str(ROOT / "JiraOverlay.exe")], timeout=60)
    wait_for(both_running, 90, "the older build to start")
    kept, startup = kept_personal(), run_value()
    result = update_now()
    check("--update-now verified, staged and started setup", result.returncode == 0, result.stderr)
    wait_for(lambda: installed_version() == new and update_status().get("phase") == "installed" and both_running(),
             300, "the silent update to install and relaunch")
    check("the running older build was updated to the newer one", installed_version() == new != old)
    check("personal data is kept", kept_personal() == kept)
    check("the startup preference is preserved", run_value() == startup, run_value())
    check("the update source preset is kept", preset.read_text(encoding="utf-8").strip() == str(share))
    check("setup logged into the app-owned folder", (ROOT / ".app-updates" / f"install-{new}.log").is_file())
    # Setup still holds the staged installer while it relaunches the apps; the
    # next check (here --update-now, which finds nothing newer) removes it.
    wait_for(lambda: update_now().returncode == 0 and not staged_installers(), 120,
             "an up-to-date check to clean up the staged installer")
    check("the staged installer is cleaned up once setup has exited", not staged_installers())
    check("still exactly one uninstall entry", len(uninstall_entries()) == 1)
    stop_all()
    shutil.rmtree(scratch, ignore_errors=True)


def uninstall():
    subprocess.run([str(ROOT / "unins000.exe"), "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"], timeout=600)
    wait_for(lambda: not (ROOT / "JiraOverlay.exe").exists() and not (ROOT / "unins000.exe").exists(), 180,
             "uninstall to remove program files")


# What belongs to the user in a real installation: settings, learner data,
# reports, logs, update state and IT's own markers.
USER_DATA = ("jira_config.json*", "jira_overlay_*", "triage_*", "TRIAGE_*", "update_source.txt",
             "app_update_status.json", ".jira-overlay-security-hold*")
HOLD = ".jira-overlay-security-hold"


def user_files():
    found = {p for pattern in USER_DATA for p in ROOT.glob(pattern) if p.name != "jira_config.example.json"}
    files = {p for p in found if p.is_file()}
    return files | {f for p in found if p.is_dir() for f in p.rglob("*") if f.is_file()}


def user_digests():
    return {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in user_files()}


def key_lines(path):
    """The keys in an update-signing.pub, whatever its comments and line endings."""
    lines = path.read_text(encoding="utf-8-sig").splitlines() if path.is_file() else []
    return [line.strip() for line in lines if line.strip() and not line.lstrip().startswith("#")]


def launch_from_desktop():
    """As a double-click: the apps must not belong to whatever ran this test."""
    subprocess.run([str(Path(os.environ["WINDIR"]) / "explorer.exe"), str(ROOT / "JiraOverlay.exe")], timeout=60)


def upgrade_installed(newer, key_file, older=None):
    exe = ROOT / "JiraOverlay.exe"
    entries = uninstall_entries()
    # Everything that could go wrong is checked before anything is stopped.
    check("Jira Overlay is installed here, once",
          exe.is_file() and len(entries) == 1 and Path(entries[0]).resolve() == ROOT.resolve(), str(entries))
    check("no security hold", not (ROOT / HOLD).exists())
    match = re.fullmatch(r"JiraOverlay-([0-9.]+)-Setup\.exe", newer.name)
    check("the installer says which version it is", newer.is_file() and match is not None, newer.name)
    new, old = match.group(1), installed_version()
    check("it is this version or a newer one", updates.version_key(new) >= updates.version_key(old), f"{old} -> {new}")
    trusted = key_lines(ROOT / "update-signing.pub")
    check("it was built with the update key this PC trusts, so automatic updates stay on",
          key_lines(key_file) == trusted)
    sums = newer.with_name(newer.name + ".sha256")
    check("its checksum matches", sums.is_file()
          and sums.read_text(encoding="utf-8").split()[0].lower() == hashlib.sha256(newer.read_bytes()).hexdigest())

    startup, was_running = run_value(), updates.apps_running()
    backup = Path(tempfile.mkdtemp(prefix="JiraOverlay-upgrade-test-", dir=os.environ["LOCALAPPDATA"]))
    passed = False
    try:
        with updates.stop_apps(ROOT, timeout=120):
            before = user_digests()
            for path in user_files():
                copy = backup / path.relative_to(ROOT)
                copy.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(path, copy)
            copied = {str(p.relative_to(backup)): hashlib.sha256(p.read_bytes()).hexdigest()
                      for p in backup.rglob("*") if p.is_file()}
        check(f"apps closed by themselves; {len(before)} data files backed up", before and copied == before)

        def install(setup, clean=True):
            # The apps are already closed. /DIR: this copy and no other.
            return run_setup(setup, "/NOMIGRATE", f"/DIR={ROOT}", clean=clean)

        def kept(what, version):
            now = user_digests()
            changed = sorted(n for n in before.keys() | now.keys() if before.get(n) != now.get(n))
            check(f"{what}: every data file is identical", not changed, ", ".join(changed))
            check(f"{what}: version {version}", installed_version() == version, installed_version())
            check(f"{what}: the startup choice is kept", run_value() == startup, run_value())
            check(f"{what}: the update key is kept", key_lines(ROOT / "update-signing.pub") == trusted)
            check(f"{what}: still exactly one uninstall entry", len(uninstall_entries()) == 1)

        check(f"{new} installs over {old}", install(newer) == 0)
        kept("after the upgrade", new)
        check(f"{new} installs over itself (a repair)", install(newer) == 0)
        kept("after the repair", new)
        if older:
            program = hashlib.sha256(exe.read_bytes()).hexdigest()
            check("an older build is refused", install(older, clean=False) != 0, older.name)
            kept("after the refusal", new)
            check("after the refusal: the program is untouched",
                  hashlib.sha256(exe.read_bytes()).hexdigest() == program)
        launch_from_desktop()
        wait_for(lambda: both_running() and record("overlay").get("version") == new
                 and all(updates.component_running(m) for m in updates.MUTEXES),
                 90, "the upgraded apps to start")
        check(f"guardian, overlay and learner are running {new}", True)
        passed = True
    finally:
        if was_running and not updates.apps_running() and not (ROOT / HOLD).exists():
            launch_from_desktop()
        if passed:
            shutil.rmtree(backup)
        else:
            print(f"NOT PASSED. Your data is backed up in {backup}", flush=True)
    check("the temporary backup is deleted", not backup.exists())
    print("RESULT: ALL PASS")


def main(native, python, newer=None, tool=None, key=None):
    check("no existing installation would be disturbed", not uninstall_entries() and not ROOT.exists())

    # 1. Published Python build with startup enabled, plus personal data.
    check("published Python build installs", run_setup(python, "/TASKS=startup", clean=False) == 0)
    check("Python build registered its startup entry", "launch_installed.pyw" in (run_value() or ""), run_value())
    for name, data in PERSONAL.items():
        (ROOT / name).write_bytes(data)
    before = digests()

    # 2. In-place upgrade to the native build. With an update key, the way a
    # Python desk moves over: setup started from the published share folder
    # (latest.json and its signature beside it), with no flags.
    if newer:
        published = Path(os.environ.get("RUNNER_TEMP", os.environ["TEMP"])) / f"published {time.time_ns()}"
        published.mkdir()
        shutil.copy2(native, published / native.name)
        for name in ("latest.json", "latest.json.sig"):
            (published / name).write_text("{}" if name == "latest.json" else "-", encoding="utf-8")
        check("native installer upgrades in place, started from a published folder",
              run_setup(published / native.name) == 0)
        preset = ROOT / "update_source.txt"
        check("setup started from a published folder presets it as the update source",
              preset.is_file() and preset.read_text(encoding="utf-8").strip() == str(published),
              preset.read_text(encoding="utf-8").strip() if preset.is_file() else "no preset")
        check("the upgraded Python desk trusts the update key", (ROOT / "update-signing.pub").is_file())
    else:
        check("native installer upgrades in place", run_setup(native) == 0)
    check("personal data is byte-identical after the upgrade", digests() == before)
    check("native executable installed", (ROOT / "JiraOverlay.exe").is_file())
    check("private Python runtime retired", not (ROOT / "runtime").exists())
    check("Python scripts retired", not list(ROOT.glob("*.pyw")))
    marker = (ROOT / "app_release.py").read_text(encoding="utf-8")
    check("version marker kept for older installers' downgrade check", 'VERSION = "' in marker)
    check("startup preference preserved and pointed at the exe",
          run_value() == f'"{ROOT / "JiraOverlay.exe"}" --startup', run_value())
    entries = uninstall_entries()
    check("exactly one uninstall entry at the same location",
          len(entries) == 1 and Path(entries[0]).resolve() == ROOT.resolve(), str(entries))

    # 3. Launch behaviour.
    exe = ROOT / "JiraOverlay.exe"
    hold = ROOT / ".jira-overlay-security-hold"
    hold.write_text("smoke test hold")
    held = subprocess.run([str(exe)], timeout=60)
    check("security hold keeps the launcher closed", held.returncode == 1 and not updates.apps_running())
    hold.unlink()
    subprocess.run([str(exe)], timeout=60)
    wait_for(lambda: record("overlay").get("phase") == "running" and record("learner").get("phase") == "running",
             90, "the guardian to start the overlay and learner")
    check("launcher started guardian, overlay and learner",
          all(updates.component_running(m) for m in updates.MUTEXES))
    stop_all()
    check("setup's stop event closes every component without force",
          not updates.apps_running() and record("overlay").get("reason") == "update"
          and record("learner").get("reason") == "update", json.dumps([record("overlay"), record("learner")]))
    check("an update stop keeps the components wanted", record("overlay").get("wanted", True) is True)
    relaunch_checks(native)
    one_click_checks(native)

    # 4. Signed automatic update from a share.
    if newer:
        auto_update_checks(native, newer, tool, key)

    # 5. Uninstall, then a fresh install.
    uninstall()
    check("uninstall keeps personal data", (ROOT / "triage_state.json").is_file())
    check("uninstall removes the startup entry", run_value() is None, run_value())
    for name in [*PERSONAL, "jira_config.json.bak"]:
        (ROOT / name).unlink(missing_ok=True)
    check("fresh native install succeeds", run_setup(native) == 0)
    check("fresh install leaves Windows startup off", run_value() is None, run_value())
    uninstall()
    print("RESULT: ALL PASS")


if __name__ == "__main__":
    # Logs can hold characters the runner's cp1252 output cannot encode.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("native", type=Path, nargs="?")
    parser.add_argument("python", type=Path, nargs="?")
    parser.add_argument("--upgrade-installed", type=Path, metavar="SETUP",
                        help="safely test installing this build over the copy this PC uses, and keep it")
    parser.add_argument("--update-key", type=Path, help="the update-signing.pub that build was made with")
    parser.add_argument("--older", type=Path, help="with --upgrade-installed: an older build, which must be refused")
    parser.add_argument("--update-to", type=Path, help="a newer native build made with the same --update-key")
    parser.add_argument("--release-tool", type=Path, help="jo-release.exe")
    parser.add_argument("--signing-key", type=Path, help="the TEST update-signing.key")
    args = parser.parse_args()
    if args.upgrade_installed:
        if args.native or args.python or args.update_to or not args.update_key:
            parser.error("--upgrade-installed needs --update-key, and takes only --older besides")
        upgrade_installed(args.upgrade_installed.resolve(), args.update_key.resolve(),
                          args.older and args.older.resolve())
        raise SystemExit
    if not (args.native and args.python):
        parser.error("the native and the published Python Setup.exe are needed")
    if args.update_to and not (args.release_tool and args.signing_key):
        parser.error("--update-to needs --release-tool and --signing-key")
    main(args.native.resolve(), args.python.resolve(), args.update_to and args.update_to.resolve(),
         args.release_tool and args.release_tool.resolve(), args.signing_key and args.signing_key.resolve())
