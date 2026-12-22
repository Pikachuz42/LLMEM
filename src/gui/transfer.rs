//! Model transfer review and the single, persistent transfer strip.
use super::{
    config, dialog, egui, library::size_label, models, saved, App, Duration, Instant, Msg, PathBuf,
};
use models::{DownloadMode, HfFile, PackDestination, PackInstall, PackInstallError, PackProgress};

pub(super) struct Review {
    pub repo: String,
    pub file: HfFile,
    pub destination: PackDestination,
}

pub(super) enum Event {
    Progress(PackProgress, Instant),
    Finished(Result<PackInstall, PackInstallError>),
}

pub(super) struct Transfer {
    name: String,
    bytes: u64,
    total: u64,
    sample: Option<(u64, Instant)>,
    rate: Option<u64>,
    verifying: bool,
    result: Option<Result<PackInstall, PackInstallError>>,
}

impl Transfer {
    fn new(file: &HfFile) -> Self {
        Self {
            name: file.name.clone(),
            total: file.size.unwrap_or(0),
            bytes: 0,
            sample: None,
            rate: None,
            verifying: false,
            result: None,
        }
    }

    pub fn running(&self) -> bool {
        self.result.is_none()
    }

    pub fn failure(&self) -> Option<&str> {
        match self.result.as_ref()?.as_ref().err()? {
            PackInstallError::ChecksumMismatch => Some("Checksum mismatch · No file published"),
            PackInstallError::Blocked(e) | PackInstallError::Failed(e) => Some(e),
        }
    }

    pub fn receive(&mut self, event: Event) {
        match event {
            Event::Progress(PackProgress::Bytes(bytes, total), time) => {
                self.bytes = bytes;
                self.total = total;
                let (previous, at) = *self.sample.get_or_insert((bytes, time));
                let interval = time.saturating_duration_since(at);
                if interval >= Duration::from_millis(250) && bytes > previous {
                    self.rate = Some(((bytes - previous) as f64 / interval.as_secs_f64()) as u64);
                    self.sample = Some((bytes, time));
                }
            }
            Event::Progress(PackProgress::Verifying(bytes), _) => {
                self.bytes = bytes;
                self.verifying = true;
            }
            Event::Finished(outcome) => self.result = Some(outcome),
        }
    }

    pub fn draw(&self, ui: &mut egui::Ui) {
        use egui::RichText;
        let p = super::shell::Palette::of(ui);
        let (status, color) = match &self.result {
            None if self.verifying => ("Checking file…".to_owned(), p.text),
            None if self.bytes == 0 => ("Preparing transfer…".to_owned(), p.text),
            None => ("Downloading".into(), p.text),
            Some(Ok(PackInstall::Verified { existing, .. })) => (
                if *existing {
                    "Existing file verified"
                } else {
                    "Downloaded and verified"
                }
                .into(),
                p.ready,
            ),
            Some(Ok(PackInstall::NoChecksum { existing, .. })) => (
                format!(
                    "{} · No published checksum; not verified",
                    if *existing {
                        "Existing file"
                    } else {
                        "Downloaded"
                    }
                ),
                p.warning,
            ),
            Some(Err(PackInstallError::ChecksumMismatch)) => {
                ("Checksum mismatch · No file published".into(), p.danger)
            }
            Some(Err(PackInstallError::Blocked(e) | PackInstallError::Failed(e))) => {
                (e.clone(), p.danger)
            }
        };
        ui.add(egui::Label::new(RichText::new(&self.name).strong()).truncate())
            .on_hover_text(&self.name);
        if self.failure().is_some() {
            super::shell::one_line(ui, RichText::new(&status).color(color), &status);
        }
        ui.horizontal_wrapped(|ui| {
            if self.failure().is_none() {
                ui.label(RichText::new(status).color(color));
            }
            ui.label(RichText::new(format!("{} / {} bytes", self.bytes, self.total)).weak());
            if let Some(rate) = self.rate.filter(|_| self.running() && !self.verifying) {
                ui.label(RichText::new(format!("{}/s", size_label(rate))).weak());
            }
        });
        if self.running() && self.total > 0 {
            ui.add(
                egui::ProgressBar::new((self.bytes as f32 / self.total as f32).clamp(0.0, 1.0))
                    .desired_height(4.0),
            );
        }
    }
}

