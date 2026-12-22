//! Consent and health-confirmed model/engine transitions. Nothing retries implicitly.
use super::{
    dialog, egui, library::action_button, saved, server, shell, sys, App, Instant, Msg, Phase,
    ProcessAction, Tab,
};
use server::{DesktopOwner, DesktopRestore, DesktopRun, DesktopSelection};

pub(super) struct SelectionPrompt {
    selection: DesktopSelection,
    label: String,
    live_model: String,
    confirmed_model: Option<String>,
    owner: Option<DesktopOwner>,
}

pub(super) struct Attempt {
    description: String,
    restore: Option<DesktopRestore>,
    result: Result<DesktopRun, String>,
}

impl Attempt {
    pub fn replacement(
        description: String,
        (restore, result): (Option<DesktopRestore>, Result<DesktopRun, String>),
    ) -> Self {
        Self {
            description,
            restore,
            result,
        }
    }
}

#[derive(Clone)]
pub(super) struct PendingReady {
    description: String,
    identity: sys::ProcessIdentity,
}

pub(super) enum Transition {
    Working(String),
    Waiting {
        pending: PendingReady,
        restore: Option<DesktopRestore>,
        began: Instant,
    },
    Failed {
        error: String,
        restore: Option<DesktopRestore>,
        // Only failures after launch can be superseded by health from that replacement.
        pending: Option<PendingReady>,
    },
    Ready(String),
}

impl App {
    pub(super) fn choose_selection(
        &mut self,
        selection: DesktopSelection,
        label: String,
        opener: egui::Id,
    ) {
        if self.busy.is_some() || self.has_prompt() {
            return;
        }
        let view = self.live.view(Instant::now());
        if view.snapshot.is_some_and(|s| s.can_start) {
            self.defer(selection);
            return;
        }
        let owner = view
            .snapshot
            .filter(|s| s.phase == Phase::Ready)
            .and_then(|s| s.owner.clone());
        self.selection_prompt = Some(dialog::Prompt {
            opener,
            value: SelectionPrompt {
                selection,
                label,
                live_model: view.model().to_owned(),
                confirmed_model: view.snapshot.and_then(|s| s.health.as_ref()?.model.clone()),
                owner,
            },
        });
    }

    pub(super) fn defer(&mut self, selection: DesktopSelection) {
        let path = self.cfg_path.clone();
        self.start_job("Saving selection", move |tx| {
            saved::select(&tx, &path, &selection)?;
            Ok("Selected for next start".into())
        });
    }

    pub(super) fn draw_selection_prompt(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.selection_prompt else {
            return;
        };
        let selection = &prompt.value;
        let view = self.live.view(Instant::now());
        let unchanged = selection.owner.as_ref().is_some_and(|owner| {
            view.phase == Phase::Ready
                && view.model() == selection.live_model
                && view.snapshot.and_then(|s| s.owner.as_ref()) == Some(owner)
        });
        let can_restart = unchanged
            && view
                .snapshot
                .is_some_and(|s| s.replay_known(self.active_run.as_ref(), self.saved_options_hash));
        let choice = dialog::confirm(
            ctx,
            "Use this selection?",
            |ui| {
                ui.label(egui::RichText::new(&selection.label).strong());
                if can_restart {
                    ui.label(format!(
                        "Switch and restart interrupts {}. Other pending settings stay pending.",
                        selection.live_model
                    ));
                } else if view.phase == Phase::Ready
                    && view.snapshot.is_some_and(|s| s.owner.is_none())
                {
                    ui.label(format!(
                        "{} is managed outside LLMEM. Only a next-start selection is available.",
                        selection.live_model
                    ));
                } else if unchanged {
                    ui.label(server::DESKTOP_REPLAY_UNAVAILABLE);
                } else {
                    ui.label("The live launch cannot be safely replayed right now. Use this selection on the next start instead.");
                }
            },
            &[
                ("Cancel", true, false),
                ("Use on next start", true, false),
                ("Switch and restart", can_restart, false),
            ],
        );
        if let Some(choice) = choice {
            let prompt = self.selection_prompt.take().unwrap();
            prompt.close(ctx);
            match choice {
                1 => self.defer(prompt.value.selection),
                2 if can_restart => self.switch_selection(prompt.value),
                _ => {}
            }
        }
    }

