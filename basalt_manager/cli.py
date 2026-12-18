"""Command line interface for basalt-manager (bman)."""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
import urllib.error
import webbrowser

from . import __version__, config, releases, server, sysutil, upgrade

APP = "bman"


# --------------------------------------------------------------------------- output helpers

def _color_enabled() -> bool:
    return sys.stdout.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb"


def _c(text: str, code: str) -> str:
    return f"\033[{code}m{text}\033[0m" if _color_enabled() else text


def ok(text: str) -> str:
    return _c(text, "32")


def warn(text: str) -> str:
    return _c(text, "33")


def err(text: str) -> str:
    return _c(text, "31")


def dim(text: str) -> str:
    return _c(text, "2")


def gpu_line(g: dict) -> str:
    parts = [g.get("name") or "GPU"]
    used, total = g.get("vram_used_mib"), g.get("vram_total_mib")
    if used is not None and total is not None:
        parts.append(f"vram {used / 1024:.1f}/{total / 1024:.1f} GiB")
    if g.get("util_pct") is not None:
        parts.append(f"util {g['util_pct']:.0f}%")
    if g.get("power_w") is not None:
        parts.append(f"{g['power_w']:.0f} W")
    if g.get("temp_c") is not None:
        parts.append(f"{g['temp_c']:.0f} C")
    return "  ".join(parts)


def args_summary(cfg: dict) -> str:
    ea = cfg.get("engine_args") or {}
    return " ".join(f"{k}={v}" for k, v in ea.items())


def status_block(st: dict, cfg: dict) -> list[str]:
    ver = releases.version_str(st["engine_version"]) if st.get("engine_version") else "not installed"
    out = [f"Basalt {ver}" + dim(f"  |  engine: {st.get('engine_dir') or '-'}")]
    if st["process_alive"]:
        out.append(f"  process  {ok('running')}  pid {st['pid']}" + (f"  since {st['started']}" if st.get("started") else ""))
    elif st.get("health"):
        out.append(f"  process  {warn('answering')}  (not tracked by bman - no state file)")
    else:
        out.append(f"  process  {err('stopped')}" + dim("  (start: bman start)"))
    h = st.get("health")
    if h:
        state = "loaded" if h.get("loaded") else ("loading..." if h.get("loading") else "not loaded")
        out.append(f"  model    {h.get('model')}  {state}  ctx {h.get('max_context')}  " + dim(args_summary(cfg)))
    elif st["process_alive"]:
        out.append("  model    loading...")
    u = st["urls"]
    out.append(f"  api      {u['api']}")
    out.append(f"  ui       {u['ui']}")
    if u["lan"]:
        out.append("  lan      " + "  ".join(u["lan"]))
    if st.get("gpu"):
        out.append("  gpu      " + gpu_line(st["gpu"]))
    out.append(dim(f"  log      {st['log']}"))
    return out


# --------------------------------------------------------------------------- commands

