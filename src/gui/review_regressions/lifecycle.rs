//! Real Linux process/health checks through the desktop actions, without a real engine.
use super::*;
use std::{env, net::TcpListener, path::Path, process::Command, thread};

const ALIAS: &str = "fixture-model";
const REVIEWED_ALIAS: &str = "reviewed-model";

// Read the emitted router once. In named mode /health reports its alias, not the pack.
// Normally omit the alias and reject B; the late-Ready cases drive health through a fixture file.
const ENGINE: &str = r##"
use std::{fs, io::{Read, Write}, net::TcpListener, path::PathBuf, time::{Duration, Instant}};
fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(&args[1], "serve");
    assert_eq!(&args[2], "--config");
    let extra = args.get(4..).unwrap();
    assert!(extra.is_empty() || extra == ["--fixture-extra", "fixture-value"]);
    let marker = std::env::var("LLMEM_TEST_OVERRIDE").as_deref() == Ok("synthetic-private-marker-r4");
    let router = PathBuf::from(&args[3]);
    let config = fs::read_to_string(&router).unwrap();
    let number = |key: &str| config.split_once(key).unwrap().1.trim_start()
        .split(|c: char| !c.is_ascii_digit()).next().unwrap().parse::<u64>().unwrap();
    let listener = TcpListener::bind(("127.0.0.1", number("\"port\":") as u16)).unwrap();
    listener.set_nonblocking(true).unwrap();
    println!("fixture bound");
    println!("fixture options extra={} marker={marker}", !extra.is_empty());
    let beta = config.contains("/beta.basalt\"");
    let ctx = number("\"max-context\":");
    let alias = config.split_once("\"alias\": \"").unwrap().1.split_once('"').unwrap().0;
    let replacement = beta || ctx == 8192 || std::env::current_dir().unwrap().ends_with("next-engine");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut failed_at = None::<Instant>;
    while Instant::now() < deadline && !router.with_file_name("test-exit").exists()
        && failed_at.is_none_or(|at| at.elapsed() < Duration::from_millis(400)) {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req = [0; 1024];
            stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
            let Ok(n) = stream.read(&mut req) else { continue };
            if n == 0 { continue }
            let mode = fs::read_to_string(router.with_file_name("test-health"));
            let body = if !req.starts_with(b"GET /health ") {
                if mode.as_deref().is_ok_and(|mode| mode == "ready-exit-on-web") {
                    println!("fixture exited during the Ready poll's web probe");
                    return;
                }
                "web fixture".to_owned()
            } else if let Ok(mode) = mode {
                let loaded = !mode.starts_with("loading") || !replacement;
                let model = match mode.as_str() {
                    "wrong" => "unexpected",
                    "old-alias" => "fixture-model",
                    "loading-embedded" => "embedded-model",
                    _ => alias,
                };
                format!("{{\"loaded\":{loaded},\"model\":\"{model}\",\"max_context\":{ctx}}}")
            } else if beta {
                failed_at.get_or_insert_with(Instant::now);
                r#"{"loaded":false,"error":"fixture B load failed"}"#.to_owned()
            } else {
                format!("{{\"loaded\":true,\"max_context\":{ctx}}}")
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
"##;

#[test]
fn ordinary_restart_and_unnamed_restore_launch_the_verified_recipe() {
    isolated("lifecycle-process", |dir| exercise(dir, false));
}

#[test]
fn reopened_custom_options_preserve_the_live_recipe() {
    isolated("lifecycle-custom", |dir| exercise(dir, true));
}

#[test]
fn late_ready_custom_apply_clears_the_failure_and_allows_review() {
    isolated("late-apply", |root| {
        let (mut app, ctx, pid) =
            timed_out_replacement(root, Replacement::Apply { alias: None }, "loading");
        refuse_late_model(&mut app, &ctx, pid, "wrong", "unexpected", "Apply");
        verify_late_ready(&mut app, &ctx, pid, ALIAS, "custom Apply");
        app.s_ctx = "6144".into();
        app.run_action(Action::ApplySettings(egui::Id::new("next-apply")));
        wait(&mut app, &ctx, "next Apply can be reviewed", |app| {
            matches!(
                app.form.confirm.as_ref().map(|p| &p.value),
                Some(settings::Confirm::Apply(_))
            )
        });
        assert_eq!(launches(), 2, "review alone never starts another process");
    });
}

#[test]
fn late_ready_model_switch_clears_the_failure_only_for_owned_health() {
    isolated("late-switch", |root| {
        let (mut app, ctx, pid) = timed_out_replacement(root, Replacement::Pack, "loading");
        assert_eq!(
            app.live
                .view(Instant::now())
                .snapshot
                .unwrap()
                .launch_pack
                .as_deref(),
            root.join("beta.basalt").canonicalize().unwrap().to_str()
        );
        let state = config::state_path();
        let missing = state.with_file_name("test-hidden-record");
        fs::rename(&state, &missing).unwrap();
        set_health("ready");
        wait(
            &mut app,
            &ctx,
            "same PID's Ready health without ownership",
            |app| {
                let view = app.live.view(Instant::now());
                view.phase == Phase::Ready && view.snapshot.is_some_and(|s| s.owner.is_none())
            },
        );
        assert!(has_failed_restore(&app, "timeout"));
        assert_eq!(launches(), 2);
        set_health("wrong");
        fs::rename(missing, state).unwrap();
        refuse_late_model(&mut app, &ctx, pid, "wrong", "unexpected", "model switch");
        verify_late_ready(&mut app, &ctx, pid, ALIAS, "model switch");
        assert_eq!(launches(), 2);
    });
}

#[test]
fn late_ready_engine_switch_requires_the_expected_model() {
    isolated("late-engine", |root| {
        let (mut app, ctx, pid) = timed_out_replacement(root, Replacement::Engine, "loading");
        refuse_late_model(&mut app, &ctx, pid, "wrong", "unexpected", "engine switch");
        app.busy = Some("Unrelated fixture job".into());
        verify_late_ready(&mut app, &ctx, pid, ALIAS, "engine switch");
        assert_eq!(app.busy.as_deref(), Some("Unrelated fixture job"));
        assert_eq!(launches(), 2);
    });
}

#[test]
fn initial_ready_after_a_reviewed_alias_change_requires_the_new_alias() {
    isolated("initial-alias", |root| {
        let (mut app, ctx, first) = begin_replacement(
            root,
            Replacement::Apply {
                alias: Some(REVIEWED_ALIAS),
            },
            "old-alias",
        );
        wait(
            &mut app,
            &ctx,
            "replacement reports the old alias in its first Ready",
            |app| {
                app.active_run.as_ref().is_some_and(|run| {
                    let pid = run.identity().pid;
                    pid != first && owned_ready_as(app, pid, ALIAS)
                })
            },
        );
        let router: Value =
            serde_json::from_slice(&fs::read(config::serve_config_path()).unwrap()).unwrap();
        assert_eq!(router["models"][0]["alias"], REVIEWED_ALIAS);
        assert_eq!(launches(), 2);
        assert!(
            has_failed_restore(&app, "did not match"),
            "the old alias was accepted in the initial Ready despite the reviewed alias change"
        );
        let pid = app.active_run.as_ref().unwrap().identity().pid;
        verify_late_ready(&mut app, &ctx, pid, REVIEWED_ALIAS, "Apply alias change");
        assert_eq!(launches(), 2);
    });
}

#[test]
fn late_ready_model_switch_keeps_restore_if_the_identity_is_unknown() {
    isolated("late-unknown-model", |root| {
        let (mut app, ctx, pid) =
            timed_out_replacement(root, Replacement::Pack, "loading-embedded");
        refuse_late_model(
            &mut app,
            &ctx,
            pid,
            "ready",
            ALIAS,
            "switch without a corroborated alias",
        );
    });
}

#[test]
fn replacement_exit_during_the_ready_poll_keeps_restore() {
    isolated("late-ready-then-exit", |root| {
        let (mut app, ctx, pid) = timed_out_replacement(root, Replacement::Engine, "loading");
        assert!(!app.polling);
        set_health("ready-exit-on-web");
        app.next_poll = Instant::now();
        app.poll_health(&ctx);
        assert!(app.polling);
        let deadline = Instant::now() + Duration::from_secs(3);
        // Consume this one real poll only after the fixture has exited. Its web probe
        // can only have happened after a successful Ready health reply from that PID.
        while app.polling {
            assert!(
                Instant::now() < deadline,
                "waiting for exit during the Ready poll"
            );
            if sys::desktop_process_gone(pid) {
                app.drain();
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(fs::read_to_string(config::log_path())
            .unwrap()
            .contains("fixture exited during the Ready poll's web probe"));
        app.settle_transition(Instant::now());
        wait(
            &mut app,
            &ctx,
            "confirmed exit allows explicit Restore",
            |app| {
                app.active_run.is_none()
                    && app
                        .live
                        .view(Instant::now())
                        .snapshot
                        .is_some_and(|s| s.can_start)
            },
        );
        assert_eq!(launches(), 2);
        assert!(
            has_failed_restore(&app, "timeout"),
            "an exited replacement cleared the failure and discarded Restore"
        );
        println!(
            "PID {pid} exited during the Ready poll's web probe; Restore retained, two launches"
        );
    });
}

#[test]
fn late_ready_restore_still_requires_the_expected_model() {
    isolated("late-restore", |root| {
        let (mut app, ctx, pid) = timed_out_replacement(root, Replacement::Pack, "loading");
        app.run_action(Action::Process(ProcessAction::Stop));
        wait(&mut app, &ctx, "failed B exited before Restore", |app| {
            sys::desktop_process_gone(pid)
                && app
                    .live
                    .view(Instant::now())
                    .snapshot
                    .is_some_and(|s| s.can_start)
        });
        assert!(has_failed_restore(&app, "timeout"));
        set_health("wrong");
        let restore = point(&mut app, &ctx, "Restore fixture-model");
        click(&mut app, &ctx, restore);
        wait(
            &mut app,
            &ctx,
            "owned Ready but the wrong restored model",
            |app| {
                has_failed_restore(app, "did not match")
                    && app.live.view(Instant::now()).model() == "unexpected"
            },
        );
        let restored = app.active_run.as_ref().unwrap().identity().pid;
        assert_ne!(pid, restored);
        assert_eq!(launches(), 3);
        verify_late_ready(&mut app, &ctx, restored, ALIAS, "Restore");
        assert_eq!(launches(), 3);
    });
}

fn isolated(name: &str, exercise: impl FnOnce(&Path)) {
    // A child test isolates the paths; never mutate the test runner's global environment.
    const SANDBOX: &str = "LLMEM_TEST_LIFECYCLE_SANDBOX";
    if let Some(dir) = env::var_os(SANDBOX) {
        let dir = PathBuf::from(dir);
        assert_eq!(fs::read(dir.join("fixture-only")).unwrap(), b"desktop test");
        assert_eq!(config::state_dir(), dir.join("state"));
        assert_eq!(config::config_path(), dir.join("explicit.json"));
        exercise(&dir);
        return;
    }
    let dir = root(name);
    fs::write(dir.join("fixture-only"), b"desktop test").unwrap();
    let name = thread::current().name().unwrap().to_owned();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.env_clear().args(["--exact", &name, "--nocapture"]);
    for key in [
        "PATH",
        "RUSTC",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "DO_NOT_TRACK",
        "TZ",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if env::var_os("RUSTUP_HOME").is_none() {
        cmd.env("RUSTUP_HOME", config::home().join(".rustup"));
    }
    for (key, subdir) in [
        ("HOME", "home"),
        ("USERPROFILE", "home"),
        ("APPDATA", "data"),
        ("LOCALAPPDATA", "data"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_DATA_DIRS", "data"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CONFIG_DIRS", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("TMPDIR", "tmp"),
        (config::STATE_ENV, "state"),
    ] {
        fs::create_dir_all(dir.join(subdir)).unwrap();
        cmd.env(key, dir.join(subdir));
    }
    let result = cmd
        .env(SANDBOX, &dir)
        .env(config::CONFIG_ENV, dir.join("explicit.json"))
        .output()
        .unwrap();
    // Also release a fixture on assertion failure; it has a bounded lifetime regardless.
    fs::write(dir.join("state/test-exit"), b"").unwrap();
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && output.contains("1 passed"),
        "{output}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    print!("{output}");
}

fn wait(app: &mut App, ctx: &egui::Context, label: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.drain();
        app.settle_transition(Instant::now());
        if done(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{label}: {:?}",
            app.live.view(Instant::now()).snapshot
        );
        app.next_poll = Instant::now();
        app.poll_health(ctx);
        thread::sleep(Duration::from_millis(20));
    }
}

const SIZE: Vec2 = Vec2::new(640.0, 560.0);
fn point(app: &mut App, ctx: &egui::Context, text: &str) -> Pos2 {
    let _ = frame(app, ctx, SIZE, vec![]);
    labels(&frame(app, ctx, SIZE, vec![]))
        .into_iter()
        .find_map(|(label, rect)| (label == text).then(|| rect.center()))
        .unwrap_or_else(|| panic!("missing visible action {text}"))
}

fn click(app: &mut App, ctx: &egui::Context, pos: Pos2) {
    for pressed in [true, false] {
        let _ = frame(
            app,
            ctx,
            SIZE,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
}

fn reopen_ready(path: &Path, ctx: &egui::Context) -> App {
    let mut app = App::new(Some(path.to_owned()));
    wait(&mut app, ctx, "reopened with owned Ready", |app| {
        let view = app.live.view(Instant::now());
        view.phase == Phase::Ready
            && view.snapshot.is_some_and(|s| s.owner.is_some())
            && app.installed.is_some()
            && app.engine.inventory.is_some()
    });
    assert!(app.active_run.is_none());
    app
}

fn replay_known(app: &App) -> bool {
    app.live
        .view(Instant::now())
        .snapshot
        .unwrap()
        .replay_known(app.active_run.as_ref(), app.saved_options_hash)
}

fn restart_refused(app: &mut App, ctx: &egui::Context, pid: u32) {
    let record = fs::read(config::state_path()).unwrap();
    let router = fs::read(config::serve_config_path()).unwrap();
    let log = fs::read(config::log_path()).unwrap();
    // Exercise the worker even if the control is already disabled or the last paint is stale.
    app.run_action(Action::Process(ProcessAction::Restart));
    wait(app, ctx, "Restart worker refused replay", |app| {
        app.busy.is_none() && app.last_done_ok == Some(false)
    });
    assert_eq!(
        app.job_log.back().map(String::as_str),
        Some(server::DESKTOP_REPLAY_UNAVAILABLE)
    );
    assert!(!sys::desktop_process_gone(pid));
    assert_eq!(fs::read(config::state_path()).unwrap(), record);
    assert_eq!(fs::read(config::serve_config_path()).unwrap(), router);
    assert_eq!(fs::read(config::log_path()).unwrap(), log);
    wait(app, ctx, "same owned launch still Ready", |app| {
        let view = app.live.view(Instant::now());
        view.phase == Phase::Ready && view.snapshot.is_some_and(|s| s.owner.is_some())
    });
}

fn fixture_engine(root: &Path) -> PathBuf {
    let dir = root.join("engine");
    fs::create_dir_all(dir.join("bin")).unwrap();
    let fixture = root.join("fixture.rs");
    // The fixture itself includes a raw JSON failure string.
    fs::write(&fixture, ENGINE).unwrap();
    let built = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .arg("--edition=2021")
        .arg(&fixture)
        .arg("-o")
        .arg(sys::engine_binary(&dir))
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    fs::write(root.join("alpha.basalt"), b"A").unwrap();
    fs::write(root.join("beta.basalt"), b"B").unwrap();
    dir
}

fn with_options(mut cfg: Value) -> Value {
    cfg["env"] = json!({"LLMEM_TEST_OVERRIDE":"synthetic-private-marker-r4"});
    cfg["extra_args"] = json!(["--fixture-extra", "fixture-value"]);
    cfg
}

fn has_failed_restore(app: &App, diagnostic: &str) -> bool {
    matches!(&app.transition,
        Some(transition::Transition::Failed { error, restore: Some(_), .. }) if error.contains(diagnostic))
}

fn launches() -> usize {
    fs::read_to_string(config::log_path())
        .unwrap()
        .lines()
        .filter(|l| *l == "fixture bound")
        .count()
}

enum Replacement {
    Apply { alias: Option<&'static str> },
    Pack,
    Engine,
}

fn set_health(mode: &str) {
    let state = config::state_path();
    let tmp = state.with_file_name("test-health-next");
    fs::write(&tmp, mode).unwrap();
    fs::rename(tmp, state.with_file_name("test-health")).unwrap();
}

fn begin_replacement(root: &Path, change: Replacement, mode: &str) -> (App, egui::Context, u32) {
    let dir = fixture_engine(root);
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let path = config::config_path();
    let initial = json!({"host":"127.0.0.1", "port":port, "models_dir":root, "engine_dir":dir,
        "model_pack":"alpha.basalt", "model_alias":ALIAS, "startup_timeout":if mode.starts_with("loading") { 1 } else { 5 },
        "engine_args":{"max-context":262144}});
    let initial = if matches!(change, Replacement::Apply { alias: None }) {
        with_options(initial)
    } else {
        initial
    };
    fs::write(&path, initial.to_string()).unwrap();
    set_health(mode);
    let ctx = context();
    let mut app = App::new(Some(path.clone()));
    wait(&mut app, &ctx, "late Ready fixture idle", |app| {
        app.live.view(Instant::now()).phase == Phase::Stopped
    });
    app.run_action(Action::Process(ProcessAction::Start));
    let initial_model = if mode == "loading-embedded" {
        "embedded-model"
    } else {
        ALIAS
    };
    wait(&mut app, &ctx, "initial owned Ready", |app| {
        app.active_run
            .as_ref()
            .is_some_and(|run| owned_ready_as(app, run.identity().pid, initial_model))
    });
    let first = app.active_run.as_ref().unwrap().identity().pid;
    drop(app);
    let mut app = reopen_ready(&path, &ctx);
    let opener = egui::Id::new("replacement");
    let accept = match change {
        Replacement::Apply { alias } => {
            app.tab = Tab::Settings;
            app.s_ctx = "8192".into();
            if let Some(alias) = alias {
                app.s_alias = alias.into();
            }
            app.run_action(Action::ApplySettings(opener));
            wait(&mut app, &ctx, "reviewed Apply", |app| {
                matches!(
                    app.form.confirm.as_ref().map(|p| &p.value),
                    Some(settings::Confirm::Apply(_))
                )
            });
            "Restart Basalt"
        }
        Replacement::Pack => {
            app.run_action(Action::UsePack(
                root.join("beta.basalt").to_string_lossy().into_owned(),
                opener,
            ));
            "Switch and restart"
        }
        Replacement::Engine => {
            let next = root.join("next-engine");
            fs::create_dir_all(next.join("bin")).unwrap();
            fs::copy(sys::engine_binary(&dir), sys::engine_binary(&next)).unwrap();
            app.run_action(Action::UseEngine(
                next.to_string_lossy().into_owned(),
                "fixture".into(),
                opener,
            ));
            "Switch and restart"
        }
    };
    let confirm = point(&mut app, &ctx, accept);
    click(&mut app, &ctx, confirm);
    (app, ctx, first)
}

fn timed_out_replacement(
    root: &Path,
    change: Replacement,
    mode: &str,
) -> (App, egui::Context, u32) {
    let (mut app, ctx, first) = begin_replacement(root, change, mode);
    wait(
        &mut app,
        &ctx,
        "replacement times out but is still owned",
        |app| {
            !app.polling
                && has_failed_restore(app, "timeout")
                && app.live.view(Instant::now()).snapshot.is_some_and(|s| {
                    s.phase != Phase::Ready
                        && !s.can_start
                        && app.active_run.as_ref().is_some_and(|run| run.matches(s))
                })
        },
    );
    let pid = app.active_run.as_ref().unwrap().identity().pid;
    assert_ne!(pid, first);
    assert!(sys::desktop_process_gone(first) && !sys::desktop_process_gone(pid));
    assert_eq!(launches(), 2);
    (app, ctx, pid)
}

fn owned_ready_as(app: &App, pid: u32, model: &str) -> bool {
    let view = app.live.view(Instant::now());
    view.phase == Phase::Ready
        && view.model() == model
        && view.snapshot.is_some_and(|s| {
            app.active_run
                .as_ref()
                .is_some_and(|run| run.identity().pid == pid && run.matches(s))
        })
}

fn refuse_late_model(
    app: &mut App,
    ctx: &egui::Context,
    pid: u32,
    mode: &str,
    model: &str,
    operation: &str,
) {
    set_health(mode);
    wait(
        app,
        ctx,
        "owned replacement reports the unverified model",
        |app| owned_ready_as(app, pid, model),
    );
    assert_eq!(launches(), 2);
    assert!(
        has_failed_restore(app, "timeout"),
        "{operation} verified {model} on PID {pid} and discarded Restore"
    );
    println!("{operation}: owned PID {pid} reported {model}; Restore retained, two launches");
}

fn verify_late_ready(app: &mut App, ctx: &egui::Context, pid: u32, model: &str, operation: &str) {
    let state = config::state_path();
    let record = fs::read(&state).unwrap();
    set_health("ready");
    wait(app, ctx, "same owned PID is now Ready", |app| {
        owned_ready_as(app, pid, model)
    });
    assert_eq!(fs::read(state).unwrap(), record);
    assert!(
        matches!(&app.transition, Some(transition::Transition::Ready(_))),
        "{operation} must clear the obsolete failure and Restore when the same owned PID is Ready"
    );
    assert!(!app.process_failed);
    println!("{operation}: timed-out or failed PID {pid} is now verified Ready as {model}");
}

fn exercise(root: &Path, custom: bool) {
    let dir = fixture_engine(root);
    let alpha = root.join("alpha.basalt");
    let canonical_alpha = alpha.canonicalize().unwrap();
    let beta = root.join("beta.basalt");
    let reserve_api = TcpListener::bind("127.0.0.1:0").unwrap();
    let reserve_next = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserve_api.local_addr().unwrap().port();
    let next_port = reserve_next.local_addr().unwrap().port();
    drop(reserve_api);
    let path = config::config_path();
    let mut initial = json!({"host":"127.0.0.1", "port":port, "models_dir":root, "engine_dir":dir,
        "model_pack":"alpha.basalt", "engine_args":{"max-context":262144}});
    if custom {
        initial = with_options(initial);
    }
    let read_saved = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    fs::write(&path, initial.to_string()).unwrap();
    let ctx = context();
    let mut app = App::new(Some(path.clone()));
    wait(&mut app, &ctx, "idle fixture", |app| {
        app.live.view(Instant::now()).phase == Phase::Stopped
    });
    app.run_action(Action::Process(ProcessAction::Start));
    let ready = |app: &mut App, ctx: &egui::Context| {
        wait(app, ctx, "fresh owned Ready", |app| {
            let view = app.live.view(Instant::now());
            view.phase == Phase::Ready
                && app
                    .active_run
                    .as_ref()
                    .is_some_and(|run| view.snapshot.is_some_and(|s| run.matches(s)))
                && app.installed.is_some()
                && app.engine.inventory.is_some()
        });
        let view = app.live.view(Instant::now());
        assert_eq!(view.model(), "Unknown model");
        assert_eq!(view.apis()[0].1, format!("http://127.0.0.1:{port}/v1"));
        let snap = view.snapshot.unwrap();
        assert_eq!(snap.health.as_ref().unwrap().context, Some(262144));
        assert_eq!(snap.launch_pack.as_deref(), canonical_alpha.to_str());
        app.active_run.as_ref().unwrap().identity().pid
    };
    let first = ready(&mut app, &ctx);
    app.s_ctx = "8192".into();
    app.run_action(Action::SaveSettings);
    wait(&mut app, &ctx, "pending Save completed", |app| {
        app.busy.is_none()
    });
    let mut pending = initial;
    pending["engine_args"]["max-context"] = json!(8192);
    assert_eq!(read_saved(), pending);
    assert_eq!(ready(&mut app, &ctx), first);
    let restart = point(&mut app, &ctx, "Restart");
    click(&mut app, &ctx, restart);
    let second = ready(&mut app, &ctx);
    assert_ne!(first, second);
    assert!(sys::desktop_process_gone(first));
    assert_eq!(read_saved(), pending);

    let ctx = context();
    drop(app);
    let mut app = reopen_ready(&path, &ctx);
    assert!(
        replay_known(&app),
        "an owned launch with unchanged saved options must be replayable after reopen"
    );
    if custom {
        let changed = json!({"LLMEM_TEST_OVERRIDE":"different fixture value"});
        let added =
            json!({"LLMEM_TEST_OVERRIDE":pending["env"]["LLMEM_TEST_OVERRIDE"],"ADDED":"fixture"});
        let reversed = json!(["fixture-value", "--fixture-extra"]);
        for (env, args) in [
            (changed, pending["extra_args"].clone()),
            (added, pending["extra_args"].clone()),
            (pending["env"].clone(), reversed),
            (json!({}), json!([])),
        ] {
            assert!(replay_known(&app), "the last loaded config still matches");
            let mut drift = pending.clone();
            drift["env"] = env;
            drift["extra_args"] = args;
            fs::write(&path, drift.to_string()).unwrap();
            restart_refused(&mut app, &ctx, second);
            assert_eq!(read_saved(), drift);
        }
        app.run_action(Action::Reload(egui::Id::new("fixture-reload")));
        wait(&mut app, &ctx, "mismatching options loaded", |app| {
            app.busy.is_none() && app.cfg["env"] == json!({})
        });
        assert!(!replay_known(&app));

        let state = config::state_path();
        let sealed = fs::read_to_string(&state).unwrap();
        assert!(
            !sealed.contains("synthetic-private-marker-r4") && !sealed.contains("--fixture-extra")
        );
        let mut incomplete: Value = serde_json::from_str(&sealed).unwrap();
        let launch = incomplete["launch"].as_object_mut().unwrap();
        assert!(!launch.contains_key("default_spawn_router_hash"));
        assert!(!launch.contains_key("default_spawn_router_mtime"));
        assert!(launch["custom_spawn"]
            .as_object_mut()
            .unwrap()
            .remove("options_hash")
            .is_some());
        fs::write(&path, pending.to_string()).unwrap();
        for legacy in [false, true] {
            if legacy {
                incomplete["launch"]
                    .as_object_mut()
                    .unwrap()
                    .remove("custom_spawn");
            }
            fs::write(&state, incomplete.to_string()).unwrap();
            drop(app);
            app = reopen_ready(&path, &ctx);
            assert!(!replay_known(&app));
            restart_refused(&mut app, &ctx, second);
        }
        fs::write(state, sealed).unwrap();
        drop(app);
        app = reopen_ready(&path, &ctx);
    }
    let restart = point(&mut app, &ctx, "Restart");
    pending["port"] = json!(next_port);
    pending["engine_args"]["max-context"] = json!(6144);
    if !custom {
        pending = with_options(pending);
    }
    drop(reserve_next);
    fs::write(&path, pending.to_string()).unwrap();
    click(&mut app, &ctx, restart);
    let third = ready(&mut app, &ctx);
    assert_ne!(second, third);
    assert!(sys::desktop_process_gone(second));
    assert_eq!(read_saved(), pending);

    if custom {
        drop(app);
        app = reopen_ready(&path, &ctx);
        assert!(replay_known(&app));
    }
    app.run_action(Action::UsePack(
        beta.to_string_lossy().into_owned(),
        egui::Id::new("fixture"),
    ));
    let confirm = point(&mut app, &ctx, "Switch and restart");
    click(&mut app, &ctx, confirm);
    wait(&mut app, &ctx, "failed B launch", |app| {
        has_failed_restore(app, "fixture B load failed")
    });
    assert!(sys::desktop_process_gone(third));
    let started_b: Value =
        serde_json::from_slice(&fs::read(config::state_path()).unwrap()).unwrap();
    let b_pid = started_b["pid"].as_u64().unwrap() as u32;
    assert_ne!(b_pid, third);
    assert_eq!(
        started_b["launch"]["pack"],
        json!(beta.canonicalize().unwrap())
    );
    assert_eq!(read_saved()["model_pack"], "beta.basalt");
    wait(&mut app, &ctx, "B exited", |app| {
        sys::desktop_process_gone(b_pid)
            && app
                .live
                .view(Instant::now())
                .snapshot
                .is_some_and(|s| s.can_start)
    });
    if custom {
        // Restore uses the verified prior recipe even if the saved overrides have since changed.
        let mut changed = read_saved();
        changed["env"] = json!({});
        changed["extra_args"] = json!([]);
        fs::write(&path, changed.to_string()).unwrap();
        pending["env"] = changed["env"].clone();
        pending["extra_args"] = changed["extra_args"].clone();
    }
    let restore = point(&mut app, &ctx, "Restore alpha.basalt");
    click(&mut app, &ctx, restore);
    let restored = ready(&mut app, &ctx);
    assert!(![first, second, third, b_pid].contains(&restored));
    assert!(
        has_failed_restore(&app, ""),
        "unnamed Ready cannot verify the Restore or discard recovery"
    );
    assert_eq!(read_saved(), pending);
    let log = fs::read_to_string(config::log_path()).unwrap();
    assert_eq!(log.lines().filter(|l| *l == "fixture bound").count(), 5);
    let expected = format!("fixture options extra={custom} marker={custom}");
    assert_eq!(
        log.lines()
            .filter(|l| l.starts_with("fixture options"))
            .collect::<Vec<_>>(),
        [expected.as_str(); 5]
    );
    app.run_action(Action::Process(ProcessAction::Stop));
    wait(&mut app, &ctx, "explicit Stop", |_| {
        sys::desktop_process_gone(restored) && !config::state_path().exists()
    });
    println!("Verified five launches (A, two unchanged Restarts, failed B, explicit Restore A), custom options={custom}; saved context 6144 versus unnamed A health 262144, Restore retained");
}
