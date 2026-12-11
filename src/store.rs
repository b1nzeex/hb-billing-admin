//! What the app remembers between runs. The API key goes to the operating system's
//! credential store (Windows Credential Manager); everything else, which isn't secret,
//! goes to a small JSON file in the user's app data folder.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const SERVICE: &str = "billing-admin";

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// The panel's address, e.g. https://billing.example.com
    pub panel_url: String,
    /// Windows notifications for tickets waiting on staff and held orders.
    pub notifications: bool,
    /// Closing the window hides it to the tray instead of quitting.
    pub close_to_tray: bool,
    /// Which notifications: new tickets, client replies, held orders, new remote hands jobs.
    pub notify_tickets: bool,
    pub notify_replies: bool,
    pub notify_orders: bool,
    pub notify_jobs: bool,
    /// Only tickets in departments you're picked for (none picked: every department).
    pub only_my_departments: bool,
    /// Only tickets with high priority.
    pub only_high_priority: bool,
    /// No notifications between these hours (local time, 0-23), when on.
    pub quiet_hours: bool,
    pub quiet_from: u8,
    pub quiet_to: u8,
    /// "urgent" (high-priority tickets and held orders), "all" or "off".
    pub sound: String,
    /// The waiting count on the taskbar icon.
    pub taskbar_badge: bool,
    /// "Not now" on the offer to install the app on this PC.
    pub install_offer_dismissed: bool,
    /// "system" (follow Windows), "dark" or "light".
    pub theme: String,
    /// Where the window was (left, top, width, height in points) and whether maximized.
    pub window: Option<[f32; 4]>,
    pub maximized: bool,
    /// How wide the detail panel on the right was dragged.
    pub detail_width: Option<f32>,
    /// Where you were: the tab, each list's filter, and the item that was open.
    pub view: View,
}

/// Where you were when the app last closed, to open there again.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct View {
    pub tab: String,
    pub service_filter: Option<String>,
    pub invoice_filter: Option<String>,
    pub ticket_filter: String,
    pub order_filter: String,
    pub job_filter: Option<String>,
    /// "client", "service", "invoice", "ticket", "order" or "job", and its ID.
    pub open: Option<(String, String)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            panel_url: String::new(),
            notifications: true,
            close_to_tray: true,
            notify_tickets: true,
            notify_replies: true,
            notify_orders: true,
            notify_jobs: true,
            only_my_departments: false,
            only_high_priority: false,
            quiet_hours: false,
            quiet_from: 22,
            quiet_to: 7,
            sound: "urgent".into(),
            taskbar_badge: true,
            install_offer_dismissed: false,
            theme: "system".into(),
            window: None,
            maximized: false,
            detail_width: None,
            view: View::default(),
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("billing-admin").join("settings.json"))
}

pub fn load_settings() -> Settings {
    settings_path().and_then(|p| fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_settings(settings: &Settings) {
    let Some(path) = settings_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, json);
    }
}

// One key per panel address, so a test panel and the live one can each keep theirs.
fn entry(panel_url: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, panel_url).ok()
}

pub fn load_key(panel_url: &str) -> Option<String> {
    entry(panel_url)?.get_password().ok()
}

pub fn save_key(panel_url: &str, key: &str) -> Result<(), String> {
    let entry = entry(panel_url).ok_or("Windows Credential Manager isn't available.")?;
    entry.set_password(key).map_err(|e| format!("Couldn't save the key: {e}"))
}

pub fn forget_key(panel_url: &str) {
    if let Some(entry) = entry(panel_url) {
        let _ = entry.delete_credential();
    }
}
