//! Engine inventory and release checks are separate from the running process.
use super::{
    config, egui,
    library::{action_button, exact_label},
    releases, saved, server, shell, sys, upgrade, Action, App, Instant, Msg, Tab, Value,
};
use egui::{RichText, Ui};
use std::path::Path;

pub(super) struct Inventory {
    source: (String, String),
    selected: Option<String>,
    rows: Vec<(String, String)>, // version from installed release name, canonical directory
}

pub(super) fn source(cfg: &Value) -> (String, String) {
    (config::s(cfg, "engines_dir"), config::s(cfg, "engine_dir"))
}

pub(super) fn scan(cfg: &Value) -> Inventory {
    let source = source(cfg);
    let mut rows: Vec<_> = upgrade::installed_engines(&source.0)
        .into_iter()
        .filter(|(_, _, path)| sys::engine_binary(path).is_file())
        .filter_map(|(_, version, path)| Some((version, canonical_dir(&path)?)))
        .collect();
    let selected = config::active_engine_dir(cfg)
        .ok()
        .filter(|p| sys::engine_binary(p).is_file())
        .and_then(|p| canonical_dir(&p));
    if let Some(path) = selected
        .as_ref()
        .filter(|p| !rows.iter().any(|(_, r)| same_dir(r, p)))
    {
        rows.push(("Unknown version".into(), path.clone()));
    }
    Inventory {
        source,
        selected,
        rows,
    }
}

fn canonical_dir(path: &Path) -> Option<String> {
    directory_text(&path.canonicalize().ok()?)
        .ok()
        .map(str::to_owned)
}

pub(super) fn directory_text(path: &Path) -> Result<&str, &'static str> {
    path.to_str().ok_or("The Basalt path is not valid text.")
}

/// The spelling written to the shared config. canonicalize() adds a verbatim
/// prefix on Windows; drop it where the path stays absolute. Canonical Unix
/// paths never start with it.
pub(super) fn persisted_dir(path: &Path) -> Result<String, &'static str> {
    let text = directory_text(path)?;
    Ok(if text.starts_with(r"\\?\") {
        super::windows_display_path(text)
    } else {
        text.to_owned()
    })
}

pub(super) fn same_dir(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        super::windows_display_path(a).eq_ignore_ascii_case(&super::windows_display_path(b))
    } else {
        a == b
    }
}

pub(super) fn release_repo(cfg: &Value) -> String {
    let repo = config::s(cfg, "github_repo");
    if repo.is_empty() {
        config::DEFAULT_GITHUB_REPO.into()
    } else {
        repo
    }
}

pub(super) fn reviewed_release_config(path: &Path, reviewed_repo: &str) -> Result<Value, String> {
    let cfg = saved::load(path)?;
    if release_repo(&cfg) != reviewed_repo {
        return Err(
            "Release source changed on disk. Reload Settings and review the source again.".into(),
        );
    }
    Ok(cfg)
}

#[derive(Default)]
pub(super) struct Engine {
    pub inventory: Option<Inventory>,
    revision: u64,
    latest: Latest,
    running: Option<(server::DesktopOwner, Option<String>)>,
}

#[derive(Default)]
enum Latest {
    #[default]
    Unchecked,
    Checking,
    Available {
        repo: String,
        tag: String,
    },
    Failed(String),
}

impl Engine {
    pub fn reset_latest(&mut self) {
        self.revision += 1;
        self.latest = Latest::Unchecked;
    }

    pub fn receive_latest(&mut self, revision: u64, repo: String, result: Result<String, String>) {
        if revision == self.revision && matches!(self.latest, Latest::Checking) {
            self.latest = match result {
                Ok(tag) => Latest::Available { repo, tag },
                Err(e) => Latest::Failed(e),
            };
        }
    }

    pub fn receive_running(&mut self, owner: server::DesktopOwner, result: Option<String>) {
        if let Some((expected, value)) = &mut self.running {
            if expected == &owner {
                *value = result;
            }
        }
    }
    fn inventory_for(&self, cfg: &Value) -> Option<&Inventory> {
        self.inventory.as_ref().filter(|i| i.source == source(cfg))
    }
}

impl App {
    pub(super) fn engine_selection_matches(
        &self,
        snapshot: Option<&server::DesktopSnapshot>,
    ) -> Option<bool> {
        let running = snapshot?.engine_dir.as_deref()?;
        let selected = self.engine.inventory_for(&self.cfg)?.selected.as_deref()?;
        Some(same_dir(running, selected))
    }

