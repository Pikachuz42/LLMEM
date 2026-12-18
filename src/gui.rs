//! Native desktop app (egui/eframe): Basalt Manager. Also launched via `bman ui`.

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

#[derive(Clone, Copy, PartialEq, Eq)]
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
    Status(Value),
    LogTail(Vec<String>),
    Versions(Vec<VersionRow>),
    Installed(Vec<models::InstalledPack>),
    Latest(Result<String, String>),
    Remote(Result<Vec<models::RepoEntry>, String>),
}

enum Action {
    Start,
    Stop,
    Restart,
    OpenUrl(String),
    Upgrade(Option<String>),
    CheckLatest,
    UseEngine(String),
    FetchRemote,
    Download { repo: String, file: String },
    UsePack(String),
    RemovePack(String),
    SaveSettings { restart: bool },
    CreateConfig,
}

pub struct App {
    cfg_path: PathBuf,
    shared: Arc<Mutex<Value>>,
    cfg: Value,
    cfg_exists: bool,
    tab: Tab,

    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    status: Option<Value>,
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

    last_status: Instant,
}

impl App {
    fn new(config_override: Option<PathBuf>) -> Self {
        let cfg_path = config_override.clone().unwrap_or_else(config::config_path);
        let cfg_exists = cfg_path.exists();
        let cfg = config::load_config(Some(&cfg_path), false)
            .unwrap_or_else(|_| config::default_config());
        let shared = Arc::new(Mutex::new(cfg.clone()));
        let (tx, rx) = channel();

        // Background poller: status snapshot, log tail, installed packs, versions.
        {
            let tx = tx.clone();
            let shared = shared.clone();
            std::thread::spawn(move || loop {
                let cfg = shared.lock().map(|g| g.clone()).unwrap_or_default();
                let _ = tx.send(Msg::Status(server::status(&cfg)));
                let _ = tx.send(Msg::LogTail(server::tail_file(&config::log_path(), 400)));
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

        let mut app = App {
            cfg_path,
            shared,
            cfg,
            cfg_exists,
            tab: Tab::Dashboard,
            tx,
            rx,
            status: None,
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
            last_status: Instant::now() - Duration::from_secs(10),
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

    fn run_action(&mut self, a: Action) {
        match a {
            Action::OpenUrl(url) => {
                if let Err(e) = crate::cli::open_browser(&url) {
                    self.job_log
                        .push_back(format!("could not open browser: {e}"));
                }
            }
            Action::Start => {
                let cfg = self.cfg.clone();
                self.start_job("Starting server", move |tx| {
                    let _ = tx.send(Msg::Log("launching basalt serve...".into()));
                    server::start(&cfg, true, None, true)?;
                    Ok("Server is ready".to_string())
                });
            }
            Action::Stop => {
                let cfg = self.cfg.clone();
                self.start_job("Stopping server", move |_tx| {
                    let rc = server::stop(&cfg, 20.0, true)?;
                    Ok(if rc == 0 {
                        "Server stopped".to_string()
                    } else {
                        "Server was not stopped by bman (not tracked)".to_string()
                    })
                });
            }
            Action::Restart => {
                let cfg = self.cfg.clone();
                self.start_job("Restarting server", move |tx| {
                    let _ = tx.send(Msg::Log("stopping...".into()));
                    server::stop(&cfg, 20.0, true)?;
                    std::thread::sleep(Duration::from_millis(400));
                    let _ = tx.send(Msg::Log("starting...".into()));
                    server::start(&cfg, true, None, true)?;
                    Ok("Server restarted".to_string())
                });
            }
            Action::Upgrade(version) => {
                let cfg0 = self.cfg.clone();
                let cfg_path = self.cfg_path.clone();
                let shared = self.shared.clone();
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
                    cfg["engine_dir"] = json!(target.to_string_lossy());
                    config::save_config(&cfg, Some(&cfg_path))?;
                    if let Ok(mut g) = shared.lock() {
                        *g = cfg.clone();
                    }
                    let vs = info
                        .version
                        .map(releases::version_str)
                        .unwrap_or_else(|| info.tag.clone());
                    if server::is_running(&cfg) {
                        log("restarting server...");
                        server::stop(&cfg, 20.0, true)?;
                        std::thread::sleep(Duration::from_millis(400));
                        server::start(&cfg, true, None, true)?;
                        Ok(format!("Installed {} and restarted the server", vs))
                    } else {
                        Ok(format!("Installed {} -> {}", vs, target.display()))
                    }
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
                let cfg0 = self.cfg.clone();
                let cfg_path = self.cfg_path.clone();
                let shared = self.shared.clone();
                self.start_job("Switching engine", move |tx| {
                    let mut cfg = cfg0.clone();
                    cfg["engine_dir"] = json!(path);
                    config::save_config(&cfg, Some(&cfg_path))?;
                    if let Ok(mut g) = shared.lock() {
                        *g = cfg.clone();
                    }
                    if server::is_running(&cfg) {
                        let _ = tx.send(Msg::Log("restarting server...".into()));
                        server::stop(&cfg, 20.0, true)?;
                        std::thread::sleep(Duration::from_millis(400));
                        server::start(&cfg, true, None, true)?;
                    }
                    Ok("Engine switched".to_string())
                });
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
                let cfg_path = self.cfg_path.clone();
                let shared = self.shared.clone();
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
                    let _ = config::save_config(&cfg, Some(&cfg_path));
                    if let Ok(mut g) = shared.lock() {
                        *g = cfg.clone();
                    }
                    Ok(format!("Downloaded {}", dest.display()))
                });
            }
            Action::UsePack(path) => {
                let cfg0 = self.cfg.clone();
                let cfg_path = self.cfg_path.clone();
                let shared = self.shared.clone();
                self.start_job("Activating model", move |tx| {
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
                    config::save_config(&cfg, Some(&cfg_path))?;
                    if let Ok(mut g) = shared.lock() {
                        *g = cfg.clone();
                    }
                    if server::is_running(&cfg) {
                        let _ = tx.send(Msg::Log("restarting server with the new model...".into()));
                        server::stop(&cfg, 20.0, true)?;
                        std::thread::sleep(Duration::from_millis(400));
                        server::start(&cfg, true, None, true)?;
                    }
                    Ok(format!("Active model: {pack_val}"))
                });
            }
            Action::RemovePack(path) => {
                let cfg = self.cfg.clone();
                self.start_job("Removing model pack", move |tx| {
                    let lt = tx.clone();
                    let mut log = move |s: &str| {
                        let _ = lt.send(Msg::Log(s.to_string()));
                    };
                    let rc = models::remove_pack(&cfg, &path, true, false, &mut log)?;
                    Ok(if rc == 0 {
                        "Removed".to_string()
                    } else {
                        "Not removed".to_string()
                    })
                });
            }
            Action::SaveSettings { restart } => {
                if let Err(e) = self.apply_settings_fields() {
                    self.job_log.clear();
                    self.job_log.push_back(e);
                    self.last_done_ok = Some(false);
                    return;
                }
                if restart {
                    self.run_action(Action::Restart);
                } else {
                    self.job_log.clear();
                    self.job_log.push_back("Settings saved".to_string());
                    self.last_done_ok = Some(true);
                }
            }
            Action::CreateConfig => {
                if let Err(e) = self.apply_init_fields() {
                    self.job_log.clear();
                    self.job_log.push_back(e);
                    self.last_done_ok = Some(false);
                }
            }
        }
    }

    fn apply_settings_fields(&mut self) -> Result<(), String> {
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
        cfg["web"] = json!({"port": web_port, "host": web_host, "open": self.s_web_open});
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
        config::save_config(&cfg, Some(&self.cfg_path))?;
        self.cfg = cfg.clone();
        if let Ok(mut g) = self.shared.lock() {
            *g = cfg;
        }
        self.cfg_exists = true;
        Ok(())
    }

    fn apply_init_fields(&mut self) -> Result<(), String> {
        let port: u16 = crate::cli::port_number(&self.i_port)?;
        let mut cfg = config::default_config();
        cfg["port"] = json!(port);
        if !self.i_engines_dir.trim().is_empty() {
            cfg["engines_dir"] = json!(self.i_engines_dir.trim());
        }
        if !self.i_models_dir.trim().is_empty() {
            cfg["models_dir"] = json!(self.i_models_dir.trim());
        }
        config::save_config(&cfg, Some(&self.cfg_path))?;
        self.cfg = cfg.clone();
        if let Ok(mut g) = self.shared.lock() {
            *g = cfg;
        }
        self.cfg_exists = true;
        self.sync_settings();
        self.job_log
            .push_back(format!("Wrote {}", self.cfg_path.display()));
        self.last_done_ok = Some(true);
        Ok(())
    }

    fn drain(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Log(s) => self.push_job_log(s),
                Msg::Progress(d, t) => self.progress = Some((d, t)),
                Msg::Done { ok, result } => {
                    self.busy = None;
                    self.last_done_ok = Some(ok);
                    if ok
                        && (result.starts_with("Installed")
                            || result.starts_with("Engine switched")
                            || result.starts_with("Active model"))
                    {
                        self.sync_settings();
                    }
                    self.push_job_log(result);
                }
                Msg::Status(st) => {
                    self.status = Some(st);
                    self.last_status = Instant::now();
                }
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

    fn push_job_log(&mut self, s: String) {
        if self.job_log.len() > 200 {
            self.job_log.pop_front();
        }
        self.job_log.push_back(s);
    }

    // ------------------------------------------------------------ drawing

    fn draw_top(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("Basalt Manager");
                ui.label(egui::RichText::new(format!("bman {}", crate::VERSION)).weak());
                ui.separator();
                let ver = self
                    .status
                    .as_ref()
                    .and_then(|s| s.get("engine_version"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("no engine")
                    .to_string();
                ui.label(egui::RichText::new(format!("engine {ver}")).strong());
                ui.separator();
                let (txt, col) = self.state_badge();
                ui.label(egui::RichText::new(txt).color(col).strong());
                if let Some(g) = self
                    .status
                    .as_ref()
                    .and_then(|s| s.get("gpu"))
                    .filter(|g| g.is_object())
                {
                    if let Ok(gpu) = serde_json::from_value::<sys::Gpu>(g.clone()) {
                        ui.separator();
                        ui.label(egui::RichText::new(crate::ui::gpu_line(&gpu)).weak());
                    }
                }
            });
            ui.add_space(4.0);
        });
    }

    fn state_badge(&self) -> (String, egui::Color32) {
        match self.status.as_ref() {
            Some(st) => {
                let alive = st
                    .get("process_alive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let loaded = st.get("loaded").and_then(|v| v.as_bool()).unwrap_or(false);
                let health = st.get("health").filter(|h| h.is_object());
                if alive && loaded {
                    (
                        "running - model loaded".to_string(),
                        egui::Color32::from_rgb(80, 200, 120),
                    )
                } else if alive || health.is_some() {
                    (
                        "running - loading...".to_string(),
                        egui::Color32::from_rgb(240, 200, 80),
                    )
                } else {
                    (
                        "stopped".to_string(),
                        egui::Color32::from_rgb(220, 110, 110),
                    )
                }
            }
            None => ("checking...".to_string(), egui::Color32::GRAY),
        }
    }

    fn draw_side(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("nav")
            .resizable(false)
            .default_width(170.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                for (tab, label) in [
                    (Tab::Dashboard, "Dashboard"),
                    (Tab::Engine, "Engine"),
                    (Tab::Models, "Models"),
                    (Tab::Settings, "Settings"),
                    (Tab::Logs, "Logs"),
                ] {
                    if ui.selectable_label(self.tab == tab, label).clicked() {
                        self.tab = tab;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!("config:\n{}", self.cfg_path.display()))
                            .weak()
                            .small(),
                    );
                });
            });
    }

