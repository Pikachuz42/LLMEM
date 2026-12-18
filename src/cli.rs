//! clap definitions and command handlers for `bman`.

use crate::config;
use crate::models;
use crate::releases;
use crate::server;
use crate::sys;
use crate::ui;
use crate::upgrade;
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "bman",
    version,
    about = "Start, monitor and upgrade the Basalt local LLM engine (Windows / Linux).",
    disable_help_subcommand = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// Config file (default: platform config dir, or $BASALT_MANAGER_CONFIG)
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Write a config file (non-interactive)
    Init(InitArgs),
    /// Start the server in the background and wait until the model is loaded
    Start {
        /// Launch and return immediately (do not wait for the model to load)
        #[arg(long)]
        no_wait: bool,
        /// Seconds to wait for the model to load (default: startup_timeout from the config)
        #[arg(long)]
        timeout: Option<f64>,
    },
    /// Stop the server started by bman
    Stop {
        /// Seconds to wait for a graceful exit before force-killing
        #[arg(long, default_value_t = 20.0)]
        timeout: f64,
    },
    /// Stop and start the server
    Restart {
        #[arg(long)]
        timeout: Option<f64>,
    },
    /// Show process, model, URLs, GPU and log location
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Live view: status, GPU, recent log lines, optional update notices
    Monitor {
        #[arg(long, default_value_t = 3.0)]
        interval: f64,
        #[arg(long)]
        once: bool,
        #[arg(long)]
        check_updates: bool,
    },
    /// Show the server log
    Logs {
        #[arg(short = 'n', long, default_value_t = 30)]
        lines: usize,
        #[arg(short, long)]
        follow: bool,
    },
    /// Check GitHub for a newer engine release (exit 2 when one is available)
    Check {
        #[arg(long)]
        json: bool,
    },
    /// Download and activate the latest (or a given) engine release
    #[command(alias = "install")]
    Upgrade {
        /// Release tag, e.g. v0.8.0 (default: latest)
        #[arg(long)]
        version: Option<String>,
        /// Re-extract even when this version is already installed
        #[arg(long)]
        force: bool,
        /// Do not restart a running server
        #[arg(long)]
        no_restart: bool,
    },
    /// List installed engines
    Versions {
        #[arg(long)]
        json: bool,
    },
    /// Switch to another installed engine version
    Use {
        version: String,
        #[arg(long)]
        no_restart: bool,
    },
    /// Check config, engine, model, uv, GPU and GitHub reachability
    Doctor,
    /// Open the web UI in the default browser
    Open,
    /// Open the desktop app (Basalt Manager GUI)
    Ui,
    /// Show or change settings: [show] | get KEY | set KEY VALUE | unset KEY
    Config(ConfigArgs),
    /// Show or change the API port (restarts a running server)
    Port {
        /// New TCP port (1-65535)
        value: Option<String>,
        #[arg(long)]
        no_restart: bool,
    },
    /// Show or change web UI options (own port/host, browser auto-open)
    Webui(WebuiArgs),
    /// Model packs: list | install | remove | use
    Model(ModelArgs),
}

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Directory that holds engine folders (basalt-vX.Y.Z-<platform>)
    #[arg(long)]
    pub engines_dir: Option<String>,
    /// Engine directory to use
    #[arg(long)]
    pub engine_dir: Option<String>,
    /// Directory that holds .basalt model packs
    #[arg(long)]
    pub models_dir: Option<String>,
    /// Model pack path (absolute, or relative to models-dir)
    #[arg(long)]
    pub model_pack: Option<String>,
    /// Model alias exposed on the API
    #[arg(long)]
    pub alias: Option<String>,
    /// Listen address (0.0.0.0 = LAN, 127.0.0.1 = local only)
    #[arg(long)]
    pub host: Option<String>,
    /// TCP port
    #[arg(long)]
    pub port: Option<String>,
    /// KV cache mode (int8, ...)
    #[arg(long)]
    pub kv: Option<String>,
    /// Max context length (e.g. 262144 for 256k)
    #[arg(long)]
    pub context: Option<String>,
    /// Expert placement: direct | ram
    #[arg(long)]
    pub ple_io: Option<String>,
    /// Overwrite an existing config file
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct ConfigArgs {
    /// show | get | set | unset (default: show)
    pub action: Option<String>,
    /// Dotted key, e.g. port, host, engine_args.kv, web.port
    pub key: Option<String>,
    pub value: Option<String>,
    /// Do not restart a running server after the change
    #[arg(long)]
    pub no_restart: bool,
}

#[derive(Args, Debug)]
pub struct WebuiArgs {
    /// Own port for the web page (use 'same' to share the API port again)
    #[arg(long)]
    pub port: Option<String>,
    /// Web page listen address (default 127.0.0.1; 0.0.0.0 = whole LAN)
    #[arg(long)]
    pub host: Option<String>,
    /// Open the page in a browser when the server is ready
    #[arg(long)]
    pub open: bool,
    /// Do not open a browser automatically
    #[arg(long)]
    pub no_open: bool,
    /// Change the config only; restart later
    #[arg(long)]
    pub no_restart: bool,
}

#[derive(Args, Debug)]
pub struct ModelArgs {
    #[command(subcommand)]
    pub cmd: Option<ModelCmd>,
}

