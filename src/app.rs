//! The window: sign-in, then clients, services, invoices, tickets and orders. Every API
//! call runs on a worker thread and comes back as a `Msg`, so the window never freezes
//! while the panel answers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Frame, Margin, RichText, Stroke, vec2};
use serde_json::json;

use crate::api::{self, Api, Client, ClientRef, Invoice, Me, Order, Page, PaymentResult, PowerResult, Release, Service, TICKET_STATUSES, Ticket, day, money, text, when};
use crate::art;
use crate::desktop;
use crate::store::{self, Settings};
use crate::theme::{self, Cell, Columns, Key, Lead, Tone, icon, pal};
use crate::titlebar;
use crate::update;

mod bulk;
mod extras;
mod keys;
mod paste;
mod remember;
mod undo;
mod views;

pub use search::{field_id as search_field_id, rect_id as search_rect_id};
mod jobs;
mod prefs;
mod search;
mod tools;

/// How often open lists and the sidebar counts refresh on their own.
const REFRESH: Duration = Duration::from_secs(45);
const SIDEBAR: f32 = titlebar::BRAND_WIDTH;
const DETAIL: f32 = 360.0;
/// How often a running app asks the panel for a newer build.
const UPDATE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

type R<T> = api::Result<T>;

enum Msg {
    SignInStarted(String, R<api::SignInStart>),
    /// The panel address, and the key or why there isn't one ("" when cancelled).
    SignInDone(String, Result<String, String>),
    Connected { result: R<(Api, Me)>, key: String },
    UpdateFound(Option<Release>),
    Installed(Result<(), String>),
    // Lists: the generation they were asked for (stale answers are dropped), the page,
    // and whether it continues the list ("Load more") or replaces it.
    Clients(u64, R<Page<Client>>, bool),
    ClientServices(String, R<Page<Service>>),
    ClientInvoices(String, R<Page<Invoice>>),
    ClientTickets(String, R<Page<Ticket>>),
    Services(u64, R<Page<Service>>, bool),
    ClientSaved(R<Client>),
    ServiceSaved(R<Service>, Option<&'static str>),
    Power(R<PowerResult>),
    Invoices(u64, R<Page<Invoice>>, bool),
    InvoiceSaved(R<Invoice>, &'static str),
    Paid(R<PaymentResult>),
    PickClients(u64, R<Page<Client>>),
    Tickets(u64, R<TicketPage>, bool),
    Ticket(R<Ticket>),
    TicketSaved(R<Ticket>),
    Orders(u64, R<Page<Order>>, bool),
    OrderDone(R<Order>),
    Badges { tickets: Option<String>, orders: Option<String>, jobs: Option<String>, waiting: usize },
    // Remote hands.
    Jobs(u64, R<(Vec<api::Job>, Option<String>)>, bool),
    Job(R<api::Job>),
    JobDone(R<api::JobResult>),
    JobPosted(String, R<serde_json::Value>),
    Staff(R<Page<api::StaffMember>>),
    // Tickets.
    Notes(String, R<Page<api::TicketNote>>),
    NoteAdded(R<api::TicketNote>),
    Presence(String, R<api::Presence>),
    Predefined(R<Page<api::Predefined>>),
    PredefinedBody(R<api::Body>),
    TicketStaff(String, R<Page<api::Named>>),
    Departments(R<Page<api::Named>>),
    TicketContext(String, R<extras::Context>),
    Downloaded(Result<std::path::PathBuf, String>),
    // Services.
    Usage(String, R<api::Usage>),
    OpenUrl(R<api::Url>),
    OsList(R<Page<api::OsGroup>>),
    Reinstalled(R<api::Reinstalled>),
    Rdns(R<api::Message>),
    // Billing.
    Refundable(R<Page<api::Refundable>>),
    Reminded(R<api::Sent>),
    // Search and opening things found or clicked.
    Search(u64, R<api::SearchResults>),
    OpenClient(R<Client>),
    OpenService(R<Service>),
    OpenInvoice(R<Invoice>),
    OpenOrder(R<Order>),
    Bulk(String),
    SetUp(Result<prefs::SetUp, String>),
    // Dashboard, activity log, payments.
    Dashboard(R<api::Dashboard>),
    Activity(u64, R<Page<api::ActivityEntry>>, bool),
    Payments(u64, R<Page<api::PaymentRow>>, bool),
}

/// Tickets, the cursor for more, and whether "needs a reply" (two lists merged) was cut short.
type TicketPage = (Vec<Ticket>, Option<String>, bool);

/// Runs a job on a worker thread and wakes the window when its answer is in.
#[derive(Clone)]
struct Jobs {
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl Jobs {
    fn run(&self, job: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Tab {
    Dashboard,
    Clients,
    Services,
    Invoices,
    Payments,
    Tickets,
    Orders,
    Jobs,
    Activity,
}

impl Tab {
    /// In sidebar order (Ctrl+1 … Ctrl+9 follow it). An empty scope: any sign-in.
    const ALL: [(Tab, &'static str, &'static str, &'static str); 9] = [
        (Tab::Dashboard, "Dashboard", icon::SQUARES_FOUR, ""),
        (Tab::Clients, "Clients", icon::USERS, "clients:read"),
        (Tab::Services, "Services", icon::HARD_DRIVES, "services:read"),
        (Tab::Invoices, "Invoices", icon::RECEIPT, "invoices:read"),
        (Tab::Payments, "Payments", icon::CURRENCY_DOLLAR, "invoices:read"),
        (Tab::Tickets, "Tickets", icon::CHAT_CIRCLE_TEXT, "tickets:read"),
        (Tab::Orders, "Orders", icon::SHOPPING_CART, "orders:read"),
        (Tab::Jobs, "Remote hands", icon::WRENCH, "remotehands:read"),
        (Tab::Activity, "Activity log", icon::LIST_BULLETS, "activity:read"),
    ];

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|t| t.0 == self).map(|t| t.1).unwrap_or("")
    }
}

#[derive(PartialEq, Clone, Copy)]
enum TicketFilter {
    /// Open or customer reply: waiting on staff.
    NeedsReply,
    Status(&'static str),
    All,
}

/// A consequential action, held until it's confirmed.
#[derive(Clone)]
enum Action {
    Order { id: String, action: &'static str, fraud: bool },
    Unsuspend(String),
    Power { id: String, action: &'static str },
    CancelInvoice(String),
    Bulk(bulk::Op, Vec<String>),
    Terminate(String),
    Uninstall,
}

#[derive(Clone)]
struct Line {
    description: String,
    amount: String,
    taxable: bool,
}

#[derive(Clone)]
struct NewInvoice {
    client: Option<ClientRef>,
    search: String,
    search_gen: u64,
    results: Option<Vec<Client>>,
    lines: Vec<Line>,
    due: String,
    notes: String,
    send_email: bool,
}

#[derive(Clone)]
enum ModalKind {
    Confirm { title: String, body: String, confirm: &'static str, danger: bool, action: Action },
    Suspend { id: String, name: String, reason: String },
    Payment { invoice: Invoice, amount: String, method: String, reference: String, fee: String },
    NewInvoice(NewInvoice),
    EditClient { id: String, first: String, last: String, company: String, phone: String, status: String, was_status: String },
    EditService { service: Service, label: String, status: String, cycle: String, price: String, due: String },
    EditInvoice { id: String, number: String, due: String, notes: String },
    AddLine { invoice_id: String, number: String, description: String, amount: String, taxable: bool },
    // Clients.
    Credit { client_id: String, name: String, amount: String, description: String },
    Address { client_id: String, name: String, address: api::Address, country: String },
    // Services.
    Terminate { id: String, name: String, typed: String },
    Reinstall { id: String, name: String, os: Option<Vec<api::OsGroup>>, os_id: String, hostname: String, typed: String },
    Rdns { id: String, ips: Vec<String>, ip: String, ptr: String },
    /// Shown once: a new root password.
    Secret { title: String, body: String, secret: String },
    // Invoices.
    Refund { invoice_id: String, number: String, currency: String, payments: Option<Vec<api::Refundable>>, payment_id: String, amount: String, method: &'static str, reason: String },
    BulkDue { op: bulk::Op, ids: Vec<String>, date: String },
    // Remote hands.
    JobAction { id: String, to: &'static str, label: &'static str, message: String, refund: bool },
    JobSchedule { id: String, start: String, end: String, note: String },
    JobAssign { id: String, assigned: Option<String>, technician: String },
    JobTime { id: String, minutes: String },
    JobUpdate { id: String, message: String, internal: bool },
}

const SERVICE_STATUSES: [(&str, &str); 5] = [("PENDING", "Pending"), ("ACTIVE", "Active"), ("SUSPENDED", "Suspended"), ("TERMINATED", "Terminated"), ("CANCELLED", "Cancelled")];
const CYCLES: [(&str, &str); 7] = [
    ("ONE_TIME", "One time"),
    ("MONTHLY", "Monthly"),
    ("QUARTERLY", "Quarterly"),
    ("SEMI_ANNUALLY", "Every 6 months"),
    ("ANNUALLY", "Yearly"),
    ("BIENNIALLY", "Every 2 years"),
    ("TRIENNIALLY", "Every 3 years"),
];

fn label_of<'a>(list: &'a [(&'a str, &'a str)], id: &'a str) -> &'a str {
    list.iter().find(|(k, _)| *k == id).map(|(_, l)| *l).unwrap_or(id)
}

/// YYYY-MM-DD, as the panel takes dates.
fn is_date(s: &str) -> bool {
    s.len() == 10 && s.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() })
}

fn cents_input(cents: i64) -> String {
    format!("{}{}.{:02}", if cents < 0 { "-" } else { "" }, cents.abs() / 100, cents.abs() % 100)
}

struct Modal {
    kind: ModalKind,
    busy: bool,
    error: Option<String>,
}

/// A browser sign-in waiting for staff to approve it in the panel.
struct Waiting {
    url: String,
    user_code: String,
    verify_url: String,
    cancel: Arc<AtomicBool>,
}

pub struct App {
    rx: Receiver<Msg>,
    jobs: Jobs,
    logo: Option<egui::TextureHandle>,
    settings: Settings,
    url_input: String,
    key_input: String,
    use_key: bool,
    connecting: bool,
    waiting: Option<Waiting>,
    login_error: Option<String>,
    session: Option<Session>,
    watcher: desktop::Watcher,
    tray: Option<desktop::Tray>,
    /// What the taskbar badge and tray tooltip show now (count, badge on).
    shown_waiting: Option<(usize, bool)>,
    /// Where you are and the window changed since the settings were last saved.
    unsaved_since: Option<Instant>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        desktop::set_context(&cc.egui_ctx);
        // The window's handle, for showing and hiding it from the tray.
        #[cfg(windows)]
        if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(cc) {
            if let raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() {
                desktop::set_window(h.hwnd.get());
            }
        }
        let (tx, rx) = channel();
        let jobs = Jobs { tx, ctx: cc.egui_ctx.clone() };
        let settings = store::load_settings();
        remember::apply_theme(&cc.egui_ctx, &settings.theme);
        if let Some(w) = settings.detail_width {
            remember::set_detail_width(w);
        }
        let mut app = Self {
            rx,
            jobs,
            logo: theme::load_logo(&cc.egui_ctx),
            url_input: settings.panel_url.clone(),
            watcher: desktop::Watcher::start(settings.notifications, desktop::Rules::from(&settings, &[])),
            tray: desktop::tray(),
            settings,
            key_input: String::new(),
            use_key: false,
            connecting: false,
            waiting: None,
            login_error: None,
            session: None,
            shown_waiting: None,
            unsaved_since: None,
        };
        // Sign straight back in with the saved key.
        if !app.settings.panel_url.is_empty() {
            if let Some(key) = store::load_key(&app.settings.panel_url) {
                app.connect(app.settings.panel_url.clone(), key);
            }
        }
        app
    }

    fn connect(&mut self, url: String, key: String) {
        self.connecting = true;
        self.login_error = None;
        self.jobs.run(move || {
            let result = (|| {
                let api = Api::new(&url, &key)?;
                let me: Me = api.get("/me", &[])?;
                Ok((api, me))
            })();
            Msg::Connected { result, key }
        });
    }

    /// Asks the panel to sign this computer in, opens the approval page in the browser,
    /// then waits for staff to approve it there.
    fn sign_in_with_browser(&mut self, url: String) {
        self.connecting = true;
        self.login_error = None;
        let device = format!("{} (Windows)", std::env::var("COMPUTERNAME").unwrap_or_else(|_| "This computer".into()));
        self.jobs.run(move || Msg::SignInStarted(url.clone(), api::start_sign_in(&url, &device)));
    }

    fn wait_for_approval(&mut self, ctx: &egui::Context, url: String, start: api::SignInStart) {
        ctx.open_url(egui::OpenUrl::new_tab(&start.verify_url));
        let cancel = Arc::new(AtomicBool::new(false));
        self.waiting = Some(Waiting { url: url.clone(), user_code: start.user_code.clone(), verify_url: start.verify_url.clone(), cancel: cancel.clone() });
        self.jobs.run(move || {
            let deadline = Instant::now() + Duration::from_secs(start.expires_in);
            let mut interval = Duration::from_secs(start.interval.max(2));
            let result = loop {
                std::thread::sleep(interval);
                if cancel.load(Ordering::Relaxed) {
                    break Err(String::new());
                }
                if Instant::now() > deadline {
                    break Err("The sign-in request expired. Try again.".into());
                }
                match api::poll_sign_in(&url, &start.device_code) {
                    Ok(api::SignInPoll::Approved { key }) => break Ok(key),
                    Ok(api::SignInPoll::Denied) => break Err("The sign-in was refused in the panel.".into()),
                    Ok(api::SignInPoll::Expired) => break Err("The sign-in request expired. Try again.".into()),
                    Ok(api::SignInPoll::SlowDown) => interval += Duration::from_secs(2),
                    // The panel or connection had a moment: keep asking until the deadline.
                    Ok(api::SignInPoll::Pending) | Err(_) => {}
                }
            };
            Msg::SignInDone(url, result)
        });
    }

    fn sign_out(&mut self, message: Option<String>) {
        if let Some(s) = &self.session {
            store::forget_key(s.api.base());
        }
        if let Ok(mut w) = self.watcher.watched.lock() {
            *w = None;
        }
        self.session = None;
        self.key_input.clear();
        self.login_error = message;
    }

    fn handle(&mut self, ctx: &egui::Context, msg: Msg) {
        match msg {
            Msg::SignInStarted(url, result) => {
                self.connecting = false;
                match result {
                    Ok(start) => self.wait_for_approval(ctx, url, start),
                    Err(e) => self.login_error = Some(e.0),
                }
            }
            Msg::SignInDone(url, result) => {
                // A cancelled wait that finishes after a new one started is ignored.
                if self.waiting.as_ref().is_none_or(|w| w.url != url) {
                    return;
                }
                self.waiting = None;
                match result {
                    Ok(key) => self.connect(url, key),
                    Err(e) if e.is_empty() => {}
                    Err(e) => self.login_error = Some(e),
                }
                desktop::show_window();
            }
            Msg::Connected { result, key } => {
                self.connecting = false;
                match result {
                    Ok((api, me)) => {
                        if let Err(e) = store::save_key(api.base(), &key) {
                            self.login_error = Some(e);
                        }
                        self.settings.panel_url = api.base().to_string();
                        store::save_settings(&self.settings);
                        self.key_input.clear();
                        if let Ok(mut w) = self.watcher.watched.lock() {
                            *w = Some(desktop::Watched { api: api.clone(), tickets: me.can("tickets:read"), orders: me.can("orders:read"), jobs: me.can("remotehands:read") });
                        }
                        let mut session = Session::new(api, me, self.jobs.clone());
                        // Back where you were last time.
                        session.restore(&self.settings.view.clone());
                        session.refresh();
                        session.check_for_update();
                        // Staff for assigning, and the departments that count as yours.
                        session.load_staff();
                        self.session = Some(session);
                    }
                    Err(e) if e.signed_out() => {
                        // The saved key stopped working: forget it and ask again.
                        store::forget_key(&self.settings.panel_url);
                        self.login_error = Some(signed_out_message(Some(&e.0)));
                    }
                    Err(e) => self.login_error = Some(e.0),
                }
            }
            other => {
                if let Some(s) = &mut self.session {
                    s.handle(other);
                }
            }
        }
    }

    fn login_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(titlebar::Event::Close) = titlebar::show(ui, self.logo.as_ref(), titlebar::Middle { page: "Sign in", search: None, online: None }) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let p = pal(ui);
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default().frame(Frame::new().fill(p.canvas)).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() - 460.0).max(20.0) / 2.0);
                Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::same(28)).show(ui, |ui| {
                    ui.set_width(340.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.horizontal(|ui| {
                            if let Some(logo) = &self.logo {
                                ui.add(egui::Image::new(egui::load::SizedTexture::new(logo.id(), vec2(40.0, 40.0))));
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.add_space(2.0);
                                ui.label(theme::bold("HOSTING BOT, LLC").size(18.0).color(p.ink));
                                ui.label(theme::bold("STAFF ADMIN").size(11.0).color(theme::BRAND));
                            });
                        });
                        ui.add_space(18.0);

                        if let Some(w) = &self.waiting {
                            theme::muted(ui, "Approve the sign-in in your browser. Check the panel shows this code:");
                            ui.add_space(6.0);
                            ui.vertical_centered(|ui| ui.label(theme::bold(&w.user_code).size(30.0).color(p.ink)));
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.spinner();
                                theme::muted(ui, "Waiting for approval…");
                            });
                            ui.add_space(8.0);
                            let (verify, cancel) = (w.verify_url.clone(), w.cancel.clone());
                            ui.horizontal(|ui| {
                                if theme::button(ui, format!("{}  Open the page again", icon::ARROW_SQUARE_OUT)).clicked() {
                                    ctx.open_url(egui::OpenUrl::new_tab(&verify));
                                }
                                if theme::button(ui, "Cancel").clicked() {
                                    cancel.store(true, Ordering::Relaxed);
                                    self.waiting = None;
                                }
                            });
                            return;
                        }

                        theme::small(ui, "Panel address");
                        let address = ui.add(egui::TextEdit::singleline(&mut self.url_input).hint_text("https://billing.example.com").desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7)));
                        ui.add_space(6.0);
                        let mut key_enter = false;
                        if self.use_key {
                            theme::small(ui, "API key");
                            let key = ui.add(egui::TextEdit::singleline(&mut self.key_input).password(true).hint_text("bp_live_…").desired_width(f32::INFINITY).margin(Margin::symmetric(10, 7)));
                            key_enter = key.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            theme::small(ui, "Create a key in the panel under Admin, API keys.");
                        }
                        theme::small(ui, format!("{}  Your sign-in is kept in Windows Credential Manager", icon::LOCK));
                        ui.add_space(12.0);
                        if let Some(e) = &self.login_error {
                            ui.label(RichText::new(e).color(p.danger));
                            ui.add_space(6.0);
                        }
                        if self.connecting {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                theme::muted(ui, "Connecting…");
                            });
                            return;
                        }
                        let label = if self.use_key { "Connect" } else { "Sign in with the panel" };
                        let go = ui.add_sized([ui.available_width(), 36.0], egui::Button::new(theme::bold(label).color(Color32::WHITE)).fill(theme::BRAND).stroke(Stroke::NONE));
                        let address_enter = address.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if go.clicked() || key_enter || (address_enter && !self.use_key) {
                            match api::normalize_base(&self.url_input) {
                                Ok(url) if self.use_key => self.connect(url, self.key_input.trim().to_string()),
                                Ok(url) => self.sign_in_with_browser(url),
                                Err(e) => self.login_error = Some(e.0),
                            }
                        }
                        ui.add_space(6.0);
                        let other = if self.use_key { "Sign in with the panel instead" } else { "Use an API key instead" };
                        if ui.link(other).clicked() {
                            self.use_key = !self.use_key;
                            self.login_error = None;
                        }
                    });
                });
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let screen = ui.max_rect();
        let ctx = ui.ctx().clone();
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(&ctx, msg);
        }
        // A clicked notification: open what it was about.
        if let Some(target) = desktop::take_clicked() {
            if let Some(s) = &mut self.session {
                s.open_target(target);
            }
        }
        self.show_waiting();
        // Alt+F4 and the taskbar's Close: like the close button.
        let mut close = ctx.input(|i| i.viewport().close_requested());
        match &mut self.session {
            None => self.login_ui(ui),
            Some(session) => match session.ui(ui, &mut self.settings, self.logo.as_ref(), &self.watcher) {
                Outcome::Stay => {}
                Outcome::SignOut => self.sign_out(None),
                Outcome::Ended => {
                    let reason = session.ended_reason.clone();
                    self.sign_out(Some(signed_out_message(reason.as_deref())));
                }
                Outcome::Close => close = true,
            },
        }
        if close {
            if self.session.is_some() && self.settings.close_to_tray && self.tray.is_some() {
                // Keep running in the tray, where notifications keep coming.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                desktop::hide_window();
            } else if !ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        titlebar::resize_edges(&ctx, screen);
        self.remember(&ctx);
    }
}

