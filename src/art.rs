//! Country flags and operating system logos, rendered from assets/ by build.rs.

use eframe::egui::{self, Align2, Color32, ColorImage, FontId, Rect, Response, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2, vec2};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

use crate::theme::{icon, pal};

include!(concat!(env!("OUT_DIR"), "/art.rs"));

static TEXTURES: LazyLock<Mutex<HashMap<String, TextureHandle>>> = LazyLock::new(Default::default);

fn texture(ui: &Ui, key: String, size: [usize; 2], bytes: &[u8]) -> TextureHandle {
    let mut cache = TEXTURES.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry(key)
        .or_insert_with_key(|key| ui.ctx().load_texture(key.clone(), ColorImage::from_rgba_premultiplied(size, bytes), TextureOptions::LINEAR))
        .clone()
}

fn lookup<'a>(table: &'a [(&'a str, usize)], key: &str) -> Option<usize> {
    table.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| table[i].1)
}

/// The country's name, from its two-letter code ("US" â†’ "United States").
pub fn country_name(code: &str) -> Option<&'static str> {
    let code = code.to_ascii_lowercase();
    COUNTRIES.binary_search_by(|(k, _)| (*k).cmp(code.as_str())).ok().map(|i| COUNTRIES[i].1)
}

/// The flag for a two-letter country code, 16Ã—12, named on hover. Nothing when the code is
/// missing or unknown.
pub fn flag(ui: &mut Ui, code: Option<&str>) -> Option<Response> {
    let code = code?.trim().to_ascii_lowercase();
    let at = lookup(FLAGS, &code)?;
    let [w, h] = FLAG_SIZE;
    let tex = texture(ui, format!("flag-{code}"), FLAG_SIZE, &FLAG_BYTES[at..at + w * h * 4]);
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 12.0), Sense::hover());
    paint_flag(ui, rect, &tex);
    Some(resp.on_hover_text(country_name(&code).unwrap_or(&code.to_uppercase())))
}

fn paint_flag(ui: &Ui, rect: Rect, tex: &TextureHandle) {
    egui::Image::new(tex).corner_radius(2).paint_at(ui, rect);
    ui.painter().rect_stroke(rect, 2, Stroke::new(1.0, Color32::from_white_alpha(28)), egui::StrokeKind::Inside);
}

/// Something (a name, a link) with its country's flag in front, in one line. Works in
/// right-to-left rows too, where the flag still comes first.
pub fn flagged<R>(ui: &mut Ui, code: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.spacing_mut().item_spacing.x = 6.0;
    if ui.layout().prefer_right_to_left() {
        let r = add(ui);
        flag(ui, code);
        r
    } else {
        flag(ui, code);
        add(ui)
    }
}

/// Which logo goes with an operating system's name ("Ubuntu 24.04 LTS" â†’ ubuntu).
enum Os {
    Logo(&'static str),
    Windows,
}

fn os_kind(name: &str) -> Option<Os> {
    let s = name.to_ascii_lowercase();
    let words: Vec<&str> = s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |w: &str| words.contains(&w);
    let logo = if s.contains("windows") {
        return Some(Os::Windows);
    } else if s.contains("ubuntu") {
        "ubuntu"
    } else if s.contains("debian") {
        "debian"
    } else if s.contains("centos") {
        "centos"
    } else if s.contains("alma") {
        "almalinux"
    } else if s.contains("rocky") {
        "rockylinux"
    } else if s.contains("fedora") {
        "fedora"
    } else if has("arch") || s.contains("archlinux") {
        "archlinux"
    } else if s.contains("freebsd") {
        "freebsd"
    } else if s.contains("suse") {
        "opensuse"
    } else if s.contains("alpine") {
        "alpinelinux"
    } else if s.contains("proxmox") {
        "proxmox"
    } else if s.contains("red hat") || s.contains("redhat") || has("rhel") {
        "redhat"
    } else if s.contains("linux") {
        "linux"
    } else {
        return None;
    };
    Some(Os::Logo(logo))
}

/// A square tile with the operating system's logo, or a plain server when there's no OS or
/// no logo for it. Hover names the OS.
pub fn os_icon(ui: &mut Ui, os: Option<&str>, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_os(ui, rect, os);
    match os {
        Some(name) if !name.is_empty() => resp.on_hover_text(name),
        _ => resp,
    }
}

pub fn paint_os(ui: &Ui, rect: Rect, os: Option<&str>) {
    let radius = (rect.width() * 0.22).round() as u8;
    match os.filter(|s| !s.is_empty()).and_then(os_kind) {
        Some(Os::Logo(name)) => {
            if let Some(at) = lookup(OS_LOGOS, name) {
                let n = OS_SIZE * OS_SIZE * 4;
                let tex = texture(ui, format!("os-{name}"), [OS_SIZE, OS_SIZE], &OS_BYTES[at..at + n]);
                egui::Image::new(&tex).paint_at(ui, rect);
            }
        }
        Some(Os::Windows) => {
            ui.painter().rect_filled(rect, radius, Color32::from_rgb(0x00, 0x78, 0xd4));
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon::WINDOWS_LOGO, FontId::proportional(rect.width() * 0.62), Color32::WHITE);
        }
        None => {
            let p = pal(ui);
            ui.painter().rect_filled(rect, radius, p.raised);
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon::HARD_DRIVES, FontId::proportional(rect.width() * 0.55), p.muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_logos() {
        let logo = |n: &str| match os_kind(n) {
            Some(Os::Logo(l)) => l,
            Some(Os::Windows) => "windows",
            None => "-",
        };
        assert_eq!(logo("Ubuntu 24.04 LTS"), "ubuntu");
        assert_eq!(logo("Debian 12 (Bookworm)"), "debian");
        assert_eq!(logo("Windows Server 2022 Datacenter"), "windows");
        assert_eq!(logo("AlmaLinux 9"), "almalinux");
        assert_eq!(logo("Rocky Linux 9"), "rockylinux");
        assert_eq!(logo("Arch Linux"), "archlinux");
        assert_eq!(logo("RHEL 9"), "redhat");
        assert_eq!(logo("Some Linux"), "linux");
        assert_eq!(logo("Research OS"), "-");
        for (name, _) in OS_LOGOS {
            assert!(lookup(OS_LOGOS, name).is_some());
        }
    }

    #[test]
    fn flags_and_names() {
        assert!(lookup(FLAGS, "us").is_some() && lookup(FLAGS, "gb").is_some());
        assert_eq!(country_name("US"), Some("United States of America"));
        assert_eq!(FLAG_BYTES.len(), FLAGS.len() * FLAG_SIZE[0] * FLAG_SIZE[1] * 4);
        assert_eq!(OS_BYTES.len(), OS_LOGOS.len() * OS_SIZE * OS_SIZE * 4);
    }
}
