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
mod logs;
mod paths;
mod removal;
#[cfg(test)]
mod review_regressions;
mod saved;
mod settings;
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
    Reloaded(Option<Value>, saved::SavedDrafts),
    PathCheck(paths::Check),
    Directory(u64, paths::Listing),
    ApplyReview(Box<Result<dialog::Prompt<settings::Confirm>, String>>),
    LogTail(Vec<String>),
    Versions(u64, engine::Inventory),
    Installed(u64, library::Inventory),
    Latest(u64, String, Result<String, String>),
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
    Upgrade {
        repo: String,
        tag: String,
    },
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
    Browse(paths::Field, egui::Id),
    Reload(egui::Id),
    ApplySettings(egui::Id),
}

pub struct App {
    cfg_path: PathBuf,
    shared: Arc<Mutex<(Value, u64)>>,
    cfg: Value,
    saved_options_hash: [u8; 32],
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
    logs: logs::Logs,
    form: settings::Form,
    installed: Option<library::Inventory>,
    inventory_revision: u64,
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
        let (cfg, cfg_exists, cfg_error) = match saved::open(&cfg_path) {
            Ok(Some(cfg)) => (cfg, true, None),
            Ok(None) => (config::default_config(), false, None),
            Err(e) => (config::default_config(), false, Some(e)),
        };
        let shared = Arc::new(Mutex::new((cfg.clone(), 0)));
        let (tx, rx) = channel();

