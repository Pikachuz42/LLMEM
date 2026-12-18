//! Terminal colours and presentation helpers.

use crate::sys::Gpu;
use serde_json::Value;
use std::io::IsTerminal;
use std::sync::OnceLock;

static COLOR: OnceLock<bool> = OnceLock::new();

pub fn color_enabled() -> bool {
    *COLOR.get_or_init(|| {
        std::io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none()
            && std::env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
    })
}

fn paint(code: &str, s: &str) -> String {
    if color_enabled() {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn ok(s: &str) -> String {
    paint("32", s)
}
pub fn warn(s: &str) -> String {
    paint("33", s)
}
pub fn err(s: &str) -> String {
    paint("31", s)
}
pub fn dim(s: &str) -> String {
    paint("2", s)
}

pub fn gpu_line(g: &Gpu) -> String {
    let mut parts = vec![g.name.clone()];
    if let (Some(u), Some(t)) = (g.vram_used_mib, g.vram_total_mib) {
        parts.push(format!("vram {:.1}/{:.1} GiB", u / 1024.0, t / 1024.0));
    }
    if let Some(u) = g.util_pct {
        parts.push(format!("util {u:.0}%"));
    }
    if let Some(p) = g.power_w {
        parts.push(format!("{p:.0} W"));
    }
    if let Some(t) = g.temp_c {
        parts.push(format!("{t:.0} C"));
    }
    parts.join("  ")
}

pub fn args_summary(cfg: &Value) -> String {
    let mut out = Vec::new();
    if let Some(map) = cfg.get("engine_args").and_then(|v| v.as_object()) {
        for (k, v) in map {
            out.push(match v {
                Value::String(s) => format!("{k}={s}"),
                other => format!("{k}={other}"),
            });
        }
    }
    out.join(" ")
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// Human status block (same layout as `bman status`).
pub fn status_block(st: &Value, cfg: &Value) -> Vec<String> {
    let ver = st
        .get("engine_version")
        .and_then(|v| v.as_str())
        .unwrap_or("not installed");
    let engine = st.get("engine_dir").and_then(|v| v.as_str()).unwrap_or("-");
    let mut out = vec![format!(
        "Basalt {ver}{}",
        dim(&format!("  |  engine: {engine}"))
    )];

    let alive = st
        .get("process_alive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let health = st.get("health").filter(|h| h.is_object());
    if alive {
        let pid = st.get("pid").map(|v| v.to_string()).unwrap_or_default();
        let started = s(st, "started");
        let since = if started.is_empty() {
            String::new()
        } else {
            format!("  since {started}")
        };
        out.push(format!("  process  {}  pid {pid}{since}", ok("running")));
    } else if health.is_some() {
        out.push(format!(
            "  process  {}  (not tracked by bman - no state file)",
            warn("answering")
        ));
    } else {
        out.push(format!(
            "  process  {}{}",
            err("stopped"),
            dim("  (start: bman start)")
        ));
    }

    if let Some(h) = health {
        let loaded = h.get("loaded").and_then(|v| v.as_bool()).unwrap_or(false);
        let loading = h.get("loading").and_then(|v| v.as_bool()).unwrap_or(false);
        let state = if loaded {
            "loaded"
        } else if loading {
            "loading..."
        } else {
            "not loaded"
        };
        let model = h.get("model").and_then(|v| v.as_str()).unwrap_or("-");
        let ctx = h
            .get("max_context")
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into());
        out.push(format!(
            "  model    {model}  {state}  ctx {ctx}  {}",
            dim(&args_summary(cfg))
        ));
    } else if alive {
        out.push("  model    loading...".to_string());
    }

    let urls = st.get("urls").cloned().unwrap_or(Value::Null);
    out.push(format!("  api      {}", s(&urls, "api")));
    out.push(format!("  ui       {}", s(&urls, "ui")));
    if let Some(lan) = urls.get("lan").and_then(|v| v.as_array()) {
        if !lan.is_empty() {
            let list: Vec<String> = lan
                .iter()
                .filter_map(|v| v.as_str().map(|x| x.to_string()))
                .collect();
            out.push(format!("  lan      {}", list.join("  ")));
        }
    }
    if let Some(lan) = urls.get("ui_lan").and_then(|v| v.as_array()) {
        if !lan.is_empty() {
            let list: Vec<String> = lan
                .iter()
                .filter_map(|v| v.as_str().map(|x| x.to_string()))
                .collect();
            out.push(format!("  ui lan   {}", list.join("  ")));
        }
    }
    if let Some(g) = st.get("gpu").filter(|g| g.is_object()) {
        if let Ok(gpu) = serde_json::from_value::<Gpu>(g.clone()) {
            out.push(format!("  gpu      {}", gpu_line(&gpu)));
        }
    }
    out.push(dim(&format!("  log      {}", s(st, "log"))));
    out
}
