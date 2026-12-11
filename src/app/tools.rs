//! Server tools on a service (live status and usage, console, control panel, reverse DNS,
//! reinstall, terminate) and the money tools on clients and invoices (credit, address,
//! payment reminders, refunds). Each calls the panel's own code (lib/api/routes-desktop.ts).

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, FontId, RichText, Sense, Stroke, vec2};
use serde_json::json;

use super::{Action, Modal, ModalKind, Msg, Session};
use crate::api::{self, Client, Invoice, Service, money, text};
use crate::theme::{self, icon, pal};

/// How often an open service's live usage refreshes.
const LIVE_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct State {
    pub usage: Option<api::Usage>,
    pub usage_for: Option<String>,
    pub usage_at: Option<Instant>,
    pub usage_loading: bool,
    pub busy: bool,
}

/// A chart value as text in its unit.
fn unit(value: f64, unit: &str) -> String {
    match unit {
        "percent" => format!("{value:.0}%"),
        "bytes" => {
            let (mut v, mut i) = (value, 0);
            let names = ["B", "KB", "MB", "GB", "TB"];
            while v >= 1024.0 && i < names.len() - 1 {
                v /= 1024.0;
                i += 1;
            }
            format!("{v:.1} {}", names[i])
        }
        "bitrate" => {
            let (mut v, mut i) = (value, 0);
            let names = ["bps", "Kbps", "Mbps", "Gbps"];
            while v >= 1000.0 && i < names.len() - 1 {
                v /= 1000.0;
                i += 1;
            }
            format!("{v:.1} {}", names[i])
        }
        _ => format!("{value:.1}"),
    }
}

/// A usage tile: what it measures, its latest value, and a small chart of every series.
fn tile(ui: &mut egui::Ui, chart: &api::UsageChart, width: f32) {
    let p = pal(ui);
    let colors = [theme::BRAND, p.success, p.warning];
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 78.0), Sense::hover());
    if let (Some(first), Some(last)) = (chart.labels.first(), chart.labels.last()) {
        resp.on_hover_text(format!("{first} – {last}"));
    }
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 8, p.side);
    painter.rect_stroke(rect, 8, Stroke::new(1.0, p.line_soft), egui::StrokeKind::Inside);
    let inner = rect.shrink(8.0);
    painter.text(inner.left_top(), Align2::LEFT_TOP, &chart.title, FontId::proportional(11.5), p.muted);
    let latest = |s: &api::UsageSeries| s.values.iter().rev().find(|v| v.is_finite()).copied();
    if let Some(v) = chart.series.first().and_then(latest) {
        painter.text(inner.left_top() + vec2(0.0, 15.0), Align2::LEFT_TOP, unit(v, &chart.unit), FontId::new(15.0, egui::FontFamily::Name(theme::BOLD.into())), p.ink);
    }
    // The other series, named in their colours, at the top right.
    let mut x = inner.right();
    for (i, s) in chart.series.iter().enumerate().rev() {
        if chart.series.len() < 2 {
            break;
        }
        if let Some(v) = latest(s) {
            let g = painter.layout_no_wrap(format!("{} {}", s.label, unit(v, &chart.unit)), FontId::proportional(10.5), colors[i % colors.len()]);
            x -= g.size().x;
            painter.galley(egui::pos2(x, inner.top()), g, colors[i % colors.len()]);
            x -= 8.0;
        }
    }
    let plot = egui::Rect::from_min_max(egui::pos2(inner.left(), inner.bottom() - 24.0), inner.max);
    let max = chart.series.iter().flat_map(|s| s.values.iter()).cloned().filter(|v| v.is_finite()).fold(0.0_f64, f64::max).max(1e-9);
    for (i, s) in chart.series.iter().enumerate() {
        let n = s.values.len();
        if n < 2 {
            continue;
        }
        let points: Vec<egui::Pos2> = s
            .values
            .iter()
            .enumerate()
            .map(|(k, v)| {
                let x = plot.left() + plot.width() * k as f32 / (n - 1) as f32;
                let y = plot.bottom() - plot.height() * (v.max(0.0) / max) as f32;
                egui::pos2(x, y)
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(1.5, colors[i % colors.len()])));
    }
}

impl Session {
    // --- Services ---------------------------------------------------------------------------

