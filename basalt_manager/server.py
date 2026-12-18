"""Start, stop and inspect a Basalt server."""
from __future__ import annotations

import datetime
import json
import os
import subprocess
import time
import urllib.request

from . import config, sysutil


def generate_serve_config(cfg: dict, engine_dir: str | None = None) -> dict:
    """Build the basalt router config (version 2) passed to `basalt serve --config`."""
    engine_dir = engine_dir or config.active_engine_dir(cfg)
    model = config.model_path(cfg)
    entry: dict = {
        "alias": cfg.get("model_alias") or "qwen4",
        "model": model.replace("\\", "/"),
        "gpu": "0",
    }
    for key, value in (cfg.get("engine_args") or {}).items():
        if value is None or value is False:
            continue
        entry[key] = True if value is True else value
    return {
        "version": 2,
        "models": [entry],
        "server": {"host": cfg.get("host") or "0.0.0.0", "port": int(cfg.get("port", 8080))},
    }


def build_env(cfg: dict) -> dict:
    """Environment for the engine: inherited + CUDA toolkit on PATH (Windows) + config env."""
    env = os.environ.copy()
    # the serve front-end is Python; make its stdout unbuffered so the log file (not a tty) fills live
    env.setdefault("PYTHONUNBUFFERED", "1")
    if sysutil.IS_WINDOWS:
        cuda = env.get("CUDA_PATH")
        if cuda:
            path = env.get("PATH", "")
            for sub in (os.path.join(cuda, "bin", "x64"), os.path.join(cuda, "bin")):
                if os.path.isdir(sub) and sub.lower() not in path.lower():
                    path = sub + os.pathsep + path
            env["PATH"] = path
    for key, value in (cfg.get("env") or {}).items():
        env[str(key)] = str(value)
    return env


def get_health(cfg: dict, timeout: float = 2.0):
    """GET /health of the configured server; None when nothing answers."""
    try:
        with urllib.request.urlopen(config.health_base(cfg) + "/health", timeout=timeout) as r:
            data = json.loads(r.read().decode("utf-8"))
            return data if isinstance(data, dict) else None
    except Exception:
        return None


def tail_file(path: str, lines: int = 20) -> list[str]:
    """Last `lines` lines of a text file (best effort; [] if missing)."""
    try:
        with open(path, "rb") as f:
            f.seek(0, os.SEEK_END)
            end = f.tell()
            size = min(end, 64 * 1024)
            f.seek(end - size)
            data = f.read()
    except OSError:
        return []
    text_lines = data.decode("utf-8", "replace").splitlines()
    return text_lines[-lines:] if lines > 0 else []


def engine_version(engine_dir: str):
    """Version tuple of an engine directory (binary --version, else folder name)."""
    from .releases import parse_version

    binary = sysutil.engine_binary(engine_dir)
    try:
        out = subprocess.run(
            [binary, "--version"], capture_output=True, text=True, errors="replace", timeout=20
        ).stdout
        ver = parse_version(out.strip())
        if ver:
            return ver
    except Exception:
        pass
    return parse_version(os.path.basename(engine_dir.rstrip("/\\")))


def urls(cfg: dict) -> dict:
    port = int(cfg.get("port", 8080))
    local = f"http://127.0.0.1:{port}"
    out = {"local": local, "api": local + "/v1", "ui": local + "/", "lan": []}
    host = str(cfg.get("host") or "").lower()
    if host in ("0.0.0.0", "::", "*"):
        out["lan"] = [f"http://{ip}:{port}" for ip in sysutil.lan_ipv4s()]
    return out


