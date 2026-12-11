//! The Remote hands tab: jobs for the datacenter, their timeline, and what staff do with
//! them (schedule, start, pause, resume, complete, fail, cancel, assign, log time, post an
//! update). Each step goes through the panel's own job rules (lib/remote-hands.ts).

use eframe::egui::{self, Frame, Margin, RichText, Stroke, vec2};
use serde_json::json;

use super::{Modal, ModalKind, Msg, Session, load_more, merge, page_query};
use crate::api::{JOB_STATUSES, Job, Page, text, when};
use crate::theme::{self, Cell, Columns, Key, Lead, Tone, icon, pal};

/// Jobs that still need someone: every status before done.
const OPEN: [&str; 4] = ["REQUESTED", "SCHEDULED", "IN_PROGRESS", "AWAITING_CLIENT"];

#[derive(Default)]
pub struct State {
    pub filter: Option<&'static str>,
    pub generation: u64,
    pub list: Option<Vec<Job>>,
    pub next: Option<String>,
    pub job: Option<Job>,
    pub busy: bool,
}

pub fn status_name(id: &str) -> String {
    JOB_STATUSES.iter().find(|(k, _)| *k == id).map(|(_, l)| l.to_string()).unwrap_or_else(|| theme::status_label(id))
}

fn tone(status: &str) -> Tone {
    match status {
        "REQUESTED" | "SCHEDULED" => Tone::Brand,
        "IN_PROGRESS" | "AWAITING_PAYMENT" => Tone::Warning,
        "AWAITING_CLIENT" | "FAILED" => Tone::Danger,
        "COMPLETED" => Tone::Success,
        _ => Tone::Neutral,
    }
}