    /// Live usage for the open service, now and then while it's open.
    pub(super) fn live_tick(&mut self, s: &Service) {
        let stale = self.tl.usage_for.as_deref() != Some(&s.id) || self.tl.usage_at.is_none_or(|at| at.elapsed() > LIVE_EVERY);
        if stale && !self.tl.usage_loading && s.status == "ACTIVE" {
            if self.tl.usage_for.as_deref() != Some(&s.id) {
                self.tl.usage = None;
            }
            self.tl.usage_for = Some(s.id.clone());
            self.tl.usage_at = Some(Instant::now());
            self.tl.usage_loading = true;
            let (api, id) = (self.api.clone(), s.id.clone());
            self.jobs.run(move || Msg::Usage(id.clone(), api.get(&format!("/services/{id}/usage"), &[("range", "24h")])));
        }
    }

    fn service_call<T: serde::de::DeserializeOwned + Send + 'static>(&mut self, path: String, body: serde_json::Value, wrap: fn(api::Result<T>) -> Msg) {
        self.tl.busy = true;
        let api = self.api.clone();
        self.jobs.run(move || wrap(api.post(&path, body)));
    }

    /// The live status block and server tools in a service's detail panel.
    /// The everyday actions on a service, in one row: power, console and control panel.
    pub(super) fn service_actions(&mut self, ui: &mut egui::Ui, s: &Service) {
        if self.service_busy || self.tl.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                theme::muted(ui, "Waiting for the server…");
            });
            ui.add_space(12.0);
            return;
        }
        if s.status == "SUSPENDED" {
            theme::tools(ui, |ui| {
                if theme::primary(ui, format!("{}  Unsuspend", icon::PLAY)).clicked() {
                    self.confirm(format!("Unsuspend {}?", s.title()), "It's turned back on at its server, and billing treats it as active again.", "Unsuspend", false, Action::Unsuspend(s.id.clone()));
                }
            });
            return;
        }
        if s.status != "ACTIVE" || s.module.is_none() {
            return;
        }
        theme::tools(ui, |ui| {
            for (action, label) in s.power_actions() {
                let glyph = match *action {
                    "start" => icon::PLAY,
                    "restart" => icon::ARROW_CLOCKWISE,
                    "stop" => icon::STOP,
                    _ => icon::POWER,
                };
                if theme::tool(ui, glyph, label).clicked() {
                    self.confirm(
                        format!("{label} {}?", s.title()),
                        format!("This sends {} to the server for {}.", label.to_lowercase(), s.client.name),
                        label,
                        *action != "start",
                        Action::Power { id: s.id.clone(), action },
                    );
                }
            }
            if theme::tool(ui, icon::TERMINAL_WINDOW, "Console").on_hover_text("Opens in your browser").clicked() {
                self.service_call(format!("/services/{}/console", s.id), json!({}), Msg::OpenUrl);
            }
            if theme::tool(ui, icon::SIGN_IN, "Control panel").on_hover_text("Signs you in, in your browser").clicked() {
                self.service_call(format!("/services/{}/panel-login", s.id), json!({}), Msg::OpenUrl);
            }
        });
    }

    /// Live usage from the server, as tiles with small charts, while the service is open.
    pub(super) fn live_card(&mut self, ui: &mut egui::Ui, s: &Service) {
        if s.status != "ACTIVE" || s.module.is_none() {
            return;
        }
        self.live_tick(s);
        let p = pal(ui);
        let mut refresh = false;
        let loading = self.tl.usage_loading;
        let usage = self.tl.usage.clone().filter(|_| self.tl.usage_for.as_deref() == Some(&s.id));
        theme::panel_card(
            ui,
            "Live",
            |ui| {
                if loading {
                    ui.spinner();
                } else {
                    refresh = ui.add(egui::Button::new(RichText::new(icon::ARROWS_CLOCKWISE).color(p.muted)).frame(false)).on_hover_text("Ask the server again").clicked();
                }
            },
            |ui| match &usage {
                Some(u) => {
                    ui.add_space(4.0);
                    if let Some(e) = &u.error {
                        ui.label(RichText::new(format!("{}  {e}", icon::PLUG)).size(12.0).color(p.muted));
                        ui.add_space(6.0);
                    }
                    let charts: Vec<_> = u.charts.iter().take(4).collect();
                    for pair in charts.chunks(2) {
                        let w = if pair.len() == 2 { (ui.available_width() - 8.0) / 2.0 } else { ui.available_width() };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for chart in pair {
                                tile(ui, chart, w);
                            }
                        });
                        ui.add_space(8.0);
                    }
                    for f in &u.facts {
                        theme::kv(ui, &f.label, f.value.clone());
                    }
                    if let Some(note) = &u.note {
                        ui.add_space(4.0);
                        theme::small(ui, note);
                    }
                    ui.add_space(2.0);
                }
                None => {
                    ui.add_space(4.0);
                    theme::small(ui, if loading { "Asking the server…" } else { "Not loaded yet." });
                    ui.add_space(6.0);
                }
            },
        );
        if refresh {
            self.tl.usage_at = None;
            let (api, id) = (self.api.clone(), s.id.clone());
            self.jobs.run(move || Msg::ServiceSaved(api.post(&format!("/services/{id}/sync"), json!({})), Some("refreshed from its server")));
        }
    }

    /// The service's IP addresses, each with a copy button, and reverse DNS.
    pub(super) fn network_card(&mut self, ui: &mut egui::Ui, s: &Service) {
        let all: Vec<String> = s.ip.iter().cloned().chain(s.additional_ips.iter().cloned()).filter(|ip| !ip.is_empty()).collect();
        if all.is_empty() {
            return;
        }
        let ips: Vec<String> = all.iter().filter(|ip| !ip.contains('/')).cloned().collect();
        let can_rdns = self.can("services:write") && s.status == "ACTIVE" && s.module.is_some() && !ips.is_empty();
        let mut rdns = false;
        let mut copied = false;
        theme::panel_card(
            ui,
            "Network",
            |ui| {
                if can_rdns {
                    rdns = theme::card_link(ui, "Reverse DNS");
                }
            },
            |ui| {
                for ip in &all {
                    copied |= theme::copy_row(ui, ip);
                }
            },
        );
        if copied {
            self.done("Copied");
        }
        if rdns {
            self.modal = Some(Modal { kind: ModalKind::Rdns { id: s.id.clone(), ip: ips[0].clone(), ips, ptr: String::new() }, busy: false, error: None });
        }
    }

    /// Suspend, reinstall and terminate, apart from everything else.
    pub(super) fn service_danger(&mut self, ui: &mut egui::Ui, s: &Service) {
        let suspend = s.status == "ACTIVE";
        let reinstall = s.status == "ACTIVE" && s.module.is_some();
        let terminate = s.module.is_some() && s.status != "TERMINATED" && s.status != "CANCELLED";
        if !(suspend || reinstall || terminate) || self.service_busy || self.tl.busy {
            return;
        }
        let mut open: Option<ModalKind> = None;
        theme::danger_zone(ui, |ui| {
            if suspend && theme::danger_row(ui, "Suspend", "Turns it off until it's unsuspended", "Suspend") {
                open = Some(ModalKind::Suspend { id: s.id.clone(), name: s.title(), reason: String::new() });
            }
            if reinstall && theme::danger_row(ui, "Reinstall", "Erases the server and installs a fresh OS", "Reinstall") {
                let (api, id) = (self.api.clone(), s.id.clone());
                self.jobs.run(move || Msg::OsList(api.get(&format!("/services/{id}/operating-systems"), &[])));
                open = Some(ModalKind::Reinstall { id: s.id.clone(), name: s.title(), os: None, os_id: String::new(), hostname: s.label.clone().unwrap_or_default(), typed: String::new() });
            }
            if terminate && theme::danger_row(ui, "Terminate", "Removes it from its server for good", "Terminate") {
                open = Some(ModalKind::Terminate { id: s.id.clone(), name: s.title(), typed: String::new() });
            }
        });
        if let Some(kind) = open {
            self.modal = Some(Modal { kind, busy: false, error: None });
        }
    }

    // --- Clients ------------------------------------------------------------------------------

    /// Credit, address and email buttons on a client.
    pub(super) fn client_tools(&mut self, ui: &mut egui::Ui, c: &Client) {
        let mut open: Option<ModalKind> = None;
        theme::tools(ui, |ui| {
            if self.can("invoices:write") && theme::tool(ui, icon::COINS, "Credit").clicked() {
                open = Some(ModalKind::Credit { client_id: c.id.clone(), name: c.name(), amount: String::new(), description: String::new() });
            }
            if self.can("clients:write") {
                if theme::tool(ui, icon::MAP_PIN, "Address").clicked() {
                    open = Some(ModalKind::Address { client_id: c.id.clone(), name: c.name(), address: c.address.clone().unwrap_or_default(), country: c.country.clone().unwrap_or_default() });
                }
                if c.status != "CLOSED" {
                    if theme::tool(ui, icon::EYE, "View as client").on_hover_text("Opens their client area in your browser, read-only, for an hour").clicked() {
                        self.view_as(&c.id, false);
                    }
                    if theme::tool(ui, icon::SIGN_IN, "Sign in as client").on_hover_text("Their client area in your browser, able to make changes (not payments or security). Asks you to confirm it's you.").clicked() {
                        self.view_as(&c.id, true);
                    }
                }
                // A new sign-in email needs "confirm it's you", which only the panel can ask.
                if theme::tool(ui, icon::ENVELOPE_SIMPLE, "Email").on_hover_text("Changed in the panel, which asks you to confirm it's you").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(self.admin_url(&format!("clients/{}/profile", c.id))));
                }
            }
        });
        if let Some(kind) = open {
            self.modal = Some(Modal { kind, busy: false, error: None });
        }
    }

    // --- Invoices -----------------------------------------------------------------------------

    /// Reminder and refund buttons on an invoice.
    pub(super) fn invoice_tools(&mut self, ui: &mut egui::Ui, inv: &Invoice) {
        let mut open: Option<ModalKind> = None;
        theme::tools(ui, |ui| {
            if matches!(inv.status.as_str(), "UNPAID" | "COLLECTIONS") && inv.balance_due > 0 && theme::primary(ui, format!("{}  Record payment", icon::CURRENCY_DOLLAR)).clicked() {
                open = Some(ModalKind::Payment {
                    amount: format!("{}.{:02}", inv.balance_due / 100, inv.balance_due % 100),
                    invoice: inv.clone(),
                    method: "Bank transfer".into(),
                    reference: String::new(),
                    fee: String::new(),
                });
            }
            if matches!(inv.status.as_str(), "UNPAID" | "COLLECTIONS") && theme::tool(ui, icon::ENVELOPE, "Send reminder").clicked() {
                let (api, id) = (self.api.clone(), inv.id.clone());
                self.jobs.run(move || Msg::Reminded(api.post(&format!("/invoices/{id}/remind"), json!({}))));
            }
            if inv.payments.iter().any(|p| p.amount > 0) && theme::tool(ui, icon::ARROW_U_UP_LEFT, "Refund").clicked() {
                let (api, id) = (self.api.clone(), inv.id.clone());
                self.jobs.run(move || Msg::Refundable(api.get(&format!("/invoices/{id}/refundable"), &[])));
                open = Some(ModalKind::Refund {
                    invoice_id: inv.id.clone(),
                    number: text(&inv.number),
                    currency: inv.currency.clone(),
                    payments: None,
                    payment_id: String::new(),
                    amount: String::new(),
                    method: "original",
                    reason: String::new(),
                });
            }
        });
        if let Some(kind) = open {
            self.modal = Some(Modal { kind, busy: false, error: None });
        }
    }

    // --- Answers -------------------------------------------------------------------------------

    pub(super) fn handle_tools(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Usage(id, r) if self.tl.usage_for.as_deref() == Some(&id) => {
                self.tl.usage_loading = false;
                match r {
                    Ok(u) => self.tl.usage = Some(u),
                    Err(e) if e.signed_out() => self.fail(e),
                    Err(e) => self.tl.usage = Some(api::Usage { error: Some(e.0), ..Default::default() }),
                }
            }
            Msg::Usage(..) => self.tl.usage_loading = false,
            Msg::OpenUrl(r) => {
                self.tl.busy = false;
                match r {
                    Ok(u) => {
                        self.jobs.ctx.open_url(egui::OpenUrl::new_tab(&u.url));
                        self.done("Opened in your browser");
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::OsList(r) => {
                if let Some(Modal { kind: ModalKind::Reinstall { os, os_id, .. }, error, .. }) = &mut self.modal {
                    match r {
                        Ok(p) => {
                            if os_id.is_empty() {
                                if let Some(first) = p.data.first().and_then(|g| g.options.first()) {
                                    *os_id = first.id.clone();
                                }
                            }
                            *os = Some(p.data);
                        }
                        Err(e) => {
                            *os = Some(Vec::new());
                            *error = Some(e.0);
                        }
                    }
                }
            }
            Msg::Reinstalled(r) => {
                self.tl.busy = false;
                match r {
                    Ok(res) => {
                        self.modal = res.password.map(|secret| Modal {
                            kind: ModalKind::Secret { title: "Reinstall started".into(), body: format!("{} Save the new root password now: it isn't shown again.", res.message), secret },
                            busy: false,
                            error: None,
                        });
                        self.notice = Some("Reinstall started".into());
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Rdns(r) => {
                self.tl.busy = false;
                match r {
                    Ok(m) => self.done(m.message),
                    Err(e) => self.fail(e),
                }
            }
            Msg::Refundable(r) => {
                if let Some(Modal { kind: ModalKind::Refund { payments, payment_id, amount, currency, .. }, error, .. }) = &mut self.modal {
                    match r {
                        Ok(p) => {
                            let open: Vec<_> = p.data.into_iter().filter(|x| x.refundable > 0).collect();
                            if let Some(first) = open.first() {
                                *payment_id = first.id.clone();
                                *amount = super::cents_input(first.refundable);
                            }
                            if open.is_empty() {
                                *error = Some(format!("Nothing left to refund on this invoice ({}).", money(0, currency)));
                            }
                            *payments = Some(open);
                        }
                        Err(e) => {
                            *payments = Some(Vec::new());
                            *error = Some(e.0);
                        }
                    }
                }
            }
            Msg::Reminded(r) => match r {
                Ok(s) if s.sent => self.done("Reminder sent"),
                Ok(_) => self.error = Some("The reminder couldn't be sent (no email address, or email isn't set up).".into()),
                Err(e) => self.fail(e),
            },
            other => return self.handle_search(other),
        }
        true
    }

    // --- Forms ---------------------------------------------------------------------------------

    /// The tools' form bodies. False when `kind` isn't one of them.
    pub(super) fn tool_form(&self, ui: &mut egui::Ui, kind: &mut ModalKind) -> bool {
        let p = pal(ui);
        match kind {
            ModalKind::Credit { name, amount, description, .. } => {
                ui.label(theme::bold(format!("Credit for {name}")).size(17.0));
                ui.label(RichText::new("A positive amount adds credit; a negative one removes it (never below 0).").color(p.muted));
                egui::Grid::new("credit-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    theme::small(ui, "Amount");
                    ui.add(egui::TextEdit::singleline(amount).hint_text("25.00 or -25.00").desired_width(160.0));
                    ui.end_row();
                    theme::small(ui, "Reason");
                    ui.add(egui::TextEdit::singleline(description).hint_text("Shown on their credit history").desired_width(280.0).char_limit(300));
                    ui.end_row();
                });
            }
            ModalKind::Address { name, address, country, .. } => {
                ui.label(theme::bold(format!("Address for {name}")).size(17.0));
                egui::Grid::new("address-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    for (label, field) in [("Street", &mut address.address1), ("Line 2", &mut address.address2), ("City", &mut address.city), ("State / region", &mut address.state), ("Postcode", &mut address.postcode)] {
                        theme::small(ui, label);
                        ui.add(egui::TextEdit::singleline(field).desired_width(280.0).char_limit(150));
                        ui.end_row();
                    }
                    theme::small(ui, "Country");
                    ui.add(egui::TextEdit::singleline(country).hint_text("Two letters, e.g. US or GB").desired_width(120.0).char_limit(2));
                    ui.end_row();
                });
                theme::small(ui, "Leave every field empty to remove the address. States are matched to the panel's list for the country.");
            }
            ModalKind::Terminate { name, typed, .. } => {
                ui.label(RichText::new(format!("{}  Terminate {name}?", icon::WARNING_OCTAGON)).size(17.0).color(p.danger));
                ui.label(RichText::new("The server is removed from its node and the service is closed in billing. Its data is gone for good, and this can't be undone.").color(p.muted));
                theme::small(ui, "Type TERMINATE to confirm");
                ui.add(egui::TextEdit::singleline(typed).desired_width(200.0));
            }
            ModalKind::Reinstall { name, os, os_id, hostname, typed, .. } => {
                ui.label(RichText::new(format!("{}  Reinstall {name}?", icon::WARNING_OCTAGON)).size(17.0).color(p.danger));
                ui.label(RichText::new("Everything on the server is erased and a fresh operating system is installed with a new root password.").color(p.muted));
                match os {
                    None => drop(ui.horizontal(|ui| {
                        ui.spinner();
                        theme::muted(ui, "Asking the server which systems it offers…");
                    })),
                    Some(groups) if groups.is_empty() => {}
                    Some(groups) => {
                        let current = groups.iter().flat_map(|g| g.options.iter()).find(|o| &o.id == os_id).map(|o| o.name.clone()).unwrap_or_else(|| "Choose".into());
                        egui::Grid::new("reinstall-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Operating system");
                            egui::ComboBox::from_id_salt("reinstall-os").selected_text(current).width(260.0).show_ui(ui, |ui| {
                                for g in groups.iter() {
                                    ui.label(RichText::new(g.group.to_uppercase()).size(11.0).color(p.muted));
                                    for o in &g.options {
                                        ui.selectable_value(os_id, o.id.clone(), &o.name);
                                    }
                                }
                            });
                            ui.end_row();
                            theme::small(ui, "Hostname");
                            ui.add(egui::TextEdit::singleline(hostname).hint_text("Optional").desired_width(260.0).char_limit(253));
                            ui.end_row();
                        });
                        theme::small(ui, "Type REINSTALL to confirm");
                        ui.add(egui::TextEdit::singleline(typed).desired_width(200.0));
                    }
                }
            }
            ModalKind::Rdns { ips, ip, ptr, .. } => {
                ui.label(theme::bold("Reverse DNS").size(17.0));
                egui::Grid::new("rdns-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    theme::small(ui, "IP address");
                    egui::ComboBox::from_id_salt("rdns-ip").selected_text(ip.as_str()).width(220.0).show_ui(ui, |ui| {
                        for x in ips.iter() {
                            ui.selectable_value(ip, x.clone(), x);
                        }
                    });
                    ui.end_row();
                    theme::small(ui, "Hostname");
                    ui.add(egui::TextEdit::singleline(ptr).hint_text("server1.example.com, or empty to remove").desired_width(280.0).char_limit(253));
                    ui.end_row();
                });
            }
            ModalKind::Secret { title, body, secret } => {
                ui.label(theme::bold(title.as_str()).size(17.0));
                ui.label(RichText::new(body.as_str()).color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut secret.clone()).font(egui::TextStyle::Monospace).desired_width(260.0));
                    if theme::button(ui, format!("{}  Copy", icon::COPY)).clicked() {
                        ui.ctx().copy_text(secret.clone());
                    }
                });
            }
            ModalKind::Refund { number, currency, payments, payment_id, amount, method, reason, .. } => {
                ui.label(theme::bold(format!("Refund on invoice #{number}")).size(17.0));
                match payments {
                    None => drop(ui.spinner()),
                    Some(list) if list.is_empty() => {}
                    Some(list) => {
                        theme::small(ui, "Payment");
                        for pay in list.iter() {
                            let reference = pay.reference.as_ref().map(|r| format!(" ({r})")).unwrap_or_default();
                            let label = format!("{} · {}{reference} · {} left of {}", api::day(&pay.created_at), pay.gateway, money(pay.refundable, currency), money(pay.amount, currency));
                            if ui.radio(payment_id == &pay.id, label).clicked() {
                                *payment_id = pay.id.clone();
                                *amount = super::cents_input(pay.refundable);
                            }
                        }
                        egui::Grid::new("refund-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Amount");
                            ui.add(egui::TextEdit::singleline(amount).desired_width(140.0));
                            ui.end_row();
                            theme::small(ui, "How");
                            ui.vertical(|ui| {
                                ui.radio_value(method, "original", "Back to their card or PayPal");
                                ui.radio_value(method, "credit", "As account credit");
                                ui.radio_value(method, "record", "Already refunded elsewhere (just record it)");
                            });
                            ui.end_row();
                            theme::small(ui, "Reason");
                            ui.add(egui::TextEdit::singleline(reason).hint_text("Optional").desired_width(260.0).char_limit(200));
                            ui.end_row();
                        });
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// The tools' danger level and button label, for forms that have one.
    pub(super) fn tool_button(kind: &ModalKind) -> Option<(&'static str, bool)> {
        Some(match kind {
            ModalKind::Credit { .. } => ("Save credit", false),
            ModalKind::Address { .. } => ("Save address", false),
            ModalKind::Terminate { .. } => ("Terminate", true),
            ModalKind::Reinstall { .. } => ("Reinstall", true),
            ModalKind::Rdns { .. } => ("Save", false),
            ModalKind::Secret { .. } => ("Done", false),
            ModalKind::Refund { .. } => ("Refund", true),
            _ => return None,
        })
    }

    /// Starts a tool form's request. None when `kind` isn't one of them.
    pub(super) fn tool_submit(&mut self, kind: &ModalKind) -> Option<Result<bool, String>> {
        let api = self.api.clone();
        Some(match kind {
            ModalKind::Credit { client_id, amount, description, .. } => {
                let Some(cents) = api::parse_cents(amount).filter(|c| *c != 0) else { return Some(Err("Enter an amount like 25.00, or -25.00 to remove credit.".into())) };
                self.un.armed = Some(super::undo::Undo::Credit { client_id: client_id.clone(), amount: -cents });
                let (id, body) = (client_id.clone(), json!({ "amount": cents, "description": description.trim() }));
                self.jobs.run(move || Msg::ClientSaved(api.post(&format!("/clients/{id}/credit"), body)));
                Ok(true)
            }
            ModalKind::Address { client_id, address, country, .. } => {
                let empty = address.is_empty() && address.state.trim().is_empty() && country.trim().is_empty();
                let body = if empty {
                    json!({ "address": null })
                } else {
                    json!({ "address": {
                        "address1": address.address1.trim(), "address2": address.address2.trim(), "city": address.city.trim(),
                        "state": address.state.trim(), "postcode": address.postcode.trim(), "country": country.trim().to_uppercase(),
                    } })
                };
                let id = client_id.clone();
                self.jobs.run(move || Msg::ClientSaved(api.patch(&format!("/clients/{id}/address"), body)));
                Ok(true)
            }
            ModalKind::Terminate { id, typed, .. } => {
                if typed.trim() != "TERMINATE" {
                    return Some(Err("Type TERMINATE to confirm.".into()));
                }
                self.run(Action::Terminate(id.clone()));
                Ok(false)
            }
            ModalKind::Reinstall { id, os_id, hostname, typed, .. } => {
                if os_id.is_empty() {
                    return Some(Err("Choose an operating system.".into()));
                }
                if typed.trim() != "REINSTALL" {
                    return Some(Err("Type REINSTALL to confirm.".into()));
                }
                let mut body = json!({ "osId": os_id, "confirm": true });
                if !hostname.trim().is_empty() {
                    body["hostname"] = json!(hostname.trim());
                }
                self.service_call(format!("/services/{id}/reinstall"), body, Msg::Reinstalled);
                Ok(false)
            }
            ModalKind::Rdns { id, ip, ptr, .. } => {
                self.service_call(format!("/services/{id}/rdns"), json!({ "ip": ip, "ptr": ptr.trim() }), Msg::Rdns);
                Ok(false)
            }
            ModalKind::Secret { .. } => Ok(false),
            ModalKind::Refund { invoice_id, payment_id, amount, method, reason, payments, .. } => {
                if payment_id.is_empty() {
                    return Some(Err("Choose the payment to refund.".into()));
                }
                let left = payments.as_ref().and_then(|l| l.iter().find(|x| &x.id == payment_id)).map(|x| x.refundable).unwrap_or(0);
                let Some(cents) = api::parse_cents(amount).filter(|c| *c > 0 && *c <= left) else {
                    return Some(Err(format!("Enter an amount up to {}.", super::cents_input(left))));
                };
                let (inv, pay, body) = (invoice_id.clone(), payment_id.clone(), json!({ "amount": cents, "method": method, "reason": reason.trim() }));
                self.jobs.run(move || Msg::InvoiceSaved(api.post(&format!("/invoices/{inv}/payments/{pay}/refund"), body), "Refunded"));
                Ok(true)
            }
            _ => return None,
        })
    }
}