#[derive(Subcommand, Debug)]
pub enum ModelCmd {
    /// Installed packs; --remote adds the Hugging Face catalog
    List {
        /// Also list Hugging Face repos/files (requires network)
        #[arg(long = "remote", alias = "all")]
        remote: bool,
        /// Filter the remote catalog by text
        #[arg(short = 'q', long)]
        query: Option<String>,
        /// Max remote repos to show
        #[arg(long, default_value_t = 12)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Download a compatible pack: <owner/repo> [--file NVFP4] | URL | pack name
    Install {
        /// Hugging Face repo (owner/name), a direct URL, or a pack name already in models_dir
        spec: String,
        /// Repo file name or part of it (needed when the repo has several)
        #[arg(long)]
        file: Option<String>,
        /// Model alias to serve it as (with --use)
        #[arg(long)]
        alias: Option<String>,
        /// Make the downloaded pack the active model
        #[arg(long = "use")]
        use_: bool,
        /// Skip the sha256 check
        #[arg(long)]
        no_verify: bool,
        /// With --use: do not restart a running server
        #[arg(long)]
        no_restart: bool,
    },
    /// Delete a pack from models_dir
    #[command(alias = "rm")]
    Remove {
        /// Pack name (or part of it)
        name: String,
        /// Do not ask for confirmation
        #[arg(short = 'y', long)]
        yes: bool,
        /// Allow removing the active pack too
        #[arg(long)]
        force: bool,
    },
    /// Make an installed pack the active model (restarts if running)
    Use {
        /// Pack name (or part of it)
        name: String,
        /// Model alias to serve it as
        #[arg(long)]
        alias: Option<String>,
        /// Do not restart a running server
        #[arg(long)]
        no_restart: bool,
    },
}

// ------------------------------------------------------------------ entry

pub fn run_cli() -> i32 {
    sys::init_terminal();
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("{msg}");
            1
        }
    }
}

fn dispatch(cli: Cli) -> Result<i32, String> {
    let path = cli.config.clone();
    match cli.command {
        Cmd::Init(a) => cmd_init(&a, path.as_deref()),
        Cmd::Start { no_wait, timeout } => {
            let cfg = load(path.as_deref(), true)?;
            server::start(&cfg, !no_wait, timeout, false)
        }
        Cmd::Stop { timeout } => {
            let cfg = load(path.as_deref(), false)?;
            server::stop(&cfg, timeout, false)
        }
        Cmd::Restart { timeout } => {
            let cfg = load(path.as_deref(), true)?;
            server::stop(&cfg, 20.0, true)?;
            std::thread::sleep(Duration::from_millis(400));
            server::start(&cfg, true, timeout, false)
        }
        Cmd::Status { json } => cmd_status(path.as_deref(), json),
        Cmd::Monitor {
            interval,
            once,
            check_updates,
        } => cmd_monitor(path.as_deref(), interval, once, check_updates),
        Cmd::Logs { lines, follow } => cmd_logs(lines, follow),
        Cmd::Check { json } => cmd_check(path.as_deref(), json),
        Cmd::Upgrade {
            version,
            force,
            no_restart,
        } => cmd_upgrade(path.as_deref(), version.as_deref(), force, no_restart),
        Cmd::Versions { json } => cmd_versions(path.as_deref(), json),
        Cmd::Use {
            version,
            no_restart,
        } => cmd_use(path.as_deref(), &version, no_restart),
        Cmd::Doctor => cmd_doctor(path.as_deref()),
        Cmd::Open => cmd_open(path.as_deref()),
        Cmd::Ui => crate::gui::run(path.clone()),
        Cmd::Config(a) => cmd_config(a, path.as_deref()),
        Cmd::Port { value, no_restart } => cmd_port(path.as_deref(), value.as_deref(), no_restart),
        Cmd::Webui(a) => cmd_webui(&a, path.as_deref()),
        Cmd::Model(a) => match a.cmd {
            Some(ModelCmd::List {
                remote,
                query,
                limit,
                json,
            }) => cmd_model_list(path.as_deref(), remote, query.as_deref(), limit, json),
            Some(ModelCmd::Install {
                spec,
                file,
                alias,
                use_,
                no_verify,
                no_restart,
            }) => cmd_model_install(
                path.as_deref(),
                &spec,
                file.as_deref(),
                alias.as_deref(),
                use_,
                !no_verify,
                no_restart,
            ),
            Some(ModelCmd::Remove { name, yes, force }) => {
                cmd_model_remove(path.as_deref(), &name, yes, force)
            }
            Some(ModelCmd::Use {
                name,
                alias,
                no_restart,
            }) => cmd_model_use(path.as_deref(), &name, alias.as_deref(), no_restart),
            None => Ok(cmd_model_help()),
        },
    }
}

fn load(path: Option<&Path>, required: bool) -> Result<Value, String> {
    config::load_config(path, required)
}

fn info_mib(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", n as f64 / (1024f64 * 1024.0 * 1024.0))
    } else {
        format!("{:.0} MiB", n as f64 / (1024.0 * 1024.0))
    }
}

/// Progress printer shared by engine and model downloads (every 5% or 256 MiB).
fn progress_fn() -> impl FnMut(u64, u64) {
    let mut last_step: Option<u64> = None;
    move |done: u64, total: u64| {
        if let Some(pct) = done
            .checked_mul(100)
            .and_then(|v| v.checked_div(total))
            .filter(|_| total > 0)
        {
            let pct = pct.min(100);
            let step = pct / 5;
            if last_step != Some(step) {
                last_step = Some(step);
                println!("  {}%  {} / {}", pct, info_mib(done), info_mib(total));
            }
        } else if total == 0 {
            let step = done / (256 * 1024 * 1024);
            if last_step != Some(step) {
                last_step = Some(step);
                println!("  {} downloaded", info_mib(done));
            }
        }
    }
}

// ------------------------------------------------------------------ init

