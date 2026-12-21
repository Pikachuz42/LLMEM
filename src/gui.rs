//! LLMEM native desktop app (egui/eframe). Also launched via `bman ui`.

use crate::config;
use crate::models;
use crate::releases;
use crate::server;
use crate::sys;
use crate::upgrade;
use eframe::egui;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod dashboard;
mod dialog;
mod engine;
mod library;
mod live;
mod removal;
mod saved;
mod shell;
mod transfer;
mod transition;

use live::{Live, Observation};
use server::{DesktopPhase as Phase, DesktopSelection, DesktopTarget};
use shell::Appearance;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    Dashboard,
    Engine,
    Models,
    Settings,
    Logs,
}

enum Msg {
    Log(String),
    Progress(u64, u64),
    Done { ok: bool, result: String },
    Status(Box<Observation>),
    Gpu(Instant, Option<sys::Gpu>),
    Saved(Value, saved::SavedDrafts),
    LogTail(Vec<String>),
    Versions(engine::Inventory),
    Installed(library::Inventory),
    Latest(u64, Result<String, String>),
    RunningVersion(Box<server::DesktopOwner>, Option<String>),
    Remote(u64, Result<Vec<models::RepoEntry>, String>),
    DownloadReview(Result<dialog::Prompt<transfer::Review>, String>),
    RemovalReview(Result<dialog::Prompt<models::Removal>, String>),
    Transfer(transfer::Event),
    Launched(Box<server::DesktopRun>),
    Attempt(Box<transition::Attempt>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcessAction {
    Start,
    Stop,
    Restart,
}

enum Action {
    Process(ProcessAction),
    OpenUrl(String),
    Upgrade(Option<String>),
    CheckLatest,
    UseEngine(String, String, egui::Id),
    FetchRemote,
    ReviewDownload {
        repo: String,
        file: models::HfFile,
        opener: egui::Id,
    },
    UsePack(String, egui::Id),
    RemovePack(String, egui::Id),
    SaveSettings,
    CreateConfig,
}

pub struct App {
    cfg_path: PathBuf,
    shared: Arc<Mutex<Value>>,
    cfg: Value,
    cfg_exists: bool,
    cfg_error: Option<String>,
    tab: Tab,
    appearance: Appearance,
    initial_appearance: Appearance,
    nav_focus: shell::NavFocus,

    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    live: Live,
    polling: bool,
    next_poll: Instant,
    gpu: Option<(Instant, sys::Gpu)>,
    process_job: Option<ProcessAction>,
    process_failed: bool,
    copied: Option<(String, Instant)>,
    log_tail: Vec<String>,
    installed: Option<library::Inventory>,
    engine: engine::Engine,
    library: library::Library,
    download_review: Option<dialog::Prompt<transfer::Review>>,
    removal_review: Option<dialog::Prompt<models::Removal>>,
    transfer: Option<transfer::Transfer>,
    selection_prompt: Option<dialog::Prompt<transition::SelectionPrompt>>,
    active_run: Option<server::DesktopRun>,
    transition: Option<transition::Transition>,

    busy: Option<String>,
    progress: Option<(u64, u64)>,
    job_log: VecDeque<String>,
    last_done_ok: Option<bool>,

    // settings form fields (mirrored from cfg when loading)
    s_port: String,
    s_host: String,
    s_web_port: String,
    s_web_host: String,
    s_web_open: bool,
    s_alias: String,
    s_ctx: String,
    s_kv: String,
    s_ple: String,
    s_engines_dir: String,
    s_engine_dir: String,
    s_models_dir: String,
    s_model_pack: String,
    s_install_version: String,

    // init form fields
    i_engines_dir: String,
    i_models_dir: String,
    i_port: String,
}

impl App {
    fn new(config_override: Option<PathBuf>) -> Self {
        let cfg_path = config_override.unwrap_or_else(config::config_path);
        let cfg_exists = !std::fs::symlink_metadata(&cfg_path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let (cfg, cfg_error) = match if cfg_exists {
            saved::load(&cfg_path)
        } else {
            Ok(config::default_config())
        } {
            Ok(cfg) => (cfg, None),
            Err(e) => (config::default_config(), Some(e)),
        };
        let shared = Arc::new(Mutex::new(cfg.clone()));
        let (tx, rx) = channel();

        // Disk and GPU telemetry must not delay the health observation or the UI.
        {
            let tx = tx.clone();
            let shared = shared.clone();
            std::thread::spawn(move || loop {
                let cfg = shared.lock().map(|g| g.clone()).unwrap_or_default();
                if tx
                    .send(Msg::LogTail(server::tail_file(&config::log_path(), 400)))
                    .is_err()
                {
                    break;
                }
                let _ = tx.send(Msg::Installed(library::scan(&cfg)));
                let _ = tx.send(Msg::Versions(engine::scan(&cfg)));
                std::thread::sleep(Duration::from_secs(2));
            });
        }
        {
            let tx = tx.clone();
            std::thread::spawn(move || loop {
                if tx.send(Msg::Gpu(Instant::now(), sys::gpu_info())).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(3));
            });
        }

        let live = Live::new(&cfg);
        let appearance = Appearance::load();
        let mut app = App {
            cfg_path,
            shared,
            cfg,
            cfg_exists,
            cfg_error,
            tab: Tab::Dashboard,
            appearance,
            initial_appearance: appearance,
            nav_focus: shell::NavFocus::default(),
            tx,
            rx,
            live,
            polling: false,
            next_poll: Instant::now(),
            gpu: None,
            process_job: None,
            process_failed: false,
            copied: None,
            log_tail: Vec::new(),
            installed: None,
            engine: engine::Engine::default(),
            library: library::Library::default(),
            download_review: None,
            removal_review: None,
            transfer: None,
            selection_prompt: None,
            active_run: None,
            transition: None,
            busy: None,
            progress: None,
            job_log: VecDeque::new(),
            last_done_ok: None,
            s_port: String::new(),
            s_host: String::new(),
            s_web_port: String::new(),
            s_web_host: String::new(),
            s_web_open: false,
            s_alias: String::new(),
            s_ctx: String::new(),
            s_kv: String::new(),
            s_ple: String::new(),
            s_engines_dir: String::new(),
            s_engine_dir: String::new(),
            s_models_dir: String::new(),
            s_model_pack: String::new(),
            s_install_version: String::new(),
            i_engines_dir: String::new(),
            i_models_dir: String::new(),
            i_port: "8080".to_string(),
        };
        app.sync_settings();
        app
    }

    fn sync_settings(&mut self) {
        let cfg = self.cfg.clone();
        self.sync_clean_fields(None, &cfg, &[]);
        if self.i_engines_dir.is_empty() {
            self.i_engines_dir = self.s_engines_dir.clone();
        }
        if self.i_models_dir.is_empty() {
            self.i_models_dir = self.s_models_dir.clone();
        }
    }

    fn sync_clean_fields(
        &mut self,
        previous: Option<&Value>,
        cfg: &Value,
        committed: &[(&str, String)],
    ) {
        let old = previous.map(saved::text_fields);
        let inputs = [
            &mut self.s_port,
            &mut self.s_host,
            &mut self.s_web_port,
            &mut self.s_web_host,
            &mut self.s_alias,
            &mut self.s_ctx,
            &mut self.s_kv,
            &mut self.s_ple,
            &mut self.s_engines_dir,
            &mut self.s_engine_dir,
            &mut self.s_models_dir,
            &mut self.s_model_pack,
        ];
        for (index, (input, (key, current))) in
            inputs.into_iter().zip(saved::text_fields(cfg)).enumerate()
        {
            if old.as_ref().is_none_or(|fields| *input == fields[index].1)
                || committed
                    .iter()
                    .any(|(k, draft)| *k == key && input == draft)
            {
                *input = current;
            }
        }
        if previous.is_none_or(|cfg| self.s_web_open == config::web(cfg).2) {
            self.s_web_open = config::web(cfg).2;
        }
    }

    fn settings_edits(&self) -> Result<Vec<(&'static str, Value, String)>, String> {
        let entries = [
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
        ];
        let parsed = self.settings_fields()?;
        let mut edits: Vec<_> = saved::text_fields(&self.cfg)
            .into_iter()
            .zip(entries)
            .filter(|((_, old), draft)| old != *draft)
            .filter_map(|((key, _), draft)| {
                let value = config::get_dotted(&parsed, key)?.clone();
                Some((key, value, draft.clone()))
            })
            .collect();
        if self.s_web_open != config::web(&self.cfg).2 {
            edits.push((
                "web.open",
                json!(self.s_web_open),
                self.s_web_open.to_string(),
            ));
        }
        Ok(edits)
    }

    fn start_job<F>(&mut self, label: &str, job: F)
    where
        F: FnOnce(Sender<Msg>) -> Result<String, String> + Send + 'static,
    {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label.to_string());
        self.progress = None;
        self.job_log.clear();
        self.last_done_ok = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (ok, result) = match job(tx.clone()) {
                Ok(s) => (true, s),
                Err(e) => (false, e),
            };
            let _ = tx.send(Msg::Done { ok, result });
        });
    }

    fn report_error(&mut self, e: String) {
        self.job_log.clear();
        self.job_log.push_back(e);
        self.last_done_ok = Some(false);
    }

    fn run_process(&mut self, action: ProcessAction) {
        if self.busy.is_some() {
            return;
        }
        let view = self.live.view(Instant::now());
        let Some(snapshot) = view.snapshot else {
            self.report_error("Check the server state before changing the process.".into());
            return;
        };
        let target = view.target.clone();
        let owner = snapshot.owner.clone();
        if (action == ProcessAction::Start && !snapshot.can_start)
            || (action != ProcessAction::Start && owner.is_none())
        {
            self.report_error(
                "The target is occupied or ownership could not be verified. No process changed."
                    .into(),
            );
            return;
        }
        let path = self.cfg_path.clone();
        let label = match action {
            ProcessAction::Start => "Launching Basalt",
            ProcessAction::Stop => "Stopping Basalt",
            ProcessAction::Restart => "Restarting Basalt",
        };
        self.live.invalidate();
        if action != ProcessAction::Stop {
            self.transition = None;
        }
        self.process_job = Some(action);
        self.process_failed = false;
        self.copied = None;
        self.start_job(label, move |tx| {
            let run = match action {
                ProcessAction::Start => server::desktop_start(&saved::load(&path)?, &target)?,
                ProcessAction::Restart => server::desktop_restart(
                    &saved::load(&path)?,
                    &owner.ok_or("No verified owner")?,
                )?,
                ProcessAction::Stop => {
                    server::desktop_stop(&owner.ok_or("No verified owner")?)?;
                    return Ok("Basalt stopped".into());
                }
            };
            let _ = tx.send(Msg::Launched(Box::new(run)));
            Ok("Basalt launched; waiting for health".into())
        });
    }

    fn has_prompt(&self) -> bool {
        self.download_review.is_some()
            || self.selection_prompt.is_some()
            || self.removal_review.is_some()
    }

    fn run_action(&mut self, a: Action) {
        if self.has_prompt() {
            return;
        }
        match a {
            Action::Process(action) => self.run_process(action),
            Action::OpenUrl(url) => {
                let view = self.live.view(Instant::now());
                if view.snapshot.and_then(|s| s.web.as_ref()) == Some(&url) {
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = crate::cli::open_browser(&url) {
                            let _ = tx.send(Msg::Log(format!("Could not open the web UI: {e}")));
                        }
                    });
                }
            }
            Action::Upgrade(version) => {
                let cfg_path = self.cfg_path.clone();
                self.start_job("Installing engine", move |tx| {
                    let cfg = saved::load(&cfg_path)?;
                    let lt = tx.clone();
                    let mut log = move |s: &str| {
                        let _ = lt.send(Msg::Log(s.to_string()));
                    };
                    let pt = tx.clone();
                    let mut prog = move |d, t| {
                        let _ = pt.send(Msg::Progress(d, t));
                    };
                    let (info, _) = upgrade::install_desktop_release(
                        &cfg,
                        version.as_deref(),
                        &mut log,
                        &mut prog,
                    )?;
                    let vs = info
                        .version
                        .map(releases::version_str)
                        .unwrap_or_else(|| info.tag.clone());
                    Ok(format!(
                        "Basalt {vs} is installed. No server process changed."
                    ))
                });
            }
            Action::CheckLatest => self.check_latest(),
            Action::UseEngine(path, version, opener) => self.choose_selection(
                DesktopSelection::Engine(path.into()),
                format!("Basalt {version}"),
                opener,
            ),
            Action::FetchRemote => self.fetch_catalog(),
            Action::ReviewDownload { repo, file, opener } => {
                self.review_download(repo, file, opener)
            }
            Action::UsePack(path, opener) => {
                let name = crate::net::file_name(std::path::Path::new(&path));
                self.choose_selection(DesktopSelection::Pack(path.into()), name, opener);
            }
            Action::RemovePack(path, opener) => self.review_removal(path, opener),
            Action::SaveSettings => match self.settings_edits() {
                Ok(edits) => {
                    let path = self.cfg_path.clone();
                    let ports_changed = edits
                        .iter()
                        .any(|(k, _, _)| matches!(*k, "port" | "web.port"));
                    let drafts = edits
                        .iter()
                        .map(|(k, _, text)| (*k, text.clone()))
                        .collect();
                    self.start_job("Saving configuration", move |tx| {
                        saved::edit_drafts(&tx, &path, drafts, |cfg| {
                            for (key, value, _) in edits {
                                config::set_dotted(cfg, key, value);
                            }
                            if ports_changed {
                                let port = config::i(cfg, "port", 8080);
                                if config::web(cfg).0.map(i64::from) == Some(port) {
                                    return Err(format!(
                                        "web port must differ from the API port ({port})"
                                    ));
                                }
                            }
                            Ok(())
                        })?;
                        Ok("Settings saved for next start".into())
                    });
                }
                Err(e) => self.report_error(e),
            },
            Action::CreateConfig => match self.init_fields() {
                Ok(cfg) => {
                    let path = self.cfg_path.clone();
                    self.start_job("Creating configuration", move |tx| {
                        saved::create(&tx, &path, &cfg)?;
                        Ok("Configuration created".into())
                    });
                }
                Err(e) => self.report_error(e),
            },
        }
    }

    fn settings_fields(&self) -> Result<Value, String> {
        let mut cfg = self.cfg.clone();
        let port: u16 = crate::cli::port_number(&self.s_port)?;
        let host = self.s_host.trim();
        if host.is_empty() {
            return Err("host cannot be empty (use 0.0.0.0 for LAN, 127.0.0.1 for local)".into());
        }
        cfg["port"] = json!(port);
        cfg["host"] = json!(host);
        let web_port = if self.s_web_port.trim().is_empty() {
            Value::Null
        } else {
            let p = crate::cli::port_number(&self.s_web_port)?;
            json!(p)
        };
        let web_host = if self.s_web_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            self.s_web_host.trim().to_string()
        };
        config::set_dotted(&mut cfg, "web.port", web_port);
        config::set_dotted(&mut cfg, "web.host", json!(web_host));
        config::set_dotted(&mut cfg, "web.open", json!(self.s_web_open));
        if !self.s_alias.trim().is_empty() {
            cfg["model_alias"] = json!(self.s_alias.trim());
        }
        let ctx: i64 = self
            .s_ctx
            .trim()
            .replace(['_', ' ', ','], "")
            .parse()
            .map_err(|_| format!("not a context length: {:?}", self.s_ctx))?;
        if ctx < 1024 {
            return Err("max-context must be at least 1024".into());
        }
        cfg["engine_args"]["max-context"] = json!(ctx);
        if !self.s_kv.trim().is_empty() {
            cfg["engine_args"]["kv"] = json!(self.s_kv.trim());
        }
        if !self.s_ple.trim().is_empty() {
            cfg["engine_args"]["ple-io"] = json!(self.s_ple.trim());
        }
        let mut set_if = |key: &str, val: &str| {
            if !val.trim().is_empty() {
                cfg[key] = json!(val.trim());
            }
        };
        set_if("engines_dir", &self.s_engines_dir);
        set_if("engine_dir", &self.s_engine_dir);
        set_if("models_dir", &self.s_models_dir);
        set_if("model_pack", &self.s_model_pack);
        Ok(cfg)
    }

    fn init_fields(&self) -> Result<Value, String> {
        let port: u16 = crate::cli::port_number(&self.i_port)?;
        let mut cfg = config::default_config();
        cfg["port"] = json!(port);
        if !self.i_engines_dir.trim().is_empty() {
            cfg["engines_dir"] = json!(self.i_engines_dir.trim());
        }
        if !self.i_models_dir.trim().is_empty() {
            cfg["models_dir"] = json!(self.i_models_dir.trim());
        }
        Ok(cfg)
    }

    fn drain(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Log(s) => self.push_job_log(s),
                Msg::Progress(d, t) => self.progress = Some((d, t)),
                Msg::Done { ok, result } => {
                    self.busy = None;
                    let process = self.process_job.take();
                    self.last_done_ok = if process.is_some() && ok {
                        None
                    } else {
                        Some(ok)
                    };
                    if process.is_some() {
                        if ok && process == Some(ProcessAction::Stop) {
                            self.active_run = None;
                        }
                        self.process_failed = !ok;
                        self.live.invalidate();
                        self.next_poll = Instant::now();
                    }
                    self.push_job_log(result);
                }
                Msg::Status(observed) => {
                    self.polling = false;
                    let now = Instant::now();
                    self.live.accept(*observed, now);
                    if self.live.retarget_if_idle(&self.cfg, now) {
                        self.next_poll = now;
                    }
                }
                Msg::Gpu(at, value) => self.gpu = value.map(|gpu| (at, gpu)),
                Msg::Saved(cfg, drafts) => self.saved(cfg, &drafts),
                Msg::Launched(run) => self.active_run = Some(*run),
                Msg::Attempt(attempt) => self.receive_attempt(*attempt),
                Msg::LogTail(lines) => self.log_tail = lines,
                Msg::Versions(rows) => self.engine.inventory = Some(rows),
                Msg::Installed(packs) => self.installed = Some(packs),
                Msg::Latest(revision, res) => self.engine.receive_latest(revision, res),
                Msg::RunningVersion(owner, res) => self.engine.receive_running(*owner, res),
                Msg::Remote(request, res) => self.library.receive(request, res),
                Msg::DownloadReview(result) => {
                    self.busy = None;
                    match result {
                        Ok(prompt) => self.download_review = Some(prompt),
                        Err(e) => self.report_error(e),
                    }
                }
                Msg::RemovalReview(result) => {
                    self.busy = None;
                    match result {
                        Ok(prompt) => self.removal_review = Some(prompt),
                        Err(e) => self.report_error(e),
                    }
                }
                Msg::Transfer(event) => {
                    if let Some(transfer) = &mut self.transfer {
                        transfer.receive(event);
                        if !transfer.running() {
                            self.busy = None;
                        }
                    }
                }
            }
        }
    }

    fn saved(&mut self, cfg: Value, drafts: &[(&str, String)]) {
        if self.cfg.get("github_repo") != cfg.get("github_repo") {
            self.engine.reset_latest();
        }
        if self.cfg.get("hf_author") != cfg.get("hf_author") {
            self.library.reset();
        }
        let previous = self.cfg.clone();
        self.sync_clean_fields(Some(&previous), &cfg, drafts);
        self.cfg = cfg;
        if let Ok(mut shared) = self.shared.lock() {
            *shared = self.cfg.clone();
        }
        if !self.cfg_exists {
            self.cfg_exists = true;
            self.live = Live::new(&self.cfg);
            self.sync_settings();
        } else {
            self.live.retarget_if_idle(&self.cfg, Instant::now());
        }
        self.next_poll = Instant::now();
    }

    fn poll_health(&mut self, ctx: &egui::Context) {
        let sampled = Instant::now();
        if !self.cfg_exists
            || self.cfg_error.is_some()
            || self.process_job.is_some()
            || self.polling
            || sampled < self.next_poll
        {
            return;
        }
        self.polling = true;
        self.next_poll = sampled + Duration::from_millis(1500);
        let watch = self.live.watch();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let (target, snapshot) =
                server::desktop_observe(&config::state_path(), &watch.selected);
            let _ = tx.send(Msg::Status(Box::new(Observation {
                watch,
                target,
                sampled,
                snapshot,
            })));
            ctx.request_repaint();
        });
    }

    fn push_job_log(&mut self, s: String) {
        if self.job_log.len() > 200 {
            self.job_log.pop_front();
        }
        self.job_log.push_back(s);
    }

    // ------------------------------------------------------------ drawing

    fn draw_bottom(&mut self, ctx: &egui::Context) {
        if self.transfer.is_none()
            && self.transition.is_none()
            && (self.process_job.is_some() || (self.busy.is_none() && self.last_done_ok.is_none()))
        {
            return;
        }
        egui::TopBottomPanel::bottom("jobs").show(ctx, |ui| {
            self.draw_transition(ui);
            if let Some(job) = &self.transfer {
                job.draw(ui);
                if job.running() || self.process_job.is_some() {
                    return;
                }
            }
            if matches!(
                self.transition,
                Some(transition::Transition::Working(_) | transition::Transition::Waiting { .. })
            ) {
                return;
            }
            if let Some(b) = &self.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(egui::RichText::new(b).strong());
                    if let Some((d, t)) = self.progress {
                        let frac = if t > 0 {
                            (d as f32 / t as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let text = if t > 0 {
                            format!("{:.0}%  ({} / {})", frac * 100.0, gib(d), gib(t))
                        } else {
                            format!("{} downloaded", gib(d))
                        };
                        ui.add(egui::ProgressBar::new(frac).desired_width(260.0).text(text));
                    }
                });
            } else if let Some(ok) = self.last_done_ok {
                let (msg, col) = match (ok, self.job_log.back()) {
                    (true, Some(m)) => (m.clone(), shell::Palette::of(ui).ready),
                    (false, Some(m)) => (m.clone(), shell::Palette::of(ui).danger),
                    _ => (String::new(), egui::Color32::GRAY),
                };
                if !msg.is_empty() {
                    ui.label(egui::RichText::new(msg).color(col));
                }
            }
            if self.busy.is_some() {
                egui::ScrollArea::vertical()
                    .max_height(70.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for l in self.job_log.iter().rev().take(4).rev() {
                            ui.label(egui::RichText::new(l).monospace().weak().small());
                        }
                    });
            }
        });
    }

    fn draw_central(&mut self, ctx: &egui::Context) {
        let mut actions: Vec<Action> = Vec::new();
        let margin = if shell::is_narrow(ctx) { 24 } else { 32 };
        let frame =
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::same(margin));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if let Some(e) = &self.cfg_error {
                ui.heading("Could not open the LLMEM configuration");
                ui.label(e);
                return;
            }
            if !self.cfg_exists {
                self.draw_init(ui, &mut actions);
                return;
            }
            match self.tab {
                Tab::Dashboard => self.draw_dashboard(ui, &mut actions),
                Tab::Engine => self.draw_engine(ui, &mut actions),
                Tab::Models => self.draw_models(ui, &mut actions),
                Tab::Settings => self.draw_settings(ui, &mut actions),
                Tab::Logs => self.draw_logs(ui),
            }
        });
        for a in actions {
            self.run_action(a);
        }
    }

    fn draw_init(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.heading("Set up LLMEM");
        ui.label("Pick where engines and model packs live, then create the config. Everything can be changed later.");
        ui.add_space(12.0);
        let path_width = (ui.available_width() - 150.0).clamp(120.0, 420.0);
        egui::Grid::new("init_grid")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Engines directory");
                ui.add(
                    egui::TextEdit::singleline(&mut self.i_engines_dir)
                        .desired_width(path_width)
                        .hint_text(r"e.g. D:\basalt"),
                );
                ui.end_row();
                ui.label("Models directory");
                ui.add(
                    egui::TextEdit::singleline(&mut self.i_models_dir)
                        .desired_width(path_width)
                        .hint_text(r"e.g. D:\basalt\models"),
                );
                ui.end_row();
                ui.label("API port");
                ui.add(egui::TextEdit::singleline(&mut self.i_port).desired_width(100.0));
                ui.end_row();
            });
        ui.add_space(10.0);
        if ui
            .add_enabled(self.busy.is_none(), egui::Button::new("Create config"))
            .clicked()
        {
            actions.push(Action::CreateConfig);
        }
    }

    fn draw_settings(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let busy = self.busy.is_some();
        ui.heading("Settings");
        ui.label(egui::RichText::new(format!("saved to {}", self.cfg_path.display())).weak());
        self.draw_appearance(ui);
        ui.add_space(8.0);
        let field_width = (ui.available_width() - 182.0).clamp(120.0, 460.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("settings")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        section(ui, "Server");
                        ui.label("API port");
                        ui.horizontal_wrapped(|ui| {
                            ui.set_max_width(field_width);
                            let port = ui.add(
                                egui::TextEdit::singleline(&mut self.s_port)
                                    .id(egui::Id::new("settings-api-port"))
                                    .desired_width(80.0),
                            );
                            shell::Palette::of(ui).focus_ring(ui, &port);
                            ui.label(egui::RichText::new("listen address").weak());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_host)
                                    .desired_width(140.0)
                                    .hint_text("0.0.0.0 or 127.0.0.1"),
                            );
                        });
                        ui.end_row();

                        ui.label("Web UI port");
                        ui.horizontal_wrapped(|ui| {
                            ui.set_max_width(field_width);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_web_port)
                                    .desired_width(80.0)
                                    .hint_text("same as api"),
                            );
                            ui.label(egui::RichText::new("address").weak());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_web_host)
                                    .desired_width(140.0)
                                    .hint_text("127.0.0.1"),
                            );
                            ui.checkbox(&mut self.s_web_open, "open browser when ready");
                        });
                        ui.end_row();

                        section(ui, "Model / engine");
                        ui.label("Model alias");
                        ui.add(egui::TextEdit::singleline(&mut self.s_alias).desired_width(140.0));
                        ui.end_row();
                        ui.label("Max context");
                        ui.horizontal_wrapped(|ui| {
                            ui.set_max_width(field_width);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_ctx)
                                    .desired_width(100.0)
                                    .hint_text("262144"),
                            );
                            ui.label(egui::RichText::new("KV").weak());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_kv)
                                    .desired_width(60.0)
                                    .hint_text("int8"),
                            );
                            ui.label(egui::RichText::new("ple-io").weak());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_ple)
                                    .desired_width(60.0)
                                    .hint_text("ram"),
                            );
                        });
                        ui.end_row();

                        section(ui, "Directories");
                        ui.label("Engines directory");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_engines_dir)
                                .desired_width(field_width),
                        );
                        ui.end_row();
                        ui.label("Engine directory");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_engine_dir)
                                .desired_width(field_width),
                        );
                        ui.end_row();
                        ui.label("Models directory");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_models_dir)
                                .desired_width(field_width),
                        );
                        ui.end_row();
                        ui.label("Model pack");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_model_pack)
                                .desired_width(field_width),
                        );
                        ui.end_row();
                    });
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Save for next start"))
                        .clicked()
                    {
                        actions.push(Action::SaveSettings);
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Reload from config"))
                        .clicked()
                    {
                        self.sync_settings();
                    }
                });
            });
    }

    fn draw_logs(&mut self, ui: &mut egui::Ui) {
        ui.heading("Server log");
        ui.label(
            egui::RichText::new(format!(
                "{}  (refreshes every 2s)",
                config::log_path().display()
            ))
            .weak(),
        );
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.log_tail.is_empty() {
                    ui.label(egui::RichText::new("(empty)").weak());
                }
                for l in &self.log_tail {
                    ui.monospace(egui::RichText::new(l).small());
                }
            });
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.end_row();
    ui.label(
        egui::RichText::new(title)
            .strong()
            .color(shell::Palette::of(ui).action),
    );
    ui.label("");
    ui.end_row();
}

