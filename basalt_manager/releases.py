"""GitHub release lookup, asset selection and download for the Basalt engine."""
from __future__ import annotations

import hashlib
import json
import os
import re
import urllib.error
import urllib.request

from . import __version__ as APP_VERSION

API = "https://api.github.com"
_PREFIX = "basalt-"


def parse_version(text) -> tuple[int, int, int] | None:
    """'v0.8.0' -> (0, 8, 0); None when no version number is found."""
    if not text:
        return None
    m = re.search(r"v?(\d+)\.(\d+)(?:\.(\d+))?", str(text))
    if not m:
        return None
    return (int(m.group(1)), int(m.group(2)), int(m.group(3) or 0))


def version_str(version) -> str:
    return "v" + ".".join(str(x) for x in version)


def _headers(accept_json: bool = True, token: bool = False) -> dict:
    h = {"User-Agent": f"basalt-manager/{APP_VERSION}"}
    if accept_json:
        h["Accept"] = "application/vnd.github+json"
    if token:
        t = os.environ.get("GITHUB_TOKEN")
        if t:
            h["Authorization"] = f"Bearer {t}"
    return h


def fetch_json(url: str, timeout: float = 20.0):
    req = urllib.request.Request(url, headers=_headers(token=True))
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode("utf-8"))


def latest_release(repo: str) -> dict:
    return fetch_json(f"{API}/repos/{repo}/releases/latest")


def release_by_tag(repo: str, tag: str) -> dict:
    tag = tag if str(tag).startswith("v") else "v" + str(tag)
    return fetch_json(f"{API}/repos/{repo}/releases/tags/{tag}")


def release_info(rel: dict) -> dict:
    """Normalise a GitHub release payload."""
    tag = rel.get("tag_name") or ""
    ver = parse_version(tag)
    assets = [
        {"name": a.get("name", ""), "size": int(a.get("size") or 0), "url": a.get("browser_download_url", "")}
        for a in (rel.get("assets") or [])
    ]
    return {
        "tag": tag or (version_str(ver) if ver else ""),
        "version": ver,
        "name": rel.get("name") or tag,
        "published_at": rel.get("published_at") or "",
        "html_url": rel.get("html_url") or "",
        "notes": rel.get("body") or "",
        "assets": assets,
    }


def select_asset(assets: list[dict], version, platform_tag: str) -> dict | None:
    """Pick this platform's engine archive for `version` from a release's assets."""
    ext = ".zip" if platform_tag.startswith("windows") else ".tar.gz"
    v = version_str(version)
    want = f"{_PREFIX}{v}-{platform_tag}{ext}"
    for a in assets:
        if a["name"] == want:
            return a
    for a in assets:
        name = a["name"]
        if v in name and platform_tag in name and name.endswith(ext):
            return a
    return None


def sum_asset(assets: list[dict], asset_name: str) -> dict | None:
    """Optional published checksum asset ( <name>.sha256 )."""
    for a in assets:
        if a["name"] == asset_name + ".sha256":
            return a
    return None


def sha256_file(path: str, chunk: int = 1 << 20) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(chunk), b""):
            h.update(block)
    return h.hexdigest()


def download_asset(asset: dict, dest_dir: str, progress=None) -> str:
    """Download an asset into dest_dir (resuming a complete file); returns local path."""
    os.makedirs(dest_dir, exist_ok=True)
    path = os.path.join(dest_dir, asset["name"])
    size = int(asset.get("size") or 0)
    if os.path.exists(path) and (not size or os.path.getsize(path) == size):
        return path
    req = urllib.request.Request(asset["url"], headers=_headers(accept_json=False, token=True))
    tmp = path + ".part"
    with urllib.request.urlopen(req, timeout=60) as r, open(tmp, "wb") as f:
        total = int(r.headers.get("Content-Length") or size or 0)
        done = 0
        while True:
            block = r.read(256 * 1024)
            if not block:
                break
            f.write(block)
            done += len(block)
            if progress:
                progress(done, total)
    got = os.path.getsize(tmp)
    if size and got != size:
        raise RuntimeError(f"download size mismatch for {asset['name']}: got {got}, expected {size}")
    os.replace(tmp, path)
    return path
