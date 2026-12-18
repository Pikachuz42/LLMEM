"""Engine discovery, archive extraction, download/install and `uv sync`."""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

from . import config, releases, sysutil


def engines_root(cfg: dict) -> str:
    """Directory that holds installed engine folders (basalt-vX.Y.Z-<platform-tag>)."""
    root = cfg.get("engines_dir") or ""
    if not root:
        eng = cfg.get("engine_dir") or ""
        root = os.path.dirname(os.path.normpath(eng)) if eng else ""
    if not root:
        raise SystemExit("engines_dir is not set in the config - run: bman init")
    return os.path.normpath(os.path.expanduser(root))


def installed_engines(engines_dir: str) -> list[tuple[tuple[int, int, int], str, str]]:
    """[(version_tuple, 'vX.Y.Z', path)] newest first, for this platform only."""
    out: list[tuple] = []
    if not engines_dir or not os.path.isdir(engines_dir):
        return out
    try:
        tag = sysutil.platform_tag()
    except RuntimeError:
        return out
    prefix, suffix = "basalt-v", "-" + tag
    for name in os.listdir(engines_dir):
        path = os.path.join(engines_dir, name)
        if not os.path.isdir(path) or not name.startswith(prefix) or not name.endswith(suffix):
            continue
        ver = releases.parse_version(name[len(prefix):-len(suffix)])
        if ver:
            out.append((ver, releases.version_str(ver), path))
    out.sort(key=lambda item: item[0], reverse=True)
    return out


def target_dir(engines_dir: str, version) -> str:
    return os.path.join(engines_dir, f"basalt-{releases.version_str(version)}-{sysutil.platform_tag()}")


def _safe_member_path(dest_dir: str, name: str) -> str:
    dest = os.path.realpath(os.path.join(dest_dir, name))
    root = os.path.realpath(dest_dir)
    if dest != root and not dest.startswith(root + os.sep):
        raise RuntimeError(f"unsafe archive member: {name}")
    return dest


def extract_archive(archive: str, target: str) -> None:
    """Extract an engine archive so its contents end up directly in `target`."""
    parent = os.path.dirname(target) or "."
    os.makedirs(parent, exist_ok=True)
    tmp = tempfile.mkdtemp(prefix=".basman-", dir=parent)
    try:
        if archive.endswith(".zip"):
            with zipfile.ZipFile(archive) as z:
                for name in z.namelist():
                    _safe_member_path(tmp, name)
                z.extractall(tmp)
        else:
            with tarfile.open(archive, "r:*") as t:
                try:
                    t.extractall(tmp, filter="data")
                except TypeError:  # Python < 3.12 has no filter=
                    for m in t.getmembers():
                        _safe_member_path(tmp, m.name)
                    t.extractall(tmp)
        entries = os.listdir(tmp)
        src = tmp
        if len(entries) == 1 and os.path.isdir(os.path.join(tmp, entries[0])):
            src = os.path.join(tmp, entries[0])
        if os.path.exists(target):
            shutil.rmtree(target)
        shutil.move(src, target)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def uv_sync(engine_dir: str) -> tuple[bool, str]:
    """Run `uv sync` in the engine dir when uv is available."""
    uv = shutil.which("uv")
    if not uv:
        return False, f"uv not found - install it from https://docs.astral.sh/uv then run `uv sync` in {engine_dir}"
    try:
        res = subprocess.run(
            [uv, "sync"], cwd=engine_dir, capture_output=True, text=True, errors="replace", timeout=900
        )
    except Exception as exc:  # noqa: BLE001
        return False, f"uv sync failed: {exc}"
    lines = (res.stdout + "\n" + res.stderr).strip().splitlines()
    tail = " | ".join(lines[-2:]) if lines else ""
    return res.returncode == 0, tail or ("uv sync ok" if res.returncode == 0 else f"uv sync exit {res.returncode}")


def run_doctor(engine_dir: str) -> tuple[bool, str]:
    binary = sysutil.engine_binary(engine_dir)
    if not os.path.exists(binary):
        return False, "binary missing"
    try:
        res = subprocess.run(
            [binary, "doctor"], cwd=engine_dir, capture_output=True, text=True, errors="replace", timeout=120
        )
    except Exception as exc:  # noqa: BLE001
        return False, f"doctor failed to run: {exc}"
    lines = [ln for ln in (res.stdout + "\n" + res.stderr).strip().splitlines() if ln.strip()]
    last = lines[-1] if lines else f"exit {res.returncode}"
    return res.returncode == 0, last


def install_release(cfg: dict, version=None, log=print, progress=None) -> tuple[dict, str]:
    """Download, extract and prepare a release. Returns (release_info, engine_dir)."""
    repo = cfg.get("github_repo") or config.DEFAULT_GITHUB_REPO
    tag = sysutil.platform_tag()
    if version:
        rel = releases.release_by_tag(repo, version)
    else:
        rel = releases.latest_release(repo)
    info = releases.release_info(rel)
    ver = info["version"]
    if not ver:
        raise SystemExit(f"could not read a version from release tag {info['tag']!r}")
    asset = releases.select_asset(info["assets"], ver, tag)
    if not asset:
        names = ", ".join(a["name"] for a in info["assets"]) or "none"
        raise SystemExit(f"release {info['tag']} has no asset for {tag} (assets: {names})")

    root = engines_root(cfg)
    target = target_dir(root, ver)
    if os.path.isdir(target) and os.path.exists(sysutil.engine_binary(target)):
        log(f"engine {releases.version_str(ver)} is already installed at {target}")
        return info, target

    path = releases.download_asset(asset, config.downloads_dir(), progress=progress)
    digest = releases.sha256_file(path)
    check = releases.sum_asset(info["assets"], asset["name"])
    if check:
        check_path = releases.download_asset(check, config.downloads_dir())
        with open(check_path, encoding="utf-8", errors="replace") as f:
            expected = (f.read().split() or [""])[0].strip().lower()
        if expected and expected != digest:
            raise SystemExit(f"sha256 mismatch for {asset['name']}: got {digest}, published {expected}")
        log(f"sha256 verified: {digest}")
    else:
        log(f"sha256 {digest}  (no published checksum to compare against)")

    extract_archive(path, target)
    if not os.path.exists(sysutil.engine_binary(target)):
        raise SystemExit(f"archive did not contain bin/basalt: {target}")
    ok, msg = uv_sync(target)
    log(("uv sync ok" if ok else "warning: uv sync: ") + ("" if ok and msg.startswith("uv sync ok") else f": {msg}" if not ok else f" ({msg})"))
    ok_d, msg_d = run_doctor(target)
    log(("doctor: " if ok_d else "warning: doctor: ") + msg_d)
    return info, target
