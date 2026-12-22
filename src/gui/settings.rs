//! Setup and Settings share validation and the desktop-only save/reload flow.
use super::{
    config, dialog, egui, json,
    library::action_button,
    paths::{self, Field, Paths},
    saved, server,
    shell::{heading, one_line, path_line, reveal_focus, Palette},
    transition, Action, App, DesktopTarget, Duration, Instant, Msg, Phase, Sender, Tab, Value,
};
use egui::{Id, RichText, ScrollArea, TextEdit, TextStyle, Ui};
use std::path::PathBuf;

type Edit = (&'static str, Value, String);

#[derive(Default)]
pub(super) struct Form {
    pub checking_paths: bool,
    pub paths: Option<(Instant, paths::Check)>,
    pub picker: Option<paths::Picker>,
    picker_request: u64,
    pub confirm: Option<dialog::Prompt<Confirm>>,
    pub job: bool,
    pub notice: Option<(bool, String)>,
}

pub(super) enum Confirm {
    Reload,
    Apply(Box<Apply>),
}

pub(super) struct Apply {
    owner: server::DesktopOwner,
    model: String,
    revision: saved::Revision,
    edits: Vec<Edit>,
    changes: server::DesktopSettings,
}

fn label(key: &str) -> &str {
    match key {
        "port" => "API port",
        "host" => "Listen address",
        "web.port" => "Web UI port",
        "web.host" => "Web UI address",
        "web.open" => "Open browser when ready",
        "engine_args.max-context" => "Max context",
        "engine_args.kv" => "KV format",
        "engine_args.ple-io" => "PLE I/O",
        "model_alias" => "Model alias",
        "engines_dir" => Field::Engines.label(),
        "engine_dir" => Field::Engine.label(),
        "models_dir" => Field::Models.label(),
        "model_pack" => Field::Pack.label(),
        _ => key,
    }
}

fn port(text: &str) -> Result<u16, &'static str> {
    crate::cli::port_number(text).map_err(|_| "Enter a port from 1 to 65535.")
}

fn parsed(key: &str, draft: &str) -> Result<Value, &'static str> {
    let s = draft.trim();
    Ok(match key {
        "port" => json!(port(s)?),
        "web.port" if s.is_empty() => Value::Null,
        "web.port" if s == "0" => json!(0),
        "web.port" => json!(port(s)?),
        "web.host" if s.is_empty() => json!("127.0.0.1"),
        "host" | "web.host" => {
            let ip = s
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(s);
            if s != "*"
                && ip.parse::<std::net::IpAddr>().is_err()
                && (s.is_empty()
                    || !s
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'-' | b'_')))
            {
                return Err("Enter an IP address or hostname, not a URL or port.");
            }
            json!(s)
        }
        "web.open" => json!(draft == "true"),
        "engine_args.max-context" => {
            let n = s
                .replace(['_', ' ', ','], "")
                .parse::<i64>()
                .ok()
                .filter(|&n| n >= 1024)
                .ok_or("Enter at least 1024 tokens.")?;
            json!(n)
        }
        _ => json!(s),
    })
}

fn port_pair(cfg: &Value) -> Result<(), String> {
    let api = config::i(cfg, "port", 8080);
    if config::web(cfg).0.map(i64::from) == Some(api) {
        Err(format!(
            "The separate web port must differ from the API port ({api})."
        ))
    } else {
        Ok(())
    }
}

fn validate_apply(cfg: &Value) -> Result<(), String> {
    port_pair(cfg)?;
    for (key, text) in saved::text_fields(cfg) {
        if matches!(key, "port" | "web.port" | "engine_args.max-context") {
            parsed(key, &text).map_err(|e| format!("{}: {e}", label(key)))?;
        }
    }
    Ok(())
}

