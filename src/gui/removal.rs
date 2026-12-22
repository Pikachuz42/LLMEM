//! A reviewed removal is tied to a path, size and file identity, not a row index.
use super::{dialog, egui, models, saved, server, App, Instant, Msg, PathBuf};

impl App {
    pub(super) fn review_removal(&mut self, pack: String, opener: egui::Id) {
        if self.busy.is_some() || self.has_prompt() {
            return;
        }
        let view = self.live.view(Instant::now());
        if !view
            .snapshot
            .is_some_and(|s| s.can_start || (s.owner.is_some() && s.launch_pack.is_some()))
        {
            self.report_error(
                "The live model file could not be verified. No file was removed.".into(),
            );
            return;
        }
        let seen = view.target.clone();
        let path = self.cfg_path.clone();
        let tx = self.tx.clone();
        self.busy = Some("Checking pack".into());
        self.last_done_ok = None;
        self.job_log.clear();
        std::thread::spawn(move || {
            let result = (|| {
                let cfg = saved::load(&path)?;
                let pack = PathBuf::from(pack);
                let review = server::with_desktop_pack_guard(&seen, &cfg, |live| {
                    models::review_removal(&cfg, &pack, live)
                })?;
                Ok(dialog::Prompt {
                    opener,
                    value: review,
                })
            })();
            let _ = tx.send(Msg::RemovalReview(result));
        });
    }

    pub(super) fn draw_removal(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.removal_review else {
            return;
        };
        let review = &prompt.value;
        let choice = dialog::confirm(
            ctx,
            "Remove model pack?",
            |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&review.name).strong()).wrap());
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(review.path.display().to_string()).monospace(),
                    )
                    .wrap(),
                );
                ui.label(format!("Size: {} bytes", review.bytes));
                ui.label("This removes the file from disk. This cannot be undone.");
            },
            &[("Cancel", true, false), ("Remove file", true, true)],
        );
        if let Some(choice) = choice {
            let prompt = self.removal_review.take().unwrap();
            prompt.close(ctx);
            if choice != 1 {
                return;
            }
            let seen = self.live.view(Instant::now()).target.clone();
            let path = self.cfg_path.clone();
            self.start_job("Removing model pack", move |_| {
                let cfg = saved::load(&path)?;
                server::with_desktop_pack_guard(&seen, &cfg, |live| {
                    let current = saved::load(&path)?;
                    if server::DesktopTarget::from_config(&current)
                        != server::DesktopTarget::from_config(&cfg)
                    {
                        return Err(
                            "The configured endpoint changed. Review the removal again.".into()
                        );
                    }
                    models::remove_reviewed(&current, &prompt.value, live)
                })?;
                Ok(format!("Removed {}", prompt.value.name))
            });
        }
    }
}