fn cmd_init(a: &InitArgs, config_override: Option<&Path>) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    if path.exists() && !a.force {
        return Err(format!(
            "{} already exists (pass --force to overwrite)",
            path.display()
        ));
    }
    let mut cfg = config::default_config();
    let mut set_str = |key: &str, val: &Option<String>| {
        if let Some(v) = val {
            cfg[key] = Value::String(v.clone());
        }
    };
    set_str("engines_dir", &a.engines_dir);
    set_str("engine_dir", &a.engine_dir);
    set_str("models_dir", &a.models_dir);
    set_str("model_pack", &a.model_pack);
    set_str("model_alias", &a.alias);
    set_str("host", &a.host);
    if let Some(p) = &a.port {
        cfg["port"] = json!(port_number(p)?);
    }
    if let Some(kv) = &a.kv {
        cfg["engine_args"]["kv"] = json!(kv);
    }
    if let Some(cx) = &a.context {
        let n: i64 = cx
            .trim()
            .parse()
            .map_err(|_| format!("not a context length: {cx:?}"))?;
        cfg["engine_args"]["max-context"] = json!(n);
    }
    if let Some(ple) = &a.ple_io {
        cfg["engine_args"]["ple-io"] = json!(ple);
    }
    let saved = config::save_config(&cfg, Some(&path))?;
    println!("{}", ui::dim(&format!("config file: {}", saved.display())));
    println!(
        "{}",
        ui::dim(&format!("state dir:   {}", config::state_dir().display()))
    );
    println!("{}", ui::ok(&format!("wrote {}", saved.display())));
    println!(
        "{}",
        ui::dim("next: bman doctor  ->  bman upgrade  ->  bman start")
    );
    Ok(0)
}

// ------------------------------------------------------------------ status / monitor / logs

fn cmd_status(config_override: Option<&Path>, json_out: bool) -> Result<i32, String> {
    let cfg = load(config_override, false)?;
    let st = server::status(&cfg);
    if json_out {
        println!("{}", serde_json::to_string_pretty(&st).unwrap());
        return Ok(0);
    }
    for line in ui::status_block(&st, &cfg) {
        println!("{line}");
    }
    Ok(0)
}

fn current_engine_version(cfg: &Value) -> Option<releases::Version> {
    let st = server::status(cfg);
    st.get("engine_version")
        .and_then(|v| v.as_str())
        .and_then(releases::parse_version)
}

fn cmd_monitor(
    config_override: Option<&Path>,
    interval: f64,
    once: bool,
    check_updates: bool,
) -> Result<i32, String> {
    let cfg = load(config_override, false)?;
    let mut update_line: Option<String> = None;
    if check_updates {
        let res = releases::latest_release(&repo_of(&cfg));
        let cur = current_engine_version(&cfg);
        update_line = Some(match res {
            Ok(latest) => match (latest.version, cur) {
                (Some(lv), Some(cv)) if lv > cv => format!(
                    "  updates  {}",
                    ui::warn(&format!(
                        "update available: {} -> {}",
                        releases::version_str(lv),
                        latest.tag
                    ))
                ),
                (_, Some(cv)) => format!(
                    "  updates  {}  {}",
                    ui::ok("up to date"),
                    ui::dim(&format!(
                        "(latest {}, running {})",
                        latest.tag,
                        releases::version_str(cv)
                    ))
                ),
                (_, None) => format!(
                    "  updates  {}  {}",
                    ui::warn(&format!("latest is {}", latest.tag)),
                    ui::dim("(no engine version detected)")
                ),
            },
            Err(e) => format!(
                "  updates  {}",
                ui::warn(&format!("could not check updates: {e}"))
            ),
        });
    }
    let term = std::io::IsTerminal::is_terminal(&std::io::stdout());
    loop {
        let st = server::status(&cfg);
        let mut lines = ui::status_block(&st, &cfg);
        if let Some(u) = &update_line {
            lines.push(u.clone());
        }
        if term {
            print!("\x1b[2J\x1b[H");
        } else if !once {
            println!("-----");
        }
        for l in &lines {
            println!("{l}");
        }
        let tail = server::tail_file(&config::log_path(), 8);
        if !tail.is_empty() {
            println!("{}", ui::dim("  log"));
            for l in tail {
                println!("{}", ui::dim(&format!("    {l}")));
            }
        }
        if once {
            return Ok(0);
        }
        if !term {
            println!(
                "{}",
                ui::dim(&format!(
                    "(refreshing every {}s - Ctrl+C to quit)",
                    interval
                ))
            );
        }
        std::thread::sleep(Duration::from_secs_f64(interval.max(0.5)));
    }
}

fn cmd_logs(lines: usize, follow: bool) -> Result<i32, String> {
    let path = config::log_path();
    if !path.exists() {
        println!("{}", ui::dim(&format!("no log yet at {}", path.display())));
        return Ok(0);
    }
    for l in server::tail_file(&path, lines) {
        println!("{l}");
    }
    if follow {
        use std::io::{Read, Seek, SeekFrom};
        let mut offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if len < offset {
                offset = 0; // rotated
            }
            if len > offset {
                if let Ok(mut f) = std::fs::File::open(&path) {
                    if f.seek(SeekFrom::Start(offset)).is_ok() {
                        let mut buf = Vec::new();
                        if f.read_to_end(&mut buf).is_ok() {
                            offset += buf.len() as u64;
                            print!("{}", String::from_utf8_lossy(&buf));
                            use std::io::Write;
                            let _ = std::io::stdout().flush();
                        }
                    }
                }
            }
        }
    }
    Ok(0)
}

fn repo_of(cfg: &Value) -> String {
    let r = config::s(cfg, "github_repo");
    if r.is_empty() {
        config::DEFAULT_GITHUB_REPO.to_string()
    } else {
        r
    }
}

// ------------------------------------------------------------------ check / upgrade / versions / use

