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
}

impl Default for Settings {
    fn default() -> Self {
        Self { panel_url: String::new(), notifications: true, close_to_tray: true }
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
