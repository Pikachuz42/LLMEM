//! Configuration, state directory and dotted-path helpers (JSON config, same files as v0.1).

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const CONFIG_ENV: &str = "BASALT_MANAGER_CONFIG";
pub const STATE_ENV: &str = "BASALT_MANAGER_STATE_DIR";
pub const DEFAULT_GITHUB_REPO: &str = "jesdga95/basalt";

/// Config keys whose change needs a server restart to take effect.
pub const SERVER_KEYS: &[&str] = &[
    "engine_dir",
    "engines_dir",
    "models_dir",
    "model_pack",
    "model_alias",
    "host",
    "port",
    "engine_args",
    "env",
    "extra_args",
    "web",
];

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn config_path() -> PathBuf {
    if let Some(p) = env_path(CONFIG_ENV) {
        return p;
    }
    if cfg!(windows) {
        let base = env_path("APPDATA").unwrap_or_else(home);
        base.join("basalt-manager").join("config.json")
    } else {
        let base = env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"));
        base.join("basalt-manager").join("config.json")
    }
}

pub fn state_dir() -> PathBuf {
    if let Some(p) = env_path(STATE_ENV) {
        return p;
    }
    if cfg!(windows) {
        let base = env_path("LOCALAPPDATA").unwrap_or_else(home);
        base.join("basalt-manager")
    } else {
        let base =
            env_path("XDG_STATE_HOME").unwrap_or_else(|| home().join(".local").join("state"));
        base.join("basalt-manager")
    }
}

pub fn home() -> PathBuf {
    env_path("USERPROFILE")
        .or_else(|| env_path("HOME"))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn logs_dir() -> PathBuf {
    state_dir().join("logs")
}

pub fn log_path() -> PathBuf {
    logs_dir().join("server.log")
}

pub fn state_path() -> PathBuf {
    state_dir().join("server.json")
}

pub fn serve_config_path() -> PathBuf {
    state_dir().join("serve.json")
}

pub fn downloads_dir() -> PathBuf {
    state_dir().join("downloads")
}

/// Default `web` section of the config.
pub fn web_defaults() -> Value {
    json!({ "port": Value::Null, "host": "127.0.0.1", "open": false })
}

pub fn default_config() -> Value {
    json!({
        "engines_dir": "",
        "engine_dir": "",
        "models_dir": "",
        "model_pack": "",
        "model_alias": "qwen4",
        "host": "0.0.0.0",
        "port": 8080,
        "engine_args": { "kv": "int8", "max-context": 262144, "ple-io": "ram" },
        "env": {},
        "extra_args": [],
        "restart_on_upgrade": true,
        "github_repo": DEFAULT_GITHUB_REPO,
        "startup_timeout": 300,
        "hf_author": "jesdga",
        "web": web_defaults(),
    })
}

/// Load the config (defaults merged in). `required=false` returns the defaults when missing.
pub fn load_config(path: Option<&Path>, required: bool) -> Result<Value, String> {
    let p = path.map(|p| p.to_path_buf()).unwrap_or_else(config_path);
    let mut cfg = default_config();
    if !p.exists() {
        if required {
            return Err(format!("no config at {} - run: bman init", p.display()));
        }
        return Ok(cfg);
    }
    let text =
        std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    let loaded: Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid JSON in {}: {e}", p.display()))?;
    if let Value::Object(map) = loaded {
        merge_loaded(&mut cfg, map);
    }
    Ok(cfg)
}

fn merge_loaded(cfg: &mut Value, loaded: Map<String, Value>) {
    let Some(target) = cfg.as_object_mut() else {
        return;
    };
    for (k, v) in loaded {
        if k == "web" {
            let mut web = web_defaults();
            if let (Some(dst), Value::Object(src)) = (web.as_object_mut(), &v) {
                for (wk, wv) in src {
                    if !wv.is_null() {
                        dst.insert(wk.clone(), wv.clone());
                    }
                }
            }
            target.insert(k, web);
            continue;
        }
        if v.is_null() {
            continue;
        }
        target.insert(k, v);
    }
}

pub fn save_config(cfg: &Value, path: Option<&Path>) -> Result<PathBuf, String> {
    let p = path.map(|p| p.to_path_buf()).unwrap_or_else(config_path);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())? + "\n";
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
    Ok(p)
}

// ---------------------------------------------------------------- typed getters

pub fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn i(v: &Value, key: &str, default: i64) -> i64 {
    v.get(key).and_then(|x| x.as_i64()).unwrap_or(default)
}

pub fn b(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(default)
}

/// (web.port, web.host, web.open) from a config value.
pub fn web(cfg: &Value) -> (Option<u16>, String, bool) {
    let w = cfg.get("web");
    let port = w
        .and_then(|w| w.get("port"))
        .and_then(|p| p.as_u64())
        .filter(|p| *p > 0)
        .map(|p| p as u16);
    let host = w
        .and_then(|w| w.get("host"))
        .and_then(|h| h.as_str())
        .filter(|h| !h.is_empty())
        .unwrap_or("127.0.0.1")
        .to_string();
    let open = w
        .and_then(|w| w.get("open"))
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    (port, host, open)
}

