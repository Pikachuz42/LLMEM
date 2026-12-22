//! Focused integration-review regressions; native input/clipboard runs are separate.
use super::*;
use egui::{Event, Modifiers, Pos2, Rect, Vec2};
use std::fs;

#[cfg(target_os = "linux")]
mod lifecycle;

fn root(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("llmem-review-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    path
}

fn frame(app: &mut App, ctx: &egui::Context, size: Vec2, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ctx| {
            app.drain();
            app.draw_navigation(ctx);
            app.draw_bottom(ctx);
            app.draw_central(ctx);
            app.draw_selection_prompt(ctx);
        },
    )
}

fn context() -> egui::Context {
    let ctx = egui::Context::default();
    shell::install(&ctx);
    ctx
}

fn labels(out: &egui::FullOutput) -> Vec<(String, Rect)> {
    fn visit(shape: &egui::Shape, clip: Rect, labels: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Text(t) => {
                let rect = t.galley.rect.translate(t.pos.to_vec2());
                if rect.top() >= clip.top() && rect.bottom() <= clip.bottom() {
                    labels.push((t.galley.text().to_owned(), rect));
                }
            }
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    visit(s, clip, labels);
                }
            }
            _ => {}
        }
    }
    let mut result = Vec::new();
    for shape in &out.shapes {
        visit(&shape.shape, shape.clip_rect, &mut result);
    }
    result
}