fn patch(raw: &mut Value, edits: &[Edit]) -> Result<(), String> {
    if raw["engine_args"].is_null()
        && edits
            .iter()
            .any(|(key, _, _)| key.starts_with("engine_args."))
    {
        // An explicit args object replaces the defaults as a group in bman.
        // Keep previously effective defaults when adding the first edited key.
        raw["engine_args"] = config::default_config()["engine_args"].clone();
    }
    for (key, value, _) in edits {
        config::set_dotted(raw, key, value.clone());
    }
    if edits
        .iter()
        .any(|(key, _, _)| matches!(*key, "port" | "web.port"))
    {
        port_pair(raw)?;
    }
    if edits.iter().any(|(key, _, _)| paths::KEYS.contains(key)) {
        let review = Paths::saved(raw).review();
        for (key, error) in paths::KEYS.into_iter().zip(review.errors) {
            if let Some(error) = error.filter(|_| path_affected(edits.iter().map(|e| e.0), key)) {
                return Err(format!("{}: {error}", label(key)));
            }
        }
    }
    Ok(())
}

fn path_affected<'a>(mut keys: impl Iterator<Item = &'a str>, key: &str) -> bool {
    keys.any(|edited| edited == key || (key == "model_pack" && edited == "models_dir"))
}

impl App {
    fn form_drafts(&self) -> saved::SavedDrafts {
        saved::text_fields(&self.cfg)
            .into_iter()
            .map(|(key, _)| key)
            .zip([
                &self.s_port,
                &self.s_host,
                &self.s_web_port,
                &self.s_web_host,
                &self.s_alias,
                &self.s_ctx,
                &self.s_kv,
                &self.s_ple,
                &self.s_engines_dir,
                &self.s_engine_dir,
                &self.s_models_dir,
                &self.s_model_pack,
            ])
            .map(|(k, v)| (k, v.clone()))
            .chain([("web.open", self.s_web_open.to_string())])
            .collect()
    }

    fn changed_drafts(&self) -> saved::SavedDrafts {
        let mut draft = self.form_drafts();
        let old = saved::text_fields(&self.cfg);
        let web_open = config::web(&self.cfg).2.to_string();
        draft.retain(|(key, text)| {
            old.iter()
                .chain(&[("web.open", web_open.clone())])
                .any(|(k, saved)| k == key && saved != text)
        });
        draft
    }

    fn settings_edits(&self) -> Result<Vec<Edit>, String> {
        self.changed_drafts()
            .into_iter()
            .map(|(key, raw)| {
                parsed(key, &raw)
                    .map(|value| (key, value, raw))
                    .map_err(|e| format!("{}: {e}", label(key)))
            })
            .collect()
    }

    fn visible_paths(&self) -> Paths {
        if !self.cfg_exists {
            Paths {
                values: [
                    self.i_engines_dir.clone(),
                    String::new(),
                    self.i_models_dir.clone(),
                    String::new(),
                ],
                setup: true,
            }
        } else if self.tab == Tab::Settings {
            Paths {
                values: [
                    self.s_engines_dir.clone(),
                    self.s_engine_dir.clone(),
                    self.s_models_dir.clone(),
                    self.s_model_pack.clone(),
                ],
                setup: false,
            }
        } else {
            Paths::saved(&self.cfg)
        }
    }