    fn switch_selection(&mut self, choice: SelectionPrompt) {
        let Some(owner) = choice.owner else { return };
        let path = self.cfg_path.clone();
        let remembered = self.active_run.clone();
        let tx = self.tx.clone();
        let description = format!("Switch to {}", choice.label);
        self.begin_transition(description.clone());
        std::thread::spawn(move || {
            let outcome = match saved::versioned(&path) {
                Ok((cfg, revision)) => server::desktop_switch(
                    &owner,
                    remembered,
                    &cfg,
                    &choice.selection,
                    choice.confirmed_model.as_deref(),
                    || {
                        saved::preflight(&path)?;
                        saved::verify(&path, revision)
                    },
                    || saved::select_checked(&tx, &path, &choice.selection, Some(revision)),
                ),
                Err(error) => (None, Err(error)),
            };
            let _ = tx.send(Msg::Attempt(Box::new(Attempt::replacement(
                description,
                outcome,
            ))));
        });
    }

    fn restore_previous(&mut self) {
        if self.busy.is_some() || self.has_prompt() {
            return;
        }
        let Some(Transition::Failed {
            restore: Some(restore),
            ..
        }) = &self.transition
        else {
            return;
        };
        let view = self.live.view(Instant::now());
        if !view.snapshot.is_some_and(|s| s.can_start) {
            return;
        }
        let seen = view.target.clone();
        let restore = restore.clone();
        let path = self.cfg_path.clone();
        let tx = self.tx.clone();
        let description = format!("Restore {}", restore.name());
        self.begin_transition(description.clone());
        std::thread::spawn(move || {
            let result = server::desktop_restore(&restore, &seen, || {
                if let Some(selection) = &restore.selection {
                    saved::select(&tx, &path, selection)?;
                }
                Ok(())
            });
            let _ = tx.send(Msg::Attempt(Box::new(Attempt {
                description,
                restore: Some(restore),
                result,
            })));
        });
    }

    pub(super) fn begin_transition(&mut self, label: String) {
        self.process_job = Some(ProcessAction::Restart);
        self.busy = Some(label.clone());
        self.transition = Some(Transition::Working(label));
        self.last_done_ok = None;
        self.job_log.clear();
        self.process_failed = false;
        self.live.invalidate();
        self.copied = None;
    }

    pub(super) fn receive_attempt(&mut self, attempt: Attempt) {
        let Attempt {
            description,
            restore,
            result,
        } = attempt;
        self.process_job = None;
        self.live.invalidate();
        self.next_poll = Instant::now();
        match result {
            Ok(run) => {
                let pending = PendingReady {
                    description,
                    identity: run.identity().clone(),
                };
                self.remember_launch(run);
                self.transition = Some(Transition::Waiting {
                    pending,
                    restore,
                    began: self.next_poll,
                });
            }
            Err(error) => {
                self.fail_transition(format!("{description} failed: {error}"), restore, None)
            }
        }
    }

    fn fail_transition(
        &mut self,
        error: String,
        restore: Option<DesktopRestore>,
        pending: Option<PendingReady>,
    ) {
        self.busy = None;
        self.process_failed = true;
        self.logs.diagnostic(error.clone());
        self.transition = Some(Transition::Failed {
            error,
            restore,
            pending,
        });
    }