    fn draw_bottom(&mut self, ctx: &egui::Context) {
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
                    (true, Some(m)) => (m.clone(), egui::Color32::from_rgb(80, 200, 120)),
                    (false, Some(m)) => (m.clone(), egui::Color32::from_rgb(230, 120, 110)),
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
        egui::CentralPanel::default().show(ctx, |ui| {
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
        ui.add_space(20.0);
        ui.heading("First run - set up basalt-manager");
        ui.label("Pick where engines and model packs live, then create the config. Everything can be changed later.");
        ui.add_space(12.0);
        egui::Grid::new("init_grid")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Engines directory");
                ui.add(
                    egui::TextEdit::singleline(&mut self.i_engines_dir)
                        .desired_width(420.0)
                        .hint_text(r"e.g. D:\basalt"),
                );
                ui.end_row();
                ui.label("Models directory");
                ui.add(
                    egui::TextEdit::singleline(&mut self.i_models_dir)
                        .desired_width(420.0)
                        .hint_text(r"e.g. D:\basalt\models"),
                );
                ui.end_row();
                ui.label("API port");
                ui.add(egui::TextEdit::singleline(&mut self.i_port).desired_width(100.0));
                ui.end_row();
            });
        ui.add_space(10.0);
        if ui.button("Create config").clicked() {
            actions.push(Action::CreateConfig);
        }
    }

