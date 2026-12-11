//! Living in Windows: the tray icon (open the window, quit), hiding to the tray when the
//! window is closed, and toast notifications for tickets waiting on staff and held orders.
//!
//! The window is shown and hidden through its HWND rather than egui, because egui doesn't
//! draw frames for a hidden window, so it couldn't act on a tray click itself.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::api::{Api, Job, Order, Page, Ticket, text};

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

/// Launching the app again while it's running (from the Start menu, a shortcut, or the exe)
/// opens the running copy instead of starting a second one. Debug builds use their own name,
/// so a build being tested runs beside the installed app.
#[cfg(windows)]
mod one_copy {
    #[cfg(debug_assertions)]
    pub const NAME: &str = "HostingBotAdmin.Dev";
    #[cfg(not(debug_assertions))]
    pub const NAME: &str = "HostingBotAdmin";
}

/// Passed to the copy an update or an install starts, which waits for this one to quit
/// rather than handing over to it.
pub const TAKEOVER: &str = "--takeover";

/// True when this is the copy to run. False when another copy is already running: it has
/// been asked to show its window, and this one should quit.
#[cfg(windows)]
pub fn claim_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (mutex_name, event_name) = (wide(&format!("Local\\{}.Running", one_copy::NAME)), wide(&format!("Local\\{}.Show", one_copy::NAME)));
    unsafe {
        // Owned by this thread (the app's) until the process ends, when Windows releases it.
        let mutex = CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr());
        if mutex.is_null() {
            return true;
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        // An auto-reset event: "show your window", from a later launch.
        let event = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
        if exists {
            if std::env::args().any(|a| a == TAKEOVER) {
                // The copy being replaced quits on its own; take over once it has.
                let _ = WaitForSingleObject(mutex, 20_000);
            } else {
                if !event.is_null() {
                    SetEvent(event);
                }
                return false;
            }
        }
        if !event.is_null() {
            let event = event as isize;
            std::thread::spawn(move || loop {
                if WaitForSingleObject(event as _, INFINITE) != 0 {
                    return;
                }
                show_window();
                if let Some(ctx) = WAKE.get() {
                    ctx.request_repaint();
                }
            });
        }
        true
    }
}

#[cfg(not(windows))]
pub fn claim_single_instance() -> bool {
    true
}

/// The tray icon, kept alive for as long as the app runs.
pub struct Tray {
    icon: TrayIcon,
}

impl Tray {
    /// "Hosting Bot Admin · 3 tickets, 1 order waiting"
    pub fn set_waiting(&self, summary: &str) {
        let tip = if summary.is_empty() { "Hosting Bot Admin".to_string() } else { format!("Hosting Bot Admin · {summary}") };
        let _ = self.icon.set_tooltip(Some(tip));
    }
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
    Some(Tray { icon })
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

/// What a notification is about: clicking it opens this in the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Ticket(String),
    Order(String),
    Job(String),
}

/// Notifications clicked since the window last looked (it opens the newest).
static CLICKED: Mutex<Vec<Target>> = Mutex::new(Vec::new());
static WAKE: OnceLock<eframe::egui::Context> = OnceLock::new();

/// Lets a notification click wake the window to act on it.
pub fn set_context(ctx: &eframe::egui::Context) {
    let _ = WAKE.set(ctx.clone());
}

pub fn take_clicked() -> Option<Target> {
    CLICKED.lock().ok().and_then(|mut c| c.drain(..).last())
}

#[cfg(windows)]
pub fn toast(title: &str, body: &str, target: Option<Target>, sound: bool) {
    use tauri_winrt_notification::{Sound, Toast};
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let app_id = if *REGISTERED.get_or_init(register_app_id) { APP_ID } else { Toast::POWERSHELL_APP_ID };
    let toast = Toast::new(app_id).title(title).text1(body).sound(if sound { Some(Sound::Default) } else { None });
    let toast = match target {
        Some(t) => toast.on_activated(move |_| {
            if let Ok(mut c) = CLICKED.lock() {
                c.push(t.clone());
            }
            show_window();
            if let Some(ctx) = WAKE.get() {
                ctx.request_repaint();
            }
            Ok(())
        }),
        None => toast,
    };
    let _ = toast.show();
}

#[cfg(not(windows))]
pub fn toast(_title: &str, _body: &str, _target: Option<Target>, _sound: bool) {}