    pub(super) fn check_paths(&mut self) {
        if self.form.checking_paths
            || self.cfg_error.is_some()
            || (self.cfg_exists && !matches!(self.tab, Tab::Settings | Tab::Dashboard))
        {
            return;
        }
        let paths = self.visible_paths();
        if self.form.paths.as_ref().is_some_and(|(at, check)| {
            check.paths == paths && at.elapsed() < Duration::from_secs(3)
        }) {
            return;
        }
        self.form.checking_paths = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::PathCheck(paths.review()));
        });
    }

    fn path_check(&self) -> Option<&paths::Check> {
        self.form
            .paths
            .as_ref()
            .and_then(|(_, check)| (check.paths == self.visible_paths()).then_some(check))
    }

    pub(super) fn next_setup_step(&self) -> Option<(&'static str, Tab)> {
        self.path_check()?.next
    }

    fn browse_value(&mut self, field: Field) -> &mut String {
        match field {
            Field::SetupEngines => &mut self.i_engines_dir,
            Field::SetupModels => &mut self.i_models_dir,
            Field::Engines => &mut self.s_engines_dir,
            Field::Engine => &mut self.s_engine_dir,
            Field::Models => &mut self.s_models_dir,
            Field::Pack => &mut self.s_model_pack,
        }
    }

    pub(super) fn browse(&mut self, field: Field, opener: Id) {
        let base = match field {
            Field::Pack => PathBuf::from(&self.s_models_dir),
            Field::Engine => PathBuf::from(&self.s_engines_dir),
            _ => config::home(),
        };
        let value = self.browse_value(field).trim();
        let start = if value.is_empty() && base.as_os_str().is_empty() {
            config::home()
        } else if matches!(field, Field::Pack) || value.is_empty() {
            base.join(value)
        } else {
            PathBuf::from(value)
        };
        self.form.picker_request += 1;
        self.form.picker = Some(paths::Picker::open(
            field,
            opener,
            self.form.picker_request,
            start,
            &self.tx,
        ));
    }

    fn config_job(
        &mut self,
        title: &str,
        job: impl FnOnce(Sender<Msg>) -> Result<String, String> + Send + 'static,
    ) {
        if self.busy.is_none() {
            self.form.notice = None;
            self.form.job = true;
            self.start_job(title, job);
        }
    }

    fn form_error(&mut self, e: String) {
        self.logs.diagnostic(e.clone());
        self.form.notice = Some((false, e));
        self.last_done_ok = Some(false);
    }

    pub(super) fn create_config(&mut self) {
        if self.cfg_exists || self.cfg_error.is_some() || self.busy.is_some() {
            return;
        }
        let Ok(port) = port(&self.i_port) else {
            self.form_error("API port: enter a port from 1 to 65535.".into());
            return;
        };
        let paths = self.visible_paths();
        let path = self.cfg_path.clone();
        self.config_job("Creating configuration…", move |tx| {
            let check = paths.review();
            for (field, i) in [(Field::SetupEngines, 0), (Field::SetupModels, 2)] {
                if let Some(error) = &check.errors[i] {
                    return Err(format!("{}: {error}", field.label()));
                }
            }
            let [engines, _, models, _] = paths.values;
            let mut cfg = config::default_config();
            cfg["engines_dir"] = json!(engines.trim());
            cfg["models_dir"] = json!(models.trim());
            cfg["port"] = json!(port);
            if check.direct_engine {
                cfg["engine_dir"] = cfg["engines_dir"].clone();
            }
            saved::create(&tx, &path, &cfg)?;
            Ok("Configuration created. Basalt was not started.".into())
        });
    }

    pub(super) fn save_settings(&mut self) {
        if !self.cfg_exists || self.cfg_error.is_some() || self.busy.is_some() {
            return;
        }
        match self.settings_edits() {
            Ok(edits) if !edits.is_empty() => {
                let path = self.cfg_path.clone();
                let drafts = drafts_for(&edits);
                self.config_job("Saving configuration…", move |tx| {
                    saved::edit_drafts(&tx, &path, drafts, |raw| patch(raw, &edits))?;
                    Ok("Saved for later. No process changed.".into())
                });
            }
            Ok(_) => {}
            Err(e) => self.form_error(e),
        }
    }

    pub(super) fn request_reload(&mut self, opener: Id) {
        if self.busy.is_some() {
            return;
        }
        if self.cfg_error.is_none() && self.cfg_exists && !self.changed_drafts().is_empty() {
            self.form.confirm = Some(dialog::Prompt {
                opener,
                value: Confirm::Reload,
            });
        } else {
            self.reload_config();
        }
    }

    fn reload_config(&mut self) {
        let path = self.cfg_path.clone();
        let drafts = self.form_drafts();
        let recovering = self.cfg_error.is_some() || !self.cfg_exists;
        self.config_job("Reading configuration…", move |tx| {
            let cfg = if recovering {
                saved::open(&path)?
            } else {
                Some(saved::load(&path)?)
            };
            let _ = tx.send(Msg::Reloaded(cfg, drafts));
            Ok("Reloaded from disk.".into())
        });
    }

    fn apply_target(&self) -> Result<(server::DesktopOwner, String), &'static str> {
        let view = self.live.view(Instant::now());
        if matches!(
            self.transition,
            Some(transition::Transition::Failed {
                restore: Some(_),
                ..
            })
        ) {
            return Err("Resolve the failed restart or restore before applying settings.");
        }
        if view.phase != Phase::Ready {
            return Err("Apply requires a ready, managed server.");
        }
        let snapshot = view
            .snapshot
            .ok_or("Wait for fresh health before applying.")?;
        let owner = snapshot
            .owner
            .as_ref()
            .ok_or("External server · Save for later only.")?;
        if !snapshot.replay_known(self.active_run.as_ref(), self.saved_options_hash) {
            return Err(server::DESKTOP_REPLAY_UNAVAILABLE);
        }
        let model = snapshot
            .health
            .as_ref()
            .and_then(|h| h.model.clone())
            .ok_or("The serving model is unknown. Save for later.")?;
        Ok((owner.clone(), model))
    }

    pub(super) fn review_apply(&mut self, opener: Id) {
        if !self.cfg_exists || self.cfg_error.is_some() || self.busy.is_some() {
            return;
        }
        let (owner, model) = match self.apply_target() {
            Ok(target) => target,
            Err(error) => {
                self.form_error(error.into());
                return;
            }
        };
        let edits = match self.settings_edits() {
            Ok(edits) => edits,
            Err(error) => {
                self.form_error(error);
                return;
            }
        };
        let path = self.cfg_path.clone();
        let baseline = self.cfg.clone();
        let run = self.active_run.clone();
        self.busy = Some("Checking restart…".into());
        self.form.job = true;
        self.form.notice = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let reviewed = (|| {
                saved::preflight(&path)?;
                let (mut cfg, revision) = saved::versioned(&path)?;
                if cfg != baseline {
                    return Err("Configuration changed on disk. Reload it and review again.".into());
                }
                patch(&mut cfg, &edits)?;
                validate_apply(&cfg)?;
                let changes = server::desktop_review_settings(&cfg, &owner, run)?;
                Ok(dialog::Prompt {
                    opener,
                    value: Confirm::Apply(Box::new(Apply {
                        owner,
                        model,
                        revision,
                        edits,
                        changes,
                    })),
                })
            })();
            let _ = tx.send(Msg::ApplyReview(Box::new(reviewed)));
        });
    }

    fn apply_settings(&mut self, request: Apply) {
        let Apply {
            owner,
            model,
            revision,
            edits,
            changes,
        } = request;
        let path = self.cfg_path.clone();
        let run = self.active_run.clone();
        let tx = self.tx.clone();
        let description = "Apply settings".to_owned();
        self.begin_transition(description.clone());
        std::thread::spawn(move || {
            let checked = (|| {
                let (mut cfg, current) = saved::versioned(&path)?;
                if current != revision {
                    return Err("Configuration changed on disk. Reload it and review again.".into());
                }
                patch(&mut cfg, &edits)?;
                validate_apply(&cfg)?;
                Ok(server::desktop_apply_settings(
                    &cfg,
                    &owner,
                    run,
                    &model,
                    &changes,
                    || {
                        saved::preflight(&path)?;
                        saved::verify(&path, revision)
                    },
                    || {
                        if edits.is_empty() {
                            saved::verify(&path, revision)
                        } else {
                            saved::edit_checked(
                                &tx,
                                &path,
                                drafts_for(&edits),
                                Some(revision),
                                |raw| patch(raw, &edits),
                            )
                        }
                    },
                ))
            })();
            let outcome = checked.unwrap_or_else(|error| (None, Err(error)));
            let _ = tx.send(Msg::Attempt(Box::new(transition::Attempt::replacement(
                description,
                outcome,
            ))));
        });
    }

    pub(super) fn draw_form_prompt(&mut self, ctx: &egui::Context) {
        if let Some(picker) = &mut self.form.picker {
            if let Some((field, picked)) = picker.draw(ctx, &self.tx) {
                self.form.picker = None;
                if let Some(path) = picked {
                    *self.browse_value(field) = path;
                }
            }
            return;
        }
        let Some(prompt) = &self.form.confirm else {
            return;
        };
        let cancel = ("Cancel", true, false);
        let choice = match &prompt.value {
            Confirm::Reload => dialog::confirm(
                ctx,
                "Discard unsaved edits?",
                |ui| {
                    ui.label(
                        "Reload reads the current configuration file and replaces your drafts.",
                    );
                },
                &[cancel, ("Discard and reload", true, true)],
            ),
            Confirm::Apply(request) => {
                let valid = self.tab == Tab::Settings
                    && self.apply_target().as_ref().is_ok_and(|(owner, model)| {
                        owner == &request.owner && model == &request.model
                    })
                    && self.settings_edits().as_ref() == Ok(&request.edits);
                dialog::confirm(
                    ctx,
                    "Restart to apply settings?",
                    |ui| {
                        ui.label(format!("This interrupts {}. The same pack and engine will start with these settings:", request.model));
                        for (key, value) in &request.changes {
                            ui.label(format!("{}: {}", label(key), setting_value(key, value)));
                        }
                        if !valid {
                            ui.colored_label(
                                Palette::of(ui).warning,
                                "Settings or live ownership changed. Cancel and review again.",
                            );
                        }
                    },
                    &[cancel, ("Restart Basalt", valid, true)],
                )
            }
        };
        if let Some(choice) = choice {
            let prompt = self.form.confirm.take().unwrap();
            prompt.close(ctx);
            if choice == 1 {
                match prompt.value {
                    Confirm::Reload => self.reload_config(),
                    Confirm::Apply(request) => self.apply_settings(*request),
                }
            }
        }
    }

    fn config_path_field(&self, ui: &mut Ui) -> egui::Response {
        path_line(
            ui,
            Id::new("configuration-file"),
            &self.cfg_path.to_string_lossy(),
        )
    }

    fn config_feedback(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        if self.form.job {
            if let Some(job) = self.busy.as_ref() {
                ui.label(RichText::new(job).weak());
            }
        } else if let Some((ok, notice)) = &self.form.notice {
            one_line(
                ui,
                RichText::new(notice).color(if *ok { p.ready } else { p.danger }),
                notice,
            );
            if !ok {
                logs_link(ui, &mut self.tab);
            }
        }
    }

    pub(super) fn draw_config_error(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = Palette::of(ui);
        let heading = ui.heading("Could not open the LLMEM configuration");
        self.config_path_field(ui).labelled_by(heading.id);
        ui.add_space(8.0);
        if let Some(e) = &self.cfg_error {
            one_line(ui, RichText::new(e).color(p.danger), e);
        }
        ui.label("Repair or replace the file, then reload. LLMEM will not overwrite it.");
        ui.horizontal_wrapped(|ui| {
            let reload = action_button(
                ui,
                "Reload from disk",
                "Reload configuration",
                self.busy.is_none(),
                p.action,
                0.0,
            );
            if reload.clicked() {
                actions.push(Action::Reload(reload.id));
            }
            reveal_focus(&reload);
            if self.form.notice.as_ref().is_none_or(|(ok, _)| *ok) {
                logs_link(ui, &mut self.tab);
            }
        });
        self.config_feedback(ui);
    }

    pub(super) fn draw_init(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ScrollArea::vertical()
            .id_salt("setup-form")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(670.0));
                let p = Palette::of(ui);
                ui.heading("Set up LLMEM");
                ui.label(RichText::new("Choose where Basalt and model packs live.").weak());
                ui.add_space(10.0);
                let (errors, next) = self
                    .path_check()
                    .map(|c| (c.errors.clone(), c.next))
                    .unzip();
                let errors = errors.unwrap_or_default();
                path_field(
                    ui,
                    Field::SetupEngines,
                    &mut self.i_engines_dir,
                    errors[0].as_deref(),
                    actions,
                );
                path_field(
                    ui,
                    Field::SetupModels,
                    &mut self.i_models_dir,
                    errors[2].as_deref(),
                    actions,
                );
                let bad_port = port(&self.i_port).err();
                text_field(
                    ui,
                    "setup-port",
                    "API port",
                    &mut self.i_port,
                    90.0,
                    "",
                    bad_port,
                );
                ui.add_space(10.0);
                let label = ui.label(heading("Configuration file", 14.0));
                self.config_path_field(ui).labelled_by(label.id);
                if let Some((step, _)) = next.flatten() {
                    ui.label(RichText::new(format!("Next: {step}")).color(p.muted));
                }
                let enabled = self.busy.is_none()
                    && self.path_check().is_some()
                    && errors.iter().all(Option::is_none)
                    && bad_port.is_none();
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let create = action_button(
                        ui,
                        "Create config",
                        "Create configuration without starting Basalt",
                        enabled,
                        p.action,
                        0.0,
                    );
                    reveal_focus(&create);
                    if create.clicked() {
                        actions.push(Action::CreateConfig);
                    }
                    // A config may have appeared after the setup window was opened.
                    let reload = action_button(
                        ui,
                        "Reload from disk",
                        "Check for an existing configuration",
                        self.busy.is_none(),
                        p.text,
                        0.0,
                    );
                    if reload.clicked() {
                        actions.push(Action::Reload(reload.id));
                    }
                    reveal_focus(&reload);
                });
                self.config_feedback(ui);
            });
    }

    pub(super) fn draw_settings(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ScrollArea::vertical()
            .id_salt("settings-form")
            .auto_shrink([false, false])
            .show(ui, |ui| self.settings_content(ui, actions));
    }

    fn settings_content(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = Palette::of(ui);
        let changes = self.changed_drafts();
        let parsed_error = self.settings_edits().is_err();
        let errors = self
            .path_check()
            .map(|check| check.errors.clone())
            .unwrap_or_default();
        let bad_path = paths::KEYS
            .into_iter()
            .zip(&errors)
            .any(|(key, e)| e.is_some() && path_affected(changes.iter().map(|(key, _)| *key), key));
        let collision = port(&self.s_port)
            .ok()
            .is_some_and(|api| port(&self.s_web_port) == Ok(api));
        let paths_ready = !changes.iter().any(|(key, _)| paths::KEYS.contains(key))
            || self.path_check().is_some();
        let valid = !parsed_error && !collision && !bad_path && paths_ready;
        let apply_reason = self.apply_target().err();
        let busy = self.busy.is_some();
        ui.heading("Settings");
        let config = ui.label(RichText::new("Configuration file").weak());
        self.config_path_field(ui).labelled_by(config.id);
        ui.add_space(5.0);
        self.draw_appearance(ui);
        ui.add_space(8.0);
        ui.separator();
        self.draw_pending(ui);
        let shares_api = |port: &Value| port.is_null() || port.as_u64() == Some(0);
        for (restart, scope) in [(true, "Restart required"), (false, "No restart needed")] {
            let fields: Vec<_> = changes
                .iter()
                .filter(|(key, text)| {
                    let same_binding = *key == "web.port"
                        && shares_api(&self.cfg["web"]["port"])
                        && parsed(key, text).is_ok_and(|port| shares_api(&port));
                    let requires_restart = !same_binding
                        && config::SERVER_KEYS.contains(&key.split('.').next().unwrap_or(key));
                    requires_restart == restart
                })
                .map(|(key, _)| label(key))
                .collect();
            if !fields.is_empty() {
                let text = format!("Draft · {scope}: {}", fields.join(", "));
                super::shell::selectable_note(ui, ("draft-scope", restart), &text, p.warning);
            }
        }
        ui.horizontal_wrapped(|ui| {
            let save = action_button(
                ui,
                "Save for later",
                "Save settings for the next start",
                !busy && valid && !changes.is_empty(),
                p.action,
                0.0,
            );
            reveal_focus(&save);
            if save.clicked() {
                actions.push(Action::SaveSettings);
            }
            let apply = action_button(
                ui,
                "Apply with restart",
                "Review settings and restart",
                !busy && valid && apply_reason.is_none(),
                p.text,
                0.0,
            );
            if apply.clicked() {
                actions.push(Action::ApplySettings(apply.id));
            }
            reveal_focus(&apply);
            let reload = action_button(
                ui,
                "Reload from disk",
                "Reload configuration from disk",
                !busy,
                p.text,
                0.0,
            );
            if reload.clicked() {
                actions.push(Action::Reload(reload.id));
            }
            reveal_focus(&reload);
        });
        if let Some(reason) = apply_reason {
            ui.label(RichText::new(reason).weak());
        }
        self.config_feedback(ui);
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(7.0);
        if !super::shell::is_narrow(ui.ctx()) && ui.available_width() >= 622.0 {
            ui.columns(2, |cols| {
                self.connection_fields(&mut cols[0], collision);
                self.tuning_fields(&mut cols[0]);
                self.location_fields(&mut cols[1], &errors, actions);
            });
        } else {
            self.connection_fields(ui, collision);
            self.location_fields(ui, &errors, actions);
            self.tuning_fields(ui);
        }
    }

    fn connection_fields(&mut self, ui: &mut Ui, collision: bool) {
        section(ui, "Connection");
        let api_error = parsed("port", &self.s_port).err();
        let web_error = parsed("web.port", &self.s_web_port)
            .err()
            .or(collision.then_some("Use a different port from the API."));
        let pair = |ui: &mut Ui, a, av: &mut String, b, bv: &mut String, port_error, hint| {
            let host_error = parsed(b, bv).err();
            text_field(ui, a, label(a), av, 118.0, hint, port_error);
            text_field(ui, b, label(b), bv, 210.0, "", host_error);
        };
        pair(
            ui,
            "port",
            &mut self.s_port,
            "host",
            &mut self.s_host,
            api_error,
            "",
        );
        pair(
            ui,
            "web.port",
            &mut self.s_web_port,
            "web.host",
            &mut self.s_web_host,
            web_error,
            "Same as API",
        );
        let r = ui.checkbox(&mut self.s_web_open, label("web.open"));
        Palette::of(ui).focus_ring(ui, &r);
        reveal_focus(&r);
    }

    fn location_fields(
        &mut self,
        ui: &mut Ui,
        errors: &[Option<String>; 4],
        actions: &mut Vec<Action>,
    ) {
        section(ui, "Files and directories");
        for (i, (field, input)) in [
            (Field::Engines, &mut self.s_engines_dir),
            (Field::Engine, &mut self.s_engine_dir),
            (Field::Models, &mut self.s_models_dir),
            (Field::Pack, &mut self.s_model_pack),
        ]
        .into_iter()
        .enumerate()
        {
            path_field(ui, field, input, errors[i].as_deref(), actions);
        }
    }

    fn tuning_fields(&mut self, ui: &mut Ui) {
        section(ui, "Model and runtime");
        let context_error = parsed("engine_args.max-context", &self.s_ctx).err();
        for (key, draft, error) in [
            ("model_alias", &mut self.s_alias, None),
            ("engine_args.max-context", &mut self.s_ctx, context_error),
            ("engine_args.kv", &mut self.s_kv, None),
            ("engine_args.ple-io", &mut self.s_ple, None),
        ] {
            text_field(ui, key, label(key), draft, 210.0, "", error);
        }
    }

    fn draw_pending(&self, ui: &mut Ui) {
        let view = self.live.view(Instant::now());
        if !matches!(view.phase, Phase::Ready | Phase::Loading | Phase::Starting) {
            return;
        }
        let p = Palette::of(ui);
        let next = DesktopTarget::from_config(&self.cfg);
        let mut pending = Vec::new();
        if next.api != view.target.api {
            pending.push(format!("API: {}", next.api.label()));
        }
        if next.web != view.target.web {
            pending.push(format!(
                "Web: {}",
                next.web
                    .as_ref()
                    .map_or_else(|| "same as API".into(), |b| b.label())
            ));
        }
        if let Some(pack) = view.pending_pack(&self.cfg, self.selected_pack()) {
            pending.push(format!("Pack: {pack}"));
        }
        if self.engine_selection_matches(view.snapshot) == Some(false) {
            pending.push("Basalt selection changed".into());
        }
        let managed = view.snapshot.filter(|s| s.owner.is_some());
        let settings = managed.and_then(|s| s.launch_settings(self.active_run.as_ref()));
        if let Some(settings) = &settings {
            for &(key, ref at_launch) in settings {
                if matches!(
                    key,
                    "model_alias"
                        | "web.open"
                        | "engine_args.max-context"
                        | "engine_args.kv"
                        | "engine_args.ple-io"
                ) {
                    // Missing runtime args are not the form's display defaults.
                    let mut saved = config::get_dotted(&self.cfg, key)
                        .unwrap_or(&Value::Null)
                        .clone();
                    if key == "web.open" && saved == json!(false) {
                        saved = Value::Null;
                    }
                    if key == "model_alias" && saved.as_str() == Some("") {
                        saved = json!("qwen4");
                    }
                    if &saved != at_launch {
                        pending.push(format!("{}: {}", label(key), config::fmt_value(&saved)));
                    }
                }
            }
        }
        if !pending.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(heading("Saved for next start", 14.0).color(p.warning));
                for text in pending {
                    ui.label(RichText::new(text).weak());
                }
            });
        }
        if managed.is_some() && settings.is_none() {
            ui.label(RichText::new("Running settings cannot be verified.").weak());
        }
    }
}

