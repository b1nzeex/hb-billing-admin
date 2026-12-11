//! Tickets, completed: staff-only notes, who else has the ticket open (and is typing),
//! predefined replies, attachments both ways, assigning anyone in the department, and the
//! client's context (services, unpaid invoices, recent tickets, pinned note) beside it.
//! Also where the new features' answers are routed (handle_more).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Frame, Margin, RichText, Stroke};
use serde_json::json;

use super::{Msg, Session, Tab};
use crate::api::{self, Client, Invoice, Page, Service, Ticket, day, money, text, when};
use crate::theme::{self, icon, pal};

/// How often an open ticket says it's open, and how long typing counts as typing.
const PRESENCE_EVERY: Duration = Duration::from_secs(8);
const TYPING_FOR: Duration = Duration::from_secs(12);
/// Files a reply can carry (the panel's own limits are checked again there).
const MAX_FILES: usize = 5;
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Context {
    pub client: Client,
    pub services: Vec<Service>,
    pub unpaid: Vec<Invoice>,
    pub tickets: Vec<Ticket>,
}

#[derive(Default)]
pub struct State {
    /// The open ticket's notes, other viewers, assignable staff and client context.
    pub notes: Option<Vec<api::TicketNote>>,
    pub others: Vec<api::Viewer>,
    pub ticket_staff: Option<Vec<api::Named>>,
    pub context: Option<Context>,
    /// Shared lists, loaded once.
    pub predefined: Option<Vec<api::Predefined>>,
    pub departments: Option<Vec<api::Named>>,
    /// The composer: writing a staff note instead of a reply, and files to attach.
    pub writing_note: bool,
    pub files: Vec<PathBuf>,
    pub presence_at: Option<Instant>,
    pub typed_at: Option<Instant>,
    pub presence_for: Option<String>,
    pub downloading: bool,
    /// A reply (not a status change) is on its way, so its answer empties the composer.
    pub sent_reply: bool,
}

/// Standard base64, for attachments.
pub(super) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / 1024.0 / 1024.0),
        b if b >= 1024 => format!("{} KB", b / 1024),
        b => format!("{b} B"),
    }
}

/// A free name in the Downloads folder for `filename` (stripped of any path).
fn download_path(filename: &str) -> PathBuf {
    let dir = std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")).unwrap_or_else(std::env::temp_dir);
    let clean: String = filename.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let clean = if clean.trim().is_empty() { "attachment".to_string() } else { clean };
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (clean.clone(), String::new()),
    };
    let mut path = dir.join(&clean);
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    path
}

impl Session {
    // --- Loading ---------------------------------------------------------------------------

    /// Everything that goes with an open ticket, loaded alongside it.
    pub(super) fn load_ticket_extras(&mut self, t: &Ticket) {
        let api = self.api.clone();
        let id = t.id.clone();
        if self.x.presence_for.as_deref() != Some(&id) {
            self.x.notes = None;
            self.x.others.clear();
            self.x.ticket_staff = None;
            self.x.context = None;
            self.x.files.clear();
            self.x.writing_note = false;
            self.x.presence_for = Some(id.clone());
            self.x.presence_at = None;
        }
        {
            let (api, id) = (api.clone(), id.clone());
            self.jobs.run(move || Msg::Notes(id.clone(), api.get(&format!("/tickets/{id}/notes"), &[])));
        }
        if self.can("tickets:write") && self.x.ticket_staff.is_none() {
            let (api, id) = (api.clone(), id.clone());
            self.jobs.run(move || Msg::TicketStaff(id.clone(), api.get(&format!("/tickets/{id}/staff"), &[])));
        }
        if self.x.predefined.is_none() {
            let api = api.clone();
            self.jobs.run(move || Msg::Predefined(api.get("/predefined-replies", &[])));
        }
        if self.x.departments.is_none() {
            let api = api.clone();
            self.jobs.run(move || Msg::Departments(api.get("/departments", &[])));
        }
        if let Some(client) = &t.client {
            if self.can("clients:read") && self.x.context.as_ref().is_none_or(|c| c.client.id != client.id) {
                let (api, cid, can_services, can_invoices) = (api.clone(), client.id.clone(), self.can("services:read"), self.can("invoices:read"));
                self.jobs.run(move || {
                    let result = (|| {
                        let client: Client = api.get(&format!("/clients/{cid}"), &[])?;
                        let services = if can_services { api.get::<Page<Service>>(&format!("/clients/{cid}/services"), &[("limit", "20")])?.data } else { Vec::new() };
                        let unpaid = if can_invoices {
                            api.get::<Page<Invoice>>("/invoices", &[("clientId", cid.as_str()), ("status", "UNPAID"), ("limit", "20")])?.data
                        } else {
                            Vec::new()
                        };
                        let tickets = api.get::<Page<Ticket>>(&format!("/clients/{cid}/tickets"), &[("limit", "6")])?.data;
                        Ok(Context { client, services, unpaid, tickets })
                    })();
                    Msg::TicketContext(id.clone(), result)
                });
            }
        }
        self.presence(false);
    }