/// The active engine dir: configured when it exists, else the newest installed engine.
pub fn active_engine_dir(cfg: &Value) -> Result<PathBuf, String> {
    let d = PathBuf::from(s(cfg, "engine_dir"));
    if !s(cfg, "engine_dir").is_empty() && d.is_dir() {
        return Ok(d);
    }
    let inst = crate::upgrade::installed_engines(&s(cfg, "engines_dir"));
    if let Some((_, _, path)) = inst.first() {
        return Ok(path.clone());
    }
    Err("no Basalt engine found - run: bman upgrade   (or bman init --engine-dir DIR)".to_string())
}

/// Resolved model pack path (absolute `model_pack`, or relative to `models_dir`).
pub fn model_path(cfg: &Value) -> Result<PathBuf, String> {
    let pack = s(cfg, "model_pack");
    if pack.is_empty() {
        return Err(
            "model_pack is not set in the config - run: bman init --model-pack <file.basalt>"
                .to_string(),
        );
    }
    let p = PathBuf::from(&pack);
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(PathBuf::from(s(cfg, "models_dir")).join(&pack))
    }
}

/// Base URL used to query health (wildcard listen addresses map to 127.0.0.1).
pub fn health_base(cfg: &Value) -> String {
    let mut host = s(cfg, "host");
    if host.is_empty() {
        host = "127.0.0.1".to_string();
    }
    if matches!(host.as_str(), "0.0.0.0" | "::" | "*") {
        host = "127.0.0.1".to_string();
    }
    format!("http://{host}:{}", i(cfg, "port", 8080))
}

// ---------------------------------------------------------------- dotted paths

pub fn get_dotted<'a>(v: &'a Value, dotted: &str) -> Option<&'a Value> {
    let mut cur = v;
    for part in dotted.split('.') {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur)
}

pub fn set_dotted(v: &mut Value, dotted: &str, value: Value) {
    let parts: Vec<&str> = dotted.split('.').collect();
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    let mut cur = v;
    for part in &parts[..parts.len() - 1] {
        let obj = cur.as_object_mut().expect("object");
        let entry = obj
            .entry(part.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        cur = entry;
    }
    if let Some(obj) = cur.as_object_mut() {
        obj.insert(parts[parts.len() - 1].to_string(), value);
    }
}

pub fn unset_dotted(v: &mut Value, dotted: &str) -> bool {
    let parts: Vec<&str> = dotted.split('.').collect();
    let mut cur = v;
    for part in &parts[..parts.len() - 1] {
        match cur.as_object_mut().and_then(|o| o.get_mut(*part)) {
            Some(next) => cur = next,
            None => return false,
        }
    }
    cur.as_object_mut()
        .map(|o| o.remove(parts[parts.len() - 1]).is_some())
        .unwrap_or(false)
}

/// Turn a CLI string into a config value: bool literal, JSON (numbers/objects/lists), or string.
pub fn coerce_value(text: &str) -> Value {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => return Value::Bool(true),
        "false" | "no" | "off" => return Value::Bool(false),
        _ => {}
    }
    match serde_json::from_str::<Value>(text) {
        Ok(v) => v,
        Err(_) => Value::String(text.to_string()),
    }
}

/// Display helper for config values (strings bare, everything else as JSON).
pub fn fmt_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coerce() {
        assert_eq!(coerce_value("true"), Value::Bool(true));
        assert_eq!(coerce_value("off"), Value::Bool(false));
        assert_eq!(coerce_value("8081"), json!(8081));
        assert_eq!(coerce_value("{\"a\": 1}"), json!({"a": 1}));
        assert_eq!(coerce_value("hello"), json!("hello"));
    }

    #[test]
    fn dotted_get_set_unset() {
        let mut v = json!({"port": 8080, "engine_args": {"kv": "int8"}});
        assert_eq!(get_dotted(&v, "engine_args.kv"), Some(&json!("int8")));
        set_dotted(&mut v, "engine_args.max-context", json!(262144));
        assert_eq!(v["engine_args"]["max-context"], json!(262144));
        set_dotted(&mut v, "web.port", json!(8090));
        assert_eq!(v["web"]["port"], json!(8090));
        assert!(unset_dotted(&mut v, "web.port"));
        assert!(v["web"].get("port").is_none());
        assert!(!unset_dotted(&mut v, "nope.nothing"));
        assert!(get_dotted(&v, "no.such.key").is_none());
    }

    #[test]
    fn defaults_merge_keeps_web_shape() {
        let mut cfg = default_config();
        merge_loaded(
            &mut cfg,
            json!({"port": 9999, "web": {"port": 8090}})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(cfg["port"], json!(9999));
        assert_eq!(cfg["web"]["port"], json!(8090));
        assert_eq!(cfg["web"]["host"], json!("127.0.0.1"));
        assert_eq!(cfg["web"]["open"], json!(false));
        assert_eq!(web(&cfg), (Some(8090), "127.0.0.1".to_string(), false));
    }

    #[test]
    fn health_base_and_model_path() {
        assert_eq!(
            health_base(&json!({"host": "0.0.0.0", "port": 8080})),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            health_base(&json!({"host": "127.0.0.1", "port": 9000})),
            "http://127.0.0.1:9000"
        );
        let cfg = json!({"models_dir": "D:/m", "model_pack": "x.basalt"});
        assert!(model_path(&cfg).unwrap().ends_with("x.basalt"));
        let abs = std::env::temp_dir().join("x.basalt");
        assert!(model_path(&json!({"model_pack": abs.to_string_lossy()}))
            .unwrap()
            .is_absolute());
        assert!(model_path(&json!({})).is_err());
    }
}
