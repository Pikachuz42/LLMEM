//! A paused view owns its snapshot, independent of the worker's current tail.
use super::{config, egui, library::action_button, shell::Palette, App};
use egui::{Id, RichText, ScrollArea, TextEdit, TextStyle, Ui};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Logs {
    latest: Vec<String>,
    paused: Option<Vec<String>>,
    query: String,
    text: String,
    follow: bool,
    diagnostics: VecDeque<String>,
}

impl Logs {
    pub fn receive(&mut self, latest: Vec<String>) {
        if self.latest != latest {
            self.latest = latest;
            if self.paused.is_none() {
                self.refresh();
            }
        }
    }

    pub fn diagnostic(&mut self, error: String) {
        if self.diagnostics.back() == Some(&error) {
            return;
        }
        if self.diagnostics.len() == 12 {
            self.diagnostics.pop_front();
        }
        self.diagnostics.push_back(error);
    }

    fn pause(&mut self) {
        self.paused.get_or_insert_with(|| self.latest.clone());
        self.follow = false;
    }

    fn resume(&mut self) {
        self.paused = None;
        self.refresh();
        self.follow = true;
    }

    fn refresh(&mut self) {
        let query = self.query.trim().to_lowercase();
        let lines = self.paused.as_ref().unwrap_or(&self.latest);
        self.text = lines
            .iter()
            .filter(|line| query.is_empty() || line.to_lowercase().contains(&query))
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
    }
}

impl App {
    pub(super) fn draw_logs(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        ui.heading("Server log");
        let unavailable = !self.cfg_exists || self.cfg_error.is_some();
        if unavailable
            && action_button(
                ui,
                "Back to setup",
                "Back to configuration setup",
                true,
                p.text,
                0.0,
            )
            .clicked()
        {
            self.tab = super::Tab::Dashboard;
        }
        let logs = &mut self.logs;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let label = ui.label("Search");
            let search = ui
                .add(
                    TextEdit::singleline(&mut logs.query)
                        .id(Id::new("log-search"))
                        .hint_text("Filter lines")
                        .desired_width(155.0),
                )
                .labelled_by(label.id);
            p.focus_ring(ui, &search);
            if search.changed() {
                logs.refresh();
            }
            let paused = logs.paused.is_some();
            let pause = action_button(ui, "Pause", "Pause live logs", !paused, p.text, 0.0);
            let live = action_button(
                ui,
                "Return to live",
                "Return to live logs",
                paused,
                p.action,
                0.0,
            );
            if pause.clicked() {
                logs.pause();
                live.request_focus();
            }
            if live.clicked() {
                logs.resume();
                pause.request_focus();
            }
            ui.label(
                RichText::new(if paused { "Paused" } else { "Live" }).color(if paused {
                    p.warning
                } else {
                    p.ready
                }),
            );
        });
        if !logs.diagnostics.is_empty() {
            let fold = egui::CollapsingHeader::new("Recent diagnostics")
                .id_salt("log-diagnostics")
                .show(ui, |ui| {
                    ScrollArea::vertical().max_height(88.0).show(ui, |ui| {
                        for (i, error) in logs.diagnostics.iter().enumerate().rev() {
                            super::shell::selectable_note(
                                ui,
                                ("log-diagnostic", i),
                                error,
                                p.danger,
                            );
                        }
                    });
                });
            p.focus_ring(ui, &fold.header_response);
        }
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(p.field)
            .stroke(egui::Stroke::new(1.0_f32, p.edge))
            .corner_radius(5)
            .inner_margin(8)
            .show(ui, |ui| {
                let jump = std::mem::take(&mut logs.follow);
                ScrollArea::vertical()
                    .id_salt("server-tail")
                    .auto_shrink([false, false])
                    .stick_to_bottom(logs.paused.is_none())
                    .animated(!jump)
                    .show(ui, |ui| {
                        let lines = logs.paused.as_ref().unwrap_or(&logs.latest);
                        if lines.is_empty() {
                            ui.label(RichText::new("No server output yet.").weak())
                                .on_hover_text(config::log_path().display().to_string());
                        } else if logs.text.is_empty() && !logs.query.trim().is_empty() {
                            ui.label(RichText::new("No matching log lines.").weak());
                        } else {
                            // &str is an immutable egui TextBuffer: normal selection and clipboard, no edits.
                            let mut text = logs.text.as_str();
                            let edit = ui.add(
                                TextEdit::multiline(&mut text)
                                    .id(Id::new("server-log-text"))
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(1)
                                    .margin(4)
                                    .frame(false)
                                    .font(TextStyle::Monospace),
                            );
                            p.focus_ring(ui, &edit);
                        }
                        if jump {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::Logs;

    #[test]
    fn paused_search_uses_only_the_frozen_tail_until_resume() {
        let mut logs = Logs::default();
        logs.receive(vec!["MARK alpha".into(), "unrelated".into()]);
        logs.pause();
        logs.receive(vec!["MARK beta".into()]);
        logs.query = "mark".into();
        logs.refresh();
        assert_eq!(logs.text, "MARK alpha");
        logs.resume();
        assert_eq!(logs.text, "MARK beta");
        assert!(logs.follow);
        logs.query = "no match".into();
        logs.refresh();
        assert!(logs.text.is_empty() && !logs.latest.is_empty());
    }
}
