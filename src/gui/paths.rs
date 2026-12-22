//! Filesystem probes and an in-window picker. Only workers touch the directories.
use super::{
    config, dialog, egui, library::action_button, shell::Palette, sys, Msg, Sender, Value,
};
use egui::{Id, Key, Modifiers, RichText};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
pub(super) enum Field {
    SetupEngines,
    SetupModels,
    Engines,
    Engine,
    Models,
    Pack,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Self::SetupEngines | Self::Engines => "Engines directory",
            Self::SetupModels | Self::Models => "Models directory",
            Self::Engine => "Engine directory",
            Self::Pack => "Model pack",
        }
    }
}

pub(super) const KEYS: [&str; 4] = ["engines_dir", "engine_dir", "models_dir", "model_pack"];

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Paths {
    pub values: [String; 4],
    pub setup: bool,
}

impl Paths {
    pub fn saved(cfg: &Value) -> Self {
        Self {
            values: KEYS.map(|key| config::s(cfg, key)),
            setup: false,
        }
    }

    pub fn review(&self) -> Check {
        let [engines, engine, models, pack] = self.values.each_ref().map(|s| s.trim());
        let mut errors: [Option<String>; 4] = Default::default();
        for (i, value) in [(0, engines), (2, models)] {
            errors[i] = if value.is_empty() {
                self.setup.then(|| "Choose a directory.".into())
            } else {
                directory(Path::new(value)).err()
            };
        }
        if !engine.is_empty() {
            errors[1] = match directory(Path::new(engine)) {
                Err(e) => Some(e),
                Ok(true) if sys::engine_binary(Path::new(engine)).is_file() => None,
                _ => Some("Choose a directory containing the Basalt executable.".into()),
            };
        }
        let direct_engine =
            self.setup && !engines.is_empty() && sys::engine_binary(Path::new(engines)).is_file();
        let has_engine = if !engine.is_empty() {
            errors[1].is_none()
        } else {
            direct_engine
                || super::upgrade::installed_engines(engines)
                    .first()
                    .is_some_and(|(_, _, path)| sys::engine_binary(path).is_file())
        };
        let pack_ready = !pack.is_empty() && Path::new(models).join(pack).is_file();
        if !pack.is_empty() && !pack_ready {
            errors[3] = Some("Choose an existing model pack.".into());
        }
        let has_packs = || {
            !models.is_empty()
                && fs::read_dir(models).is_ok_and(|rows| {
                    rows.flatten()
                        .any(|e| pack_name(&e.path()) && e.path().is_file())
                })
        };
        let next = if !self.setup
            && !has_engine
            && (engines.is_empty() || errors[0].is_some() || errors[1].is_some())
        {
            Some(("Set a Basalt directory in Settings.", super::Tab::Settings))
        } else if !has_engine {
            Some(("Install or select Basalt in Engine.", super::Tab::Engine))
        } else if pack_ready {
            None
        } else if !self.setup && (models.is_empty() || errors[2].is_some()) {
            Some((
                "Set the models directory in Settings.",
                super::Tab::Settings,
            ))
        } else if has_packs() {
            Some(("Choose a model pack in Models.", super::Tab::Models))
        } else {
            Some(("Add a model pack in Models.", super::Tab::Models))
        };
        Check {
            paths: self.clone(),
            errors,
            next,
            direct_engine,
        }
    }
}

pub(super) struct Check {
    pub paths: Paths,
    pub errors: [Option<String>; 4],
    pub next: Option<(&'static str, super::Tab)>,
    pub direct_engine: bool,
}

fn pack_name(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("basalt"))
}

/// Missing storage directories are fine, unlike files, broken links, or an
/// inaccessible ancestor. Install/import can create missing directories later.
pub(super) fn directory(path: &Path) -> Result<bool, String> {
    let path = std::path::absolute(path).map_err(|_| "Enter a valid directory path.")?;
    let mut exists = true;
    for candidate in path.ancestors() {
        match fs::symlink_metadata(candidate) {
            Ok(meta) => {
                if !(meta.is_dir() || (meta.is_symlink() && candidate.is_dir())) {
                    return Err("This path points to a file or a broken directory link.".into());
                }
                fs::read_dir(candidate).map_err(|e| format!("Cannot read this directory: {e}"))?;
                return Ok(exists);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => exists = false,
            Err(e) => return Err(format!("Cannot access this directory: {e}")),
        }
    }
    Err("Enter a valid directory path.".into())
}

struct Entry {
    name: String,
    path: PathBuf,
    directory: bool,
}

pub(super) struct Listing {
    at: PathBuf,
    entries: Vec<Entry>,
    error: Option<String>,
}

impl Listing {
    fn read(path: PathBuf, files: bool) -> Self {
        let mut entries = Vec::new();
        let result = (|| {
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                let Some(name) = entry.file_name().into_string().ok() else {
                    continue;
                };
                let file = entry.path();
                let directory = file.is_dir();
                if directory || (files && pack_name(&file) && file.is_file()) {
                    entries.push(Entry {
                        name,
                        path: file,
                        directory,
                    });
                }
            }
            Ok::<_, std::io::Error>(())
        })();
        entries.sort_by(|a, b| (!a.directory, &a.name).cmp(&(!b.directory, &b.name)));
        Self {
            at: path,
            entries,
            error: result
                .err()
                .map(|e| format!("Cannot list this directory: {e}")),
        }
    }
}

pub(super) struct Picker {
    opener: Id,
    field: Field,
    request: u64,
    listing: Option<Listing>,
    selected: usize,
}

impl Picker {
    pub fn open(field: Field, opener: Id, request: u64, start: PathBuf, tx: &Sender<Msg>) -> Self {
        let mut picker = Self {
            opener,
            field,
            request,
            listing: None,
            selected: 0,
        };
        picker.read(start, tx, true);
        picker
    }

