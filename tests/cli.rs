//! End-to-end tests that drive the real `bman` binary with an isolated config/state dir.

use std::path::PathBuf;
use std::process::{Command, Output};

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "basman-cli-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn bman(dir: &std::path::Path, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_bman"));
    c.env("BASALT_MANAGER_CONFIG", dir.join("config.json"))
        .env("BASALT_MANAGER_STATE_DIR", dir.join("state"))
        .env("NO_COLOR", "1")
        .args(args);
    c.output().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn help_lists_core_commands() {
    let dir = temp_dir("help");
    let o = bman(&dir, &["--help"]);
    assert!(o.status.success(), "{}", text(&o));
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    for cmd in [
        "init", "start", "stop", "upgrade", "versions", "model", "port", "webui", "config",
        "doctor",
    ] {
        assert!(t.contains(cmd), "missing {cmd} in --help:\n{t}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn init_config_port_webui_roundtrip() {
    let dir = temp_dir("flow");
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let models_s = models.to_string_lossy().to_string();

    let o = bman(
        &dir,
        &[
            "init",
            "--models-dir",
            &models_s,
            "--model-pack",
            "m.basalt",
            "--port",
            "8123",
            "--context",
            "262144",
            "--kv",
            "int8",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(dir.join("config.json").exists());

    let o = bman(&dir, &["config", "get", "port"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "8123");
    let o = bman(&dir, &["config", "get", "engine_args.max-context"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "262144");

    let o = bman(&dir, &["config", "set", "startup_timeout", "400"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = bman(&dir, &["config", "get", "startup_timeout"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "400");

    // port change without a running server just rewrites the config
    let o = bman(&dir, &["port", "8124", "--no-restart"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = bman(&dir, &["config", "get", "port"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "8124");
    let o = bman(&dir, &["port"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "8124");

    // web UI on its own port, then back to sharing the API port
    let o = bman(&dir, &["webui", "--port", "8125", "--no-restart"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = bman(&dir, &["config", "get", "web.port"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "8125");
    let o = bman(&dir, &["webui", "--port", "8124", "--no-restart"]); // same as api port must be rejected
    assert!(!o.status.success());
    let o = bman(&dir, &["webui", "--port", "same", "--no-restart"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = bman(&dir, &["config", "get", "web.port"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "null");

    // a second init refuses to overwrite without --force
    let o = bman(&dir, &["init"]);
    assert!(!o.status.success());

    // config set with a bad port fails cleanly
    let o = bman(&dir, &["config", "set", "port", "99999"]);
    assert!(!o.status.success());

    // unset a key
    let o = bman(&dir, &["config", "unset", "hf_author"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = bman(&dir, &["config", "get", "hf_author"]);
    assert!(o.status.success()); // falls back to the default value
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "jesdga");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn model_list_and_refusals() {
    let dir = temp_dir("models");
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("demo.basalt"), b"abc").unwrap();
    std::fs::write(models.join("other.basalt"), b"abcdef").unwrap();
    let models_s = models.to_string_lossy().to_string();
    let o = bman(
        &dir,
        &[
            "init",
            "--models-dir",
            &models_s,
            "--model-pack",
            "demo.basalt",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));

    let o = bman(&dir, &["model", "list"]);
    assert!(o.status.success(), "{}", text(&o));
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        t.contains("demo.basalt") && t.contains("other.basalt"),
        "{t}"
    );
    assert_eq!(t.matches("active").count(), 1, "{t}");

    let o = bman(&dir, &["model", "list", "--json"]);
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["installed"].as_array().unwrap().len(), 2);
    assert_eq!(
        v["installed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["active"] == serde_json::json!(true))
            .count(),
        1
    );

    // removing the active pack without --force is refused
    let o = bman(&dir, &["model", "remove", "demo", "--yes"]);
    assert!(!o.status.success());
    assert!(models.join("demo.basalt").exists());

    // missing pack name without --yes in a non-tty is refused
    let o = bman(&dir, &["model", "remove", "other"]);
    assert!(!o.status.success());
    assert!(models.join("other.basalt").exists());

    // the inactive pack can be removed
    let o = bman(&dir, &["model", "remove", "other", "--yes"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(!models.join("other.basalt").exists());

    // switching to a nonexistent pack fails
    let o = bman(&dir, &["model", "use", "nope"]);
    assert!(!o.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn status_json_is_valid_when_stopped() {
    let dir = temp_dir("status");
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let o = bman(
        &dir,
        &[
            "init",
            "--models-dir",
            &models.to_string_lossy(),
            "--model-pack",
            "m.basalt",
            "--host",
            "127.0.0.1",
            "--port",
            "58123",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let o = bman(&dir, &["status", "--json"]);
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["running"], serde_json::json!(false));
    assert_eq!(
        v["urls"]["api"],
        serde_json::json!("http://127.0.0.1:58123/v1")
    );

    // stop on a stopped server is a no-op that succeeds
    let o = bman(&dir, &["stop"]);
    assert!(o.status.success(), "{}", text(&o));
    let _ = std::fs::remove_dir_all(&dir);
}
