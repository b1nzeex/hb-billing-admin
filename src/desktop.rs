//! Living in Windows: the tray icon (open the window, quit), hiding to the tray when the
//! window is closed, and toast notifications for tickets waiting on staff and held orders.
//!
//! The window is shown and hidden through its HWND rather than egui, because egui doesn't
//! draw frames for a hidden window, so it couldn't act on a tray click itself.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::api::{Api, Order, Page, Ticket, text};

/// How Windows knows the app for notifications (registered in HKCU, see register_app_id).
const APP_ID: &str = "HostingBot.Admin";
/// How often the watcher looks for new tickets and held orders.
const WATCH_EVERY: Duration = Duration::from_secs(60);

static HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_window(handle: isize) {
    HWND.store(handle, Ordering::Relaxed);
}

#[cfg(windows)]
pub fn show_window() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow};
    let hwnd = HWND.load(Ordering::Relaxed) as windows_sys::Win32::Foundation::HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}

#[cfg(windows)]
pub fn hide_window() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    let hwnd = HWND.load(Ordering::Relaxed) as windows_sys::Win32::Foundation::HWND;
    if !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

#[cfg(not(windows))]
pub fn show_window() {}
#[cfg(not(windows))]
pub fn hide_window() {}

/// The tray icon, kept alive for as long as the app runs.
pub struct Tray {
    _icon: TrayIcon,
}

pub fn tray() -> Option<Tray> {
    let png = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok()?;
    let icon = tray_icon::Icon::from_rgba(png.rgba, png.width, png.height).ok()?;
    let menu = Menu::new();
    let open = MenuItem::new("Open Hosting Bot Admin", true, None);
    let quit = MenuItem::new("Quit", true, None);
    menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit]).ok()?;
    let (open_id, quit_id) = (open.id().clone(), quit.id().clone());

    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if e.id == open_id {
            show_window();
        } else if e.id == quit_id {
            // Everything worth keeping is already saved (settings, the key).
            std::process::exit(0);
        }
    })));
    TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            show_window();
        }
    }));
    let icon = TrayIconBuilder::new().with_icon(icon).with_tooltip("Hosting Bot Admin").with_menu(Box::new(menu)).build().ok()?;
    Some(Tray { _icon: icon })
}

/// Registers APP_ID under HKCU so toasts from this (not installed) exe show as "Hosting Bot
/// Admin" with its icon. Harmless to repeat; nothing needs admin rights.
#[cfg(windows)]
fn register_app_id() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegSetValueExW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let icon_path = std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("billing-admin").join("icon.png"));
    if let Some(path) = &icon_path {
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let _ = std::fs::write(path, include_bytes!("../assets/icon.png"));
    }
    let subkey = wide(&format!("Software\\Classes\\AppUserModelId\\{APP_ID}"));
    let mut key: HKEY = std::ptr::null_mut();
    unsafe {
        if RegCreateKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut key, std::ptr::null_mut()) != 0 {
            return false;
        }
        let set = |name: &str, value: &str| {
            let (name, value) = (wide(name), wide(value));
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32) == 0
        };
        let mut ok = set("DisplayName", "Hosting Bot Admin");
        if let Some(path) = icon_path {
            ok &= set("IconUri", &path.to_string_lossy());
        }
        RegCloseKey(key);
        ok
    }
}

#[cfg(windows)]
pub fn toast(title: &str, body: &str) {
    use tauri_winrt_notification::Toast;
    static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let app_id = if *REGISTERED.get_or_init(register_app_id) { APP_ID } else { Toast::POWERSHELL_APP_ID };
    let _ = Toast::new(app_id).title(title).text1(body).show();
}

#[cfg(not(windows))]
pub fn toast(_title: &str, _body: &str) {}

/// What the watcher works with; None while signed out.
pub struct Watched {
    pub api: Api,
    pub tickets: bool,
    pub orders: bool,
}

/// Looks for tickets waiting on staff and held orders every minute, on its own thread so
/// it keeps going while the window is hidden, and shows a toast for each new one. What's
/// there when it starts (or signs in) is taken as already seen.
#[derive(Clone)]
pub struct Watcher {
    pub watched: Arc<Mutex<Option<Watched>>>,
    pub enabled: Arc<AtomicBool>,
}

impl Watcher {
    pub fn start(enabled: bool) -> Self {
        let watcher = Self { watched: Arc::new(Mutex::new(None)), enabled: Arc::new(AtomicBool::new(enabled)) };
        let w = watcher.clone();
        std::thread::spawn(move || {
            let mut seen: HashSet<String> = HashSet::new();
            let mut primed_for: Option<String> = None;
            loop {
                let job = w.watched.lock().ok().and_then(|g| g.as_ref().map(|x| (x.api.clone(), x.tickets, x.orders)));
                match job {
                    None => {
                        seen.clear();
                        primed_for = None;
                    }
                    Some((api, tickets, orders)) => {
                        let mut fresh = Vec::new();
                        let mut complete = true;
                        if tickets {
                            for status in ["OPEN", "CUSTOMER_REPLY"] {
                                let page = api.get::<Page<Ticket>>("/tickets", &[("status", status), ("limit", "50")]);
                                complete &= page.is_ok();
                                if let Ok(p) = page {
                                    for t in p.data {
                                        let id = format!("t:{}:{}", t.id, t.last_reply_at.clone().unwrap_or_default());
                                        let what = if status == "OPEN" { "New ticket" } else { "Client replied" };
                                        fresh.push((id, format!("{what}: #{} {}", text(&t.number), t.subject), format!("{} · {}", t.who(), t.department.name)));
                                    }
                                }
                            }
                        }
                        if orders {
                            let page = api.get::<Page<Order>>("/orders", &[("held", "true"), ("limit", "50")]);
                            complete &= page.is_ok();
                            if let Ok(p) = page {
                                for o in p.data {
                                    let reason = o.fraud_hold_reason.clone().unwrap_or_else(|| "Held for review".into());
                                    fresh.push((format!("o:{}", o.id), format!("Order #{} held", text(&o.number)), format!("{} · {}", o.client.name, reason)));
                                }
                            }
                        }
                        let primed = primed_for.as_deref() == Some(api.base());
                        for (id, title, body) in fresh {
                            if seen.insert(id) && primed && w.enabled.load(Ordering::Relaxed) {
                                toast(&title, &body);
                            }
                        }
                        // Only a full look counts as knowing what was already there.
                        if complete {
                            primed_for = Some(api.base().to_string());
                        }
                    }
                }
                std::thread::sleep(WATCH_EVERY);
            }
        });
        watcher
    }
}