fn cmd_check(config_override: Option<&Path>, json_out: bool) -> Result<i32, String> {
    let cfg = load(config_override, true)?;
    let latest =
        releases::latest_release(&repo_of(&cfg)).map_err(|e| format!("GitHub API error: {e}"))?;
    let cur = current_engine_version(&cfg);
    let avail = match (cur, latest.version) {
        (Some(c), Some(l)) => l > c,
        _ => true,
    };
    if json_out {
        let cur_s = cur.map(releases::version_str);
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "current": cur_s,
                "latest": latest.tag,
                "update_available": avail,
                "url": latest.html_url,
            }))
            .unwrap()
        );
        return Ok(if avail { 2 } else { 0 });
    }
    match cur {
        Some(c) => {
            let cur_s = releases::version_str(c);
            if avail {
                println!(
                    "{}",
                    ui::ok(&format!("update available: {cur_s} -> {}", latest.tag))
                );
                if !latest.html_url.is_empty() {
                    println!("{}", ui::dim(&latest.html_url));
                }
                println!("{}", ui::dim("run: bman upgrade"));
                Ok(2)
            } else {
                println!("up to date: {cur_s} (latest {})", latest.tag);
                Ok(0)
            }
        }
        None => {
            println!(
                "{}",
                ui::ok(&format!(
                    "no engine installed - latest release is {}",
                    latest.tag
                ))
            );
            println!("{}", ui::dim("run: bman upgrade"));
            Ok(2)
        }
    }
}

/// Restart a running server after a config change (unless `no_restart`).
fn restart_for_change(cfg: &Value, no_restart: bool) -> Result<i32, String> {
    if !server::is_running(cfg) {
        return Ok(0);
    }
    if no_restart {
        println!(
            "{}",
            ui::warn("server is running on the old settings - run: bman restart")
        );
        return Ok(0);
    }
    println!("restarting server...");
    server::stop(cfg, 20.0, true)?;
    std::thread::sleep(Duration::from_millis(400));
    let rc = server::start(cfg, true, None, false)?;
    if rc == 0 {
        for l in ui::status_block(&server::status(cfg), cfg) {
            println!("{l}");
        }
    }
    Ok(rc)
}

fn cmd_upgrade(
    config_override: Option<&Path>,
    version: Option<&str>,
    force: bool,
    no_restart: bool,
) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let mut cfg = load(Some(&path), true)?;
    let (info, target) = upgrade::install_release(
        &cfg,
        version,
        force,
        |line| println!("{}", ui::dim(line)),
        progress_fn(),
    )?;
    let ver = info.version.ok_or("release has no parseable version")?;
    println!(
        "{}",
        ui::ok(&format!(
            "installed engine {} at {}",
            releases::version_str(ver),
            target.display()
        ))
    );
    cfg["engine_dir"] = json!(target.to_string_lossy());
    config::save_config(&cfg, Some(&path))?;
    if server::is_running(&cfg) {
        if no_restart {
            println!(
                "{}",
                ui::warn("server still runs the previous engine - run: bman restart")
            );
        } else {
            println!("restarting server on {}...", releases::version_str(ver));
            server::stop(&cfg, 20.0, true)?;
            std::thread::sleep(Duration::from_millis(400));
            server::start(&cfg, true, None, false)?;
        }
    } else {
        println!("{}", ui::dim("start it: bman start"));
    }
    Ok(0)
}

fn cmd_versions(config_override: Option<&Path>, json_out: bool) -> Result<i32, String> {
    let cfg = load(config_override, true)?;
    let root = config::s(&cfg, "engines_dir");
    let inst = upgrade::installed_engines(&root);
    let active = config::active_engine_dir(&cfg).map(|p| norm_path(&p)).ok();
    if json_out {
        let arr: Vec<Value> = inst
            .iter()
            .map(|(_, vs, p)| {
                json!({
                    "version": vs,
                    "path": p.to_string_lossy(),
                    "active": active.as_ref() == Some(&norm_path(p)),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&arr).unwrap());
        return Ok(0);
    }
    println!(
        "Installed engines in {}",
        if root.is_empty() {
            "(engines_dir not set)"
        } else {
            &root
        }
    );
    if inst.is_empty() {
        println!("  {}", ui::dim("(none - install one with: bman upgrade)"));
        return Ok(0);
    }
    for (_, vs, p) in &inst {
        let mark = if active.as_ref() == Some(&norm_path(p)) {
            ui::ok("*")
        } else {
            " ".to_string()
        };
        println!("  {mark} {vs:8}  {}", p.display());
    }
    Ok(0)
}

fn norm_path(p: &Path) -> String {
    let s = std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_string();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

fn cmd_use(config_override: Option<&Path>, version: &str, no_restart: bool) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let mut cfg = load(Some(&path), true)?;
    let root = config::s(&cfg, "engines_dir");
    let inst = upgrade::installed_engines(&root);
    let want =
        releases::parse_version(version).ok_or_else(|| format!("not a version: {version:?}"))?;
    let Some((v, vs, dir)) = inst.iter().find(|(v, _, _)| *v == want) else {
        let names: Vec<&str> = inst.iter().map(|(_, vs, _)| vs.as_str()).collect();
        return Err(format!(
            "version {version} is not installed (installed: {})",
            if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            }
        ));
    };
    let active = config::active_engine_dir(&cfg).map(|p| norm_path(&p)).ok();
    if active.as_ref() == Some(&norm_path(dir)) {
        println!("{} is already active", vs);
        return Ok(0);
    }
    cfg["engine_dir"] = json!(dir.to_string_lossy());
    config::save_config(&cfg, Some(&path))?;
    println!(
        "{}",
        ui::ok(&format!("active engine: {vs}  ({})", dir.display()))
    );
    let _ = v;
    restart_for_change(&cfg, no_restart)
}

// ------------------------------------------------------------------ config / port / webui

pub(crate) fn port_number(text: &str) -> Result<u16, String> {
    let n: i64 = text
        .trim()
        .parse()
        .map_err(|_| format!("not a port number: {text:?}"))?;
    if !(1..=65535).contains(&n) {
        return Err(format!("port out of range (1-65535): {n}"));
    }
    Ok(n as u16)
}

fn typed_value(key: &str, text: &str) -> Result<Value, String> {
    if key == "port" {
        return Ok(json!(port_number(text)?));
    }
    if key.ends_with(".port") {
        let low = text.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "none" | "null" | "same" | "off") {
            return Ok(Value::Null);
        }
        return Ok(json!(port_number(text)?));
    }
    Ok(config::coerce_value(text))
}