    fn read(&mut self, path: PathBuf, tx: &Sender<Msg>, initial: bool) {
        self.listing = None;
        self.selected = 0;
        let request = self.request;
        let files = matches!(self.field, Field::Pack);
        let tx = tx.clone();
        std::thread::spawn(move || {
            let path = std::path::absolute(path).unwrap_or_else(|_| config::home());
            let at = if initial {
                path.ancestors()
                    .find(|p| p.is_dir())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(config::home)
            } else {
                path
            };
            let _ = tx.send(Msg::Directory(request, Listing::read(at, files)));
        });
    }

    pub fn receive(&mut self, request: u64, listing: Listing) {
        if self.request == request {
            self.listing = Some(listing);
        }
    }

    /// Up, the list, and the two footer actions form one focus cycle. The
    /// list itself is one tab stop; arrows move through rows without tabbing
    /// through an entire directory.
    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        tx: &Sender<Msg>,
    ) -> Option<(Field, Option<String>)> {
        let mut open = None;
        let mut picked = None;
        let mut cancel = false;
        let modal = egui::Modal::new(Id::new("directory-picker")).show(ctx, |ui| {
            let p = Palette::of(ui);
            ui.set_width((ctx.screen_rect().width() - 64.0).min(500.0));
            ui.heading(format!("Browse · {}", self.field.label()));
            let path = if let Some(listing) = &self.listing {
                Some(super::shell::path_line(
                    ui,
                    Id::new("browse-path"),
                    &listing.at.to_string_lossy(),
                ))
            } else {
                ui.label("Reading directory…");
                None
            };
            let parent = self.listing.as_ref().and_then(|l| l.at.parent());
            let up = action_button(
                ui,
                "Up one level",
                "Up one level",
                parent.is_some(),
                p.text,
                0.0,
            );
            if up.clicked() {
                open = parent.map(Path::to_path_buf);
            }
            let list_id = Id::new("picker-entries");
            let entries = self
                .listing
                .as_ref()
                .map_or(&[][..], |l| l.entries.as_slice());
            let mut reveal = false;
            if !entries.is_empty() && ctx.memory(|m| m.has_focus(list_id)) {
                ctx.input_mut(|i| {
                    let old = self.selected;
                    if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                        self.selected = (self.selected + 1).min(entries.len() - 1);
                    } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                        self.selected = self.selected.saturating_sub(1);
                    }
                    reveal = self.selected != old;
                    if i.consume_key(Modifiers::NONE, Key::Enter)
                        && entries[self.selected].directory
                    {
                        open = Some(entries[self.selected].path.clone());
                    }
                });
            }
            let rows = egui::ScrollArea::vertical()
                .id_salt("picker-scroll")
                .max_height((ctx.screen_rect().height() - 250.0).clamp(65.0, 260.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(message) = self.listing.as_ref().and_then(|l| l.error.as_ref()) {
                        ui.colored_label(p.danger, message);
                    } else if self.listing.is_some() && entries.is_empty() {
                        ui.label(RichText::new("No entries to show.").weak());
                    }
                    for (idx, entry) in entries.iter().enumerate() {
                        let prefix = if entry.directory { "Folder · " } else { "" };
                        let label = format!("{prefix}{}", entry.name);
                        let selected = idx == self.selected;
                        // A single keyboard focus target owns the list. Pointer rows
                        // remain normal clickable widgets without adding tab stops.
                        let r = ui.add(
                            egui::Button::new(label)
                                .selected(selected)
                                .wrap()
                                .sense(
                                    egui::Sense::click() - egui::Sense::focusable_noninteractive(),
                                )
                                .min_size(egui::vec2(ui.available_width(), 0.0)),
                        );
                        if selected && reveal {
                            r.scroll_to_me(None);
                        }
                        if r.clicked() {
                            self.selected = idx;
                            ctx.memory_mut(|m| m.request_focus(list_id));
                            if entry.directory {
                                open = Some(entry.path.clone());
                            }
                        }
                    }
                });
            let list = ui.interact(
                rows.inner_rect,
                list_id,
                if entries.is_empty() {
                    egui::Sense::hover()
                } else {
                    egui::Sense::focusable_noninteractive()
                },
            );
            p.focus_ring(ui, &list);
            ui.add_space(5.0);
            let file = entries.get(self.selected).filter(|e| !e.directory);
            let choice = if matches!(self.field, Field::Pack) {
                file.map(|e| &e.path)
            } else {
                self.listing
                    .as_ref()
                    .filter(|l| l.error.is_none())
                    .map(|l| &l.at)
            }
            .and_then(|path| path.to_str());
            let (back, accept) = ui
                .horizontal_wrapped(|ui| {
                    (
                        action_button(ui, "Cancel", "Cancel browse", true, p.text, 0.0),
                        action_button(
                            ui,
                            if matches!(self.field, Field::Pack) {
                                "Use selected pack"
                            } else {
                                "Use this folder"
                            },
                            "Use selection",
                            choice.is_some(),
                            p.action,
                            0.0,
                        ),
                    )
                })
                .inner;
            let mut focus = vec![&back, &up, &list];
            focus.extend(path.as_ref());
            focus.push(&accept);
            dialog::cycle_focus(ui, &focus, false);
            cancel = back.clicked();
            if accept.clicked() {
                picked = choice.map(str::to_owned);
            }
        });
        if cancel || modal.should_close() || picked.is_some() {
            dialog::return_focus(ctx, self.opener);
            return Some((self.field, picked));
        }
        if let Some(path) = open {
            self.read(path, tx, false);
        }
        None
    }
}