def cmd_init(args) -> int:
    path = args.config or config.config_path()
    cfg = config.load_config(path, required=False)

    def default_data_dir() -> str:
        if sysutil.IS_WINDOWS:
            base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
            return os.path.join(base, "basalt-manager")
        base = os.environ.get("XDG_DATA_HOME") or os.path.join(os.path.expanduser("~"), ".local", "share")
        return os.path.join(base, "basalt-manager")

    engines_dir = args.engines_dir or cfg.get("engines_dir") or ""
    engine_dir = args.engine_dir or cfg.get("engine_dir") or ""
    models_dir = args.models_dir or cfg.get("models_dir") or ""
    model_pack = args.model_pack or cfg.get("model_pack") or ""

    if engine_dir and not engines_dir:
        engines_dir = os.path.dirname(os.path.abspath(engine_dir))
    if not engines_dir:
        engines_dir = os.path.join(default_data_dir(), "engines")
    engines_dir = os.path.abspath(os.path.expanduser(engines_dir))
    engines_dir = os.path.normpath(engines_dir)

    if engine_dir:
        engine_dir = os.path.normpath(os.path.abspath(os.path.expanduser(engine_dir)))
    else:
        inst = upgrade.installed_engines(engines_dir)
        engine_dir = inst[0][2] if inst else ""

    if model_pack and os.path.isabs(model_pack):
        model_pack = os.path.normpath(os.path.expanduser(model_pack))
        if not args.models_dir and not cfg.get("models_dir"):
            models_dir = os.path.dirname(model_pack)
    if not models_dir:
        models_dir = os.path.join(default_data_dir(), "models")
    models_dir = os.path.normpath(os.path.abspath(os.path.expanduser(models_dir)))

    if not model_pack:
        raise SystemExit(
            "model pack is missing - pass --model-pack <file.basalt> (relative to --models-dir, or an absolute path)"
        )

    engine_args = dict(cfg.get("engine_args") or {})
    if args.kv is not None:
        engine_args["kv"] = args.kv
    if args.context is not None:
        engine_args["max-context"] = int(args.context)
    if args.ple_io is not None:
        engine_args["ple-io"] = args.ple_io

    cfg.update(
        {
            "engines_dir": engines_dir,
            "engine_dir": engine_dir,
            "models_dir": models_dir,
            "model_pack": model_pack,
            "model_alias": args.alias or cfg.get("model_alias") or "qwen4",
            "host": args.host or cfg.get("host") or "0.0.0.0",
            "port": int(args.port if args.port is not None else (cfg.get("port") or 8080)),
            "engine_args": engine_args,
        }
    )
    saved = config.save_config(cfg, path)
    print(ok("wrote " + saved))
    for key in ("engines_dir", "engine_dir", "models_dir", "model_pack", "model_alias", "host", "port"):
        print(f"  {key:12s} {cfg.get(key) or dim('(not set)')}")
    print(f"  {'engine_args':12s} " + json.dumps(cfg["engine_args"]))
    if not cfg.get("engine_dir"):
        print(warn("no engine installed yet - run: bman upgrade"))
    return 0


def cmd_status(args) -> int:
    cfg = config.load_config(args.config)
    st = server.status(cfg)
    if args.json:
        print(json.dumps(st, indent=2, default=str))
        return 0
    for line in status_block(st, cfg):
        print(line)
    return 0


def cmd_start(args) -> int:
    cfg = config.load_config(args.config)
    if args.foreground:
        engine_dir = config.active_engine_dir(cfg)
        serve_cfg = server.generate_serve_config(cfg, engine_dir)
        serve_path = config.serve_config_path()
        os.makedirs(os.path.dirname(serve_path), exist_ok=True)
        with open(serve_path, "w", encoding="utf-8") as f:
            json.dump(serve_cfg, f, indent=2)
        cmd = [sysutil.engine_binary(engine_dir), "serve", "--config", serve_path] + [str(a) for a in (cfg.get("extra_args") or [])]
        print(dim("running: " + " ".join(cmd)))
        try:
            return subprocess.call(cmd, cwd=engine_dir, env=server.build_env(cfg))
        except KeyboardInterrupt:
            return 130
    rc = server.start(cfg, wait=not args.no_wait, timeout=args.timeout)
    if rc == 0 and not args.no_wait:
        for line in status_block(server.status(cfg), cfg):
            print(line)
    return rc


def cmd_stop(args) -> int:
    cfg = config.load_config(args.config)
    return server.stop(cfg, timeout=args.timeout)


def cmd_restart(args) -> int:
    cfg = config.load_config(args.config)
    server.stop(cfg, quiet=True)
    rc = server.start(cfg, wait=True, timeout=args.timeout)
    if rc == 0:
        for line in status_block(server.status(cfg), cfg):
            print(line)
    return rc