fn cmd_config(a: ConfigArgs, config_override: Option<&Path>) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let action = a.action.as_deref().unwrap_or("show");
    if action == "show" {
        println!("{}", ui::dim(&format!("config file: {}", path.display())));
        println!(
            "{}",
            ui::dim(&format!("state dir:   {}", config::state_dir().display()))
        );
        if !path.exists() {
            println!("{}", ui::warn("(no config yet - run: bman init)"));
            return Ok(1);
        }
        let cfg = config::load_config(Some(&path), true)?;
        println!("{}", serde_json::to_string_pretty(&cfg).unwrap());
        return Ok(0);
    }
    let mut cfg = config::load_config(Some(&path), true)?;
    match action {
        "get" => {
            let key = a
                .key
                .as_deref()
                .ok_or("usage: bman config get KEY  (e.g. port, engine_args.kv, web.port)")?;
            let val = config::get_dotted(&cfg, key)
                .ok_or_else(|| format!("no such config key: {key}"))?;
            println!("{}", config::fmt_value(val));
            Ok(0)
        }
        "set" => {
            let key = a.key.as_deref().ok_or("usage: bman config set KEY VALUE")?;
            let raw = a
                .value
                .as_deref()
                .ok_or("usage: bman config set KEY VALUE")?;
            let value = typed_value(key, raw)?;
            let old = config::get_dotted(&cfg, key).cloned();
            config::set_dotted(&mut cfg, key, value.clone());
            config::save_config(&cfg, Some(&path))?;
            println!(
                "{}",
                ui::ok(&format!("{key} = {}", config::fmt_value(&value)))
            );
            let top = key.split('.').next().unwrap_or("");
            if config::SERVER_KEYS.contains(&top) && old.as_ref() != Some(&value) {
                return restart_for_change(&cfg, a.no_restart);
            }
            Ok(0)
        }
        "unset" => {
            let key = a.key.as_deref().ok_or("usage: bman config unset KEY")?;
            config::unset_dotted(&mut cfg, key);
            config::save_config(&cfg, Some(&path))?;
            println!("{}", ui::ok(&format!("removed {key}")));
            restart_for_change(&cfg, a.no_restart)
        }
        other => Err(format!(
            "unknown config action: {other} (use: show | get | set | unset)"
        )),
    }
}

fn cmd_port(
    config_override: Option<&Path>,
    value: Option<&str>,
    no_restart: bool,
) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let mut cfg = config::load_config(Some(&path), true)?;
    let Some(raw) = value else {
        println!("{}", config::i(&cfg, "port", 8080));
        return Ok(0);
    };
    let new = port_number(raw)?;
    let old = config::i(&cfg, "port", 8080) as u16;
    if new == old {
        println!("port is already {new}");
        return Ok(0);
    }
    let (web_port, _, _) = config::web(&cfg);
    if web_port == Some(new) {
        return Err(format!(
            "port {new} is used by the web UI (web.port); pick another or change that first"
        ));
    }
    cfg["port"] = json!(new);
    config::save_config(&cfg, Some(&path))?;
    println!("{}", ui::ok(&format!("api port: {old} -> {new}")));
    restart_for_change(&cfg, no_restart)
}

fn cmd_webui(a: &WebuiArgs, config_override: Option<&Path>) -> Result<i32, String> {
    if a.open && a.no_open {
        return Err("pick --open or --no-open".to_string());
    }
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let mut cfg = config::load_config(Some(&path), true)?;
    let (mut web_port, mut web_host, mut web_open) = config::web(&cfg);
    let mut changes: Vec<String> = Vec::new();
    if let Some(raw) = &a.port {
        let low = raw.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "same" | "none" | "off" | "null") {
            if let Some(old) = web_port {
                changes.push(format!("web.port {old} -> same as api"));
            }
            web_port = None;
        } else {
            let p = port_number(raw)?;
            if p as i64 == config::i(&cfg, "port", 8080) {
                return Err(format!("web port must differ from the API port ({p})"));
            }
            changes.push(format!(
                "web.port {} -> {p}",
                web_port
                    .map(|w| w.to_string())
                    .unwrap_or_else(|| "same".into())
            ));
            web_port = Some(p);
        }
    }
    if let Some(h) = &a.host {
        changes.push(format!("web.host {web_host} -> {h}"));
        web_host = h.clone();
    }
    let open_req = if a.open {
        Some(true)
    } else if a.no_open {
        Some(false)
    } else {
        None
    };
    if let Some(o) = open_req {
        changes.push(format!("web.open {web_open} -> {o}"));
        web_open = o;
    }
    let dirty = !changes.is_empty();
    if dirty {
        cfg["web"] = json!({
            "port": web_port.map(|p| json!(p)).unwrap_or(Value::Null),
            "host": web_host,
            "open": web_open,
        });
        config::save_config(&cfg, Some(&path))?;
        for c in &changes {
            println!("{}", ui::ok(c));
        }
    }
    let u = server::urls(&cfg);
    let us = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    println!("  api      {}", us(&u, "api"));
    let note = if web_port.is_some() {
        String::new()
    } else {
        ui::dim("   (same port as the API)")
    };
    println!("  ui       {}{}", us(&u, "ui"), note);
    if let Some(arr) = u.get("ui_lan").and_then(|v| v.as_array()) {
        if !arr.is_empty() {
            let list: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
            println!("  ui lan   {}", list.join("  "));
        }
    }
    if let Some(wp) = web_port {
        if web_host != "127.0.0.1" {
            println!("{}", ui::dim(&format!("  page listens on {web_host}:{wp}")));
        }
    }
    if dirty {
        return restart_for_change(&cfg, a.no_restart);
    }
    Ok(0)
}

