//! Opening where you left off (the tab, each list's filter, the open item, the window and
//! the detail panel's width), the light or dark theme, and saying plainly when the panel
//! can't be reached instead of spinning.

use std::sync::atomic::{AtomicU32, Ordering};

use eframe::egui::{self, Frame, Margin, RichText, Stroke};
use serde_json::json;

use super::{DETAIL, Msg, SERVICE_STATUSES, Session, Tab, TicketFilter};
use crate::api::{JOB_STATUSES, TICKET_STATUSES};
use crate::store::{Settings, View};
use crate::theme::{self, icon, pal};

/// The detail panel's width, as last dragged (f32 bits).
static DETAIL_WIDTH: AtomicU32 = AtomicU32::new(0);

pub fn detail_width() -> f32 {
    match f32::from_bits(DETAIL_WIDTH.load(Ordering::Relaxed)) {
        w if (300.0..=520.0).contains(&w) => w,
        _ => DETAIL,
    }
}

pub fn set_detail_width(w: f32) {
    DETAIL_WIDTH.store(w.to_bits(), Ordering::Relaxed);
}

/// Dark, light, or as Windows is set.
pub fn apply_theme(ctx: &egui::Context, theme: &str) {
    ctx.set_theme(match theme {
        "dark" => egui::ThemePreference::Dark,
        "light" => egui::ThemePreference::Light,
        _ => egui::ThemePreference::System,
    });
}

/// The window's place and size and whether it's maximized, for next time. False when
/// nothing changed.
pub fn track_window(ctx: &egui::Context, settings: &mut Settings) -> bool {
    let (rect, maximized, minimized) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().maximized.unwrap_or(false), i.viewport().minimized.unwrap_or(false)));
    let mut changed = false;
    if minimized {
        return false;
    }
    if maximized != settings.maximized {
        settings.maximized = maximized;
        changed = true;
    }
    if let Some(r) = rect.filter(|_| !maximized) {
        let now = [r.left().round(), r.top().round(), r.width().round(), r.height().round()];
        if settings.window != Some(now) && now[2] >= 600.0 && now[3] >= 400.0 {
            settings.window = Some(now);
            changed = true;
        }
    }
    let w = detail_width();
    if settings.detail_width != Some(w) && w != DETAIL {
        settings.detail_width = Some(w);
        changed = true;
    }
    changed
}

fn tab_id(tab: Tab) -> &'static str {
    match tab {
        Tab::Dashboard => "dashboard",
        Tab::Clients => "clients",
        Tab::Services => "services",
        Tab::Invoices => "invoices",
        Tab::Payments => "payments",
        Tab::Tickets => "tickets",
        Tab::Orders => "orders",
        Tab::Jobs => "jobs",
        Tab::Activity => "activity",
    }
}