def cmd_logs(args) -> int:
    path = config.log_path()
    if not os.path.exists(path):
        print(warn(f"no log yet: {path}"))
        return 0
    for line in server.tail_file(path, args.lines):
        print(line)
    if not args.follow:
        return 0
    try:
        with open(path, "rb") as f:
            while True:
                where = f.tell()
                chunk = f.read()
                if chunk:
                    sys.stdout.write(chunk.decode("utf-8", "replace"))
                    sys.stdout.flush()
                else:
                    if os.path.getsize(path) < where:  # truncated
                        f.seek(0)
                    time.sleep(0.5)
    except KeyboardInterrupt:
        print()
    return 0


def _monitor_frame(cfg: dict, update_note: str | None) -> str:
    lines = []
    lines.append(f"Basalt monitor  {time.strftime('%H:%M:%S')}   " + dim("(Ctrl+C to quit)") + (f"   {warn(update_note)}" if update_note else ""))
    lines.append("-" * 72)
    st = server.status(cfg)
    lines.extend(status_block(st, cfg))
    lines.append("-" * 72)
    tail = server.tail_file(config.log_path(), 6)
    lines.append(dim("last log lines"))
    lines.extend(tail or [dim("(empty)")])
    return "\n".join(lines)


def cmd_monitor(args) -> int:
    cfg = config.load_config(args.config)
    update_note = None
    update_checked = 0.0
    renew = 600.0
    try:
        while True:
            if args.check_updates and (time.time() - update_checked > renew or update_checked == 0.0):
                update_checked = time.time()
                try:
                    info = releases.release_info(releases.latest_release(cfg.get("github_repo") or config.DEFAULT_GITHUB_REPO))
                    cur = server.engine_version(config.active_engine_dir(cfg))
                    if info["version"] and (cur is None or info["version"] > cur):
                        update_note = f"update {info['tag']} available - run: bman upgrade"
                except Exception:  # noqa: BLE001 - offline is fine for a monitor
                    pass
            if args.once:
                print(_monitor_frame(cfg, update_note))
                return 0
            if sys.stdout.isatty():
                sys.stdout.write("\033[2J\033[H")
            print(_monitor_frame(cfg, update_note))
            print()
            time.sleep(max(0.2, args.interval))
    except KeyboardInterrupt:
        print()
        return 0


def cmd_check(args) -> int:
    cfg = config.load_config(args.config)
    repo = cfg.get("github_repo") or config.DEFAULT_GITHUB_REPO
    try:
        info = releases.release_info(releases.latest_release(repo))
    except urllib.error.HTTPError as exc:
        msg = f"GitHub API error {exc.code}"
        if exc.code == 403:
            msg += " (rate limited - set GITHUB_TOKEN to raise the limit)"
        print(err(msg), file=sys.stderr if not args.json else sys.stdout)
        return 1
    except Exception as exc:  # noqa: BLE001
        print(err(f"could not check for updates: {exc}"), file=sys.stdout)
        return 1
    cur = None
    try:
        cur = server.engine_version(config.active_engine_dir(cfg))
    except SystemExit:
        pass
    has_update = bool(info["version"] and (cur is None or info["version"] > cur))
    if args.json:
        print(json.dumps({"current": releases.version_str(cur) if cur else None, "latest": info["tag"], "update_available": has_update, "published_at": info["published_at"], "url": info["html_url"]}, indent=2))
    else:
        print(f"installed: {releases.version_str(cur) if cur else '(none)'}")
        print(f"latest:    {info['tag']}  ({info['published_at'][:10]})")
        asset = releases.select_asset(info["assets"], info["version"], sysutil.platform_tag())
        print(f"asset:     {asset['name'] if asset else '(none for ' + sysutil.platform_tag() + ')'}")
        if has_update:
            print(warn("update available - run: bman upgrade"))
        else:
            print(ok("up to date"))
    return 2 if has_update else 0


