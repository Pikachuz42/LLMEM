"""Configuration file, state directory and small path helpers."""
from __future__ import annotations

import json
import os

from . import sysutil

CONFIG_ENV = "BASALT_MANAGER_CONFIG"
DEFAULT_GITHUB_REPO = "jesdga95/basalt"


def config_path() -> str:
    p = os.environ.get(CONFIG_ENV)
    if p:
        return os.path.abspath(os.path.expanduser(p))
    if sysutil.IS_WINDOWS:
        base = os.environ.get("APPDATA") or os.path.expanduser("~")
        return os.path.join(base, "basalt-manager", "config.json")
    base = os.environ.get("XDG_CONFIG_HOME") or os.path.join(os.path.expanduser("~"), ".config")
    return os.path.join(base, "basalt-manager", "config.json")


def state_dir() -> str:
    override = os.environ.get("BASALT_MANAGER_STATE_DIR")
    if override:
        return os.path.abspath(os.path.expanduser(override))
    if sysutil.IS_WINDOWS:
        base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
        return os.path.join(base, "basalt-manager")
    base = os.environ.get("XDG_STATE_HOME") or os.path.join(os.path.expanduser("~"), ".local", "state")
    return os.path.join(base, "basalt-manager")


def logs_dir() -> str:
    return os.path.join(state_dir(), "logs")


def log_path() -> str:
    return os.path.join(logs_dir(), "server.log")


def state_path() -> str:
    return os.path.join(state_dir(), "server.json")


def serve_config_path() -> str:
    return os.path.join(state_dir(), "serve.json")


def downloads_dir() -> str:
    return os.path.join(state_dir(), "downloads")


DEFAULTS = {
    "engines_dir": "",
    "engine_dir": "",
    "models_dir": "",
    "model_pack": "",
    "model_alias": "qwen4",
    "host": "0.0.0.0",
    "port": 8080,
    "engine_args": {"kv": "int8", "max-context": 262144, "ple-io": "ram"},
    "env": {},
    "extra_args": [],
    "restart_on_upgrade": True,
    "github_repo": DEFAULT_GITHUB_REPO,
    "startup_timeout": 300,
}


def load_config(path: str | None = None, required: bool = True) -> dict:
    path = path or config_path()
    if not os.path.exists(path):
        if required:
            raise SystemExit(f"no config at {path} - run: bman init")
        return dict(DEFAULTS)
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    cfg = dict(DEFAULTS)
    cfg.update({k: v for k, v in data.items() if v is not None})
    if not isinstance(cfg.get("engine_args"), dict):
        cfg["engine_args"] = {}
    return cfg


def save_config(cfg: dict, path: str | None = None) -> str:
    path = path or config_path()
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(cfg, f, indent=2)
        f.write("\n")
    os.replace(tmp, path)
    return path


def load_state() -> dict:
    try:
        with open(state_path(), encoding="utf-8") as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def save_state(state: dict) -> None:
    os.makedirs(state_dir(), exist_ok=True)
    tmp = state_path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(state, f, indent=2)
    os.replace(tmp, state_path())


def clear_state() -> None:
    try:
        os.remove(state_path())
    except OSError:
        pass


def model_path(cfg: dict) -> str:
    pack = cfg.get("model_pack") or ""
    if not pack:
        raise SystemExit("model_pack is not set in the config - run: bman init --model-pack <file.basalt>")
    if os.path.isabs(pack):
        return os.path.normpath(pack)
    base = cfg.get("models_dir") or ""
    return os.path.normpath(os.path.join(base, pack))


def active_engine_dir(cfg: dict) -> str:
    """The configured engine dir, or the newest installed engine under engines_dir."""
    d = cfg.get("engine_dir") or ""
    if d and os.path.isdir(d):
        return d
    from .upgrade import installed_engines

    inst = installed_engines(cfg.get("engines_dir") or "")
    if inst:
        return inst[0][2]
    raise SystemExit("no Basalt engine found - run: bman upgrade   (or bman init --engine-dir DIR)")


def health_base(cfg: dict) -> str:
    host = cfg.get("host") or "127.0.0.1"
    if host in ("0.0.0.0", "::", "*", ""):
        host = "127.0.0.1"
    return f"http://{host}:{int(cfg.get('port', 8080))}"
