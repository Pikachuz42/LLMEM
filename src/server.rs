//! Start, stop and inspect a Basalt server (generated router config, detached process, /health).

use crate::config;
use crate::releases::{parse_version, version_str, Version};
use crate::sys;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The pid/state file recorded by `bman start`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub pid: Option<u32>,
    pub started: Option<String>,
    pub engine_dir: Option<String>,
    pub serve_config: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub log: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch: Option<DesktopLaunch>,
}

pub fn load_state() -> State {
    let text = match std::fs::read_to_string(config::state_path()) {
        Ok(t) => t,
        Err(_) => return State::default(),
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_state(st: &State) -> Result<(), String> {
    std::fs::create_dir_all(config::state_dir())
        .map_err(|e| format!("cannot create state dir: {e}"))?;
    let text = serde_json::to_string_pretty(st).map_err(|e| e.to_string())? + "\n";
    let tmp = config::state_path().with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write state: {e}"))?;
    std::fs::rename(&tmp, config::state_path()).map_err(|e| format!("cannot write state: {e}"))?;
    Ok(())
}

pub fn clear_state() {
    let _ = std::fs::remove_file(config::state_path());
}

/// Build the basalt router config (version 2) passed to `basalt serve --config`.
pub fn generate_serve_config(cfg: &Value) -> Result<Value, String> {
    let model = config::model_path(cfg)?;
    let mut entry = Map::new();
    entry.insert(
        "alias".into(),
        json!(if config::s(cfg, "model_alias").is_empty() {
            "qwen4".to_string()
        } else {
            config::s(cfg, "model_alias")
        }),
    );
    entry.insert(
        "model".into(),
        json!(model.to_string_lossy().replace('\\', "/")),
    );
    entry.insert("gpu".into(), json!("0"));
    if let Some(args) = cfg.get("engine_args").and_then(|v| v.as_object()) {
        for (k, v) in args {
            match v {
                Value::Null => {}
                Value::Bool(false) => {}
                Value::Bool(true) => {
                    entry.insert(k.clone(), json!(true));
                }
                other => {
                    entry.insert(k.clone(), other.clone());
                }
            }
        }
    }
    let mut host = config::s(cfg, "host");
    if host.is_empty() {
        host = "0.0.0.0".to_string();
    }
    let mut server = Map::new();
    server.insert("host".into(), json!(host));
    server.insert("port".into(), json!(config::i(cfg, "port", 8080)));
    let (web_port, web_host, web_open) = config::web(cfg);
    if let Some(wp) = web_port {
        server.insert("web-port".into(), json!(wp));
        server.insert("web-host".into(), json!(web_host));
    }
    if web_open {
        server.insert("open".into(), json!(true));
    }
    Ok(json!({
        "version": 2,
        "models": [Value::Object(entry)],
        "server": Value::Object(server),
    }))
}

/// Environment overrides for the engine process: config `env`, CUDA toolkit on PATH
/// (Windows), and PYTHONUNBUFFERED so the log file (not a tty) fills live.
pub fn apply_env(cmd: &mut Command, cfg: &Value) {
    if std::env::var_os("PYTHONUNBUFFERED").is_none() {
        cmd.env("PYTHONUNBUFFERED", "1");
    }
    if cfg!(windows) {
        if let Some(cuda) = std::env::var_os("CUDA_PATH") {
            let cuda = PathBuf::from(cuda);
            let mut path = std::ffi::OsString::new();
            let mut first = true;
            for sub in [cuda.join("bin").join("x64"), cuda.join("bin")] {
                if sub.is_dir() {
                    if !first {
                        path.push(";");
                    }
                    path.push(sub.as_os_str());
                    first = false;
                }
            }
            if !first {
                if let Some(old) = std::env::var_os("PATH") {
                    path.push(";");
                    path.push(old);
                }
                cmd.env("PATH", path);
            }
        }
    }
    if let Some(env) = cfg.get("env").and_then(|v| v.as_object()) {
        for (k, v) in env {
            let val = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            cmd.env(k, val);
        }
    }
}

/// GET /health of the configured server; None when nothing answers.
pub fn get_health(cfg: &Value, timeout_secs: u64) -> Option<Value> {
    let url = format!("{}/health", config::health_base(cfg));
    match crate::net::get_json(&url, &[], timeout_secs.max(1)) {
        Ok(v) if v.is_object() => Some(v),
        _ => None,
    }
}

/// Last `n` lines of a text file (best effort; empty when missing).
pub fn tail_file(path: &Path, n: usize) -> Vec<String> {
    let data = match File::open(path) {
        Ok(mut f) => {
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            let max = 64 * 1024u64;
            if len > max {
                use std::io::{Seek, SeekFrom};
                let _ = f.seek(SeekFrom::End(-(max as i64)));
            }
            let mut buf = Vec::new();
            let _ = f.read_to_end(&mut buf);
            buf
        }
        Err(_) => return Vec::new(),
    };
    if n == 0 {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&data);
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    if lines.len() > n {
        lines = lines.split_off(lines.len() - n);
    }
    lines
}

fn version_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<Version>>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<Version>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Version of an engine directory: binary `--version` (cached per path), else the folder name.
pub fn engine_version(engine_dir: &Path) -> Option<Version> {
    let key = engine_dir.to_string_lossy().to_string();
    if let Some(hit) = version_cache()
        .lock()
        .ok()
        .and_then(|c| c.get(&key).copied())
    {
        return hit;
    }
    let mut found = None;
    let bin = sys::engine_binary(engine_dir);
    if bin.exists() {
        let mut cmd = Command::new(&bin);
        cmd.arg("--version");
        sys::hide_window(&mut cmd);
        if let Ok(out) = cmd.output() {
            found = parse_version(&String::from_utf8_lossy(&out.stdout));
        }
    }
    if found.is_none() {
        let name = engine_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        found = parse_version(&name);
    }
    if let Ok(mut cache) = version_cache().lock() {
        cache.insert(key, found);
    }
    found
}

pub fn engine_version_str(engine_dir: &Path) -> Option<String> {
    engine_version(engine_dir).map(version_str)
}

/// Endpoint URLs derived from the config (ui points at web-host:web-port when split).
pub fn urls(cfg: &Value) -> Value {
    let port = config::i(cfg, "port", 8080);
    let local = format!("http://127.0.0.1:{port}");
    let host = config::s(cfg, "host").to_ascii_lowercase();
    let (web_port, web_host, _) = config::web(cfg);
    let web_host = web_host.to_ascii_lowercase();
    let wildcard = |h: &str| matches!(h, "0.0.0.0" | "::" | "*" | "");
    let mut ui = format!("{local}/");
    if let Some(wp) = web_port {
        let ui_host = if wildcard(&web_host) {
            "127.0.0.1".to_string()
        } else {
            web_host.clone()
        };
        ui = format!("http://{ui_host}:{wp}/");
    }
    let lan_ips: Vec<String> = if wildcard(&host) {
        sys::lan_ipv4s()
    } else {
        Vec::new()
    };
    let lan: Vec<String> = lan_ips
        .iter()
        .map(|ip| format!("http://{ip}:{port}"))
        .collect();
    let ui_lan: Vec<String> = match web_port {
        Some(wp) if wildcard(&web_host) => lan_ips
            .iter()
            .map(|ip| format!("http://{ip}:{wp}/"))
            .collect(),
        _ => Vec::new(),
    };
    json!({
        "local": local,
        "api": format!("{local}/v1"),
        "ui": ui,
        "lan": lan,
        "ui_lan": ui_lan,
    })
}

fn now_iso() -> String {
    // seconds since the epoch is enough for a "since" label; format UTC via a tiny conversion
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d, hh, mm, ss) = civil_from_unix(secs as i64);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}")
}

/// UTC civil time from unix seconds (Howard Hinnant's algorithm).
fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (
        if m <= 2 { y + 1 } else { y },
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

fn print_loading(health: &Value, last: &mut String, quiet: bool) {
    if quiet {
        return;
    }
    let model = health
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("model");
    let msg = match health.get("percent").and_then(|v| v.as_i64()) {
        Some(p) => format!("loading {model} {p}%"),
        None => format!("loading {model}"),
    };
    if *last != msg {
        println!("  {msg}");
        *last = msg;
    }
}

/// Start the server detached and (by default) wait until /health reports loaded.
pub fn start(
    cfg: &Value,
    wait: bool,
    timeout_secs: Option<f64>,
    quiet: bool,
) -> Result<i32, String> {
    let timeout =
        timeout_secs.unwrap_or_else(|| config::i(cfg, "startup_timeout", 300).max(1) as f64);
    let engine_dir = config::active_engine_dir(cfg)?;
    let binary = sys::engine_binary(&engine_dir);
    if !binary.exists() {
        return Err(format!("engine binary not found: {}", binary.display()));
    }
    let model = config::model_path(cfg)?;
    if !model.exists() {
        return Err(format!("model pack not found: {}", model.display()));
    }
    let state = load_state();
    if let Some(pid) = state.pid {
        if sys::pid_alive(pid) {
            if let Some(h) = get_health(cfg, 2) {
                if h.get("loaded").and_then(|v| v.as_bool()) == Some(true) {
                    if !quiet {
                        println!(
                            "already running (pid {pid}, {} loaded)",
                            h.get("model").and_then(|v| v.as_str()).unwrap_or("model")
                        );
                    }
                    return Ok(0);
                }
            }
        }
    } else if get_health(cfg, 2).is_some() {
        return Err(format!(
            "something else already answers on {} (not started by bman); stop it first or change the port",
            config::health_base(cfg)
        ));
    }

    let serve_cfg = generate_serve_config(cfg)?;
    let serve_path = config::serve_config_path();
    if let Some(dir) = serve_path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create state dir: {e}"))?;
    }
    std::fs::write(
        &serve_path,
        serde_json::to_string_pretty(&serve_cfg).unwrap(),
    )
    .map_err(|e| format!("cannot write {}: {e}", serve_path.display()))?;

    let log = config::log_path();
    let mut child = spawn_serve(cfg, &binary, &engine_dir, &serve_path, &log)?;
    let pid = child.id();
    save_state(&State {
        pid: Some(pid),
        started: Some(now_iso()),
        engine_dir: Some(engine_dir.to_string_lossy().to_string()),
        serve_config: Some(serve_path.to_string_lossy().to_string()),
        host: Some(config::s(cfg, "host")),
        port: Some(config::i(cfg, "port", 8080) as u16),
        log: Some(log.to_string_lossy().to_string()),
        launch: None,
    })?;
    if !wait {
        if !quiet {
            println!("launched pid {pid} - log: {}", log.display());
        }
        return Ok(0);
    }
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(1.0));
    let mut last = String::new();
    while Instant::now() < deadline {
        if let Ok(Some(code)) = child.try_wait() {
            clear_state();
            let tail = tail_file(&log, 12).join("\n");
            return Err(format!(
                "basalt exited during startup ({code}). Log {}:\n{tail}",
                log.display()
            ));
        }
        if let Some(h) = get_health(cfg, 1) {
            if h.get("loaded").and_then(|v| v.as_bool()) == Some(true) {
                if !quiet {
                    println!(
                        "ready: {} loaded, ctx {} - pid {pid} - {}/v1",
                        h.get("model").and_then(|v| v.as_str()).unwrap_or("model"),
                        h.get("max_context")
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "?".into()),
                        config::health_base(cfg)
                    );
                }
                return Ok(0);
            }
            print_loading(&h, &mut last, quiet);
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    Err(format!(
        "server did not report loaded within {timeout}s - see {}",
        log.display()
    ))
}

