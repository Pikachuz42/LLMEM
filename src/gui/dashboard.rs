//! Direction A: live model, API, then secondary controls and diagnostics.
use super::{
    dashboard, egui, shell, sys, Action, App, DesktopTarget, Duration, Instant, Phase,
    ProcessAction, Tab,
};
use egui::{vec2, Align2, Color32, Frame, Id, RichText, Stroke, Ui};
use shell::{heading, Palette};

impl App {
    pub(super) fn draw_dashboard(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        egui::ScrollArea::vertical()
            .id_salt("dashboard-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(692.0));
                let p = Palette::of(ui);
                let now = Instant::now();
                let mut view = self.live.view(now);
                if matches!(
                    self.process_job,
                    Some(ProcessAction::Start | ProcessAction::Restart)
                ) {
                    view.phase = Phase::Starting;
                } else if self.process_failed
                    && matches!(view.phase, Phase::Stopped | Phase::Checking)
                {
                    view.phase = Phase::Failed;
                }
                if !shell::is_narrow(ui.ctx()) {
                    ui.label(heading("Dashboard", 19.0));
                    ui.add_space(22.0);
                }
                let snapshot = view.snapshot;
                let health = snapshot.and_then(|s| s.health.as_ref());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.label(heading(view.model(), 34.0));
                    let color = match view.phase {
                        Phase::Ready => p.ready,
                        Phase::Failed => p.danger,
                        Phase::Starting | Phase::Loading | Phase::Unavailable => p.warning,
                        _ => p.muted,
                    };
                    Frame::new()
                        .fill(p.panel)
                        .corner_radius(5)
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.label(heading(view.badge(), 14.0).color(color));
                        });
                });
                let context = health.and_then(|h| h.context);
                let info = context.map_or_else(
                    || "Basalt".to_owned(),
                    |n| format!("Basalt  ·  {n} token context"),
                );
                ui.label(RichText::new(info).color(p.muted));
                ui.add_space(18.0);

                let apis = view.apis();
                let mut copy = None;
                let setup_next = (view.phase == Phase::Stopped)
                    .then(|| self.next_setup_step())
                    .flatten();
                if let Some((addr, url)) = apis.first() {
                    let label = if addr.ip().is_loopback() {
                        "Local API"
                    } else {
                        "Network API"
                    };
                    ui.label(heading(label, 14.0));
                    if api_row(ui, p, "primary-api", url, self.copied.as_ref(), now, true) {
                        copy = Some(url.clone());
                    }
                } else {
                    let reason = snapshot.and_then(|s| s.reason.as_deref());
                    let line = match view.phase {
                        Phase::Checking => "Checking the configured API…",
                        Phase::Stopped => setup_next.map_or(
                            "Start Basalt to serve the saved model pack.",
                            |(step, _)| step,
                        ),
                        Phase::Starting => "Waiting for Basalt to answer.",
                        Phase::Loading => "The API is not ready to serve requests yet.",
                        Phase::Failed => {
                            reason.unwrap_or("The server action failed. Check Logs for details.")
                        }
                        Phase::Unavailable if view.expired => {
                            "The health check expired. Copy is unavailable until a fresh reply."
                        }
                        Phase::Unavailable => {
                            reason.unwrap_or("The endpoint did not report a ready model.")
                        }
                        Phase::Ready => "No verified API address.",
                    };
                    if matches!(view.phase, Phase::Unavailable | Phase::Failed) {
                        shell::one_line(ui, RichText::new(line).color(p.muted), line);
                    } else {
                        ui.label(RichText::new(line).color(p.muted));
                    }
                }

                let saved_target = DesktopTarget::from_config(&self.cfg);
                let pack = view.pending_pack(&self.cfg, self.selected_pack());
                let pending_api = *view.target != saved_target;
                let engine_matches = self.engine_selection_matches(snapshot);
                let engine_pending = engine_matches == Some(false);
                if pack.is_some() || pending_api || engine_pending {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(heading("Next start", 14.0).color(p.warning));
                        if let Some(pack) = &pack {
                            ui.label(RichText::new(format!("Pack: {pack}")).color(p.muted));
                        }
                        if saved_target.api != view.target.api {
                            ui.label(RichText::new("API:").color(p.muted));
                            ui.monospace(saved_target.api.label());
                        }
                        if saved_target.web != view.target.web {
                            ui.label(RichText::new("Web:").color(p.muted));
                            ui.monospace(
                                saved_target
                                    .web
                                    .as_ref()
                                    .map_or_else(|| "same as API".into(), |w| w.label()),
                            );
                        }
                        if engine_pending {
                            ui.label(RichText::new("Basalt selection changed").color(p.muted));
                        }
                    });
                }

                ui.add_space(12.0);
                let replay_known = snapshot.is_some_and(|s| {
                    s.replay_known(self.active_run.as_ref(), self.saved_options_hash)
                });
                let restart_ready = view.phase == Phase::Ready
                    && !pending_api
                    && engine_matches == Some(true)
                    && super::library::same_pack(
                        snapshot.and_then(|s| s.launch_pack.as_deref()),
                        self.selected_pack().flatten(),
                    )
                    && replay_known;
                ui.horizontal_wrapped(|ui| {
                    let enabled = self.busy.is_none();
                    if let Some(web) = snapshot.and_then(|s| s.web.as_ref()) {
                        if control(ui, p, "Open web UI", true, p.text) {
                            actions.push(Action::OpenUrl(web.clone()));
                        }
                    }
                    if snapshot.is_some_and(|s| s.owner.is_some()) {
                        if control(ui, p, "Restart", enabled && restart_ready, p.text) {
                            actions.push(Action::Process(ProcessAction::Restart));
                        }
                        if control(ui, p, "Stop", enabled, p.danger) {
                            actions.push(Action::Process(ProcessAction::Stop));
                        }
                    } else if let Some((_, destination)) = setup_next {
                        let label = match destination {
                            Tab::Engine => "Go to Engine",
                            Tab::Settings => "Go to Settings",
                            _ => "Go to Models",
                        };
                        if control(ui, p, label, enabled, p.text) {
                            self.tab = destination;
                        }
                    } else if snapshot.is_some_and(|s| s.can_start)
                        && matches!(view.phase, Phase::Stopped | Phase::Failed)
                        && control(ui, p, "Start server", enabled, p.text)
                    {
                        actions.push(Action::Process(ProcessAction::Start));
                    }
                    if matches!(
                        view.phase,
                        Phase::Starting | Phase::Loading | Phase::Unavailable | Phase::Failed
                    ) {
                        if matches!(view.phase, Phase::Starting | Phase::Loading) {
                            if let Some(elapsed) = snapshot.and_then(|s| s.elapsed).or(view.elapsed)
                            {
                                ui.label(
                                    RichText::new(format!("{}s elapsed", elapsed.as_secs()))
                                        .color(p.muted),
                                );
                            }
                            if let Some(stage) = health.and_then(|h| h.stage.as_deref()) {
                                ui.label(stage);
                            }
                            if let Some(percent) = health.and_then(|h| h.percent) {
                                ui.label(format!("{percent}%"));
                            }
                        }
                        let logs = ui.link("View logs");
                        p.focus_ring(ui, &logs);
                        if logs.clicked() {
                            self.tab = Tab::Logs;
                        }
                    }
                });
                if view.badge() == "Ready · External" {
                    ui.label(
                        RichText::new("Managed outside LLMEM. Process controls are unavailable.")
                            .color(p.muted),
                    );
                } else if view.phase == Phase::Ready
                    && snapshot.is_some_and(|s| s.owner.is_some())
                    && !replay_known
                {
                    ui.label(
                        RichText::new(super::server::DESKTOP_REPLAY_UNAVAILABLE).color(p.muted),
                    );
                } else if snapshot.is_some_and(|s| s.owner.is_some())
                    && (pending_api || pack.is_some() || engine_pending)
                {
                    ui.label(
                        RichText::new("Pending selections won’t apply while Basalt is running.")
                            .color(p.muted),
                    );
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                let gpu = self
                    .gpu
                    .as_ref()
                    .filter(|(at, _)| now.saturating_duration_since(*at) < Duration::from_secs(10))
                    .map(|(_, g)| g);
                gpu_row(ui, p, gpu);
                ui.add_space(13.0);
                ui.separator();
                let fold = egui::CollapsingHeader::new("Network addresses and server details")
                    .id_salt("live-details")
                    .show(ui, |ui| {
                        for (addr, url) in apis.iter().skip(1) {
                            ui.push_id(addr, |ui| {
                                ui.label(
                                    RichText::new(if addr.ip().is_loopback() {
                                        "Local API"
                                    } else {
                                        "Network API"
                                    })
                                    .weak(),
                                );
                                if api_row(
                                    ui,
                                    p,
                                    (*addr, "network-api"),
                                    url,
                                    self.copied.as_ref(),
                                    now,
                                    false,
                                ) {
                                    copy = Some(url.clone());
                                }
                            });
                        }
                        let web = snapshot.and_then(|s| s.web.as_deref());
                        fact(ui, "Web UI", web.unwrap_or("Not verified"));
                        fact(ui, "Observed listener", &view.target.api.label());
                        if let Some(path) = snapshot.and_then(|s| s.launch_pack.as_deref()) {
                            fact(ui, "Pack at launch", path);
                        }
                        if let Some(path) = snapshot.and_then(|s| s.engine_dir.as_deref()) {
                            fact(ui, "Basalt directory", path);
                        }
                        fact(ui, "Configuration", &self.cfg_path.to_string_lossy());
                    });
                p.focus_ring(ui, &fold.header_response);
                if let Some(url) = copy {
                    ui.ctx().copy_text(url.clone());
                    self.copied = Some((url, now));
                }
            });
    }
}

