"""Build the per-user Windows installer for the native (Rust) build.

Same Inno Setup script as the Python build, compiled with /DNative. The stage
holds only the release executable, documentation, the C# lifecycle helper and
an ``app_release.py`` version marker: older Python installers read that file's
``VERSION = "..."`` line to refuse downgrading over a newer installation.

    python installer/build_installer_rust.py --compiler <ISCC.exe> [--output dist/native]
        [--update-key <update-signing.pub>] [--build-version YYYY.MM.DD.N|next]

``--update-key`` (or the environment variable ``JIRA_UPDATE_PUBKEY``) names
the PUBLIC key file that installations trust for signed share updates
(``jo-release keygen`` creates it). Its keys are compiled into the executable
(``JIRA_UPDATE_KEYS``), so a key file beside a copied executable is never
trusted; the file is also staged for reference. Without it the build stays
notify-only.
``--build-version`` overrides the version compiled into the executable; it
exists only so CI can build a newer copy of the same source for the update
smoke test.
"""
from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
import sys  # noqa: E402

sys.path.insert(0, str(ROOT / "installer"))
from build_helper import build_helper, sign_if_configured  # noqa: E402

DOCS = ("README.md", "CHANGELOG.md", "SECURITY.md", "LICENSE")
VERSION_OVERRIDE = "JIRA_OVERLAY_VERSION_OVERRIDE"
EMBEDDED_KEYS = "JIRA_UPDATE_KEYS"
KEY_LINE = re.compile(r"[A-Za-z0-9+/]{43}=")
VERSION_FORMAT = re.compile(r"\d{4}\.\d{2}\.\d{2}(?:\.\d+)?")


def native_version() -> str:
    text = (ROOT / "rust" / "crates" / "jo-core" / "src" / "lib.rs").read_text(encoding="utf-8")
    match = re.search(r'pub const VERSION: &str = match option_env!\("' + VERSION_OVERRIDE
                      + r'"\) \{\s*Some\(version\) => version,\s*None => "([0-9.]+)",', text)
    if not match:
        raise RuntimeError("VERSION not found in jo-core")
    return match.group(1)


def update_key_text(path: Path) -> str:
    """The validated public key file; refuses anything that is not one."""
    text = path.read_text(encoding="utf-8-sig")
    if "private-ed25519:" in text or path.suffix.lower() == ".key":
        raise RuntimeError("--update-key must be the PUBLIC key (update-signing.pub), never the private key")
    keys = [line.strip() for line in text.splitlines() if line.strip() and not line.strip().startswith("#")]

    def valid(key: str) -> bool:
        try:
            return bool(KEY_LINE.fullmatch(key)) and len(base64.b64decode(key, validate=True)) == 32
        except binascii.Error:
            return False

    if not keys or len(keys) > 16 or not all(valid(key) for key in keys):
        raise RuntimeError(f"{path} is not an update-signing public key file (one base64 Ed25519 key per line)")
    return text


def next_version(version: str) -> str:
    """The same-day bundle after ``version`` (``2026.11.24`` -> ``2026.11.24.1``)."""
    parts = version.split(".")
    return ".".join(parts[:3] + [str(int(parts[3]) + 1 if len(parts) > 3 else 1)])


def build(compiler: Path, output: Path, update_key: Path | None = None, build_version: str | None = None) -> Path:
    if build_version == "next":
        build_version = next_version(native_version())
    if build_version is not None and not VERSION_FORMAT.fullmatch(build_version):
        raise RuntimeError("--build-version must be YYYY.MM.DD, YYYY.MM.DD.N or next")
    version = build_version or native_version()
    key_text = update_key_text(update_key) if update_key else None
    env = {k: v for k, v in os.environ.items() if k not in (VERSION_OVERRIDE, EMBEDDED_KEYS)}
    if build_version:
        env[VERSION_OVERRIDE] = build_version
    if key_text is not None:
        env[EMBEDDED_KEYS] = key_text
    subprocess.run(["cargo", "build", "--release", "--locked", "-p", "jira-overlay"], cwd=ROOT / "rust", check=True,
                   env=env)
    exe = ROOT / "rust" / "target" / "release" / "jira-overlay.exe"
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="jira-native-build-") as scratch:
        stage = Path(scratch) / "app"
        (stage / "docs").mkdir(parents=True)
        shutil.copy2(exe, stage / "JiraOverlay.exe")
        sign_if_configured(stage / "JiraOverlay.exe")
        for name in DOCS:
            shutil.copy2(ROOT / name, stage / name)
        for name in ("INSTALLATION.md", "PROJECT_STRUCTURE.md"):
            shutil.copy2(ROOT / "docs" / name, stage / "docs" / name)
        (stage / "app_release.py").write_text(
            f'"""Version marker for installers; the application is JiraOverlay.exe."""\nVERSION = "{version}"\n',
            encoding="utf-8")
        if key_text is not None:
            (stage / "update-signing.pub").write_text(key_text, encoding="utf-8")
        helper = build_helper(output / "JiraOverlay-InstallerHelper.exe")
        shutil.copy2(helper, stage / "installer_helper.exe")
        subprocess.run([str(compiler), "/DNative", "/DAppVersion=" + version, "/DStageDir=" + str(stage),
                        "/DOutputDir=" + str(output), str(ROOT / "installer" / "JiraOverlay.iss")], check=True)
    target = output / f"JiraOverlay-{version}-Setup.exe"
    sign_if_configured(target)
    digest = hashlib.sha256(target.read_bytes()).hexdigest()
    target.with_suffix(".exe.sha256").write_text(f"{digest}  {target.name}\n", encoding="utf-8")
    return target


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--output", default=ROOT / "dist" / "native", type=Path)
    parser.add_argument("--update-key", type=Path, default=os.environ.get("JIRA_UPDATE_PUBKEY") or None,
                        help="public key file installations trust for signed share updates")
    parser.add_argument("--build-version", help="override the compiled version, or 'next' (CI update smoke test only)")
    args = parser.parse_args()
    print(build(args.compiler, args.output, args.update_key, args.build_version))