/// Why the app is back at sign-in, from what the panel said.
fn signed_out_message(reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) if r.to_lowercase().contains("expired") => "Your sign-in expired (they last 30 days). Sign in again to carry on.".into(),
        Some(r) if r.to_lowercase().contains("revoked") || r.to_lowercase().contains("invalid") => {
            format!("This computer's sign-in was turned off in the panel ({}). Sign in again to carry on.", r.trim_end_matches('.'))
        }
        Some(r) => format!("You've been signed out: {}. Sign in again to carry on.", r.trim_end_matches('.')),
        None => "Your sign-in has ended (it expired or was turned off in the panel). Sign in again.".into(),
    }
}

impl App {
    /// Saves where you are and the window's place, a moment after they change.
    fn remember(&mut self, ctx: &egui::Context) {
        let mut changed = remember::track_window(ctx, &mut self.settings);
        if let Some(s) = &self.session {
            let view = s.view();
            if view != self.settings.view {
                self.settings.view = view;
                changed = true;
            }
        }
        if changed && self.unsaved_since.is_none() {
            self.unsaved_since = Some(Instant::now());
        }
        match self.unsaved_since {
            Some(at) if at.elapsed() >= Duration::from_secs(1) => {
                store::save_settings(&self.settings);
                self.unsaved_since = None;
            }
            Some(_) => ctx.request_repaint_after(Duration::from_millis(1100)),
            None => {}
        }
    }
}

impl App {
    /// The waiting count on the taskbar icon and in the tray's tooltip, when it changes.
    fn show_waiting(&mut self) {
        let (count, summary) = match &self.session {
            Some(s) => {
                let mut parts = Vec::new();
                for (n, one, many) in [(&s.badges.0, "ticket", "tickets"), (&s.badges.1, "order", "orders"), (&s.badges.2, "job", "jobs")] {
                    if let Some(n) = n.as_ref().filter(|n| n.as_str() != "0") {
                        parts.push(format!("{n} {}", if n == "1" { one } else { many }));
                    }
                }
                (s.waiting, if parts.is_empty() { String::new() } else { format!("{} waiting", parts.join(", ")) })
            }
            None => (0, String::new()),
        };
        let now = (count, self.settings.taskbar_badge);
        if self.shown_waiting == Some(now) {
            return;
        }
        self.shown_waiting = Some(now);
        if let Some(icon) = desktop::badge_icon(if self.settings.taskbar_badge { count } else { 0 }) {
            desktop::set_taskbar_icon(&icon);
        }
        if let Some(tray) = &self.tray {
            tray.set_waiting(&summary);
        }
    }
}

/// What the signed-in window asks of the app after drawing.
enum Outcome {
    Stay,
    SignOut,
    /// The key stopped working.
    Ended,
    Close,
}

struct Session {
    api: Api,
    me: Me,
    jobs: Jobs,
    /// The key stopped working (expired, revoked): the app goes back to sign-in, saying why.
    ended: bool,
    ended_reason: Option<String>,
    prefs_open: bool,
    update: Option<Release>,
    updating: bool,
    update_checked_by_hand: bool,
    last_update_check: Instant,
    loading_more: bool,
    clients_next: Option<String>,
    services_next: Option<String>,
    invoices_next: Option<String>,
    tickets_next: Option<String>,
    tickets_capped: bool,
    orders_next: Option<String>,
    tab: Tab,
    last_refresh: Instant,
    online: Option<bool>,
    error: Option<String>,
    notice: Option<String>,
    badges: (Option<String>, Option<String>, Option<String>),
    /// Tickets and orders waiting, for the taskbar badge and tray tooltip.
    waiting: usize,
    modal: Option<Modal>,
    /// Active staff (for assigning), and the departments the signed-in staff member is
    /// picked for (none: every department).
    staff: Option<Vec<api::StaffMember>>,
    my_departments: Vec<String>,
    /// The notification rules need handing to the watcher again (e.g. departments came in).
    rules_dirty: bool,
    /// Installing, uninstalling or changing Startup is under way; and whether installing
    /// also adds it to Startup.
    setup_busy: bool,
    install_startup: bool,
    x: extras::State,
    ky: keys::State,
    un: undo::State,
    vw: views::State,
    jb: jobs::State,
    tl: tools::State,
    sr: search::State,
    bk: bulk::State,

    search: String,
    clients_gen: u64,
    clients: Option<Vec<Client>>,
    client: Option<Client>,
    client_services: Option<Vec<Service>>,
    client_invoices: Option<Vec<Invoice>>,
    client_tickets: Option<Vec<Ticket>>,

    service_filter: Option<&'static str>,
    services_gen: u64,
    services: Option<Vec<Service>>,
    service: Option<Service>,
    service_busy: bool,

    invoice_filter: Option<&'static str>,
    invoices_gen: u64,
    invoices: Option<Vec<Invoice>>,
    invoice: Option<Invoice>,

    ticket_filter: TicketFilter,
    tickets_gen: u64,
    tickets: Option<Vec<Ticket>>,
    ticket: Option<Ticket>,
    ticket_loading: bool,
    reply: String,
    reply_status: &'static str,
    saving_ticket: bool,

    order_filter: &'static str,
    orders_gen: u64,
    orders: Option<Vec<Order>>,
    order: Option<String>,
    order_busy: bool,
}

impl Session {
    fn new(api: Api, me: Me, jobs: Jobs) -> Self {
        let tab = Tab::Dashboard;
        Self {
            api,
            me,
            jobs,
            ended: false,
            ended_reason: None,
            prefs_open: false,
            update: None,
            updating: false,
            update_checked_by_hand: false,
            last_update_check: Instant::now(),
            loading_more: false,
            clients_next: None,
            services_next: None,
            invoices_next: None,
            tickets_next: None,
            tickets_capped: false,
            orders_next: None,
            tab,
            last_refresh: Instant::now(),
            online: None,
            error: None,
            notice: None,
            badges: (None, None, None),
            waiting: 0,
            modal: None,
            staff: None,
            my_departments: Vec::new(),
            rules_dirty: true,
            setup_busy: false,
            install_startup: true,
            x: Default::default(),
            ky: Default::default(),
            un: Default::default(),
            vw: Default::default(),
            jb: Default::default(),
            tl: Default::default(),
            sr: Default::default(),
            bk: Default::default(),
            search: String::new(),
            clients_gen: 0,
            clients: None,
            client: None,
            client_services: None,
            client_invoices: None,
            client_tickets: None,
            service_filter: None,
            services_gen: 0,
            services: None,
            service: None,
            service_busy: false,
            invoice_filter: Some("UNPAID"),
            invoices_gen: 0,
            invoices: None,
            invoice: None,
            ticket_filter: TicketFilter::NeedsReply,
            tickets_gen: 0,
            tickets: None,
            ticket: None,
            ticket_loading: false,
            reply: String::new(),
            reply_status: "ANSWERED",
            saving_ticket: false,
            order_filter: "held",
            orders_gen: 0,
            orders: None,
            order: None,
            order_busy: false,
        }
    }

    fn can(&self, scope: &str) -> bool {
        self.me.can(scope)
    }

    /// Whether this sign-in can open a tab.
    fn allowed(&self, tab: Tab) -> bool {
        Tab::ALL.iter().find(|(t, ..)| *t == tab).is_some_and(|(_, _, _, scope)| scope.is_empty() || self.can(scope))
    }

    fn admin_url(&self, path: &str) -> String {
        format!("{}/admin/{path}", self.api.base())
    }

    // --- Loading ------------------------------------------------------------------------

    fn refresh(&mut self) {
        self.last_refresh = Instant::now();
        match self.tab {
            Tab::Dashboard => self.load_dashboard(),
            Tab::Payments => self.load_payments(),
            Tab::Activity => self.load_activity(),
            Tab::Clients => self.load_clients(),
            Tab::Services => self.load_services(),
            Tab::Invoices => self.load_invoices(),
            Tab::Tickets => {
                self.load_tickets();
                if let Some(t) = &self.ticket {
                    self.open_ticket(t.id.clone());
                }
            }
            Tab::Orders => self.load_orders(),
            Tab::Jobs => {
                self.load_jobs();
                if let Some(j) = &self.jb.job {
                    self.open_job(j.id.clone());
                }
            }
        }
        self.load_badges();
    }