fn fact(ui: &mut Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).weak());
    ui.add(
        egui::Label::new(RichText::new(value).monospace())
            .wrap()
            .selectable(true),
    );
    ui.add_space(3.0);
}

fn api_row(
    ui: &mut Ui,
    p: Palette,
    salt: impl std::hash::Hash,
    url: &str,
    copied: Option<&(String, Instant)>,
    now: Instant,
    primary: bool,
) -> bool {
    let id = Id::new(salt);
    let width = ui.available_width();
    let column = width < 380.0;
    let button_width = 108.0;
    let field_width = if column {
        width
    } else {
        width - button_width - ui.spacing().item_spacing.x
    };
    let content = |ui: &mut Ui| {
        let mut selectable = url;
        let field = ui.add(
            egui::TextEdit::singleline(&mut selectable)
                .id(id.with("address"))
                .font(egui::TextStyle::Monospace)
                .margin(egui::Margin::symmetric(11, 8))
                .desired_width(field_width - 24.0)
                .min_size(vec2(field_width, 40.0)),
        );
        p.focus_ring(ui, &field);
        let (_, rect) = ui.allocate_space(vec2(button_width, 40.0));
        let response = ui.interact(rect, id.with("copy"), egui::Sense::click());
        let copied = copied.is_some_and(|(value, at)| {
            value == url && now.saturating_duration_since(*at) < Duration::from_millis(1600)
        });
        let label = if copied { "Copied" } else { "Copy API" };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let fill = if primary { p.action } else { p.panel };
        let ink = if primary { p.on_action } else { p.text };
        ui.painter().rect(
            rect,
            5,
            fill,
            Stroke::new(1.0_f32, if response.hovered() { ink } else { fill }),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(15.0),
            ink,
        );
        p.focus_ring(ui, &response);
        response.clicked()
    };
    if column {
        ui.vertical(content).inner
    } else {
        ui.horizontal(content).inner
    }
}

