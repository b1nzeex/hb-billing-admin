//! Three more tabs: the dashboard (today's figures, each opening the list behind it), the
//! activity log, and finding a payment. Each reads the panel's desktop endpoints
//! (lib/api/routes-desktop.ts).

use std::time::Instant;

use eframe::egui::{self, Sense, Stroke, vec2};

use super::{Msg, Session, Tab, TicketFilter, load_more, merge, page_query};
use crate::api::{ActivityEntry, Dashboard, PaymentRow, money, text, when};
use crate::theme::{self, Cell, Columns, Lead, Tone, icon, pal};

#[derive(Default)]
pub struct State {
    pub dash: Option<Dashboard>,
    pub dash_error: Option<String>,

    pub activity: Option<Vec<ActivityEntry>>,
    pub activity_next: Option<String>,
    pub activity_gen: u64,
    pub activity_q: String,
    pub activity_who: Option<&'static str>,
    pub activity_typed: Option<Instant>,

    pub payments: Option<Vec<PaymentRow>>,
    pub payments_next: Option<String>,
    pub payments_gen: u64,
    pub payments_q: String,
    pub payments_gateway: Option<&'static str>,
    pub payments_typed: Option<Instant>,
}

/// Where a dashboard figure leads.
#[derive(Clone, Copy)]
enum Go {
    Tickets,
    MyTickets,
    Orders(&'static str),
    Services(Option<&'static str>),
    Invoices(Option<&'static str>),
    Jobs(Option<&'static str>),
    Panel(&'static str),
}

impl Session {
    pub(super) fn load_dashboard(&mut self) {
        let api = self.api.clone();
        self.jobs.run(move || Msg::Dashboard(api.get("/dashboard", &[])));
    }

    pub(super) fn load_activity(&mut self) {
        self.vw.activity_gen += 1;
        self.load_activity_from(None);
    }

    pub(super) fn load_activity_from(&mut self, cursor: Option<String>) {
        let (api, generation, more) = (self.api.clone(), self.vw.activity_gen, cursor.is_some());
        let (q, who) = (self.vw.activity_q.trim().to_string(), self.vw.activity_who.unwrap_or(""));
        self.jobs.run(move || Msg::Activity(generation, api.get("/activity", &page_query(&[("q", &q), ("who", who)], &cursor)), more));
    }

    pub(super) fn load_payments(&mut self) {
        self.vw.payments_gen += 1;
        self.load_payments_from(None);
    }

    pub(super) fn load_payments_from(&mut self, cursor: Option<String>) {
        let (api, generation, more) = (self.api.clone(), self.vw.payments_gen, cursor.is_some());
        let (q, gateway) = (self.vw.payments_q.trim().to_string(), self.vw.payments_gateway.unwrap_or(""));
        self.jobs.run(move || Msg::Payments(generation, api.get("/payments", &page_query(&[("q", &q), ("gateway", gateway)], &cursor)), more));
    }

    pub(super) fn handle_views(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Dashboard(r) => match r {
                Ok(d) => {
                    self.vw.dash = Some(d);
                    self.vw.dash_error = None;
                }
                Err(e) if e.1 == 404 => self.vw.dash_error = Some("This panel doesn't have the dashboard yet. Update the panel to see it.".into()),
                Err(e) => {
                    self.vw.dash_error = Some(e.0.clone());
                    self.fail(e);
                }
            },
            Msg::Activity(g, r, more) if g == self.vw.activity_gen => {
                self.loading_more = false;
                match r {
                    Ok(p) => {
                        self.vw.activity_next = p.next_cursor;
                        merge(&mut self.vw.activity, p.data, more);
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Payments(g, r, more) if g == self.vw.payments_gen => {
                self.loading_more = false;
                match r {
                    Ok(p) => {
                        self.vw.payments_next = p.next_cursor;
                        merge(&mut self.vw.payments, p.data, more);
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Activity(..) | Msg::Payments(..) => {}
            _ => return false,
        }
        true
    }

    /// Searches once typing pauses, for the activity and payments boxes.
    fn typed(at: &mut Option<Instant>) -> bool {
        if at.is_some_and(|t| t.elapsed().as_millis() >= 350) {
            *at = None;
            return true;
        }
        false
    }

    fn go(&mut self, go: Go) {
        match go {
            Go::Tickets => {
                self.ticket_filter = TicketFilter::NeedsReply;
                self.tickets = None;
                self.switch(Tab::Tickets);
                self.load_tickets();
            }
            Go::MyTickets => {
                self.ticket_filter = TicketFilter::All;
                self.tickets = None;
                self.switch(Tab::Tickets);
                self.load_tickets();
            }
            Go::Orders(f) => {
                self.order_filter = f;
                self.orders = None;
                self.switch(Tab::Orders);
                self.load_orders();
            }
            Go::Services(f) => {
                self.service_filter = f;
                self.services = None;
                self.switch(Tab::Services);
                self.load_services();
            }
            Go::Invoices(f) => {
                self.invoice_filter = f;
                self.invoices = None;
                self.switch(Tab::Invoices);
                self.load_invoices();
            }
            Go::Jobs(f) => {
                self.jb.filter = f;
                self.jb.list = None;
                self.switch(Tab::Jobs);
                self.load_jobs();
            }
            Go::Panel(path) => self.jobs.ctx.open_url(egui::OpenUrl::new_tab(self.admin_url(path))),
        }
    }

    // --- Dashboard ---------------------------------------------------------------------------

    pub(super) fn dashboard_ui(&mut self, ui: &mut egui::Ui) {
        let name = self.me.owner.as_ref().map(|o| o.name.split_whitespace().next().unwrap_or("").to_string()).unwrap_or_default();
        Self::page(ui, |ui| {
            Self::header(ui, &if name.is_empty() { "Dashboard".to_string() } else { format!("Hello, {name}") }, |ui| {
                if theme::tool(ui, icon::ARROWS_CLOCKWISE, "Refresh").clicked() {
                    self.load_dashboard();
                }
            });
            let Some(d) = self.vw.dash.clone() else {
                match self.vw.dash_error.clone() {
                    Some(e) => theme::empty(ui, icon::SQUARES_FOUR, &e),
                    None => self.waiting_ui(ui),
                }
                return;
            };
            let cur = d.currency.clone();
            let mut go: Option<Go> = None;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                // What needs doing.
                let mut todo: Vec<(&str, String, &str, Tone, Go)> = Vec::new();
                if let Some(t) = &d.tickets {
                    todo.push((icon::CHAT_CIRCLE_TEXT, t.awaiting_reply.to_string(), "Tickets awaiting a reply", Tone::Brand, Go::Tickets));
                }
                if let Some(o) = &d.orders {
                    todo.push((icon::SHIELD_WARNING, o.held.to_string(), "Orders held for review", Tone::Warning, Go::Orders("held")));
                    todo.push((icon::SHOPPING_CART, o.to_review.to_string(), "Orders to review", Tone::Brand, Go::Orders("pending")));
                }
                if let Some(s) = &d.services {
                    todo.push((icon::WARNING_CIRCLE, s.failed_setups.to_string(), "Failed setups", Tone::Danger, Go::Services(Some("PENDING"))));
                    todo.push((icon::X_CIRCLE, s.pending_cancellations.to_string(), "Cancellations to handle", Tone::Warning, Go::Panel("cancellations")));
                }
                if let Some(r) = &d.remote_hands {
                    todo.push((icon::WRENCH, r.to_schedule.to_string(), "Remote hands to schedule", Tone::Brand, Go::Jobs(Some("REQUESTED"))));
                }
                if !todo.is_empty() {
                    theme::section(ui, "Needs doing");
                    ui.add_space(4.0);
                    if let Some(g) = tiles(ui, &todo) {
                        go = Some(g);
                    }
                    ui.add_space(14.0);
                }

                // Money.
                let mut money_tiles: Vec<(&str, String, &str, Tone, Go)> = Vec::new();
                if let Some(i) = &d.invoices {
                    money_tiles.push((icon::RECEIPT, money(i.unpaid, &cur), "Unpaid", Tone::Brand, Go::Invoices(Some("UNPAID"))));
                    money_tiles.push((icon::CLOCK_COUNTER_CLOCKWISE, money(i.overdue, &cur), "Overdue", if i.overdue > 0 { Tone::Danger } else { Tone::Neutral }, Go::Invoices(Some("UNPAID"))));
                }
                if let Some(i) = &d.income {
                    money_tiles.push((icon::TREND_UP, money(i.today, &cur), "Income today", Tone::Success, Go::Panel("reports/annual-income")));
                    money_tiles.push((icon::CALENDAR_BLANK, money(i.month, &cur), "Income this month", Tone::Success, Go::Panel("reports/annual-income")));
                }
                if !money_tiles.is_empty() {
                    theme::section(ui, "Money");
                    ui.add_space(4.0);
                    if let Some(g) = tiles(ui, &money_tiles) {
                        go = Some(g);
                    }
                    if let Some(i) = &d.invoices {
                        ui.add_space(4.0);
                        theme::small(ui, format!("{} unpaid invoices, {} overdue. Income is after fees and refunds, in {cur}.", i.unpaid_count, i.overdue_count));
                    }
                    ui.add_space(14.0);
                }

                // Services and work.
                let mut work: Vec<(&str, String, &str, Tone, Go)> = Vec::new();
                if let Some(s) = &d.services {
                    work.push((icon::HARD_DRIVES, s.active.to_string(), "Active services", Tone::Success, Go::Services(Some("ACTIVE"))));
                    work.push((icon::CALENDAR_CHECK, s.renewing_this_week.to_string(), "Renewing in 7 days", Tone::Brand, Go::Services(Some("ACTIVE"))));
                }
                if let Some(t) = &d.tickets {
                    work.push((icon::USER_CIRCLE, t.assigned_to_me.to_string(), "Tickets assigned to you", Tone::Brand, Go::MyTickets));
                    work.push((icon::CHATS, t.open.to_string(), "Open tickets", Tone::Neutral, Go::MyTickets));
                }
                if let Some(r) = &d.remote_hands {
                    work.push((icon::TOOLBOX, r.open.to_string(), "Remote hands open", Tone::Neutral, Go::Jobs(None)));
                }
                if !work.is_empty() {
                    theme::section(ui, "Services and support");
                    ui.add_space(4.0);
                    if let Some(g) = tiles(ui, &work) {
                        go = Some(g);
                    }
                }
            });
            if let Some(g) = go {
                self.go(g);
            }
        });
    }

    // --- Activity log --------------------------------------------------------------------------

    pub(super) fn activity_ui(&mut self, ui: &mut egui::Ui) {
        if Self::typed(&mut self.vw.activity_typed) {
            self.vw.activity = None;
            self.load_activity();
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Activity log", |_| {});
            ui.horizontal(|ui| {
                let edit = ui.add(egui::TextEdit::singleline(&mut self.vw.activity_q).hint_text(format!("{}  Search action, details or email", icon::MAGNIFYING_GLASS)).desired_width(320.0));
                if edit.changed() {
                    self.vw.activity_typed = Some(Instant::now());
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
                }
                if theme::segments(ui, &mut self.vw.activity_who, &[(None, "Anyone"), (Some("staff"), "Staff"), (Some("client"), "Clients"), (Some("system"), "System")]) {
                    self.vw.activity = None;
                    self.load_activity();
                }
            });
            ui.add_space(10.0);
            let Some(list) = self.vw.activity.clone() else { return self.waiting_ui(ui) };
            if list.is_empty() {
                return theme::empty(ui, icon::LIST_MAGNIFYING_GLASS, "Nothing recorded matches that.");
            }
            let cols = Columns(&[1.6, 3.0, 1.6, 1.6, 1.1]);
            let mut open_client = None;
            let mut more = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::table(ui, &cols, &["What", "Details", "Who", "Client", "When"], None, |ui| {
                    let n = list.len();
                    for (i, e) in list.iter().enumerate() {
                        let who = match &e.user {
                            Some(u) if u.staff => Cell::Two(u.name.clone(), "Staff".into()),
                            Some(u) => Cell::Two(u.name.clone(), u.email.clone()),
                            // Done with an API key: the panel notes which one at the start of the details.
                            None => match e.details.as_deref().and_then(|d| d.strip_prefix("[API: ")).and_then(|d| d.split_once(']')) {
                                Some((key, _)) => Cell::Two("API key".into(), key.to_string()),
                                None => Cell::Muted("System".into()),
                            },
                        };
                        let client = match &e.client {
                            Some(c) => Cell::Rich(Lead::Flag(c.country.clone()), c.name.clone(), String::new()),
                            None => Cell::Muted(String::new()),
                        };
                        let cells = vec![Cell::Text(e.action.clone()), Cell::Muted(e.details.clone().unwrap_or_default()), who, client, Cell::Muted(when(&e.created_at))];
                        let row = theme::row(ui, &cols, cells, false, i + 1 == n);
                        let row = row.on_hover_text(e.details.clone().unwrap_or_else(|| e.action.clone()));
                        if row.clicked() {
                            open_client = e.client.as_ref().map(|c| c.id.clone());
                        }
                    }
                });
                if load_more(ui, &self.vw.activity_next, self.loading_more) {
                    more = true;
                }
            });
            if more {
                self.loading_more = true;
                self.load_activity_from(self.vw.activity_next.clone());
            }
            if let Some(id) = open_client.filter(|_| self.can("clients:read")) {
                let api = self.api.clone();
                self.jobs.run(move || Msg::OpenClient(api.get(&format!("/clients/{id}"), &[])));
            }
        });
    }

    // --- Payments --------------------------------------------------------------------------

    pub(super) fn payments_ui(&mut self, ui: &mut egui::Ui) {
        if Self::typed(&mut self.vw.payments_typed) {
            self.vw.payments = None;
            self.load_payments();
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Payments", |_| {});
            ui.horizontal(|ui| {
                let edit = ui.add(egui::TextEdit::singleline(&mut self.vw.payments_q).hint_text(format!("{}  Reference, amount, #invoice or email", icon::MAGNIFYING_GLASS)).desired_width(320.0));
                if edit.changed() {
                    self.vw.payments_typed = Some(Instant::now());
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
                }
                if theme::segments(ui, &mut self.vw.payments_gateway, &[(None, "All"), (Some("stripe"), "Stripe"), (Some("paypal"), "PayPal"), (Some("manual"), "Manual"), (Some("credit"), "Credit")]) {
                    self.vw.payments = None;
                    self.load_payments();
                }
            });
            ui.add_space(10.0);
            let Some(list) = self.vw.payments.clone() else { return self.waiting_ui(ui) };
            if list.is_empty() {
                return theme::empty(ui, icon::CURRENCY_DOLLAR, "No payments match that. Try a reference, an amount like 49.99, or #1024.");
            }
            let cols = Columns(&[1.1, 1.8, 2.2, 1.0, 1.1, 0.9, 1.0]);
            let mut picked = None;
            let mut more = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::table(ui, &cols, &["Date", "Client", "Reference", "Gateway", "Amount", "Invoice", "Status"], None, |ui| {
                    let n = list.len();
                    for (i, pay) in list.iter().enumerate() {
                        let amount = if pay.refund { Cell::Pill(money(pay.amount, &pay.currency), Tone::Danger) } else { Cell::Text(money(pay.amount, &pay.currency)) };
                        let reference = match &pay.description {
                            Some(d) if !d.is_empty() => Cell::Two(pay.reference.clone(), d.clone()),
                            _ => Cell::Text(pay.reference.clone()),
                        };
                        let cells = vec![
                            Cell::Muted(when(&pay.created_at)),
                            Cell::Rich(Lead::Flag(pay.client.country.clone()), pay.client.name.clone(), String::new()),
                            reference,
                            Cell::Muted(gateway_name(&pay.gateway)),
                            amount,
                            Cell::Text(format!("#{}", text(&pay.invoice.number))),
                            Cell::Status(pay.invoice.status.clone()),
                        ];
                        let fee = if pay.fee > 0 { format!("\nFee {}", money(pay.fee, &pay.currency)) } else { String::new() };
                        let row = theme::row(ui, &cols, cells, false, i + 1 == n).on_hover_text(format!("{}{fee}\nOpens invoice #{}", pay.reference, text(&pay.invoice.number)));
                        if row.clicked() {
                            picked = Some(pay.invoice.id.clone());
                        }
                    }
                });
                if load_more(ui, &self.vw.payments_next, self.loading_more) {
                    more = true;
                }
            });
            if more {
                self.loading_more = true;
                self.load_payments_from(self.vw.payments_next.clone());
            }
            if let Some(id) = picked {
                let api = self.api.clone();
                self.jobs.run(move || Msg::OpenInvoice(api.get(&format!("/invoices/{id}"), &[])));
            }
        });
    }
}

fn gateway_name(g: &str) -> String {
    match g {
        "stripe" => "Stripe".into(),
        "paypal" => "PayPal".into(),
        "manual" => "Manual".into(),
        "credit" => "Credit".into(),
        other => theme::status_label(other),
    }
}

/// A row of figure tiles that wrap, each opening where it leads.
fn tiles(ui: &mut egui::Ui, items: &[(&str, String, &str, Tone, Go)]) -> Option<Go> {
    let p = pal(ui);
    let mut go = None;
    let gap = 10.0;
    let per_row = ((ui.available_width() + gap) / (210.0 + gap)).floor().clamp(1.0, 5.0) as usize;
    let w = (ui.available_width() - gap * (per_row as f32 - 1.0)) / per_row as f32;
    for chunk in items.chunks(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (glyph, value, label, tone, target) in chunk {
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 74.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let c = tone.color(p);
                ui.painter().rect(rect, 10, if resp.hovered() { p.raised } else { p.surface }, Stroke::new(1.0, if resp.hovered() { p.brand.gamma_multiply(0.6) } else { p.line }), egui::StrokeKind::Inside);
                let square = egui::Rect::from_min_size(rect.left_center() + vec2(14.0, -20.0), vec2(40.0, 40.0));
                ui.painter().rect_filled(square, 9, c.gamma_multiply(0.15));
                ui.painter().text(square.center(), egui::Align2::CENTER_CENTER, *glyph, egui::FontId::proportional(20.0), c);
                let x = square.right() + 12.0;
                let clip = ui.painter().with_clip_rect(rect.shrink(4.0));
                clip.text(egui::pos2(x, rect.center().y + 1.0), egui::Align2::LEFT_BOTTOM, value, egui::FontId::new(21.0, egui::FontFamily::Name(theme::BOLD.into())), p.ink);
                clip.text(egui::pos2(x, rect.center().y + 3.0), egui::Align2::LEFT_TOP, *label, egui::FontId::proportional(12.5), p.muted);
                if resp.clicked() {
                    go = Some(*target);
                }
            }
        });
        ui.add_space(gap);
    }
    go
}