// ------------------------------------------------------------------ model packs

fn cmd_model_help() -> i32 {
    println!("usage: bman model {{list,install,remove,use}} ...\n");
    println!("  list [--remote] [-q QUERY]                 installed packs; --remote adds the Hugging Face catalog");
    println!("  install <owner/repo|URL|pack> [--file F] [--alias A] [--use] [--no-verify]");
    println!("  remove <pack> [--yes] [--force]            delete a pack from models_dir");
    println!(
        "  use <pack> [--alias A] [--no-restart]      make an installed pack the active model"
    );
    0
}

fn cmd_model_list(
    config_override: Option<&Path>,
    remote: bool,
    query: Option<&str>,
    limit: usize,
    json_out: bool,
) -> Result<i32, String> {
    let cfg = load(config_override, true)?;
    let installed = models::installed_packs(&cfg);
    let mut available: Vec<models::RepoEntry> = Vec::new();
    if remote {
        let author = {
            let a = config::s(&cfg, "hf_author");
            if a.is_empty() {
                "jesdga".to_string()
            } else {
                a
            }
        };
        let repos = models::hf_list_repos(&author, query)
            .map_err(|e| format!("could not reach Hugging Face: {e}"))?;
        for mut r in repos.into_iter().take(limit) {
            match models::hf_repo_files(&r.repo) {
                Ok(files) => r.files = files,
                Err(e) => return Err(format!("could not list files of {}: {e}", r.repo)),
            }
            available.push(r);
        }
    }
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"installed": installed, "available": available}))
                .unwrap()
        );
        return Ok(0);
    }
    println!("Installed packs in {}", config::s(&cfg, "models_dir"));
    if installed.is_empty() {
        println!(
            "  {}",
            ui::dim("(none - install one with: bman model install jesdga/Qwen4-35B-A3B-Basalt)")
        );
    }
    for p in &installed {
        let mark = if p.active {
            ui::ok("*")
        } else {
            " ".to_string()
        };
        let extra = if p.active {
            format!("  active (alias {})", config::s(&cfg, "model_alias"))
        } else {
            String::new()
        };
        println!(
            "  {mark} {:<36} {:>7} {extra}",
            p.name,
            models::human_gib(p.size_bytes)
        );
    }
    if remote {
        println!();
        let author = {
            let a = config::s(&cfg, "hf_author");
            if a.is_empty() {
                "jesdga".to_string()
            } else {
                a
            }
        };
        match query {
            Some(q) => println!("Available on Hugging Face ({author}), query {q:?}"),
            None => println!("Available on Hugging Face ({author})"),
        }
        for r in &available {
            println!(
                "  {}   ({} downloads, {} likes)",
                r.repo, r.downloads, r.likes
            );
            for f in &r.files {
                println!(
                    "      {:<42} {:>7}",
                    f.name,
                    models::human_gib(f.size.unwrap_or(0))
                );
            }
        }
        if available.is_empty() {
            println!("  {}", ui::dim("(nothing found)"));
        }
        println!(
            "{}",
            ui::dim("install: bman model install <owner/repo> --file <name-or-part> [--use]")
        );
    }
    Ok(0)
}

fn cmd_model_install(
    config_override: Option<&Path>,
    spec: &str,
    file: Option<&str>,
    alias: Option<&str>,
    use_: bool,
    verify: bool,
    no_restart: bool,
) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let cfg = load(Some(&path), true)?;
    let dest = models::install_pack(
        &cfg,
        spec,
        file,
        verify,
        |line| println!("{}", ui::dim(line)),
        progress_fn(),
    )?;
    if use_ {
        return set_active_pack(&cfg, &dest, alias, &path, no_restart);
    }
    let name = net_name(&dest);
    let alias_hint = alias.map(|a| format!(" --alias {a}")).unwrap_or_default();
    println!(
        "{}",
        ui::dim(&format!("activate it: bman model use {name}{alias_hint}"))
    );
    Ok(0)
}

fn net_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn find_pack(
    packs: &[models::InstalledPack],
    query: &str,
) -> Result<models::InstalledPack, String> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Err("give a pack name".to_string());
    }
    if let Some(p) = packs.iter().find(|p| p.name.to_ascii_lowercase() == q) {
        return Ok(p.clone());
    }
    let qq = if q.ends_with(".basalt") {
        q.clone()
    } else {
        format!("{q}.basalt")
    };
    let hits: Vec<&models::InstalledPack> = packs
        .iter()
        .filter(|p| {
            let n = p.name.to_ascii_lowercase();
            n == qq || n.contains(&q) || n.contains(&qq)
        })
        .collect();
    if let [one] = hits.as_slice() {
        return Ok((*one).clone());
    }
    if hits.len() > 1 {
        let list = hits
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("{query:?} is ambiguous: {list}"));
    }
    let known = packs
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "no installed pack matches {query:?} (installed: {})",
        if known.is_empty() {
            "none".to_string()
        } else {
            known
        }
    ))
}