fn control(ui: &mut Ui, p: Palette, label: &str, enabled: bool, color: Color32) -> bool {
    let r = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(color)),
    );
    p.focus_ring(ui, &r);
    r.clicked()
}

pub(super) fn gpu_readings(gpu: Option<&sys::Gpu>) -> [String; 4] {
    let amount = |n: Option<f64>| {
        n.filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| format!("{:.1}", n / 1024.0))
    };
    let vram = match (
        amount(gpu.and_then(|g| g.vram_used_mib)),
        amount(gpu.and_then(|g| g.vram_total_mib)),
    ) {
        (None, None) => "Unknown".into(),
        (used, total) => format!(
            "{} / {} GiB",
            used.as_deref().unwrap_or("?"),
            total.as_deref().unwrap_or("?")
        ),
    };
    let value = |n: Option<f64>, unit| {
        n.filter(|x| x.is_finite())
            .map_or_else(|| "Unknown".to_owned(), |n| format!("{n:.0}{unit}"))
    };
    [
        vram,
        value(gpu.and_then(|g| g.util_pct), "%"),
        value(gpu.and_then(|g| g.temp_c), " °C"),
        value(gpu.and_then(|g| g.power_w), " W"),
    ]
}

fn gpu_row(ui: &mut Ui, p: Palette, gpu: Option<&sys::Gpu>) {
    ui.label(heading(
        gpu.map(|g| g.name.as_str())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("GPU"),
        15.0,
    ));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(22.0, 9.0);
        for (label, text) in ["VRAM", "GPU load", "Temperature", "Power"]
            .into_iter()
            .zip(dashboard::gpu_readings(gpu))
        {
            ui.vertical(|ui| {
                ui.set_min_width(if label == "VRAM" { 138.0 } else { 90.0 });
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(label).color(p.muted).small());
                ui.label(heading(text, 15.0));
            });
        }
    });
}