def start(cfg: dict, wait: bool = True, timeout: float | None = None, quiet: bool = False) -> int:
    timeout = timeout or int(cfg.get("startup_timeout") or 300)
    engine_dir = config.active_engine_dir(cfg)
    binary = sysutil.engine_binary(engine_dir)
    if not os.path.exists(binary):
        raise SystemExit(f"engine binary not found: {binary}")
    model = config.model_path(cfg)
    if not os.path.exists(model):
        raise SystemExit(f"model pack not found: {model}")

    state = config.load_state()
    if state.get("pid") and sysutil.pid_alive(int(state["pid"])):
        health = get_health(cfg)
        if health and health.get("loaded"):
            if not quiet:
                print(f"already running (pid {state['pid']}, {health.get('model')} loaded)")
            return 0
    elif get_health(cfg) is not None:
        raise SystemExit(
            f"something else already answers on {config.health_base(cfg)} (not started by bman); "
            "stop it first or change the port"
        )

    serve_cfg = generate_serve_config(cfg, engine_dir)
    serve_path = config.serve_config_path()
    os.makedirs(os.path.dirname(serve_path), exist_ok=True)
    with open(serve_path, "w", encoding="utf-8") as f:
        json.dump(serve_cfg, f, indent=2)

    cmd = [binary, "serve", "--config", serve_path] + [str(a) for a in (cfg.get("extra_args") or [])]
    log = config.log_path()
    proc = sysutil.spawn_detached(cmd, engine_dir, log, build_env(cfg))
    config.save_state(
        {
            "pid": proc.pid,
            "started": datetime.datetime.now().isoformat(timespec="seconds"),
            "engine_dir": engine_dir,
            "serve_config": serve_path,
            "host": cfg.get("host"),
            "port": int(cfg.get("port", 8080)),
            "log": log,
        }
    )
    if not wait:
        if not quiet:
            print(f"launched pid {proc.pid} - log: {log}")
        return 0

    deadline = time.time() + timeout
    last = ""
    while time.time() < deadline:
        code = proc.poll()
        if code is not None:
            config.clear_state()
            tail = "\n".join(tail_file(log, 12))
            raise SystemExit(f"basalt exited during startup (code {code}). Log {log}:\n{tail}")
        health = get_health(cfg, timeout=1.0)
        if health and health.get("loaded"):
            if not quiet:
                print(
                    f"ready: {health.get('model')} loaded, ctx {health.get('max_context')} - "
                    f"pid {proc.pid} - {config.health_base(cfg)}/v1"
                )
            return 0
        if health and not quiet:
            pct = health.get("percent")
            msg = f"loading {health.get('model')}" + (f" {pct}%" if pct is not None else "")
            if msg != last:
                print("  " + msg, flush=True)
                last = msg
        time.sleep(1.5)
    raise SystemExit(f"server did not report loaded within {timeout:g}s - see {log}")


def stop(cfg: dict, timeout: float = 20.0, quiet: bool = False) -> int:
    state = config.load_state()
    pid = state.get("pid")
    if pid and sysutil.pid_alive(int(pid)):
        gone = sysutil.terminate_tree(int(pid), timeout=timeout)
        config.clear_state()
        if not quiet:
            print("stopped" if gone else f"could not stop pid {pid}")
        return 0 if gone else 1
    if pid:
        config.clear_state()
    if get_health(cfg) is not None:
        if not quiet:
            print(
                f"not started by bman (no state file), but something answers on {config.health_base(cfg)} "
                "- leaving it alone"
            )
        return 1
    if not quiet:
        print("not running")
    return 0


def is_running(cfg: dict) -> bool:
    state = config.load_state()
    pid = state.get("pid")
    if pid and sysutil.pid_alive(int(pid)):
        return True
    return get_health(cfg) is not None


def status(cfg: dict) -> dict:
    state = config.load_state()
    pid = int(state["pid"]) if state.get("pid") else None
    alive = bool(pid and sysutil.pid_alive(pid))
    health = get_health(cfg)
    engine_dir = state.get("engine_dir") or ""
    if not engine_dir:
        try:
            engine_dir = config.active_engine_dir(cfg)
        except SystemExit:
            engine_dir = ""
    version = None
    if engine_dir and os.path.isdir(engine_dir):
        version = engine_version(engine_dir)
    return {
        "pid": pid,
        "started": state.get("started"),
        "process_alive": alive,
        "health": health,
        "running": bool(alive or health),
        "loaded": bool(health and health.get("loaded")),
        "engine_dir": engine_dir,
        "engine_version": version,
        "urls": urls(cfg),
        "gpu": sysutil.gpu_info(),
        "log": config.log_path(),
        "config_path": config.config_path(),
    }
