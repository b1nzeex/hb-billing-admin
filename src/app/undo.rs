//! Undo, where the panel allows it. A ticket reply waits a few seconds before it's sent, so
//! it can be taken back; a removed invoice line can be put back; a credit change can be
//! reversed. Each offer shows as "Undo" in the notice at the bottom for a short while.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{Msg, Session};
use crate::api;

/// How long a reply waits before it's sent.
pub const REPLY_DELAY: Duration = Duration::from_secs(6);
/// How long "Undo" stays offered after a change.
const OFFER_FOR: Duration = Duration::from_secs(12);

#[derive(Clone, Debug)]
pub enum Undo {
    /// Put a removed invoice line back.
    Line { invoice_id: String, description: String, amount: i64, taxable: bool },
    /// Reverse a credit change (the amount to add back, negative to take off).
    Credit { client_id: String, amount: i64 },
}

/// A reply waiting to be sent.
pub struct Pending {
    pub ticket_id: String,
    pub message: String,
    pub status: &'static str,
    pub files: Vec<PathBuf>,
    pub at: Instant,
}

#[derive(Default)]
pub struct State {
    /// Set when a change is asked for; offered once the panel says it's done.
    pub armed: Option<Undo>,
    pub offer: Option<(Undo, Instant)>,
    pub pending: Option<Pending>,
    /// The reply being sent now, to put back in the box if it fails.
    pub in_flight: Option<Pending>,
}

impl Session {
    /// The panel did the armed change: offer to undo it.
    pub(super) fn offer_undo(&mut self) {
        if let Some(u) = self.un.armed.take() {
            self.un.offer = Some((u, Instant::now()));
        }
    }

    /// Whether the notice shows "Undo" now.
    pub(super) fn can_undo(&self) -> bool {
        self.un.pending.is_some() || self.un.offer.as_ref().is_some_and(|(_, at)| at.elapsed() < OFFER_FOR)
    }

    pub(super) fn undo(&mut self) {
        if let Some(p) = self.un.pending.take() {
            // Back in the box, files and all, as if it had never been sent.
            if self.ticket.as_ref().is_some_and(|t| t.id == p.ticket_id) {
                self.reply = p.message;
                self.reply_status = p.status;
                self.x.files = p.files;
            }
            self.done("Not sent. Your reply is back in the box.");
            return;
        }
        let Some((u, _)) = self.un.offer.take() else { return };
        let api = self.api.clone();
        match u {
            Undo::Line { invoice_id, description, amount, taxable } => {
                let body = json!({ "description": description, "amount": amount, "taxable": taxable });
                self.jobs.run(move || Msg::InvoiceSaved(api.post(&format!("/invoices/{invoice_id}/items"), body), "Line put back on invoice"));
            }
            Undo::Credit { client_id, amount } => {
                let body = json!({ "amount": amount, "description": "Undoing the last change" });
                self.jobs.run(move || Msg::ClientSaved(api.post(&format!("/clients/{client_id}/credit"), body)));
            }
        }
        self.notice = Some("Undoing…".into());
    }

    /// Holds a reply for a few seconds (with Undo) before sending it.
    pub(super) fn hold_reply(&mut self, ticket_id: String, message: String, status: &'static str, files: Vec<PathBuf>) {
        // Another reply waiting goes now, so nothing is lost.
        self.send_pending();
        self.un.pending = Some(Pending { ticket_id, message, status, files, at: Instant::now() });
        self.reply.clear();
        self.x.files.clear();
        self.notice = Some("Sending your reply…".into());
        self.error = None;
        self.jobs.ctx.request_repaint_after(REPLY_DELAY);
    }

    /// Sends the waiting reply once its time is up (or now, with `force`).
    pub(super) fn reply_tick(&mut self) {
        match &self.un.pending {
            Some(p) if p.at.elapsed() >= REPLY_DELAY => self.send_pending(),
            Some(p) => self.jobs.ctx.request_repaint_after(REPLY_DELAY.saturating_sub(p.at.elapsed())),
            None => {}
        }
    }

    pub(super) fn send_pending(&mut self) {
        let Some(p) = self.un.pending.take() else { return };
        self.saving_ticket = true;
        self.x.sent_reply = true;
        self.un.in_flight = Some(Pending { ticket_id: p.ticket_id.clone(), message: p.message.clone(), status: p.status, files: p.files.clone(), at: p.at });
        let api = self.api.clone();
        self.jobs.run(move || {
            let mut attachments = Vec::new();
            for f in &p.files {
                match std::fs::read(f) {
                    Ok(data) => attachments.push(json!({ "filename": f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), "contentBase64": super::extras::base64(&data) })),
                    Err(e) => return Msg::TicketSaved(Err(api::ApiError(format!("Couldn't read {}: {e}", f.display()), 0))),
                }
            }
            let mut body = json!({ "message": p.message, "status": p.status });
            if !attachments.is_empty() {
                body["attachments"] = json!(attachments);
            }
            Msg::TicketSaved(api.post(&format!("/tickets/{}/replies", p.ticket_id), body))
        });
    }
}