    fn switch(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.refresh();
        }
    }

    fn load_clients(&mut self) {
        self.clients_gen += 1;
        self.load_clients_from(None);
    }

    fn load_clients_from(&mut self, cursor: Option<String>) {
        let (api, generation, search, more) = (self.api.clone(), self.clients_gen, self.search.trim().to_string(), cursor.is_some());
        self.jobs.run(move || Msg::Clients(generation, api.get("/clients", &page_query(&[("search", &search)], &cursor)), more));
    }

    fn select_client(&mut self, client: Client) {
        let id = client.id.clone();
        self.client = Some(client);
        self.client_services = None;
        self.client_invoices = None;
        self.client_tickets = None;
        if self.can("services:read") {
            let (api, id) = (self.api.clone(), id.clone());
            self.jobs.run(move || Msg::ClientServices(id.clone(), api.get(&format!("/clients/{id}/services"), &[("limit", "50")])));
        }
        if self.can("invoices:read") {
            let (api, id) = (self.api.clone(), id.clone());
            self.jobs.run(move || Msg::ClientInvoices(id.clone(), api.get(&format!("/clients/{id}/invoices"), &[("limit", "8")])));
        }
        if self.can("tickets:read") {
            let api = self.api.clone();
            self.jobs.run(move || Msg::ClientTickets(id.clone(), api.get(&format!("/clients/{id}/tickets"), &[("limit", "8")])));
        }
    }

    fn load_services(&mut self) {
        self.services_gen += 1;
        self.load_services_from(None);
    }

    fn load_services_from(&mut self, cursor: Option<String>) {
        let (api, generation, status, more) = (self.api.clone(), self.services_gen, self.service_filter, cursor.is_some());
        self.jobs.run(move || Msg::Services(generation, api.get("/services", &page_query(&status.map(|s| ("status", s)).into_iter().collect::<Vec<_>>(), &cursor)), more));
    }

    fn load_invoices(&mut self) {
        self.invoices_gen += 1;
        self.load_invoices_from(None);
    }

    fn load_invoices_from(&mut self, cursor: Option<String>) {
        let (api, generation, status, more) = (self.api.clone(), self.invoices_gen, self.invoice_filter, cursor.is_some());
        self.jobs.run(move || Msg::Invoices(generation, api.get("/invoices", &page_query(&status.map(|s| ("status", s)).into_iter().collect::<Vec<_>>(), &cursor)), more));
    }

    /// Open and customer-reply tickets, newest activity first: the 100 newest of each.
    fn needs_reply(api: &Api) -> R<TicketPage> {
        let mut all = Vec::new();
        let mut capped = false;
        for status in ["OPEN", "CUSTOMER_REPLY"] {
            let page = api.get::<Page<Ticket>>("/tickets", &[("status", status), ("limit", "100")])?;
            capped |= page.next_cursor.is_some();
            all.extend(page.data);
        }
        all.sort_by(|a, b| b.last_reply_at.cmp(&a.last_reply_at));
        Ok((all, None, capped))
    }

    fn load_tickets(&mut self) {
        self.tickets_gen += 1;
        self.load_tickets_from(None);
    }

    fn load_tickets_from(&mut self, cursor: Option<String>) {
        let (api, generation, filter, more) = (self.api.clone(), self.tickets_gen, self.ticket_filter, cursor.is_some());
        self.jobs.run(move || {
            let page = |extra: &[(&str, &str)]| api.get::<Page<Ticket>>("/tickets", &page_query(extra, &cursor)).map(|p| (p.data, p.next_cursor, false));
            let result = match filter {
                TicketFilter::NeedsReply => Self::needs_reply(&api),
                TicketFilter::Status(s) => page(&[("status", s)]),
                TicketFilter::All => page(&[]),
            };
            Msg::Tickets(generation, result, more)
        });
    }

    fn open_ticket(&mut self, id: String) {
        if self.ticket.as_ref().is_none_or(|t| t.id != id) {
            self.reply.clear();
        }
        self.ticket_loading = true;
        let api = self.api.clone();
        self.jobs.run(move || Msg::Ticket(api.get(&format!("/tickets/{id}"), &[])));
    }

    fn load_orders(&mut self) {
        self.orders_gen += 1;
        self.load_orders_from(None);
    }

    fn load_orders_from(&mut self, cursor: Option<String>) {
        let (api, generation, filter, more) = (self.api.clone(), self.orders_gen, self.order_filter, cursor.is_some());
        self.jobs.run(move || {
            let extra: &[(&str, &str)] = match filter {
                "held" => &[("held", "true")],
                "pending" => &[("status", "PENDING")],
                _ => &[],
            };
            Msg::Orders(generation, api.get("/orders", &page_query(extra, &cursor)), more)
        });
    }

    fn load_badges(&mut self) {
        let api = self.api.clone();
        let (tickets, orders, jobs) = (self.can("tickets:read"), self.can("orders:read"), self.can("remotehands:read"));
        self.jobs.run(move || {
            let count = |n: usize| if n >= 100 { "99+".to_string() } else { n.to_string() };
            let t = tickets.then(|| Self::needs_reply(&api).ok()).flatten().map(|t| t.0.len());
            let o = orders.then(|| api.get::<Page<Order>>("/orders", &[("held", "true"), ("limit", "100")]).ok()).flatten().map(|p| p.data.len());
            let j = jobs.then(|| api.get::<Page<api::Job>>("/remote-hands", &[("status", "REQUESTED"), ("limit", "100")]).ok()).flatten().map(|p| p.data.len());
            Msg::Badges { tickets: t.map(count), orders: o.map(count), jobs: j.map(count), waiting: t.unwrap_or(0) + o.unwrap_or(0) + j.unwrap_or(0) }
        });
    }

    // --- Actions ------------------------------------------------------------------------

    fn patch_ticket(&mut self, ticket_id: String, body: serde_json::Value) {
        self.saving_ticket = true;
        let api = self.api.clone();
        self.jobs.run(move || Msg::TicketSaved(api.patch(&format!("/tickets/{ticket_id}"), body)));
    }

    fn run(&mut self, action: Action) {
        let api = self.api.clone();
        match action {
            Action::Order { id, action, fraud } => {
                self.order_busy = true;
                let body = if action == "cancel" { json!({ "fraud": fraud }) } else { json!({}) };
                self.jobs.run(move || Msg::OrderDone(api.post(&format!("/orders/{id}/{action}"), body)));
            }
            Action::Unsuspend(id) => {
                self.service_busy = true;
                self.jobs.run(move || Msg::ServiceSaved(api.post(&format!("/services/{id}/unsuspend"), json!({})), None));
            }
            Action::Power { id, action } => {
                self.service_busy = true;
                self.jobs.run(move || Msg::Power(api.post(&format!("/services/{id}/power"), json!({ "action": action }))));
            }
            Action::CancelInvoice(id) => {
                self.jobs.run(move || Msg::InvoiceSaved(api.post(&format!("/invoices/{id}/cancel"), json!({})), "Invoice cancelled"));
            }
            Action::Bulk(op, ids) => self.run_bulk(op, ids, String::new()),
            Action::Uninstall => {
                self.setup_busy = true;
                self.jobs.run(|| Msg::SetUp(crate::install::uninstall().map(|_| prefs::SetUp::Uninstalled)));
            }
            Action::Terminate(id) => {
                self.service_busy = true;
                self.jobs.run(move || Msg::ServiceSaved(api.post(&format!("/services/{id}/terminate"), json!({ "confirm": true })), Some("terminated")));
            }
        }
    }

    fn confirm(&mut self, title: impl Into<String>, body: impl Into<String>, confirm: &'static str, danger: bool, action: Action) {
        self.open_modal(ModalKind::Confirm { title: title.into(), body: body.into(), confirm, danger, action });
    }

    fn open_modal(&mut self, kind: ModalKind) {
        self.modal = Some(Modal { kind, busy: false, error: None });
    }

    fn new_invoice(&mut self, client: Option<ClientRef>) {
        self.open_modal(ModalKind::NewInvoice(NewInvoice {
            client,
            search: String::new(),
            search_gen: 0,
            results: None,
            lines: vec![Line { description: String::new(), amount: String::new(), taxable: true }],
            due: String::new(),
            notes: String::new(),
            send_email: true,
        }));
    }

    /// An error for the open form if there is one, otherwise for the window.
    fn fail(&mut self, e: api::ApiError) {
        self.un.armed = None;
        if e.unreachable() {
            self.online = Some(false);
        }
        if e.signed_out() {
            self.ended = true;
            self.ended_reason = Some(e.0);
            return;
        }
        match &mut self.modal {
            Some(m) if m.busy => {
                m.busy = false;
                m.error = Some(e.0);
            }
            _ => self.error = Some(e.0),
        }
    }

    fn done(&mut self, notice: impl Into<String>) {
        self.notice = Some(notice.into());
        self.error = None;
        if self.modal.as_ref().is_some_and(|m| m.busy) {
            self.modal = None;
        }
    }

    fn side_list<T>(&mut self, r: R<Page<T>>) -> Vec<T> {
        r.map(|p| p.data).unwrap_or_else(|e| {
            self.fail(e);
            Vec::new()
        })
    }

    fn handle(&mut self, msg: Msg) {
        let ok = !matches!(
            &msg,
            Msg::Clients(_, Err(_), _)
                | Msg::Services(_, Err(_), _)
                | Msg::Invoices(_, Err(_), _)
                | Msg::Tickets(_, Err(_), _)
                | Msg::Orders(_, Err(_), _)
                | Msg::Ticket(Err(_))
                | Msg::TicketSaved(Err(_))
                | Msg::ServiceSaved(Err(_), _)
                | Msg::ClientSaved(Err(_))
                | Msg::Power(Err(_))
                | Msg::InvoiceSaved(Err(_), _)
                | Msg::Paid(Err(_))
                | Msg::OrderDone(Err(_))
        );
        if ok {
            self.online = Some(true);
        }
        match msg {
            Msg::Connected { .. } => {}
            Msg::Clients(g, r, more) if g == self.clients_gen => {
                self.loading_more = false;
                match r {
                    Ok(p) => {
                        self.clients_next = p.next_cursor;
                        merge(&mut self.clients, p.data, more);
                    }
                    Err(e) => self.fail(e),
                }
            }
            // A side list that fails shows as empty; the error goes to the toast.
            Msg::ClientServices(id, r) if self.client.as_ref().is_some_and(|c| c.id == id) => self.client_services = Some(self.side_list(r)),
            Msg::ClientInvoices(id, r) if self.client.as_ref().is_some_and(|c| c.id == id) => self.client_invoices = Some(self.side_list(r)),
            Msg::ClientTickets(id, r) if self.client.as_ref().is_some_and(|c| c.id == id) => self.client_tickets = Some(self.side_list(r)),
            Msg::Services(g, r, more) if g == self.services_gen => match r {
                Ok(p) => {
                    self.loading_more = false;
                    self.services_next = p.next_cursor;
                    // Keep the open service current.
                    if let Some(open) = &self.service {
                        if let Some(fresh) = p.data.iter().find(|s| s.id == open.id) {
                            self.service = Some(fresh.clone());
                        }
                    }
                    merge(&mut self.services, p.data, more);
                }
                Err(e) => {
                    self.loading_more = false;
                    self.fail(e)
                }
            },
            Msg::ClientSaved(r) => match r {
                Ok(c) => {
                    self.done(format!("{} saved", c.name()));
                    self.offer_undo();
                    self.client = Some(c);
                    self.load_clients();
                }
                Err(e) => self.fail(e),
            },
            Msg::ServiceSaved(r, notice) => {
                self.service_busy = false;
                match r {
                    Ok(s) => {
                        self.done(match notice {
                            Some(n) => format!("{}: {n}", s.title()),
                            None => format!("{} is now {}", s.title(), s.status.to_lowercase()),
                        });
                        self.service = Some(s);
                        self.load_services();
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Power(r) => {
                self.service_busy = false;
                match r {
                    Ok(p) => self.done(p.message),
                    Err(e) => self.fail(e),
                }
            }
            Msg::Invoices(g, r, more) if g == self.invoices_gen => match r {
                Ok(p) => {
                    self.loading_more = false;
                    self.invoices_next = p.next_cursor;
                    if let Some(open) = &self.invoice {
                        if let Some(fresh) = p.data.iter().find(|i| i.id == open.id) {
                            self.invoice = Some(fresh.clone());
                        }
                    }
                    merge(&mut self.invoices, p.data, more);
                }
                Err(e) => {
                    self.loading_more = false;
                    self.fail(e)
                }
            },
            Msg::InvoiceSaved(r, notice) => match r {
                Ok(i) => {
                    self.done(format!("{notice}: #{}", text(&i.number)));
                    if notice == "Line removed from invoice" {
                        self.offer_undo();
                    } else {
                        self.un.armed = None;
                    }
                    self.invoice = Some(i);
                    if self.tab != Tab::Invoices {
                        self.tab = Tab::Invoices;
                        self.invoice_filter = None;
                    }
                    self.load_invoices();
                }
                Err(e) => self.fail(e),
            },
            Msg::Paid(r) => match r {
                Ok(p) => {
                    self.done(if p.paid { format!("Invoice #{} is paid in full", text(&p.invoice.number)) } else { format!("Payment recorded on invoice #{}", text(&p.invoice.number)) });
                    self.invoice = Some(p.invoice);
                    self.load_invoices();
                }
                Err(e) => self.fail(e),
            },
            Msg::PickClients(g, r) => {
                if let Some(Modal { kind: ModalKind::NewInvoice(form), .. }) = &mut self.modal {
                    if form.search_gen == g {
                        form.results = Some(r.map(|p| p.data).unwrap_or_default());
                    }
                }
            }
            Msg::Tickets(g, r, more) if g == self.tickets_gen => {
                self.loading_more = false;
                match r {
                    Ok((list, next, capped)) => {
                        self.tickets_next = next;
                        self.tickets_capped = capped;
                        merge(&mut self.tickets, list, more);
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Ticket(r) => {
                self.ticket_loading = false;
                match r {
                    Ok(t) => {
                        self.load_ticket_extras(&t);
                        self.ticket = Some(t);
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::TicketSaved(r) => {
                self.saving_ticket = false;
                let replied = std::mem::take(&mut self.x.sent_reply);
                match r {
                    Ok(t) => {
                        // A reply left the composer when it was held (undo.rs), so the box
                        // may already hold the next one: leave it alone.
                        self.un.in_flight = None;
                        self.done(if replied { format!("Reply sent on #{}", text(&t.number)) } else { format!("Ticket #{} saved", text(&t.number)) });
                        // Only if it's still the open one: you may have moved on while it sent.
                        if self.ticket.as_ref().is_some_and(|x| x.id == t.id) {
                            self.ticket = Some(t);
                        }
                        self.load_tickets();
                        self.load_badges();
                    }
                    Err(e) => {
                        // A reply that didn't go: back in the box, if the box is free.
                        if let Some(p) = self.un.in_flight.take().filter(|_| replied) {
                            if self.ticket.as_ref().is_some_and(|t| t.id == p.ticket_id) && self.reply.trim().is_empty() {
                                self.reply = p.message;
                                self.reply_status = p.status;
                                self.x.files = p.files;
                            }
                        }
                        self.fail(e);
                    }
                }
            }
            Msg::Orders(g, r, more) if g == self.orders_gen => {
                self.loading_more = false;
                match r {
                    Ok(p) => {
                        self.orders_next = p.next_cursor;
                        merge(&mut self.orders, p.data, more);
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::UpdateFound(release) => {
                let newer = release.filter(|r| api::newer_version(&r.version, env!("CARGO_PKG_VERSION")));
                if newer.is_none() && self.update_checked_by_hand {
                    self.notice = Some(format!("You have the newest version ({}).", env!("CARGO_PKG_VERSION")));
                }
                self.update_checked_by_hand = false;
                self.update = newer;
            }
            Msg::Installed(r) => match r {
                // The new version is starting; this one steps aside.
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    self.updating = false;
                    self.error = Some(e);
                }
            },
            Msg::OrderDone(r) => {
                self.order_busy = false;
                match r {
                    Ok(o) => {
                        self.done(format!("Order #{} is now {}", text(&o.number), o.status.to_lowercase()));
                        self.load_orders();
                        self.load_badges();
                    }
                    Err(e) => self.fail(e),
                }
            }
            Msg::Badges { tickets, orders, jobs, waiting } => {
                self.badges = (tickets, orders, jobs);
                self.waiting = waiting;
            }
            // The new features' answers, and answers for a search, filter or selection that
            // has since changed (handle_more drops those).
            other => self.handle_more(other),
        }
    }

    // --- Window -------------------------------------------------------------------------

    /// Draws the signed-in window. True when the user signs out.
    /// Draws the signed-in window and says what the app should do next.
    fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, logo: Option<&egui::TextureHandle>, watcher: &desktop::Watcher) -> Outcome {
        if self.ended {
            return Outcome::Ended;
        }
        let left = REFRESH.saturating_sub(self.last_refresh.elapsed());
        if left.is_zero() {
            self.refresh();
        } else {
            ui.ctx().request_repaint_after(left);
        }
        if self.last_update_check.elapsed() > UPDATE_EVERY {
            self.check_for_update();
        }

        let ctx = ui.ctx().clone();
        // Keyboard shortcuts (not while typing in a form, apart from Escape).
        match search::shortcuts(&ctx) {
            Some(search::Shortcut::Search) => ctx.memory_mut(|m| m.request_focus(search::field_id())),
            Some(search::Shortcut::Escape) => self.escape(),
            Some(search::Shortcut::Refresh) => self.refresh(),
            Some(search::Shortcut::Tab(n)) if self.modal.is_none() => {
                if let Some((tab, ..)) = Tab::ALL.iter().filter(|(t, ..)| self.allowed(*t)).nth(n) {
                    self.leave_ticket();
                    self.switch(*tab);
                }
            }
            _ => {}
        }
        if self.rules_dirty {
            self.rules_dirty = false;
            self.apply_rules(settings, watcher);
        }

        let mut outcome = Outcome::Stay;
        let search = (self.can("clients:read") || self.can("services:read") || self.can("tickets:read")).then_some(&mut self.search);
        match titlebar::show(ui, logo, titlebar::Middle { page: self.tab.name(), search, online: self.online }) {
            Some(titlebar::Event::Search) => {
                self.sr.open = false;
                self.leave_ticket();
                self.tab = Tab::Clients;
                self.client = None;
                self.load_clients();
            }
            Some(titlebar::Event::Close) => outcome = Outcome::Close,
            None => {}
        }
        self.search_tick(&ctx);

        if self.sidebar(ui) {
            outcome = Outcome::SignOut;
        }
        keys::set_blocked(&ctx, self.modal.is_some() || self.prefs_open || self.sr.open || self.ky.help);
        self.offline_banner(ui);
        self.update_banner(ui);
        self.install_banner(ui, settings);
        self.reply_tick();
        self.toast(ui);

        match self.tab {
            Tab::Dashboard => self.dashboard_ui(ui),
            Tab::Payments => self.payments_ui(ui),
            Tab::Activity => self.activity_ui(ui),
            Tab::Clients => self.clients_ui(ui),
            Tab::Services => self.services_ui(ui),
            Tab::Invoices => self.invoices_ui(ui),
            Tab::Tickets => self.tickets_ui(ui),
            Tab::Orders => self.orders_ui(ui),
            Tab::Jobs => self.jobs_ui(ui),
        }
        self.modal_ui(ui);
        self.prefs_ui(ui, settings, watcher);
        self.search_popup(&ctx);
        self.help_ui(&ctx);
        outcome
    }

    fn check_for_update(&mut self) {
        self.last_update_check = Instant::now();
        let api = self.api.clone();
        // A panel without updates (or a hiccup) just means no update is offered.
        self.jobs.run(move || Msg::UpdateFound(api.get::<api::Latest>("/app/latest", &[]).ok().and_then(|l| l.latest)));
    }

    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let Some(release) = self.update.clone() else { return };
        let p = pal(ui);
        egui::Panel::top("update").frame(Frame::new().fill(p.canvas).inner_margin(Margin { left: 20, right: 20, top: 12, bottom: 0 })).show(ui, |ui| {
            Frame::new().fill(p.brand.gamma_multiply(0.12)).stroke(Stroke::new(1.0, p.brand.gamma_multiply(0.4))).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}  Version {} is ready to install", icon::ARROW_CIRCLE_UP, release.version)).color(p.brand_strong));
                    if !release.notes.is_empty() {
                        ui.add(egui::Label::new(RichText::new(release.notes.lines().next().unwrap_or("")).color(p.muted)).truncate()).on_hover_text(&release.notes);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.updating {
                            ui.spinner();
                            theme::small(ui, "Downloading…");
                        } else {
                            if theme::primary(ui, "Install and restart").clicked() {
                                self.updating = true;
                                let api = self.api.clone();
                                self.jobs.run(move || Msg::Installed(update::install(&api, &release)));
                            }
                            if ui.add(egui::Button::new(RichText::new("Later").color(p.muted)).frame(false)).clicked() {
                                self.update = None;
                            }
                        }
                    });
                });
            });
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) -> bool {
        let p = pal(ui);
        let mut sign_out = false;
        egui::Panel::left("nav").exact_size(SIDEBAR).resizable(false).frame(Frame::new().fill(p.side).inner_margin(Margin::symmetric(10, 12))).show(ui, |ui| {
            let full = ui.max_rect();
            ui.painter().vline(full.right() + 10.0, full.y_range(), Stroke::new(1.0, p.line_soft));
            ui.spacing_mut().item_spacing.y = 3.0;
            for (tab, label, glyph, _) in Tab::ALL {
                if !self.allowed(tab) {
                    continue;
                }
                let badge = match tab {
                    Tab::Tickets => self.badges.0.clone().filter(|n| n != "0").map(|n| (n, Tone::Brand)),
                    Tab::Orders => self.badges.1.clone().filter(|n| n != "0").map(|n| (n, Tone::Warning)),
                    Tab::Jobs => self.badges.2.clone().filter(|n| n != "0").map(|n| (n, Tone::Brand)),
                    _ => None,
                };
                if nav_item(ui, glyph, label, self.tab == tab, badge).clicked() {
                    self.switch(tab);
                }
            }

            // Who you are, the app's preferences and its version, at the bottom.
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new(format!("{}  Sign out", icon::SIGN_OUT)).color(p.muted)).frame(false)).on_hover_text("Forgets this computer's sign-in").clicked() {
                        sign_out = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let gear = RichText::new(icon::GEAR).color(if self.prefs_open { p.brand_strong } else { p.muted });
                        if ui.add(egui::Button::new(gear).frame(false)).on_hover_text("Settings").clicked() {
                            self.prefs_open = !self.prefs_open;
                        }
                    });
                });
                let owner = self.me.owner.as_ref().map(|o| o.name.clone());
                ui.horizontal(|ui| {
                    theme::avatar(ui, owner.as_deref().unwrap_or("?"), 26.0, true);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add(egui::Label::new(RichText::new(owner.unwrap_or_else(|| self.me.name.clone())).size(13.0).color(p.ink)).truncate());
                        let expiry = self.me.expires_at.as_ref().map(|e| format!("Signed in until {}", e.get(..10).unwrap_or(e))).unwrap_or_else(|| "Signed in".into());
                        ui.add(egui::Label::new(RichText::new(expiry).size(11.0).color(p.muted)).truncate());
                    });
                });
                ui.painter().hline(ui.max_rect().x_range(), ui.min_rect().top() - 6.0, Stroke::new(1.0, p.line_soft));
            });
        });
        sign_out
    }

    fn toast(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let (msg, color, is_error) = match (&self.error, &self.notice) {
            (Some(e), _) => (e.clone(), p.danger, true),
            (None, Some(n)) => (n.clone(), p.success, false),
            _ => return,
        };
        egui::Panel::bottom("toast").frame(Frame::new().fill(p.canvas).inner_margin(Margin::symmetric(20, 10))).show(ui, |ui| {
            Frame::new().fill(color.gamma_multiply(0.12)).stroke(Stroke::new(1.0, color.gamma_multiply(0.4))).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let glyph = if is_error { icon::WARNING } else { icon::CHECK };
                    ui.label(RichText::new(format!("{glyph}  {msg}")).color(color));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new(icon::X).color(p.muted)).frame(false)).clicked() {
                            if self.un.pending.is_some() {
                                // Closing the notice sends the reply now rather than losing it.
                                self.send_pending();
                            }
                            self.error = None;
                            self.notice = None;
                        }
                        if !is_error && self.can_undo() && theme::tool(ui, icon::ARROW_COUNTER_CLOCKWISE, "Undo").clicked() {
                            self.undo();
                        }
                    });
                });
            });
        });
    }

    fn page(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
        let p = pal(ui);
        egui::CentralPanel::default().frame(Frame::new().fill(p.canvas).inner_margin(Margin { left: 20, right: 20, top: 16, bottom: 12 })).show(ui, add);
    }

    fn detail(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
        let p = pal(ui);
        let shown = egui::Panel::right(id.to_string()).default_size(remember::detail_width()).size_range(300.0..=520.0).resizable(true).frame(Frame::new().fill(p.side).inner_margin(Margin::same(18))).show(ui, |ui| {
            let r = ui.max_rect();
            ui.painter().vline(r.left() - 18.0, r.y_range(), Stroke::new(1.0, p.line_soft));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, add);
        });
        remember::set_detail_width(shown.response.rect.width().round());
    }

    fn header(ui: &mut egui::Ui, title: &str, right: impl FnOnce(&mut egui::Ui)) {
        ui.horizontal(|ui| {
            theme::title(ui, title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
        });
        ui.add_space(4.0);
    }

    // --- Clients ------------------------------------------------------------------------

    fn clients_ui(&mut self, ui: &mut egui::Ui) {
        if self.client.is_some() {
            Self::detail(ui, "client", |ui| self.client_detail(ui));
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Clients", |ui| {
                if !self.search.is_empty() && theme::button(ui, format!("{}  Clear search", icon::X)).clicked() {
                    self.search.clear();
                    self.load_clients();
                }
            });
            let Some(mut clients) = self.clients.clone() else { return self.waiting_ui(ui) };
            theme::sort_rows(&mut clients, self.ky.clients, |c, col| match col {
                0 => Key::Text(c.name()),
                1 => Key::Text(c.email.clone()),
                2 => Key::Text(c.country.clone().unwrap_or_default()),
                3 => Key::Num(c.credit_balance),
                _ => Key::Text(c.status.clone()),
            });
            let step = keys::step(ui.ctx());
            let scroll = self.ky.scroll;
            if clients.is_empty() {
                return theme::empty(ui, icon::USERS, "No clients match that search.");
            }
            let cols = Columns(&[2.2, 2.2, 0.8, 1.0, 0.9]);
            let mut picked = None;
            let mut more = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::table(ui, &cols, &["Client", "Email", "Country", "Credit", "Status"], Some(&mut self.ky.clients), |ui| {
                    let n = clients.len();
                    for (i, c) in clients.iter().enumerate() {
                        let selected = self.client.as_ref().is_some_and(|s| s.id == c.id);
                        let cells = vec![
                            Cell::Two(c.name(), c.company_name.clone().unwrap_or_else(|| "Personal".into())),
                            Cell::Muted(c.email.clone()),
                            match c.country.as_deref().filter(|x| !x.is_empty()) {
                                Some(code) => Cell::Rich(Lead::Flag(Some(code.into())), art::country_name(code).unwrap_or(code).into(), String::new()),
                                None => Cell::Muted(String::new()),
                            },
                            Cell::Text(money(c.credit_balance, &c.currency)),
                            Cell::Status(c.status.clone()),
                        ];
                        let row = theme::row(ui, &cols, cells, selected, i + 1 == n);
                        if selected && scroll {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            picked = Some(c.clone());
                        }
                    }
                });
                if load_more(ui, &self.clients_next, self.loading_more) {
                    more = true;
                }
            });
            if more {
                self.loading_more = true;
                self.load_clients_from(self.clients_next.clone());
            }
            self.ky.scroll = false;
            if let Some(d) = step {
                let current = clients.iter().position(|c| self.client.as_ref().is_some_and(|s| s.id == c.id));
                if let Some(i) = keys::moved(clients.len(), current, d) {
                    picked = Some(clients[i].clone());
                    self.ky.scroll = true;
                }
            }
            if let Some(c) = picked {
                self.select_client(c);
            }
        });
    }

    fn client_detail(&mut self, ui: &mut egui::Ui) {
        let Some(c) = self.client.clone() else { return };
        let sub = c.company_name.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| c.email.clone());
        if theme::panel_head(ui, |ui| drop(theme::avatar(ui, &c.name(), 40.0, false)), &c.name(), &sub) {
            self.client = None;
            return;
        }
        theme::panel_status(
            ui,
            |ui| {
                theme::status_pill(ui, &c.status);
            },
            |ui| {
                if self.can("clients:write") && theme::tool(ui, icon::PENCIL_SIMPLE, "Edit").clicked() {
                    self.open_modal(ModalKind::EditClient {
                        id: c.id.clone(),
                        first: c.first_name.clone(),
                        last: c.last_name.clone(),
                        company: c.company_name.clone().unwrap_or_default(),
                        phone: c.phone.clone().unwrap_or_default(),
                        status: c.status.clone(),
                        was_status: c.status.clone(),
                    });
                }
                if self.can("invoices:write") && theme::tool(ui, icon::PLUS, "New invoice").clicked() {
                    self.new_invoice(Some(ClientRef { id: c.id.clone(), email: c.email.clone(), name: c.name(), country: c.country.clone() }));
                }
            },
        );
        if let Some(note) = c.pinned_note.as_ref().filter(|n| !n.trim().is_empty()) {
            theme::notice(ui, Tone::Warning, icon::PUSH_PIN, "Pinned note", note);
        }
        self.client_tools(ui, &c);

        theme::panel_card(ui, "Contact", |_| {}, |ui| {
            theme::kv(ui, "Email", c.email.clone());
            theme::kv(ui, "Phone", c.phone.clone().unwrap_or_default());
            let country = c.country.as_deref().filter(|x| !x.is_empty());
            theme::kv_with(ui, "Country", |ui| match country {
                Some(code) => art::flagged(ui, Some(code), |ui| drop(ui.add(egui::Label::new(art::country_name(code).unwrap_or(code)).truncate()))),
                None => drop(ui.label(RichText::new("—").color(pal(ui).muted))),
            });
            if let Some(a) = c.address.as_ref().filter(|a| !a.is_empty()) {
                theme::kv(ui, "Address", a.one_line());
            }
            theme::kv(ui, "Discord", c.discord.as_ref().and_then(|d| d.username.clone()).unwrap_or_else(|| "Not linked".into()));
        });
        theme::panel_card(ui, "Account", |_| {}, |ui| {
            let credit = if c.credit_balance > 0 { RichText::new(money(c.credit_balance, &c.currency)).color(pal(ui).success) } else { RichText::new(money(c.credit_balance, &c.currency)) };
            theme::kv(ui, "Credit", credit);
            theme::kv(ui, "Client since", day(&c.created_at));
        });

        if self.can("services:read") {
            let list = self.client_services.clone();
            let mut picked = None;
            theme::panel_card(ui, "Services", |_| {}, |ui| match &list {
                None => theme::card_empty(ui, "Loading…"),
                Some(l) if l.is_empty() => theme::card_empty(ui, "No services"),
                Some(l) => {
                    for s in l {
                        let price = format!("{} / {}", money(s.recurring_amount, &s.currency), cycle(&s.billing_cycle));
                        let sub = [s.label.clone(), s.ip.clone(), Some(price)].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                        let os = s.os_name.clone();
                        let lead = move |ui: &egui::Ui, r: egui::Rect| art::paint_os(ui, r, os.as_deref());
                        if theme::list_row(ui, Some(&lead), &s.product.name, &sub, Some(&s.status)).clicked() {
                            picked = Some(s.clone());
                        }
                    }
                }
            });
            if let Some(s) = picked {
                self.service = Some(s);
                self.switch(Tab::Services);
            }
        }
        if self.can("invoices:read") {
            let list = self.client_invoices.clone();
            let mut picked = None;
            theme::panel_card(ui, "Recent invoices", |_| {}, |ui| match &list {
                None => theme::card_empty(ui, "Loading…"),
                Some(l) if l.is_empty() => theme::card_empty(ui, "No invoices"),
                Some(l) => {
                    for i in l {
                        if theme::list_row(ui, None, &format!("#{}  ·  {}", text(&i.number), money(i.total, &i.currency)), &format!("Due {}", day(&i.due_date)), Some(&i.status)).clicked() {
                            picked = Some(i.clone());
                        }
                    }
                }
            });
            if let Some(i) = picked {
                self.invoice = Some(i);
                self.invoice_filter = None;
                self.switch(Tab::Invoices);
            }
        }
        if self.can("tickets:read") {
            let list = self.client_tickets.clone();
            let mut picked = None;
            theme::panel_card(ui, "Recent tickets", |_| {}, |ui| match &list {
                None => theme::card_empty(ui, "Loading…"),
                Some(l) if l.is_empty() => theme::card_empty(ui, "No tickets"),
                Some(l) => {
                    for t in l {
                        if theme::list_row(ui, None, &format!("#{}  {}", text(&t.number), t.subject), &when(&t.last_reply_at), Some(&t.status)).clicked() {
                            picked = Some(t.id.clone());
                        }
                    }
                }
            });
            if let Some(id) = picked {
                self.ticket_filter = TicketFilter::All;
                self.switch(Tab::Tickets);
                self.open_ticket(id);
            }
        }
        theme::panel_footer(ui, self.admin_url(&format!("clients/{}", c.id)));
    }

    // --- Services -----------------------------------------------------------------------

    fn services_ui(&mut self, ui: &mut egui::Ui) {
        if self.service.is_some() {
            Self::detail(ui, "service", |ui| self.service_detail(ui));
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Services", |_| {});
            let changed = theme::segments(
                ui,
                &mut self.service_filter,
                &[(None, "All"), (Some("ACTIVE"), "Active"), (Some("SUSPENDED"), "Suspended"), (Some("PENDING"), "Pending"), (Some("TERMINATED"), "Terminated"), (Some("CANCELLED"), "Cancelled")],
            );
            if changed {
                self.services = None;
                self.load_services();
            }
            ui.add_space(10.0);
            if self.can("services:write") {
                self.bulk_bar(ui, false);
            }
            let Some(mut services) = self.services.clone() else { return self.waiting_ui(ui) };
            let off = usize::from(self.can("services:write"));
            theme::sort_rows(&mut services, self.ky.services, |s, col| match col.saturating_sub(off) {
                0 => Key::Text(s.product.name.clone()),
                1 => Key::Text(s.client.name.clone()),
                2 => Key::Text(s.ip.clone().unwrap_or_default()),
                3 => Key::Num(s.recurring_amount),
                4 => Key::Text(s.next_due_date.clone().unwrap_or_default()),
                _ => Key::Text(s.status.clone()),
            });
            let step = keys::step(ui.ctx());
            let scroll = self.ky.scroll;
            if services.is_empty() {
                return theme::empty(ui, icon::HARD_DRIVES, "No services here.");
            }
            let bulk = self.can("services:write");
            let cols = if bulk { Columns(&[0.3, 2.4, 1.6, 1.3, 1.2, 1.0, 1.0]) } else { Columns(&[2.4, 1.6, 1.3, 1.2, 1.0, 1.0]) };
            let labels: &[&str] = if bulk { &["", "Service", "Client", "IP address", "Price", "Next due", "Status"] } else { &["Service", "Client", "IP address", "Price", "Next due", "Status"] };
            let mut picked = None;
            let mut more = false;
            let all = !services.is_empty() && services.iter().all(|s| self.bk.services.contains(&s.id));
            let mut toggle_all = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let rows = |ui: &mut egui::Ui| {
                    let n = services.len();
                    for (i, s) in services.iter().enumerate() {
                        let selected = self.service.as_ref().is_some_and(|x| x.id == s.id);
                        let mut cells = if bulk { vec![Cell::Muted(String::new())] } else { Vec::new() };
                        cells.extend([
                            Cell::Rich(Lead::Os(s.os_name.clone()), s.product.name.clone(), [s.label.clone(), s.os_name.clone()].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ")),
                            Cell::Rich(Lead::Flag(s.client.country.clone()), s.client.name.clone(), String::new()),
                            Cell::Muted(s.ip.clone().unwrap_or_default()),
                            Cell::Text(format!("{} / {}", money(s.recurring_amount, &s.currency), cycle(&s.billing_cycle))),
                            Cell::Muted(day(&s.next_due_date)),
                            Cell::Status(s.status.clone()),
                        ]);
                        let row = theme::row(ui, &cols, cells, selected, i + 1 == n);
                        if selected && scroll {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if bulk && theme::row_check(ui, &row, self.bk.services.contains(&s.id)) {
                            if !self.bk.services.remove(&s.id) {
                                self.bk.services.insert(s.id.clone());
                            }
                        } else if row.clicked() {
                            picked = Some(s.clone());
                        }
                    }
                };
                if bulk {
                    toggle_all = theme::table_check(ui, &cols, labels, all, Some(&mut self.ky.services), rows);
                } else {
                    theme::table(ui, &cols, labels, Some(&mut self.ky.services), rows);
                }
                if load_more(ui, &self.services_next, self.loading_more) {
                    more = true;
                }
            });
            if toggle_all {
                if all {
                    self.bk.services.clear();
                } else {
                    self.bk.services.extend(services.iter().map(|s| s.id.clone()));
                }
            }
            if more {
                self.loading_more = true;
                self.load_services_from(self.services_next.clone());
            }
            self.ky.scroll = false;
            if let Some(d) = step {
                let current = services.iter().position(|s| self.service.as_ref().is_some_and(|x| x.id == s.id));
                if let Some(i) = keys::moved(services.len(), current, d) {
                    picked = Some(services[i].clone());
                    self.ky.scroll = true;
                }
            }
            if picked.is_some() {
                self.service = picked;
            }
        });
    }

    fn service_detail(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.service.clone() else { return };
        let sub = [s.label.clone(), s.ip.clone()].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        if theme::panel_head(ui, |ui| drop(art::os_icon(ui, s.os_name.as_deref(), 40.0)), &s.product.name, &sub) {
            self.service = None;
            return;
        }
        let can_write = self.can("services:write");
        theme::panel_status(
            ui,
            |ui| {
                theme::status_pill(ui, &s.status);
                if let Some(power) = &s.power_state {
                    let tone = if power.eq_ignore_ascii_case("running") || power.eq_ignore_ascii_case("on") { Tone::Success } else { Tone::Neutral };
                    theme::pill(ui, &format!("{}  {}", icon::POWER, theme::status_label(power)), tone);
                }
            },
            |ui| {
                if can_write && theme::tool(ui, icon::PENCIL_SIMPLE, "Edit").clicked() {
                    self.open_modal(ModalKind::EditService {
                        service: s.clone(),
                        label: s.label.clone().unwrap_or_default(),
                        status: s.status.clone(),
                        cycle: s.billing_cycle.clone(),
                        price: cents_input(s.recurring_amount),
                        due: day(&s.next_due_date),
                    });
                }
            },
        );
        if let Some(sus) = &s.suspension {
            let reason = [sus.reason.clone(), sus.message.clone()].into_iter().flatten().collect::<Vec<_>>().join(": ");
            theme::notice(ui, Tone::Warning, icon::WARNING, "Suspended", &reason);
        }
        if can_write {
            self.service_actions(ui, &s);
        }

        theme::panel_card(ui, "Overview", |_| {}, |ui| {
            let mut open_client = false;
            theme::kv_with(ui, "Client", |ui| {
                art::flagged(ui, s.client.country.as_deref(), |ui| {
                    open_client = ui.add(egui::Link::new(RichText::new(&s.client.name))).on_hover_text(&s.client.email).clicked();
                });
            });
            if open_client {
                self.search = s.client.email.clone();
                self.switch(Tab::Clients);
                self.load_clients();
            }
            theme::kv(ui, "Operating system", s.os_name.clone().unwrap_or_default());
            theme::kv(ui, "Data center", s.data_center.as_ref().map(|d| d.name.clone()).unwrap_or_default());
        });
        theme::panel_card(ui, "Billing", |_| {}, |ui| {
            theme::kv(ui, "Price", format!("{} / {}", money(s.recurring_amount, &s.currency), cycle(&s.billing_cycle)));
            theme::kv(ui, "Next due", day(&s.next_due_date));
            theme::kv(ui, "Registered", day(&s.registration_date));
        });
        self.live_card(ui, &s);
        self.network_card(ui, &s);
        if !s.options.is_empty() {
            theme::panel_card(ui, "Configuration", |_| {}, |ui| {
                for o in &s.options {
                    theme::kv(ui, &o.name, text(&o.value));
                }
            });
        }
        if can_write {
            self.service_danger(ui, &s);
        }
        theme::panel_footer(ui, self.admin_url(&format!("services/{}", s.id)));
    }

    // --- Invoices -----------------------------------------------------------------------

    fn invoices_ui(&mut self, ui: &mut egui::Ui) {
        if self.invoice.is_some() {
            Self::detail(ui, "invoice", |ui| self.invoice_detail(ui));
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Invoices", |ui| {
                if self.can("invoices:write") && self.can("clients:read") && theme::primary(ui, format!("{}  New invoice", icon::PLUS)).clicked() {
                    self.new_invoice(None);
                }
            });
            let changed = theme::segments(
                ui,
                &mut self.invoice_filter,
                &[(Some("UNPAID"), "Unpaid"), (Some("PAID"), "Paid"), (Some("COLLECTIONS"), "Collections"), (Some("REFUNDED"), "Refunded"), (Some("CANCELLED"), "Cancelled"), (None, "All")],
            );
            if changed {
                self.invoices = None;
                self.load_invoices();
            }
            ui.add_space(10.0);
            if self.can("invoices:write") {
                self.bulk_bar(ui, true);
            }
            let Some(mut invoices) = self.invoices.clone() else { return self.waiting_ui(ui) };
            let off = usize::from(self.can("invoices:write"));
            theme::sort_rows(&mut invoices, self.ky.invoices, |inv, col| match col.saturating_sub(off) {
                0 => Key::Num(inv.number.as_i64().unwrap_or(0)),
                1 => Key::Text(inv.client.name.clone()),
                2 => Key::Text(inv.issue_date.clone().unwrap_or_default()),
                3 => Key::Text(inv.due_date.clone().unwrap_or_default()),
                4 => Key::Num(inv.total),
                5 => Key::Num(inv.balance_due),
                _ => Key::Text(inv.status.clone()),
            });
            let step = keys::step(ui.ctx());
            let scroll = self.ky.scroll;
            if invoices.is_empty() {
                return theme::empty(ui, icon::RECEIPT, "No invoices here.");
            }
            let bulk = self.can("invoices:write");
            let cols = if bulk { Columns(&[0.3, 0.8, 2.0, 1.0, 1.0, 1.1, 1.1, 1.0]) } else { Columns(&[0.8, 2.0, 1.0, 1.0, 1.1, 1.1, 1.0]) };
            let labels: &[&str] = if bulk { &["", "Invoice", "Client", "Issued", "Due", "Total", "Balance", "Status"] } else { &["Invoice", "Client", "Issued", "Due", "Total", "Balance", "Status"] };
            let mut picked = None;
            let mut more = false;
            let all = invoices.iter().all(|i| self.bk.invoices.contains(&i.id));
            let mut toggle_all = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let rows = |ui: &mut egui::Ui| {
                    let n = invoices.len();
                    for (i, inv) in invoices.iter().enumerate() {
                        let selected = self.invoice.as_ref().is_some_and(|x| x.id == inv.id);
                        let mut cells = if bulk { vec![Cell::Muted(String::new())] } else { Vec::new() };
                        cells.extend([
                            Cell::Text(format!("#{}", text(&inv.number))),
                            Cell::Rich(Lead::Flag(inv.client.country.clone()), inv.client.name.clone(), String::new()),
                            Cell::Muted(day(&inv.issue_date)),
                            Cell::Muted(day(&inv.due_date)),
                            Cell::Text(money(inv.total, &inv.currency)),
                            if inv.balance_due > 0 { Cell::Text(money(inv.balance_due, &inv.currency)) } else { Cell::Muted("—".into()) },
                            Cell::Status(inv.status.clone()),
                        ]);
                        let row = theme::row(ui, &cols, cells, selected, i + 1 == n);
                        if selected && scroll {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if bulk && theme::row_check(ui, &row, self.bk.invoices.contains(&inv.id)) {
                            if !self.bk.invoices.remove(&inv.id) {
                                self.bk.invoices.insert(inv.id.clone());
                            }
                        } else if row.clicked() {
                            picked = Some(inv.clone());
                        }
                    }
                };
                if bulk {
                    toggle_all = theme::table_check(ui, &cols, labels, all, Some(&mut self.ky.invoices), rows);
                } else {
                    theme::table(ui, &cols, labels, Some(&mut self.ky.invoices), rows);
                }
                if load_more(ui, &self.invoices_next, self.loading_more) {
                    more = true;
                }
            });
            if toggle_all {
                if all {
                    self.bk.invoices.clear();
                } else {
                    self.bk.invoices.extend(invoices.iter().map(|i| i.id.clone()));
                }
            }
            if more {
                self.loading_more = true;
                self.load_invoices_from(self.invoices_next.clone());
            }
            self.ky.scroll = false;
            if let Some(d) = step {
                let current = invoices.iter().position(|i| self.invoice.as_ref().is_some_and(|x| x.id == i.id));
                if let Some(i) = keys::moved(invoices.len(), current, d) {
                    picked = Some(invoices[i].clone());
                    self.ky.scroll = true;
                }
            }
            if picked.is_some() {
                self.invoice = picked;
            }
        });
    }

    fn invoice_detail(&mut self, ui: &mut egui::Ui) {
        let Some(inv) = self.invoice.clone() else { return };
        let p = pal(ui);
        let cur = inv.currency.clone();
        let tone = theme::status_tone(&inv.status);
        if theme::panel_head(ui, |ui| drop(theme::icon_tile(ui, icon::RECEIPT, tone, 40.0)), &format!("Invoice #{}", text(&inv.number)), &money(inv.total, &cur)) {
            self.invoice = None;
            return;
        }
        let can_write = self.can("invoices:write");
        let editable = can_write && inv.status == "UNPAID";
        theme::panel_status(
            ui,
            |ui| {
                theme::status_pill(ui, &inv.status);
            },
            |ui| {
                if can_write && theme::tool(ui, icon::PENCIL_SIMPLE, "Edit").clicked() {
                    self.open_modal(ModalKind::EditInvoice { id: inv.id.clone(), number: text(&inv.number), due: day(&inv.due_date), notes: inv.notes.clone().unwrap_or_default() });
                }
            },
        );
        if can_write {
            self.invoice_tools(ui, &inv);
        }

        theme::panel_card(ui, "Overview", |_| {}, |ui| {
            let mut open_client = false;
            theme::kv_with(ui, "Client", |ui| {
                art::flagged(ui, inv.client.country.as_deref(), |ui| {
                    open_client = ui.add(egui::Link::new(RichText::new(&inv.client.name))).on_hover_text(&inv.client.email).clicked();
                });
            });
            if open_client {
                self.search = inv.client.email.clone();
                self.switch(Tab::Clients);
                self.load_clients();
            }
            theme::kv(ui, "Issued", day(&inv.issue_date));
            theme::kv(ui, "Due", day(&inv.due_date));
            theme::kv(ui, "Paid", day(&inv.paid_at));
        });

        let mut add_line = false;
        let mut remove = None;
        theme::panel_card(
            ui,
            "Items",
            |ui| {
                if editable {
                    add_line = theme::card_link(ui, "Add a line");
                }
            },
            |ui| {
                for it in &inv.items {
                    let label = if it.taxable || inv.tax == 0 { it.description.clone() } else { format!("{} (no tax)", it.description) };
                    theme::kv_with(ui, "", |ui| {
                        if editable && ui.add(egui::Button::new(RichText::new(icon::TRASH).color(p.muted)).frame(false)).on_hover_text("Remove this line").clicked() {
                            remove = Some(it.id.clone());
                        }
                        ui.label(money(it.amount, &cur));
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(label).truncate()));
                    });
                }
                theme::kv(ui, "Subtotal", money(inv.subtotal, &cur));
                if inv.tax != 0 {
                    theme::kv(ui, inv.tax_name.as_deref().unwrap_or("Tax"), money(inv.tax, &cur));
                }
                theme::kv(ui, "Total", theme::bold(money(inv.total, &cur)));
                if inv.balance_due > 0 {
                    theme::kv(ui, "Balance due", theme::bold(money(inv.balance_due, &cur)).color(p.warning));
                }
            },
        );
        if add_line {
            self.open_modal(ModalKind::AddLine { invoice_id: inv.id.clone(), number: text(&inv.number), description: String::new(), amount: String::new(), taxable: true });
        }
        if let Some(item) = remove {
            if let Some(it) = inv.items.iter().find(|i| i.id == item) {
                self.un.armed = Some(undo::Undo::Line { invoice_id: inv.id.clone(), description: it.description.clone(), amount: it.amount, taxable: it.taxable });
            }
            let (api, id) = (self.api.clone(), inv.id.clone());
            self.jobs.run(move || Msg::InvoiceSaved(api.delete(&format!("/invoices/{id}/items/{item}")), "Line removed from invoice"));
        }

        if let Some(notes) = inv.notes.as_ref().filter(|n| !n.is_empty()) {
            theme::panel_card(ui, "Notes", |_| {}, |ui| theme::card_text(ui, |ui| drop(ui.label(notes))));
        }
        if !inv.payments.is_empty() {
            theme::panel_card(ui, "Payments", |_| {}, |ui| {
                for pay in &inv.payments {
                    let what = pay.description.clone().unwrap_or_else(|| pay.gateway.clone());
                    let fee = if pay.fee > 0 { format!(" · fee {}", money(pay.fee, &cur)) } else { String::new() };
                    let sub = format!("{} · {}{}{fee}", day(&pay.created_at), pay.gateway, pay.reference.as_ref().map(|r| format!(" · {r}")).unwrap_or_default());
                    theme::list_row(ui, None, &format!("{}  ·  {what}", money(pay.amount, &cur)), &sub, None);
                }
            });
        }

        if can_write && inv.status == "UNPAID" && inv.payments.is_empty() {
            let mut cancel = false;
            theme::danger_zone(ui, |ui| {
                cancel = theme::danger_row(ui, "Cancel invoice", "Also cancels anything waiting on it", "Cancel invoice");
            });
            if cancel {
                self.confirm(
                    format!("Cancel invoice #{}?", text(&inv.number)),
                    "Anything waiting on it (an upgrade, add-on, IP or remote hands order) is cancelled too. This can only be undone in the panel.",
                    "Cancel invoice",
                    true,
                    Action::CancelInvoice(inv.id.clone()),
                );
            }
        }
        theme::panel_footer(ui, self.admin_url(&format!("invoices/{}", inv.id)));
    }

    // --- Tickets ------------------------------------------------------------------------

    fn tickets_ui(&mut self, ui: &mut egui::Ui) {
        if self.ticket.is_some() {
            self.ticket_ui(ui);
            return;
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Tickets", |ui| {
                if self.ticket_loading {
                    ui.spinner();
                }
            });
            let mut options = vec![(TicketFilter::NeedsReply, "Needs a reply")];
            options.extend(TICKET_STATUSES.iter().map(|(id, label)| (TicketFilter::Status(id), *label)));
            options.push((TicketFilter::All, "All"));
            if theme::segments(ui, &mut self.ticket_filter, &options) {
                self.tickets = None;
                self.load_tickets();
            }
            ui.add_space(10.0);
            let Some(mut tickets) = self.tickets.clone() else { return self.waiting_ui(ui) };
            theme::sort_rows(&mut tickets, self.ky.tickets, |t, col| match col {
                0 => Key::Num(t.number.as_i64().unwrap_or(0)),
                1 => Key::Text(t.subject.clone()),
                2 => Key::Text(t.department.name.clone()),
                3 => Key::Text(t.status.clone()),
                _ => Key::Text(t.last_reply_at.clone().unwrap_or_default()),
            });
            let step = keys::step(ui.ctx());
            let enter = keys::enter(ui.ctx());
            let scroll = self.ky.scroll;
            let cursor = self.ky.ticket_cursor.filter(|c| *c < tickets.len());
            if tickets.is_empty() {
                return theme::empty(ui, icon::CHAT_CIRCLE_TEXT, "Nothing waiting here.");
            }
            let cols = Columns(&[0.6, 3.0, 1.1, 1.2, 1.2]);
            let mut picked = None;
            let mut more = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::table(ui, &cols, &["Ticket", "Subject", "Department", "Status", "Last reply"], Some(&mut self.ky.tickets), |ui| {
                    let n = tickets.len();
                    for (i, t) in tickets.iter().enumerate() {
                        let sub = match &t.service {
                            Some(s) => format!("{} · {}", t.who(), s.name),
                            None => t.who(),
                        };
                        let cells = vec![
                            Cell::Muted(format!("#{}", text(&t.number))),
                            Cell::Two(t.subject.clone(), sub),
                            Cell::Muted(t.department.name.clone()),
                            Cell::Status(t.status.clone()),
                            Cell::Muted(when(&t.last_reply_at)),
                        ];
                        let row = theme::row(ui, &cols, cells, cursor == Some(i), i + 1 == n);
                        if cursor == Some(i) && scroll {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            picked = Some(t.id.clone());
                        }
                    }
                });
                if self.tickets_capped {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| theme::small(ui, "Showing the 100 newest of each. Pick Open or Customer reply to see more."));
                }
                if load_more(ui, &self.tickets_next, self.loading_more) {
                    more = true;
                }
            });
            if more {
                self.loading_more = true;
                self.load_tickets_from(self.tickets_next.clone());
            }
            self.ky.scroll = false;
            if let Some(d) = step {
                self.ky.ticket_cursor = keys::moved(tickets.len(), cursor, d);
                self.ky.scroll = true;
            }
            if enter && picked.is_none() {
                picked = cursor.map(|c| tickets[c].id.clone());
            }
            if let Some(id) = picked {
                self.open_ticket(id);
            }
        });
    }

    fn ticket_ui(&mut self, ui: &mut egui::Ui) {
        let can_reply = self.me.owner.is_some();
        let Some(t) = self.ticket.clone() else { return };
        let p = pal(ui);
        let can_write = self.can("tickets:write");
        self.presence(false);
        egui::Panel::right("ticket-side").exact_size(300.0).frame(Frame::new().fill(p.side).inner_margin(Margin::same(18))).show(ui, |ui| {
            let r = ui.max_rect();
            ui.painter().vline(r.left() - 18.0, r.y_range(), Stroke::new(1.0, p.line_soft));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    theme::small(ui, "Status");
                    if can_write {
                        let mut status = t.status.clone();
                        egui::ComboBox::from_id_salt("ticket-status").width(ui.available_width()).selected_text(api::status_label(&status)).show_ui(ui, |ui| {
                            for (id, label) in TICKET_STATUSES {
                                ui.selectable_value(&mut status, id.to_string(), label);
                            }
                        });
                        if status != t.status {
                            self.patch_ticket(t.id.clone(), json!({ "status": status }));
                        }
                    } else {
                        theme::status_pill(ui, &t.status);
                    }
                });
                if can_write {
                    self.ticket_controls(ui, &t);
                } else {
                    theme::field(ui, "Assigned to", t.assigned_to.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Nobody".into()));
                    theme::field(ui, "Department", t.department.name.clone());
                    theme::field(ui, "Priority", theme::status_label(&t.priority));
                }
                if let Some(s) = &t.service {
                    theme::field(ui, "Service", format!("{} {}", s.name, s.label.clone().unwrap_or_default()));
                }
                if t.client.is_none() {
                    theme::field(ui, "From", t.who());
                }
                ui.hyperlink_to(format!("{}  Open in the panel", icon::ARROW_SQUARE_OUT), &t.url);
                self.client_context(ui);
            });
        });

        Self::page(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new(format!("{}  Tickets", icon::ARROW_LEFT)).color(p.muted)).frame(false)).on_hover_text("Esc").clicked() {
                    self.leave_ticket();
                }
                if self.ticket_loading || self.saving_ticket {
                    ui.spinner();
                }
            });
            if self.ticket.is_none() {
                return;
            }
            ui.horizontal(|ui| {
                theme::title(ui, &format!("#{} · {}", text(&t.number), t.subject));
                if t.priority == "HIGH" {
                    theme::pill(ui, "High priority", Tone::Danger);
                }
            });
            ui.add_space(6.0);
            self.presence_banner(ui);

            let compose = if can_write { 230.0 + if self.x.files.is_empty() { 0.0 } else { 34.0 } } else { 0.0 };
            let notes = self.x.notes.clone().unwrap_or_default();
            let entries = Self::thread(&t, &notes);
            egui::ScrollArea::vertical().max_height(ui.available_height() - compose).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                let width = ui.available_width();
                for entry in entries {
                    match entry {
                        extras::Entry::Note(n) => Self::note_bubble(ui, &n, width),
                        extras::Entry::Reply(r) => {
                            let who = r.author.as_ref().map(|a| a.name.clone()).unwrap_or_else(|| t.who());
                            let layout = if r.staff { egui::Layout::right_to_left(egui::Align::Min) } else { egui::Layout::left_to_right(egui::Align::Min) };
                            ui.with_layout(layout, |ui| {
                                theme::avatar(ui, &who, 30.0, r.staff);
                                let (fill, stroke, head) = if r.staff {
                                    (p.brand.gamma_multiply(0.14), p.brand.gamma_multiply(0.4), p.brand_strong)
                                } else {
                                    (p.surface, p.line, p.muted)
                                };
                                Frame::new().fill(fill).stroke(Stroke::new(1.0, stroke)).corner_radius(10).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
                                    ui.set_max_width(width * 0.72);
                                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        let label = format!("{}{} · {}", who, if r.staff { " · staff" } else { "" }, when(&r.created_at));
                                        ui.label(RichText::new(label).size(12.0).color(head));
                                        ui.label(&r.message);
                                        if !r.attachments.is_empty() {
                                            self.attachment_links(ui, &r.attachments);
                                        }
                                    });
                                });
                            });
                        }
                    }
                    ui.add_space(4.0);
                }
            });

            if !can_write {
                return;
            }
            ui.add_space(8.0);
            self.composer(ui, &t.id, can_reply);
        });
    }

    // --- Orders -------------------------------------------------------------------------

    fn orders_ui(&mut self, ui: &mut egui::Ui) {
        let selected = self.order.as_ref().and_then(|id| self.orders.as_ref()?.iter().find(|o| &o.id == id).cloned());
        if let Some(o) = selected {
            Self::detail(ui, "order", |ui| self.order_detail(ui, &o));
        }
        Self::page(ui, |ui| {
            Self::header(ui, "Orders", |_| {});
            if theme::segments(ui, &mut self.order_filter, &[("held", "Held by fraud checks"), ("pending", "Pending"), ("all", "All")]) {
                self.orders = None;
                self.load_orders();
            }
            ui.add_space(10.0);
            let Some(mut orders) = self.orders.clone() else { return self.waiting_ui(ui) };
            theme::sort_rows(&mut orders, self.ky.orders, |o, col| match col {
                0 => Key::Num(o.number.as_i64().unwrap_or(0)),
                1 => Key::Text(o.client.name.clone()),
                2 => Key::Num(o.invoice.as_ref().map(|i| i.total).unwrap_or(0)),
                3 => Key::Text(if o.fraud_hold { "HELD".into() } else { o.status.clone() }),
                _ => Key::Text(o.created_at.clone().unwrap_or_default()),
            });
            let step = keys::step(ui.ctx());
            let scroll = self.ky.scroll;
            if orders.is_empty() {
                return theme::empty(ui, icon::SHOPPING_CART, "No orders here.");
            }
            let cols = Columns(&[0.7, 2.0, 1.1, 1.2, 1.3]);
            let mut picked = None;
            let mut more = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                theme::table(ui, &cols, &["Order", "Client", "Total", "Status", "Placed"], Some(&mut self.ky.orders), |ui| {
                    let n = orders.len();
                    for (i, o) in orders.iter().enumerate() {
                        let status = if o.fraud_hold { Cell::Pill("Held".into(), Tone::Warning) } else { Cell::Status(o.status.clone()) };
                        let cells = vec![
                            Cell::Text(format!("#{}", text(&o.number))),
                            Cell::Rich(Lead::Flag(o.client.country.clone()), o.client.name.clone(), o.services.iter().map(|s| s.product.name.clone()).collect::<Vec<_>>().join(", ")),
                            Cell::Text(o.invoice.as_ref().map(|i| money(i.total, &i.currency)).unwrap_or_default()),
                            status,
                            Cell::Muted(when(&o.created_at)),
                        ];
                        let selected = self.order.as_ref() == Some(&o.id);
                        let row = theme::row(ui, &cols, cells, selected, i + 1 == n);
                        if selected && scroll {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            picked = Some(o.id.clone());
                        }
                    }
                });
                if load_more(ui, &self.orders_next, self.loading_more) {
                    more = true;
                }
            });
            if more {
                self.loading_more = true;
                self.load_orders_from(self.orders_next.clone());
            }
            self.ky.scroll = false;
            if let Some(d) = step {
                let current = orders.iter().position(|o| self.order.as_ref() == Some(&o.id));
                if let Some(i) = keys::moved(orders.len(), current, d) {
                    picked = Some(orders[i].id.clone());
                    self.ky.scroll = true;
                }
            }
            if picked.is_some() {
                self.order = picked;
            }
        });
    }

    fn order_detail(&mut self, ui: &mut egui::Ui, o: &Order) {
        let tone = if o.fraud_hold { Tone::Warning } else { theme::status_tone(&o.status) };
        if theme::panel_head(ui, |ui| drop(theme::icon_tile(ui, icon::SHOPPING_CART, tone, 40.0)), &format!("Order #{}", text(&o.number)), &when(&o.created_at)) {
            self.order = None;
            return;
        }
        theme::panel_status(
            ui,
            |ui| {
                theme::status_pill(ui, &o.status);
                if o.fraud_hold {
                    theme::pill(ui, &format!("{}  Held", icon::SHIELD_WARNING), Tone::Warning);
                }
            },
            |_| {},
        );
        if o.fraud_hold {
            let mut body = o.fraud_hold_reason.clone().unwrap_or_else(|| "No reason given.".into());
            if let Some(fr) = &o.fraud_record {
                body.push_str(&format!("\nFraudRecord score {} from {} reports", text(&fr["score"]), text(&fr["reports"])));
            }
            theme::notice(ui, Tone::Warning, icon::WARNING, "Held for review", &body);
        }
        let pending = o.status == "PENDING" && self.can("orders:write");
        if pending {
            if self.order_busy {
                ui.spinner();
                ui.add_space(12.0);
            } else {
                let id = o.id.clone();
                theme::tools(ui, |ui| {
                    if o.fraud_hold && theme::primary(ui, format!("{}  Release hold", icon::CHECK)).clicked() {
                        self.confirm("Release this order?", "The client can pay, and setup continues as normal.", "Release", false, Action::Order { id: id.clone(), action: "release-hold", fraud: false });
                    }
                    if theme::tool(ui, icon::CHECK_CIRCLE, "Accept").clicked() {
                        self.confirm("Accept this order?", "Its services are set up now.", "Accept", false, Action::Order { id: id.clone(), action: "accept", fraud: false });
                    }
                });
            }
        }
        theme::panel_card(ui, "Overview", |_| {}, |ui| {
            let mut open_client = false;
            theme::kv_with(ui, "Client", |ui| {
                art::flagged(ui, o.client.country.as_deref(), |ui| {
                    open_client = ui.add(egui::Link::new(RichText::new(&o.client.name))).on_hover_text(&o.client.email).clicked();
                });
            });
            if open_client {
                self.search = o.client.email.clone();
                self.switch(Tab::Clients);
                self.load_clients();
            }
            theme::kv(ui, "Placed", when(&o.created_at));
        });
        if let Some(i) = &o.invoice {
            theme::panel_card(ui, "Invoice", |_| {}, |ui| {
                theme::list_row(ui, None, &format!("#{}  ·  {}", text(&i.number), money(i.total, &i.currency)), "", Some(&i.status));
            });
        }
        theme::panel_card(ui, "Services", |_| {}, |ui| {
            if o.services.is_empty() {
                theme::card_empty(ui, "None");
            }
            for s in &o.services {
                theme::kv(ui, &s.product.name, s.label.clone().unwrap_or_default());
            }
        });
        if pending && !self.order_busy {
            let (mut cancel, mut fraud) = (false, false);
            theme::danger_zone(ui, |ui| {
                cancel = theme::danger_row(ui, "Cancel", "Cancels its unpaid invoice too", "Cancel order");
                fraud = theme::danger_row(ui, "Cancel as fraud", "Marks it as fraud and cancels its invoice", "Cancel as fraud");
            });
            let id = o.id.clone();
            if cancel {
                self.confirm("Cancel this order?", "Its unpaid invoice is cancelled too.", "Cancel order", true, Action::Order { id: id.clone(), action: "cancel", fraud: false });
            }
            if fraud {
                self.confirm("Cancel this order as fraud?", "The order is marked as fraud and its unpaid invoice is cancelled.", "Cancel as fraud", true, Action::Order { id, action: "cancel", fraud: true });
            }
        }
        theme::panel_footer(ui, self.admin_url(&format!("orders/{}", o.id)));
    }

    // --- Forms and confirmations ----------------------------------------------------------

    fn modal_ui(&mut self, ui: &mut egui::Ui) {
        let Some(mut modal) = self.modal.take() else { return };
        let p = pal(ui);
        let mut close = false;
        let mut submit: Option<ModalKind> = None;
        let mut search: Option<(u64, String)> = None;
        let resp = egui::Modal::new(egui::Id::unique("modal"))
            .frame(Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::same(22)))
            .show(ui.ctx(), |ui| {
                ui.set_width(440.0);
                match &mut modal.kind {
                    ModalKind::Confirm { title, body, .. } => {
                        ui.label(theme::bold(title.as_str()).size(17.0));
                        ui.label(RichText::new(body.as_str()).color(p.muted));
                    }
                    ModalKind::Suspend { name, reason, .. } => {
                        ui.label(theme::bold(format!("Suspend {name}?")).size(17.0));
                        ui.label(RichText::new("It's turned off at its server until it's unsuspended.").color(p.muted));
                        theme::small(ui, "Reason shown to the client (optional)");
                        ui.add(egui::TextEdit::singleline(reason).desired_width(f32::INFINITY).char_limit(300));
                    }
                    ModalKind::Payment { invoice, amount, method, reference, fee } => {
                        ui.label(theme::bold(format!("Record a payment on #{}", text(&invoice.number))).size(17.0));
                        ui.label(RichText::new(format!("Balance due: {}. Paying it in full marks the invoice paid and runs whatever that triggers, such as setup.", money(invoice.balance_due, &invoice.currency))).color(p.muted));
                        egui::Grid::new("payment-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Amount");
                            ui.add(egui::TextEdit::singleline(amount).desired_width(160.0));
                            ui.end_row();
                            theme::small(ui, "Method");
                            ui.add(egui::TextEdit::singleline(method).desired_width(240.0).char_limit(60));
                            ui.end_row();
                            theme::small(ui, "Reference");
                            ui.add(egui::TextEdit::singleline(reference).hint_text("Optional, one payment per reference").desired_width(240.0).char_limit(100));
                            ui.end_row();
                            theme::small(ui, "Fee");
                            ui.add(egui::TextEdit::singleline(fee).hint_text("0.00").desired_width(160.0));
                            ui.end_row();
                        });
                    }
                    ModalKind::EditClient { first, last, company, phone, status, was_status, .. } => {
                        ui.label(theme::bold("Edit client").size(17.0));
                        egui::Grid::new("client-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "First name");
                            ui.add(egui::TextEdit::singleline(first).desired_width(260.0).char_limit(100));
                            ui.end_row();
                            theme::small(ui, "Last name");
                            ui.add(egui::TextEdit::singleline(last).desired_width(260.0).char_limit(100));
                            ui.end_row();
                            theme::small(ui, "Company");
                            ui.add(egui::TextEdit::singleline(company).hint_text("Optional").desired_width(260.0).char_limit(100));
                            ui.end_row();
                            theme::small(ui, "Phone");
                            ui.add(egui::TextEdit::singleline(phone).hint_text("Optional").desired_width(260.0).char_limit(40));
                            ui.end_row();
                            theme::small(ui, "Status");
                            if was_status == "CLOSED" {
                                theme::muted(ui, "Closed (reopen it in the panel)");
                            } else {
                                egui::ComboBox::from_id_salt("client-status").selected_text(theme::status_label(status)).show_ui(ui, |ui| {
                                    ui.selectable_value(status, "ACTIVE".to_string(), "Active");
                                    ui.selectable_value(status, "INACTIVE".to_string(), "Inactive");
                                });
                            }
                            ui.end_row();
                        });
                        theme::small(ui, "Email and address are changed in the panel.");
                    }
                    ModalKind::EditService { service, label, status, cycle, price, due } => {
                        ui.label(theme::bold(format!("Edit {}", service.product.name)).size(17.0));
                        ui.label(RichText::new(format!("Billing details for {}. Nothing changes on the server.", service.client.name)).color(p.muted));
                        egui::Grid::new("service-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Label");
                            ui.add(egui::TextEdit::singleline(label).hint_text("e.g. its hostname").desired_width(260.0).char_limit(253));
                            ui.end_row();
                            theme::small(ui, "Status");
                            egui::ComboBox::from_id_salt("service-status").selected_text(label_of(&SERVICE_STATUSES, status)).show_ui(ui, |ui| {
                                for (id, l) in SERVICE_STATUSES {
                                    ui.selectable_value(status, id.to_string(), l);
                                }
                            });
                            ui.end_row();
                            theme::small(ui, "Billing cycle");
                            egui::ComboBox::from_id_salt("service-cycle").selected_text(label_of(&CYCLES, cycle)).show_ui(ui, |ui| {
                                for (id, l) in CYCLES {
                                    ui.selectable_value(cycle, id.to_string(), l);
                                }
                            });
                            ui.end_row();
                            theme::small(ui, "Price each cycle");
                            ui.add(egui::TextEdit::singleline(price).desired_width(140.0));
                            ui.end_row();
                            theme::small(ui, "Next due");
                            ui.add(egui::TextEdit::singleline(due).hint_text("YYYY-MM-DD, or empty for none").desired_width(260.0));
                            ui.end_row();
                        });
                        if *status != service.status {
                            ui.label(RichText::new(format!("{}  Changing the status here doesn't suspend, unsuspend or remove anything on the server. Use the Suspend and Unsuspend buttons for that.", icon::WARNING)).size(12.0).color(p.warning));
                        }
                        if *cycle != service.billing_cycle {
                            theme::small(ui, "Options, add-ons and extra IPs priced per cycle are re-priced for the new cycle.");
                        }
                    }
                    ModalKind::EditInvoice { number, due, notes, .. } => {
                        ui.label(theme::bold(format!("Edit invoice #{number}")).size(17.0));
                        egui::Grid::new("invoice-edit").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Due date");
                            ui.add(egui::TextEdit::singleline(due).hint_text("YYYY-MM-DD").desired_width(160.0));
                            ui.end_row();
                            theme::small(ui, "Notes");
                            ui.add(egui::TextEdit::multiline(notes).hint_text("Printed on the invoice").desired_rows(3).desired_width(300.0).char_limit(2000));
                            ui.end_row();
                        });
                    }
                    ModalKind::AddLine { number, description, amount, taxable, .. } => {
                        ui.label(theme::bold(format!("Add a line to invoice #{number}")).size(17.0));
                        ui.label(RichText::new("The invoice's tax and total are worked out again.").color(p.muted));
                        egui::Grid::new("line-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Description");
                            ui.add(egui::TextEdit::singleline(description).desired_width(280.0).char_limit(250));
                            ui.end_row();
                            theme::small(ui, "Amount");
                            ui.add(egui::TextEdit::singleline(amount).hint_text("9.99, or -5.00 for a discount").desired_width(200.0));
                            ui.end_row();
                        });
                        ui.checkbox(taxable, "Taxable");
                    }
                    ModalKind::NewInvoice(form) => {
                        ui.label(theme::bold("New invoice").size(17.0));
                        match form.client.clone() {
                            Some(c) => {
                                ui.horizontal(|ui| {
                                    theme::avatar(ui, &c.name, 26.0, false);
                                    ui.label(format!("{} ({})", c.name, c.email));
                                    if ui.link("Change").clicked() {
                                        form.client = None;
                                    }
                                });
                            }
                            None => {
                                theme::small(ui, "Client");
                                ui.horizontal(|ui| {
                                    let f = ui.add(egui::TextEdit::singleline(&mut form.search).hint_text("Name, email or company").desired_width(300.0));
                                    if theme::button(ui, "Find").clicked() || (f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                        form.search_gen += 1;
                                        form.results = None;
                                        search = Some((form.search_gen, form.search.trim().to_string()));
                                    }
                                });
                                if let Some(results) = &form.results {
                                    if results.is_empty() {
                                        theme::small(ui, "No clients match.");
                                    }
                                    for c in results.iter().take(6) {
                                        if ui.selectable_label(false, format!("{}  {}", c.name(), c.email)).clicked() {
                                            form.client = Some(ClientRef { id: c.id.clone(), email: c.email.clone(), name: c.name(), country: c.country.clone() });
                                        }
                                    }
                                }
                            }
                        }
                        ui.add_space(4.0);
                        theme::small(ui, "Lines");
                        let mut remove = None;
                        let count = form.lines.len();
                        for (i, line) in form.lines.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut line.description).hint_text("Description").desired_width(210.0).char_limit(300));
                                ui.add(egui::TextEdit::singleline(&mut line.amount).hint_text("0.00").desired_width(80.0));
                                ui.checkbox(&mut line.taxable, "Tax");
                                if count > 1 && ui.add(egui::Button::new(RichText::new(icon::TRASH).color(p.muted)).frame(false)).clicked() {
                                    remove = Some(i);
                                }
                            });
                        }
                        if let Some(i) = remove {
                            form.lines.remove(i);
                        }
                        if form.lines.len() < 50 && ui.link(format!("{}  Add a line", icon::PLUS)).clicked() {
                            form.lines.push(Line { description: String::new(), amount: String::new(), taxable: true });
                        }
                        let total: i64 = form.lines.iter().filter_map(|l| api::parse_cents(&l.amount)).sum();
                        theme::small(ui, format!("Before tax: {}", money(total, "USD").trim_start_matches('$')));
                        egui::Grid::new("invoice-form").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                            theme::small(ui, "Due date");
                            ui.add(egui::TextEdit::singleline(&mut form.due).hint_text("YYYY-MM-DD, or leave for the usual terms").desired_width(260.0));
                            ui.end_row();
                            theme::small(ui, "Notes");
                            ui.add(egui::TextEdit::singleline(&mut form.notes).hint_text("Printed on the invoice").desired_width(260.0).char_limit(2000));
                            ui.end_row();
                        });
                        ui.checkbox(&mut form.send_email, "Email the invoice to the client");
                    }
                    ModalKind::BulkDue { op, ids, date } => {
                        let what = if *op == bulk::Op::InvoiceDue { "due date" } else { "next due date" };
                        ui.label(theme::bold(format!("New {what} for {} {}", ids.len(), if *op == bulk::Op::InvoiceDue { "invoices" } else { "services" })).size(17.0));
                        theme::small(ui, "Date");
                        ui.add(egui::TextEdit::singleline(date).hint_text("YYYY-MM-DD").desired_width(160.0));
                    }
                    other => {
                        // The newer forms live with their features (jobs.rs, tools.rs).
                        if !self.job_form(ui, other) {
                            self.tool_form(ui, other);
                        }
                    }
                }

                if let Some(e) = &modal.error {
                    ui.label(RichText::new(format!("{}  {e}", icon::WARNING)).color(p.danger));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if modal.busy {
                            ui.spinner();
                            return;
                        }
                        let (label, red) = match &modal.kind {
                            ModalKind::Confirm { confirm, danger, .. } => (*confirm, *danger),
                            ModalKind::Suspend { .. } => ("Suspend", true),
                            ModalKind::Payment { .. } => ("Record payment", false),
                            ModalKind::NewInvoice(_) => ("Create invoice", false),
                            ModalKind::AddLine { .. } => ("Add line", false),
                            ModalKind::EditClient { .. } | ModalKind::EditService { .. } | ModalKind::EditInvoice { .. } => ("Save changes", false),
                            ModalKind::BulkDue { .. } => ("Change dates", false),
                            ModalKind::JobAction { label, to, .. } => (*label, matches!(*to, "cancel" | "fail")),
                            ModalKind::JobSchedule { .. } => ("Schedule", false),
                            ModalKind::JobAssign { .. } => ("Assign", false),
                            ModalKind::JobTime { .. } => ("Log time", false),
                            ModalKind::JobUpdate { .. } => ("Post update", false),
                            other => Self::tool_button(other).unwrap_or(("Save", false)),
                        };
                        let go = if red { theme::danger(ui, label) } else { theme::primary(ui, label) };
                        if go.clicked() {
                            submit = Some(modal.kind.clone());
                        }
                        if theme::button(ui, "Go back").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if resp.should_close() && !modal.busy {
            close = true;
        }
        if let Some((g, q)) = search {
            let api = self.api.clone();
            self.jobs.run(move || Msg::PickClients(g, api.get("/clients", &[("search", &q), ("limit", "6")])));
        }
        if close {
            return;
        }
        if let Some(kind) = submit {
            modal.error = None;
            match self.submit(kind) {
                Ok(true) => {
                    modal.busy = true;
                }
                Ok(false) => return,
                Err(e) => modal.error = Some(e),
            }
        }
        self.modal = Some(modal);
    }

    /// Starts what a form or confirmation asks for. Ok(true): wait for the answer with the
    /// form open; Ok(false): close it now.
    fn submit(&mut self, kind: ModalKind) -> Result<bool, String> {
        let api = self.api.clone();
        match kind {
            ModalKind::Confirm { action, .. } => {
                self.run(action);
                Ok(false)
            }
            ModalKind::Suspend { id, reason, .. } => {
                self.service_busy = true;
                let body = if reason.trim().is_empty() { json!({}) } else { json!({ "reason": reason.trim() }) };
                self.jobs.run(move || Msg::ServiceSaved(api.post(&format!("/services/{id}/suspend"), body), None));
                Ok(false)
            }
            ModalKind::Payment { invoice, amount, method, reference, fee } => {
                let amount = api::parse_cents(&amount).filter(|a| *a > 0).ok_or("Enter the amount paid, like 42.50.")?;
                if amount > invoice.balance_due {
                    return Err(format!("That's more than the balance due ({}).", money(invoice.balance_due, &invoice.currency)));
                }
                let fee = if fee.trim().is_empty() { 0 } else { api::parse_cents(&fee).filter(|f| *f >= 0).ok_or("Enter the fee like 1.25, or leave it empty.")? };
                if method.trim().is_empty() {
                    return Err("Say how it was paid, like Bank transfer.".into());
                }
                let mut body = json!({ "amount": amount, "method": method.trim(), "fee": fee });
                if !reference.trim().is_empty() {
                    body["reference"] = json!(reference.trim());
                }
                let id = invoice.id.clone();
                self.jobs.run(move || Msg::Paid(api.post(&format!("/invoices/{id}/payments"), body)));
                Ok(true)
            }
            ModalKind::EditClient { id, first, last, company, phone, status, was_status } => {
                if first.trim().is_empty() || last.trim().is_empty() {
                    return Err("Enter a first and last name.".into());
                }
                let mut body = json!({
                    "firstName": first.trim(),
                    "lastName": last.trim(),
                    "companyName": if company.trim().is_empty() { serde_json::Value::Null } else { json!(company.trim()) },
                    "phone": if phone.trim().is_empty() { serde_json::Value::Null } else { json!(phone.trim()) },
                });
                if status != was_status {
                    body["status"] = json!(status);
                }
                self.jobs.run(move || Msg::ClientSaved(api.patch(&format!("/clients/{id}"), body)));
                Ok(true)
            }
            ModalKind::EditService { service, label, status, cycle, price, due } => {
                let mut body = serde_json::Map::new();
                if label.trim() != service.label.clone().unwrap_or_default() {
                    body.insert("label".into(), if label.trim().is_empty() { serde_json::Value::Null } else { json!(label.trim()) });
                }
                if status != service.status {
                    body.insert("status".into(), json!(status));
                }
                if cycle != service.billing_cycle {
                    body.insert("billingCycle".into(), json!(cycle));
                }
                let price = api::parse_cents(&price).filter(|c| *c >= 0).ok_or("Enter the price like 15.00.")?;
                if price != service.recurring_amount {
                    body.insert("recurringAmount".into(), json!(price));
                }
                let due = due.trim();
                if !due.is_empty() && !is_date(due) {
                    return Err("Write the next due date as YYYY-MM-DD, or leave it empty for none.".into());
                }
                if due != day(&service.next_due_date) {
                    body.insert("nextDueDate".into(), if due.is_empty() { serde_json::Value::Null } else { json!(due) });
                }
                if body.is_empty() {
                    return Ok(false);
                }
                self.service_busy = true;
                let id = service.id.clone();
                self.jobs.run(move || Msg::ServiceSaved(api.patch(&format!("/services/{id}"), serde_json::Value::Object(body)), Some("saved")));
                Ok(true)
            }
            ModalKind::EditInvoice { id, due, notes, .. } => {
                if !is_date(due.trim()) {
                    return Err("Write the due date as YYYY-MM-DD.".into());
                }
                let body = json!({ "dueDate": due.trim(), "notes": if notes.trim().is_empty() { serde_json::Value::Null } else { json!(notes.trim()) } });
                self.jobs.run(move || Msg::InvoiceSaved(api.patch(&format!("/invoices/{id}"), body), "Invoice saved"));
                Ok(true)
            }
            ModalKind::AddLine { invoice_id, description, amount, taxable, .. } => {
                if description.trim().is_empty() {
                    return Err("Enter a description.".into());
                }
                let amount = api::parse_cents(&amount).filter(|a| *a != 0).ok_or("Enter an amount like 9.99, or -5.00 for a discount.")?;
                let body = json!({ "description": description.trim(), "amount": amount, "taxable": taxable });
                self.jobs.run(move || Msg::InvoiceSaved(api.post(&format!("/invoices/{invoice_id}/items"), body), "Line added to invoice"));
                Ok(true)
            }
            ModalKind::NewInvoice(form) => {
                let client = form.client.ok_or("Choose the client first.")?;
                let mut items = Vec::new();
                for (n, l) in form.lines.iter().enumerate() {
                    if l.description.trim().is_empty() && l.amount.trim().is_empty() {
                        continue;
                    }
                    if l.description.trim().is_empty() {
                        return Err(format!("Line {} needs a description.", n + 1));
                    }
                    let amount = api::parse_cents(&l.amount).ok_or(format!("Line {} needs an amount, like 42.50.", n + 1))?;
                    items.push(json!({ "description": l.description.trim(), "amount": amount, "taxable": l.taxable }));
                }
                if items.is_empty() {
                    return Err("Add at least one line.".into());
                }
                let mut body = json!({ "clientId": client.id, "items": items, "sendEmail": form.send_email });
                let due = form.due.trim();
                if !due.is_empty() {
                    if !is_date(due) {
                        return Err("Write the due date as YYYY-MM-DD, or leave it empty.".into());
                    }
                    body["dueDate"] = json!(due);
                }
                if !form.notes.trim().is_empty() {
                    body["notes"] = json!(form.notes.trim());
                }
                self.jobs.run(move || Msg::InvoiceSaved(api.post("/invoices", body), "Invoice created"));
                Ok(true)
            }
            ModalKind::BulkDue { op, ids, date } => {
                if !is_date(date.trim()) {
                    return Err("Write the date as YYYY-MM-DD.".into());
                }
                self.run_bulk(op, ids, date.trim().to_string());
                Ok(false)
            }
            other => self.job_submit(&other).or_else(|| self.tool_submit(&other)).unwrap_or(Ok(false)),
        }
    }
}

