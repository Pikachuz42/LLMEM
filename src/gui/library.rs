//! Models: installed packs and a searchable, explicitly loaded catalog.
use super::{config, egui, models, shell, Action, App, Instant, Msg, Phase};
use egui::{vec2, Align, Button, Label, Layout, Response, RichText, Ui};
use shell::{heading, Palette};
use std::path::Path;

pub(super) struct Inventory {
    source: (String, String),
    selected: Option<String>,
    rows: Vec<Pack>,
}

struct Pack {
    name: String,
    path: String,
    canonical: Option<String>,
    size: u64,
    selected: bool,
}

pub(super) fn source(cfg: &super::Value) -> (String, String) {
    (config::s(cfg, "models_dir"), config::s(cfg, "model_pack"))
}

pub(super) fn scan(cfg: &super::Value) -> Inventory {
    let source = source(cfg);
    let canonical = |path: &Path| super::server::resolve_desktop_pack(path).ok();
    let selected = config::model_path(cfg)
        .ok()
        .and_then(|path| canonical(&path));
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&source.0) {
        rows.extend(entries.flatten().filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.to_ascii_lowercase().ends_with(".basalt") {
                return None;
            }
            let path = entry.path();
            let meta = path.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let canonical = canonical(&path);
            Some(Pack {
                name,
                path: path.to_str()?.to_owned(),
                selected: same_pack(selected.as_deref(), canonical.as_deref()),
                canonical,
                size: meta.len(),
            })
        }));
        rows.sort_by(|a, b| a.name.cmp(&b.name));
    }
    Inventory {
        source,
        selected,
        rows,
    }
}

pub(super) fn same_pack(a: Option<&str>, b: Option<&str>) -> bool {
    a.zip(b).is_some_and(|(a, b)| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    })
}

fn installed_row_state(
    pack: &Pack,
    phase: Phase,
    launch_pack: Option<&str>,
    owned: bool,
    idle: bool,
) -> (&'static str, bool, bool) {
    let at_launch = same_pack(launch_pack, pack.canonical.as_deref());
    let protected = owned && at_launch;
    // A recorded pack can be Starting before it has a listener; all other
    // server phases need endpoint ownership to be attributed to this file.
    let pack_phase = (at_launch && (owned || phase == Phase::Starting)).then_some(phase);
    let status = match (pack_phase, pack.selected) {
        (Some(Phase::Ready), true) => "Live · Next start",
        (Some(Phase::Ready), false) => "In use",
        (Some(Phase::Starting), true) => "Starting\nNext start",
        (Some(Phase::Starting), false) => "Starting",
        (Some(Phase::Loading), true) => "Loading\nNext start",
        (Some(Phase::Loading), false) => "Loading",
        (Some(Phase::Failed), true) => "Failed\nNext start",
        (Some(Phase::Failed), false) => "Failed",
        (Some(Phase::Unavailable), true) => "Unavailable\nNext start",
        (Some(Phase::Unavailable), false) => "Unavailable",
        (_, true) => "Next start",
        _ => "Installed",
    };
    let can_use = !pack.selected || (!idle && !protected);
    let can_remove = (idle || (owned && launch_pack.is_some()))
        && pack.canonical.is_some()
        && !pack.selected
        && !protected;
    (status, can_use, can_remove)
}

#[derive(Default)]
pub(super) struct Library {
    discover: bool,
    query: String,
    generation: u64,
    catalog: Catalog,
}

#[derive(Default)]
enum Catalog {
    #[default]
    Idle,
    Loading,
    Loaded(Vec<models::RepoEntry>),
    Failed(String),
}

impl Library {
    pub fn reset(&mut self) {
        self.generation += 1;
        self.catalog = Catalog::Idle;
    }

    fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.catalog = Catalog::Loading;
        self.generation
    }

    pub fn receive(&mut self, request: u64, result: Result<Vec<models::RepoEntry>, String>) {
        if self.generation == request && matches!(self.catalog, Catalog::Loading) {
            self.catalog = match result {
                Ok(rows) => Catalog::Loaded(rows),
                Err(error) => Catalog::Failed(error),
            };
        }
    }
}

impl App {
    fn current_packs(&self) -> Option<&Inventory> {
        self.installed
            .as_ref()
            .filter(|inventory| inventory.source == source(&self.cfg))
    }

    pub(super) fn selected_pack(&self) -> Option<Option<&str>> {
        self.current_packs()
            .map(|inventory| inventory.selected.as_deref())
    }

