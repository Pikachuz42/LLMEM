//! Shared confirm surface. The first (safe) action owns default focus.
use super::{egui, library::action_button, shell::Palette};
use egui::{EventFilter, Id, Key, Modifiers, Ui};

pub(super) struct Prompt<T> {
    pub opener: Id,
    pub value: T,
}

impl<T> Prompt<T> {
    pub fn close(&self, ctx: &egui::Context) {
        return_focus(ctx, self.opener);
    }
}

const RETURN_FOCUS: &str = "llmem-dialog-return-focus";

pub(super) fn return_focus(ctx: &egui::Context, id: Id) {
    ctx.data_mut(|d| d.insert_temp(Id::new(RETURN_FOCUS), id));
    ctx.request_repaint();
}

pub(super) fn restore_focus(ctx: &egui::Context) {
    let key = Id::new(RETURN_FOCUS);
    if let Some(opener) = ctx.data(|d| d.get_temp::<Id>(key)) {
        // egui keeps the modal input barrier for the first frame after close.
        // Restoring sooner surrenders focus when the obscured widget is drawn.
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            ctx.request_repaint();
            return;
        }
        ctx.data_mut(|d| d.remove::<Id>(key));
        ctx.memory_mut(|m| m.request_focus(opener));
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
        cycle_focus(ui, &buttons.iter().collect::<Vec<_>>(), true);
        buttons.iter().position(|r| r.clicked())
    });
    if modal.should_close() {
        Some(0)
    } else {
        modal.inner
    }
}

pub(super) fn cycle_focus(ui: &Ui, responses: &[&egui::Response], arrows: bool) {
    let active: Vec<_> = responses
        .iter()
        .copied()
        .filter(|r| r.enabled() && r.sense.is_focusable())
        .collect();
    if active.is_empty() {
        // An egui Area first measures invisibly, before widgets are interactive.
        ui.ctx().request_repaint();
        return;
    }
    let current = active.iter().position(|r| r.has_focus());
    let step = ui.input_mut(|i| {
        if i.consume_key(Modifiers::SHIFT, Key::Tab)
            || (arrows
                && (i.consume_key(Modifiers::NONE, Key::ArrowLeft)
                    || i.consume_key(Modifiers::NONE, Key::ArrowUp)))
        {
            active.len() - 1
        } else if i.consume_key(Modifiers::NONE, Key::Tab)
            || (arrows
                && (i.consume_key(Modifiers::NONE, Key::ArrowRight)
                    || i.consume_key(Modifiers::NONE, Key::ArrowDown)))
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
    Palette::of(ui).focus_ring(ui, focus);
}
