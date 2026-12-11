//! The billing panel's staff API (/api/v1), as the panel's lib/api/routes.ts and
//! lib/api/serialize.ts define it. Every call is blocking: the UI runs them on a worker
//! thread (see app.rs), never on the UI thread.

use std::fmt;
use std::time::Duration;

use reqwest::blocking::{Client as Http, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub const KEY_PREFIX: &str = "bp_live_";

/// What went wrong, in words for the user, and the HTTP status (0 when the panel wasn't
/// reached at all).
#[derive(Debug, Clone)]
pub struct ApiError(pub String, pub u16);

impl ApiError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into(), 0)
    }

    /// The key no longer works (expired, revoked, or its creator lost access).
    pub fn signed_out(&self) -> bool {
        self.1 == 401
    }

    pub fn unreachable(&self) -> bool {
        self.1 == 0
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub type Result<T> = std::result::Result<T, ApiError>;

#[derive(Clone)]
pub struct Api {
    base: String,
    key: String,
    http: Http,
}

/// The panel address as typed, trimmed of a trailing slash. Plain http is refused except
/// for a panel on this computer, so the key never crosses a network unencrypted.
pub fn normalize_base(input: &str) -> Result<String> {
    let base = input.trim().trim_end_matches('/').to_string();
    let url = reqwest::Url::parse(&base).map_err(|_| ApiError::new("Enter the panel's full address, starting with https://"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "https" => Ok(base),
        "http" if local => Ok(base),
        _ => Err(ApiError::new("The panel's address must start with https://")),
    }
}

fn http(timeout: u64) -> Result<Http> {
    Http::builder()
        .user_agent(concat!("billing-admin/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(timeout))
        .build()
        .map_err(|e| ApiError::new(e.to_string()))
}

/// Sends a request and reads the answer as JSON, turning the panel's
/// { error: { code, message } } into an ApiError.
fn answer<T: DeserializeOwned>(req: RequestBuilder) -> Result<T> {
    let res = req.send().map_err(|e| ApiError::new(if e.is_timeout() { "The panel took too long to answer. Try again.".into() } else { format!("Couldn't reach the panel: {e}") }))?;
    let status = res.status();
    let text = res.text().map_err(|e| ApiError::new(format!("Couldn't read the panel's answer: {e}")))?;
    if !status.is_success() {
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
            .unwrap_or_else(|| format!("The panel answered {status}."));
        return Err(ApiError(message, status.as_u16()));
    }
    serde_json::from_str(&text).map_err(|e| ApiError(format!("The panel's answer wasn't what this app expects ({e}). The app may need an update."), status.as_u16()))
}

impl Api {
    pub fn new(base: &str, key: &str) -> Result<Self> {
        let key = key.trim();
        if !key.starts_with(KEY_PREFIX) {
            return Err(ApiError::new(format!("An API key starts with {KEY_PREFIX}")));
        }
        Ok(Self { base: normalize_base(base)?, key: key.to_string(), http: http(20)? })
    }

    /// The panel's host name, for messages ("billing.example.com").
    pub fn host(&self) -> String {
        let b = self.base();
        b.split("://").nth(1).unwrap_or(b).split('/').next().unwrap_or(b).to_string()
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v1{}", self.base, path)
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        answer(self.http.get(self.url(path)).query(query).bearer_auth(&self.key))
    }

    pub fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        answer(self.http.post(self.url(path)).json(&body).bearer_auth(&self.key))
    }

    pub fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        answer(self.http.delete(self.url(path)).bearer_auth(&self.key))
    }

    pub fn patch<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        answer(self.http.patch(self.url(path)).json(&body).bearer_auth(&self.key))
    }

    /// A file, such as an app update (up to a few minutes on a slow line).
    pub fn download(&self, path: &str) -> Result<Vec<u8>> {
        let res = http(300)?.get(self.url(path)).bearer_auth(&self.key).send().map_err(|e| ApiError::new(format!("Couldn't download it: {e}")))?;
        let status = res.status();
        if !status.is_success() {
            return Err(ApiError(format!("The panel answered {status} for the download."), status.as_u16()));
        }
        res.bytes().map(|b| b.to_vec()).map_err(|e| ApiError::new(format!("The download was cut off: {e}")))
    }
}

// --- Browser sign-in (billing-panel/lib/app-sign-in.ts) -------------------------------------
// These go to /api/app-sign-in without a key: the key is what they end with.

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SignInStart {
    pub device_code: String,
    pub user_code: String,
    pub verify_url: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignInPoll {
    Pending,
    SlowDown,
    Approved { key: String },
    Denied,
    Expired,
}

pub fn start_sign_in(base: &str, device_name: &str) -> Result<SignInStart> {
    let base = normalize_base(base)?;
    let res = answer::<SignInStart>(http(20)?.post(format!("{base}/api/app-sign-in")).json(&serde_json::json!({ "deviceName": device_name })));
    // A panel from before browser sign-in has no such page.
    res.map_err(|e| if e.1 == 404 { ApiError("This panel doesn't support signing in from the browser yet. Use an API key instead.".into(), 404) } else { e })
}

pub fn poll_sign_in(base: &str, device_code: &str) -> Result<SignInPoll> {
    let base = normalize_base(base)?;
    match answer::<SignInPoll>(http(20)?.post(format!("{base}/api/app-sign-in/poll")).json(&serde_json::json!({ "deviceCode": device_code }))) {
        Err(e) if e.1 == 429 => Ok(SignInPoll::SlowDown),
        other => other,
    }
}

// --- Updates (billing-panel/lib/desktop-app.ts) ---------------------------------------------

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Latest {
    pub latest: Option<Release>,
}

/// "1.10.0" is newer than "1.9.2".
pub fn newer_version(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| v.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parse(candidate) > parse(current)
}

// --- Objects ---------------------------------------------------------------------------
// Only the fields the app shows. Numbers and money may arrive as numbers or strings
// (Prisma decimals), so those stay as Value and go through `text()`.

/// A JSON scalar as display text: strings without quotes, null as empty.
pub fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Cents as money: 4200, "USD" → "$42.00". The panel keeps every amount in cents.
pub fn money(cents: i64, currency: &str) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let (whole, part) = (cents.unsigned_abs() / 100, cents.unsigned_abs() % 100);
    let mut digits = whole.to_string();
    let mut i = digits.len() as isize - 3;
    while i > 0 {
        digits.insert(i as usize, ',');
        i -= 3;
    }
    match currency {
        "USD" => format!("{sign}${digits}.{part:02}"),
        "GBP" => format!("{sign}£{digits}.{part:02}"),
        "EUR" => format!("{sign}€{digits}.{part:02}"),
        other => format!("{sign}{digits}.{part:02} {other}"),
    }
}

/// "42.5" → 4250. None for anything that isn't an amount with at most 2 decimals.
pub fn parse_cents(input: &str) -> Option<i64> {
    let t = input.trim().trim_start_matches(['$', '£', '€']).replace(',', "");
    let (neg, t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest.to_string()),
        None => (false, t),
    };
    let (whole, part) = t.split_once('.').unwrap_or((&t, ""));
    if whole.is_empty() && part.is_empty() || part.len() > 2 || !whole.chars().chain(part.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let cents = whole.parse::<i64>().unwrap_or(0).checked_mul(100)? + format!("{part:0<2}").parse::<i64>().ok()?;
    Some(if neg { -cents } else { cents })
}

/// An ISO date cut to "YYYY-MM-DD".
pub fn day(iso: &Option<String>) -> String {
    iso.as_deref().and_then(|s| s.get(..10)).unwrap_or("").to_string()
}

/// An ISO timestamp cut to "YYYY-MM-DD HH:MM" (UTC).
pub fn when(iso: &Option<String>) -> String {
    iso.as_deref().map(|s| s.get(..16).unwrap_or(s).replace('T', " ")).unwrap_or_default()
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub name: String,
    /// The staff member the key belongs to; posts are made as them. (None from panels
    /// before 2026-12.)
    pub owner: Option<Owner>,
    pub scopes: Vec<String>,
    pub expires_at: Option<String>,
}

impl Me {
    pub fn can(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub data: Vec<T>,
    /// Pass as ?cursor= for the next page; None on the last.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Named {
    #[serde(default)]
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ClientRef {
    pub id: String,
    pub email: String,
    pub name: String,
    /// Two-letter country code, from panels that send it.
    #[serde(default)]
    pub country: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Discord {
    pub username: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub id: String,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub company_name: Option<String>,
    pub phone: Option<String>,
    pub country: Option<String>,
    pub status: String,
    #[serde(default)]
    pub credit_balance: i64,
    #[serde(default)]
    pub currency: String,
    pub discord: Option<Discord>,
    #[serde(default)]
    pub address: Option<Address>,
    /// Staff's note about the client (pinned on their admin page).
    #[serde(default)]
    pub pinned_note: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Address {
    #[serde(default)]
    pub address1: String,
    #[serde(default)]
    pub address2: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postcode: String,
}

impl Address {
    pub fn is_empty(&self) -> bool {
        self.address1.is_empty() && self.city.is_empty() && self.postcode.is_empty()
    }

    pub fn one_line(&self) -> String {
        [&self.address1, &self.address2, &self.city, &self.state, &self.postcode].into_iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(", ")
    }
}

impl Client {
    pub fn name(&self) -> String {
        format!("{} {}", self.first_name, self.last_name)
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct DataCenter {
    pub name: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Suspension {
    pub reason: Option<String>,
    pub message: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ServiceOption {
    pub name: String,
    #[serde(default)]
    pub value: Value,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub id: String,
    pub client: ClientRef,
    pub product: Named,
    pub module: Option<String>,
    pub status: String,
    pub label: Option<String>,
    pub billing_cycle: String,
    pub recurring_amount: i64,
    #[serde(default)]
    pub currency: String,
    pub registration_date: Option<String>,
    pub next_due_date: Option<String>,
    pub ip: Option<String>,
    #[serde(default)]
    pub additional_ips: Vec<String>,
    pub power_state: Option<String>,
    pub os_name: Option<String>,
    pub data_center: Option<DataCenter>,
    pub suspension: Option<Suspension>,
    #[serde(default)]
    pub options: Vec<ServiceOption>,
}

impl Service {
    pub fn title(&self) -> String {
        match &self.label {
            Some(l) if !l.is_empty() => format!("{} · {}", self.product.name, l),
            _ => self.product.name.clone(),
        }
    }

    /// The power actions the service's server module offers (billing-panel/lib/services.ts).
    pub fn power_actions(&self) -> &'static [(&'static str, &'static str)] {
        match self.module.as_deref() {
            Some("VIRTFUSION") | Some("PTERODACTYL") => &[("start", "Start"), ("restart", "Restart"), ("stop", "Stop"), ("poweroff", "Force off")],
            Some("TENANTOS") => &[("start", "Start"), ("restart", "Restart"), ("poweroff", "Force off")],
            _ => &[],
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct InvoiceItem {
    pub id: String,
    pub description: String,
    pub amount: i64,
    #[serde(default)]
    pub taxable: bool,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Payment {
    pub gateway: String,
    pub reference: Option<String>,
    pub amount: i64,
    #[serde(default)]
    pub fee: i64,
    pub description: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Invoice {
    pub id: String,
    pub number: Value,
    pub client: ClientRef,
    pub status: String,
    pub currency: String,
    pub issue_date: Option<String>,
    pub due_date: Option<String>,
    pub paid_at: Option<String>,
    pub subtotal: i64,
    pub tax: i64,
    pub tax_name: Option<String>,
    pub total: i64,
    /// Printed on the invoice. Panels from before invoice editing don't send it.
    pub notes: Option<String>,
    pub balance_due: i64,
    #[serde(default)]
    pub items: Vec<InvoiceItem>,
    #[serde(default)]
    pub payments: Vec<Payment>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct PaymentResult {
    pub paid: bool,
    pub invoice: Invoice,
}

#[derive(Deserialize, Clone, Debug)]
pub struct PowerResult {
    pub message: String,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceRef {
    pub number: Value,
    pub status: String,
    pub total: i64,
    pub currency: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OrderService {
    pub product: Named,
    pub label: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub id: String,
    pub number: Value,
    pub client: ClientRef,
    pub status: String,
    pub fraud_hold: bool,
    pub fraud_hold_reason: Option<String>,
    pub fraud_record: Option<Value>,
    pub invoice: Option<InvoiceRef>,
    #[serde(default)]
    pub services: Vec<OrderService>,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Person {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Guest {
    pub email: Option<String>,
    pub name: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct TicketService {
    pub name: String,
    pub label: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub staff: bool,
    pub author: Option<Person>,
    pub message: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    pub id: String,
    pub number: Value,
    pub subject: String,
    pub status: String,
    pub priority: String,
    pub department: Named,
    pub client: Option<ClientRef>,
    pub guest: Option<Guest>,
    pub service: Option<TicketService>,
    pub assigned_to: Option<Person>,
    pub last_reply_at: Option<String>,
    pub url: String,
    #[serde(default)]
    pub replies: Vec<Reply>,
}

impl Ticket {
    pub fn who(&self) -> String {
        match (&self.client, &self.guest) {
            (Some(c), _) => c.name.clone(),
            (None, Some(g)) => g.name.clone().or_else(|| g.email.clone()).unwrap_or_else(|| "Guest".into()),
            _ => String::new(),
        }
    }
}

/// The panel's ticket statuses (lib/ticket-meta.ts), with their labels.
pub const TICKET_STATUSES: [(&str, &str); 6] = [
    ("OPEN", "Open"),
    ("CUSTOMER_REPLY", "Customer reply"),
    ("IN_PROGRESS", "In progress"),
    ("ON_HOLD", "On hold"),
    ("ANSWERED", "Answered"),
    ("CLOSED", "Closed"),
];

pub fn status_label(id: &str) -> &str {
    TICKET_STATUSES.iter().find(|(k, _)| *k == id).map(|(_, l)| *l).unwrap_or(id)
}

/// Calls every endpoint the app uses against a real panel and decodes each answer with
/// the types above, so a change in the panel's API shows up here first. Skipped unless
/// asked for:
///   $env:PANEL_URL="http://localhost:3001"; $env:PANEL_KEY="bp_live_…"; cargo test -- --ignored
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn every_endpoint_decodes() {
        let api = Api::new(&std::env::var("PANEL_URL").unwrap(), &std::env::var("PANEL_KEY").unwrap()).unwrap();
        let me: Me = api.get("/me", &[]).unwrap();
        println!("key {:?} with {} scopes", me.name, me.scopes.len());
        println!("posts as {:?}", me.owner.as_ref().map(|o| &o.name));
        let latest: Latest = api.get("/app/latest", &[]).unwrap();
        println!("published app build: {:?}", latest.latest.map(|r| r.version));
        let clients: Page<Client> = api.get("/clients", &[("limit", "50")]).unwrap();
        println!("{} clients", clients.data.len());
        for c in &clients.data {
            let s: Page<Service> = api.get(&format!("/clients/{}/services", c.id), &[]).unwrap();
            let t: Page<Ticket> = api.get(&format!("/clients/{}/tickets", c.id), &[]).unwrap();
            println!("  {}: {} services, {} tickets", c.email, s.data.len(), t.data.len());
        }
        let searched: Page<Client> = api.get("/clients", &[("search", "example")]).unwrap();
        println!("search 'example': {}", searched.data.len());
        for (status, _) in TICKET_STATUSES {
            let _: Page<Ticket> = api.get("/tickets", &[("status", status)]).unwrap();
        }
        let tickets: Page<Ticket> = api.get("/tickets", &[("limit", "100")]).unwrap();
        println!("{} tickets", tickets.data.len());
        for t in &tickets.data {
            let full: Ticket = api.get(&format!("/tickets/{}", t.id), &[]).unwrap();
            println!("  #{} {} ({} replies)", text(&full.number), full.subject, full.replies.len());
        }
        let services: Page<Service> = api.get("/services", &[("limit", "100")]).unwrap();
        for s in &services.data {
            let one: Service = api.get(&format!("/services/{}", s.id), &[]).unwrap();
            println!("  service {} for {}: {} {}", one.title(), one.client.name, money(one.recurring_amount, &one.currency), one.billing_cycle);
        }
        let invoices: Page<Invoice> = api.get("/invoices", &[("limit", "100")]).unwrap();
        for i in &invoices.data {
            let one: Invoice = api.get(&format!("/invoices/{}", i.id), &[]).unwrap();
            println!("  invoice #{} {} {} due {} ({} items, {} payments)", text(&one.number), one.status, money(one.total, &one.currency), money(one.balance_due, &one.currency), one.items.len(), one.payments.len());
        }
        for q in [&[("held", "true")][..], &[("status", "PENDING")][..], &[][..]] {
            let o: Page<Order> = api.get("/orders", q).unwrap();
            println!("orders {:?}: {}", q, o.data.len());
        }
        // The desktop app endpoints.
        let found: SearchResults = api.get("/search", &[("q", "example")]).unwrap();
        println!("search: {} clients, {} services, {} tickets", found.clients.len(), found.services.len(), found.tickets.len());
        let staff: Page<StaffMember> = api.get("/staff", &[]).unwrap();
        println!("{} staff ({})", staff.data.len(), staff.data.iter().map(|s| s.display()).collect::<Vec<_>>().join(", "));
        let departments: Page<Named> = api.get("/departments", &[]).unwrap();
        println!("{} departments", departments.data.len());
        let predefined: Page<Predefined> = api.get("/predefined-replies", &[]).unwrap();
        println!("{} predefined replies", predefined.data.len());
        for t in &tickets.data {
            let notes: Page<TicketNote> = api.get(&format!("/tickets/{}/notes", t.id), &[]).unwrap();
            let assignable: Page<Named> = api.get(&format!("/tickets/{}/staff", t.id), &[]).unwrap();
            let presence: Presence = api.post(&format!("/tickets/{}/presence", t.id), serde_json::json!({ "typing": false })).unwrap();
            let _: Value = api.delete(&format!("/tickets/{}/presence", t.id)).unwrap();
            println!("  ticket #{}: {} notes, {} can be assigned, {} others viewing", text(&t.number), notes.data.len(), assignable.data.len(), presence.others.len());
        }
        for s in &services.data {
            let usage: Usage = api.get(&format!("/services/{}/usage", s.id), &[]).unwrap();
            println!("  usage for {}: {} facts, {} charts, error {:?}", s.title(), usage.facts.len(), usage.charts.len(), usage.error);
        }
        for i in &invoices.data {
            let refundable: Page<Refundable> = api.get(&format!("/invoices/{}/refundable", i.id), &[]).unwrap();
            println!("  invoice #{}: {} refundable payments", text(&i.number), refundable.data.len());
        }
        let jobs: Page<Job> = api.get("/remote-hands", &[("limit", "100")]).unwrap();
        for j in &jobs.data {
            let one: Job = api.get(&format!("/remote-hands/{}", j.id), &[]).unwrap();
            println!("  job #{} {} ({} events)", text(&one.number), one.status, one.events.len());
        }
        let err = api.get::<Me>("/tickets/does-not-exist", &[]).unwrap_err();
        println!("missing ticket error: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_and_cents() {
        assert_eq!(money(4200, "USD"), "$42.00");
        assert_eq!(money(123456789, "USD"), "$1,234,567.89");
        assert_eq!(money(-5, "GBP"), "-£0.05");
        assert_eq!(money(100, "CAD"), "1.00 CAD");
        assert_eq!(parse_cents("42.5"), Some(4250));
        assert_eq!(parse_cents("$1,000"), Some(100000));
        assert_eq!(parse_cents(".99"), Some(99));
        assert_eq!(parse_cents("-3"), Some(-300));
        assert_eq!(parse_cents("1.234"), None);
        assert_eq!(parse_cents("abc"), None);
        assert_eq!(parse_cents(""), None);
        assert!(newer_version("1.10.0", "1.9.9"));
        assert!(newer_version("0.2.0", "0.1.0"));
        assert!(!newer_version("0.2.0", "0.2.0"));
        assert!(!newer_version("0.1.9", "0.2.0"));
    }
}

// --- Desktop app endpoints (billing-panel/lib/api/routes-desktop.ts) ------------------------

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TicketNote {
    pub body: String,
    pub author: Option<Person>,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Viewer {
    pub name: String,
    pub typing: bool,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Presence {
    pub others: Vec<Viewer>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Predefined {
    pub id: String,
    pub title: String,
    pub category: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Body {
    pub body: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Message {
    pub message: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Url {
    pub url: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Sent {
    pub sent: bool,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Reinstalled {
    pub message: String,
    pub password: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Refundable {
    pub id: String,
    pub gateway: String,
    pub reference: Option<String>,
    pub amount: i64,
    pub refundable: i64,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OsOption {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OsGroup {
    pub group: String,
    pub options: Vec<OsOption>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct UsageFact {
    pub label: String,
    pub value: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct UsageSeries {
    pub label: String,
    pub values: Vec<f64>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct UsageChart {
    pub title: String,
    /// "bitrate", "bytes", "percent" or "number".
    pub unit: String,
    #[serde(default)]
    pub labels: Vec<String>,
    pub series: Vec<UsageSeries>,
}

/// Live usage from the server, or why there isn't any.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Usage {
    #[serde(default)]
    pub facts: Vec<UsageFact>,
    #[serde(default)]
    pub charts: Vec<UsageChart>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SearchService {
    pub id: String,
    pub name: String,
    pub label: Option<String>,
    pub status: String,
    #[serde(default, rename = "osName")]
    pub os_name: Option<String>,
    pub ip: Option<String>,
    pub client: ClientRef,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SearchInvoice {
    pub id: String,
    pub number: Value,
    pub status: String,
    pub total: i64,
    pub currency: String,
    pub client: ClientRef,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SearchOrder {
    pub id: String,
    pub number: Value,
    pub status: String,
    pub client: ClientRef,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchTicket {
    pub id: String,
    pub number: Value,
    pub subject: String,
    pub status: String,
    pub department: String,
    pub client: Option<ClientRef>,
    pub guest_email: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct SearchResults {
    #[serde(default)]
    pub clients: Vec<ClientRef>,
    #[serde(default)]
    pub services: Vec<SearchService>,
    #[serde(default)]
    pub invoices: Vec<SearchInvoice>,
    #[serde(default)]
    pub orders: Vec<SearchOrder>,
    #[serde(default)]
    pub tickets: Vec<SearchTicket>,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty() && self.services.is_empty() && self.invoices.is_empty() && self.orders.is_empty() && self.tickets.is_empty()
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct StaffMember {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "firstName")]
    pub first_name: String,
    #[serde(default, rename = "lastName")]
    pub last_name: String,
    /// Departments they're picked for by name (none: they work every department).
    #[serde(default)]
    pub departments: Vec<Named>,
}

impl StaffMember {
    pub fn display(&self) -> String {
        if self.name.is_empty() { format!("{} {}", self.first_name, self.last_name) } else { self.name.clone() }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct JobService {
    pub name: String,
    pub label: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct JobFile {
    pub filename: String,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub staff: bool,
    pub internal: bool,
    pub status: Option<String>,
    pub message: String,
    pub author: Option<Person>,
    #[serde(default)]
    pub files: Vec<JobFile>,
    pub created_at: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub number: Value,
    pub client: ClientRef,
    pub service: JobService,
    pub task: String,
    pub status: String,
    #[serde(default)]
    pub urgent: bool,
    #[serde(default)]
    pub details: String,
    pub preference: Option<String>,
    #[serde(default)]
    pub power_off_allowed: bool,
    #[serde(default)]
    pub data_loss_accepted: bool,
    pub data_center: Option<DataCenter>,
    pub scheduled_start: Option<String>,
    pub scheduled_end: Option<String>,
    pub technician: Option<String>,
    pub assigned_to: Option<Person>,
    #[serde(default)]
    pub minutes_used: i64,
    pub summary: Option<String>,
    pub created_at: Option<String>,
    #[serde(default)]
    pub events: Vec<JobEvent>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct JobResult {
    pub message: String,
    pub job: Job,
}

/// The panel's remote hands statuses (billing-panel/lib/remote-hands-meta.ts).
pub const JOB_STATUSES: [(&str, &str); 8] = [
    ("AWAITING_PAYMENT", "Awaiting payment"),
    ("REQUESTED", "Requested"),
    ("SCHEDULED", "Scheduled"),
    ("IN_PROGRESS", "In progress"),
    ("AWAITING_CLIENT", "Waiting for client"),
    ("COMPLETED", "Completed"),
    ("FAILED", "Couldn't be completed"),
    ("CANCELLED", "Cancelled"),
];

// --- Dashboard, activity log, payments (lib/api/routes-desktop.ts) -------------------------

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashOrders {
    pub to_review: i64,
    pub held: i64,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashTickets {
    pub awaiting_reply: i64,
    pub assigned_to_me: i64,
    pub open: i64,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashServices {
    pub pending_cancellations: i64,
    pub failed_setups: i64,
    pub renewing_this_week: i64,
    pub active: i64,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashInvoices {
    pub unpaid: i64,
    pub unpaid_count: i64,
    pub overdue: i64,
    pub overdue_count: i64,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct DashIncome {
    pub today: i64,
    pub month: i64,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashRemoteHands {
    pub to_schedule: i64,
    pub open: i64,
}

/// Today's figures. Each part is None when the key can't see it.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Dashboard {
    #[serde(default)]
    pub currency: String,
    pub orders: Option<DashOrders>,
    pub tickets: Option<DashTickets>,
    pub services: Option<DashServices>,
    pub invoices: Option<DashInvoices>,
    pub income: Option<DashIncome>,
    pub remote_hands: Option<DashRemoteHands>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ActivityUser {
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub staff: bool,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    pub action: String,
    pub details: Option<String>,
    pub created_at: Option<String>,
    pub user: Option<ActivityUser>,
    pub client: Option<ClientRef>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct PaymentInvoice {
    pub id: String,
    pub number: Value,
    pub status: String,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PaymentRow {
    pub gateway: String,
    pub reference: String,
    pub amount: i64,
    #[serde(default)]
    pub fee: i64,
    pub currency: String,
    pub description: Option<String>,
    pub created_at: Option<String>,
    #[serde(default)]
    pub refund: bool,
    pub invoice: PaymentInvoice,
    pub client: ClientRef,
}