/// "2026-12-11 14:00" in local time, from an ISO date-time.
fn local(iso: &Option<String>) -> String {
    iso.as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// "2026-12-11 14:00" (local time) as an ISO date-time with its offset.
pub fn to_iso(input: &str) -> Option<String> {
    use chrono::TimeZone;
    let naive = chrono::NaiveDateTime::parse_from_str(input.trim(), "%Y-%m-%d %H:%M").ok()?;
    chrono::Local.from_local_datetime(&naive).single().map(|d| d.to_rfc3339())
}

impl Session {
    pub(super) fn load_jobs(&mut self) {
        self.jb.generation += 1;
        self.load_jobs_from(None);
    }

    pub(super) fn load_jobs_from(&mut self, cursor: Option<String>) {
        let (api, generation, filter, more) = (self.api.clone(), self.jb.generation, self.jb.filter, cursor.is_some());
        self.jobs.run(move || {
            let result = match filter {
                // The open ones are four statuses: the 100 newest of each, newest first.
                None => (|| {
                    let mut all = Vec::new();
                    for s in OPEN {
                        all.extend(api.get::<Page<Job>>("/remote-hands", &[("status", s), ("limit", "100")])?.data);
                    }
                    all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                    Ok((all, None))
                })(),
                Some("ALL") => api.get::<Page<Job>>("/remote-hands", &page_query(&[], &cursor)).map(|p| (p.data, p.next_cursor)),
                Some(s) => api.get::<Page<Job>>("/remote-hands", &page_query(&[("status", s)], &cursor)).map(|p| (p.data, p.next_cursor)),
            };
            Msg::Jobs(generation, result, more)
        });
    }

    pub(super) fn open_job(&mut self, id: String) {
        let api = self.api.clone();
        self.jobs.run(move || Msg::Job(api.get(&format!("/remote-hands/{id}"), &[])));
        self.load_staff();
    }

    /// Active staff, for assigning (and the departments that count as yours).
    pub(super) fn load_staff(&mut self) {
        if self.staff.is_none() && self.can("staff:read") {
            self.staff = Some(Vec::new());
            let api = self.api.clone();
            self.jobs.run(move || Msg::Staff(api.get("/staff", &[])));
        }
    }

    fn job_call(&mut self, id: &str, path: &str, body: serde_json::Value) {
        self.jb.busy = true;
        let (api, url) = (self.api.clone(), format!("/remote-hands/{id}/{path}"));
        self.jobs.run(move || Msg::JobDone(api.post(&url, body)));
    }

    /// Answers about jobs, then the other new features'. True when it was for them.
    pub(super) fn handle_jobs(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Jobs(g, r, more) if g == self.jb.generation => {
                self.loading_more = false;
                match r {
                    Ok((list, next)) => {
                        self.jb.next = next;
                        merge(&mut self.jb.list, list, more);
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Job(r) => match r {
                Ok(j) => self.jb.job = Some(j),
                Err(e) => self.fail(e),
            },
            Msg::JobDone(r) => {
                self.jb.busy = false;
                match r {
                    Ok(res) => {
                        self.done(res.message);
                        let id = res.job.id.clone();
                        self.open_job(id);
                        self.load_jobs();
                        self.load_badges();
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::JobPosted(id, r) => {
                self.jb.busy = false;
                match r {
                    Ok(_) => {
                        self.done("Update posted");
                        self.open_job(id);
                    }
                    Err(e) => self.fail(e),
                }
            }
            other => return self.handle_tools(other),
        }
        true
    }

    // --- Tab ----------------------------------------------------------------------------------

    pub(super) fn jobs_ui(&mut self, ui: &mut egui::Ui) {
        if self.jb.job.is_some() {
            Self::detail(ui, "job", |ui| self.job_detail(ui));
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Remote hands", |_| {});
            let mut options: Vec<(Option<&'static str>, &str)> = vec![(None, "Open")];
            options.extend(JOB_STATUSES.iter().filter(|(k, _)| *k != "AWAITING_PAYMENT").map(|(k, l)| (Some(*k), *l)));
            options.push((Some("ALL"), "All"));
            if theme::segments(ui, &mut self.jb.filter, &options) {
                self.jb.list = None;
                self.load_jobs();
            }
            ui.add_space(10.0);
            let Some(mut list) = self.jb.list.clone() else { return self.waiting_ui(ui) };
            theme::sort_rows(&mut list, self.ky.jobs, |j, col| match col {
                0 => Key::Num(j.number.as_i64().unwrap_or(0)),
                1 => Key::Text(j.task.clone()),
                2 => Key::Text(j.client.name.clone()),
                3 => Key::Text(j.data_center.as_ref().map(|d| d.name.clone()).unwrap_or_default()),
                4 => Key::Text(j.scheduled_start.clone().unwrap_or_default()),
                _ => Key::Text(j.status.clone()),
            });
            let step = super::keys::step(ui.ctx());
            let scroll = self.ky.scroll;
            if list.is_empty() {
                return theme::empty(ui, icon::WRENCH, "No jobs here.");
            }
            let cols = Columns(&[0.6, 2.4, 1.6, 1.2, 1.4, 1.3]);
            let mut picked = None;
            let mut more = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::table(ui, &cols, &["Job", "Task", "Client", "Data center", "Scheduled", "Status"], Some(&mut self.ky.jobs), |ui| {
                    let n = list.len();
                    for (i, j) in list.iter().enumerate() {
                        let selected = self.jb.job.as_ref().is_some_and(|x| x.id == j.id);
                        let service = [Some(j.service.name.clone()), j.service.label.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                        let task = if j.urgent { format!("{}  {}", icon::LIGHTNING, j.task) } else { j.task.clone() };
                        let cells = vec![
                            Cell::Muted(format!("#{}", text(&j.number))),
                            Cell::Two(task, service),
                            Cell::Rich(Lead::Flag(j.client.country.clone()), j.client.name.clone(), String::new()),
                            Cell::Muted(j.data_center.as_ref().map(|d| d.name.clone()).unwrap_or_default()),
                            Cell::Muted(local(&j.scheduled_start)),
                            Cell::Pill(status_name(&j.status), tone(&j.status)),
                        ];
                        let row = theme::row(ui, &cols, cells, selected, i + 1 == n);
                        if selected && scroll {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            picked = Some(j.id.clone());
                        }
                    }
                });
                if load_more(ui, &self.jb.next, self.loading_more) {
                    more = true;
                }
            });
            if more {
                self.loading_more = true;
                self.load_jobs_from(self.jb.next.clone());
            }
            self.ky.scroll = false;
            if let Some(d) = step {
                let current = list.iter().position(|j| self.jb.job.as_ref().is_some_and(|x| x.id == j.id));
                if let Some(i) = super::keys::moved(list.len(), current, d) {
                    picked = Some(list[i].id.clone());
                    self.ky.scroll = true;
                }
            }
            if let Some(id) = picked {
                self.open_job(id);
            }
        });
    }

    fn job_detail(&mut self, ui: &mut egui::Ui) {
        let Some(j) = self.jb.job.clone() else { return };
        let p = pal(ui);
        if theme::panel_head(ui, |ui| drop(theme::icon_tile(ui, icon::WRENCH, tone(&j.status), 40.0)), &format!("Job #{}", text(&j.number)), &j.task) {
            self.jb.job = None;
            return;
        }
        theme::panel_status(
            ui,
            |ui| {
                theme::pill(ui, &status_name(&j.status), tone(&j.status));
                if j.urgent {
                    theme::pill(ui, &format!("{}  Urgent", icon::LIGHTNING), Tone::Danger);
                }
            },
            |_| {},
        );
        let can_write = self.can("remotehands:write");
        let mut open: Option<ModalKind> = None;
        let id = j.id.clone();
        let action = |to: &'static str, label: &'static str| ModalKind::JobAction { id: id.clone(), to, label, message: String::new(), refund: false };
        if can_write && self.jb.busy {
            ui.spinner();
            ui.add_space(12.0);
        } else if can_write {
            theme::tools(ui, |ui| {
                match j.status.as_str() {
                    "REQUESTED" | "SCHEDULED" => {
                        if theme::primary(ui, format!("{}  Start", icon::PLAY)).clicked() {
                            open = Some(action("start", "Start"));
                        }
                    }
                    "AWAITING_CLIENT" => {
                        if theme::primary(ui, format!("{}  Resume", icon::PLAY)).clicked() {
                            open = Some(action("resume", "Resume"));
                        }
                    }
                    "IN_PROGRESS" => {
                        if theme::primary(ui, format!("{}  Complete", icon::CHECK)).clicked() {
                            open = Some(action("complete", "Complete"));
                        }
                        if theme::tool(ui, icon::PAUSE, "Wait for client").clicked() {
                            open = Some(action("pause", "Wait for the client"));
                        }
                    }
                    _ => {}
                }
                if matches!(j.status.as_str(), "REQUESTED" | "SCHEDULED" | "AWAITING_CLIENT")
                    && theme::tool(ui, icon::CALENDAR, if j.scheduled_start.is_some() { "Reschedule" } else { "Schedule" }).clicked()
                {
                    open = Some(ModalKind::JobSchedule { id: id.clone(), start: local(&j.scheduled_start), end: local(&j.scheduled_end), note: String::new() });
                }
                if OPEN.contains(&j.status.as_str()) {
                    if theme::tool(ui, icon::USER_PLUS, "Assign").clicked() {
                        open = Some(ModalKind::JobAssign { id: id.clone(), assigned: j.assigned_to.as_ref().map(|a| a.id.clone()), technician: j.technician.clone().unwrap_or_default() });
                    }
                    if theme::tool(ui, icon::CLOCK, "Log time").clicked() {
                        open = Some(ModalKind::JobTime { id: id.clone(), minutes: String::new() });
                    }
                    if theme::tool(ui, icon::CHAT_TEXT, "Post update").clicked() {
                        open = Some(ModalKind::JobUpdate { id: id.clone(), message: String::new(), internal: false });
                    }
                }
            });
        }

        theme::panel_card(ui, "Overview", |_| {}, |ui| {
            theme::kv_with(ui, "Client", |ui| {
                crate::art::flagged(ui, j.client.country.as_deref(), |ui| drop(ui.add(egui::Label::new(&j.client.name).truncate()).on_hover_text(&j.client.email)));
            });
            theme::kv(ui, "Service", [Some(j.service.name.clone()), j.service.label.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · "));
            theme::kv(ui, "Data center", j.data_center.as_ref().map(|d| d.name.clone()).unwrap_or_default());
            theme::kv(ui, "Requested", when(&j.created_at));
        });
        theme::panel_card(ui, "Work", |_| {}, |ui| {
            theme::kv(ui, "Scheduled", [local(&j.scheduled_start), local(&j.scheduled_end)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" – "));
            theme::kv(ui, "Responsible", j.assigned_to.as_ref().map(|a| a.name.clone()).unwrap_or_default());
            theme::kv(ui, "Technician", j.technician.clone().unwrap_or_default());
            theme::kv(ui, "Time used", format!("{} min", j.minutes_used));
            let yes_no = |b: bool| if b { RichText::new("Yes").color(p.warning) } else { RichText::new("No").color(p.muted) };
            theme::kv(ui, "Power off allowed", yes_no(j.power_off_allowed));
            theme::kv(ui, "Data loss accepted", yes_no(j.data_loss_accepted));
        });
        theme::panel_card(ui, "What the client asked", |_| {}, |ui| {
            theme::card_text(ui, |ui| {
                ui.label(if j.details.is_empty() { "—" } else { &j.details });
                if let Some(pref) = j.preference.as_ref().filter(|p| !p.is_empty()) {
                    theme::small(ui, format!("Preferred time: {pref}"));
                }
            });
        });
        if let Some(summary) = j.summary.as_ref().filter(|s| !s.is_empty()) {
            theme::panel_card(ui, "Summary", |_| {}, |ui| theme::card_text(ui, |ui| drop(ui.label(summary))));
        }

        theme::section(ui, "Timeline");
        for e in j.events.iter().rev() {
            let who = e.author.as_ref().map(|a| a.name.clone()).unwrap_or_else(|| if e.staff { "Staff".into() } else { j.client.name.clone() });
            let (fill, stroke, head) = if e.internal {
                (p.warning.gamma_multiply(0.1), p.warning.gamma_multiply(0.4), p.warning)
            } else if e.staff {
                (p.brand.gamma_multiply(0.1), p.brand.gamma_multiply(0.35), p.brand_strong)
            } else {
                (p.surface, p.line, p.muted)
            };
            Frame::new().fill(fill).stroke(Stroke::new(1.0, stroke)).corner_radius(8).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut head_text = format!("{who} · {}", when(&e.created_at));
                if e.internal {
                    head_text = format!("{}  Internal · {head_text}", icon::LOCK_SIMPLE);
                }
                ui.label(RichText::new(head_text).size(11.0).color(head));
                if let Some(s) = &e.status {
                    ui.label(RichText::new(format!("→ {}", status_name(s))).size(12.0).color(tone(s).color(p)));
                }
                if !e.message.is_empty() {
                    ui.label(&e.message);
                }
                for f in &e.files {
                    theme::small(ui, format!("{}  {} (open the job in the panel to download)", icon::PAPERCLIP, f.filename));
                }
            });
            ui.add_space(4.0);
        }
        ui.add_space(10.0);
        if can_write && !self.jb.busy {
            let cancel = matches!(j.status.as_str(), "REQUESTED" | "SCHEDULED" | "AWAITING_CLIENT" | "AWAITING_PAYMENT");
            let fail = j.status == "IN_PROGRESS";
            if cancel || fail {
                theme::danger_zone(ui, |ui| {
                    if fail && theme::danger_row(ui, "Couldn't be done", "Marks the job as failed", "Mark failed") {
                        open = Some(action("fail", "Mark as failed"));
                    }
                    if cancel && theme::danger_row(ui, "Cancel", "Cancels the job for the client", "Cancel job") {
                        open = Some(action("cancel", "Cancel the job"));
                    }
                });
            }
        }
        if let Some(kind) = open {
            self.modal = Some(Modal { kind, busy: false, error: None });
        }
        theme::panel_footer(ui, self.admin_url(&format!("remote-hands/{}", j.id)));
    }

    // --- Forms --------------------------------------------------------------------------------

    /// The remote hands forms' bodies. False when `kind` isn't one of them.
    pub(super) fn job_form(&self, ui: &mut egui::Ui, kind: &mut ModalKind) -> bool {
        let p = pal(ui);
        match kind {
            ModalKind::JobAction { to, label, message, refund, .. } => {
                ui.label(theme::bold(format!("{label}?")).size(17.0));
                let (needed, hint) = match *to {
                    "pause" => (true, "What you need from the client (they're emailed)"),
                    "complete" => (true, "What was done (the client sees this)"),
                    "fail" => (true, "Why it couldn't be done (the client sees this)"),
                    "cancel" => (false, "Why (optional, the client sees this)"),
                    _ => (false, "A note for the client's timeline (optional)"),
                };
                theme::small(ui, if needed { "Message (needed)" } else { "Message" });
                ui.add(egui::TextEdit::multiline(message).hint_text(hint).desired_rows(3).desired_width(f32::INFINITY).char_limit(4000));
                if matches!(*to, "cancel" | "fail") {
                    ui.checkbox(refund, "Refund what the client paid for it");
                }
                if *to == "complete" {
                    ui.label(RichText::new("Completing bills any time over the included minutes.").size(12.0).color(p.muted));
                }
            }
            ModalKind::JobSchedule { start, end, note, .. } => {
                ui.label(theme::bold("Schedule the work").size(17.0));
                ui.label(RichText::new("Times are in your computer's time zone. The client is told.").color(p.muted));
                egui::Grid::new("job-schedule").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    theme::small(ui, "Start");
                    ui.add(egui::TextEdit::singleline(start).hint_text("2026-12-11 14:00").desired_width(180.0));
                    ui.end_row();
                    theme::small(ui, "End");
                    ui.add(egui::TextEdit::singleline(end).hint_text("Optional").desired_width(180.0));
                    ui.end_row();
                    theme::small(ui, "Note");
                    ui.add(egui::TextEdit::singleline(note).hint_text("Optional, for the client").desired_width(280.0).char_limit(500));
                    ui.end_row();
                });
            }
            ModalKind::JobAssign { assigned, technician, .. } => {
                ui.label(theme::bold("Assign the job").size(17.0));
                let staff = self.staff.clone().unwrap_or_default();
                egui::Grid::new("job-assign").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    theme::small(ui, "Responsible");
                    let current = assigned.as_ref().and_then(|id| staff.iter().find(|s| &s.id == id)).map(|s| s.display()).unwrap_or_else(|| "Nobody".into());
                    egui::ComboBox::from_id_salt("job-assignee").selected_text(current).width(220.0).show_ui(ui, |ui| {
                        ui.selectable_value(assigned, None, "Nobody");
                        for s in &staff {
                            ui.selectable_value(assigned, Some(s.id.clone()), s.display());
                        }
                    });
                    ui.end_row();
                    theme::small(ui, "Technician");
                    ui.add(egui::TextEdit::singleline(technician).hint_text("The name the client sees").desired_width(220.0).char_limit(80));
                    ui.end_row();
                });
                if staff.is_empty() {
                    theme::small(ui, "Your sign-in can't list staff (staff:read), so only the technician's name can be set.");
                }
            }
            ModalKind::JobTime { minutes, .. } => {
                ui.label(theme::bold("Log time").size(17.0));
                theme::small(ui, "Minutes worked (negative to correct)");
                ui.add(egui::TextEdit::singleline(minutes).hint_text("20").desired_width(120.0));
            }
            ModalKind::JobUpdate { message, internal, .. } => {
                ui.label(theme::bold("Post an update").size(17.0));
                ui.add(egui::TextEdit::multiline(message).hint_text("What's happening").desired_rows(4).desired_width(f32::INFINITY).char_limit(4000));
                ui.checkbox(internal, "Internal: only staff see it (the client isn't emailed)");
            }
            _ => return false,
        }
        true
    }

    /// Starts a remote hands form's request. None when `kind` isn't one of them.
    pub(super) fn job_submit(&mut self, kind: &ModalKind) -> Option<Result<bool, String>> {
        Some(match kind {
            ModalKind::JobAction { id, to, message, refund, .. } => {
                if matches!(*to, "pause" | "complete" | "fail") && message.trim().is_empty() {
                    return Some(Err("Write a message for the client first.".into()));
                }
                self.job_call(id, "transition", json!({ "to": to, "message": message.trim(), "refund": refund }));
                Ok(true)
            }
            ModalKind::JobSchedule { id, start, end, note } => {
                let Some(start) = to_iso(start) else { return Some(Err("Write the start like 2026-12-11 14:00.".into())) };
                let end = if end.trim().is_empty() { None } else { Some(to_iso(end).ok_or("Write the end like 2026-12-11 16:00, or leave it empty.").map_err(String::from)) };
                let end = match end.transpose() {
                    Ok(e) => e,
                    Err(e) => return Some(Err(e)),
                };
                let mut body = json!({ "start": start, "end": end });
                if !note.trim().is_empty() {
                    body["note"] = json!(note.trim());
                }
                self.job_call(id, "schedule", body);
                Ok(true)
            }
            ModalKind::JobAssign { id, assigned, technician } => {
                self.job_call(id, "assign", json!({ "assignedToId": assigned, "technician": technician.trim() }));
                Ok(true)
            }
            ModalKind::JobTime { id, minutes } => match minutes.trim().parse::<i64>() {
                Ok(m) if m != 0 && m.abs() <= 1440 => {
                    self.job_call(id, "time", json!({ "minutes": m }));
                    Ok(true)
                }
                _ => Err("Enter the minutes, like 20 (or -10 to correct).".into()),
            },
            ModalKind::JobUpdate { id, message, internal } => {
                if message.trim().is_empty() {
                    return Some(Err("Write the update first.".into()));
                }
                self.jb.busy = true;
                let (api, id, body) = (self.api.clone(), id.clone(), json!({ "message": message.trim(), "internal": internal }));
                self.jobs.run(move || Msg::JobPosted(id.clone(), api.post::<serde_json::Value>(&format!("/remote-hands/{id}/updates"), body)));
                Ok(true)
            }
            _ => return None,
        })
    }
}
