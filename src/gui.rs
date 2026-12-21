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
mod live;
mod shell;

use live::{Live, Observation};
use server::{DesktopPhase as Phase, DesktopTarget};
use shell::Appearance;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    Dashboard,
    Engine,
    Models,
    Settings,
    Logs,
}

#[derive(Clone)]
struct VersionRow {
    version: String,
    path: String,
    active: bool,
}

enum Msg {
    Log(String),
    Progress(u64, u64),
    Done { ok: bool, result: String },
    Status(Box<Observation>),
    Gpu(Instant, Option<sys::Gpu>),
    Saved(Value),
    LogTail(Vec<String>),
    Versions(Vec<VersionRow>),
    Installed(Vec<models::InstalledPack>),
    Latest(Result<String, String>),
    Remote(Result<Vec<models::RepoEntry>, String>),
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
    UseEngine(String),
    FetchRemote,
    Download { repo: String, file: String },
    UsePack(String),
    RemovePack(String),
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
    versions: Vec<VersionRow>,
    installed: Vec<models::InstalledPack>,
    latest_tag: Option<String>,
    latest_error: Option<String>,
    remote: Vec<models::RepoEntry>,
    remote_query: String,
    remote_loaded: bool,
    remote_error: Option<String>,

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
        let cfg_exists = cfg_path.exists();
        let (cfg, cfg_error) = match config::load_config(Some(&cfg_path), false) {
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
                let _ = tx.send(Msg::Installed(models::installed_packs(&cfg)));
                let root = config::s(&cfg, "engines_dir");
                let active = config::active_engine_dir(&cfg).ok().map(|p| show_path(&p));
                let rows = upgrade::installed_engines(&root)
                    .into_iter()
                    .map(|(_, v, p)| {
                        let real = show_path(&p);
                        VersionRow {
                            active: Some(&real) == active.as_ref(),
                            version: v,
                            path: real,
                        }
                    })
                    .collect();
                let _ = tx.send(Msg::Versions(rows));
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
            versions: Vec::new(),
            installed: Vec::new(),
            latest_tag: None,
            latest_error: None,
            remote: Vec::new(),
            remote_query: String::new(),
            remote_loaded: false,
            remote_error: None,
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
        self.s_port = config::i(&cfg, "port", 8080).to_string();
        self.s_host = config::s(&cfg, "host");
        let (wp, wh, wo) = config::web(&cfg);
        self.s_web_port = wp.map(|p| p.to_string()).unwrap_or_default();
        self.s_web_host = wh;
        self.s_web_open = wo;
        self.s_alias = config::s(&cfg, "model_alias");
        self.s_ctx = cfg
            .get("engine_args")
            .and_then(|a| a.get("max-context"))
            .map(|v| v.to_string())
            .unwrap_or_default();
        self.s_kv = cfg
            .get("engine_args")
            .and_then(|a| a.get("kv"))
            .and_then(|v| v.as_str())
            .unwrap_or("int8")
            .to_string();
        self.s_ple = cfg
            .get("engine_args")
            .and_then(|a| a.get("ple-io"))
            .and_then(|v| v.as_str())
            .unwrap_or("ram")
            .to_string();
        self.s_engines_dir = config::s(&cfg, "engines_dir");
        self.s_engine_dir = config::s(&cfg, "engine_dir");
        self.s_models_dir = config::s(&cfg, "models_dir");
        self.s_model_pack = config::s(&cfg, "model_pack");
        if self.i_engines_dir.is_empty() {
            self.i_engines_dir = self.s_engines_dir.clone();
        }
        if self.i_models_dir.is_empty() {
            self.i_models_dir = self.s_models_dir.clone();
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
        let cfg = self.cfg.clone();
        let label = match action {
            ProcessAction::Start => "Launching Basalt",
            ProcessAction::Stop => "Stopping Basalt",
            ProcessAction::Restart => "Restarting Basalt",
        };
        self.live.invalidate();
        self.process_job = Some(action);
        self.process_failed = false;
        self.copied = None;
        self.start_job(label, move |_| {
            if action == ProcessAction::Start {
                server::desktop_start(&cfg, &target)?;
            } else {
                server::desktop_stop(
                    &owner.ok_or("No verified owner")?,
                    (action == ProcessAction::Restart).then_some(&cfg),
                )?;
            }
            Ok(if action == ProcessAction::Stop {
                "Basalt stopped"
            } else {
                "Basalt launched; waiting for health"
            }
            .into())
        });
    }

    fn run_action(&mut self, a: Action) {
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
                let cfg0 = self.cfg.clone();
                let cfg_path = self.cfg_path.clone();
                self.start_job("Installing engine", move |tx| {
                    let lt = tx.clone();
                    let mut log = move |s: &str| {
                        let _ = lt.send(Msg::Log(s.to_string()));
                    };
                    let pt = tx.clone();
                    let mut prog = move |d, t| {
                        let _ = pt.send(Msg::Progress(d, t));
                    };
                    let (info, target) = upgrade::install_release(
                        &cfg0,
                        version.as_deref(),
                        false,
                        &mut log,
                        &mut prog,
                    )?;
                    let mut cfg = cfg0.clone();
                    cfg["engine_dir"] = json!(show_path(&target));
                    save_desktop_config(&tx, &cfg_path, cfg)?;
                    let vs = info
                        .version
                        .map(releases::version_str)
                        .unwrap_or_else(|| info.tag.clone());
                    Ok(format!(
                        "Installed Basalt {vs} and selected it for next start"
                    ))
                });
            }
            Action::CheckLatest => {
                let repo = {
                    let r = config::s(&self.cfg, "github_repo");
                    if r.is_empty() {
                        config::DEFAULT_GITHUB_REPO.to_string()
                    } else {
                        r
                    }
                };
                let tx = self.tx.clone();
                self.latest_error = None;
                std::thread::spawn(move || {
                    let res = releases::latest_release(&repo)
                        .map(|r| r.tag)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Msg::Latest(res));
                });
            }
            Action::UseEngine(path) => {
                let mut cfg = self.cfg.clone();
                cfg["engine_dir"] = json!(path);
                self.save_fields(cfg, "Engine selected for next start");
            }
            Action::FetchRemote => {
                let author = {
                    let a = config::s(&self.cfg, "hf_author");
                    if a.is_empty() {
                        "jesdga".to_string()
                    } else {
                        a
                    }
                };
                let query = {
                    let q = self.remote_query.trim().to_string();
                    if q.is_empty() {
                        None
                    } else {
                        Some(q)
                    }
                };
                let tx = self.tx.clone();
                self.remote_error = None;
                std::thread::spawn(move || {
                    let res = (|| -> Result<Vec<models::RepoEntry>, String> {
                        let repos = models::hf_list_repos(&author, query.as_deref())?;
                        let mut out = Vec::new();
                        for mut r in repos.into_iter().take(15) {
                            r.files = models::hf_repo_files(&r.repo)?;
                            out.push(r);
                        }
                        Ok(out)
                    })();
                    let _ = tx.send(Msg::Remote(res));
                });
            }
            Action::Download { repo, file } => {
                let cfg = self.cfg.clone();
                self.tab = Tab::Models;
                self.start_job("Downloading model pack", move |tx| {
                    let lt = tx.clone();
                    let mut log = move |s: &str| {
                        let _ = lt.send(Msg::Log(s.to_string()));
                    };
                    let pt = tx.clone();
                    let mut prog = move |d, t| {
                        let _ = pt.send(Msg::Progress(d, t));
                    };
                    let dest =
                        models::install_pack(&cfg, &repo, Some(&file), true, &mut log, &mut prog)?;
                    Ok(format!("Downloaded {}", dest.display()))
                });
            }
            Action::UsePack(path) => {
                let cfg0 = self.cfg.clone();
                let cfg_path = self.cfg_path.clone();
                self.start_job("Saving model selection", move |tx| {
                    let mut cfg = cfg0.clone();
                    let models_dir = config::s(&cfg, "models_dir");
                    let real =
                        std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path));
                    let models_real = std::fs::canonicalize(&models_dir)
                        .unwrap_or_else(|_| PathBuf::from(&models_dir));
                    let pack_val = if real.parent() == Some(models_real.as_path()) {
                        real.file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default()
                    } else {
                        real.to_string_lossy().to_string()
                    };
                    cfg["model_pack"] = json!(pack_val);
                    save_desktop_config(&tx, &cfg_path, cfg)?;
                    Ok(format!("Selected for next start: {pack_val}"))
                });
            }
            Action::RemovePack(path) => {
                let view = self.live.view(Instant::now());
                if !view.snapshot.is_some_and(|s| s.can_start) {
                    self.report_error(
                        "Stop the server and verify it is idle before removing packs.".into(),
                    );
                    return;
                }
                let target = view.target.clone();
                let cfg = self.cfg.clone();
                self.start_job("Removing model pack", move |tx| {
                    let lt = tx.clone();
                    let mut log = move |s: &str| {
                        let _ = lt.send(Msg::Log(s.to_string()));
                    };
                    let rc = server::with_desktop_idle(&target, &cfg, || {
                        models::remove_pack(&cfg, &path, true, false, &mut log)
                    })?;
                    Ok(if rc == 0 {
                        "Removed".to_string()
                    } else {
                        "Not removed".to_string()
                    })
                });
            }
            Action::SaveSettings => match self.settings_fields() {
                Ok(cfg) => self.save_fields(cfg, "Settings saved for next start"),
                Err(e) => self.report_error(e),
            },
            Action::CreateConfig => match self.init_fields() {
                Ok(cfg) => self.save_fields(cfg, "Configuration created"),
                Err(e) => self.report_error(e),
            },
        }
    }

    fn save_fields(&mut self, cfg: Value, result: &'static str) {
        if self.cfg_error.is_some() {
            return;
        }
        let path = self.cfg_path.clone();
        self.start_job("Saving configuration", move |tx| {
            save_desktop_config(&tx, &path, cfg)?;
            Ok(result.into())
        });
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
            if p == port {
                return Err(format!("web port must differ from the API port ({p})"));
            }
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
                Msg::Saved(cfg) => self.saved(cfg),
                Msg::LogTail(lines) => self.log_tail = lines,
                Msg::Versions(rows) => self.versions = rows,
                Msg::Installed(packs) => self.installed = packs,
                Msg::Latest(res) => match res {
                    Ok(tag) => {
                        self.latest_tag = Some(tag);
                        self.latest_error = None;
                    }
                    Err(e) => {
                        self.latest_error = Some(e);
                    }
                },
                Msg::Remote(res) => match res {
                    Ok(repos) => {
                        self.remote = repos;
                        self.remote_loaded = true;
                        self.remote_error = None;
                    }
                    Err(e) => {
                        self.remote_error = Some(e);
                    }
                },
            }
        }
    }

    fn saved(&mut self, cfg: Value) {
        // A background selection updates saved values, not an unrelated settings draft.
        if self.s_engine_dir == config::s(&self.cfg, "engine_dir") {
            self.s_engine_dir = config::s(&cfg, "engine_dir");
        }
        if self.s_model_pack == config::s(&self.cfg, "model_pack") {
            self.s_model_pack = config::s(&cfg, "model_pack");
        }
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
        if self.process_job.is_some() || (self.busy.is_none() && self.last_done_ok.is_none()) {
            return;
        }
        egui::TopBottomPanel::bottom("jobs").show(ctx, |ui| {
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

    fn draw_engine(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let busy = self.busy.is_some();
        ui.heading("Engine");
        ui.label("Install or upgrade the Basalt engine from GitHub releases, then pick which installed version runs.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Check latest release"))
                .clicked()
            {
                actions.push(Action::CheckLatest);
            }
            if let Some(tag) = self.latest_tag.clone() {
                ui.label(egui::RichText::new(format!("latest: {tag}")).strong());
                if ui
                    .add_enabled(!busy, egui::Button::new(format!("Install {tag}")))
                    .clicked()
                {
                    actions.push(Action::Upgrade(None));
                }
            } else if !busy {
                ui.label(egui::RichText::new("not checked yet").weak());
            }
            if let Some(e) = &self.latest_error {
                ui.label(
                    egui::RichText::new(format!("check failed: {e}"))
                        .color(shell::Palette::of(ui).danger),
                );
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Install version:");
            ui.add(
                egui::TextEdit::singleline(&mut self.s_install_version)
                    .desired_width(130.0)
                    .hint_text("latest (or v0.8.0)"),
            );
            if ui
                .add_enabled(!busy, egui::Button::new("Install"))
                .clicked()
            {
                let v = self.s_install_version.trim().to_string();
                actions.push(Action::Upgrade(if v.is_empty() { None } else { Some(v) }));
            }
        });
        ui.add_space(12.0);
        ui.label(egui::RichText::new("Installed versions").strong());
        if self.versions.is_empty() {
            ui.label(egui::RichText::new("(none)").weak());
        }
        for row in self.versions.clone() {
            ui.horizontal_wrapped(|ui| {
                let mark = if row.active { "● " } else { "○ " };
                ui.monospace(format!("{mark}{}", row.version));
                ui.label(egui::RichText::new(&row.path).weak().small());
                if row.active {
                    ui.label(egui::RichText::new("Selected").color(shell::Palette::of(ui).ready));
                } else if ui
                    .add_enabled(!busy, egui::Button::new("Use next start"))
                    .clicked()
                {
                    actions.push(Action::UseEngine(row.path.clone()));
                }
            });
        }
    }

    fn draw_models(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let busy = self.busy.is_some();
        ui.heading("Model packs");
        ui.label("Download compatible .basalt packs from Hugging Face (verified against the published sha256), and choose which one the server loads.");
        ui.add_space(8.0);

        ui.label(egui::RichText::new("Installed").strong());
        if self.installed.is_empty() {
            ui.label(
                egui::RichText::new(format!("(none in {})", config::s(&self.cfg, "models_dir")))
                    .weak(),
            );
        }
        for p in self.installed.clone() {
            ui.horizontal_wrapped(|ui| {
                let mark = if p.active { "● " } else { "○ " };
                ui.monospace(format!("{mark}{}", p.name));
                ui.label(format!(
                    "{:.2} GiB",
                    p.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                ));
                if p.active {
                    ui.label(egui::RichText::new("Selected").color(shell::Palette::of(ui).ready));
                } else if ui
                    .add_enabled(!busy, egui::Button::new("Use next start"))
                    .clicked()
                {
                    actions.push(Action::UsePack(p.path.clone()));
                }
                let can_remove = !p.active
                    && !busy
                    && self
                        .live
                        .view(Instant::now())
                        .snapshot
                        .is_some_and(|s| s.can_start);
                if ui
                    .add_enabled(can_remove, egui::Button::new("Remove"))
                    .clicked()
                {
                    actions.push(Action::RemovePack(p.path.clone()));
                }
            });
        }

        ui.add_space(12.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Hugging Face catalog").strong());
            ui.label("search:");
            ui.add(
                egui::TextEdit::singleline(&mut self.remote_query)
                    .desired_width(150.0)
                    .hint_text("qwen4, inkling..."),
            );
            if ui.button("Fetch catalog").clicked() {
                actions.push(Action::FetchRemote);
            }
        });
        if let Some(e) = &self.remote_error {
            ui.label(
                egui::RichText::new(format!("fetch failed: {e}"))
                    .color(shell::Palette::of(ui).danger),
            );
        }
        if !self.remote_loaded {
            ui.label(
                egui::RichText::new(
                    "press Fetch catalog to list repos and files from Hugging Face",
                )
                .weak(),
            );
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for repo in &self.remote {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&repo.repo).strong());
                        ui.label(
                            egui::RichText::new(format!(
                                "{} downloads, {} likes",
                                repo.downloads, repo.likes
                            ))
                            .weak()
                            .small(),
                        );
                    });
                    for f in &repo.files {
                        ui.horizontal(|ui| {
                            ui.add_space(14.0);
                            ui.monospace(&f.name);
                            ui.label(format!(
                                "{:.2} GiB",
                                f.size.unwrap_or(0) as f64 / (1024.0 * 1024.0 * 1024.0)
                            ));
                            if ui
                                .add_enabled(!busy, egui::Button::new("Download"))
                                .clicked()
                            {
                                actions.push(Action::Download {
                                    repo: repo.repo.clone(),
                                    file: f.name.clone(),
                                });
                            }
                        });
                    }
                }
            });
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

fn save_desktop_config(tx: &Sender<Msg>, path: &std::path::Path, cfg: Value) -> Result<(), String> {
    if path.exists() {
        config::load_config(Some(path), true)?;
    }
    config::save_config(&cfg, Some(path))?;
    let _ = tx.send(Msg::Saved(cfg));
    Ok(())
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
        self.poll_health(ctx);
        self.draw_navigation(ctx);
        self.draw_bottom(ctx);
        self.draw_central(ctx);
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
        app.run_action(Action::RemovePack(beta.to_string_lossy().into_owned()));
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
        app.run_action(Action::UsePack(beta.to_string_lossy().into_owned()));
        done(&mut app);
        assert_eq!(app.s_port, "8124");
        assert_eq!(app.s_model_pack, "beta.basalt");
        app.run_action(Action::UseEngine(
            root.join("next-engine").to_string_lossy().into_owned(),
        ));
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
}