def _downloader():
    state = {"last": 0.0}

    def progress(done: int, total: int) -> None:
        now = time.time()
        if now - state["last"] < 0.5 and done != total:
            return
        state["last"] = now
        mb = done / (1024 * 1024)
        text = f"  downloading {mb:7.1f} MiB"
        if total:
            text += f" / {total / (1024 * 1024):.1f} MiB ({done * 100 / total:.0f}%)"
        sys.stdout.write("\r" + text + ("\n" if total and done >= total else ""))
        sys.stdout.flush()

    return progress


def cmd_upgrade(args) -> int:
    cfg = config.load_config(args.config)
    try:
        active_before = config.active_engine_dir(cfg)
        cur = server.engine_version(active_before)
    except SystemExit:
        active_before, cur = None, None
    was_running = server.is_running(cfg)
    if was_running:
        print("server is running - it will be restarted on the new engine" if not args.no_restart else "server is running - it will be left on the old engine until you restart it")

    try:
        info, target = upgrade.install_release(cfg, version=args.version, log=print, progress=_downloader())
    except urllib.error.HTTPError as exc:
        print(err(f"GitHub API error {exc.code} {exc.reason}"), file=sys.stderr)
        return 1
    except urllib.error.URLError as exc:
        print(err(f"network error: {exc.reason}"), file=sys.stderr)
        return 1

    newv = info["version"]
    if not args.version and cur and newv <= cur and not args.force and target == active_before:
        print(ok(f"already on the latest engine ({releases.version_str(cur)})"))
        return 0
    cfg["engine_dir"] = target
    config.save_config(cfg, args.config)
    print(ok(f"active engine -> {target}"))
    if was_running and not args.no_restart and cfg.get("restart_on_upgrade", True):
        print("restarting on the new engine...")
        server.stop(cfg, quiet=True)
        rc = server.start(cfg, wait=True)
        if rc != 0:
            return rc
        for line in status_block(server.status(cfg), cfg):
            print(line)
    return 0


def cmd_versions(args) -> int:
    cfg = config.load_config(args.config)
    root = upgrade.engines_root(cfg)
    inst = upgrade.installed_engines(root)
    try:
        active = os.path.normpath(config.active_engine_dir(cfg))
    except SystemExit:
        active = ""
    if args.json:
        print(json.dumps([{"version": vs, "path": p, "active": os.path.normpath(p) == active} for _, vs, p in inst], indent=2))
        return 0
    print(f"engines in {root}")
    if not inst:
        print(dim("  (none installed - run: bman upgrade)"))
        return 0
    for _, vs, p in inst:
        mark = ok("*") if os.path.normpath(p) == active else " "
        print(f"  {mark} {vs:10s} {p}")
    return 0


def cmd_use(args) -> int:
    cfg = config.load_config(args.config)
    root = upgrade.engines_root(cfg)
    inst = upgrade.installed_engines(root)
    want = releases.parse_version(args.version)
    hit = next((item for item in inst if want and item[0] == want), None)
    if not hit:
        known = ", ".join(vs for _, vs, _ in inst) or "none"
        print(err(f"version {args.version} is not installed under {root} (installed: {known})"))
        return 1
    was_running = server.is_running(cfg)
    cfg["engine_dir"] = hit[2]
    config.save_config(cfg, args.config)
    print(ok(f"active engine -> {hit[2]} ({hit[1]})"))
    if was_running and not args.no_restart:
        server.stop(cfg, quiet=True)
        return server.start(cfg, wait=True)
    if was_running:
        print(warn("server still runs the old engine until you: bman restart"))
    return 0