    fn pack_inventory(&self) -> Option<&[Pack]> {
        self.current_packs()
            .map(|inventory| inventory.rows.as_slice())
    }

    pub(super) fn fetch_catalog(&mut self) {
        if matches!(self.library.catalog, Catalog::Loading) {
            return;
        }
        let author = config::s(&self.cfg, "hf_author");
        let generation = self.library.begin();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = models::hf_list_repos(&author, None).and_then(|mut groups| {
                for group in &mut groups {
                    group.files = models::hf_repo_files(&group.repo)?;
                }
                groups.retain(|group| !group.files.is_empty());
                Ok(groups)
            });
            let _ = tx.send(Msg::Remote(generation, result));
        });
    }

    pub(super) fn draw_models(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = Palette::of(ui);
        ui.heading("Models");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for (discover, name) in [(false, "Installed"), (true, "Discover")] {
                let r = ui.selectable_label(self.library.discover == discover, name);
                p.focus_ring(ui, &r);
                if r.clicked() {
                    self.library.discover = discover;
                }
            }
        });
        ui.add_space(10.0);
        if self.library.discover {
            self.draw_discover(ui, actions);
        } else {
            self.draw_installed(ui, actions);
        }
    }

    fn draw_discover(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = Palette::of(ui);
        let loading = matches!(self.library.catalog, Catalog::Loading);
        let button = match self.library.catalog {
            Catalog::Idle | Catalog::Loading => "Load catalog",
            Catalog::Loaded(_) => "Refresh",
            Catalog::Failed(_) => "Retry",
        };
        ui.horizontal_wrapped(|ui| {
            let search = ui.label("Search catalog");
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut self.library.query)
                        .id(egui::Id::new("catalog-search"))
                        .desired_width(200.0)
                        .hint_text("Model or filename"),
                )
                .labelled_by(search.id);
            p.focus_ring(ui, &field);
            if action_button(ui, button, button, !loading, p.text, 84.0).clicked() {
                actions.push(Action::FetchRemote);
            }
        });
        ui.add_space(8.0);
        let groups = match &self.library.catalog {
            Catalog::Idle => {
                ui.label(RichText::new("Load the Basalt pack catalog to browse models.").weak());
                return;
            }
            Catalog::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading catalog…");
                });
                return;
            }
            Catalog::Failed(error) => {
                ui.label(RichText::new("Could not load the catalog.").color(p.danger));
                ui.label(RichText::new(error).weak());
                return;
            }
            Catalog::Loaded(groups) => groups,
        };
        let query = self.library.query.trim().to_lowercase();
        let installed = self.pack_inventory();
        let wide = ui.available_width() >= 668.0;
        egui::ScrollArea::vertical()
            .id_salt("discover-packs")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut found = false;
                for group in groups {
                    let files = matching_files(group, &query);
                    if files.is_empty() {
                        continue;
                    }
                    if !found {
                        table_header(ui, wide, "File on disk");
                    }
                    found = true;
                    ui.add_space(9.0);
                    exact_label(ui, heading(&group.repo, 16.0));
                    for file in files {
                        let present = match installed {
                            Some(packs) if packs.iter().any(|pack| pack.name == file.name) => {
                                "Present"
                            }
                            Some(_) => "Not present",
                            None => "Checking…",
                        };
                        ui.push_id((&group.repo, &file.name), |ui| {
                            row(ui, wide, &file.name, file.size, present, |ui| {
                                let review = action_button(
                                    ui,
                                    "Review…",
                                    format!("Review download for {}", file.name),
                                    self.busy.is_none(),
                                    p.text,
                                    90.0,
                                );
                                if review.clicked() {
                                    actions.push(Action::ReviewDownload {
                                        repo: group.repo.clone(),
                                        file: file.clone(),
                                        opener: review.id,
                                    });
                                }
                            });
                        });
                    }
                }
                if !found {
                    ui.label(if groups.is_empty() {
                        "The catalog has no model packs."
                    } else {
                        "No model packs match this search."
                    });
                }
            });
    }

    fn draw_installed(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let inventory = self.pack_inventory();
        if inventory.is_none() && !config::s(&self.cfg, "models_dir").is_empty() {
            ui.label("Checking installed packs…");
            return;
        }
        let packs = inventory.unwrap_or_default();
        if packs.is_empty() {
            ui.label("No model packs installed.");
            ui.label(RichText::new("Find model packs in Discover.").weak());
            return;
        }
        let p = Palette::of(ui);
        let wide = ui.available_width() >= 668.0;
        let view = self.live.view(Instant::now());
        let idle = view.snapshot.is_some_and(|s| s.can_start);
        let owned = view.snapshot.is_some_and(|s| s.owner.is_some());
        let launch_pack = view.snapshot.and_then(|s| s.launch_pack.as_deref());
        if !(idle || owned && launch_pack.is_some()) {
            ui.label(RichText::new("Removal is unavailable until the live pack can be verified or the server is idle.").weak());
            ui.add_space(6.0);
        }
        egui::ScrollArea::vertical()
            .id_salt("installed-packs")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                table_header(ui, wide, "Selection");
                for pack in packs {
                    let (status, can_use, can_remove) =
                        installed_row_state(pack, view.phase, launch_pack, owned, idle);
                    ui.push_id(&pack.path, |ui| {
                        row(ui, wide, &pack.name, Some(pack.size), status, |ui| {
                            let enabled = self.busy.is_none();
                            let use_it = action_button(
                                ui,
                                "Use",
                                format!("Use {}", pack.name),
                                enabled && can_use,
                                p.action,
                                58.0,
                            );
                            if use_it.clicked() {
                                actions.push(Action::UsePack(pack.path.clone(), use_it.id));
                            }
                            ui.add_space(12.0);
                            let remove = action_button(
                                ui,
                                "Remove…",
                                format!("Remove {}", pack.name),
                                enabled && can_remove,
                                p.danger,
                                88.0,
                            );
                            if remove.clicked() {
                                actions.push(Action::RemovePack(pack.path.clone(), remove.id));
                            }
                        });
                    });
                }
            });
    }
}