/// The waiting count drawn on the app's icon, for the taskbar: a logo-blue circle with
/// the number in white, in the bottom right corner. None with nothing waiting.
pub fn badge_icon(count: usize) -> Option<eframe::egui::IconData> {
    let mut icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok()?;
    if count == 0 {
        return Some(icon);
    }
    let (w, h) = (icon.width as i32, icon.height as i32);
    // Scale up so the number stays readable: 64px canvas from the 32px logo.
    let scale = 2;
    let (cw, ch) = (w * scale, h * scale);
    let mut px = vec![0u8; (cw * ch * 4) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let src = (((y / scale) * w + x / scale) * 4) as usize;
            let dst = ((y * cw + x) * 4) as usize;
            px[dst..dst + 4].copy_from_slice(&icon.rgba[src..src + 4]);
        }
    }
    let put = |px: &mut Vec<u8>, x: i32, y: i32, c: [u8; 4]| {
        if (0..cw).contains(&x) && (0..ch).contains(&y) {
            let i = ((y * cw + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&c);
        }
    };
    let label = if count > 99 { "99+".to_string() } else { count.to_string() };
    let r = if label.len() > 1 { 17 } else { 14 };
    let (cx, cy) = (cw - r - 1, ch - r - 1);
    for y in cy - r - 2..=cy + r + 2 {
        for x in cx - r - 2..=cx + r + 2 {
            let d = ((x - cx).pow(2) + (y - cy).pow(2)) as f32;
            if d <= (r * r) as f32 {
                put(&mut px, x, y, [0x0c, 0x8e, 0xe3, 255]);
            } else if d <= ((r + 2) * (r + 2)) as f32 {
                put(&mut px, x, y, [255, 255, 255, 255]);
            }
        }
    }
    // A 3x5 pixel font, each pixel drawn 3x3.
    const DIGITS: [[u8; 5]; 11] = [
        [7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1], [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7], [7, 1, 2, 2, 2], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7], [0, 2, 7, 2, 0],
    ];
    let glyphs: Vec<usize> = label.chars().map(|c| c.to_digit(10).map(|d| d as usize).unwrap_or(10)).collect();
    let dot = if glyphs.len() > 2 { 2 } else { 3 };
    let gw = 3 * dot;
    let total = glyphs.len() as i32 * gw + (glyphs.len() as i32 - 1) * dot;
    let (mut x0, y0) = (cx - total / 2, cy - (5 * dot) / 2);
    for g in glyphs {
        for (row, bits) in DIGITS[g].iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) != 0 {
                    for dy in 0..dot {
                        for dx in 0..dot {
                            put(&mut px, x0 + col * dot + dx, y0 + row as i32 * dot + dy, [255, 255, 255, 255]);
                        }
                    }
                }
            }
        }
        x0 += gw + dot;
    }
    icon.rgba = px;
    icon.width = cw as u32;
    icon.height = ch as u32;
    Some(icon)
}

/// Puts `icon` on the window's taskbar button. (egui only changes the small icon, and the
/// taskbar shows the large one.)
#[cfg(windows)]
pub fn set_taskbar_icon(icon: &eframe::egui::IconData) {
    use std::sync::atomic::AtomicIsize;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIcon, DestroyIcon, ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON};
    static CURRENT: AtomicIsize = AtomicIsize::new(0);
    let hwnd = HWND.load(Ordering::Relaxed) as windows_sys::Win32::Foundation::HWND;
    if hwnd.is_null() {
        return;
    }
    let (w, h) = (icon.width as i32, icon.height as i32);
    // Windows wants blue-green-red-alpha, and an AND mask (all clear: the alpha decides).
    let bgra: Vec<u8> = icon.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let mask = vec![0u8; (((w + 15) / 16) * 2 * h) as usize];
    unsafe {
        let hicon = CreateIcon(std::ptr::null_mut(), w, h, 1, 32, mask.as_ptr(), bgra.as_ptr());
        if hicon.is_null() {
            return;
        }
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, hicon as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, hicon as isize);
        let old = CURRENT.swap(hicon as isize, Ordering::Relaxed);
        if old != 0 {
            DestroyIcon(old as _);
        }
    }
}

#[cfg(not(windows))]
pub fn set_taskbar_icon(_icon: &eframe::egui::IconData) {}

/// Which notifications to show (from Settings), and the departments that count as yours.
#[derive(Clone, Default)]
pub struct Rules {
    pub tickets: bool,
    pub replies: bool,
    pub orders: bool,
    pub jobs: bool,
    pub high_only: bool,
    /// Department IDs; None: every department.
    pub departments: Option<Vec<String>>,
    pub quiet: Option<(u8, u8)>,
    pub sound: String,
}

impl Rules {
    pub fn from(settings: &crate::store::Settings, my_departments: &[String]) -> Self {
        Self {
            tickets: settings.notify_tickets,
            replies: settings.notify_replies,
            orders: settings.notify_orders,
            jobs: settings.notify_jobs,
            high_only: settings.only_high_priority,
            departments: (settings.only_my_departments && !my_departments.is_empty()).then(|| my_departments.to_vec()),
            quiet: settings.quiet_hours.then_some((settings.quiet_from, settings.quiet_to)),
            sound: settings.sound.clone(),
        }
    }