fn spawn_serve(
    cfg: &Value,
    binary: &Path,
    dir: &Path,
    router: &Path,
    log: &Path,
) -> Result<std::process::Child, String> {
    let mut cmd = Command::new(binary);
    cmd.current_dir(dir)
        .arg("serve")
        .arg("--config")
        .arg(router);
    if let Some(extra) = cfg.get("extra_args").and_then(Value::as_array) {
        for arg in extra {
            if let Some(s) = arg.as_str() {
                cmd.arg(s);
            } else {
                cmd.arg(arg.to_string());
            }
        }
    }
    apply_env(&mut cmd, cfg);
    sys::spawn_detached(&mut cmd, log).map_err(|e| format!("could not start basalt: {e}"))
}

/// Stop the server recorded in the state file. Never kills a server bman did not start.
pub fn stop(cfg: &Value, timeout_secs: f64, quiet: bool) -> Result<i32, String> {
    let state = load_state();
    if let Some(pid) = state.pid {
        if sys::pid_alive(pid) {
            let gone = sys::terminate_tree(pid, Duration::from_secs_f64(timeout_secs.max(1.0)));
            clear_state();
            if !quiet {
                println!(
                    "{}",
                    if gone {
                        "stopped".to_string()
                    } else {
                        format!("could not stop pid {pid}")
                    }
                );
            }
            return Ok(if gone { 0 } else { 1 });
        }
        clear_state();
    }
    if get_health(cfg, 2).is_some() {
        if !quiet {
            println!(
                "not started by bman (no state file), but something answers on {} - leaving it alone",
                config::health_base(cfg)
            );
        }
        return Ok(1);
    }
    if !quiet {
        println!("not running");
    }
    Ok(0)
}

pub fn is_running(cfg: &Value) -> bool {
    let state = load_state();
    if let Some(pid) = state.pid {
        if sys::pid_alive(pid) {
            return true;
        }
    }
    get_health(cfg, 2).is_some()
}