/// Canonical path without the Windows verbatim prefix (\\?\), for display and config values.
fn show_path(p: &std::path::Path) -> String {
    let real = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = real.to_string_lossy().to_string();
    let stripped = s.strip_prefix("\\\\?\\").unwrap_or(&s).to_string();
    if cfg!(windows) {
        stripped.replace('/', "\\")
    } else {
        stripped
    }
}

fn gib(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain();
        self.settle_transition(Instant::now());
        self.poll_health(ctx);
        self.poll_running_version();
        self.draw_navigation(ctx);
        self.draw_bottom(ctx);
        self.draw_central(ctx);
        self.draw_download_review(ctx);
        self.draw_selection_prompt(ctx);
        self.draw_removal(ctx);
        ctx.request_repaint_after(Duration::from_millis(150));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.appearance != self.initial_appearance {
            self.appearance.save();
        }
    }
}

/// Run the desktop app. Blocks until the window is closed. Returns a process exit code.
pub fn run(config_override: Option<PathBuf>) -> Result<i32, String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1020.0, 700.0])
            .with_min_inner_size([480.0, 420.0])
            .with_title("LLMEM"),
        ..Default::default()
    };
    let app = App::new(config_override);
    match eframe::run_native(
        "LLMEM",
        options,
        Box::new(move |cc| {
            shell::install(&cc.egui_ctx);
            app.appearance.apply(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    ) {
        Ok(()) => Ok(0),
        Err(e) => Err(format!("could not open the window: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_labels(app: &mut App) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 560.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.draw_models(ui, &mut Vec::new()));
            },
        )
        .shapes
        .into_iter()
        .filter_map(|shape| match shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn engine_leads_with_running_and_selected_versions_not_install() {
        let mut app = App::new(Some(std::env::temp_dir().join("engine-view-missing.json")));
        let now = Instant::now();
        app.live.accept(ready_reply(&app.live, now), now);
        let ctx = egui::Context::default();
        shell::install(&ctx);
        let labels: Vec<_> = ctx
            .run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.draw_engine(ui, &mut Vec::new()));
            })
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        let running = labels
            .iter()
            .position(|s| s == "Running")
            .expect("show the running version first");
        let selected = labels
            .iter()
            .position(|s| s == "Selected for next start")
            .unwrap();
        let installed = labels
            .iter()
            .position(|s| s == "Installed versions")
            .unwrap();
        assert!(running < selected && selected < installed);
        assert_eq!(labels[running + 1], "Unknown · External");
    }

    #[test]
    fn models_open_on_installed_without_catalog_controls() {
        let mut app = App::new(Some(std::env::temp_dir().join("models-view-missing.json")));
        let labels = model_labels(&mut app);
        assert!(
            labels.iter().any(|s| s == "Discover"),
            "Discover is a separate tab: {labels:?}"
        );
        assert!(labels.iter().any(|s| s == "No model packs installed."));
        assert!(!labels.iter().any(|s| s.contains("Fetch catalog")));
    }

    #[test]
    fn gib_formats() {
        assert_eq!(gib(1024 * 1024 * 1024), "1.00 GiB");
        assert_eq!(gib(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn app_boots_with_defaults_and_syncs_settings() {
        let tmp = std::env::temp_dir().join(format!("basman-gui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let app = App::new(Some(tmp.join("config.json")));
        assert!(!app.cfg_exists);
        assert_eq!(app.s_port, "8080");
        assert_eq!(app.s_ctx, "262144");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dashboard_does_not_call_a_loaded_external_model_loading() {
        let cfg = json!({"host":"127.0.0.1", "port":8123,"model_pack":"alpha-pack.basalt"});
        let saved = json!({"host":"127.0.0.1", "port":8124,"model_pack":"beta.basalt"});
        let mut live = Live::new(&cfg);
        let now = Instant::now();
        let ready = ready_reply(&live, now);
        live.accept(ready, now);
        assert!(!live.retarget_if_idle(&saved, now));
        let view = live.view(now);
        assert_eq!(view.badge(), "Ready · External");
        assert_eq!(view.model(), "alpha");
        assert_eq!(view.apis()[0].1, "http://127.0.0.1:8123/v1");
        assert_eq!(view.pending_pack(&saved).as_deref(), Some("beta.basalt"));
        assert_ne!(view.target.api, DesktopTarget::from_config(&saved).api);
    }

    fn ready_reply(live: &Live, sampled: Instant) -> Observation {
        Observation {
            watch: live.watch(),
            target: live.watch().selected,
            sampled,
            snapshot: server::DesktopSnapshot {
                phase: Phase::Ready,
                health: server::DesktopHealth::parse(&json!({"loaded":true,"model":"alpha"})),
                apis: vec![(
                    "127.0.0.1:8123".parse().unwrap(),
                    "http://127.0.0.1:8123/v1".into(),
                )],
                ..Default::default()
            },
        }
    }

    #[test]
    fn failed_expired_and_late_polls_cannot_restore_copy() {
        let mut live = Live::new(&json!({"host":"127.0.0.1","port":8123}));
        let t = Instant::now();
        assert_eq!(live.view(t).badge(), "Checking");
        live.accept(ready_reply(&live, t), t);
        let later = t + Duration::from_secs(1);
        let mut failure = ready_reply(&live, later);
        failure.snapshot = server::DesktopSnapshot {
            phase: Phase::Unavailable,
            ..Default::default()
        };
        live.accept(failure, later);
        live.accept(ready_reply(&live, t), later);
        assert_eq!(live.view(later).badge(), "Unavailable");
        assert!(live.view(later).apis().is_empty());
        let obsolete = ready_reply(&live, later + Duration::from_millis(1));
        live.invalidate();
        live.accept(obsolete, later + Duration::from_millis(2));
        assert!(live.view(later).apis().is_empty());
        live.accept(ready_reply(&live, later), later);
        let expired = live.view(later + live::MAX_AGE);
        assert_eq!(expired.badge(), "Unavailable");
        assert!(expired.apis().is_empty());
    }

    #[test]
    fn saved_endpoint_does_not_replace_the_observed_endpoint_if_ownership_is_lost() {
        let saved = json!({"host":"127.0.0.1","port":8124,"model_pack":"beta.basalt"});
        let mut live = Live::new(&saved);
        let t = Instant::now();
        let mut reply = ready_reply(&live, t);
        let original_watch = reply.watch.clone();
        reply.target.api.port = 8123; // The successful poll followed the retained launch record.
        live.accept(reply, t);
        assert_eq!(live.watch().selected.api.port, 8123);
        assert_eq!(live.view(t).model(), "alpha");
        assert_eq!(live.view(t).apis()[0].1, "http://127.0.0.1:8123/v1");
        assert!(!live.retarget_if_idle(&saved, t));

        let later = t + Duration::from_secs(1);
        let mut lost = ready_reply(&live, later);
        lost.snapshot = server::DesktopSnapshot {
            phase: Phase::Unavailable,
            ..Default::default()
        };
        live.accept(lost, later);
        let mut late = ready_reply(&live, later);
        late.target = original_watch.selected.clone();
        late.watch = original_watch;
        live.accept(late, later);
        assert_eq!(live.view(later).badge(), "Unavailable");
        assert_eq!(live.view(later).target.api.port, 8123);
        assert!(live.view(later).apis().is_empty());
        assert!(!live.retarget_if_idle(&saved, later));
    }

    #[test]
    fn a_confirmed_exited_launch_does_not_keep_the_dashboard_in_a_poll_redirect_loop() {
        let cfg = json!({"host":"127.0.0.1","port":8123});
        let saved = json!({"host":"127.0.0.1","port":8124});
        let mut live = Live::new(&cfg);
        let now = Instant::now();
        let mut exited = ready_reply(&live, now);
        exited.snapshot = server::DesktopSnapshot {
            phase: Phase::Failed,
            can_start: true,
            ..Default::default()
        };
        live.accept(exited, now);
        assert!(!live.retarget_if_idle(&saved, now));
        assert_eq!(live.view(now).badge(), "Failed");
        assert_eq!(live.watch().selected.api.port, 8123);
        assert!(live.view(now).snapshot.unwrap().can_start);
    }

    #[test]
    fn desktop_appearance_follows_system_and_keeps_text_and_focus_legible() {
        fn luma(c: egui::Color32) -> f64 {
            let channel = |v: u8| {
                let s = f64::from(v) / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
        }
        let contrast = |a, b| {
            let (a, b) = (luma(a), luma(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        let ctx = egui::Context::default();
        shell::install(&ctx);
        shell::Appearance::System.apply(&ctx);
        for system in [egui::Theme::Light, egui::Theme::Dark] {
            let _ = ctx.run(
                egui::RawInput {
                    system_theme: Some(system),
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(ctx.theme(), system);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let p = shell::Palette::of(ui);
                        let rail = ui.visuals().window_fill;
                        let selected = ui.visuals().selection.bg_fill;
                        for background in [p.ground, p.panel, rail, p.field, selected] {
                            assert!(contrast(p.text, background) >= 4.5);
                            assert!(contrast(p.muted, background) >= 4.5);
                            assert!(contrast(p.focus, background) >= 3.0);
                        }
                        assert!(contrast(p.on_action, p.action) >= 4.5);
                        for state in [p.ready, p.warning, p.danger] {
                            assert!(contrast(state, p.panel) >= 4.5);
                        }
                    });
                },
            );
        }
    }

    #[test]
    fn missing_health_name_progress_and_gpu_stay_unknown() {
        let mut live = Live::new(&json!({"model_pack":"beta.basalt"}));
        let t = Instant::now();
        let mut reply = ready_reply(&live, t);
        reply.snapshot.health = server::DesktopHealth::parse(&json!({"loaded":true}));
        live.accept(reply, t);
        assert_eq!(live.view(t).model(), "Unknown model");
        let t = t + Duration::from_secs(1);
        let mut loading = ready_reply(&live, t);
        loading.snapshot.phase = Phase::Loading;
        loading.snapshot.health =
            server::DesktopHealth::parse(&json!({"loaded":false,"loading":true}));
        live.accept(loading, t);
        let view = live.view(t + Duration::from_secs(3));
        assert_eq!(view.badge(), "Loading");
        assert_eq!(view.elapsed, Some(Duration::from_secs(3)));
        let health = view.snapshot.unwrap().health.as_ref().unwrap();
        assert_eq!(
            (
                health.model.as_deref(),
                health.stage.as_deref(),
                health.percent
            ),
            (None, None, None)
        );
        assert!(view.apis().is_empty());
        assert_eq!(dashboard::gpu_readings(None), ["Unknown"; 4]);
    }

    #[test]
    fn desktop_actions_defer_selections_and_refuse_direct_external_controls() {
        let root = std::env::temp_dir().join(format!("desktop-defer-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("config.json");
        let cfg = json!({"host":"127.0.0.1","port":8123,"model_pack":"alpha-pack.basalt","models_dir":root});
        config::save_config(&cfg, Some(&path)).unwrap();
        let beta = root.join("beta.basalt");
        std::fs::write(&beta, [1]).unwrap();
        let mut app = App::new(Some(path.clone()));
        let now = Instant::now();
        app.live.accept(ready_reply(&app.live, now), now);
        for action in [
            ProcessAction::Start,
            ProcessAction::Stop,
            ProcessAction::Restart,
        ] {
            app.run_action(Action::Process(action));
            assert!(app.busy.is_none() && app.process_job.is_none());
            assert_eq!(app.last_done_ok, Some(false));
        }
        app.run_action(Action::RemovePack(
            beta.to_string_lossy().into_owned(),
            egui::Id::new("test-remove"),
        ));
        assert!(app.busy.is_none() && beta.is_file());
        let done = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while app.busy.is_some() && Instant::now() < deadline {
                app.drain();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(app.busy.is_none() && app.process_job.is_none());
            assert_eq!(app.last_done_ok, Some(true));
        };
        app.s_port = "8124".into();
        let opener = egui::Id::new("test-selection");
        app.run_action(Action::UsePack(beta.to_string_lossy().into_owned(), opener));
        assert!(app.selection_prompt.take().is_some());
        app.defer(DesktopSelection::Pack(beta));
        done(&mut app);
        assert_eq!(app.s_port, "8124");
        assert_eq!(app.s_model_pack, "beta.basalt");
        let engine = root.join("next-engine");
        let binary = sys::engine_binary(&engine);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"synthetic placeholder").unwrap();
        app.run_action(Action::UseEngine(
            engine.to_string_lossy().into_owned(),
            "v0.2.0".into(),
            opener,
        ));
        assert!(app.selection_prompt.take().is_some());
        app.defer(DesktopSelection::Engine(engine));
        done(&mut app);
        app.run_action(Action::SaveSettings);
        done(&mut app);
        let saved = config::load_config(Some(&path), true).unwrap();
        assert_eq!(saved["port"], 8124);
        assert_eq!(saved["model_pack"], "beta.basalt");
        assert_eq!(
            app.live.view(Instant::now()).apis()[0].1,
            "http://127.0.0.1:8123/v1"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn idle_use_does_not_start_and_settings_save_checks_current_ports() {
        let root = std::env::temp_dir().join("m4-idle");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("explicit.json");
        let cfg = json!({"host":"127.0.0.1", "port":8123,"models_dir":root});
        config::save_config(&cfg, Some(&path)).unwrap();
        let beta = root.join("beta.basalt");
        std::fs::write(&beta, b"b").unwrap();
        let mut app = App::new(Some(path.clone()));
        let now = Instant::now();
        let mut reply = ready_reply(&app.live, now);
        reply.snapshot = server::DesktopSnapshot {
            phase: Phase::Stopped,
            can_start: true,
            ..Default::default()
        };
        app.live.accept(reply, now);
        let finish = |app: &mut App| {
            let until = Instant::now() + Duration::from_secs(2);
            while app.busy.is_some() && Instant::now() < until {
                app.drain();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(app.busy.is_none() && app.process_job.is_none() && app.active_run.is_none());
        };
        app.s_ctx = "8 192".into(); // An unrelated draft, never part of selection.
        app.run_action(Action::UsePack(
            beta.to_string_lossy().into_owned(),
            egui::Id::new("beta"),
        ));
        finish(&mut app);
        assert!(app.selection_prompt.is_none());
        assert_eq!(app.s_model_pack, "beta.basalt");
        assert_eq!(app.s_ctx, "8 192");

        let mut current = app.cfg.clone();
        current["port"] = json!(8124);
        current["retained"] = json!({"future": true});
        config::save_config(&current, Some(&path)).unwrap();
        app.s_web_port = "8124".into();
        app.run_action(Action::SaveSettings);
        finish(&mut app);
        assert_eq!(
            app.last_done_ok,
            Some(false),
            "the effect must reject a new bind collision"
        );
        assert_eq!(saved::load(&path).unwrap(), current);

        app.s_web_port = "8125".into();
        app.run_action(Action::SaveSettings);
        finish(&mut app);
        assert_eq!(app.last_done_ok, Some(true));
        assert_eq!(app.s_port, "8124", "a clean field tracks the saved edit");
        assert_eq!(app.s_ctx, "8192", "a committed draft becomes clean");
        let saved = saved::load(&path).unwrap();
        assert_eq!(saved["model_pack"], "beta.basalt");
        assert_eq!(saved["web"]["port"], 8125);
        assert_eq!(saved["retained"], current["retained"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn desktop_confirmation_can_measure_its_first_frame_before_taking_focus() {
        let ctx = egui::Context::default();
        shell::install(&ctx);
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                assert_eq!(
                    dialog::confirm(
                        ctx,
                        "Remove this file?",
                        |_| {},
                        &[("Cancel", true, false), ("Remove file", true, true),]
                    ),
                    None,
                    "opening a confirmation must neither panic nor choose an action",
                );
            });
        }
    }

    #[test]
    fn model_use_while_live_requires_a_choice_before_saving() {
        let root = std::env::temp_dir().join("m4-consent");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("explicit.json");
        let beta = root.join("beta.basalt");
        std::fs::write(&beta, b"b").unwrap();
        config::save_config(
            &json!({"models_dir":root,"model_pack":"alpha.basalt"}),
            Some(&path),
        )
        .unwrap();
        let mut app = App::new(Some(path.clone()));
        let now = Instant::now();
        app.live.accept(ready_reply(&app.live, now), now);
        app.run_action(Action::UsePack(
            beta.to_string_lossy().into_owned(),
            egui::Id::new("test-model-use"),
        ));
        assert!(
            app.busy.is_none(),
            "opening a live selection must not start a save worker"
        );
        assert_eq!(
            config::load_config(Some(&path), true).unwrap()["model_pack"],
            "alpha.basalt"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn desktop_save_does_not_overwrite_a_non_object_config() {
        let path = std::env::temp_dir().join("m4-malformed.json");
        std::fs::write(&path, "[]").unwrap();
        let (tx, _) = channel();
        assert!(
            saved::edit(&tx, &path, |cfg| {
                cfg["model_pack"] = json!("beta.basalt");
                Ok(())
            })
            .is_err(),
            "a non-object is malformed, not default settings"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[]");
        let malformed = r#"{"models_dir":["not a path"],"model_pack":"alpha.basalt"}"#;
        std::fs::write(&path, malformed).unwrap();
        assert!(
            saved::edit(&tx, &path, |_| Ok(())).is_err(),
            "invalid field types are not default settings"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);
        std::fs::remove_file(path).unwrap();
    }
}