        // Disk and GPU telemetry must not delay the health observation or the UI.
        {
            let tx = tx.clone();
            let shared = shared.clone();
            std::thread::spawn(move || loop {
                let (cfg, revision) = shared.lock().map(|g| g.clone()).unwrap_or_default();
                if tx
                    .send(Msg::LogTail(server::tail_file(&config::log_path(), 400)))
                    .is_err()
                {
                    break;
                }
                let _ = tx.send(Msg::Installed(revision, library::scan(&cfg)));
                let _ = tx.send(Msg::Versions(revision, engine::scan(&cfg)));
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
        let setup_port = cfg["port"].to_string();
        let mut logs = logs::Logs::default();
        if let Some(e) = &cfg_error {
            logs.diagnostic(e.clone());
        }
        let mut app = App {
            cfg_path,
            shared,
            saved_options_hash: server::desktop_options_hash(&cfg),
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
            logs,
            form: settings::Form::default(),
            installed: None,
            inventory_revision: 0,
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
            i_engines_dir: config::state_dir()
                .join("engines")
                .to_string_lossy()
                .into_owned(),
            i_models_dir: config::state_dir()
                .join("models")
                .to_string_lossy()
                .into_owned(),
            i_port: setup_port,
        };
        app.sync_clean_fields(None, &app.cfg.clone(), &[]);
        app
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
            if committed.iter().find(|(k, _)| *k == key).map_or_else(
                || old.as_ref().is_none_or(|fields| *input == fields[index].1),
                |(_, submitted)| input == submitted,
            ) {
                *input = current;
            }
        }
        if committed
            .iter()
            .find(|(k, _)| *k == "web.open")
            .map_or_else(
                || previous.is_none_or(|cfg| self.s_web_open == config::web(cfg).2),
                |(_, submitted)| *submitted == self.s_web_open.to_string(),
            )
        {
            self.s_web_open = config::web(cfg).2;
        }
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
        self.logs.diagnostic(e.clone());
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
        let remembered = self.active_run.clone();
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
                ProcessAction::Restart => {
                    server::desktop_restart(&owner.ok_or("No verified owner")?, remembered, || {
                        saved::load(&path)
                    })?
                }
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
            || self.form.confirm.is_some()
            || self.form.picker.is_some()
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
            Action::Upgrade { repo, tag } => {
                let cfg_path = self.cfg_path.clone();
                self.start_job("Installing engine", move |tx| {
                    let cfg = engine::reviewed_release_config(&cfg_path, &repo)?;
                    let lt = tx.clone();
                    let mut log = move |s: &str| {
                        let _ = lt.send(Msg::Log(s.to_string()));
                    };
                    let pt = tx.clone();
                    let mut prog = move |d, t| {
                        let _ = pt.send(Msg::Progress(d, t));
                    };
                    let (info, _) =
                        upgrade::install_desktop_release(&cfg, Some(&tag), &mut log, &mut prog)?;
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
            Action::SaveSettings => self.save_settings(),
            Action::CreateConfig => self.create_config(),
            Action::Browse(field, opener) => self.browse(field, opener),
            Action::Reload(opener) => self.request_reload(opener),
            Action::ApplySettings(opener) => self.review_apply(opener),
        }
    }

    fn drain(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Log(s) => self.push_job_log(s),
                Msg::Progress(d, t) => self.progress = Some((d, t)),
                Msg::Done { ok, result } => {
                    self.busy = None;
                    let form = std::mem::take(&mut self.form.job);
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
                    if !ok {
                        self.logs.diagnostic(result.clone());
                    }
                    if form {
                        self.form.notice = Some((ok, result));
                        self.form.paths = None;
                    } else {
                        self.push_job_log(result);
                    }
                }
                Msg::Status(observed) => {
                    self.polling = false;
                    let now = Instant::now();
                    if !self.live.accept(*observed, now) {
                        continue;
                    }
                    if let Some(s) = self.live.view(now).snapshot {
                        if let Some(error) = s.reason.as_ref().filter(|_| s.phase == Phase::Failed)
                        {
                            self.logs.diagnostic(error.clone());
                        } else if s.watch_exited {
                            self.logs
                                .diagnostic("The watched Basalt launch exited.".into());
                        }
                        if s.watch_exited {
                            // An attempted switch may still need to offer Restore. Settle
                            // its failure before invalidating the old endpoint observation.
                            self.settle_transition(now);
                            self.active_run = None;
                        }
                    }
                    if self.live.retarget_if_idle(&self.cfg, now) {
                        self.next_poll = now;
                    }
                }
                Msg::Gpu(at, value) => self.gpu = value.map(|gpu| (at, gpu)),
                Msg::Saved(cfg, drafts) => self.saved(cfg, &drafts),
                Msg::Reloaded(cfg, drafts) => {
                    self.cfg_error = None;
                    if let Some(cfg) = cfg {
                        self.saved(cfg, &drafts);
                    }
                }
                Msg::PathCheck(check) => {
                    self.form.checking_paths = false;
                    self.form.paths = Some((Instant::now(), check));
                }
                Msg::Directory(request, listing) => {
                    if let Some(picker) = &mut self.form.picker {
                        picker.receive(request, listing);
                    }
                }
                Msg::ApplyReview(result) => {
                    self.busy = None;
                    self.form.job = false;
                    match *result {
                        Ok(prompt) => self.form.confirm = Some(prompt),
                        Err(e) => {
                            self.logs.diagnostic(e.clone());
                            self.form.notice = Some((false, e));
                        }
                    }
                }
                Msg::Launched(run) => self.remember_launch(*run),
                Msg::Attempt(attempt) => self.receive_attempt(*attempt),
                Msg::LogTail(lines) => self.logs.receive(lines),
                Msg::Versions(revision, rows) => {
                    if revision == self.inventory_revision {
                        self.engine.inventory = Some(rows);
                    }
                }
                Msg::Installed(revision, packs) => {
                    if revision == self.inventory_revision {
                        self.installed = Some(packs);
                    }
                }
                Msg::Latest(revision, repo, res) => {
                    if repo == engine::release_repo(&self.cfg) {
                        self.engine.receive_latest(revision, repo, res);
                    }
                }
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
                            if let Some(error) = transfer.failure() {
                                self.logs.diagnostic(error.into());
                            }
                        }
                    }
                }
            }
        }
    }

    fn remember_launch(&mut self, run: server::DesktopRun) {
        self.live.follow_launch(&run);
        self.active_run = Some(run);
    }

    fn saved(&mut self, cfg: Value, drafts: &[(&str, String)]) {
        if engine::release_repo(&self.cfg) != engine::release_repo(&cfg) {
            self.engine.reset_latest();
        }
        if self.cfg.get("hf_author") != cfg.get("hf_author") {
            self.library.reset();
        }
        let packs_changed = library::source(&self.cfg) != library::source(&cfg);
        let engines_changed = engine::source(&self.cfg) != engine::source(&cfg);
        if packs_changed || engines_changed {
            self.inventory_revision += 1;
        }
        if packs_changed {
            self.installed = None;
        }
        if engines_changed {
            self.engine.inventory = None;
        }
        let previous = self.cfg_exists.then(|| self.cfg.clone());
        self.sync_clean_fields(previous.as_ref(), &cfg, drafts);
        self.saved_options_hash = server::desktop_options_hash(&cfg);
        self.cfg = cfg;
        if let Ok(mut shared) = self.shared.lock() {
            *shared = (self.cfg.clone(), self.inventory_revision);
        }
        if !self.cfg_exists {
            self.cfg_exists = true;
            self.live = Live::new(&self.cfg);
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
            let (target, snapshot) = server::desktop_observe(
                &config::state_path(),
                &watch.selected,
                watch.launch.as_ref(),
            );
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
            && (self.form.job
                || self.process_job.is_some()
                || (self.busy.is_none() && self.job_log.is_empty()))
        {
            return;
        }
        egui::TopBottomPanel::bottom("jobs").show(ctx, |ui| {
            self.draw_transition(ui);
            if let Some(job) = &self.transfer {
                job.draw(ui);
                if job.failure().is_some() && self.tab != Tab::Logs {
                    settings::logs_link(ui, &mut self.tab);
                }
                if job.running() || self.process_job.is_some() {
                    return;
                }
            }
            if matches!(
                self.transition,
                Some(transition::Transition::Working(_) | transition::Transition::Waiting { .. })
            ) || self.form.job
            {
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
                    shell::one_line(ui, egui::RichText::new(&msg).color(col), &msg);
                    if !ok {
                        settings::logs_link(ui, &mut self.tab);
                    }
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
        dialog::restore_focus(ctx);
        self.check_paths();
        let mut actions: Vec<Action> = Vec::new();
        let margin = if shell::is_narrow(ctx) { 24 } else { 32 };
        let frame =
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::same(margin));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if self.tab == Tab::Logs {
                self.draw_logs(ui);
                return;
            }
            if self.cfg_error.is_some() {
                self.draw_config_error(ui, &mut actions);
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
        self.draw_form_prompt(ctx);
    }
}

/// Drops a verbatim prefix only where the result stays absolute. For display,
/// comparison and the saved engine_dir; selection keeps the canonical PathBuf.
fn windows_display_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    match path.strip_prefix(r"\\?\") {
        Some(rest)
            if rest
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("UNC\\")) =>
        {
            format!(r"\\{}", &rest[4..])
        }
        Some(rest) if rest.as_bytes().get(1..3) == Some(b":\\") => rest.to_owned(),
        _ => path,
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

    fn m3_context() -> egui::Context {
        let ctx = egui::Context::default();
        shell::install(&ctx);
        ctx
    }

    fn m3_frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        app.drain();
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1020.0, 1000.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.draw_central(ctx),
        )
    }

    fn m3_label(output: &egui::FullOutput, starts: &str) -> Option<egui::Pos2> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text().starts_with(starts) => {
                Some(text.pos + text.galley.rect.center().to_vec2())
            }
            _ => None,
        })
    }

    fn m3_click(app: &mut App, ctx: &egui::Context, pos: egui::Pos2) {
        for pressed in [true, false] {
            let _ = m3_frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn m3_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("m3-{name}-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        root
    }

    #[test]
    fn m3_setup_suggests_directories_and_default_port() {
        let root = m3_root("defaults");
        let app = App::new(Some(root.join("explicit.json")));
        assert!(!app.cfg_exists);
        assert_eq!(app.i_port, config::default_config()["port"].to_string());
        assert_eq!(
            PathBuf::from(&app.i_engines_dir),
            config::state_dir().join("engines")
        );
        assert_eq!(
            PathBuf::from(&app.i_models_dir),
            config::state_dir().join("models")
        );
    }

    #[test]
    fn m3_setup_refuses_a_file_where_a_directory_would_go() {
        let root = m3_root("path-validation");
        let file = root.join("models");
        std::fs::write(&file, b"original contents").unwrap();
        let mut app = App::new(Some(root.join("explicit.json")));
        app.i_models_dir = file.to_str().unwrap().into();
        app.run_action(Action::CreateConfig);
        let until = Instant::now() + Duration::from_secs(2);
        while app.busy.is_some() && Instant::now() < until {
            app.drain();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"original contents");
        assert_eq!(
            app.last_done_ok,
            Some(false),
            "a file is not a usable model directory"
        );
        assert!(!app.cfg_path.exists());
    }

    #[test]
    fn m3_setup_exposes_browse_and_recovery_without_replacing_config() {
        let root = m3_root("setup-recovery");
        let path = root.join("explicit.json");
        std::fs::write(&path, b"not json").unwrap();
        let ctx = m3_context();
        let mut app = App::new(Some(path.clone()));
        let output = m3_frame(&mut app, &ctx, vec![]);
        assert_eq!(std::fs::read(&path).unwrap(), b"not json");
        assert!(
            m3_label(&output, "Reload from").is_some(),
            "invalid config has no recovery action"
        );
        std::fs::remove_file(&path).unwrap();
        let mut app = App::new(Some(path));
        let output = m3_frame(&mut app, &ctx, vec![]);
        assert!(
            m3_label(&output, "Browse").is_some(),
            "setup paths are not browsable"
        );
    }

    fn m3_finish(app: &mut App) {
        let until = Instant::now() + Duration::from_secs(2);
        while app.busy.is_some() && Instant::now() < until {
            app.drain();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.busy.is_none() && app.process_job.is_none());
    }

    #[test]
    fn m3_setup_reuses_partial_and_populated_directories_without_touching_files() {
        let root = m3_root("existing-directories");
        let path = root.join("explicit.json");
        let mut app = App::new(Some(path.clone()));
        let engines = root.join("engines");
        let launch = sys::engine_binary(&engines);
        let models = root.join("models");
        std::fs::create_dir_all(launch.parent().unwrap()).unwrap();
        std::fs::create_dir(&models).unwrap();
        app.i_engines_dir = engines.to_string_lossy().into();
        app.i_models_dir = models.to_string_lossy().into();
        let render = |app: &mut App, prefix| {
            let ctx = m3_context();
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                if m3_label(&m3_frame(app, &ctx, vec![]), prefix).is_some() {
                    break;
                }
                assert!(Instant::now() < until, "missing next step: {prefix}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        render(&mut app, "Next: Install or select Basalt");
        std::fs::write(&launch, b"fixture executable bytes").unwrap();
        app.form.paths = None;
        render(&mut app, "Next: Add a model pack");
        let pack = models.join("keep.basalt");
        std::fs::write(&pack, b"fixture model bytes").unwrap();
        app.form.paths = None;
        render(&mut app, "Next: Choose a model pack");
        app.run_action(Action::CreateConfig);
        m3_finish(&mut app);
        let saved = saved::load(&path).unwrap();
        assert_eq!(saved["engine_dir"].as_str(), engines.to_str());
        assert_eq!(saved["models_dir"].as_str(), models.to_str());
        assert_eq!(saved["model_pack"], "");
        assert_eq!(std::fs::read(launch).unwrap(), b"fixture executable bytes");
        assert_eq!(std::fs::read(pack).unwrap(), b"fixture model bytes");
        assert!(app.active_run.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn m3_setup_refuses_broken_links_unreadable_configs_and_paths_that_appeared() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = m3_root("config-protection");
        let path = root.join("explicit.json");
        let absent = root.join("absent");
        let mut app = App::new(Some(path.clone()));
        symlink(&absent, &path).unwrap();
        assert!(saved::open(&path).is_err());
        assert!(saved::open(&path.join("nested.json")).is_err());
        app.run_action(Action::CreateConfig);
        m3_finish(&mut app);
        assert_eq!(app.last_done_ok, Some(false));
        assert_eq!(std::fs::read_link(&path).unwrap(), absent);
        assert!(!absent.exists());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(saved::open(&path).is_err());
        std::fs::remove_dir(&path).unwrap();
        let original = b"{\"port\":8123}\n";
        std::fs::write(&path, original).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read mode 000. A normal desktop user must see a read error.
        if std::fs::File::open(&path).is_err() {
            let mut blocked = App::new(Some(path.clone()));
            assert!(blocked.cfg_error.is_some());
            blocked.run_action(Action::CreateConfig);
            assert!(blocked.busy.is_none());
        }
        app.run_action(Action::CreateConfig);
        m3_finish(&mut app);
        assert_eq!(app.last_done_ok, Some(false));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), original);
    }

    #[test]
    fn m3_reload_rereads_the_explicit_file() {
        let root = m3_root("reload-clean");
        let path = root.join("explicit.json");
        std::fs::write(&path, br#"{"port":8123}"#).unwrap();
        let mut app = App::new(Some(path.clone()));
        app.tab = Tab::Settings;
        std::fs::write(&path, br#"{"port":8124,"web":{"future":{"keep":true}}}"#).unwrap();
        let ctx = m3_context();
        let output = m3_frame(&mut app, &ctx, vec![]);
        let reload = m3_label(&output, "Reload from").expect("settings has a reload control");
        m3_click(&mut app, &ctx, reload);
        let until = Instant::now() + Duration::from_secs(2);
        while app.busy.is_some() && Instant::now() < until {
            app.drain();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            app.s_port, "8124",
            "Reload must reflect the file, not the old in-memory config"
        );
        assert_eq!(app.cfg["web"]["future"]["keep"], true);
        assert_eq!(app.cfg_path, path);
    }

    #[test]
    fn m3_reload_cannot_erase_dirty_settings_without_consent() {
        let root = m3_root("reload-dirty");
        let path = root.join("explicit.json");
        std::fs::write(&path, br#"{"port":8123}"#).unwrap();
        let mut app = App::new(Some(path));
        app.tab = Tab::Settings;
        app.s_port = "invalid draft".into();
        let ctx = m3_context();
        let output = m3_frame(&mut app, &ctx, vec![]);
        let reload = m3_label(&output, "Reload from").expect("settings has a reload control");
        m3_click(&mut app, &ctx, reload);
        assert_eq!(
            app.s_port, "invalid draft",
            "opening Reload must not discard even an invalid draft"
        );
        assert!(app.has_prompt(), "require an explicit discard prompt");
    }

    #[test]
    fn m3_save_ack_preserves_a_draft_reverted_to_the_old_value_during_save() {
        let root = m3_root("save-in-flight");
        let path = root.join("explicit.json");
        std::fs::write(
            &path,
            br#"{"port":8123,"web":{"open":false,"future":{"keep":1}}}"#,
        )
        .unwrap();
        let mut app = App::new(Some(path.clone()));
        app.s_port = "8124".into();
        app.s_web_open = true;
        app.run_action(Action::SaveSettings);
        // The worker may finish, but its message has not been merged into the form.
        app.s_port = "8123".into();
        app.s_web_open = false;
        let until = Instant::now() + Duration::from_secs(2);
        while app.busy.is_some() && Instant::now() < until {
            app.drain();
            std::thread::sleep(Duration::from_millis(5));
        }
        let raw: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            raw,
            json!({"port":8124,"web":{"open":true,"future":{"keep":1}}})
        );
        assert_eq!(
            app.s_port, "8123",
            "the reverted draft is newer than the submitted edit"
        );
        assert!(!app.s_web_open, "the checkbox revert is a newer draft too");
    }

    #[test]
    fn m3_settings_distinguishes_save_from_apply() {
        let root = m3_root("review-settings");
        let path = root.join("explicit.json");
        std::fs::write(&path, br#"{"port":8123}"#).unwrap();
        let mut app = App::new(Some(path.clone()));
        app.tab = Tab::Settings;
        app.s_port = "8124".into();
        let apply = || Action::ApplySettings(egui::Id::new("apply-for-test"));
        app.run_action(apply());
        assert!(!app.has_prompt() && app.busy.is_none() && app.process_job.is_none());
        // Use an External observation: only Save is a permissible effect here.
        let now = Instant::now();
        app.live.accept(ready_reply(&app.live, now), now);
        let output = m3_frame(&mut app, &m3_context(), vec![]);
        assert!(
            m3_label(&output, "Apply with restart").is_some(),
            "Settings has no explicit Apply path"
        );
        assert!(m3_label(&output, "Save for later").is_some());
        assert!(
            m3_label(&output, "External").is_some(),
            "explain why Apply is unavailable"
        );
        app.run_action(apply());
        assert!(!app.has_prompt() && app.busy.is_none() && app.process_job.is_none());
        assert_eq!(std::fs::read(path).unwrap(), br#"{"port":8123}"#);
    }

    #[test]
    fn m3_settings_names_saved_pending_port_and_pack_without_moving_live_copy() {
        let root = m3_root("pending-settings");
        let path = root.join("explicit.json");
        std::fs::write(
            &path,
            br#"{"host":"127.0.0.1","port":8123,"model_pack":"alpha-pack.basalt"}"#,
        )
        .unwrap();
        let mut app = App::new(Some(path));
        app.tab = Tab::Settings;
        let now = Instant::now();
        app.live.accept(ready_reply(&app.live, now), now);
        let mut next = app.cfg.clone();
        next["port"] = json!(8124);
        next["model_pack"] = json!("beta.basalt");
        app.saved(next, &[]);
        let output = m3_frame(&mut app, &m3_context(), vec![]);
        for label in [
            "Saved for next start",
            "API: 127.0.0.1:8124",
            "Pack: beta.basalt",
        ] {
            assert!(m3_label(&output, label).is_some(), "missing {label}");
        }
        assert!(m3_label(&output, "Draft ·").is_none());
        let live = app.live.view(Instant::now());
        assert_eq!(live.model(), "alpha");
        assert_eq!(live.apis()[0].1, "http://127.0.0.1:8123/v1");
    }

    #[test]
    fn m3_logs_expose_search_pause_and_live_controls() {
        let root = m3_root("logs-toolbar");
        let path = root.join("explicit.json");
        std::fs::write(&path, b"{}").unwrap();
        let mut app = App::new(Some(path));
        app.tab = Tab::Logs;
        let output = m3_frame(&mut app, &m3_context(), vec![]);
        for text in ["Search", "Pause", "Return to live"] {
            assert!(
                m3_label(&output, text).is_some(),
                "Missing log control: {text}"
            );
        }
    }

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
        assert_eq!(
            view.pending_pack(&saved, None).as_deref(),
            Some("beta.basalt")
        );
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
    fn only_proven_exit_releases_the_failed_watch_without_a_redirect_loop() {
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

        let later = now + Duration::from_secs(1);
        let mut confirmed = ready_reply(&live, later);
        let stale = ready_reply(&live, later);
        confirmed.snapshot = server::DesktopSnapshot {
            phase: Phase::Unavailable, // Exit is proven even if the old port is occupied.
            watch_exited: true,
            ..Default::default()
        };
        assert!(live.accept(confirmed, later));
        assert!(live.retarget_if_idle(&saved, later));
        assert!(!live.accept(stale, later));
        assert_eq!(live.watch().selected.api.port, 8124);
        assert!(live.view(later).apis().is_empty());
        assert!(!live.retarget_if_idle(&saved, later));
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