fn set_active_pack(
    cfg: &Value,
    pack_path: &Path,
    alias: Option<&str>,
    config_path: &Path,
    no_restart: bool,
) -> Result<i32, String> {
    let mut cfg2 = cfg.clone();
    let models_dir = config::s(cfg, "models_dir");
    let real = std::fs::canonicalize(pack_path).unwrap_or_else(|_| pack_path.to_path_buf());
    let models_real =
        std::fs::canonicalize(&models_dir).unwrap_or_else(|_| PathBuf::from(&models_dir));
    let pack_val = if real.parent() == Some(models_real.as_path()) {
        net_name(&real)
    } else {
        real.to_string_lossy().to_string()
    };
    cfg2["model_pack"] = json!(pack_val);
    if let Some(a) = alias {
        cfg2["model_alias"] = json!(a);
    }
    config::save_config(&cfg2, Some(config_path))?;
    println!(
        "{}",
        ui::ok(&format!(
            "active model: {}  (alias {})",
            pack_val,
            config::s(&cfg2, "model_alias")
        ))
    );
    restart_for_change(&cfg2, no_restart)
}

fn cmd_model_use(
    config_override: Option<&Path>,
    name: &str,
    alias: Option<&str>,
    no_restart: bool,
) -> Result<i32, String> {
    let path = config_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(config::config_path);
    let cfg = load(Some(&path), true)?;
    let packs = models::installed_packs(&cfg);
    let pack = find_pack(&packs, name)?;
    if pack.active && alias.is_none() {
        println!("{} is already the active model", pack.name);
        return Ok(0);
    }
    set_active_pack(&cfg, Path::new(&pack.path), alias, &path, no_restart)
}

fn cmd_model_remove(
    config_override: Option<&Path>,
    name: &str,
    yes: bool,
    force: bool,
) -> Result<i32, String> {
    let cfg = load(config_override, true)?;
    let root = config::s(&cfg, "models_dir");
    let cand = if Path::new(name).is_absolute() {
        PathBuf::from(name)
    } else {
        PathBuf::from(&root).join(name)
    };
    let target = if cand.exists() {
        cand.to_string_lossy().to_string()
    } else {
        let packs = models::installed_packs(&cfg);
        find_pack(&packs, name)?.path
    };
    models::remove_pack(&cfg, &target, yes, force, |line| {
        println!("{}", ui::ok(line))
    })
}

// ------------------------------------------------------------------ doctor / open

fn cmd_doctor(config_override: Option<&Path>) -> Result<i32, String> {
    let cfg = load(config_override, true)?;
    let mut fails = 0u32;
    let tag = |ok_state: bool| {
        if ok_state {
            ui::ok("[ok]")
        } else {
            ui::err("[fail]")
        }
    };
    println!(
        "{}",
        ui::dim(&format!("config file: {}", config::config_path().display()))
    );

    // engine
    match config::active_engine_dir(&cfg) {
        Ok(dir) => {
            let bin = sys::engine_binary(&dir);
            if bin.exists() {
                let ver = server::engine_version_str(&dir).unwrap_or_else(|| "unknown".into());
                println!("  {} engine   {ver}  {}", tag(true), dir.display());
                let (okd, msg) = upgrade::run_doctor(&dir);
                println!("  {} doctor   {msg}", tag(okd));
                if !okd {
                    fails += 1;
                }
            } else {
                println!(
                    "  {} engine   binary missing in {}",
                    tag(false),
                    dir.display()
                );
                fails += 1;
            }
        }
        Err(e) => {
            println!("  {} engine   {e}", tag(false));
            fails += 1;
        }
    }

    // model
    match config::model_path(&cfg) {
        Ok(p) => {
            if p.is_file() {
                let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                println!(
                    "  {} model    {}  ({})",
                    tag(true),
                    p.display(),
                    models::human_gib(size)
                );
            } else {
                println!("  {} model    not found: {}", tag(false), p.display());
                fails += 1;
            }
        }
        Err(e) => {
            println!("  {} model    {e}", tag(false));
            fails += 1;
        }
    }

    // uv (needed for engine upgrades)
    match sys::find_in_path("uv") {
        Some(p) => println!("  {} uv       {}", tag(true), p.display()),
        None => println!("  {} uv       not found - install from https://docs.astral.sh/uv (only needed for upgrades)", ui::warn("[warn]")),
    }

    // gpu
    match sys::gpu_info() {
        Some(g) => println!("  {} gpu      {}", tag(true), ui::gpu_line(&g)),
        None => {
            println!("  {} gpu      nvidia-smi not found in PATH", tag(false));
            fails += 1;
        }
    }

    // github
    match releases::latest_release(&repo_of(&cfg)) {
        Ok(rel) => println!("  {} github   latest engine release {}", tag(true), rel.tag),
        Err(e) => {
            println!("  {} github   {e}", tag(false));
            fails += 1;
        }
    }

    if fails == 0 {
        println!("{}", ui::ok("no problems found"));
        Ok(0)
    } else {
        println!("{}", ui::warn(&format!("{fails} problem(s) found")));
        Ok(1)
    }
}

pub(crate) fn open_browser(url: &str) -> Result<(), String> {
    if cfg!(windows) {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", url]);
        sys::hide_window(&mut cmd);
        let status = cmd
            .status()
            .map_err(|e| format!("could not open the browser: {e}"))?;
        if status.success() {
            return Ok(());
        }
        return Err("could not open the browser (cmd /C start failed)".to_string());
    }
    for opener in ["xdg-open", "wslview", "gio"] {
        if let Some(exe) = sys::find_in_path(opener) {
            let mut c = std::process::Command::new(exe);
            if opener == "gio" {
                c.arg("open");
            }
            c.arg(url);
            let _ = c
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            return Ok(());
        }
    }
    if Path::new("/mnt/c/Windows/System32/cmd.exe").exists() {
        let _ = std::process::Command::new("/mnt/c/Windows/System32/cmd.exe")
            .args(["/C", "start", "", url])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        return Ok(());
    }
    Err("no browser opener found (tried xdg-open, wslview, gio)".to_string())
}