/// The &'static name in `options` that `saved` names.
fn known(options: impl IntoIterator<Item = &'static str>, saved: &str) -> Option<&'static str> {
    options.into_iter().find(|o| *o == saved)
}

impl Session {
    /// Where you are now, to save.
    pub(super) fn view(&self) -> View {
        let open = match self.tab {
            Tab::Clients => self.client.as_ref().map(|c| ("client", c.id.clone())),
            Tab::Services => self.service.as_ref().map(|s| ("service", s.id.clone())),
            Tab::Invoices => self.invoice.as_ref().map(|i| ("invoice", i.id.clone())),
            Tab::Tickets => self.ticket.as_ref().map(|t| ("ticket", t.id.clone())),
            Tab::Orders => self.order.clone().map(|id| ("order", id)),
            Tab::Jobs => self.jb.job.as_ref().map(|j| ("job", j.id.clone())),
            _ => None,
        };
        View {
            tab: tab_id(self.tab).into(),
            service_filter: self.service_filter.map(str::to_string),
            invoice_filter: self.invoice_filter.map(str::to_string),
            ticket_filter: match self.ticket_filter {
                TicketFilter::NeedsReply => "needs".into(),
                TicketFilter::All => "all".into(),
                TicketFilter::Status(s) => s.into(),
            },
            order_filter: self.order_filter.into(),
            job_filter: self.jb.filter.map(str::to_string),
            open: open.map(|(k, id)| (k.to_string(), id)),
        }
    }

    /// Back to where you were, as far as this sign-in can see.
    pub(super) fn restore(&mut self, v: &View) {
        if let Some(f) = &v.service_filter {
            self.service_filter = known(SERVICE_STATUSES.iter().map(|(k, _)| *k), f);
        }
        self.invoice_filter = match &v.invoice_filter {
            Some(f) => known(["UNPAID", "PAID", "COLLECTIONS", "REFUNDED", "CANCELLED"], f).or(self.invoice_filter),
            None if !v.tab.is_empty() => None,
            None => self.invoice_filter,
        };
        self.ticket_filter = match v.ticket_filter.as_str() {
            "needs" | "" => TicketFilter::NeedsReply,
            "all" => TicketFilter::All,
            s => known(TICKET_STATUSES.iter().map(|(k, _)| *k), s).map(TicketFilter::Status).unwrap_or(TicketFilter::NeedsReply),
        };
        if let Some(f) = known(["held", "pending", "all"], &v.order_filter) {
            self.order_filter = f;
        }
        self.jb.filter = v.job_filter.as_deref().and_then(|f| known(JOB_STATUSES.iter().map(|(k, _)| *k).chain(["ALL"]), f));

        if let Some((tab, ..)) = Tab::ALL.iter().find(|(t, ..)| tab_id(*t) == v.tab) {
            if self.allowed(*tab) {
                self.tab = *tab;
            }
        }
        let Some((kind, id)) = v.open.clone() else { return };
        let api = self.api.clone();
        match kind.as_str() {
            "client" if self.can("clients:read") => self.jobs.run(move || Msg::OpenClient(api.get(&format!("/clients/{id}"), &[]))),
            "service" if self.can("services:read") => self.jobs.run(move || Msg::OpenService(api.get(&format!("/services/{id}"), &[]))),
            "invoice" if self.can("invoices:read") => self.jobs.run(move || Msg::OpenInvoice(api.get(&format!("/invoices/{id}"), &[]))),
            "order" if self.can("orders:read") => self.jobs.run(move || Msg::OpenOrder(api.get(&format!("/orders/{id}"), &[]))),
            "ticket" if self.can("tickets:read") => self.open_ticket(id),
            "job" if self.can("remotehands:read") => self.open_job(id),
            _ => {}
        }
    }

    /// Where a list would be while it loads: a spinner, or why it can't load and a way to
    /// try again.
    pub(super) fn waiting_ui(&mut self, ui: &mut egui::Ui) {
        let reason = if self.online == Some(false) {
            Some(format!("Can't reach {}. Check your connection, or whether the panel is up.", self.api.host()))
        } else {
            self.error.clone().map(|e| format!("This list couldn't load: {e}"))
        };
        let Some(reason) = reason else {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.spinner());
            return;
        };
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            let p = pal(ui);
            ui.label(RichText::new(icon::PLUG).size(32.0).color(p.muted));
            ui.label(RichText::new(reason).color(p.muted));
            ui.add_space(6.0);
            if theme::tool(ui, icon::ARROWS_CLOCKWISE, "Try again").clicked() {
                self.error = None;
                self.refresh();
            }
        });
    }

    /// A strip under the title bar while the panel can't be reached.
    pub(super) fn offline_banner(&mut self, ui: &mut egui::Ui) {
        if self.online != Some(false) {
            return;
        }
        let p = pal(ui);
        let host = self.api.host();
        let mut retry = false;
        egui::Panel::top("offline").frame(Frame::new().fill(p.canvas).inner_margin(Margin { left: 20, right: 20, top: 12, bottom: 0 })).show(ui, |ui| {
            Frame::new().fill(p.danger.gamma_multiply(0.1)).stroke(Stroke::new(1.0, p.danger.gamma_multiply(0.4))).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}  Can't reach {host}", icon::WIFI_SLASH)).color(p.danger));
                    theme::small(ui, "What's shown may be out of date. The app keeps trying every 45 seconds.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        retry = theme::tool(ui, icon::ARROWS_CLOCKWISE, "Try now").clicked();
                    });
                });
            });
        });
        if retry {
            self.error = None;
            self.refresh();
        }
    }

    /// "Log in as the client" from the client panel: the panel makes a link that only works
    /// in your own signed-in browser.
    pub(super) fn view_as(&mut self, client_id: &str, edits: bool) {
        let (api, id) = (self.api.clone(), client_id.to_string());
        self.jobs.run(move || Msg::OpenUrl(api.post(&format!("/clients/{id}/view-as"), json!({ "edits": edits }))));
    }
}
