//! Shared confirm surface. The first (safe) action owns default focus.
use super::{egui, library::action_button, shell::Palette};
use egui::{EventFilter, Id, Key, Modifiers, Ui};

pub(super) struct Prompt<T> {
    pub opener: Id,
    pub value: T,
}

impl<T> Prompt<T> {
    pub fn close(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| m.request_focus(self.opener));
    }
}

pub(super) fn confirm(
    ctx: &egui::Context,
    title: &str,
    body: impl FnOnce(&mut Ui),
    choices: &[(&str, bool, bool)], // label, enabled, destructive
) -> Option<usize> {
    let modal = egui::Modal::new(Id::new("desktop-confirm")).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 56.0).clamp(200.0, 460.0));
        ui.heading(title);
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .max_height((ctx.screen_rect().height() - 190.0).max(90.0))
            .show(ui, body);
        ui.add_space(12.0);
        let p = Palette::of(ui);
        let buttons = ui
            .horizontal_wrapped(|ui| {
                choices
                    .iter()
                    .map(|&(label, enabled, danger)| {
                        action_button(
                            ui,
                            label,
                            label,
                            enabled,
                            if danger { p.danger } else { p.text },
                            0.0,
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .inner;
        let active: Vec<_> = buttons.iter().filter(|r| r.enabled()).collect();
        if active.is_empty() {
            // The egui Area first measures invisibly; no button is interactive yet.
            ui.ctx().request_repaint();
            return None;
        }
        let current = active.iter().position(|r| r.has_focus());
        let step = ui.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::Tab)
                || i.consume_key(Modifiers::NONE, Key::ArrowLeft)
                || i.consume_key(Modifiers::NONE, Key::ArrowUp)
            {
                active.len() - 1
            } else if i.consume_key(Modifiers::NONE, Key::Tab)
                || i.consume_key(Modifiers::NONE, Key::ArrowRight)
                || i.consume_key(Modifiers::NONE, Key::ArrowDown)
            {
                1
            } else {
                0
            }
        });
        let focus = active[current.map_or(0, |idx| (idx + step) % active.len())];
        if !focus.has_focus() {
            focus.request_focus();
            ui.ctx().request_repaint();
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                focus.id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: true,
                    escape: true,
                },
            )
        });
        p.focus_ring(ui, focus);
        buttons.iter().position(|r| r.clicked())
    });
    if modal.should_close() {
        Some(0)
    } else {
        modal.inner
    }
}
