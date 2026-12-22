# bman — Basalt Manager

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![CI](https://github.com/Pikachuz42/basalt-manager/actions/workflows/ci.yml/badge.svg)](https://github.com/Pikachuz42/basalt-manager/actions/workflows/ci.yml)
![platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux-lightgrey)

An open-source desktop app and CLI to install, upgrade, serve and manage the
[Basalt](https://github.com/jesdga95/basalt) local LLM engine on **Windows and Linux** (RTX 50 / Blackwell).
Released under the [MIT license](LICENSE).

`bman` installs and upgrades the engine, downloads and verifies compatible model packs, runs the server detached, watches it, and changes ports / web UI / engine settings — all from one Rust binary with no runtime dependencies. The same crate builds **Basalt Manager**, a native desktop app (egui) with the same features in a window.

```
$ bman status
Basalt v0.8.0  |  engine: D:\basalt\basalt-v0.8.0-windows-x64
  process  running  pid 12480  since 2026-12-18T13:12:40
  model    qwen4  loaded  ctx 262144  kv=int8 max-context=262144 ple-io=ram
  api      http://127.0.0.1:8080/v1
  ui       http://127.0.0.1:8080/
  lan      http://192.168.1.50:8080
  gpu      NVIDIA GeForce RTX 5090  vram 23.4/31.8 GiB  util 16%  228 W  39 C
  log      C:\Users\Nawin\AppData\Local\basalt-manager\logs\server.log
```

## Download (prebuilt binaries)

Grab the latest release from the [Releases page](https://github.com/Pikachuz42/basalt-manager/releases/latest).
No installer and no runtime needed — the archives contain self-contained executables:

| Asset | Contents |
| --- | --- |
| `basalt-manager-vX.Y.Z-windows-x64.zip` | `basalt-manager.exe` (desktop app) + `bman.exe` (CLI) |
| `basalt-manager-vX.Y.Z-linux-x64.tar.gz` | `basalt-manager` (desktop app) + `bman` (CLI) |
| `SHA256SUMS.txt` | SHA-256 checksums of the assets |

Windows: unzip anywhere, put the folder on `PATH`, double-click `basalt-manager.exe` or run `bman` from a terminal.
Linux: extract, `install -m 755 bman basalt-manager ~/.local/bin/`. The Linux binaries are built on Ubuntu 26.04
(glibc 2.43) — on older distros build from source (see below).

## Desktop app (LLMEM)

```sh
cargo build --release
./target/release/basalt-manager        # Windows: target\release\basalt-manager.exe
bman ui                                 # or launch it from the CLI binary
```

![LLMEM dashboard with a model ready](docs/screenshot-dashboard.png)

A resizable window (Windows / Linux — WSL2 works via WSLg), usable down to 480×420, dark by default with Light and System themes. Five pages:

* **Dashboard** — the loaded model and its state, the local API address with **Copy API**, *Open web UI*, *Restart* and *Stop* (or *Start server*), GPU VRAM / load / temperature / power, and network addresses under server details. Live status refreshes every 2 s.
* **Engine** — running and next-start versions, installed engine folders with **Use…** to switch, *Check latest* (GitHub) and install it or a typed tag. Installing does not restart the server. Installs verify sha256, extract, run `uv sync` + `doctor`.
* **Models** — *Installed* packs with format and size, **Use** and **Remove…** (the running and next-start packs are protected). *Discover* loads the Hugging Face catalog of `hf_author` (searchable); **Review…** a file to download it. Downloads are verified against the published LFS sha256; an already-present file with the right size is verified, not re-downloaded.
* **Settings** — theme, API port/listen address, web UI port/address + auto-open browser, model alias, max context / KV / ple-io, engine, models and pack paths. *Save for later*, *Apply with restart* or *Reload from disk*.
* **Logs** — live server log with search and pause.

Long operations run on worker threads, so the window never blocks; model downloads show progress in a strip at the bottom. The GUI reads/writes exactly the same config and state files as the CLI, so `bman` and the app can be used interchangeably. First launch with no config file shows a setup form.

| Installed packs | Model catalog |
| --- | --- |
| ![Installed model packs](docs/screenshot-installed.png) | ![Model catalog](docs/screenshot-models.png) |

| Settings | Narrow window, light theme |
| --- | --- |
| ![Settings page](docs/screenshot-settings.png) | ![Narrow window in the light theme](docs/screenshot-narrow.png) |

Screenshots are from a source build with sample data: the engine, GPU readings and catalog entries are made up. The v1.0.0 release downloads still have the previous interface.

### Known issues

These affect the desktop app built from `main`, in unusual cases.

* **A server that has just exited can look ready for a moment.** If the replacement dies right after answering during a restart or switch, the app keeps **Restore**, but the Dashboard can show Ready and **Copy API** until the next status check, about 1.5 seconds later. The copied address will not work.
* **Removing a pack can delete the one selected or in use** when the models folder is reachable by two different paths, for example mounted twice with a Linux bind mount. The same may happen on Windows if the saved pack name ends with a dot (found by reading the code, not run). In such a setup, check which pack is selected and running before you confirm a removal.

## Build from source

Requires Rust (any recent stable) to build. Then:

```sh
cargo install --path . --bins      # installs bman + basalt-manager into ~/.cargo/bin
# or: cargo build --release        ->  target/release/bman(.exe), basalt-manager(.exe)
```

Copy `bman` / `basalt-manager` anywhere on your `PATH`.

Also on PATH at run time: `uv` (needed by engine install/upgrade to build the engine venv) and `nvidia-smi` (for GPU info in `status` / `monitor`).

## Quick start

```sh
bman init --engines-dir D:\basalt --models-dir D:\basalt\models --port 8080
bman doctor                       # config, engine, model, uv, gpu, GitHub
bman upgrade                      # download + verify + extract the latest engine release
bman model install jesdga/Qwen4-35B-A3B-Basalt --file NVFP4 --use
bman start                        # detached; waits until the model is loaded
```

Or start from an existing engine/model directory you already have:

```sh
bman init --engine-dir D:/basalt/basalt-v0.8.0-windows-x64 \
          --models-dir D:/basalt/models \
          --model-pack Qwen4-35B-A3B-NVFP4.basalt \
          --context 262144 --kv int8 --ple-io ram
```

## Commands

| Command | What it does |
| --- | --- |
| `bman init [...]` | Write a config file (`--force` to overwrite). Flags: `--engines-dir --engine-dir --models-dir --model-pack --alias --host --port --kv --context --ple-io` |
| `bman start [--no-wait] [--timeout S]` | Start the engine detached, wait for `/health` `loaded: true`, print the URL |
| `bman stop [--timeout S]` | Stop the server **this tool started** (state file); leaves foreign servers alone |
| `bman restart` | stop + start |
| `bman status [--json]` | Process, model, context, URLs (local + LAN), GPU, log path |
| `bman monitor [--interval S] [--once] [--check-updates]` | Live view of the above + last log lines (+ GitHub update notices) |
| `bman logs [-n N] [-f]` | Server log tail, `-f` to follow |
| `bman check [--json]` | Compare installed vs latest release; **exit 2** when an update is available |
| `bman upgrade` / `bman install` | Download, sha-verify, extract the latest release, run `uv sync` + `doctor`, set it active, restart if running. `--version TAG`, `--force`, `--no-restart` |
| `bman versions [--json]` | Installed engine folders for this platform |
| `bman use <ver> [--no-restart]` | Switch to another installed engine version |
| `bman doctor` | Check config, engine binary + `basalt doctor`, model pack, `uv`, GPU, GitHub reachability |
| `bman open` | Open the web UI in the default browser |
| `bman ui` | Open the desktop app (Basalt Manager GUI) |
| `bman config [show]` | Print the effective config |
| `bman config get KEY` | Read a dotted key, e.g. `port`, `engine_args.kv`, `web.port` |
| `bman config set KEY VALUE [--no-restart]` | Write a dotted key (JSON/bool/number aware); restarts a running server when the key affects it |
| `bman config unset KEY [--no-restart]` | Remove a key |
| `bman port [N] [--no-restart]` | Show or change the API port (restarts a running server, prints the new URLs) |
| `bman webui [--port P\|same] [--host H] [--open\|--no-open] [--no-restart]` | Show or change web UI options (own port / listen address / auto-open browser) |
| `bman model list [--remote] [-q Q] [--limit N] [--json]` | Installed packs in `models_dir`; `--remote` adds the Hugging Face catalog |
| `bman model install <owner/repo\|URL\|pack> [--file F] [--alias A] [--use] [--no-verify] [--no-restart]` | Download a compatible `.basalt` pack, verify sha256 against the HF LFS checksum, optionally activate it |
| `bman model use <pack> [--alias A] [--no-restart]` | Make an installed pack the active model (restarts a running server) |
| `bman model remove <pack> [--yes] [--force]` | Delete a pack from `models_dir`; refuses the active pack unless `--force` |

Global: `--config FILE` (or env `BASALT_MANAGER_CONFIG`) overrides the config path.

## Model packs

`bman model list --remote` queries the Hugging Face API for the author set in `hf_author`
(default `jesdga`) and shows every Basalt repo with its `.basalt` files and sizes.

```sh
$ bman model list --remote --limit 3
Installed packs in D:\basalt\models
  * Qwen4-35B-A3B-NVFP4.basalt           32.02 GiB   active (alias qwen4)

Available on Hugging Face (jesdga)
  jesdga/Qwen3.8-Flash-Next-Basalt   (8138160 downloads, 203 likes)
      Qwen3.8-FN-NVFP4-DQ6_K.basalt              122.64 GiB
      ...
```

Installing is ambiguity-safe: when a repo has several files you must pick with `--file`
(exact name or unique substring, e.g. `--file NVFP4`). The download streams to
`models_dir/<file>.part`, is renamed on success, its SHA-256 is compared to the LFS checksum
published by Hugging Face (`--no-verify` skips), and free disk space is checked first. An
existing file with the expected size is not downloaded again — only verified. Set `HF_TOKEN`
for gated/private repos.

Removal only touches `.basalt` files inside `models_dir`, asks for confirmation on a TTY
(`--yes` in scripts), and refuses the currently active pack unless `--force`.

## Changing port and web UI

```sh
bman port 8085              # API moves to :8085; a running server is restarted; new URLs printed
bman webui --port 8095      # serve the web page on its own port (API stays 8080)
bman webui --port same      # back to one port for API + UI
bman webui --host 0.0.0.0 --open   # expose the page on the LAN and open a browser on load
bman webui                  # show api/ui/ui_lan URLs
```

These are sugar over `bman config set port / web.port / web.host / web.open`, so `--config FILE`
and `BASALT_MANAGER_CONFIG` work the same, and you can inspect the result in `status`, the
generated `serve.json`, or with `bman status --json` (`urls.api`, `urls.ui`, `urls.lan`, `urls.ui_lan`).

## Config file

JSON, at

* Windows: `%APPDATA%\basalt-manager\config.json`
* Linux: `$XDG_CONFIG_HOME|~/.config/basalt-manager/config.json`
* overridden by `--config FILE` or `BASALT_MANAGER_CONFIG`

State (state file, generated `serve.json`, `logs/server.log`) lives under
`%LOCALAPPDATA%\basalt-manager` / `$XDG_STATE_HOME|~/.local/state/basalt-manager`
(override: `BASALT_MANAGER_STATE_DIR`).

| Key | Default | Meaning |
| --- | --- | --- |
| `engines_dir` | `""` | Where engine folders (`basalt-vX.Y.Z-<platform-tag>`) live |
| `engine_dir` | `""` | Active engine folder (falls back to the newest under `engines_dir`) |
| `models_dir` | `""` | Where `.basalt` model packs live |
| `model_pack` | `""` | Active pack: absolute path, or file name inside `models_dir` |
| `model_alias` | `"qwen4"` | Alias exposed on the API / web UI |
| `host` | `"0.0.0.0"` | API listen address (`0.0.0.0` = LAN, `127.0.0.1` = local) |
| `port` | `8080` | API + web UI port |
| `engine_args` | `{"kv":"int8","max-context":262144,"ple-io":"ram"}` | Written into the generated router config; `null`/`false` removes a key, `true` writes a switch |
| `web` | `{"port":null,"host":"127.0.0.1","open":false}` | Web UI: own port (`web-port`), page listen address (`web-host`), auto-open browser (`open`) |
| `env` | `{}` | Extra environment for the engine (e.g. `LD_LIBRARY_PATH` for cuBLAS in WSL) |
| `extra_args` | `[]` | Extra args appended to `basalt serve` |
| `restart_on_upgrade` | `true` | Restart a running server after switching engine |
| `github_repo` | `"jesdga95/basalt"` | Release source |
| `startup_timeout` | `300` | Seconds `bman start` waits for the model to load |
| `hf_author` | `"jesdga"` | Hugging Face author listed by `model list --remote` |

Restart-triggering keys: `engine_dir engines_dir models_dir model_pack model_alias host port engine_args env extra_args web`.

## How it runs the engine

1. `bman start` writes `<state>/serve.json` — a Basalt router config (version 2) built from
   the active pack, `engine_args`, `host`/`port` and `web` options.
2. It launches `bin/basalt serve --config <serve.json>` (Windows: `.exe`) from the engine
   dir, **detached** (Windows `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`; Unix
   `process_group(0)`), stdout/stderr appended to `<state>/logs/server.log`, and records the
   pid + details in `<state>/server.json`. On Windows the detached child cannot inherit the
   caller's stdio pipes, so `bman start | tee …` returns as soon as the model is ready.
3. It waits on `GET /health` until `loaded: true` (printing load progress), then prints the
   API URL. `bman stop` terminates only the recorded pid (and its tree / process group);
   a server started by other means is never killed — `bman status` shows it as
   *answering (not tracked by bman)*.
4. Engine upgrades download to `<state>/downloads`, verify sha256 against the release's
   published `*.sha256` asset when present, extract (zip on Windows, tar.gz on Linux, with
   path-traversal rejection), run `uv sync` + `basalt doctor`, and record the new
   `engine_dir`.

Tokens: `GITHUB_TOKEN` (optional, higher GitHub API rate limits / private repos) and
`HF_TOKEN` (optional, gated Hugging Face repos).

## Run it at login / boot

`bman start` is idempotent, so register it anywhere:

* **Windows** — Task Scheduler, trigger *At log on*, action `C:\path\to\bman.exe` with
  argument `start`.
* **Linux** — a systemd user unit (`~/.config/systemd/user/basalt-manager.service`):

  ```ini
  [Unit]
  Description=Basalt engine (bman)
  After=network-online.target

  [Service]
  Type=forking
  ExecStart=%h/.local/bin/bman start --no-wait
  ExecStop=%h/.local/bin/bman stop
  RemainAfterExit=yes
  Restart=no

  [Install]
  WantedBy=default.target
  ```

  `systemctl --user enable --now basalt-manager` (and `loginctl enable-linger $USER` if it should
  start without a login session).

## Platform notes

* **Windows**: zip assets, process tree kill via `taskkill /T /F`, pid check via Win32
  `OpenProcess`/`GetExitCodeProcess`, ANSI colours enabled on the console when supported.
  `CUDA_PATH\bin` and `CUDA_PATH\bin\x64` are prepended to the engine's `PATH` for you.
* **Linux / WSL2**: tar.gz assets, process-group SIGTERM then SIGKILL, `/proc` pid check,
  browser opening via `xdg-open` / `wslview` / `gio` (then `cmd.exe start` fallback). In WSL
  the model pack is usually on `/mnt/d/...` (9P) — expect slower first load than native;
  decode throughput measured ~7–8 % higher than Windows for the same GPU.

## Development

The [LLMEM desktop redesign brief](docs/superpowers/specs/2026-12-21-llmem-desktop-ui-design.md) describes the desktop UI; release binaries up to v1.0.0 predate it.

```sh
cargo test            # unit and CLI integration tests, Windows and Linux
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Layout: `src/bin/basalt_manager.rs` (GUI binary), `src/gui.rs` (egui desktop app),
`src/cli.rs` (clap + commands), `src/config.rs` (paths, defaults, dotted keys),
`src/server.rs` (serve.json, start/stop/status, health, log tail), `src/upgrade.rs`
(release install, archive extraction, uv sync, doctor), `src/models.rs` (HF catalog,
verified download, removal), `src/releases.rs` (GitHub API + version/asset logic),
`src/net.rs` (HTTP + sha256), `src/sys.rs` (process/GPU/platform helpers), `src/ui.rs`
(colours, status block).

Linux build of the GUI needs the usual OpenGL/X11/Wayland headers (on a desktop Ubuntu they
are already installed; on a bare container: `libxkbcommon-dev libgl1-mesa-dev libwayland-dev
libxkbcommon-x11-dev`). The CLI itself builds with no system libraries.

## License

[MIT](LICENSE) — © 2026 basalt-manager contributors. Use it, modify it, redistribute it, sell it;
just keep the copyright and permission notice. See [CHANGELOG.md](CHANGELOG.md) for release notes.

Basalt itself (the inference engine, `jesdga95/basalt`) is a separate project with its own license.
