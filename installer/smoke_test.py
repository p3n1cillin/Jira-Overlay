"""Actual EXE fresh/repair/upgrade/uninstall/reinstall test on a CLEAN CI user.

Never run against a developer's desktop: the companions must not be running,
and no native installation may already exist. No Jira requests are made.
"""
from __future__ import annotations

import argparse
import contextlib
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import winreg


APP_ID = "{70CD5DF5-2577-42CC-AD73-24419C907568}_is1"


@contextlib.contextmanager
def running_legacy():
    """CI-only old app simulator: owns the real mutex, has NO stop listener."""
    code = r'''
import ctypes, sys
k = ctypes.windll.kernel32
k.CreateMutexW.argtypes = [ctypes.c_void_p, ctypes.c_bool, ctypes.c_wchar_p]
k.CreateMutexW.restype = ctypes.c_void_p
k.CloseHandle.argtypes = [ctypes.c_void_p]
handle = k.CreateMutexW(None, False, 'JiraOverlaySingleInstance')
assert handle
print('READY', flush=True)
try: sys.stdin.readline()
finally: k.CloseHandle(handle)
'''
    child = subprocess.Popen([sys.executable, "-c", code], stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        assert child.stdout.readline().strip() == "READY"
        yield child
    finally:
        child.communicate("\n", timeout=10)


def check_blocked(command, log, child):
    result = subprocess.run([str(x) for x in command] + ["/LOG=" + str(log)], timeout=45)
    text = log.read_text(encoding="utf-8-sig", errors="replace")
    assert result.returncode != 0, "A running legacy writer must block code replacement\n" + text[-10000:]
    # A writer setup cannot tie to an installation is never closed.
    assert "could not be closed" in text, text[-10000:]
    assert "JIRA-I112" in text, text[-10000:]
    assert child.poll() is None, "Installer force-killed a running legacy writer"


def execute(command):
    result = subprocess.run([str(x) for x in command], timeout=600)
    if result.returncode:
        for argument in command:
            if str(argument).startswith("/LOG="):
                log = Path(str(argument)[5:])
                if log.is_file():
                    print(log.read_text(encoding="utf-8-sig", errors="replace")[-14000:], flush=True)
        raise RuntimeError(f"Installer command failed ({result.returncode}): {command}")


def check_install(root):
    execute([root / "runtime/python.exe", "-B", "-c",
        "import app_release, requests, PIL, pystray, tzdata, tkinter; "
        "from zoneinfo import ZoneInfo; ZoneInfo('Europe/London'); "
        "r=tkinter.Tk(); r.withdraw(); r.update(); r.destroy(); print(app_release.VERSION)"])
    # Import the real entry points under the PRIVATE interpreter. Do not call
    # main(), construct a watcher or contact Jira, even with migration fixtures.
    execute([root / "runtime/python.exe", "-B", "-c",
        "import importlib.util,sys,pathlib;root=pathlib.Path(sys.argv[1]);"
        "\nfor name in ('jira_overlay','triage_learner'):"
        "\n spec=importlib.util.spec_from_file_location(name,root/(name+'.pyw'));"
        "module=importlib.util.module_from_spec(spec);sys.modules[name]=module;spec.loader.exec_module(module)", root])
    assert (root / "unins000.exe").is_file(), "Missing uninstaller"
    assert (root / "installer_helper.exe").is_file()


def uninstall(root):
    execute([root / "unins000.exe", "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
    # Inno's initial uninstaller can return while its temporary child is
    # still deleting program files. Do not race a reinstall against it.
    until = time.monotonic() + 30
    files = ("unins000.exe", "jira_overlay.pyw", "runtime/python.exe")
    while any((root / name).exists() for name in files):
        if time.monotonic() >= until:
            raise AssertionError("Uninstall did not finish removing its program files")
        time.sleep(.2)


def check_recovery(root, updates):
    """Real guardian + sacrificial IPC fixtures. Never starts a Jira client."""
    import app_lifecycle as life
    original = {name: (root / name).read_bytes() for name in ("jira_overlay.pyw", "triage_learner.pyw", "jira_config.json")}
    fixture = (Path(__file__).resolve().parents[1] / "tests/fixtures/recovery_companion.py").read_bytes()
    for role in life.ROLES:
        (root / life.ROLES[role]).write_bytes(fixture)
        life.set_wanted(root, role, True)
    (root / "jira_config.json").write_text('{"domain":"example.invalid","email":"fake","token":"FAKE"}')
    guard = subprocess.Popen([str(root / "runtime/python.exe"), str(root / "app_guard.pyw")],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def wait_for(predicate):
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            if predicate():
                return
            time.sleep(.2)
        raise AssertionError("Recovery fixture timed out: " + str({r: life.read(root, r) for r in life.ROLES}))

    try:
        wait_for(lambda: all(life.read(root, r).get("phase") == "running" for r in life.ROLES))
        original_guard = life.read(root, "guardian")
        assert original_guard.get("phase") == "running", original_guard
        execute([root / "runtime/python.exe", "-B", root / "app_guard.pyw"])
        assert life.read(root, "guardian") == original_guard, "Duplicate guardian overwrote the active lifecycle"
        previous = life.read(root, "overlay")["pid"]
        (root / "crash-overlay").write_text("sacrificial test only")
        wait_for(lambda: life.read(root, "overlay").get("phase") == "running" and life.read(root, "overlay").get("pid") != previous)
        (root / "quit-learner").write_text("deliberate test quit")
        wait_for(lambda: life.read(root, "learner").get("phase") == "exited" and not life.wanted(root, "learner"))
        time.sleep(7)
        assert not updates.component_running(updates.MUTEXES[1]), "Recovery overrode deliberate Quit"
        with updates.stop_apps(root, timeout=30):
            guard.wait(timeout=10)
        assert guard.returncode == 0
    finally:
        # Even on assertion failure, stop through the production save/close IPC.
        if guard.poll() is None or updates.apps_running():
            with updates.stop_apps(root, timeout=30):
                guard.wait(timeout=10)
        for name, data in original.items():
            (root / name).write_bytes(data)
        for role in life.ROLES:
            life.set_wanted(root, role, True)


def main(installer):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\" + APP_ID):
            raise RuntimeError("Refusing smoke test: this user already has a native installation")
    except FileNotFoundError:
        pass
    import ctypes
    # No installer test may stop a user's live learner or edit their startup.
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from source_layout import activate
    activate(Path(__file__).resolve().parents[1])
    import app_updates
    import app_startup
    if app_updates.apps_running():
        raise RuntimeError("Refusing smoke test: real companions are running")
    assert ctypes.sizeof(ctypes.c_void_p) == 8
    with tempfile.TemporaryDirectory(prefix="jira-exe-smoke-") as directory:
        base = Path(directory)
        root = base / "Application with spaces"
        old = base / "Old ZIP"
        old.mkdir()
        for script in ("jira_overlay.pyw", "triage_learner.pyw"):
            (old / script).write_text("# old code must NOT be imported")
        personal = {"jira_config.json": b'{"serviceDeskId":"arbitrary-test","apiToken":"FAKE-ONLY"}',
                    "triage_state.json": b'{"example":"private-model"}',
                    "triage_history.jsonl": b'{"decision":"example"}\n'}
        for name, data in personal.items():
            (old / name).write_bytes(data)
        args = [installer, "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART",
                "/NOSTARTUP", "/NOSHORTCUTS", "/NOLAUNCH", "/DIR=" + str(root)]
        with running_legacy() as child:
            check_blocked(args + ["/NOMIGRATE"], base / "blocked-fresh.log", child)
            check_blocked(args + ["/LEGACYDIR=" + str(old)], base / "blocked-migration.log", child)
            assert not (root / "jira_overlay.pyw").exists()
            assert not (root / "jira_config.json").exists()
            for name, data in personal.items():
                assert (old / name).read_bytes() == data
        execute(args + ["/NOMIGRATE", "/LOG=" + str(base / "fresh.log")])
        check_install(root)
        assert not (root / "jira_config.json").exists(), "Installer must not ship credentials"
        uninstall(root)
        # Legacy migration, with deterministic explicit selection in silent mode.
        execute(args + ["/LEGACYDIR=" + str(old), "/LOG=" + str(base / "install.log")])
        check_install(root)
        for name, data in personal.items():
            assert (root / name).read_bytes() == data
            assert (old / name).read_bytes() == data
        check_recovery(root, app_updates)
        # An existing learner wins over an old-folder argument. Repair must
        # not import/merge a second dataset or require a folder selection.
        (old / "triage_state.json").write_bytes(b'{"other-model":"must-not-import"}')
        execute(args + ["/LEGACYDIR=" + str(old), "/LOG=" + str(base / "retain-existing-learner.log")])
        for name, data in personal.items():
            assert (root / name).read_bytes() == data, "Repair merged/replaced a retained dataset"
        assert (old / "triage_state.json").read_bytes() == b'{"other-model":"must-not-import"}'
        (old / "triage_state.json").write_bytes(personal["triage_state.json"])
        # Settings is authoritative even when the previous installer saved an
        # unchecked task. Conversely, disabling Settings must survive a later
        # upgrade whose previous installer selection was checked.
        app_startup.set_enabled(root, root / "runtime/pythonw.exe", True, winreg)
        execute([arg for arg in args if arg != "/NOSTARTUP"] + ["/NOMIGRATE", "/LOG=" + str(base / "enabled-startup-repair.log")])
        assert app_startup.enabled(root, root / "runtime/pythonw.exe", winreg), "Repair lost the live enabled startup preference"
        app_startup.set_enabled(root, root / "runtime/pythonw.exe", False, winreg)
        # Simulate older code and a missing managed file, but keep personal data.
        old_release = (root / "app_release.py").read_text().replace(app_updates.VERSION, "2020.01.01")
        (root / "app_release.py").write_text(old_release)
        (root / "triage_review.py").unlink()
        with running_legacy() as child:
            check_blocked(args + ["/NOMIGRATE"], base / "blocked-upgrade.log", child)
            assert (root / "app_release.py").read_text() == old_release
            assert not (root / "triage_review.py").exists()
            for name, data in personal.items():
                assert (root / name).read_bytes() == data
        # Upgrade without the override: an explicitly disabled startup choice
        # must remain disabled even if the previous installer task was checked.
        execute([arg for arg in args if arg != "/NOSTARTUP"] + ["/NOMIGRATE", "/LOG=" + str(base / "manual-upgrade.log")])
        check_install(root)
        assert (root / "triage_review.py").is_file()
        assert not app_startup.enabled(root, root / "runtime/pythonw.exe", winreg), "Upgrade re-enabled startup"
        for name, data in personal.items():
            assert hashlib.sha256((root / name).read_bytes()).digest() == hashlib.sha256(data).digest()
        # One registered installation, not duplicate entries per version.
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\" + APP_ID) as key:
            assert Path(winreg.QueryValueEx(key, "InstallLocation")[0]).resolve() == root.resolve()
        uninstall(root)
        assert not (root / "jira_overlay.pyw").exists()
        assert not (root / "runtime/python.exe").exists()
        for name, data in personal.items():
            assert (root / name).read_bytes() == data, "Uninstall removed personal data"
        # Retained data is picked up when reinstalling the very same EXE.
        execute([arg for arg in args if arg != "/NOSTARTUP"] + ["/NOMIGRATE", "/LOG=" + str(base / "reinstall.log")])
        check_install(root)
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Run") as key:
            try:
                command = winreg.QueryValueEx(key, "JiraOverlay")[0]
            except FileNotFoundError:
                command = None
            assert command is None, "Fresh/reinstalled application must require explicit startup consent"
            try:
                winreg.QueryValueEx(key, "JiraTriageLearner")
                raise AssertionError("An independent learner startup would race first-run setup")
            except FileNotFoundError:
                pass
        for name, data in personal.items():
            assert (root / name).read_bytes() == data
        uninstall(root)
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Run") as key:
            try:
                paths = app_startup.command_paths(winreg.QueryValueEx(key, "JiraOverlay")[0])
                assert paths is None or paths[1].parent != root.resolve()
            except FileNotFoundError:
                pass
    print("PASS: native fresh/migration, upgrade/repair, uninstall/data retention and reinstall")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installer", type=Path)
    main(parser.parse_args().installer.resolve())
