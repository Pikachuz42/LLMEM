//! Start, stop and inspect a Basalt server (generated router config, detached process, /health).

use crate::config;
use crate::releases::{parse_version, version_str, Version};
use crate::sys;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The pid/state file recorded by `bman start`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub pid: Option<u32>,
    pub started: Option<String>,
    pub engine_dir: Option<String>,
    pub serve_config: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub log: Option<String>,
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
    let mut cmd = Command::new(&binary);
    cmd.current_dir(&engine_dir)
        .arg("serve")
        .arg("--config")
        .arg(&serve_path);
    if let Some(extra) = cfg.get("extra_args").and_then(|v| v.as_array()) {
        for a in extra {
            if let Some(s) = a.as_str() {
                cmd.arg(s);
            } else {
                cmd.arg(a.to_string());
            }
        }
    }
    apply_env(&mut cmd, cfg);
    let mut child =
        sys::spawn_detached(&mut cmd, &log).map_err(|e| format!("could not start basalt: {e}"))?;
    let pid = child.id();
    save_state(&State {
        pid: Some(pid),
        started: Some(now_iso()),
        engine_dir: Some(engine_dir.to_string_lossy().to_string()),
        serve_config: Some(serve_path.to_string_lossy().to_string()),
        host: Some(config::s(cfg, "host")),
        port: Some(config::i(cfg, "port", 8080) as u16),
        log: Some(log.to_string_lossy().to_string()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