fn drafts_for(edits: &[Edit]) -> saved::SavedDrafts {
    edits
        .iter()
        .map(|(key, _, input)| (*key, input.clone()))
        .collect()
}

fn setting_value(key: &str, value: &Value) -> String {
    match (key, value) {
        ("web.port" | "web.host", Value::Null) => "same as API".into(),
        ("web.open", Value::Bool(true)) => "On".into(),
        ("web.open", _) => "Off".into(),
        (_, Value::Null) => "Engine default".into(),
        _ => config::fmt_value(value),
    }
}

pub(super) fn logs_link(ui: &mut Ui, tab: &mut Tab) {
    let r = ui.link("View logs");
    Palette::of(ui).focus_ring(ui, &r);
    reveal_focus(&r);
    if r.clicked() {
        *tab = Tab::Logs;
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(5.0);
    ui.label(heading(title, 16.0).color(Palette::of(ui).action));
}

fn text_field(
    ui: &mut Ui,
    key: &str,
    name: &str,
    value: &mut String,
    width: f32,
    hint: &str,
    error: Option<&str>,
) {
    let p = Palette::of(ui);
    ui.horizontal_wrapped(|ui| {
        let label = ui.add_sized(
            [137.0, 29.0],
            egui::Label::new(name).halign(egui::Align::Min),
        );
        let response = ui
            .add(
                TextEdit::singleline(value)
                    .id(Id::new(("form-field", key)))
                    .font(if key.ends_with("port") || key.ends_with("host") {
                        TextStyle::Monospace
                    } else {
                        TextStyle::Body
                    })
                    .desired_width(width.min((ui.available_width() - 8.0).max(115.0)))
                    .hint_text(hint),
            )
            .labelled_by(label.id);
        p.focus_ring(ui, &response);
        reveal_focus(&response);
    });
    if let Some(error) = error {
        ui.colored_label(p.danger, error);
    }
}

fn path_field(
    ui: &mut Ui,
    field: Field,
    value: &mut String,
    error: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let name = field.label();
    let key = ("form-path", field as u8);
    let p = Palette::of(ui);
    let label = ui.label(name);
    ui.push_id(key, |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 118.0).max(90.0);
            let response = ui
                .add(
                    TextEdit::singleline(value)
                        .id(Id::new(key))
                        .font(TextStyle::Monospace)
                        .desired_width(width)
                        .hint_text(if matches!(field, Field::Engine | Field::Pack) {
                            "Optional"
                        } else {
                            "Directory"
                        }),
                )
                .labelled_by(label.id);
            p.focus_ring(ui, &response);
            reveal_focus(&response);
            let browse = action_button(
                ui,
                "Browse…",
                format!("Browse for {name}"),
                true,
                p.text,
                0.0,
            );
            if browse.clicked() {
                actions.push(Action::Browse(field, browse.id));
            }
            reveal_focus(&browse);
        });
    });
    if let Some(error) = error {
        ui.colored_label(p.danger, error);
    }
}