    fn quiet_now(&self) -> bool {
        use chrono::Timelike;
        let Some((from, to)) = self.quiet else { return false };
        let hour = chrono::Local::now().hour() as u8;
        if from <= to { (from..to).contains(&hour) } else { hour >= from || hour < to }
    }
}

/// What the watcher works with; None while signed out.
pub struct Watched {
    pub api: Api,
    pub tickets: bool,
    pub orders: bool,
    pub jobs: bool,
}

/// One thing that might deserve a notification.
struct Event {
    id: String,
    title: String,
    body: String,
    target: Target,
    urgent: bool,
    show: bool,
}

/// Looks for tickets waiting on staff, held orders and new remote hands jobs every minute,
/// on its own thread so it keeps going while the window is hidden, and shows a notification
/// for each new one the rules allow. What's there when it starts (or signs in) is taken as
/// already seen.
#[derive(Clone)]
pub struct Watcher {
    pub watched: Arc<Mutex<Option<Watched>>>,
    pub enabled: Arc<AtomicBool>,
    pub rules: Arc<Mutex<Rules>>,
}

impl Watcher {
    pub fn start(enabled: bool, rules: Rules) -> Self {
        let watcher = Self { watched: Arc::new(Mutex::new(None)), enabled: Arc::new(AtomicBool::new(enabled)), rules: Arc::new(Mutex::new(rules)) };
        let w = watcher.clone();
        std::thread::spawn(move || {
            let mut seen: HashSet<String> = HashSet::new();
            let mut primed_for: Option<String> = None;
            loop {
                let job = w.watched.lock().ok().and_then(|g| g.as_ref().map(|x| (x.api.clone(), x.tickets, x.orders, x.jobs)));
                match job {
                    None => {
                        seen.clear();
                        primed_for = None;
                    }
                    Some((api, tickets, orders, jobs)) => {
                        let rules = w.rules.lock().map(|r| r.clone()).unwrap_or_default();
                        let (events, complete) = look(&api, tickets, orders, jobs, &rules);
                        let primed = primed_for.as_deref() == Some(api.base());
                        let quiet = rules.quiet_now();
                        for e in events {
                            if seen.insert(e.id) && primed && e.show && !quiet && w.enabled.load(Ordering::Relaxed) {
                                let sound = match rules.sound.as_str() {
                                    "all" => true,
                                    "urgent" => e.urgent,
                                    _ => false,
                                };
                                toast(&e.title, &e.body, Some(e.target), sound);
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

/// Everything there is to notify about now, and whether every list came back.
fn look(api: &Api, tickets: bool, orders: bool, jobs: bool, rules: &Rules) -> (Vec<Event>, bool) {
    let mut events = Vec::new();
    let mut complete = true;
    if tickets {
        for status in ["OPEN", "CUSTOMER_REPLY"] {
            let page = api.get::<Page<Ticket>>("/tickets", &[("status", status), ("limit", "50")]);
            complete &= page.is_ok();
            for t in page.map(|p| p.data).unwrap_or_default() {
                let new = status == "OPEN";
                let high = t.priority == "HIGH";
                let mine = rules.departments.as_ref().is_none_or(|d| d.contains(&t.department.id));
                events.push(Event {
                    id: format!("t:{}:{}", t.id, t.last_reply_at.clone().unwrap_or_default()),
                    title: format!("{}: #{} {}", if new { "New ticket" } else { "Client replied" }, text(&t.number), t.subject),
                    body: format!("{} · {}{}", t.who(), t.department.name, if high { " · High priority" } else { "" }),
                    target: Target::Ticket(t.id.clone()),
                    urgent: high,
                    show: (if new { rules.tickets } else { rules.replies }) && mine && (!rules.high_only || high),
                });
            }
        }
    }
    if orders {
        let page = api.get::<Page<Order>>("/orders", &[("held", "true"), ("limit", "50")]);
        complete &= page.is_ok();
        for o in page.map(|p| p.data).unwrap_or_default() {
            let reason = o.fraud_hold_reason.clone().unwrap_or_else(|| "Held for review".into());
            events.push(Event {
                id: format!("o:{}", o.id),
                title: format!("Order #{} held", text(&o.number)),
                body: format!("{} · {}", o.client.name, reason),
                target: Target::Order(o.id.clone()),
                urgent: true,
                show: rules.orders,
            });
        }
    }
    if jobs {
        let page = api.get::<Page<Job>>("/remote-hands", &[("status", "REQUESTED"), ("limit", "50")]);
        complete &= page.is_ok();
        for j in page.map(|p| p.data).unwrap_or_default() {
            events.push(Event {
                id: format!("j:{}", j.id),
                title: format!("Remote hands #{}: {}", text(&j.number), j.task),
                body: format!("{} · {}{}", j.client.name, j.service.name, if j.urgent { " · Urgent" } else { "" }),
                target: Target::Job(j.id.clone()),
                urgent: j.urgent,
                show: rules.jobs,
            });
        }
    }
    (events, complete)
}