fn matching_files<'a>(group: &'a models::RepoEntry, lower_query: &str) -> Vec<&'a models::HfFile> {
    let model_matches = group.repo.to_lowercase().contains(lower_query);
    group
        .files
        .iter()
        .filter(|file| model_matches || file.name.to_lowercase().contains(lower_query))
        .collect()
}

fn format_name(name: &str) -> &'static str {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    const FORMATS: [&str; 7] = ["NVFP4", "MXFP8", "BF16", "FP16", "FP32", "INT4", "INT8"];
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|part| {
            FORMATS
                .into_iter()
                .find(|format| part.eq_ignore_ascii_case(format))
        })
        .unwrap_or("Unknown")
}

pub(super) fn size_label(n: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;
    match n {
        n if n >= GIB => format!("{:.2} GiB", n as f64 / GIB as f64),
        n if n >= MIB => format!("{:.1} MiB", n as f64 / MIB as f64),
        n if n >= KIB => format!("{:.1} KiB", n as f64 / KIB as f64),
        n => format!("{n} B"),
    }
}

pub(super) fn exact_label(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> Response {
    ui.add(Label::new(text).wrap().selectable(true))
}

pub(super) fn action_button(
    ui: &mut Ui,
    label: &str,
    accessible: impl Into<String>,
    enabled: bool,
    color: egui::Color32,
    width: f32,
) -> Response {
    let r = ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).color(color)).min_size(vec2(width, 0.0)),
    );
    let accessible = accessible.into();
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), &accessible));
    Palette::of(ui).focus_ring(ui, &r);
    r
}

const FACT_WIDTHS: [f32; 4] = [78.0, 93.0, 108.0, 177.0];

fn cell(ui: &mut Ui, width: f32, draw: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        draw(ui);
    });
}

fn name_width(ui: &Ui) -> f32 {
    ui.available_width() - FACT_WIDTHS.iter().sum::<f32>() - 4.0 * ui.spacing().item_spacing.x - 8.0
}

fn table_header(ui: &mut Ui, wide: bool, status: &str) {
    if wide {
        let width = name_width(ui);
        ui.horizontal(|ui| {
            for (label, width) in ["Filename", "Format", "Size", status, "Actions"]
                .into_iter()
                .zip(std::iter::once(width).chain(FACT_WIDTHS))
            {
                cell(ui, width, |ui| {
                    ui.label(RichText::new(label).weak().small());
                });
            }
        });
    }
    ui.separator();
}