    /// Says this ticket is open here (and whether a reply is being written), and hears who
    /// else has it open. Every few seconds while it's open.
    pub(super) fn presence(&mut self, force: bool) {
        let Some(t) = &self.ticket else { return };
        if !force && self.x.presence_at.is_some_and(|at| at.elapsed() < PRESENCE_EVERY) {
            return;
        }
        self.x.presence_at = Some(Instant::now());
        let typing = !self.reply.trim().is_empty() && !self.x.writing_note && self.x.typed_at.is_some_and(|at| at.elapsed() < TYPING_FOR);
        let (api, id) = (self.api.clone(), t.id.clone());
        self.jobs.run(move || Msg::Presence(id.clone(), api.post(&format!("/tickets/{id}/presence"), json!({ "typing": typing }))));
    }

    /// The ticket was closed here: others stop seeing this staff member on it.
    pub(super) fn leave_ticket(&mut self) {
        if let Some(t) = self.ticket.take() {
            let (api, id) = (self.api.clone(), t.id);
            self.jobs.run(move || {
                let _ = api.delete::<serde_json::Value>(&format!("/tickets/{id}/presence"));
                Msg::Bulk(String::new())
            });
        }
        self.x.presence_for = None;
        self.x.others.clear();
    }

    fn download(&mut self, attachment: &api::Attachment) {
        self.x.downloading = true;
        let (api, a) = (self.api.clone(), attachment.clone());
        self.jobs.run(move || {
            let result = api.download(&format!("/attachments/{}", a.id)).map_err(|e| e.0).and_then(|data| {
                let path = download_path(&a.filename);
                std::fs::write(&path, data).map_err(|e| format!("Couldn't save it: {e}"))?;
                Ok(path)
            });
            Msg::Downloaded(result)
        });
    }

    /// Sends the composer: a reply (with files) or a staff note.
    pub(super) fn send_composer(&mut self, ticket_id: String) {
        if self.reply.trim().is_empty() {
            self.error = Some(if self.x.writing_note { "Write the note first." } else { "Write a reply first." }.into());
            return;
        }
        self.saving_ticket = true;
        let api = self.api.clone();
        if self.x.writing_note {
            let body = json!({ "body": self.reply.trim() });
            self.jobs.run(move || Msg::NoteAdded(api.post(&format!("/tickets/{ticket_id}/notes"), body)));
            return;
        }
        // Posted as the key's owner: the panel works out who from the key. It waits a few
        // seconds first, with Undo (undo.rs).
        self.saving_ticket = false;
        let (message, status, files) = (self.reply.trim().to_string(), self.reply_status, self.x.files.clone());
        self.hold_reply(ticket_id, message, status, files);
    }

    // --- Answers -----------------------------------------------------------------------------

