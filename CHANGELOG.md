# Changelog

All notable changes to basalt-manager (bman / Basalt Manager) are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions use
[Semantic Versioning](https://semver.org/).

## [1.0.0] — 2026-12-18

First public release. MIT licensed.

### Desktop app — Basalt Manager
- Native egui/eframe window (`basalt-manager`, also `bman ui`) for Windows and Linux.
- **Dashboard**: Start / Stop / Restart buttons, Open web UI, process + model + context, API /
  Web UI / LAN endpoints, live GPU usage and VRAM bar (status refreshes every 2 s).
- **Engine**: check latest GitHub release, install latest or a specific tag, switch between
  installed engine versions; downloads verify sha256, extract, run `uv sync` and `basalt doctor`.
- **Models**: installed `.basalt` packs with Use / Remove; Hugging Face catalog fetch (searchable)
  with per-file Download, progress bar and sha256 verification against the published LFS checksum.
- **Settings**: API port + listen address, web UI port/address and auto-open browser, model alias,
  max context / kv / ple-io, engine + models directories, active pack; Save or Save & restart.
- **Logs**: live tail of the server log. First run without a config shows a setup form.
- Long jobs run on worker threads with a job log, so the window never blocks.

### CLI — bman
- Engine: `upgrade`/`install`, `check` (exit 2 when an update exists), `versions`, `use VER`.
- Models: `model list [--remote]`, `model install <owner/repo|URL|pack> [--file] [--use]`,
  `model use`, `model remove [--yes] [--force]` (active pack protected, `.basalt` inside
  `models_dir` only).
- Server: detached `start [--no-wait]`, `stop`, `restart`, `status [--json]`,
  `monitor [--once] [--check-updates]`, `logs [-n] [-f]`, `open`.
- Config: `config [show|get|set|unset]`, `port [N]`, `webui [--port P|same] [--host H]
  [--open|--no-open]` — a running server restarts automatically when a key affects it.
- `init`, `doctor`; JSON config shared with the GUI (Windows `%APPDATA%`, Linux `~/.config`),
  `--config FILE` / `BASALT_MANAGER_CONFIG` / `BASALT_MANAGER_STATE_DIR` overrides.

### Engine integration
- Release archives from `jesdga95/basalt` GitHub releases (zip on Windows, tar.gz on Linux, path
  traversal rejected), router config v2 generation (`serve.json`), `/health` wait with load
  progress, LAN URL detection, `nvidia-smi` summaries.
- 256k-context sweet spot documented: `max-context: 262144`, `kv: int8`, `ple-io: ram`.

### Fixed / hardened (during 0.1 development)
- Windows: detached spawn uses `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` and clears handle
  inheritance so `bman start | …` returns when the model is ready instead of hanging.
- Windows: child console windows hidden (`CREATE_NO_WINDOW`) so the GUI's status poll no longer
  flashes console windows; engine version cached.
- Windows: canonical paths are displayed without the `\\?\` prefix.

### Tests
- 36 unit tests + 4 CLI integration tests (Windows and Linux); `cargo clippy --all-targets -- -D
  warnings` clean; CI on ubuntu-latest and windows-latest.

## Unreleased

- _(nothing yet)_

[1.0.0]: https://github.com/Pikachuz42/basalt-manager/releases/tag/v1.0.0