// --- Small pieces --------------------------------------------------------------------------

fn nav_item(ui: &mut egui::Ui, glyph: &str, label: &str, on: bool, badge: Option<(String, Tone)>) -> egui::Response {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if on {
        ui.painter().rect_filled(rect, 8, p.brand.gamma_multiply(0.16));
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 8, p.raised);
    }
    let fg = if on { p.brand_strong } else if resp.hovered() { p.ink } else { p.muted };
    let y = rect.center().y;
    ui.painter().text(egui::pos2(rect.left() + 12.0, y), egui::Align2::LEFT_CENTER, glyph, egui::FontId::proportional(17.0), fg);
    let font = if on { egui::FontId::new(14.0, egui::FontFamily::Name(theme::BOLD.into())) } else { egui::FontId::proportional(14.0) };
    ui.painter().text(egui::pos2(rect.left() + 38.0, y), egui::Align2::LEFT_CENTER, label, font, fg);
    if let Some((n, tone)) = badge {
        let font = egui::FontId::new(11.0, egui::FontFamily::Name(theme::BOLD.into()));
        let galley = ui.painter().layout_no_wrap(n, font, Color32::WHITE);
        let w = (galley.size().x + 12.0).max(22.0);
        let pill = egui::Rect::from_center_size(egui::pos2(rect.right() - 8.0 - w / 2.0, y), vec2(w, 18.0));
        let (fill, text_color) = match tone {
            Tone::Brand => (theme::BRAND, Color32::WHITE),
            _ => (tone.color(p).gamma_multiply(0.2), tone.color(p)),
        };
        ui.painter().rect_filled(pill, 9, fill);
        let galley = ui.painter().layout_no_wrap(galley.text().to_string(), egui::FontId::new(11.0, egui::FontFamily::Name(theme::BOLD.into())), text_color);
        ui.painter().galley(pill.center() - galley.size() / 2.0, galley, text_color);
    }
    resp
}