def cmd_doctor(args) -> int:
    cfg = config.load_config(args.config, required=False)
    problems = 0

    def line(level: str, name: str, message: str) -> None:
        nonlocal problems
        mark = {"ok": ok("[ok]"), "warn": warn("[!!]"), "bad": err("[XX]")}[level]
        if level == "bad":
            problems += 1
        print(f"{mark} {name:14s} {message}")

    path = args.config or config.config_path()
    if not os.path.exists(path):
        line("bad", "config", f"missing at {path} - run: bman init")
    else:
        line("ok", "config", path)

    try:
        tag = sysutil.platform_tag()
        line("ok", "platform", f"{tag}, python {sys.version.split()[0]}")
    except RuntimeError as exc:
        line("bad", "platform", str(exc))

    engine_dir = ""
    try:
        engine_dir = config.active_engine_dir(cfg)
        ver = server.engine_version(engine_dir)
        line("ok", "engine", f"{releases.version_str(ver) if ver else '?'} at {engine_dir}")
    except SystemExit as exc:
        line("bad", "engine", str(exc))

    try:
        mp = config.model_path(cfg)
        if os.path.exists(mp):
            size = os.path.getsize(mp) / (1024 ** 3)
            line("ok", "model", f"{mp} ({size:.1f} GiB)")
        else:
            line("bad", "model", f"missing: {mp}")
    except SystemExit as exc:
        line("bad", "model", str(exc))

    line("ok" if os.path.exists(os.path.join(engine_dir, ".venv")) else "warn", "venv", "uv sync done in engine dir" if engine_dir and os.path.exists(os.path.join(engine_dir, ".venv")) else "no .venv yet - run: uv sync in the engine dir")

    import shutil as _shutil

    uv = _shutil.which("uv")
    line("ok" if uv else "warn", "uv", uv or "not on PATH - needed to install/upgrade engines (https://docs.astral.sh/uv)")

    st = server.status(cfg)
    port = int(cfg.get("port", 8080))
    if st["process_alive"]:
        line("ok", "server", f"running pid {st['pid']} on {config.health_base(cfg)}" + (f", {st['health'].get('model')} loaded" if st.get("health") else ""))
    elif st.get("health"):
        line("warn", "port", f"answered by a process not started by bman on {config.health_base(cfg)}")
    else:
        line("ok", "port", f"{port} is free (server stopped)")

    if st.get("gpu"):
        line("ok", "gpu", gpu_line(st["gpu"]))
    else:
        line("warn", "gpu", "nvidia-smi not found")

    try:
        repo = cfg.get("github_repo") or config.DEFAULT_GITHUB_REPO
        releases.fetch_json(f"{releases.API}/repos/{repo}", timeout=8)
        line("ok", "github", f"reachable ({repo})")
    except Exception as exc:  # noqa: BLE001
        line("warn", "github", f"release check failed: {exc}")

    print()
    print(ok("no problems found") if problems == 0 else err(f"{problems} problem(s) found"))
    return 0 if problems == 0 else 1


def cmd_open(args) -> int:
    cfg = config.load_config(args.config)
    url = server.urls(cfg)["ui"]
    print(f"opening {url}")
    try:
        webbrowser.open(url)
        return 0
    except Exception as exc:  # noqa: BLE001
        print(warn(f"could not open a browser ({exc}); url: {url}"))
        return 1


def cmd_config(args) -> int:
    path = args.config or config.config_path()
    print(dim(f"config file: {path}"))
    print(dim(f"state dir:   {config.state_dir()}"))
    if not os.path.exists(path):
        print(warn("(no config yet - run: bman init)"))
        return 1
    cfg = config.load_config(path)
    print(json.dumps(cfg, indent=2))
    return 0


# --------------------------------------------------------------------------- parser