/// Full status snapshot (serialisable for `bman status --json`).
pub fn status(cfg: &Value) -> Value {
    let state = load_state();
    let pid = state.pid;
    let alive = pid.map(sys::pid_alive).unwrap_or(false);
    let health = get_health(cfg, 2);
    let engine_dir: PathBuf = match &state.engine_dir {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => config::active_engine_dir(cfg).unwrap_or_default(),
    };
    let version = if engine_dir.is_dir() {
        engine_version_str(&engine_dir)
    } else {
        None
    };
    let loaded = health
        .as_ref()
        .and_then(|h| h.get("loaded"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    json!({
        "pid": pid,
        "started": state.started,
        "process_alive": alive,
        "health": health,
        "running": alive || health.is_some(),
        "loaded": loaded,
        "engine_dir": if engine_dir.as_os_str().is_empty() { Value::Null } else { json!(engine_dir.to_string_lossy()) },
        "engine_version": version,
        "urls": urls(cfg),
        "gpu": sys::gpu_info(),
        "log": config::log_path().to_string_lossy(),
        "config_path": config::config_path().to_string_lossy(),
    })
}

// Desktop observation and lifecycle are intentionally separate from the legacy CLI contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DesktopBinding {
    pub host: String,
    pub port: u16,
}

impl DesktopBinding {
    fn binds(&self) -> Option<Vec<SocketAddr>> {
        if self.port == 0 {
            return None;
        }
        let host = match self.host.as_str() {
            "" | "*" => "0.0.0.0",
            host => host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host),
        };
        let mut addrs: Vec<_> = (host, self.port).to_socket_addrs().ok()?.collect();
        addrs.sort_unstable();
        addrs.dedup();
        (!addrs.is_empty()).then_some(addrs)
    }

    fn candidates(&self, interfaces: &[IpAddr]) -> Vec<SocketAddr> {
        let Some(binds) = self.binds() else {
            return Vec::new();
        };
        let mut addrs = Vec::new();
        for addr in binds {
            if addr.ip().is_unspecified() {
                let loopback = [
                    IpAddr::from(Ipv4Addr::LOCALHOST),
                    IpAddr::from(Ipv6Addr::LOCALHOST),
                ];
                addrs.extend(
                    loopback
                        .into_iter()
                        .chain(interfaces.iter().copied())
                        .filter(|ip| addr.is_ipv6() || ip.is_ipv4())
                        .filter(|ip| !ip.is_unspecified() && !ip.is_multicast())
                        .map(|ip| SocketAddr::new(ip, self.port)),
                );
            } else if addr.ip().is_loopback()
                || interfaces.contains(&addr.ip())
                || (matches!(self.host.parse::<IpAddr>(), Ok(ip) if ip == addr.ip())
                    && sys::desktop_bind_available(SocketAddr::new(addr.ip(), 0)))
            {
                addrs.push(addr);
            }
        }
        addrs.sort_by_key(|a| (!a.ip().is_loopback(), *a));
        addrs.dedup();
        addrs
    }

    pub fn label(&self) -> String {
        if let Ok(ip) = self.host.parse::<IpAddr>() {
            SocketAddr::new(ip, self.port).to_string()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DesktopTarget {
    pub api: DesktopBinding,
    pub web: Option<DesktopBinding>,
}

impl DesktopTarget {
    pub fn from_config(cfg: &Value) -> Self {
        Self::from_router(&json!({
            "host": config::s(cfg, "host"), "port": cfg.get("port").cloned().unwrap_or(json!(8080)),
            "web-host": cfg["web"]["host"], "web-port": cfg["web"]["port"],
        }))
    }

    fn from_router(server: &Value) -> Self {
        let port = |key| {
            server[key]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(0)
        };
        let host = |key, default: &str| {
            server[key]
                .as_str()
                .filter(|h| !h.is_empty())
                .unwrap_or(default)
                .to_owned()
        };
        Self {
            api: DesktopBinding {
                host: host("host", "0.0.0.0"),
                port: port("port"),
            },
            // Explicit zero means the shared API, as in config::web. Other
            // invalid values remain an invalid split binding, not a fallback.
            web: (!server["web-port"].is_null() && server["web-port"].as_u64() != Some(0)).then(
                || DesktopBinding {
                    host: host("web-host", "127.0.0.1"),
                    port: port("web-port"),
                },
            ),
        }
    }

    fn available(&self) -> bool {
        // Prove both bindings are available, not just that /health doesn't answer.
        self.web.as_ref() != Some(&self.api)
            && std::iter::once(&self.api)
                .chain(self.web.iter())
                .all(|binding| {
                    binding
                        .binds()
                        .is_some_and(|addrs| addrs.into_iter().all(sys::desktop_bind_available))
                })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DesktopLaunch {
    identity: sys::ProcessIdentity,
    target: DesktopTarget,
    pack: String,
    started_secs: u64,
    timeout_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_spawn_router_mtime: Option<std::time::SystemTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_spawn_router_hash: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_spawn: Option<DesktopCustomSpawn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DesktopCustomSpawn {
    router_mtime: std::time::SystemTime,
    router_hash: [u8; 32],
    options_hash: Option<[u8; 32]>,
}

impl DesktopLaunch {
    fn router_seal(&self) -> Option<(std::time::SystemTime, [u8; 32])> {
        match (
            &self.custom_spawn,
            self.default_spawn_router_mtime,
            self.default_spawn_router_hash,
        ) {
            (None, Some(mtime), Some(hash)) => Some((mtime, hash)),
            (Some(custom), None, None) => Some((custom.router_mtime, custom.router_hash)),
            _ => None,
        }
    }

    fn saved_options_match(&self, hash: [u8; 32]) -> bool {
        self.custom_spawn
            .as_ref()
            .is_none_or(|custom| custom.options_hash == Some(hash))
    }
}

struct DesktopRouter {
    value: Value,
    sealed: bool,
}

impl State {
    fn desktop_target(&self) -> Option<DesktopTarget> {
        self.pid?;
        let api = DesktopBinding {
            host: self.host.clone()?,
            port: self.port?,
        };
        match &self.launch {
            Some(launch) if launch.target.api == api => Some(launch.target.clone()),
            _ => Some(DesktopTarget { api, web: None }),
        }
    }

    fn desktop_launch(&self, state_path: &Path, target: &DesktopTarget) -> Option<&DesktopLaunch> {
        self.desktop_launch_router(state_path, target)
            .map(|(launch, _)| launch)
    }

    fn desktop_launch_router(
        &self,
        state_path: &Path,
        target: &DesktopTarget,
    ) -> Option<(&DesktopLaunch, DesktopRouter)> {
        let launch = self.launch.as_ref()?;
        let router = std::path::absolute(state_path.with_file_name("serve.json")).ok()?;
        if &launch.target != target
            || self.desktop_target().as_ref() != Some(target)
            || self.pid != Some(launch.identity.pid)
            || Path::new(self.serve_config.as_deref()?) != router
            || sys::engine_binary(Path::new(self.engine_dir.as_deref()?))
                .canonicalize()
                .ok()?
                != launch.identity.executable
            || !launch.identity.is_current()
        {
            return None;
        }
        let mut file = File::open(router).ok()?;
        let mtime = file.metadata().ok().and_then(|m| m.modified().ok());
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        let saved: Value = serde_json::from_slice(&bytes).ok()?;
        let sealed = launch
            .router_seal()
            .is_some_and(|(modified, hash)| mtime == Some(modified) && sha256(&bytes) == hash);
        (DesktopTarget::from_router(&saved["server"]) == *target
            && saved["models"][0]["model"].as_str() == Some(&launch.pack))
        .then_some((
            launch,
            DesktopRouter {
                value: saved,
                sealed,
            },
        ))
    }
}

fn read_desktop_state(path: &Path) -> Result<State, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(_) => {
            return Err("Cannot read the launch record. No process controls are available.".into())
        }
    };
    serde_json::from_str(&text)
        .map_err(|_| "The launch record is unreadable. No process controls are available.".into())
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DesktopHealth {
    pub model: Option<String>,
    pub version: Option<String>,
    pub stage: Option<String>,
    pub percent: Option<f64>,
    pub context: Option<u64>,
    pub error: Option<String>,
    loaded: bool,
    loading: bool,
}

impl DesktopHealth {
    pub(crate) fn parse(v: &Value) -> Option<Self> {
        let loaded = v["loaded"].as_bool();
        let loading = v["loading"].as_bool();
        let text = |key| {
            v[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        };
        let error = text("error").or_else(|| {
            (v["failed"].as_bool() == Some(true)).then(|| "Basalt reported a failure.".into())
        });
        if loaded.is_none() && loading.is_none() && error.is_none() {
            return None;
        }
        Some(Self {
            model: text("model"),
            version: text("engine_version")
                .or_else(|| text("version"))
                .and_then(|v| reported_basalt_version(&v)),
            stage: text("stage"),
            percent: v["percent"].as_f64().filter(|p| (0.0..=100.0).contains(p)),
            context: v["max_context"].as_u64(),
            error,
            loaded: loaded == Some(true),
            loading: loading.unwrap_or(loaded == Some(false)),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DesktopPhase {
    #[default]
    Checking,
    Stopped,
    Starting,
    Loading,
    Ready,
    Unavailable,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DesktopOwner {
    launch: DesktopLaunch,
    peer: SocketAddr,
}

pub(crate) const DESKTOP_REPLAY_UNAVAILABLE: &str = "The previous launch options cannot be verified for replay. Stop then Start interrupts service and uses saved settings and selections.";

#[derive(Clone, Debug, Default)]
pub(crate) struct DesktopSnapshot {
    pub phase: DesktopPhase,
    pub health: Option<DesktopHealth>,
    pub apis: Vec<(SocketAddr, String)>,
    pub web: Option<String>,
    pub owner: Option<DesktopOwner>,
    pub watched_launch: Option<sys::ProcessIdentity>,
    pub watch_exited: bool,
    pub can_start: bool,
    pub launch_pack: Option<String>,
    pub engine_dir: Option<String>,
    pub elapsed: Option<Duration>,
    pub reason: Option<String>,
    pub sealed_settings: Option<DesktopSettings>,
}

impl DesktopSnapshot {
    pub fn replay_known(&self, remembered: Option<&DesktopRun>, saved_options: [u8; 32]) -> bool {
        remembered.is_some_and(|run| run.matches(self))
            || (self.sealed_settings.is_some()
                && self
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.launch.saved_options_match(saved_options)))
    }

    pub fn launch_settings(&self, remembered: Option<&DesktopRun>) -> Option<DesktopSettings> {
        if let Some(run) = remembered.filter(|run| run.matches(self)) {
            Some(desktop_settings(&run.recipe.router))
        } else {
            self.sealed_settings.clone()
        }
    }
}

fn api_url(addr: SocketAddr) -> String {
    format!("http://{addr}/v1")
}

fn desktop_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(Duration::from_millis(500))
        .build()
}

fn health_at(agent: &ureq::Agent, addr: SocketAddr) -> Option<DesktopHealth> {
    let response = agent.get(&format!("http://{addr}/health")).call().ok()?;
    if response.status() != 200 {
        return None;
    }
    let mut body = Vec::new();
    response
        .into_reader()
        .take(64 * 1024 + 1)
        .read_to_end(&mut body)
        .ok()?;
    if body.len() > 64 * 1024 {
        return None;
    }
    DesktopHealth::parse(&serde_json::from_slice(&body).ok()?)
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn desktop_observe(
    path: &Path,
    selected: &DesktopTarget,
    watching: Option<&sys::ProcessIdentity>,
) -> (DesktopTarget, DesktopSnapshot) {
    let record = read_desktop_state(path);
    let state = record.as_ref().ok();
    let exited = watching.is_some_and(|p| sys::desktop_process_gone(p.pid));
    let pinned = watching.filter(|_| !exited);
    let evidence = state
        .and_then(|s| s.desktop_launch_router(path, &s.launch.as_ref()?.target))
        .filter(|(launch, _)| {
            pinned.is_none_or(|p| *p == launch.identity && selected == &launch.target)
        });
    // A corroborated launch can choose what to watch before it listens, but
    // not supply health or process controls. A lost record is not proof of exit.
    let target = evidence
        .as_ref()
        .map_or(selected, |(launch, _)| &launch.target);
    let watch_exited = exited && evidence.is_none();
    let mut watched = observe_target(target, state, evidence, pinned);
    watched.watch_exited = watch_exited;
    // A launch/stop occurring during the request supersedes its response, even on the same port.
    if read_desktop_state(path) == record {
        (target.clone(), watched)
    } else {
        (
            selected.clone(),
            DesktopSnapshot {
                phase: DesktopPhase::Unavailable,
                reason: Some("The launch changed during the check.".into()),
                ..Default::default()
            },
        )
    }
}

fn observe_target(
    target: &DesktopTarget,
    state: Option<&State>,
    evidence: Option<(&DesktopLaunch, DesktopRouter)>,
    pinned: Option<&sys::ProcessIdentity>,
) -> DesktopSnapshot {
    use DesktopPhase::*;
    let interfaces = sys::desktop_ips();
    let agent = desktop_agent();
    let candidates = target.api.candidates(&interfaces);
    let cutoff = Instant::now() + Duration::from_secs(2);
    let launch = evidence.as_ref().map(|(launch, _)| *launch);
    // A remembered watch can prove where health came from, not authorize effects.
    let listener = launch.map(|l| &l.identity).or(pinned);
    let serves = |addr| listener.is_none_or(|identity| identity.serves(addr));
    let mut responses: Vec<_> = candidates
        .iter()
        .copied()
        .take_while(|_| Instant::now() < cutoff)
        .filter_map(|addr| {
            serves(addr)
                .then(|| health_at(&agent, addr))
                .flatten()
                .filter(|_| serves(addr))
                .map(|h| (addr, h))
        })
        .collect();
    // Tie the process to the same address that supplied the displayed state. If /health
    // is down we can still stop a proven listener, but there is no copy action.
    let peer = match responses.first() {
        Some((addr, _)) => serves(*addr).then_some(*addr),
        None if launch.is_some() => candidates.iter().copied().find(|&addr| serves(addr)),
        None => None,
    };
    let owner = launch.zip(peer).map(|(launch, peer)| DesktopOwner {
        launch: launch.clone(),
        peer,
    });
    if peer.is_none() {
        responses.clear();
    }
    let health = responses.first().map(|(_, h)| h.clone());
    let elapsed =
        launch.map(|l| Duration::from_secs(unix_seconds().saturating_sub(l.started_secs)));
    let available = || health.is_none() && target.available();
    let can_start = listener.is_none() && state.is_some_and(state_inactive) && available();
    let starting = launch.is_some() && owner.is_none() && available();
    let loading = health.as_ref().is_some_and(|h| h.loading);
    let mut reason = health.as_ref().and_then(|h| h.error.clone());
    let phase = match health.as_ref() {
        Some(h) if h.error.is_some() => Failed,
        Some(h) if h.loaded => Ready,
        _ if (starting || loading)
            && elapsed
                .zip(launch)
                .is_some_and(|(e, l)| e.as_secs() >= l.timeout_secs) =>
        {
            reason =
                Some("Basalt did not report a loaded model before the startup timeout.".into());
            Failed
        }
        _ if loading => Loading,
        _ if starting => Starting,
        None if can_start && state.is_some_and(|s| s.pid.is_some()) => {
            reason = Some("The recorded launch is no longer running.".into());
            Failed
        }
        None if can_start => Stopped,
        _ if pinned.is_some() && launch.is_none() => {
            reason = Some(
                "The watched launch could not be verified. Waiting for confirmed exit.".into(),
            );
            Unavailable
        }
        _ => Unavailable,
    };
    let apis = if phase == Ready {
        responses
            .iter()
            .filter(|(addr, h)| {
                h.loaded
                    && h.error.is_none()
                    && health.as_ref().is_some_and(|first| first.model == h.model)
                    && (peer == Some(*addr) || serves(*addr))
            })
            .map(|(addr, _)| (*addr, api_url(*addr)))
            .collect()
    } else {
        Vec::new()
    };
    let web = if phase == Ready {
        let web_addrs = match &target.web {
            Some(web) => web.candidates(&interfaces),
            None => peer.into_iter().collect(),
        };
        web_addrs
            .into_iter()
            .take_while(|_| Instant::now() < cutoff)
            .find_map(|addr| {
                if !serves(addr) {
                    return None;
                }
                let url = format!("http://{addr}/");
                agent
                    .get(&url)
                    .call()
                    .ok()
                    .filter(|r| r.status() < 400 && serves(addr))
                    .map(|_| url)
            })
    } else {
        None
    };
    // The web probe can outlive the listener that answered /health.
    if phase == Ready && listener.zip(peer).is_some_and(|(p, addr)| !p.serves(addr)) {
        return DesktopSnapshot {
            phase: Unavailable,
            reason: Some("The serving process changed during the check.".into()),
            ..Default::default()
        };
    }
    DesktopSnapshot {
        phase,
        health,
        apis,
        web,
        can_start,
        elapsed,
        reason,
        watched_launch: launch.map(|l| l.identity.clone()),
        watch_exited: false,
        launch_pack: launch.map(|l| l.pack.clone()),
        engine_dir: launch.and_then(|_| state?.engine_dir.clone()),
        sealed_settings: evidence
            .filter(|(_, router)| owner.is_some() && router.sealed)
            .map(|(_, router)| desktop_settings(&router.value)),
        owner,
    }
}

fn desktop_lock(path: &Path) -> Result<File, String> {
    let root = path.parent().ok_or("Missing state directory")?;
    std::fs::create_dir_all(root).map_err(|e| format!("Cannot create state directory: {e}"))?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("desktop-lifecycle.lock"))
        .map_err(|e| format!("Cannot open desktop lifecycle lock: {e}"))?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|_| "Another LLMEM process action is in progress.".to_owned())?;
    Ok(lock)
}

fn state_inactive(state: &State) -> bool {
    let recorded = state.desktop_target();
    if let Some(launch) = &state.launch {
        if state.pid != Some(launch.identity.pid) || recorded.as_ref() != Some(&launch.target) {
            return false;
        }
    }
    state
        .pid
        .is_none_or(|pid| recorded.is_some() && sys::desktop_process_gone(pid))
}

fn ensure_idle(path: &Path, seen: &DesktopTarget, next: &DesktopTarget) -> Result<(), String> {
    let state = read_desktop_state(path)?;
    if !state_inactive(&state) {
        return Err(
            "The recorded launch is still active or unresolved. LLMEM left it alone.".into(),
        );
    }
    if !seen.available()
        || (next != seen && !next.available())
        || state
            .desktop_target()
            .is_some_and(|t| t != *seen && t != *next && !t.available())
    {
        return Err("An API or web address is occupied or cannot be verified as available.".into());
    }
    Ok(())
}

pub(crate) fn with_desktop_pack_guard<T>(
    seen: &DesktopTarget,
    cfg: &Value,
    effect: impl FnOnce(Option<&Path>) -> Result<T, String>,
) -> Result<T, String> {
    let path = config::state_path();
    let _lock = desktop_lock(&path)?;
    let state = read_desktop_state(&path)?;
    let selected = DesktopTarget::from_config(cfg);
    if state_inactive(&state) {
        ensure_idle(&path, seen, &selected)?;
        return effect(None);
    }
    let (target, observation) = desktop_observe(&path, seen, None);
    let owner = observation
        .owner
        .filter(|owner| &target == seen && still_owns(&path, owner))
        .ok_or("The live model file could not be verified. No file was removed.")?;
    for binding in std::iter::once(&selected.api).chain(selected.web.as_ref()) {
        if binding != &target.api
            && Some(binding) != target.web.as_ref()
            && !binding
                .binds()
                .is_some_and(|addresses| addresses.into_iter().all(sys::desktop_bind_available))
        {
            return Err("Another server could be using a model pack. No file was removed.".into());
        }
    }
    effect(Some(Path::new(&owner.launch.pack)))
}

pub(crate) fn desktop_start(cfg: &Value, seen: &DesktopTarget) -> Result<DesktopRun, String> {
    let path = config::state_path();
    let _lock = desktop_lock(&path)?;
    launch_recipe(DesktopRecipe::from_config(cfg)?, seen, &path, None)
}

pub(crate) fn desktop_restart(
    owner: &DesktopOwner,
    remembered: Option<DesktopRun>,
    load_saved: impl FnOnce() -> Result<Value, String>,
) -> Result<DesktopRun, String> {
    let path = config::state_path();
    let _lock = desktop_lock(&path)?;
    let recipe = live_recipe(&path, owner, remembered, || {
        load_saved().map(|cfg| desktop_spawn_options(&cfg))
    })?;
    stop_desktop_if(&path, owner, || {
        recipe.validate_paths()?;
        check_replacement_bindings(&owner.launch.target, owner)
    })?;
    launch_recipe(recipe, &owner.launch.target, &path, None)
}

// Settings and the router use different names for these editable fields.
// Everything else, including the resolved pack/executable, must match the live launch.
const SETTINGS_FIELDS: &[(&str, &str, &str)] = &[
    ("port", "server", "port"),
    ("host", "server", "host"),
    ("web.port", "server", "web-port"),
    ("web.host", "server", "web-host"),
    ("web.open", "server", "open"),
    ("model_alias", "models", "alias"),
    ("engine_args.max-context", "models", "max-context"),
    ("engine_args.kv", "models", "kv"),
    ("engine_args.ple-io", "models", "ple-io"),
];

pub(crate) type DesktopSettings = Vec<(&'static str, Value)>;

fn desktop_settings(router: &Value) -> DesktopSettings {
    // Only the exposed scalar fields; never project spawn overrides.
    SETTINGS_FIELDS
        .iter()
        .filter_map(|&(key, group, field)| {
            let v = &settings_group(router, group)[field];
            (!v.is_array() && !v.is_object()).then(|| (key, v.clone()))
        })
        .collect()
}

fn settings_group<'a>(router: &'a Value, group: &str) -> &'a Value {
    if group == "models" {
        &router[group][0]
    } else {
        &router[group]
    }
}

/// Settings needs a separate consent path. Dashboard Restart still refuses a
/// different binding. Neither path can switch the selected engine or pack.
fn settings_recipe(
    path: &Path,
    owner: &DesktopOwner,
    remembered: Option<DesktopRun>,
    cfg: &Value,
) -> Result<(DesktopRecipe, DesktopRecipe, DesktopSettings), String> {
    let previous = live_recipe(path, owner, remembered, || Ok(desktop_spawn_options(cfg)))?;
    let next = DesktopRecipe::from_config(cfg)?;
    if next.dir != previous.dir
        || next.binary != previous.binary
        || next.pack()? != previous.pack()?
    {
        return Err("A different model pack or Basalt engine is selected. Review the switch in Models or Engine, or save settings for later.".into());
    }
    let mut remainder = next.router.clone();
    let mut changes = Vec::new();
    for &(key, group, field) in SETTINGS_FIELDS {
        let old = settings_group(&previous.router, group).get(field);
        let new = settings_group(&next.router, group).get(field);
        if old != new {
            changes.push((key, new.cloned().unwrap_or_default()));
            let object = if group == "models" {
                &mut remainder[group][0]
            } else {
                &mut remainder[group]
            };
            if let Some(old) = old {
                object[field] = old.clone();
            } else if let Some(object) = object.as_object_mut() {
                object.remove(field);
            }
        }
    }
    let env = |v: &Value| v["env"].as_object().is_some_and(|v| !v.is_empty());
    let args = |v: &Value| v["extra_args"].as_array().is_some_and(|v| !v.is_empty());
    if previous.router != remainder
        || previous.timeout_secs != next.timeout_secs
        || ((env(&previous.options) || env(&next.options))
            && previous.options["env"] != next.options["env"])
        || ((args(&previous.options) || args(&next.options))
            && previous.options["extra_args"] != next.options["extra_args"])
    {
        return Err(
            "Other launch options changed. Use an explicit Stop and Start to use those options."
                .into(),
        );
    }
    if changes.is_empty() {
        return Err("No restart-required settings differ from the live launch.".into());
    }
    check_replacement_bindings(&DesktopTarget::from_router(&next.router["server"]), owner)?;
    Ok((previous, next, changes))
}

fn check_replacement_bindings(next: &DesktopTarget, owner: &DesktopOwner) -> Result<(), String> {
    if next
        .web
        .as_ref()
        .is_some_and(|web| web.port == next.api.port)
    {
        return Err("The separate web port must differ from the API port.".into());
    }
    for binding in std::iter::once(&next.api).chain(next.web.as_ref()) {
        if !binding.binds().is_some_and(|addresses| {
            addresses.into_iter().all(|addr| {
                sys::desktop_bind_available(addr)
                    || ((binding == &owner.launch.target.api
                        || Some(binding) == owner.launch.target.web.as_ref())
                        && owner.launch.identity.serves(addr))
            })
        }) {
            return Err(format!(
                "{} is occupied or cannot be verified as available. No process was stopped.",
                binding.label()
            ));
        }
    }
    Ok(())
}

pub(crate) fn desktop_review_settings(
    cfg: &Value,
    owner: &DesktopOwner,
    remembered: Option<DesktopRun>,
) -> Result<DesktopSettings, String> {
    settings_recipe(&config::state_path(), owner, remembered, cfg).map(|(_, _, changes)| changes)
}

pub(crate) fn desktop_apply_settings(
    cfg: &Value,
    owner: &DesktopOwner,
    remembered: Option<DesktopRun>,
    model: &str,
    review: &[(&str, Value)],
    verify_config: impl FnOnce() -> Result<(), String>,
    save: impl FnOnce() -> Result<(), String>,
) -> (Option<DesktopRestore>, Result<DesktopRun, String>) {
    let mut restore = None;
    let result = (|| {
        let path = config::state_path();
        let _lock = desktop_lock(&path)?;
        let (previous, recipe, changes) = settings_recipe(&path, owner, remembered, cfg)?;
        if changes != review {
            return Err(
                "The launch settings changed since confirmation. Review them again.".into(),
            );
        }
        let health = health_at(&desktop_agent(), owner.peer)
            .filter(|h| h.loaded && h.error.is_none())
            .ok_or("Basalt is no longer ready. No process was stopped.")?;
        if health.model.as_deref() != Some(model) {
            return Err(
                "The live model changed since confirmation. No process was stopped.".into(),
            );
        }
        stop_desktop_if(&path, owner, || {
            recipe.validate_paths()?;
            check_replacement_bindings(
                &DesktopTarget::from_router(&recipe.router["server"]),
                owner,
            )?;
            verify_config()
        })?;
        let expected_model = previous.replacement_model(&recipe, health.model.as_deref());
        // Settings do not change the selection; leave the saved edits pending on Restore.
        restore = Some(DesktopRestore {
            recipe: previous,
            selection: None,
            model: health.model,
        });
        save().map_err(|e| {
            format!("Basalt stopped, but settings were not committed: {e}. No replacement started.")
        })?;
        launch_recipe(recipe, &owner.launch.target, &path, expected_model)
    })();
    (restore, result)
}

impl DesktopRecipe {
    fn from_config(cfg: &Value) -> Result<Self, String> {
        let mut router = generate_serve_config(cfg)?;
        let target = DesktopTarget::from_config(cfg);
        if DesktopTarget::from_router(&router["server"]) != target {
            return Err("Invalid Basalt listen address or port.".into());
        }
        let pack = resolve_desktop_pack(&config::model_path(cfg)?)?;
        router["models"][0]["model"] = json!(pack);
        let (dir, binary) = resolve_desktop_engine(&config::active_engine_dir(cfg)?)?;
        Ok(Self {
            dir,
            binary,
            router,
            options: desktop_spawn_options(cfg),
            timeout_secs: config::i(cfg, "startup_timeout", 300).max(1) as u64,
        })
    }
}

pub(crate) fn desktop_pack_path(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    if cfg!(windows) {
        // Rust canonicalization returns verbatim paths. Keep Basalt's usual slash form.
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            return Some(format!("//{}", unc.replace('\\', "/")));
        }
        return Some(path.trim_start_matches(r"\\?\").replace('\\', "/"));
    }
    Some(path.to_owned())
}

fn resolve_desktop_engine(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let dir = path
        .canonicalize()
        .map_err(|e| format!("Cannot locate Basalt: {e}"))?;
    let binary = sys::engine_binary(&dir)
        .canonicalize()
        .map_err(|e| format!("Cannot locate the Basalt executable: {e}"))?;
    if !binary.is_file() {
        return Err("The Basalt executable is not a file.".into());
    }
    Ok((dir, binary))
}

pub(crate) fn resolve_desktop_pack(model: &Path) -> Result<String, String> {
    if !model.is_file() {
        return Err(format!("Model pack not found: {}", model.display()));
    }
    let model = model
        .canonicalize()
        .map_err(|e| format!("Cannot locate the model pack: {e}"))?;
    desktop_pack_path(&model).ok_or_else(|| "The pack path is not valid text.".into())
}

/// The live recipe is never serialized as a second config. After reopen,
/// replay needs the sealed router and (for custom launches) matching saved options.
#[derive(Clone)]
struct DesktopRecipe {
    dir: PathBuf,
    binary: PathBuf,
    router: Value,
    options: Value,
    timeout_secs: u64,
}

impl DesktopRecipe {
    fn pack(&self) -> Result<&str, String> {
        self.router["models"][0]["model"]
            .as_str()
            .ok_or_else(|| "No exact launch pack.".into())
    }

    fn replacement_model(&self, next: &Self, observed: Option<&str>) -> Option<String> {
        let model = observed?;
        let old_alias = &self.router["models"][0]["alias"];
        let new_alias = &next.router["models"][0]["alias"];
        // Health can be unnamed or report something other than the router alias.
        // Use the next alias only if the previous live reply corroborated that mapping.
        if old_alias.as_str() == Some(model) {
            return new_alias
                .as_str()
                .filter(|alias| !alias.trim().is_empty())
                .map(str::to_owned);
        }
        (old_alias == new_alias && self.pack().ok()? == next.pack().ok()?).then(|| model.to_owned())
    }

    fn validate_paths(&self) -> Result<(), String> {
        let (_, binary) = resolve_desktop_engine(&self.dir)?;
        let pack = self.pack()?;
        if binary != self.binary || resolve_desktop_pack(Path::new(pack))? != pack {
            return Err("The executable or pack path changed.".into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct DesktopRun {
    recipe: DesktopRecipe,
    launch: DesktopLaunch,
    expected_model: Option<String>,
}

impl DesktopRun {
    pub fn target(&self) -> &DesktopTarget {
        &self.launch.target
    }

    pub fn identity(&self) -> &sys::ProcessIdentity {
        &self.launch.identity
    }

    pub fn expected_model(&self) -> Option<&str> {
        self.expected_model.as_deref()
    }

    pub fn matches(&self, snapshot: &DesktopSnapshot) -> bool {
        snapshot
            .owner
            .as_ref()
            .is_some_and(|owner| owner.launch == self.launch)
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.launch.timeout_secs)
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

fn desktop_spawn_options(cfg: &Value) -> Value {
    json!({"env": cfg["env"], "extra_args": cfg["extra_args"]})
}

fn has_spawn_options(options: &Value) -> bool {
    options["env"].as_object().is_some_and(|v| !v.is_empty())
        || options["extra_args"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
}

pub(crate) fn desktop_options_hash(cfg: &Value) -> [u8; 32] {
    // serde_json sorts object keys; keep argument order and all JSON value types.
    sha256(&serde_json::to_vec(&[&cfg["env"], &cfg["extra_args"]]).unwrap())
}

fn launch_recipe(
    recipe: DesktopRecipe,
    seen: &DesktopTarget,
    state_path: &Path,
    expected_model: Option<String>,
) -> Result<DesktopRun, String> {
    recipe.validate_paths()?;
    let pack = recipe.pack()?.to_owned();
    let target = DesktopTarget::from_router(&recipe.router["server"]);
    ensure_idle(state_path, seen, &target)?;
    let router_path = std::path::absolute(config::serve_config_path())
        .map_err(|e| format!("Cannot resolve the Basalt launch path: {e}"))?;
    let router = serde_json::to_vec_pretty(&recipe.router).unwrap();
    std::fs::write(&router_path, &router)
        .map_err(|e| format!("Cannot write {}: {e}", router_path.display()))?;
    let router_mtime = std::fs::metadata(&router_path)
        .and_then(|meta| meta.modified())
        .ok();
    let custom = has_spawn_options(&recipe.options);
    // An older reader ignores custom_spawn. Never also give it a default seal.
    let default_spawn_router_mtime = router_mtime.filter(|_| !custom);
    let custom_spawn = router_mtime
        .filter(|_| custom)
        .map(|router_mtime| DesktopCustomSpawn {
            router_mtime,
            router_hash: sha256(&router),
            options_hash: Some(desktop_options_hash(&recipe.options)),
        });
    // Repeat the guard after writing the router, immediately before spawning.
    ensure_idle(state_path, seen, &target)?;
    let log = config::log_path();
    let mut child = spawn_serve(
        &recipe.options,
        &recipe.binary,
        &recipe.dir,
        &router_path,
        &log,
    )?;
    let record = (|| {
        let identity = sys::ProcessIdentity::read(child.id())
            .filter(|p| p.executable == recipe.binary)
            .ok_or("The launched Basalt executable could not be verified. See Logs.")?;
        let launch = DesktopLaunch {
            identity,
            target: target.clone(),
            pack,
            started_secs: unix_seconds(),
            timeout_secs: recipe.timeout_secs,
            default_spawn_router_mtime,
            default_spawn_router_hash: default_spawn_router_mtime.map(|_| sha256(&router)),
            custom_spawn,
        };
        save_state(&State {
            pid: Some(child.id()),
            started: Some(now_iso()),
            engine_dir: Some(recipe.dir.to_string_lossy().into_owned()),
            serve_config: Some(router_path.to_string_lossy().into_owned()),
            host: Some(target.api.host.clone()),
            port: Some(target.api.port),
            log: Some(log.to_string_lossy().into_owned()),
            launch: Some(launch.clone()),
        })?;
        Ok(DesktopRun {
            recipe,
            launch,
            expected_model,
        })
    })();
    if record.is_err() {
        // This is our freshly spawned, unreaped Child, not a recorded PID.
        let _ = child.kill();
        // Never let a second action proceed while this unrecorded child is unresolved.
        let _ = child.wait();
        return record;
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    record
}

fn still_owns(path: &Path, owner: &DesktopOwner) -> bool {
    read_desktop_state(path).ok().is_some_and(|s| {
        s.desktop_launch(path, &owner.launch.target) == Some(&owner.launch)
            && owner
                .launch
                .target
                .api
                .candidates(&sys::desktop_ips())
                .contains(&owner.peer)
            && owner.launch.identity.serves(owner.peer)
    })
}

fn reported_basalt_version(text: &str) -> Option<String> {
    let version = text.trim();
    let version = version
        .strip_prefix("Basalt ")
        .or_else(|| version.strip_prefix("basalt "))
        .unwrap_or(version);
    let numeric = version.strip_prefix('v').unwrap_or(version);
    if numeric.len() > 64
        || !numeric
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return None;
    }
    let core = numeric.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    parts.next()?.parse::<u64>().ok()?;
    parts.next()?.parse::<u64>().ok()?;
    parts.next()?.parse::<u64>().ok()?;
    parts.next().is_none().then(|| format!("v{numeric}"))
}

/// Only probe the executable of the same verified owner, never the saved path.
#[cfg(target_os = "linux")]
pub(crate) fn desktop_running_version(owner: &DesktopOwner) -> Option<String> {
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    let path = config::state_path();
    if !still_owns(&path, owner) {
        return None;
    }
    let pinned = File::open(format!("/proc/{}/exe", owner.launch.identity.pid)).ok()?;
    let executable = format!("/proc/self/fd/{}", pinned.as_raw_fd());
    if !owner.launch.identity.is_current() {
        return None;
    }
    let mut cmd = Command::new(executable);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    sys::hide_window(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let version = stdout
            .take(256)
            .read_to_string(&mut text)
            .ok()
            .and_then(|_| reported_basalt_version(&text));
        let _ = tx.send(version);
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let version = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()??;
    still_owns(&path, owner).then_some(version)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn desktop_running_version(_: &DesktopOwner) -> Option<String> {
    // A path on disk need not be the image the process actually loaded.
    // Without a pinned process image, only the server's own health may supply a version.
    None
}

fn stop_desktop(path: &Path, owner: &DesktopOwner) -> Result<(), String> {
    stop_desktop_if(path, owner, || Ok(()))
}

fn stop_desktop_if(
    path: &Path,
    owner: &DesktopOwner,
    check: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut verified = Ok(());
    if !owner.launch.identity.terminate(|| {
        verified = check();
        verified.is_ok() && still_owns(path, owner)
    }) {
        verified?;
        return Err("Ownership changed or Basalt did not exit. No replacement was started.".into());
    }
    if read_desktop_state(path)?.launch.as_ref() != Some(&owner.launch) {
        return Err("The launch record changed. No replacement was started.".into());
    }
    std::fs::remove_file(path).map_err(|e| format!("Could not clear the stopped launch: {e}"))
}

pub(crate) fn desktop_stop(owner: &DesktopOwner) -> Result<(), String> {
    let path = config::state_path();
    let _lock = desktop_lock(&path)?;
    stop_desktop(&path, owner)
}

#[derive(Clone)]
pub(crate) enum DesktopSelection {
    Pack(PathBuf),
    Engine(PathBuf),
}

#[derive(Clone)]
pub(crate) struct DesktopRestore {
    recipe: DesktopRecipe,
    pub selection: Option<DesktopSelection>,
    pub model: Option<String>,
}

impl DesktopRestore {
    pub fn name(&self) -> &str {
        if let Some(model) = self.model.as_deref() {
            return model;
        }
        let (path, fallback) = match &self.selection {
            Some(DesktopSelection::Pack(path)) => (path, "previous pack"),
            Some(DesktopSelection::Engine(path)) => (path, "previous engine"),
            None => return "previous launch",
        };
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(fallback)
    }
}

fn live_recipe(
    path: &Path,
    owner: &DesktopOwner,
    remembered: Option<DesktopRun>,
    load_options: impl FnOnce() -> Result<Value, String>,
) -> Result<DesktopRecipe, String> {
    let state = read_desktop_state(path)?;
    let (_, router) = state
        .desktop_launch_router(path, &owner.launch.target)
        .filter(|(launch, _)| *launch == &owner.launch)
        .ok_or("Launch ownership changed; no process was stopped.")?;
    if let Some(run) = remembered.filter(|run| run.launch == owner.launch) {
        return if run.recipe.router == router.value {
            Ok(run.recipe)
        } else {
            Err("The live router changed. No process was stopped.".into())
        };
    }
    if !router.sealed {
        return Err(DESKTOP_REPLAY_UNAVAILABLE.into());
    }
    let options = if owner.launch.custom_spawn.is_some() {
        let options = load_options().map_err(|_| DESKTOP_REPLAY_UNAVAILABLE)?;
        if !owner
            .launch
            .saved_options_match(desktop_options_hash(&options))
        {
            return Err(DESKTOP_REPLAY_UNAVAILABLE.into());
        }
        options
    } else {
        Value::Null
    };
    Ok(DesktopRecipe {
        dir: PathBuf::from(state.engine_dir.ok_or("No verified engine directory.")?),
        binary: owner.launch.identity.executable.clone(),
        router: router.value,
        options,
        timeout_secs: owner.launch.timeout_secs,
    })
}

pub(crate) fn desktop_switch(
    owner: &DesktopOwner,
    remembered: Option<DesktopRun>,
    cfg: &Value,
    change: &DesktopSelection,
    confirmed_model: Option<&str>,
    check_config: impl FnOnce() -> Result<(), String>,
    save_selection: impl FnOnce() -> Result<(), String>,
) -> (Option<DesktopRestore>, Result<DesktopRun, String>) {
    desktop_switch_at(
        &config::state_path(),
        owner,
        (cfg, remembered),
        change,
        confirmed_model,
        check_config,
        save_selection,
    )
}

fn desktop_switch_at(
    path: &Path,
    owner: &DesktopOwner,
    (cfg, remembered): (&Value, Option<DesktopRun>),
    change: &DesktopSelection,
    confirmed_model: Option<&str>,
    check_config: impl FnOnce() -> Result<(), String>,
    save_selection: impl FnOnce() -> Result<(), String>,
) -> (Option<DesktopRestore>, Result<DesktopRun, String>) {
    let mut restore = None;
    let result = (|| {
        let _lock = desktop_lock(path)?;
        let previous = live_recipe(path, owner, remembered, || Ok(desktop_spawn_options(cfg)))?;
        let mut next = previous.clone();
        let undo = match change {
            DesktopSelection::Pack(pack) => {
                next.router["models"][0]["model"] = json!(resolve_desktop_pack(pack)?);
                DesktopSelection::Pack(PathBuf::from(previous.pack()?))
            }
            DesktopSelection::Engine(dir) => {
                (next.dir, next.binary) = resolve_desktop_engine(dir)?;
                DesktopSelection::Engine(previous.dir.clone())
            }
        };
        next.validate_paths()?;
        let health = health_at(&desktop_agent(), owner.peer)
            .filter(|h| h.loaded && h.error.is_none())
            .ok_or("Basalt is no longer ready. No process was stopped.")?;
        if health.model.as_deref() != confirmed_model {
            return Err(
                "The live model changed since confirmation. No process was stopped.".into(),
            );
        }
        stop_desktop_if(path, owner, check_config)?;
        let expected_model = previous.replacement_model(&next, health.model.as_deref());
        restore = Some(DesktopRestore {
            recipe: previous,
            selection: Some(undo),
            model: health.model,
        });
        save_selection()?;
        launch_recipe(next, &owner.launch.target, path, expected_model)
    })();
    (restore, result)
}

pub(crate) fn desktop_restore(
    restore: &DesktopRestore,
    seen: &DesktopTarget,
    save_selection: impl FnOnce() -> Result<(), String>,
) -> Result<DesktopRun, String> {
    let path = config::state_path();
    let _lock = desktop_lock(&path)?;
    restore.recipe.validate_paths()?;
    ensure_idle(
        &path,
        seen,
        &DesktopTarget::from_router(&restore.recipe.router["server"]),
    )?;
    save_selection()?;
    launch_recipe(restore.recipe.clone(), seen, &path, restore.model.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;

    #[test]
    fn serve_config_engine_args_and_server() {
        let tmp = std::env::temp_dir();
        let cfg = json!({
            "engines_dir": tmp, "engine_dir": tmp, "models_dir": tmp, "model_pack": "m.basalt",
            "model_alias": "qwen4", "host": "0.0.0.0", "port": 8080,
            "engine_args": {"kv": "int8", "max-context": 262144, "ple-io": "ram", "draft": false, "spec": 0}
        });
        let sc = generate_serve_config(&cfg).unwrap();
        assert_eq!(sc["version"], json!(2));
        let entry = &sc["models"][0];
        assert_eq!(entry["alias"], json!("qwen4"));
        assert_eq!(entry["kv"], json!("int8"));
        assert_eq!(entry["max-context"], json!(262144));
        assert_eq!(entry["spec"], json!(0));
        assert!(entry.get("draft").is_none());
        assert_eq!(sc["server"], json!({"host": "0.0.0.0", "port": 8080}));
        let model = entry["model"].as_str().unwrap();
        assert!(model.ends_with("/m.basalt"));
        assert!(!model.contains('\\'));
    }

    #[test]
    fn serve_config_web_options() {
        let tmp = std::env::temp_dir();
        let cfg = json!({
            "engines_dir": tmp, "engine_dir": tmp, "models_dir": tmp, "model_pack": "m.basalt",
            "host": "0.0.0.0", "port": 8080, "engine_args": {},
            "web": {"port": 8090, "host": "0.0.0.0", "open": true}
        });
        let sc = generate_serve_config(&cfg).unwrap();
        assert_eq!(sc["server"]["web-port"], json!(8090));
        assert_eq!(sc["server"]["web-host"], json!("0.0.0.0"));
        assert_eq!(sc["server"]["open"], json!(true));
    }

    #[test]
    fn urls_with_and_without_web_port() {
        let cfg = json!({"host": "0.0.0.0", "port": 8080, "web": {"port": null, "host": "127.0.0.1", "open": false}});
        let u = urls(&cfg);
        assert_eq!(u["api"], json!("http://127.0.0.1:8080/v1"));
        assert_eq!(u["ui"], json!("http://127.0.0.1:8080/"));
        let cfg2 = json!({"host": "0.0.0.0", "port": 8080, "web": {"port": 8090, "host": "127.0.0.1", "open": false}});
        let u2 = urls(&cfg2);
        assert_eq!(u2["ui"], json!("http://127.0.0.1:8090/"));
        assert_eq!(u2["ui_lan"], json!([]));
        let cfg3 = json!({"host": "0.0.0.0", "port": 8080, "web": {"port": 8090, "host": "0.0.0.0", "open": false}});
        let u3 = urls(&cfg3);
        assert_eq!(
            u3["ui_lan"].as_array().unwrap().len(),
            u3["lan"].as_array().unwrap().len()
        );
    }

    #[test]
    fn desktop_reports_only_the_verified_api_listener() {
        let cfg = json!({"host":"192.0.2.12", "port":8123,
                         "web":{"host":"127.0.0.1", "port":8125}});
        let lan = "192.0.2.12".parse().unwrap();
        let target = DesktopTarget::from_config(&cfg);
        let interface = target.api.candidates(&[lan]);
        assert_eq!(interface.len(), 1);
        assert!(!interface[0].ip().is_loopback());
        assert_eq!(api_url(interface[0]), "http://192.0.2.12:8123/v1");
        let mut wildcard = target.api;
        wildcard.host = "0.0.0.0".into();
        let addresses: Vec<_> = wildcard
            .candidates(&[lan])
            .into_iter()
            .map(api_url)
            .collect();
        assert_eq!(
            addresses,
            ["http://127.0.0.1:8123/v1", "http://192.0.2.12:8123/v1"]
        );
        wildcard.host = "::".into();
        assert!(wildcard
            .candidates(&[lan])
            .into_iter()
            .map(api_url)
            .any(|u| u == "http://[::1]:8123/v1"));
    }

    fn local_http(listener: TcpListener, body: &str) -> std::thread::JoinHandle<()> {
        use std::io::Write;
        listener.set_nonblocking(true).unwrap();
        let body = body.to_owned();
        std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(200)))
                        .unwrap();
                    let mut buffer = [0; 4096];
                    if stream.read(&mut buffer).unwrap_or(0) > 0 {
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    }

    #[test]
    fn desktop_poll_distinguishes_ready_loading_failed_and_occupied() {
        let no_record =
            std::env::temp_dir().join(format!("none-desktop-{}.json", std::process::id()));
        for (body, phase) in [
            (r#"{"model":"alpha","loaded":true}"#, DesktopPhase::Ready),
            (
                r#"{"loaded":false,"stage":"mapping","percent":0}"#,
                DesktopPhase::Loading,
            ),
            (
                r#"{"loaded":false,"error":"fixture failed"}"#,
                DesktopPhase::Failed,
            ),
            (
                r#"{"status":"not a health response"}"#,
                DesktopPhase::Unavailable,
            ),
        ] {
            let api = TcpListener::bind("127.0.0.1:0").unwrap();
            let web = TcpListener::bind("127.0.0.1:0").unwrap();
            let api_addr = api.local_addr().unwrap();
            let web_addr = web.local_addr().unwrap();
            let selected = DesktopTarget::from_config(
                &json!({"host":"127.0.0.1", "port":api_addr.port(), "web":{"port":web_addr.port()}}),
            );
            assert!(ensure_idle(&no_record, &selected, &selected).is_err());
            // Keep the listener occupied even after the request worker exits.
            let api_job = local_http(api.try_clone().unwrap(), body);
            let web_job = (phase == DesktopPhase::Ready)
                .then(|| local_http(web.try_clone().unwrap(), "web fixture"));
            let (observed, snapshot) = desktop_observe(&no_record, &selected, None);
            assert_eq!(selected, observed);
            assert_eq!(snapshot.phase, phase);
            assert!(snapshot.owner.is_none() && !snapshot.can_start);
            if phase == DesktopPhase::Ready {
                assert_eq!(snapshot.apis, [(api_addr, format!("http://{api_addr}/v1"))]);
                assert_eq!(snapshot.web, Some(format!("http://{web_addr}/")));
            } else {
                assert!(snapshot.apis.is_empty() && snapshot.web.is_none());
            }
            if phase == DesktopPhase::Loading {
                let h = snapshot.health.unwrap();
                assert_eq!(h.percent, Some(0.0));
                assert_eq!(h.stage.as_deref(), Some("mapping"));
            }
            api_job.join().unwrap();
            if let Some(job) = web_job {
                job.join().unwrap();
            }
            drop((api, web));
            assert_eq!(
                desktop_observe(&no_record, &selected, None).1.phase,
                DesktopPhase::Stopped
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dead_and_legacy_records_do_not_override_configured_external_api_or_web() {
        let path = std::env::temp_dir().join("legacy-desktop-record.json");
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let mut got = Vec::new();
        for same_port in [false, true] {
            let api = TcpListener::bind("127.0.0.1:0").unwrap();
            let web = TcpListener::bind("127.0.0.1:0").unwrap();
            let api_addr = api.local_addr().unwrap();
            let web_addr = web.local_addr().unwrap();
            let unused = TcpListener::bind("127.0.0.1:0").unwrap();
            let recorded = if same_port {
                api_addr.port()
            } else {
                unused.local_addr().unwrap().port()
            };
            let text = json!({"pid":pid,"port":recorded,"host":"127.0.0.1"}).to_string();
            std::fs::write(&path, &text).unwrap();
            let selected = DesktopTarget::from_config(
                &json!({"host":"127.0.0.1","port":api_addr.port(),"web":{"port":web_addr.port()}}),
            );
            let api_job = local_http(
                api.try_clone().unwrap(),
                r#"{"loaded":true,"model":"fixture"}"#,
            );
            let web_job = local_http(web.try_clone().unwrap(), "synthetic web");
            let (observed, snap) = desktop_observe(&path, &selected, None);
            assert!(!snap.can_start && snap.owner.is_none());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            got.push((
                observed == selected,
                snap.phase,
                snap.apis == [(api_addr, format!("http://{api_addr}/v1"))],
                snap.web == Some(format!("http://{web_addr}/")),
            ));
            api_job.join().unwrap();
            web_job.join().unwrap();
        }
        assert_eq!(got, [(true, DesktopPhase::Ready, true, true); 2]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_lost_record_only_reports_health_from_watched_listeners() {
        let path =
            std::env::temp_dir().join(format!("lost-desktop-record-{}.json", std::process::id()));
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let web = TcpListener::bind("127.0.0.1:0").unwrap();
        let api_addr = api.local_addr().unwrap();
        let web_addr = web.local_addr().unwrap();
        let target = DesktopTarget::from_config(&json!({
            "host":"127.0.0.1", "port":api_addr.port(), "web":{"port":web_addr.port()}
        }));
        let watch = sys::ProcessIdentity::read(std::process::id()).unwrap();
        let mut reused = json!(watch);
        reused["creation"] = json!("different creation");
        let reused = serde_json::from_value(reused).unwrap();
        let (_, unverified) = desktop_observe(&path, &target, Some(&reused));
        assert_eq!(unverified.phase, DesktopPhase::Unavailable);
        assert!(!unverified.watch_exited && !unverified.can_start);
        for listener in [&api, &web] {
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock,
                "an unverified listener must not be probed"
            );
        }

        let api_job = local_http(
            api.try_clone().unwrap(),
            r#"{"model":"alpha","loaded":true}"#,
        );
        let web_job = local_http(web.try_clone().unwrap(), "synthetic web");
        let (observed, read_only) = desktop_observe(&path, &target, Some(&watch));
        api_job.join().unwrap();
        web_job.join().unwrap();
        assert_eq!(observed, target);
        assert_eq!(read_only.phase, DesktopPhase::Ready);
        assert_eq!(read_only.health.unwrap().model.as_deref(), Some("alpha"));
        assert_eq!(read_only.apis, [(api_addr, api_url(api_addr))]);
        assert_eq!(read_only.web, Some(format!("http://{web_addr}/")));
        assert!(!read_only.watch_exited && !read_only.can_start && read_only.owner.is_none());
        assert!(read_only.launch_pack.is_none() && read_only.sealed_settings.is_none());
        assert!(ensure_idle(&path, &target, &target).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_worker_refuses_missing_reused_mismatched_and_lost_ownership() {
        let root = std::env::temp_dir().join(format!("desktop-owner-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        let identity = sys::ProcessIdentity::read(std::process::id()).unwrap();
        std::os::unix::fs::symlink(&identity.executable, sys::engine_binary(&root)).unwrap();
        let path = root.join("server.json");
        let router = root.join("serve.json");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let peer = listener.local_addr().unwrap();
        let pack = root
            .join("alpha-pack.basalt")
            .to_string_lossy()
            .into_owned();
        let target = DesktopTarget::from_config(&json!({"host":"127.0.0.1", "port":peer.port()}));
        let launch = DesktopLaunch {
            identity,
            target: target.clone(),
            pack: pack.clone(),
            started_secs: unix_seconds(),
            timeout_secs: 60,
            default_spawn_router_mtime: None,
            default_spawn_router_hash: None,
            custom_spawn: None,
        };
        let owner = DesktopOwner {
            launch: launch.clone(),
            peer,
        };
        let state = State {
            pid: Some(launch.identity.pid),
            host: Some(target.api.host.clone()),
            port: Some(peer.port()),
            serve_config: Some(router.to_string_lossy().into_owned()),
            engine_dir: Some(root.to_string_lossy().into_owned()),
            launch: Some(launch),
            ..Default::default()
        };
        std::fs::write(
            &router,
            json!({"server":{"host":"127.0.0.1","port":peer.port()},"models":[{"model":pack}]})
                .to_string(),
        )
        .unwrap();
        assert!(stop_desktop(&path, &owner).is_err());
        let mut reused = json!(state);
        reused["launch"]["identity"]["creation"] = json!("different creation");
        std::fs::write(&path, reused.to_string()).unwrap();
        assert!(stop_desktop(&path, &owner).is_err());
        assert!(ensure_idle(&path, &target, &target).is_err());
        let mut mismatch = json!(state);
        mismatch["port"] = json!(peer.port() ^ 1);
        std::fs::write(&path, mismatch.to_string()).unwrap();
        assert!(stop_desktop(&path, &owner).is_err());
        std::fs::write(&path, json!(state).to_string()).unwrap();
        assert!(
            still_owns(&path, &owner),
            "fixture matches while being painted"
        );
        drop(listener);
        assert!(
            stop_desktop(&path, &owner).is_err(),
            "worker cannot stop after the same process stopped serving the endpoint"
        );
        assert_eq!(read_desktop_state(&path).unwrap(), state);
        assert_eq!(
            desktop_observe(&path, &target, None).1.phase,
            DesktopPhase::Starting
        );
        let pending = DesktopTarget::from_config(&json!({"host":"127.0.0.1", "port":0}));
        let (observed, starting) = desktop_observe(&path, &pending, None);
        assert_eq!(
            observed, target,
            "the next-start config cannot hide an owned startup"
        );
        assert_eq!(starting.phase, DesktopPhase::Starting);
        assert!(starting.owner.is_none() && starting.apis.is_empty() && !starting.can_start);
        std::fs::remove_file(&path).unwrap();
        let (_, unresolved) = desktop_observe(&path, &observed, starting.watched_launch.as_ref());
        assert_eq!(unresolved.phase, DesktopPhase::Unavailable);
        assert!(!unresolved.watch_exited && !unresolved.can_start);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_switch_does_not_save_or_launch_after_stop_refusal() {
        use std::io::Write;
        let root = std::env::temp_dir().join("desktop-switch-guard");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        let identity = sys::ProcessIdentity::read(std::process::id()).unwrap();
        std::os::unix::fs::symlink(&identity.executable, sys::engine_binary(&root)).unwrap();
        let a = root.join("alpha.basalt");
        let b = root.join("beta.basalt");
        std::fs::write(&a, b"A").unwrap();
        std::fs::write(&b, b"B").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let peer = listener.local_addr().unwrap();
        let cfg =
            json!({"host":"127.0.0.1", "port":peer.port(), "engine_dir":root, "model_pack":a});
        let router = root.join("serve.json");
        std::fs::write(&router, generate_serve_config(&cfg).unwrap().to_string()).unwrap();
        let path = root.join("server.json");
        let launch = DesktopLaunch {
            identity,
            target: DesktopTarget::from_config(&cfg),
            pack: desktop_pack_path(&a).unwrap(),
            started_secs: unix_seconds(),
            timeout_secs: 5,
            default_spawn_router_mtime: Some(
                std::fs::metadata(&router).unwrap().modified().unwrap(),
            ),
            default_spawn_router_hash: Some(sha256(&std::fs::read(&router).unwrap())),
            custom_spawn: None,
        };
        let state = json!(State {
            pid: Some(launch.identity.pid),
            port: Some(peer.port()),
            host: Some("127.0.0.1".into()),
            engine_dir: Some(root.to_string_lossy().into_owned()),
            serve_config: Some(router.to_string_lossy().into_owned()),
            launch: Some(launch.clone()),
            ..Default::default()
        });
        let owner = DesktopOwner { launch, peer };
        for (model, diagnostic) in [
            ("alpha", "Ownership changed"),
            ("different", "live model changed"),
        ] {
            std::fs::write(&path, state.to_string()).unwrap();
            assert!(still_owns(&path, &owner));
            let lost = path.clone();
            let reply = listener.try_clone().unwrap();
            let worker = std::thread::spawn(move || {
                reply.set_nonblocking(true).unwrap();
                let until = Instant::now() + Duration::from_secs(3);
                let mut stream = loop {
                    if let Ok((stream, _)) = reply.accept() {
                        break stream;
                    }
                    assert!(
                        Instant::now() < until,
                        "the switch did not recheck live health"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut body = [0; 2048];
                assert!(stream.read(&mut body).unwrap() > 0);
                // Invalidate the ownership record BEFORE sending health. No signal is safe.
                std::fs::write(lost, "{}").unwrap();
                let body = format!(r#"{{"loaded":true,"model":"{model}"}}"#);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let (restore, result) = desktop_switch_at(
                &path,
                &owner,
                (&cfg, None),
                &DesktopSelection::Pack(b.clone()),
                Some("alpha"),
                || Ok(()),
                || panic!("a refused stop must not commit a selection or launch a child"),
            );
            worker.join().unwrap();
            assert!(restore.is_none());
            assert!(
                matches!(result, Err(e) if e.contains(diagnostic)),
                "refusal must explain {diagnostic}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reopened_desktop_recipe_refuses_a_changed_router_with_the_same_mtime() {
        for custom in [false, true] {
            assert_replay_requires_sealed_router(custom);
        }
    }

    #[cfg(target_os = "linux")]
    fn assert_replay_requires_sealed_router(custom: bool) {
        let root = std::env::temp_dir().join("desktop-replay-router");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        let identity = sys::ProcessIdentity::read(std::process::id()).unwrap();
        std::os::unix::fs::symlink(&identity.executable, sys::engine_binary(&root)).unwrap();
        let pack = root.join("alpha.basalt");
        std::fs::write(&pack, b"fixture").unwrap();
        let cfg = json!({"host":"127.0.0.1", "port":8123, "engine_dir":root,
                         "model_pack":pack, "engine_args":{"max-context":262144}});
        let options: Value = serde_json::from_str(r#"{"env":{"Z":"two","A":"one"}}"#).unwrap();
        let reordered: Value = serde_json::from_str(r#"{"env":{"A":"one","Z":"two"}}"#).unwrap();
        let mut router = generate_serve_config(&cfg).unwrap();
        let text = serde_json::to_vec_pretty(&router).unwrap();
        let router_path = root.join("serve.json");
        std::fs::write(&router_path, &text).unwrap();
        let mtime = std::fs::metadata(&router_path).unwrap().modified().unwrap();
        let launch = DesktopLaunch {
            identity,
            target: DesktopTarget::from_config(&cfg),
            pack: desktop_pack_path(&pack).unwrap(),
            started_secs: unix_seconds(),
            timeout_secs: 5,
            default_spawn_router_mtime: (!custom).then_some(mtime),
            default_spawn_router_hash: (!custom).then(|| sha256(&text)),
            custom_spawn: custom.then(|| DesktopCustomSpawn {
                router_mtime: mtime,
                router_hash: sha256(&text),
                options_hash: Some(desktop_options_hash(&options)),
            }),
        };
        let path = root.join("server.json");
        std::fs::write(
            &path,
            json!(State {
                pid: Some(launch.identity.pid),
                port: Some(8123),
                host: Some("127.0.0.1".into()),
                engine_dir: Some(root.to_str().unwrap().into()),
                serve_config: Some(router_path.to_str().unwrap().into()),
                launch: Some(launch.clone()),
                ..Default::default()
            })
            .to_string(),
        )
        .unwrap();
        let owner = DesktopOwner {
            launch,
            peer: "127.0.0.1:8123".parse().unwrap(),
        };
        let load_options = || {
            assert!(
                custom,
                "a default launch never reads saved options for replay"
            );
            Ok(desktop_spawn_options(&reordered))
        };
        let remembered = DesktopRun {
            recipe: live_recipe(&path, &owner, None, load_options).unwrap(),
            launch: owner.launch.clone(),
            expected_model: None,
        };
        assert_eq!(
            remembered.recipe.options,
            if custom {
                desktop_spawn_options(&options)
            } else {
                Value::Null
            }
        );
        assert_eq!(remembered.recipe.router["models"][0]["max-context"], 262144);
        router["models"][0]["max-context"] = json!(8192);
        std::fs::write(&router_path, serde_json::to_vec_pretty(&router).unwrap()).unwrap();
        File::options()
            .write(true)
            .open(&router_path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert_eq!(
            std::fs::metadata(&router_path).unwrap().modified().unwrap(),
            mtime
        );
        assert!(matches!(
            live_recipe(&path, &owner, None, || panic!("verify the router before reading options")),
            Err(e) if e == DESKTOP_REPLAY_UNAVAILABLE
        ));
        assert!(live_recipe(&path, &owner, Some(remembered), load_options).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_identity_uses_the_exact_prior_selection_if_health_has_no_alias() {
        let recipe = DesktopRecipe {
            dir: PathBuf::from("fixture/v0.1.0"),
            binary: PathBuf::from("fixture/v0.1.0/bin/basalt"),
            router: json!({"models":[{"model":"fixture/alpha.basalt","alias":"not-confirmed-live"}]}),
            options: Value::Null,
            timeout_secs: 5,
        };
        let mut restore = DesktopRestore {
            selection: Some(DesktopSelection::Pack(PathBuf::from(
                recipe.pack().unwrap(),
            ))),
            recipe,
            model: None,
        };
        assert_eq!(restore.name(), "alpha.basalt");
        restore.selection = Some(DesktopSelection::Engine(restore.recipe.dir.clone()));
        assert_eq!(restore.name(), "v0.1.0");
        restore.model = Some("confirmed-live".into());
        assert_eq!(restore.name(), "confirmed-live");
    }

    #[test]
    fn tail_reads_last_lines() {
        let p = std::env::temp_dir().join(format!("basman-tail-{}.log", std::process::id()));
        std::fs::write(
            &p,
            (0..50).map(|i| format!("line {i}\n")).collect::<String>(),
        )
        .unwrap();
        assert_eq!(
            tail_file(&p, 5),
            vec!["line 45", "line 46", "line 47", "line 48", "line 49"]
        );
        assert!(tail_file(Path::new("Z:/no/such/file.log"), 5).is_empty());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn civil_time_sanity() {
        // 2026-12-18T11:29:09Z
        assert_eq!(civil_from_unix(1_797_593_349), (2026, 12, 18, 11, 29, 9));
    }
}