fn row(
    ui: &mut Ui,
    wide: bool,
    name: &str,
    bytes: Option<u64>,
    status: &str,
    buttons: impl FnOnce(&mut Ui),
) {
    let p = Palette::of(ui);
    let size = bytes.map_or_else(|| "Unknown".to_owned(), size_label);
    let state = RichText::new(status).color(if status == "Next start" {
        p.warning
    } else {
        p.muted
    });
    ui.add_space(3.0);
    if wide {
        let width = name_width(ui);
        ui.horizontal(|ui| {
            cell(ui, width, |ui| {
                exact_label(ui, name);
            });
            cell(ui, FACT_WIDTHS[0], |ui| {
                ui.label(RichText::new(format_name(name)).weak());
            });
            cell(ui, FACT_WIDTHS[1], |ui| {
                let r = ui.label(&size);
                if let Some(n) = bytes {
                    r.on_hover_text(format!("{n} bytes"));
                }
            });
            cell(ui, FACT_WIDTHS[2], |ui| {
                ui.label(state);
            });
            cell(ui, FACT_WIDTHS[3], |ui| {
                ui.horizontal(buttons);
            });
        });
    } else {
        exact_label(ui, name);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("Format: {}", format_name(name))).weak());
            let r = ui.label(format!("Size: {size}"));
            if let Some(n) = bytes {
                r.on_hover_text(format!("{n} bytes"));
            }
            ui.label(state);
            ui.add_space(9.0);
            buttons(ui);
        });
    }
    ui.add_space(3.0);
    ui.separator();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_row_needs_ready_health_to_claim_live() {
        let mut pack = Pack {
            name: "beta.basalt".into(),
            path: "beta.basalt".into(),
            canonical: Some("beta.basalt".into()),
            size: 4,
            selected: true,
        };
        let launch = Some("beta.basalt");
        for (phase, owned, status) in [
            (Phase::Failed, true, "Failed\nNext start"),
            (Phase::Loading, true, "Loading\nNext start"),
            (Phase::Unavailable, true, "Unavailable\nNext start"),
            (Phase::Starting, false, "Starting\nNext start"),
            (Phase::Ready, true, "Live · Next start"),
            (Phase::Ready, false, "Next start"),
        ] {
            assert_eq!(
                installed_row_state(&pack, phase, launch, owned, false),
                (status, !owned, false),
                "{phase:?}: the launch state and protection are independent of readiness",
            );
        }
        assert_eq!(
            installed_row_state(&pack, Phase::Ready, Some("alpha.basalt"), true, false),
            ("Next start", true, false),
        );

        // A failed or starting launch must still protect its pack without a saved selection.
        pack.selected = false;
        for (phase, owned, status) in [
            (Phase::Failed, true, "Failed"),
            (Phase::Starting, false, "Starting"),
            (Phase::Ready, true, "In use"),
            (Phase::Ready, false, "Installed"),
        ] {
            assert_eq!(
                installed_row_state(&pack, phase, launch, owned, false),
                (status, true, false),
                "{phase:?}: removal must not depend on the selection",
            );
        }
        assert_eq!(
            installed_row_state(&pack, Phase::Stopped, None, false, true),
            ("Installed", true, true),
        );
    }

    #[test]
    fn catalog_search_matches_model_or_variant_and_discards_late_replies() {
        let file = |name: &str| models::HfFile {
            name: name.into(),
            size: None,
            sha256: None,
        };
        let group = models::RepoEntry {
            repo: "fixture/Long model".into(),
            files: vec![
                file("long-name-NVFP4.basalt"),
                file("long-name-MXFP8.basalt"),
            ],
            ..Default::default()
        };
        assert_eq!(matching_files(&group, "long model").len(), 2);
        assert_eq!(
            matching_files(&group, "nVFp4".to_lowercase().as_str())[0].name,
            "long-name-NVFP4.basalt"
        );
        assert!(matching_files(&group, "not here").is_empty());
        assert_eq!(format_name("long-name-nvfp4.basalt"), "NVFP4");
        assert_eq!(format_name("generic.basalt"), "Unknown");
        let mut library = Library::default();
        assert!(!library.discover);
        let obsolete = library.begin();
        assert!(matches!(library.catalog, Catalog::Loading));
        library.reset();
        let current = library.begin();
        library.receive(current, Err("fixture unavailable".into()));
        library.receive(obsolete, Ok(vec![group.clone()]));
        assert!(matches!(&library.catalog, Catalog::Failed(e) if e == "fixture unavailable"));
        let retry = library.begin();
        library.receive(retry, Ok(vec![group]));
        assert!(matches!(&library.catalog, Catalog::Loaded(groups) if groups.len() == 1));
    }
}