def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog=APP,
        description="Start, monitor and upgrade the Basalt local LLM engine (Windows / Linux).",
    )
    p.add_argument("--version", action="version", version=f"basalt-manager {__version__}")
    p.add_argument("--config", default=None, help="config file (default: platform config dir, or $BASALT_MANAGER_CONFIG)")
    sub = p.add_subparsers(dest="command")

    s = sub.add_parser("init", help="write a config file")
    s.add_argument("--engines-dir", help="folder holding basalt-vX.Y.Z-<platform> engine folders")
    s.add_argument("--engine-dir", help="engine folder to use (default: newest installed under --engines-dir)")
    s.add_argument("--models-dir", help="folder holding .basalt model packs")
    s.add_argument("--model-pack", help="model pack file name (under --models-dir) or absolute path")
    s.add_argument("--alias", help="model alias served by basalt (default qwen4)")
    s.add_argument("--host", help="listen address (default 0.0.0.0; 127.0.0.1 = local only)")
    s.add_argument("--port", type=int, help="listen port (default 8080)")
    s.add_argument("--kv", help="KV cache format (default int8)")
    s.add_argument("--context", type=int, help="max-context in tokens (default 262144)")
    s.add_argument("--ple-io", help="n-gram table mode: direct | ram (default ram)")
    s.set_defaults(func=cmd_init)

    s = sub.add_parser("start", help="start the server in the background and wait until the model is loaded")
    s.add_argument("--no-wait", action="store_true", help="return right after launching, without waiting for /health")
    s.add_argument("--timeout", type=float, default=None, help="startup timeout in seconds")
    s.add_argument("--foreground", action="store_true", help="run the server in this terminal (no background process)")
    s.set_defaults(func=cmd_start)

    s = sub.add_parser("stop", help="stop the server started by bman")
    s.add_argument("--timeout", type=float, default=20.0, help="seconds to wait for the process to exit")
    s.set_defaults(func=cmd_stop)

    s = sub.add_parser("restart", help="stop and start the server")
    s.add_argument("--timeout", type=float, default=None)
    s.set_defaults(func=cmd_restart)

    s = sub.add_parser("status", help="show process, model, URLs, GPU and log location")
    s.add_argument("--json", action="store_true", help="machine readable output")
    s.set_defaults(func=cmd_status)

    s = sub.add_parser("monitor", help="live view: status, GPU, recent log lines, optional update notices")
    s.add_argument("--interval", type=float, default=3.0, help="refresh seconds (default 3)")
    s.add_argument("--once", action="store_true", help="print one frame and exit")
    s.add_argument("--check-updates", action="store_true", help="also poll GitHub for newer releases every 10 minutes")
    s.set_defaults(func=cmd_monitor)

    s = sub.add_parser("logs", help="show the server log")
    s.add_argument("-n", "--lines", type=int, default=30, help="lines to print first (default 30)")
    s.add_argument("-f", "--follow", action="store_true", help="keep following new output")
    s.set_defaults(func=cmd_logs)

    s = sub.add_parser("check", help="check GitHub for a newer engine release (exit 2 when one is available)")
    s.add_argument("--json", action="store_true")
    s.set_defaults(func=cmd_check)

    s = sub.add_parser("upgrade", aliases=["install"], help="download and activate the latest (or a given) release")
    s.add_argument("--version", default=None, help="release tag to install, e.g. v0.8.0 or 0.8.0 (default: latest)")
    s.add_argument("--force", action="store_true", help="reinstall / switch even when already on that version")
    s.add_argument("--no-restart", action="store_true", help="do not restart a running server on the new engine")
    s.set_defaults(func=cmd_upgrade)

    s = sub.add_parser("versions", help="list installed engines")
    s.add_argument("--json", action="store_true")
    s.set_defaults(func=cmd_versions)

    s = sub.add_parser("use", help="switch to another installed engine version")
    s.add_argument("version", help="e.g. 0.8.0 or v0.8.0")
    s.add_argument("--no-restart", action="store_true", help="do not restart a running server")
    s.set_defaults(func=cmd_use)

    sub.add_parser("doctor", help="check config, engine, model, uv, GPU and GitHub reachability").set_defaults(func=cmd_doctor)
    sub.add_parser("open", help="open the web UI in the default browser").set_defaults(func=cmd_open)
    sub.add_parser("config", help="show the active config file and its values").set_defaults(func=cmd_config)
    return p


def main(argv=None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if not getattr(args, "command", None):
        parser.print_help()
        return 0
    try:
        return int(args.func(args) or 0)
    except KeyboardInterrupt:
        print()
        return 130