    pub(super) fn check_latest(&mut self) {
        if matches!(self.engine.latest, Latest::Checking) {
            return;
        }
        let repo = release_repo(&self.cfg);
        let path = self.cfg_path.clone();
        self.engine.revision += 1;
        self.engine.latest = Latest::Checking;
        let revision = self.engine.revision;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                reviewed_release_config(&path, &repo)?;
                let r = releases::latest_release(&repo);
                reviewed_release_config(&path, &repo)?;
                let r = r?;
                let version = r.version.ok_or("The release did not report a version.")?;
                releases::select_asset(&r.assets, version, sys::platform_tag()?)
                    .ok_or("The latest release has no download for this platform.")?;
                Ok(r.tag)
            })();
            let _ = tx.send(Msg::Latest(revision, repo, result));
        });
    }

    pub(super) fn poll_running_version(&mut self) {
        if self.tab != Tab::Engine || self.process_job.is_some() {
            return;
        }
        let view = self.live.view(Instant::now());
        let Some(owner) = view.snapshot.and_then(|s| s.owner.as_ref()) else {
            return;
        };
        if view
            .snapshot
            .and_then(|s| s.health.as_ref())
            .is_some_and(|h| h.version.is_some())
            || self
                .engine
                .running
                .as_ref()
                .is_some_and(|(known, _)| known == owner)
        {
            return;
        }
        let owner = owner.clone();
        self.engine.running = Some((owner.clone(), None));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = server::desktop_running_version(&owner);
            let _ = tx.send(Msg::RunningVersion(Box::new(owner), result));
        });
    }

    pub(super) fn draw_engine(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = shell::Palette::of(ui);
        let view = self.live.view(Instant::now());
        let snapshot = view.snapshot;
        let owner = snapshot.and_then(|s| s.owner.as_ref());
        let version = snapshot
            .and_then(|s| s.health.as_ref())
            .and_then(|h| h.version.as_deref())
            .or_else(|| {
                let (seen, version) = self.engine.running.as_ref()?;
                (Some(seen) == owner)
                    .then_some(version.as_deref())
                    .flatten()
            });
        let live_dir = snapshot
            .filter(|s| s.owner.is_some())
            .and_then(|s| s.engine_dir.as_deref());
        let running = if snapshot.is_some_and(|s| s.can_start) {
            "Not running".to_owned()
        } else if owner.is_some() {
            version.unwrap_or("Version unknown").to_owned()
        } else if snapshot.and_then(|s| s.health.as_ref()).is_some() {
            format!("{} · External", version.unwrap_or("Unknown"))
        } else {
            format!("Unverified · {}", view.badge())
        };
        let inventory = self.engine.inventory_for(&self.cfg);
        let selected = inventory.and_then(|i| i.selected.as_deref());
        let next_version = inventory
            .and_then(|i| {
                i.rows
                    .iter()
                    .find(|(_, path)| selected.is_some_and(|s| same_dir(s, path)))
            })
            .map(|(version, _)| version.as_str());
        let next = next_version.unwrap_or(if inventory.is_some() {
            "No verified installation"
        } else {
            "Checking installation…"
        });
        let is_live = |path: &str| live_dir.is_some_and(|dir| same_dir(dir, path));
        let busy = self.busy.is_some();
        let repo = release_repo(&self.cfg);

        ui.heading("Engine");
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            let width = (ui.available_width() - 20.0) * 0.5;
            for (label, value) in [
                ("Running", running.as_str()),
                ("Selected for next start", next),
            ] {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        ui.label(RichText::new(label).weak());
                        ui.label(shell::heading(value, 20.0));
                    },
                );
                if label == "Running" {
                    ui.add_space(12.0);
                }
            }
        });
        if self.engine_selection_matches(snapshot) == Some(false) {
            ui.label(
                RichText::new("Pending · The running engine has not changed.").color(p.warning),
            );
        }
        ui.add_space(12.0);
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("engine-inventory")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(shell::heading("Installed versions", 17.0));
                if let Some(inventory) = inventory {
                    if inventory.rows.is_empty() {
                        ui.label(RichText::new("No Basalt versions installed.").weak());
                    }
                    for (version, path) in &inventory.rows {
                        ui.push_id(path, |ui| {
                            let selected = selected.is_some_and(|s| same_dir(s, path));
                            let live = is_live(path);
                            let state = match (live, selected) {
                                (true, true) => "Running · Next start",
                                (true, false) => "Running",
                                (false, true) => "Next start",
                                _ => "Installed",
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(shell::heading(version, 16.0));
                                ui.label(RichText::new(state).color(if live {
                                    p.ready
                                } else {
                                    p.muted
                                }));
                                let use_it = action_button(
                                    ui,
                                    "Use…",
                                    format!("Use Basalt {version} at {path}"),
                                    !busy
                                        && (!selected
                                            || (!live && !snapshot.is_some_and(|s| s.can_start))),
                                    p.action,
                                    60.0,
                                );
                                if use_it.clicked() {
                                    actions.push(Action::UseEngine(
                                        path.clone(),
                                        version.clone(),
                                        use_it.id,
                                    ));
                                }
                            });
                            let display = if cfg!(windows) {
                                super::windows_display_path(path)
                            } else {
                                path.clone()
                            };
                            exact_label(ui, RichText::new(display).weak().monospace());
                            ui.separator();
                        });
                    }
                } else {
                    ui.label("Checking installed versions…");
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(shell::heading("Latest release", 17.0));
                    shell::one_line(ui, RichText::new(&repo).weak(), &repo);
                });
                ui.horizontal_wrapped(|ui| {
                    let checking = matches!(self.engine.latest, Latest::Checking);
                    let check_label = if matches!(self.engine.latest, Latest::Failed(_)) {
                        "Retry check"
                    } else {
                        "Check latest"
                    };
                    if action_button(
                        ui,
                        check_label,
                        check_label,
                        !busy && !checking,
                        p.text,
                        0.0,
                    )
                    .clicked()
                    {
                        actions.push(Action::CheckLatest);
                    }
                    match &self.engine.latest {
                        Latest::Unchecked => {
                            ui.label(RichText::new("Not checked").weak());
                        }
                        Latest::Checking => {
                            ui.spinner();
                            ui.label("Checking…");
                        }
                        Latest::Failed(_) => {
                            ui.label(
                                RichText::new("Check failed · Latest unavailable").color(p.danger),
                            );
                        }
                        Latest::Available { repo, tag } => {
                            ui.label(shell::heading(tag, 15.0));
                            if action_button(
                                ui,
                                "Install",
                                format!("Install Basalt {tag} from {repo}"),
                                !busy,
                                p.action,
                                0.0,
                            )
                            .clicked()
                            {
                                actions.push(Action::Upgrade {
                                    repo: repo.clone(),
                                    tag: tag.clone(),
                                });
                            }
                        }
                    }
                });
                if let Latest::Failed(error) = &self.engine.latest {
                    ui.label(RichText::new(error).weak());
                }
                ui.add_space(9.0);
                ui.horizontal_wrapped(|ui| {
                    let tag = ui.label("Manual version tag");
                    let edit = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.s_install_version)
                                .desired_width(140.0)
                                .hint_text("e.g. v0.8.0"),
                        )
                        .labelled_by(tag.id);
                    p.focus_ring(ui, &edit);
                    let value = self.s_install_version.trim();
                    let valid = !value.is_empty()
                        && value.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+')
                        });
                    if action_button(
                        ui,
                        "Install tag",
                        format!("Install manual Basalt version tag from {repo}"),
                        !busy && valid,
                        p.text,
                        0.0,
                    )
                    .clicked()
                    {
                        actions.push(Action::Upgrade {
                            repo: repo.clone(),
                            tag: value.to_owned(),
                        });
                    }
                });
                ui.label(RichText::new("Installing a version does not restart Basalt.").weak());
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_latest_reply_cannot_replace_current_source_review() {
        let mut engine = Engine {
            latest: Latest::Checking,
            ..Default::default()
        };
        let previous = engine.revision;
        engine.reset_latest();
        engine.latest = Latest::Checking;
        engine.receive_latest(previous, "fixture/old".into(), Ok("v0.1.0".into()));
        assert!(matches!(engine.latest, Latest::Checking));
        engine.receive_latest(
            engine.revision,
            "fixture/current".into(),
            Ok("v0.2.0".into()),
        );
        assert!(matches!(engine.latest, Latest::Available { repo, tag }
            if repo == "fixture/current" && tag == "v0.2.0"));
    }
}
