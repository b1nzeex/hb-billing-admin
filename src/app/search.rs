//! Getting around fast: search everything from the title bar as you type (clients,
//! services by label or IP, invoice and order numbers, tickets), keyboard shortcuts, and
//! opening whatever a search result or a clicked notification points at.

use std::time::{Duration, Instant};

use eframe::egui::{self, Frame, Margin, RichText, Stroke, vec2};

use super::{Msg, Session, Tab};
use crate::api::{self, Client, Invoice, Order, Service, money, text};
use crate::art;
use crate::desktop::Target;
use crate::theme::{self, icon, pal};

/// The picture at the start of a search result.
enum Pic<'a> {
    Glyph(&'a str),
    Os(Option<&'a str>),
    Flag(&'a str),
}

/// The search box's id, for Ctrl+K, and where titlebar.rs leaves its rectangle.
pub fn field_id() -> egui::Id {
    egui::Id::NULL.with("global-search")
}
pub fn rect_id() -> egui::Id {
    egui::Id::NULL.with("global-search-rect")
}

/// Waits this long after the last keystroke before searching.
const DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct State {
    pub generation: u64,
    pub results: Option<api::SearchResults>,
    pub typed: String,
    pub changed_at: Option<Instant>,
    pub asked: String,
    pub open: bool,
    pub loading: bool,
}

/// What a keyboard shortcut asked for.
pub enum Shortcut {
    Search,
    Escape,
    Refresh,
    Tab(usize),
}

pub fn shortcuts(ctx: &egui::Context) -> Option<Shortcut> {
    ctx.input(|i| {
        let cmd = i.modifiers.command;
        if cmd && i.key_pressed(egui::Key::K) || cmd && i.key_pressed(egui::Key::F) {
            return Some(Shortcut::Search);
        }
        if i.key_pressed(egui::Key::Escape) {
            return Some(Shortcut::Escape);
        }
        if i.key_pressed(egui::Key::F5) {
            return Some(Shortcut::Refresh);
        }
        let digits = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9];
        if cmd {
            for (n, k) in digits.iter().enumerate() {
                if i.key_pressed(*k) {
                    return Some(Shortcut::Tab(n));
                }
            }
        }
        None
    })
}

impl Session {
    /// Searches once typing pauses.
    pub(super) fn search_tick(&mut self, ctx: &egui::Context) {
        let q = self.search.trim().to_string();
        if q != self.sr.typed {
            self.sr.typed = q.clone();
            self.sr.changed_at = Some(Instant::now());
            self.sr.open = q.chars().count() >= 2;
            if !self.sr.open {
                self.sr.results = None;
            }
        }
        let Some(at) = self.sr.changed_at else { return };
        if at.elapsed() < DEBOUNCE {
            ctx.request_repaint_after(DEBOUNCE - at.elapsed());
            return;
        }
        self.sr.changed_at = None;
        if q.chars().count() < 2 || q == self.sr.asked {
            return;
        }
        self.sr.asked = q.clone();
        self.sr.generation += 1;
        self.sr.loading = true;
        let (api, generation) = (self.api.clone(), self.sr.generation);
        self.jobs.run(move || Msg::Search(generation, api.get("/search", &[("q", q.as_str())])));
    }

    /// The results, under the search box.
    pub(super) fn search_popup(&mut self, ctx: &egui::Context) {
        if !self.sr.open {
            return;
        }
        let Some(anchor) = ctx.data(|d| d.get_temp::<egui::Rect>(rect_id())) else { return };
        let mut picked: Option<Target> = None;
        let mut open_client: Option<String> = None;
        let mut open_service: Option<String> = None;
        let mut open_invoice: Option<String> = None;
        let mut close = false;
        let area = egui::Area::new(egui::Id::NULL.with("search-popup")).order(egui::Order::Foreground).fixed_pos(anchor.left_bottom() + vec2(anchor.width() - 440.0, 6.0)).show(ctx, |ui| {
            let p = pal(ui);
            Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(Margin::same(10)).shadow(egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: egui::Color32::from_black_alpha(60) }).show(ui, |ui| {
                ui.set_width(420.0);
                ui.set_max_height(460.0);
                let Some(r) = self.sr.results.clone() else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        theme::muted(ui, "Searching…");
                    });
                    return;
                };
                if r.is_empty() {
                    theme::muted(ui, if self.sr.loading { "Searching…" } else { "Nothing matched. Try part of a name or email, an IP, or #1024." });
                    return;
                }
                egui::ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                    let item = |ui: &mut egui::Ui, glyph: Pic, title: String, sub: String, status: Option<&str>| -> bool {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.hovered() {
                            ui.painter().rect_filled(rect, 8, p.raised);
                        }
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(8.0, 3.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                        let (slot, _) = child.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
                        match glyph {
                            Pic::Glyph(g) => drop(child.painter().text(slot.center(), egui::Align2::CENTER_CENTER, g, egui::FontId::proportional(16.0), p.muted)),
                            Pic::Os(os) => art::paint_os(&child, slot, os),
                            Pic::Flag(code) => {
                                let flag = egui::Rect::from_center_size(slot.center(), vec2(16.0, 12.0));
                                let mut inner = child.new_child(egui::UiBuilder::new().max_rect(flag));
                                art::flag(&mut inner, Some(code));
                            }
                        }
                        child.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add(egui::Label::new(RichText::new(title).color(p.ink)).truncate());
                            ui.add(egui::Label::new(RichText::new(sub).size(12.0).color(p.muted)).truncate());
                        });
                        if let Some(s) = status {
                            child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| theme::status_pill(ui, s));
                        }
                        resp.clicked()
                    };
                    let heading = |ui: &mut egui::Ui, t: &str| {
                        ui.add_space(2.0);
                        ui.label(theme::bold(t.to_uppercase()).size(11.0).color(p.muted));
                    };
                    if !r.clients.is_empty() {
                        heading(ui, "Clients");
                        for c in &r.clients {
                            if item(ui, c.country.as_deref().filter(|x| art::country_name(x).is_some()).map_or(Pic::Glyph(icon::USERS), Pic::Flag), c.name.clone(), c.email.clone(), None) {
                                open_client = Some(c.id.clone());
                            }
                        }
                    }
                    if !r.services.is_empty() {
                        heading(ui, "Services");
                        for s in &r.services {
                            let title = [Some(s.name.clone()), s.label.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                            let sub = [Some(s.client.name.clone()), s.ip.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                            if item(ui, Pic::Os(s.os_name.as_deref()), title, sub, Some(&s.status)) {
                                open_service = Some(s.id.clone());
                            }
                        }
                    }
                    if !r.invoices.is_empty() {
                        heading(ui, "Invoices");
                        for i in &r.invoices {
                            if item(ui, Pic::Glyph(icon::RECEIPT), format!("Invoice #{} · {}", text(&i.number), money(i.total, &i.currency)), i.client.name.clone(), Some(&i.status)) {
                                open_invoice = Some(i.id.clone());
                            }
                        }
                    }
                    if !r.orders.is_empty() {
                        heading(ui, "Orders");
                        for o in &r.orders {
                            if item(ui, Pic::Glyph(icon::SHOPPING_CART), format!("Order #{}", text(&o.number)), o.client.name.clone(), Some(&o.status)) {
                                picked = Some(Target::Order(o.id.clone()));
                            }
                        }
                    }
                    if !r.tickets.is_empty() {
                        heading(ui, "Tickets");
                        for t in &r.tickets {
                            let who = t.client.as_ref().map(|c| c.name.clone()).or_else(|| t.guest_email.clone()).unwrap_or_default();
                            if item(ui, Pic::Glyph(icon::CHAT_CIRCLE_TEXT), format!("#{} · {}", text(&t.number), t.subject), format!("{who} · {}", t.department), Some(&t.status)) {
                                picked = Some(Target::Ticket(t.id.clone()));
                            }
                        }
                    }
                });
            });
        });
        // A click anywhere else closes it (the search box itself keeps it open).
        if ctx.input(|i| i.pointer.any_click()) && !area.response.contains_pointer() && !anchor.contains(ctx.input(|i| i.pointer.interact_pos().unwrap_or_default())) {
            close = true;
        }
        let api = self.api.clone();
        if let Some(id) = open_client {
            self.jobs.run(move || Msg::OpenClient(api.get(&format!("/clients/{id}"), &[])));
            close = true;
        } else if let Some(id) = open_service {
            self.jobs.run(move || Msg::OpenService(api.get(&format!("/services/{id}"), &[])));
            close = true;
        } else if let Some(id) = open_invoice {
            self.jobs.run(move || Msg::OpenInvoice(api.get(&format!("/invoices/{id}"), &[])));
            close = true;
        } else if let Some(t) = picked {
            self.open_target(t);
            close = true;
        }
        if close {
            self.sr.open = false;
        }
    }

    /// Opens what a notification or search result points at.
    pub(crate) fn open_target(&mut self, target: Target) {
        self.modal = None;
        match target {
            Target::Ticket(id) => {
                if self.can("tickets:read") {
                    self.switch(Tab::Tickets);
                    self.open_ticket(id);
                }
            }
            Target::Order(id) => {
                if self.can("orders:read") {
                    let api = self.api.clone();
                    self.jobs.run(move || Msg::OpenOrder(api.get(&format!("/orders/{id}"), &[])));
                }
            }
            Target::Job(id) => {
                if self.can("remotehands:read") {
                    self.switch(Tab::Jobs);
                    self.open_job(id);
                }
            }
        }
    }

    /// Escape closes the innermost thing open.
    pub(super) fn escape(&mut self) {
        if self.sr.open {
            self.sr.open = false;
        } else if self.modal.as_ref().is_some_and(|m| !m.busy) {
            self.modal = None;
        } else if self.prefs_open {
            self.prefs_open = false;
        } else {
            match self.tab {
                Tab::Tickets if self.ticket.is_some() => self.leave_ticket(),
                Tab::Clients => self.client = None,
                Tab::Services => self.service = None,
                Tab::Invoices => self.invoice = None,
                Tab::Orders => self.order = None,
                Tab::Jobs => self.jb.job = None,
                _ => {}
            }
        }
    }

    pub(super) fn handle_search(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Search(g, r) if g == self.sr.generation => {
                self.sr.loading = false;
                match r {
                    Ok(res) => self.sr.results = Some(res),
                    Err(e) if e.signed_out() => self.fail(e),
                    Err(_) => self.sr.results = Some(Default::default()),
                }
            }
            Msg::OpenClient(r) => match r {
                Ok(c) => self.show_client(c),
                Err(e) => self.fail(e),
            },
            Msg::OpenService(r) => match r {
                Ok(s) => self.show_service(s),
                Err(e) => self.fail(e),
            },
            Msg::OpenInvoice(r) => match r {
                Ok(i) => self.show_invoice(i),
                Err(e) => self.fail(e),
            },
            Msg::OpenOrder(r) => match r {
                Ok(o) => self.show_order(o),
                Err(e) => self.fail(e),
            },
            other => return self.handle_bulk(other),
        }
        true
    }

    fn show_client(&mut self, c: Client) {
        self.leave_ticket();
        self.tab = Tab::Clients;
        if self.clients.is_none() {
            self.load_clients();
        }
        self.select_client(c);
    }

    fn show_service(&mut self, s: Service) {
        self.tab = Tab::Services;
        if self.services.is_none() {
            self.load_services();
        }
        self.service = Some(s);
    }

    fn show_invoice(&mut self, i: Invoice) {
        self.tab = Tab::Invoices;
        self.invoice_filter = None;
        self.load_invoices();
        self.invoice = Some(i);
    }

    /// An order, even one the current filter doesn't list.
    fn show_order(&mut self, o: Order) {
        self.tab = Tab::Orders;
        let list = self.orders.get_or_insert_with(Vec::new);
        if !list.iter().any(|x| x.id == o.id) {
            list.insert(0, o.clone());
        }
        self.order = Some(o.id);
    }
}