impl App {
    pub(super) fn review_download(&mut self, repo: String, file: HfFile, opener: egui::Id) {
        if self.busy.is_some() || self.download_review.is_some() {
            return;
        }
        let config = self.cfg_path.clone();
        let tx = self.tx.clone();
        self.busy = Some("Checking destination".into());
        self.last_done_ok = None;
        self.job_log.clear();
        std::thread::spawn(move || {
            let result = (|| {
                let cfg = saved::load(&config)?;
                let dir = PathBuf::from(config::s(&cfg, "models_dir"));
                let destination = models::pack_destination(&dir, &file, models::available_space)?;
                Ok(dialog::Prompt {
                    opener,
                    value: Review {
                        repo,
                        file,
                        destination,
                    },
                })
            })();
            let _ = tx.send(Msg::DownloadReview(result));
        });
    }

    pub(super) fn draw_download_review(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.download_review else {
            return;
        };
        let Review {
            file, destination, ..
        } = &prompt.value;
        let verify = destination.mode == DownloadMode::VerifyExisting;
        let enabled = !matches!(destination.mode, DownloadMode::Blocked(_)) && self.busy.is_none();
        let measure = |n: Option<u64>| {
            n.map_or_else(
                || "Unknown".into(),
                |n| format!("{} ({n} bytes)", size_label(n)),
            )
        };
        let choice = dialog::confirm(
            ctx,
            if verify {
                "Verify existing pack?"
            } else {
                "Download model pack?"
            },
            |ui| {
                ui.label(egui::RichText::new(&file.name).strong());
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(destination.path.display().to_string()).monospace(),
                    )
                    .wrap(),
                );
                ui.label(format!("File size: {}", measure(file.size)));
                ui.label(format!(
                    "Destination free space: {}",
                    measure(destination.free)
                ));
                if let DownloadMode::Blocked(reason) = &destination.mode {
                    ui.label(
                        egui::RichText::new(reason).color(super::shell::Palette::of(ui).warning),
                    );
                } else if verify {
                    ui.label("Uses the existing file. No transfer or replacement.");
                }
                if file.sha256.is_none() {
                    ui.label("The source did not publish a checksum.");
                }
            },
            &[
                ("Cancel", true, false),
                (
                    if verify { "Verify file" } else { "Download" },
                    enabled,
                    false,
                ),
            ],
        );
        if let Some(choice) = choice {
            let prompt = self.download_review.take().unwrap();
            prompt.close(ctx);
            if choice == 1 && enabled {
                self.download(prompt.value);
            }
        }
    }

    fn download(&mut self, review: Review) {
        let path = self.cfg_path.clone();
        let tx = self.tx.clone();
        self.transfer = Some(Transfer::new(&review.file));
        self.busy = Some("Model transfer".into());
        self.last_done_ok = None;
        std::thread::spawn(move || {
            let result = (|| {
                let cfg = saved::load(&path).map_err(PackInstallError::Blocked)?;
                let dir = PathBuf::from(config::s(&cfg, "models_dir"));
                let url = models::resolve_url(&review.repo, &review.file.name);
                transfer_file(
                    &tx,
                    &dir,
                    &review.file,
                    &review.destination,
                    (&url, &models::desktop_pack_headers()),
                )
            })();
            let _ = tx.send(Msg::Transfer(Event::Finished(result)));
        });
    }
}

fn transfer_file(
    tx: &std::sync::mpsc::Sender<Msg>,
    dir: &std::path::Path,
    file: &HfFile,
    destination: &PackDestination,
    source: (&str, &[(String, String)]),
) -> Result<PackInstall, PackInstallError> {
    let mut sent = None::<Instant>;
    models::desktop_install_pack(
        dir,
        file,
        destination,
        source,
        models::available_space,
        |progress| {
            let now = Instant::now();
            if matches!(
                progress,
                PackProgress::Verifying(_) | PackProgress::Bytes(0, _)
            ) || sent.is_none_or(|at| now - at > Duration::from_millis(120))
                || matches!(progress, PackProgress::Bytes(n, t) if n == t)
            {
                let _ = tx.send(Msg::Transfer(Event::Progress(progress, now)));
                sent = Some(now);
            }
        },
    )
}