#[test]
fn shared_web_port_draft_is_named_without_requiring_a_restart() {
    let path = root("shared-web-draft").join("explicit.json");
    let original =
        r#"{"host":"127.0.0.1","port":58123,"model_pack":"fixture.basalt","web":{"port":null}}"#;
    fs::write(&path, original).unwrap();
    let mut app = App::new(Some(path.clone()));
    app.tab = Tab::Settings;
    let mut zero = app.cfg.clone();
    zero["web"]["port"] = json!(0);
    assert_eq!(
        DesktopTarget::from_config(&app.cfg),
        DesktopTarget::from_config(&zero)
    );
    assert_eq!(
        server::generate_serve_config(&app.cfg).unwrap(),
        server::generate_serve_config(&zero).unwrap()
    );
    app.s_web_port = "0".into();
    app.s_ctx = "8192".into();
    let ctx = context();
    let size = egui::vec2(640.0, 560.0);
    let _ = frame(&mut app, &ctx, size, vec![]);
    let drafts = |app: &mut App| {
        let rendered = labels(&frame(app, &ctx, size, vec![]));
        let save = rendered
            .iter()
            .find(|(s, _)| s == "Save for later")
            .unwrap()
            .1;
        rendered
            .into_iter()
            .filter_map(|(s, r)| {
                (s.starts_with("Draft · ") && r.bottom() < save.top()).then_some(s)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        drafts(&mut app),
        [
            "Draft · Restart required: Max context",
            "Draft · No restart needed: Web UI port"
        ]
    );
    app.s_web_port = "8125".into();
    assert_eq!(
        drafts(&mut app),
        ["Draft · Restart required: Web UI port, Max context"]
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn long_config_paths_do_not_obscure_settings_or_recovery() {
    let mut dir = root("long-config");
    for _ in 0..8 {
        dir.push("fixture-path".repeat(14));
    }
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("explicit.json");
    fs::write(&path, r#"{"port":8123,"host":"127.0.0.1"}"#).unwrap();
    let mut app = App::new(Some(path.clone()));
    app.tab = Tab::Settings;
    app.s_port = "8124".into();
    app.s_host = "localhost".into();
    for (x, y) in [
        (1020.0, 700.0),
        (640.0, 560.0),
        (480.0, 420.0),
        (533.3, 466.7),
    ] {
        let ctx = context();
        let size = egui::vec2(x, y);
        let _ = frame(&mut app, &ctx, size, vec![]);
        let drawn = labels(&frame(&mut app, &ctx, size, vec![]));
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let visible = |rows: &[(String, Rect)], name: &str| {
            rows.iter()
                .any(|(text, rect)| text == name && screen.contains_rect(*rect))
        };
        for action in ["Save for later", "Reload from disk"] {
            assert!(
                visible(&drawn, action),
                "Settings at {x}x{y}: {action} not visible before scrolling. Labels: {drawn:#?}"
            );
        }
        if !visible(&drawn, "Connection") {
            let wheel = vec![
                Event::PointerMoved(egui::pos2(x * 0.4, y - 40.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -55.0),
                    modifiers: Modifiers::NONE,
                },
            ];
            let mut after = labels(&frame(&mut app, &ctx, size, wheel));
            // ScrollArea applies wheel input after painting, and egui spreads
            // the movement over frames. RawInput advances on a fixed timestep.
            for _ in 0..12 {
                if visible(&after, "Connection") {
                    break;
                }
                after = labels(&frame(&mut app, &ctx, size, vec![]));
            }
            assert!(
                visible(&after, "Connection"),
                "Settings at {x}x{y}: Connection not reached by scrolling. Before: {drawn:#?}; after: {after:#?}"
            );
        }
    }
    fs::write(&path, "not valid JSON").unwrap();
    let mut recover = App::new(Some(path));
    let size = egui::vec2(480.0, 420.0);
    let out = labels(&frame(&mut recover, &context(), size, vec![]));
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    assert!(
        out.iter()
            .any(|(text, rect)| text == "Reload from disk" && screen.contains_rect(*rect)),
        "Recovery at 480x420: Reload from disk not visible. Labels: {out:#?}"
    );
}

#[test]
fn long_transition_diagnostic_leaves_log_action_visible() {
    let path = root("long-diagnostic").join("explicit.json");
    fs::write(&path, "{}").unwrap();
    let mut app = App::new(Some(path));
    let long = format!(
        "Switch failed: {}",
        "a very long fixture directory/".repeat(72)
    );
    app.transition = Some(transition::Transition::Failed {
        error: long,
        restore: None,
        pending: None,
    });
    let ctx = context();
    let size = egui::vec2(480.0, 420.0);
    let _ = frame(&mut app, &ctx, size, vec![]);
    assert!(labels(&frame(&mut app, &ctx, size, vec![]))
        .iter()
        .any(|(t, r)| t == "View logs" && r.bottom() <= 420.0));
}

#[test]
fn stopped_settings_names_draft_fields_and_scope_before_save() {
    let path = root("draft-details").join("explicit.json");
    let original = r#"{"port":8123,"host":"127.0.0.1","model_alias":"fixture"}"#;
    fs::write(&path, original).unwrap();
    let mut app = App::new(Some(path.clone()));
    app.tab = Tab::Settings;
    app.s_port = "8124".into();
    app.s_host = "localhost".into();
    let ctx = context();
    let size = egui::vec2(640.0, 560.0);
    let before_save = |app: &mut App| {
        let rows = labels(&frame(app, &ctx, size, vec![]));
        let save = rows.iter().find(|(t, _)| t == "Save for later").unwrap().1;
        rows.into_iter()
            .filter(|(_, r)| r.bottom() <= save.top())
            .map(|(s, _)| s)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let before = before_save(&mut app);
    assert!(
        before.contains("API port")
            && before.contains("Listen address")
            && before.contains("Restart required"),
        "before Save: {before}"
    );
    assert!(!before.contains("Saved for next start"));
    app.s_port = "8123".into();
    let reverted = before_save(&mut app);
    assert!(
        !reverted.contains("API port") && reverted.contains("Listen address"),
        "reverted: {reverted}"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn web_port_zero_shares_the_api_without_accepting_invalid_ports() {
    let target = |api, web| DesktopTarget::from_config(&json!({"port":api,"web":{"port":web}}));
    assert!(target(8123, 0).web.is_none());
    assert_eq!(target(0, 0).api.port, 0);
    assert_eq!(target(8123, 8125).web.unwrap().port, 8125);
    assert_eq!(target(8123, 65536).web.unwrap().port, 0);
    assert_eq!(target(8123, -1).web.unwrap().port, 0);
}

#[test]
fn settings_can_save_explicit_web_zero_as_shared() {
    let path = root("web-zero").join("explicit.json");
    fs::write(&path, r#"{"port":8123,"web":{"port":8125,"future":true}}"#).unwrap();
    let mut app = App::new(Some(path.clone()));
    app.s_web_port = "0".into();
    app.save_settings();
    let limit = Instant::now() + Duration::from_secs(2);
    while app.busy.is_some() && Instant::now() < limit {
        app.drain();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.last_done_ok, Some(true));
    let exact: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(exact, json!({"port":8123,"web":{"port":0,"future":true}}));
    assert!(DesktopTarget::from_config(&exact).web.is_none());
}

#[cfg(unix)]
#[test]
fn engine_inventory_requires_current_resolved_selection_even_after_an_aba_edit() {
    let root = root("engine-identity");
    let engine = root.join("engine");
    let other = root.join("other");
    let link = root.join("selected");
    for dir in [&engine, &other] {
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(sys::engine_binary(dir), b"not an executable").unwrap();
    }
    std::os::unix::fs::symlink(&engine, &link).unwrap();
    let cfg = json!({"engine_dir":link});
    let path = root.join("explicit.json");
    fs::write(&path, cfg.to_string()).unwrap();
    let mut app = App::new(Some(path));
    // Drive the existing worker reply seam without its scheduling race.
    (app.tx, app.rx) = channel();
    let snapshot = server::DesktopSnapshot {
        engine_dir: Some(engine.canonicalize().unwrap().to_str().unwrap().into()),
        ..Default::default()
    };
    let old = app.inventory_revision;
    let old_scan = engine::scan(&app.cfg);
    app.engine.inventory = Some(engine::scan(&app.cfg));
    assert_eq!(app.engine_selection_matches(Some(&snapshot)), Some(true));

    app.saved(json!({"engine_dir":other}), &[]);
    assert_eq!(app.engine_selection_matches(Some(&snapshot)), None);
    app.engine.inventory = Some(engine::scan(&app.cfg));
    assert_eq!(app.engine_selection_matches(Some(&snapshot)), Some(false));
    app.saved(cfg, &[]);
    app.tx.send(Msg::Versions(old, old_scan)).unwrap();
    app.drain();
    assert_eq!(app.engine_selection_matches(Some(&snapshot)), None);
    app.tx
        .send(Msg::Versions(
            app.inventory_revision,
            engine::scan(&app.cfg),
        ))
        .unwrap();
    app.drain();
    assert_eq!(app.engine_selection_matches(Some(&snapshot)), Some(true));
}

#[cfg(unix)]
#[test]
fn pack_through_a_linked_directory_is_the_same_selection() {
    let dir = root("pack-identity");
    let path = dir.join("explicit.json");
    let packs = dir.join("packs");
    let alias = dir.join("alias");
    fs::create_dir(&packs).unwrap();
    std::os::unix::fs::symlink(&packs, &alias).unwrap();
    let pack = packs.join("alpha.basalt");
    fs::write(&pack, b"fixture").unwrap();
    fs::write(
        &path,
        json!({"host":"127.0.0.1","port":8123,"model_pack":"alpha.basalt","models_dir":alias})
            .to_string(),
    )
    .unwrap();
    let mut app = App::new(Some(path));
    app.tab = Tab::Settings;
    app.installed = Some(library::scan(&app.cfg));
    let watch = app.live.watch();
    let now = Instant::now();
    app.live.accept(
        Observation {
            target: watch.selected.clone(),
            watch,
            sampled: now,
            snapshot: server::DesktopSnapshot {
                phase: Phase::Ready,
                launch_pack: server::desktop_pack_path(&pack.canonicalize().unwrap()),
                ..Default::default()
            },
        },
        now,
    );
    let entries = |app: &mut App| labels(&frame(app, &context(), egui::vec2(640.0, 560.0), vec![]));
    assert!(!entries(&mut app)
        .iter()
        .any(|(s, _)| s == "Pack: alpha.basalt"));
    fs::write(packs.join("beta.basalt"), b"different fixture").unwrap();
    let stale = library::scan(&app.cfg);
    let mut next = app.cfg.clone();
    next["model_pack"] = json!("beta.basalt");
    app.saved(next, &[]);
    app.installed = Some(stale);
    assert!(!entries(&mut app)
        .iter()
        .any(|(s, _)| s == "Pack: alpha.basalt"));
    app.installed = Some(library::scan(&app.cfg));
    assert!(entries(&mut app)
        .iter()
        .any(|(s, _)| s == "Pack: beta.basalt"));
}

#[cfg(unix)]
#[test]
fn explicit_regular_config_link_is_readable_but_never_written() {
    let dir = root("config-link");
    let target = dir.join("original.json");
    let path = dir.join("explicit.json");
    let original = br#"{"port":8123,"future":{"keep":true}}"#;
    fs::write(&target, original).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let app = App::new(Some(path.clone()));
    assert!(app.cfg_exists, "valid explicit link: {:?}", app.cfg_error);
    assert_eq!(app.s_port, "8123");
    assert!(saved::edit(&app.tx, &path, |cfg| {
        cfg["port"] = json!(8124);
        Ok(())
    })
    .is_err());
    assert_eq!(fs::read(&target).unwrap(), original);
    assert_eq!(fs::read_link(&path).unwrap(), target);
}

#[cfg(unix)]
#[test]
fn config_under_a_linked_folder_stays_writable() {
    // /home on atomic desktops and dotfile-managed ~/.config are folder links.
    let dir = root("linked-folder");
    let real = dir.join("real");
    let linked = dir.join("linked");
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let path = linked.join("nested/explicit.json");
    let (tx, _rx) = channel();
    saved::create(&tx, &path, &json!({"port":8123})).unwrap();
    saved::preflight(&path).unwrap();
    saved::edit(&tx, &path, |cfg| {
        cfg["port"] = json!(8124);
        Ok(())
    })
    .unwrap();
    assert_eq!(saved::load(&path).unwrap()["port"], 8124);
    assert_eq!(fs::read_link(&linked).unwrap(), real);
}

#[cfg(unix)]
#[test]
fn desktop_write_refuses_broken_links_and_same_bytes_replacements() {
    let dir = root("config-replace");
    let path = dir.join("explicit.json");
    let missing = dir.join("missing.json");
    let (tx, _) = channel();
    std::os::unix::fs::symlink(&missing, &path).unwrap();
    assert!(saved::open(&path).is_err());
    assert!(saved::create(&tx, &path, &json!({})).is_err());
    assert_eq!(fs::read_link(&path).unwrap(), missing);
    fs::remove_file(&path).unwrap();

    let untouched = br#"{"port":8123}"#;
    fs::write(&path, untouched).unwrap();
    let before = dir.join("before.json");
    let attempt = saved::edit(&tx, &path, |cfg| {
        fs::rename(&path, &before).unwrap();
        fs::write(&path, untouched).unwrap();
        cfg["port"] = json!(8124);
        Ok(())
    });
    assert!(attempt.is_err());
    assert_eq!(fs::read(&path).unwrap(), untouched);

    let (_, review) = saved::versioned(&path).unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&before, &path).unwrap();
    assert!(saved::verify(&path, review).is_err());
    assert!(saved::preflight(&path).is_err());
    assert_eq!(fs::read_link(&path).unwrap(), before);
    assert_eq!(fs::read(&before).unwrap(), untouched);
}

#[test]
fn release_source_snapshot_refuses_drift_and_equates_the_effective_default() {
    let path = root("release-source").join("explicit.json");
    fs::write(&path, r#"{"github_repo":""}"#).unwrap();
    assert!(engine::reviewed_release_config(&path, config::DEFAULT_GITHUB_REPO).is_ok());
    fs::write(&path, r#"{"github_repo":"fixture/reviewed"}"#).unwrap();
    assert!(engine::reviewed_release_config(&path, "fixture/reviewed").is_ok());
    let error = engine::reviewed_release_config(&path, "fixture/older").unwrap_err();
    assert!(error.contains("Release source changed"));
}

#[test]
fn windows_unc_spelling_cannot_become_a_relative_path() {
    // Host check of the spelling rules. This is not a Windows run.
    let persisted = |p: &str| engine::persisted_dir(std::path::Path::new(p)).unwrap();
    let unc = r"\\?\UNC\fixture\share\basalt";
    assert_eq!(persisted(unc), r"\\fixture\share\basalt");
    // The CLI shares this file: drive paths stay plain, as before.
    assert_eq!(persisted(r"\\?\C:\Basalt"), r"C:\Basalt");
    assert_eq!(persisted(r"/fixture/a\b"), r"/fixture/a\b");
    assert_eq!(windows_display_path(unc), r"\\fixture\share\basalt");
    #[cfg(windows)]
    assert!(std::path::Path::new(&persisted(unc)).is_absolute());
}