    /// The new features' answers. Anything stale (for a ticket, list or search that has
    /// since changed) is dropped here.
    pub(super) fn handle_more(&mut self, msg: Msg) {
        let open_ticket = self.ticket.as_ref().map(|t| t.id.clone());
        match msg {
            Msg::Notes(id, r) if open_ticket.as_deref() == Some(&id) => match r {
                Ok(p) => self.x.notes = Some(p.data),
                Err(e) => self.fail(e),
            },
            Msg::NoteAdded(r) => {
                self.saving_ticket = false;
                match r {
                    Ok(note) => {
                        self.reply.clear();
                        self.x.notes.get_or_insert_with(Vec::new).push(note);
                        self.done("Note added. Only staff can see it.");
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Presence(id, Ok(p)) if open_ticket.as_deref() == Some(&id) => self.x.others = p.others,
            Msg::Predefined(Ok(p)) => self.x.predefined = Some(p.data),
            Msg::PredefinedBody(r) => match r {
                Ok(b) => {
                    if !self.reply.trim().is_empty() {
                        self.reply.push_str("\n\n");
                    }
                    self.reply.push_str(&b.body);
                    self.x.writing_note = false;
                }
                Err(e) => self.fail(e),
            },
            Msg::TicketStaff(id, Ok(p)) if open_ticket.as_deref() == Some(&id) => self.x.ticket_staff = Some(p.data),
            Msg::Departments(Ok(p)) => self.x.departments = Some(p.data),
            Msg::TicketContext(id, r) if open_ticket.as_deref() == Some(&id) => match r {
                Ok(c) => self.x.context = Some(c),
                Err(e) if e.signed_out() => self.fail(e),
                // The ticket still works without it.
                Err(_) => {}
            },
            Msg::Downloaded(r) => {
                self.x.downloading = false;
                match r {
                    Ok(path) => {
                        // Shown in its folder rather than opened: it came from a client.
                        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
                        self.done(format!("Saved to {}", path.display()));
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Staff(r) => match r {
                Ok(p) => {
                    if let Some(me) = self.me.owner.as_ref().and_then(|o| p.data.iter().find(|s| s.id == o.id)) {
                        self.my_departments = me.departments.iter().map(|d| d.id.clone()).collect();
                        self.rules_dirty = true;
                    }
                    self.staff = Some(p.data);
                }
                Err(e) if e.signed_out() => self.fail(e),
                Err(_) => self.staff = Some(Vec::new()),
            },
            Msg::Bulk(summary) if summary.is_empty() => {}
            Msg::SetUp(r) => self.set_up_done(r),
            other => {
                if !self.handle_jobs(other) {
                    // Answers for something no longer open.
                }
            }
        }
    }

    // --- Ticket view -------------------------------------------------------------------------

    /// Who else has this ticket open, above the thread.
    pub(super) fn presence_banner(&mut self, ui: &mut egui::Ui) {
        if self.x.others.is_empty() {
            return;
        }
        let p = pal(ui);
        let typing: Vec<&str> = self.x.others.iter().filter(|o| o.typing).map(|o| o.name.as_str()).collect();
        let viewing: Vec<&str> = self.x.others.iter().filter(|o| !o.typing).map(|o| o.name.as_str()).collect();
        let (glyph, text, color) = if !typing.is_empty() {
            (icon::PENCIL_SIMPLE, format!("{} {} writing a reply", typing.join(" and "), if typing.len() == 1 { "is" } else { "are" }), p.warning)
        } else {
            (icon::EYE, format!("{} also {} this ticket open", viewing.join(" and "), if viewing.len() == 1 { "has" } else { "have" }), p.brand_strong)
        };
        Frame::new().fill(color.gamma_multiply(0.12)).stroke(Stroke::new(1.0, color.gamma_multiply(0.4))).corner_radius(8).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("{glyph}  {text}")).color(color));
        });
        ui.add_space(6.0);
    }

    /// A staff note in the thread: amber, so it can't be mistaken for something the client saw.
    pub(super) fn note_bubble(ui: &mut egui::Ui, n: &api::TicketNote, width: f32) {
        let p = pal(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let who = n.author.as_ref().map(|a| a.name.clone()).unwrap_or_else(|| "Former staff".into());
            theme::avatar(ui, &who, 30.0, true);
            Frame::new().fill(p.warning.gamma_multiply(0.12)).stroke(Stroke::new(1.0, p.warning.gamma_multiply(0.45))).corner_radius(10).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
                ui.set_max_width(width * 0.72);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(RichText::new(format!("{}  Staff note · {} · {}", icon::LOCK_SIMPLE, who, when(&n.created_at))).size(12.0).color(p.warning));
                    ui.label(&n.body);
                });
            });
        });
    }

    /// Attachment links under a reply.
    pub(super) fn attachment_links(&mut self, ui: &mut egui::Ui, attachments: &[api::Attachment]) {
        let p = pal(ui);
        ui.horizontal_wrapped(|ui| {
            for a in attachments {
                let label = format!("{}  {}  {}", icon::PAPERCLIP, a.filename, if a.size > 0 { size(a.size) } else { String::new() });
                let b = egui::Button::new(RichText::new(label).size(12.0).color(p.brand_strong)).fill(p.raised).stroke(Stroke::new(1.0, p.line)).corner_radius(6);
                if ui.add(b).on_hover_text("Save to Downloads").clicked() && !self.x.downloading {
                    self.download(a);
                }
            }
        });
    }

    /// The composer: Reply or Note, predefined replies, files, status, send.
    pub(super) fn composer(&mut self, ui: &mut egui::Ui, ticket_id: &str, can_reply: bool) {
        let p = pal(ui);
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                let mut note = self.x.writing_note;
                if theme::segments(ui, &mut note, &[(false, "Reply to client"), (true, "Staff note")]) {
                    self.x.writing_note = note;
                }
                if !self.x.writing_note {
                    if let Some(list) = self.x.predefined.clone().filter(|l| !l.is_empty()) {
                        egui::ComboBox::from_id_salt("predefined").selected_text(format!("{}  Predefined reply", icon::TEXT_ALIGN_LEFT)).width(200.0).show_ui(ui, |ui| {
                            let mut last: Option<String> = None;
                            for r in &list {
                                if r.category != last {
                                    if let Some(c) = &r.category {
                                        ui.label(RichText::new(c.to_uppercase()).size(11.0).color(p.muted));
                                    }
                                    last = r.category.clone();
                                }
                                if ui.selectable_label(false, &r.title).clicked() {
                                    let (api, tid, rid) = (self.api.clone(), ticket_id.to_string(), r.id.clone());
                                    self.jobs.run(move || Msg::PredefinedBody(api.get(&format!("/tickets/{tid}/predefined-replies/{rid}"), &[])));
                                }
                            }
                        });
                    }
                }
            });
            let hint = if self.x.writing_note { "Only staff will see this note…" } else { "Write a reply…" };
            let edit = ui.add(egui::TextEdit::multiline(&mut self.reply).id_salt("composer").hint_text(hint).desired_rows(4).desired_width(f32::INFINITY).frame(Frame::NONE));
            if edit.changed() {
                self.x.typed_at = Some(Instant::now());
            }
            let send_key = edit.has_focus() && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
            // Ctrl+V in the reply: a screenshot on the clipboard comes in as an attachment.
            let pasted = edit.has_focus()
                && ui.input(|i| {
                    i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)) || matches!(e, egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.command))
                });
            if pasted && !self.x.writing_note {
                self.paste_image(false);
            }
            if !self.x.writing_note && !self.x.files.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    let mut remove = None;
                    for (i, f) in self.x.files.iter().enumerate() {
                        let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        let b = egui::Button::new(RichText::new(format!("{}  {}  {}", icon::PAPERCLIP, name, icon::X)).size(12.0)).fill(p.raised).corner_radius(6);
                        if ui.add(b).on_hover_text("Remove").clicked() {
                            remove = Some(i);
                        }
                    }
                    if let Some(i) = remove {
                        self.x.files.remove(i);
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if !self.x.writing_note {
                    if ui.add(egui::Button::new(RichText::new(icon::PAPERCLIP).size(16.0).color(p.muted)).frame(false)).on_hover_text("Attach files").clicked() {
                        if let Some(files) = rfd::FileDialog::new().set_title("Attach files").pick_files() {
                            for f in files {
                                let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                                if size > MAX_FILE_BYTES {
                                    self.error = Some(format!("{} is over 10 MB.", f.display()));
                                } else if self.x.files.len() < MAX_FILES && !self.x.files.contains(&f) {
                                    self.x.files.push(f);
                                }
                            }
                        }
                    }
                    if ui.add(egui::Button::new(RichText::new(icon::IMAGE).size(16.0).color(p.muted)).frame(false)).on_hover_text("Paste a screenshot from the clipboard (or Ctrl+V in the reply)").clicked() {
                        self.paste_image(true);
                    }
                    theme::small(ui, "Then set status to");
                    egui::ComboBox::from_id_salt("reply-status").selected_text(api::status_label(self.reply_status)).show_ui(ui, |ui| {
                        for (id, label) in api::TICKET_STATUSES {
                            ui.selectable_value(&mut self.reply_status, id, label);
                        }
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !can_reply && !self.x.writing_note {
                        theme::small(ui, "Update the panel to reply from the app");
                    } else if self.saving_ticket {
                        ui.spinner();
                    } else {
                        let label = if self.x.writing_note { format!("{}  Add note", icon::NOTE_PENCIL) } else { format!("{}  Send reply", icon::PAPER_PLANE_RIGHT) };
                        let go = theme::primary(ui, label).on_hover_text("Ctrl+Enter");
                        theme::small(ui, "Ctrl+Enter");
                        if go.clicked() || send_key {
                            self.send_composer(ticket_id.to_string());
                        }
                    }
                });
            });
        });
    }

    /// Assignee, department and priority, for staff who can change them.
    pub(super) fn ticket_controls(&mut self, ui: &mut egui::Ui, t: &Ticket) {
        let me = self.me.owner.as_ref().map(|o| o.id.clone());
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            theme::small(ui, "Assigned to");
            let staff = self.x.ticket_staff.clone().unwrap_or_default();
            let current = t.assigned_to.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Nobody".into());
            let mut pick: Option<Option<String>> = None;
            egui::ComboBox::from_id_salt("ticket-assignee").width(ui.available_width()).selected_text(current).show_ui(ui, |ui| {
                if ui.selectable_label(t.assigned_to.is_none(), "Nobody").clicked() {
                    pick = Some(None);
                }
                for s in &staff {
                    let on = t.assigned_to.as_ref().is_some_and(|a| a.id == s.id);
                    if ui.selectable_label(on, &s.name).clicked() {
                        pick = Some(Some(s.id.clone()));
                    }
                }
            });
            if let Some(me) = &me {
                if t.assigned_to.as_ref().is_none_or(|p| &p.id != me) && ui.link(format!("{}  Assign to me", icon::USER_PLUS)).clicked() {
                    pick = Some(Some(me.clone()));
                }
            }
            if let Some(to) = pick {
                self.patch_ticket(t.id.clone(), json!({ "assignedToId": to }));
            }
        });
        if let Some(departments) = self.x.departments.clone() {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                theme::small(ui, "Department");
                let mut to = t.department.id.clone();
                egui::ComboBox::from_id_salt("ticket-department").width(ui.available_width()).selected_text(&t.department.name).show_ui(ui, |ui| {
                    for d in &departments {
                        ui.selectable_value(&mut to, d.id.clone(), &d.name);
                    }
                });
                if !to.is_empty() && to != t.department.id {
                    self.patch_ticket(t.id.clone(), json!({ "departmentId": to }));
                }
            });
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            theme::small(ui, "Priority");
            let mut to = t.priority.clone();
            egui::ComboBox::from_id_salt("ticket-priority").width(ui.available_width()).selected_text(theme::status_label(&to)).show_ui(ui, |ui| {
                for (id, label) in [("LOW", "Low"), ("MEDIUM", "Medium"), ("HIGH", "High")] {
                    ui.selectable_value(&mut to, id.to_string(), label);
                }
            });
            if to != t.priority {
                self.patch_ticket(t.id.clone(), json!({ "priority": to }));
            }
        });
    }

    /// The client behind the ticket: who they are, what they have and what they owe.
    pub(super) fn client_context(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let Some(c) = self.x.context.clone() else {
            if self.ticket.as_ref().is_some_and(|t| t.client.is_some()) && self.can("clients:read") {
                ui.spinner();
            }
            return;
        };
        theme::section(ui, "Client");
        ui.horizontal(|ui| {
            theme::avatar(ui, &c.client.name(), 32.0, false);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    crate::art::flagged(ui, c.client.country.as_deref(), |ui| drop(ui.add(egui::Label::new(theme::bold(c.client.name())).truncate())));
                });
                ui.add(egui::Label::new(RichText::new(&c.client.email).size(12.0).color(p.muted)).truncate());
            });
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            theme::status_pill(ui, &c.client.status);
            if c.client.credit_balance > 0 {
                theme::pill(ui, &format!("{} credit", money(c.client.credit_balance, &c.client.currency)), theme::Tone::Success);
            }
            let owed: i64 = c.unpaid.iter().map(|i| i.balance_due).sum();
            if owed > 0 {
                let cur = c.unpaid.first().map(|i| i.currency.clone()).unwrap_or_default();
                theme::pill(ui, &format!("{} unpaid", money(owed, &cur)), theme::Tone::Warning);
            }
        });
        ui.add_space(8.0);
        if let Some(note) = c.client.pinned_note.as_ref().filter(|n| !n.trim().is_empty()) {
            theme::notice(ui, theme::Tone::Warning, icon::PUSH_PIN, "Pinned note", note);
        }
        if !c.services.is_empty() {
            let mut picked = None;
            theme::panel_card(ui, "Services", |_| {}, |ui| {
                for s in c.services.iter().take(5) {
                    let sub = [s.label.clone(), s.ip.clone()].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                    let os = s.os_name.clone();
                    let lead = move |ui: &egui::Ui, r: egui::Rect| crate::art::paint_os(ui, r, os.as_deref());
                    if theme::list_row(ui, Some(&lead), &s.product.name, &sub, Some(&s.status)).clicked() {
                        picked = Some(s.clone());
                    }
                }
            });
            if let Some(s) = picked {
                self.service = Some(s);
                self.switch(Tab::Services);
            }
        }
        if !c.unpaid.is_empty() {
            let mut picked = None;
            theme::panel_card(ui, "Unpaid invoices", |_| {}, |ui| {
                for i in c.unpaid.iter().take(4) {
                    if theme::list_row(ui, None, &format!("#{}  ·  {}", text(&i.number), money(i.balance_due, &i.currency)), &format!("Due {}", day(&i.due_date)), Some(&i.status)).clicked() {
                        picked = Some(i.clone());
                    }
                }
            });
            if let Some(i) = picked {
                self.invoice = Some(i);
                self.invoice_filter = None;
                self.switch(Tab::Invoices);
            }
        }
        let current = self.ticket.as_ref().map(|t| t.id.clone());
        let others: Vec<_> = c.tickets.iter().filter(|t| Some(&t.id) != current.as_ref()).take(4).cloned().collect();
        if !others.is_empty() {
            let mut picked = None;
            theme::panel_card(ui, "Other tickets", |_| {}, |ui| {
                for t in &others {
                    if theme::list_row(ui, None, &format!("#{}  {}", text(&t.number), t.subject), &when(&t.last_reply_at), Some(&t.status)).clicked() {
                        picked = Some(t.id.clone());
                    }
                }
            });
            if let Some(id) = picked {
                self.open_ticket(id);
            }
        }
        ui.add_space(4.0);
        if ui.link(format!("{}  Open the client", icon::USERS)).clicked() {
            let client = c.client.clone();
            self.leave_ticket();
            self.tab = Tab::Clients;
            self.select_client(client);
            self.load_clients();
        }
    }

    /// The thread's entries (replies and notes) in time order, for drawing.
    pub(super) fn thread(t: &Ticket, notes: &[api::TicketNote]) -> Vec<Entry> {
        let mut entries: Vec<Entry> = t.replies.iter().cloned().map(Entry::Reply).collect();
        entries.extend(notes.iter().cloned().map(Entry::Note));
        entries.sort_by(|a, b| a.at().cmp(b.at()));
        entries
    }
}

pub enum Entry {
    Reply(api::Reply),
    Note(api::TicketNote),
}

impl Entry {
    fn at(&self) -> &str {
        match self {
            Entry::Reply(r) => r.created_at.as_deref().unwrap_or(""),
            Entry::Note(n) => n.created_at.as_deref().unwrap_or(""),
        }
    }
}

impl Session {
    /// Attaches the clipboard's image. `asked`: the paste button, so say when there's none.
    fn paste_image(&mut self, asked: bool) {
        match super::paste::clipboard_image() {
            Ok(Some(path)) => {
                if self.x.files.len() >= MAX_FILES {
                    self.error = Some(format!("A reply can have up to {MAX_FILES} files."));
                } else if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_FILE_BYTES {
                    self.error = Some("That image is over 10 MB.".into());
                } else {
                    self.x.files.push(path);
                    self.done("Screenshot attached");
                }
            }
            Ok(None) if asked => self.error = Some("There's no image on the clipboard. Copy a screenshot first (Win+Shift+S).".into()),
            Ok(None) => {}
            Err(e) => self.error = Some(e),
        }
    }
}