fn cycle(c: &str) -> &str {
    match c {
        "MONTHLY" => "mo",
        "QUARTERLY" => "qtr",
        "SEMIANNUALLY" | "SEMI_ANNUALLY" => "6 mo",
        "ANNUALLY" => "yr",
        "BIENNIALLY" => "2 yr",
        "TRIENNIALLY" => "3 yr",
        "ONE_TIME" | "ONETIME" => "once",
        other => other,
    }
}

/// A list's query: its filters, 100 a page, and the cursor for "Load more".
fn page_query<'a>(extra: &[(&'a str, &'a str)], cursor: &'a Option<String>) -> Vec<(&'a str, &'a str)> {
    let mut q = extra.to_vec();
    q.push(("limit", "100"));
    if let Some(c) = cursor {
        q.push(("cursor", c));
    }
    q
}

/// The end of a list: a button for the next page, or a note that there's no more.
fn load_more(ui: &mut egui::Ui, next: &Option<String>, loading: bool) -> bool {
    let mut clicked = false;
    ui.add_space(10.0);
    ui.vertical_centered(|ui| {
        if loading {
            ui.spinner();
        } else if next.is_some() {
            clicked = theme::button(ui, "Load more").clicked();
        }
    });
    ui.add_space(6.0);
    clicked
}

/// A page into a list: the first replaces it, the next ones add to it.
fn merge<T>(list: &mut Option<Vec<T>>, page: Vec<T>, more: bool) {
    match list {
        Some(existing) if more => existing.extend(page),
        _ => *list = Some(page),
    }
}
