# basalt-manager (`bman`)

A small, dependency-free command line manager for the [Basalt](https://github.com/jesdga95/basalt) local LLM inference engine (NVIDIA Blackwell, Windows x64 and Linux).

It does the boring parts for you:

- **start / stop / restart** Basalt in the background (detached, survives the terminal), waiting until the model reports `loaded` on `/health`
- **monitor** the server: process state, model/context, local + LAN URLs, GPU VRAM / utilisation / power / temperature, and recent log lines — optionally polling GitHub for new releases
- **check** GitHub for a newer Basalt release and **upgrade** in one step: download the right asset for your OS, print/verify its SHA-256, extract it into a versioned folder, run `uv sync` + `basalt doctor`, switch the active engine and restart a running server
- **versions / use**: keep several engine versions installed side by side and switch between them
- **doctor**: sanity-check config, engine binary, model pack, venv, `uv`, port, GPU and GitHub reachability

Works on **Windows** (`%APPDATA%\basalt-manager\config.json`) and **Linux** (`~/.config/basalt-manager/config.json`). Pure standard library Python (3.10+), no pip dependencies.

## Install

```sh
# from source (uv)
uv tool install git+https://github.com/Pikachuz42/basalt-manager

# or from a checkout
git clone https://github.com/Pikachuz42/basalt-manager && cd basalt-manager
uv tool install .

# or run without installing
uv run bman --help        # / python -m basalt_manager --help
```

`pipx install .` works too. The console command is `bman`.

## Quick start

You need an NVIDIA GPU on Basalt's supported list (RTX 50-series / Blackwell) and a driver new enough for CUDA 13. On Windows, cuBLAS from the CUDA 13 toolkit must be on `PATH` (or `CUDA_PATH` set) — `bman doctor` tells you.

```sh
# 1. write a config (point it at where engines and .basalt packs live / should live)
bman init --engines-dir D:/basalt --models-dir D:/basalt/models \
          --model-pack Qwen4-35B-A3B-NVFP4.basalt \
          --host 0.0.0.0 --port 8080 --kv int8 --context 262144 --ple-io ram

# 2. if no engine is installed yet, download the latest release for your OS
bman upgrade

# 3. start it in the background and wait for "loaded"
bman start

# 4. look at it
bman status
bman monitor            # live view, Ctrl+C to quit
bman logs -f
```

The server speaks the OpenAI and Anthropic APIs: `http://127.0.0.1:8080/v1` (or `http://<lan-ip>:8080/v1` when `--host 0.0.0.0`), web console at `http://127.0.0.1:8080/`.

## Commands

| Command | What it does |
|---|---|
| `bman init [opts]` | write the config file (auto-detects the newest installed engine and, if given an absolute `--model-pack`, its folder) |
| `bman start [--no-wait] [--timeout S] [--foreground]` | launch `basalt serve --config <generated router config>` detached, wait for `/health` `loaded`; `--foreground` runs it in this terminal instead |
| `bman stop [--timeout S]` | stop the process recorded in the state file (Windows: `taskkill /T /F`; Linux: SIGTERM, then SIGKILL, on its process group) |
| `bman restart` | stop + start |
| `bman status [--json]` | process, model, `ctx`, `kv`/args, API/UI/LAN URLs, GPU line, log path |
| `bman monitor [--interval S] [--once] [--check-updates]` | refreshing dashboard of the above + last 6 log lines; `--check-updates` adds "update vX available" |
| `bman logs [-n N] [-f]` | tail / follow the server log |
| `bman check [--json]` | compare installed engine with the latest GitHub release; **exit 2** when an update is available |
| `bman upgrade [--version TAG] [--force] [--no-restart]` (alias `install`) | download + verify + extract + `uv sync` + `doctor`, activate it, restart a running server on it |
| `bman versions [--json]` | list installed engines under `engines_dir`, `*` marks the active one |
| `bman use <ver> [--no-restart]` | switch the active engine to an already-installed version (restarts a running server) |
| `bman doctor` | checks config, platform, engine, model file, venv, `uv`, port, GPU, GitHub reachability |
| `bman open` | open the web UI in the default browser |
| `bman config` | print config + state paths and the config JSON |

Global option: `--config PATH` (or env `BASALT_MANAGER_CONFIG`). Other env overrides: `BASALT_MANAGER_STATE_DIR` (state/logs/downloads), `GITHUB_TOKEN` (raises the GitHub API rate limit; optional).

## Config file

`bman init` writes JSON (Windows `%APPDATA%\basalt-manager\config.json`, Linux `~/.config/basalt-manager/config.json`):

```json
{
  "engines_dir": "D:/basalt",
  "engine_dir": "D:/basalt/basalt-v0.8.0-windows-x64",
  "models_dir": "D:/basalt/models",
  "model_pack": "Qwen4-35B-A3B-NVFP4.basalt",
  "model_alias": "qwen4",
  "host": "0.0.0.0",
  "port": 8080,
  "engine_args": { "kv": "int8", "max-context": 262144, "ple-io": "ram" },
  "env": {},
  "extra_args": [],
  "restart_on_upgrade": true,
  "github_repo": "jesdga95/basalt",
  "startup_timeout": 300
}
```

- `engines_dir` holds versioned engine folders named `basalt-vX.Y.Z-windows-x64` / `basalt-vX.Y.Z-linux-x64` (exactly as the release archives unpack).
- `engine_dir` is the active engine; leave it empty to always use the newest installed one.
- `model_pack` is a file name under `models_dir` or an absolute path.
- `engine_args` are written into the generated Basalt router config (`--config` file at `<state>/serve.json`) as model-entry keys. `true` adds a bare flag, `false`/`null` omit it, every other value is passed as `--key value`.
- `env` adds/overrides environment variables for the engine process (e.g. `LD_LIBRARY_PATH` on a Linux box without system cuBLAS).
- `extra_args` are appended to `basalt serve`.

State, generated `serve.json`, logs and downloads live in `%LOCALAPPDATA%\basalt-manager` (Windows) or `~/.local/state/basalt-manager` (Linux).

## How start/stop works

`bman start` generates `<state>/serve.json` (Basalt router config v2), launches `bin/basalt(.exe) serve --config <that>` **detached** (Windows: `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`; Linux: `start_new_session=True`) with output appended to `<state>/logs/server.log`, records `{pid, started, engine_dir, port, …}` in `<state>/server.json`, then polls `GET /health` until `loaded: true` (printing progress). If the process exits early, the last log lines are shown. `stop` reads the pid from the state file and terminates its process tree/group; it never kills a server it did not start.

## Autostart

**Windows** – a logon scheduled task (no admin needed for your own task):

```powershell
$bman = (Get-Command bman).Source
$a = New-ScheduledTaskAction -Execute $bman -Argument 'start'
$t = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName 'Basalt Server' -Action $a -Trigger $t -Force
```

**Linux** – a systemd user unit (`~/.config/systemd/user/basalt.service`):

```ini
[Unit]
Description=Basalt local LLM server (basalt-manager)
After=network-online.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=%h/.local/bin/bman start
ExecStop=%h/.local/bin/bman stop

[Install]
WantedBy=default.target
```

`systemctl --user enable --now basalt.service` (and `loginctl enable-linger $USER` if you want it to survive logout). For a supervised foreground run under systemd instead, use `ExecStart=... bman start --foreground` with `Type=simple` and drop `ExecStop`.

### Keeping the version current

- `bman check` exits `2` when a newer release exists — drop it in cron/Task Scheduler or a shell profile to get notified.
- `bman monitor --check-updates` shows a banner while it runs.
- `bman upgrade` (or `bman upgrade --version v0.9.0`) installs, verifies, and switches; add `--no-restart` if you want to roll the restart yourself (or with `systemctl --user restart basalt`). Old engine folders stay on disk so `bman use 0.8.0` can roll back instantly.

### macOS / other platforms

Basalt only publishes Linux (x64/arm64) and Windows (x64/arm64) builds, so `bman` refuses to install engines on other platforms (`platform tag` error in `bman doctor`). The process/config code itself is POSIX-friendly.

## Development

```sh
git clone https://github.com/Pikachuz42/basalt-manager && cd basalt-manager
python -m unittest discover -s tests -v      # stdlib only, runs on Windows and Linux
python -m basalt_manager --help
```

Layout: `basalt_manager/sysutil.py` (platform/process/GPU helpers), `config.py` (config + state paths), `releases.py` (GitHub API, assets, download), `upgrade.py` (extract/uv sync/doctor/install), `server.py` (router config, start/stop/status/health), `cli.py` (argparse commands + output). `tests/test_core.py` covers version parsing, asset selection, config/state round-trips, serve-config generation, zip/tar extraction (incl. path-traversal rejection), health polling against a local HTTP server, pid checks, log tailing and CLI parsing. CI runs the suite on ubuntu-latest and windows-latest (Python 3.10/3.12/3.13).

## Notes & limitations

- Basalt's release assets don't publish checksums today; `bman` prints the downloaded SHA-256 and verifies against a `<asset>.sha256` asset automatically if upstream ever adds one. Compare it yourself if you want extra assurance.
- `upgrade` needs `uv` on `PATH` to prepare the engine's Python environment (`uv sync`); without it the archive is still installed and you get a warning with the one command to run.
- `monitor`, `status` and `doctor` only read public/local endpoints: `/health` on the server, `nvidia-smi` (optional), and GitHub's public releases API.
- Tested with Basalt v0.8.0 and Qwen4-35B-A3B-NVFP4 on Windows 11 (RTX 5090) and Ubuntu 26.04 on WSL2.

## License

MIT — see [LICENSE](LICENSE). Basalt itself is a separate project by jesdga95 and is not bundled here.