    pub(super) fn settle_transition(&mut self, now: Instant) {
        let (pending, waiting) = match &self.transition {
            Some(Transition::Waiting {
                pending,
                restore,
                began,
            }) => (pending, Some((restore, *began))),
            Some(Transition::Failed {
                pending: Some(pending),
                ..
            }) => (pending, None),
            _ => return,
        };
        let Some(run) = self
            .active_run
            .as_ref()
            .filter(|run| run.identity() == &pending.identity)
        else {
            return;
        };
        let view = self.live.view(now);
        let owned = view.snapshot.filter(|s| run.matches(s));
        let expected = run.expected_model();
        let model_matches = expected.is_some()
            && owned
                .filter(|s| s.phase == Phase::Ready)
                .and_then(|s| s.health.as_ref())
                .is_some_and(|h| h.model.as_deref() == expected);
        // Even a valid poll may be queued when its process exits. Do not consume
        // the recovery recipe based on cached ownership alone.
        if model_matches && run.identity().is_current() {
            // Late health must not release a separate job begun after the failure.
            if waiting.is_some() {
                self.busy = None;
            }
            self.process_failed = false;
            self.transition = Some(Transition::Ready(format!(
                "{} complete · Verified with live health",
                pending.description
            )));
            return;
        }

        let Some((restore, began)) = waiting else {
            return;
        };
        let reason = if let Some(snapshot) = owned {
            match snapshot.phase {
                Phase::Ready if model_matches => {
                    Some("The new Basalt process could not be verified after its Ready reply.".into())
                }
                Phase::Ready if expected.is_none() => {
                    Some("The expected model identity is unknown. Check the live server before retrying.".into())
                }
                Phase::Ready => Some("Fresh health did not match the expected model. Check the live server before retrying.".into()),
                Phase::Failed => Some(
                    snapshot
                        .reason
                        .clone()
                        .unwrap_or_else(|| "Basalt reported a failure.".into()),
                ),
                _ => None,
            }
        } else if view.snapshot.is_some_and(|s| s.watch_exited || s.can_start) {
            Some("The new Basalt process exited before it was ready.".into())
        } else {
            None
        };
        let reason = reason.or_else(|| {
            (now.saturating_duration_since(began) >= run.timeout()).then(|| {
                "No matching ready health before timeout. LLMEM did not start another process."
                    .to_owned()
            })
        });
        if let Some(reason) = reason {
            self.fail_transition(
                format!("{} failed: {reason}", pending.description),
                restore.clone(),
                Some(pending.clone()),
            );
        }
    }

    pub(super) fn draw_transition(&mut self, ui: &mut egui::Ui) {
        let Some(transition) = &self.transition else {
            return;
        };
        let p = shell::Palette::of(ui);
        let mut restore_now = false;
        match transition {
            Transition::Working(s)
            | Transition::Waiting {
                pending: PendingReady { description: s, .. },
                ..
            } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    let text = format!("Waiting for live health · {s}");
                    shell::one_line(ui, egui::RichText::new(&text), &text);
                });
            }
            Transition::Ready(s) => shell::one_line(ui, egui::RichText::new(s).color(p.ready), s),
            Transition::Failed { error, restore, .. } => {
                shell::one_line(ui, egui::RichText::new(error).color(p.danger), error);
                ui.horizontal_wrapped(|ui| {
                    let logs = ui.link("View logs");
                    p.focus_ring(ui, &logs);
                    if logs.clicked() { self.tab = Tab::Logs; }
                    if let Some(restore) = restore {
                        let enabled = self.busy.is_none() && self.live.view(Instant::now()).snapshot.is_some_and(|s| s.can_start);
                        let name = restore.name();
                        let full = format!("Restore {name}");
                        let label = if name.chars().count() <= 22 { full.as_str() } else { "Restore previous launch" };
                        restore_now = action_button(ui, label, &full, enabled, p.action, 0.0)
                            .on_hover_text(&full)
                            .on_disabled_hover_text("Wait for Basalt to exit or stop the verified process before restoring.")
                            .clicked();
                    }
                });
            }
        }
        if restore_now {
            self.restore_previous();
        }
    }
}