    fn draw_dashboard(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(st) = self.status.clone() else {
            ui.spinner();
            ui.label("waiting for status...");
            return;
        };
        let alive = st
            .get("process_alive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let busy = self.busy.is_some();
        let urls = st.get("urls").cloned().unwrap_or(Value::Null);
        let api = gs(&urls, "api");
        let ui_url = gs(&urls, "ui");

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy && !alive, egui::Button::new("▶  Start server"))
                .clicked()
            {
                actions.push(Action::Start);
            }
            if ui
                .add_enabled(!busy && alive, egui::Button::new("■  Stop"))
                .clicked()
            {
                actions.push(Action::Stop);
            }
            if ui
                .add_enabled(!busy && alive, egui::Button::new("⟳  Restart"))
                .clicked()
            {
                actions.push(Action::Restart);
            }
            ui.separator();
            if ui
                .add_enabled(!busy, egui::Button::new("Open web UI"))
                .clicked()
            {
                actions.push(Action::OpenUrl(ui_url.clone()));
            }
        });
        ui.add_space(8.0);

        egui::Grid::new("dash_grid")
            .num_columns(2)
            .spacing([18.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Process").weak());
                let proc_txt = match (st.get("pid").and_then(|v| v.as_u64()), alive) {
                    (Some(pid), true) => {
                        format!("running, pid {pid}, since {}", gs(&st, "started"))
                    }
                    (_, true) => "answering (not started by bman)".to_string(),
                    _ => "stopped".to_string(),
                };
                ui.label(proc_txt);
                ui.end_row();

                ui.label(egui::RichText::new("Model").weak());
                if let Some(h) = st.get("health").filter(|h| h.is_object()) {
                    let model = gs(h, "model");
                    let ctx = h
                        .get("max_context")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "?".into());
                    let loaded = h.get("loaded").and_then(|v| v.as_bool()).unwrap_or(false);
                    ui.label(format!(
                        "{model}  —  {}  —  ctx {ctx}",
                        if loaded { "loaded" } else { "loading" }
                    ));
                } else {
                    ui.label(egui::RichText::new("not loaded").weak());
                }
                ui.end_row();

                ui.label(egui::RichText::new("Engine").weak());
                ui.label(format!(
                    "{}  ({})",
                    st.get("engine_version")
                        .and_then(|v| v.as_str())
                        .unwrap_or("not installed"),
                    st.get("engine_dir")
                        .and_then(|v| v.as_str())
                        .unwrap_or("not set")
                ));
                ui.end_row();

                ui.label(egui::RichText::new("API").weak());
                ui.horizontal(|ui| {
                    ui.monospace(api.clone());
                    if ui.small_button("copy").clicked() {
                        ui.ctx().copy_text(api.clone());
                    }
                });
                ui.end_row();

                ui.label(egui::RichText::new("Web UI").weak());
                ui.horizontal(|ui| {
                    ui.monospace(ui_url.clone());
                    if ui.small_button("open").clicked() {
                        actions.push(Action::OpenUrl(ui_url.clone()));
                    }
                });
                ui.end_row();

                if let Some(lan) = urls.get("lan").and_then(|v| v.as_array()) {
                    if !lan.is_empty() {
                        ui.label(egui::RichText::new("LAN").weak());
                        let list: Vec<String> = lan
                            .iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect();
                        ui.monospace(list.join("   "));
                        ui.end_row();
                    }
                }

                ui.label(egui::RichText::new("Settings").weak());
                ui.label(crate::ui::args_summary(&self.cfg));
                ui.end_row();
            });

        if let Some(g) = st.get("gpu").filter(|g| g.is_object()) {
            if let Ok(gpu) = serde_json::from_value::<sys::Gpu>(g.clone()) {
                ui.add_space(10.0);
                ui.label(egui::RichText::new("GPU").strong());
                ui.label(crate::ui::gpu_line(&gpu));
                if let (Some(u), Some(t)) = (gpu.vram_used_mib, gpu.vram_total_mib) {
                    if t > 0.0 {
                        ui.add(
                            egui::ProgressBar::new((u / t) as f32)
                                .desired_width(360.0)
                                .text(format!("VRAM {:.1} / {:.1} GiB", u / 1024.0, t / 1024.0)),
                        );
                    }
                }
            }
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
                        .color(egui::Color32::from_rgb(230, 120, 110)),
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
            ui.horizontal(|ui| {
                let mark = if row.active { "● " } else { "○ " };
                ui.monospace(format!("{mark}{}", row.version));
                ui.label(egui::RichText::new(&row.path).weak().small());
                if row.active {
                    ui.label(
                        egui::RichText::new("active").color(egui::Color32::from_rgb(80, 200, 120)),
                    );
                } else if ui.add_enabled(!busy, egui::Button::new("Use")).clicked() {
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
            ui.horizontal(|ui| {
                let mark = if p.active { "● " } else { "○ " };
                ui.monospace(format!("{mark}{}", p.name));
                ui.label(format!(
                    "{:.2} GiB",
                    p.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                ));
                if p.active {
                    ui.label(
                        egui::RichText::new("active").color(egui::Color32::from_rgb(80, 200, 120)),
                    );
                } else if ui.add_enabled(!busy, egui::Button::new("Use")).clicked() {
                    actions.push(Action::UsePack(p.path.clone()));
                }
                let can_remove = !p.active && !busy;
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
                    .color(egui::Color32::from_rgb(230, 120, 110)),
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
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("settings")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        section(ui, "Server");
                        ui.label("API port");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_port).desired_width(80.0),
                            );
                            ui.label(egui::RichText::new("listen address").weak());
                            ui.add(
                                egui::TextEdit::singleline(&mut self.s_host)
                                    .desired_width(140.0)
                                    .hint_text("0.0.0.0 or 127.0.0.1"),
                            );
                        });
                        ui.end_row();

                        ui.label("Web UI port");
                        ui.horizontal(|ui| {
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
                        ui.horizontal(|ui| {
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
                                .desired_width(460.0),
                        );
                        ui.end_row();
                        ui.label("Engine directory");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_engine_dir).desired_width(460.0),
                        );
                        ui.end_row();
                        ui.label("Models directory");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_models_dir).desired_width(460.0),
                        );
                        ui.end_row();
                        ui.label("Model pack");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.s_model_pack).desired_width(460.0),
                        );
                        ui.end_row();
                    });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Save")).clicked() {
                        actions.push(Action::SaveSettings { restart: false });
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Save && restart server"))
                        .clicked()
                    {
                        actions.push(Action::SaveSettings { restart: true });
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
            .color(egui::Color32::from_rgb(130, 180, 240)),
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

fn gs(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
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
        self.draw_top(ctx);
        self.draw_bottom(ctx);
        self.draw_side(ctx);
        self.draw_central(ctx);
        ctx.request_repaint_after(Duration::from_millis(350));
    }
}

/// Run the desktop app. Blocks until the window is closed. Returns a process exit code.
pub fn run(config_override: Option<PathBuf>) -> Result<i32, String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1020.0, 700.0])
            .with_min_inner_size([860.0, 560.0])
            .with_title("Basalt Manager"),
        ..Default::default()
    };
    let app = App::new(config_override);
    match eframe::run_native(
        "Basalt Manager",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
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
}