fn cmd_open(config_override: Option<&Path>) -> Result<i32, String> {
    let cfg = load(config_override, false)?;
    let u = server::urls(&cfg);
    let url = u
        .get("ui")
        .and_then(|v| v.as_str())
        .unwrap_or("http://127.0.0.1:8080/")
        .to_string();
    println!("{}", ui::dim(&format!("opening {url}")));
    open_browser(&url)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> Cli {
        let mut v = vec!["bman"];
        v.extend_from_slice(args);
        Cli::parse_from(v)
    }

    #[test]
    fn parses_new_commands() {
        let c = parse(&["port", "8081"]);
        assert!(matches!(c.command, Cmd::Port { value: Some(_), .. }));
        let c = parse(&["webui", "--port", "8090", "--no-open"]);
        match c.command {
            Cmd::Webui(a) => {
                assert_eq!(a.port.as_deref(), Some("8090"));
                assert!(!a.open && a.no_open);
            }
            _ => panic!("webui"),
        }
        let c = parse(&["model", "install", "jesdga/X", "--file", "NVFP4", "--use"]);
        match c.command {
            Cmd::Model(a) => match a.cmd {
                Some(ModelCmd::Install {
                    spec, file, use_, ..
                }) => {
                    assert_eq!(spec, "jesdga/X");
                    assert_eq!(file.as_deref(), Some("NVFP4"));
                    assert!(use_);
                }
                _ => panic!("install"),
            },
            _ => panic!("model"),
        }
        let c = parse(&["model", "list", "--remote"]);
        match c.command {
            Cmd::Model(a) => assert!(matches!(a.cmd, Some(ModelCmd::List { remote: true, .. }))),
            _ => panic!(),
        }
        let c = parse(&["model", "remove", "x", "-y"]);
        match c.command {
            Cmd::Model(a) => match a.cmd {
                Some(ModelCmd::Remove { yes, .. }) => assert!(yes),
                _ => panic!(),
            },
            _ => panic!(),
        }
        let c = parse(&["model", "use", "x", "--alias", "q4"]);
        match c.command {
            Cmd::Model(a) => match a.cmd {
                Some(ModelCmd::Use { alias, .. }) => assert_eq!(alias.as_deref(), Some("q4")),
                _ => panic!(),
            },
            _ => panic!(),
        }
        let c = parse(&["model"]);
        match c.command {
            Cmd::Model(a) => assert!(a.cmd.is_none()),
            _ => panic!(),
        }
    }

    #[test]
    fn parses_config_and_globals() {
        let c = parse(&["config", "set", "port", "8081", "--no-restart"]);
        match c.command {
            Cmd::Config(a) => {
                assert_eq!(a.action.as_deref(), Some("set"));
                assert_eq!(a.key.as_deref(), Some("port"));
                assert_eq!(a.value.as_deref(), Some("8081"));
                assert!(a.no_restart);
            }
            _ => panic!(),
        }
        let c = parse(&["config"]);
        match c.command {
            Cmd::Config(a) => assert!(a.action.is_none()),
            _ => panic!(),
        }
        let c = parse(&["--config", "/tmp/x.json", "config", "get", "port"]);
        assert_eq!(c.config.as_deref(), Some(Path::new("/tmp/x.json")));
        let c = parse(&["upgrade", "--version", "v0.8.0", "--no-restart"]);
        match c.command {
            Cmd::Upgrade {
                version,
                no_restart,
                ..
            } => {
                assert_eq!(version.as_deref(), Some("v0.8.0"));
                assert!(no_restart);
            }
            _ => panic!(),
        }
        let c = parse(&["install"]);
        assert!(matches!(c.command, Cmd::Upgrade { .. }));
        let c = parse(&["ui"]);
        assert!(matches!(c.command, Cmd::Ui));
        let c = parse(&["logs", "-n", "5", "-f"]);
        match c.command {
            Cmd::Logs { lines, follow } => {
                assert_eq!(lines, 5);
                assert!(follow);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn typed_values() {
        assert_eq!(typed_value("port", "8081").unwrap(), json!(8081));
        assert_eq!(typed_value("web.port", "same").unwrap(), Value::Null);
        assert_eq!(typed_value("web.port", "8090").unwrap(), json!(8090));
        assert!(typed_value("port", "99999").is_err());
        assert!(typed_value("port", "abc").is_err());
        assert_eq!(typed_value("startup_timeout", "400").unwrap(), json!(400));
        assert_eq!(
            typed_value("engine_args.draft", "false").unwrap(),
            json!(false)
        );
    }

    #[test]
    fn find_pack_rules() {
        let packs = vec![
            models::InstalledPack {
                name: "A-NVFP4.basalt".into(),
                path: "p1".into(),
                size_bytes: 1,
                active: false,
            },
            models::InstalledPack {
                name: "B.other".into(),
                path: "p2".into(),
                size_bytes: 1,
                active: false,
            },
        ];
        assert_eq!(find_pack(&packs, "a-nvfp4").unwrap().name, "A-NVFP4.basalt");
        assert_eq!(find_pack(&packs, "nvfp4").unwrap().name, "A-NVFP4.basalt");
        assert!(find_pack(&packs, "zzz").is_err());
        assert!(find_pack(&packs, " ").is_err());
    }
}
