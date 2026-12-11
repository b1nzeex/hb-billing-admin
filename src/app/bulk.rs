//! Doing the same thing to several invoices or services at once: tick them in the list,
//! then send reminders, change due dates, cancel, suspend or unsuspend from the bar above.
//! Each one goes through the same endpoint as doing it by hand, one after another.

use std::collections::HashSet;

use eframe::egui::{self, Frame, Margin, RichText, Stroke};
use serde_json::json;

use super::{Action, Modal, ModalKind, Msg, Session};
use crate::api::{self, Api};
use crate::theme::{self, icon, pal};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Remind,
    InvoiceDue,
    CancelInvoices,
    ServiceDue,
    Suspend,
    Unsuspend,
}

impl Op {
    fn label(self) -> &'static str {
        match self {
            Op::Remind => "Send reminders",
            Op::InvoiceDue => "Change due date",
            Op::CancelInvoices => "Cancel",
            Op::ServiceDue => "Change next due date",
            Op::Suspend => "Suspend",
            Op::Unsuspend => "Unsuspend",
        }
    }

    /// Does it to one, returning why not on failure.
    fn apply(self, api: &Api, id: &str, date: &str) -> Result<(), String> {
        let r: api::Result<serde_json::Value> = match self {
            // The panel answers { sent: false } when it couldn't email (no address, no mail set up).
            Op::Remind => match api.post::<api::Sent>(&format!("/invoices/{id}/remind"), json!({})) {
                Ok(s) if s.sent => Ok(serde_json::Value::Null),
                Ok(_) => return Err("the reminder email couldn't be sent".into()),
                Err(e) => Err(e),
            },
            Op::InvoiceDue => api.patch(&format!("/invoices/{id}"), json!({ "dueDate": date })),
            Op::CancelInvoices => api.post(&format!("/invoices/{id}/cancel"), json!({})),
            Op::ServiceDue => api.patch(&format!("/services/{id}"), json!({ "nextDueDate": date })),
            Op::Suspend => api.post(&format!("/services/{id}/suspend"), json!({})),
            Op::Unsuspend => api.post(&format!("/services/{id}/unsuspend"), json!({})),
        };
        r.map(|_| ()).map_err(|e| e.0)
    }
}

#[derive(Default)]
pub struct State {
    pub invoices: HashSet<String>,
    pub services: HashSet<String>,
    pub running: bool,
}

impl Session {
    /// Runs `op` on each of `ids` on a worker thread, then reports how it went.
    pub(super) fn run_bulk(&mut self, op: Op, ids: Vec<String>, date: String) {
        self.bk.running = true;
        let api = self.api.clone();
        self.jobs.run(move || {
            let (mut ok, mut failed, mut first) = (0, 0, None);
            for id in &ids {
                match op.apply(&api, id, &date) {
                    Ok(()) => ok += 1,
                    Err(e) => {
                        failed += 1;
                        first.get_or_insert(e);
                    }
                }
            }
            let what = if matches!(op, Op::Remind | Op::InvoiceDue | Op::CancelInvoices) { "invoice" } else { "service" };
            let plural = |n: usize| if n == 1 { what.to_string() } else { format!("{what}s") };
            Msg::Bulk(match (failed, first) {
                (0, _) => format!("{}: done for {ok} {}", op.label(), plural(ok)),
                (_, Some(e)) => format!("{}: done for {ok} {}, {failed} couldn't be done ({e})", op.label(), plural(ok)),
                _ => String::new(),
            })
        });
    }

    pub(super) fn handle_bulk(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Bulk(summary) if !summary.is_empty() => {
                self.bk.running = false;
                if summary.contains("couldn't") {
                    self.error = Some(summary);
                } else {
                    self.done(summary);
                }
                self.bk.invoices.clear();
                self.bk.services.clear();
                self.load_invoices();
                self.load_services();
                self.load_badges();
                true
            }
            other => self.handle_views(other),
        }
    }

    /// The bar above a list while anything in it is ticked.
    pub(super) fn bulk_bar(&mut self, ui: &mut egui::Ui, invoices: bool) {
        let count = if invoices { self.bk.invoices.len() } else { self.bk.services.len() };
        if count == 0 {
            return;
        }
        let p = pal(ui);
        let ids: Vec<String> = if invoices { self.bk.invoices.iter().cloned().collect() } else { self.bk.services.iter().cloned().collect() };
        let mut open: Option<ModalKind> = None;
        Frame::new().fill(p.brand.gamma_multiply(0.1)).stroke(Stroke::new(1.0, p.brand.gamma_multiply(0.4))).corner_radius(10).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}  {count} selected", icon::CHECK_SQUARE)).color(p.brand_strong));
                ui.add_space(8.0);
                if self.bk.running {
                    ui.spinner();
                    theme::small(ui, "Working through them…");
                    return;
                }
                let confirm = |op: Op, title: String, body: &str| ModalKind::Confirm { title, body: body.to_string(), confirm: op.label(), danger: matches!(op, Op::CancelInvoices | Op::Suspend), action: Action::Bulk(op, ids.clone()) };
                if invoices {
                    if theme::button(ui, format!("{}  Send reminders", icon::ENVELOPE)).clicked() {
                        open = Some(confirm(Op::Remind, format!("Email reminders for {count} invoices?"), "Each client gets a payment reminder now. Invoices that aren't unpaid are skipped."));
                    }
                    if theme::button(ui, format!("{}  Change due date", icon::CALENDAR)).clicked() {
                        open = Some(ModalKind::BulkDue { op: Op::InvoiceDue, ids: ids.clone(), date: String::new() });
                    }
                    if theme::danger(ui, "Cancel").clicked() {
                        open = Some(confirm(Op::CancelInvoices, format!("Cancel {count} invoices?"), "Only unpaid invoices with no payments can be cancelled; the rest are left as they are. Anything waiting on them is cancelled too."));
                    }
                } else {
                    if theme::button(ui, format!("{}  Change next due date", icon::CALENDAR)).clicked() {
                        open = Some(ModalKind::BulkDue { op: Op::ServiceDue, ids: ids.clone(), date: String::new() });
                    }
                    if theme::danger(ui, format!("{}  Suspend", icon::PAUSE)).clicked() {
                        open = Some(confirm(Op::Suspend, format!("Suspend {count} services?"), "Each is turned off at its server. Services that aren't active are skipped."));
                    }
                    if theme::button(ui, format!("{}  Unsuspend", icon::PLAY)).clicked() {
                        open = Some(confirm(Op::Unsuspend, format!("Unsuspend {count} services?"), "Each is turned back on at its server."));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("Clear").color(p.muted)).frame(false)).clicked() {
                        if invoices {
                            self.bk.invoices.clear();
                        } else {
                            self.bk.services.clear();
                        }
                    }
                });
            });
        });
        ui.add_space(8.0);
        if let Some(kind) = open {
            self.modal = Some(Modal { kind, busy: false, error: None });
        }
    }
}
