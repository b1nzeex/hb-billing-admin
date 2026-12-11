//! Working from the keyboard: ↑/↓ (or J/K) move through any list and open what's under the
//! cursor, Enter opens a ticket, Esc closes, ? shows every shortcut. And how each list is
//! sorted (clicking a column heading).

use eframe::egui::{self, Frame, Margin, RichText, Stroke};

use super::Session;
use crate::theme::{self, Sort, icon, pal};

#[derive(Default)]
pub struct State {
    pub clients: Sort,
    pub services: Sort,
    pub invoices: Sort,
    pub tickets: Sort,
    pub orders: Sort,
    pub jobs: Sort,
    /// The keyboard moved the selection: scroll the row into view on the next frame.
    pub scroll: bool,
    /// The highlighted ticket in the tickets list (Enter opens it).
    pub ticket_cursor: Option<usize>,
    pub help: bool,
}

fn blocked_id() -> egui::Id {
    egui::Id::NULL.with("keys-blocked")
}

/// A form, Settings, the search results or this help is open: the list keys rest.
pub fn set_blocked(ctx: &egui::Context, blocked: bool) {
    ctx.data_mut(|d| d.insert_temp(blocked_id(), blocked));
}

fn blocked(ctx: &egui::Context) -> bool {
    ctx.egui_wants_keyboard_input() || ctx.data(|d| d.get_temp::<bool>(blocked_id()).unwrap_or(false))
}

/// ↑/↓ or K/J, when nothing is being typed into and no window is open: -1 or +1.
pub fn step(ctx: &egui::Context) -> Option<i32> {
    if blocked(ctx) {
        return None;
    }
    ctx.input(|i| {
        if i.modifiers.any() && !i.modifiers.shift_only() {
            return None;
        }
        if i.key_pressed(egui::Key::ArrowDown) || i.key_pressed(egui::Key::J) {
            Some(1)
        } else if i.key_pressed(egui::Key::ArrowUp) || i.key_pressed(egui::Key::K) {
            Some(-1)
        } else {
            None
        }
    })
}

/// Enter, when nothing is being typed into.
pub fn enter(ctx: &egui::Context) -> bool {
    !blocked(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.any())
}

/// "?" when nothing is being typed into.
pub fn help(ctx: &egui::Context) -> bool {
    !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "?")))
}

/// The row to move to from `current` (None: nothing chosen yet) in a list of `len`.
pub fn moved(len: usize, current: Option<usize>, step: i32) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match current {
        None if step < 0 => len - 1,
        None => 0,
        Some(i) => (i as i64 + step as i64).clamp(0, len as i64 - 1) as usize,
    })
}

const SHORTCUTS: [(&str, &str); 10] = [
    ("Ctrl+K  or  Ctrl+F", "Search everything"),
    ("Ctrl+1 … Ctrl+9", "Go to a tab, in sidebar order"),
    ("↑  ↓   or   K  J", "Move through the list (opens what's selected)"),
    ("Enter", "Open the highlighted ticket"),
    ("Esc", "Close the panel, form or ticket"),
    ("F5", "Refresh"),
    ("Ctrl+Enter", "Send the reply or note you're writing"),
    ("Ctrl+V", "In a reply: paste a screenshot as an attachment"),
    ("Click a column heading", "Sort by it (again: reverse; a third time: as sent)"),
    ("?", "Show this list"),
];

impl Session {
    /// The keyboard shortcuts, in a window.
    pub(super) fn help_ui(&mut self, ctx: &egui::Context) {
        if help(ctx) && self.modal.is_none() {
            self.ky.help = !self.ky.help;
        }
        if !self.ky.help {
            return;
        }
        let mut open = true;
        let modal = egui::Modal::new(egui::Id::NULL.with("shortcuts")).show(ctx, |ui| {
            let p = pal(ui);
            ui.set_width(460.0);
            ui.horizontal(|ui| {
                ui.label(theme::bold(format!("{}  Keyboard shortcuts", icon::KEYBOARD)).size(16.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new(icon::X).color(p.muted)).frame(false)).clicked() {
                        open = false;
                    }
                });
            });
            ui.add_space(6.0);
            Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(12, 4)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (keys, what) in SHORTCUTS {
                    theme::kv_with(ui, what, |ui| {
                        Frame::new().fill(p.raised).stroke(Stroke::new(1.0, p.line)).corner_radius(5).inner_margin(Margin::symmetric(6, 1)).show(ui, |ui| {
                            ui.label(RichText::new(keys).size(12.0).monospace().color(p.ink));
                        });
                    });
                }
            });
            ui.add_space(4.0);
        });
        if !open || modal.should_close() {
            self.ky.help = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::moved;

    #[test]
    fn moving_stays_in_the_list() {
        assert_eq!(moved(0, None, 1), None);
        assert_eq!(moved(5, None, 1), Some(0));
        assert_eq!(moved(5, None, -1), Some(4));
        assert_eq!(moved(5, Some(4), 1), Some(4));
        assert_eq!(moved(5, Some(0), -1), Some(0));
        assert_eq!(moved(5, Some(2), 1), Some(3));
    }
}
