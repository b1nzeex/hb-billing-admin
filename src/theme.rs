//! Hosting Bot branding: the panel's own colours (billing-panel/app/globals.css), fonts,
//! icons, and the small building blocks every screen uses (cards, tags, buttons, rows).

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Response, RichText, Sense, Stroke, TextStyle, Theme,
    ThemePreference, Ui, Vec2, vec2,
};
pub use egui_phosphor::regular as icon;

pub struct Palette {
    pub canvas: Color32,
    pub side: Color32,
    pub surface: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub line_soft: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub brand: Color32,
    pub brand_strong: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub field: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub const BRAND: Color32 = hex(0x0c8ee3);

pub const DARK: Palette = Palette {
    canvas: hex(0x0b0d12),
    side: hex(0x0f1218),
    surface: hex(0x151820),
    raised: hex(0x1d212b),
    line: hex(0x262a35),
    line_soft: hex(0x1d212b),
    ink: hex(0xe7e9ee),
    muted: hex(0x9298a6),
    brand: BRAND,
    brand_strong: hex(0x5cb8f5),
    success: hex(0x34c46a),
    danger: hex(0xf26b6b),
    warning: hex(0xe0a046),
    field: hex(0x0b0d12),
};

pub const LIGHT: Palette = Palette {
    canvas: hex(0xf6f7f9),
    side: hex(0xffffff),
    surface: hex(0xffffff),
    raised: hex(0xf1f3f6),
    line: hex(0xe5e7eb),
    line_soft: hex(0xeceef1),
    ink: hex(0x111827),
    muted: hex(0x6b7280),
    brand: BRAND,
    brand_strong: hex(0x0a6fb3),
    success: hex(0x15803d),
    danger: hex(0xdc2626),
    warning: hex(0xb45309),
    field: hex(0xf6f7f9),
};

pub fn pal(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Brand,
    Success,
    Warning,
    Danger,
    Neutral,
}

impl Tone {
    pub fn color(self, p: &Palette) -> Color32 {
        match self {
            Tone::Brand => p.brand_strong,
            Tone::Success => p.success,
            Tone::Warning => p.warning,
            Tone::Danger => p.danger,
            Tone::Neutral => p.muted,
        }
    }
}

/// How a status from the panel reads: does it need attention?
pub fn status_tone(status: &str) -> Tone {
    match status {
        "ACTIVE" | "ANSWERED" | "PAID" => Tone::Success,
        "OPEN" | "IN_PROGRESS" => Tone::Brand,
        "PENDING" | "CUSTOMER_REPLY" | "UNPAID" | "SUSPENDED" | "COLLECTIONS" => Tone::Warning,
        "FRAUD" | "TERMINATED" => Tone::Danger,
        _ => Tone::Neutral,
    }
}

// --- Setup -------------------------------------------------------------------------------

fn system_font(name: &str) -> Option<Vec<u8>> {
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    std::fs::read(dir.join("Fonts").join(name)).ok()
}

pub const BOLD: &str = "bold";

pub fn install(ctx: &egui::Context) {
    // Segoe UI from Windows (not shipped with the app); egui's own fonts stay as the
    // fallback for anything it lacks, then Phosphor for icons.
    let mut fonts = FontDefinitions::default();
    let mut bold_family = Vec::new();
    if let Some(regular) = system_font("segoeui.ttf") {
        fonts.font_data.insert("segoe".into(), FontData::from_owned(regular).into());
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    if let Some(semibold) = system_font("seguisb.ttf") {
        fonts.font_data.insert("segoe-semibold".into(), FontData::from_owned(semibold).into());
        bold_family.push("segoe-semibold".to_string());
    }
    bold_family.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name(BOLD.into()), bold_family);
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // Icons inside bold text too.
    if let Some(f) = fonts.families.get_mut(&FontFamily::Name(BOLD.into())) {
        f.push("phosphor".into());
    }
    ctx.set_fonts(fonts);

    ctx.set_theme(ThemePreference::System);
    for (theme, p) in [(Theme::Dark, &DARK), (Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |style| {
            style.text_styles = [
                (TextStyle::Heading, FontId::new(20.0, FontFamily::Name(BOLD.into()))),
                (TextStyle::Body, FontId::proportional(14.0)),
                (TextStyle::Button, FontId::proportional(14.0)),
                (TextStyle::Small, FontId::proportional(12.0)),
                (TextStyle::Monospace, FontId::monospace(13.0)),
            ]
            .into();
            style.interaction.selectable_labels = false;
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(12.0, 6.0);
            style.spacing.interact_size.y = 30.0;
            style.spacing.combo_width = 140.0;

            let v = &mut style.visuals;
            let radius = CornerRadius::same(8);
            v.panel_fill = p.canvas;
            v.window_fill = p.surface;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.window_corner_radius = CornerRadius::same(12);
            v.menu_corner_radius = CornerRadius::same(10);
            v.extreme_bg_color = p.field;
            v.text_edit_bg_color = Some(p.field);
            v.faint_bg_color = p.raised;
            v.hyperlink_color = p.brand_strong;
            v.warn_fg_color = p.warning;
            v.error_fg_color = p.danger;
            v.weak_text_color = Some(p.muted);
            v.selection.bg_fill = p.brand.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, p.brand_strong);

            let w = &mut v.widgets;
            w.noninteractive.bg_fill = p.surface;
            w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
            w.noninteractive.fg_stroke = Stroke::new(1.0, p.ink);
            w.noninteractive.corner_radius = radius;
            for (state, fill, stroke) in [
                (&mut w.inactive, p.raised, p.line),
                (&mut w.hovered, p.raised, p.brand.gamma_multiply(0.7)),
                (&mut w.active, p.raised, p.brand),
                (&mut w.open, p.raised, p.brand),
            ] {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::new(1.0, stroke);
                state.fg_stroke = Stroke::new(1.0, p.ink);
                state.corner_radius = radius;
                state.expansion = 0.0;
            }
        });
    }
}

/// The robot logo, from assets/icon.png.
pub fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok()?;
    let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    Some(ctx.load_texture("logo", image, egui::TextureOptions::NEAREST))
}

// --- Building blocks ---------------------------------------------------------------------

pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name(BOLD.into()))
}

pub fn title(ui: &mut Ui, text: &str) {
    ui.label(bold(text).size(20.0).color(pal(ui).ink));
}

pub fn muted(ui: &mut Ui, text: impl Into<String>) -> Response {
    let c = pal(ui).muted;
    ui.label(RichText::new(text).color(c))
}

pub fn small(ui: &mut Ui, text: impl Into<String>) -> Response {
    let c = pal(ui).muted;
    ui.label(RichText::new(text).size(12.0).color(c))
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::same(14)).show(ui, add).inner
}

/// A rounded status tag, drawn at its own size whatever the layout around it.
pub fn pill(ui: &mut Ui, text: &str, tone: Tone) -> Response {
    let c = tone.color(pal(ui));
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), c);
    let size = vec2(galley.size().x + 16.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 10, c.gamma_multiply(0.16));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, c);
    resp
}

pub fn status_pill(ui: &mut Ui, status: &str) -> Response {
    pill(ui, &status_label(status), status_tone(status))
}

pub fn status_label(status: &str) -> String {
    let mut s = status.to_lowercase().replace('_', " ");
    if let Some(first) = s.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    s
}

/// The main action on a screen: logo blue.
pub fn primary(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Button::new(bold(text).color(Color32::WHITE)).fill(BRAND).stroke(Stroke::NONE).min_size(vec2(0.0, 32.0)))
}

pub fn danger(ui: &mut Ui, text: impl Into<String>) -> Response {
    let c = pal(ui).danger;
    ui.add(egui::Button::new(RichText::new(text).color(c)).fill(c.gamma_multiply(0.12)).stroke(Stroke::new(1.0, c.gamma_multiply(0.5))).min_size(vec2(0.0, 32.0)))
}

pub fn button(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Button::new(text.into()).min_size(vec2(0.0, 32.0)))
}

/// Initials in a circle.
pub fn avatar(ui: &mut Ui, name: &str, size: f32, staff: bool) -> Response {
    let p = pal(ui);
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let (fill, fg) = if staff { (p.brand_strong.gamma_multiply(0.9), Color32::WHITE) } else { (p.line, p.ink) };
    let fill = if staff && !ui.visuals().dark_mode { hex(0x0a6fb3) } else { fill };
    ui.painter().circle_filled(rect.center(), size / 2.0, fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, initials, FontId::new(size * 0.4, FontFamily::Name(BOLD.into())), fg);
    resp
}

/// A label above a value, for detail panels.
pub fn field(ui: &mut Ui, label: &str, value: impl Into<String>) {
    let value = value.into();
    ui.vertical(|ui| {
        ui.set_width(140.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        small(ui, label);
        let text = if value.is_empty() { RichText::new("—").color(pal(ui).muted) } else { RichText::new(value) };
        ui.add(egui::Label::new(text).truncate());
    });
}

/// A row of choices that look like one segmented control.
pub fn segments<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let p = pal(ui);
    let mut changed = false;
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(8).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (option, label) in options {
                let on = *value == *option;
                let text = if on { RichText::new(*label).color(Color32::WHITE) } else { RichText::new(*label).color(p.muted) };
                let b = egui::Button::new(text).fill(if on { BRAND } else { Color32::TRANSPARENT }).stroke(Stroke::NONE).corner_radius(6).min_size(vec2(0.0, 26.0));
                if ui.add(b).clicked() && !on {
                    *value = *option;
                    changed = true;
                }
            }
        });
    });
    changed
}

/// One cell of a list row.
pub enum Cell {
    Text(String),
    Muted(String),
    /// A bold first line with a muted second line.
    Two(String, String),
    Status(String),
    Pill(String, Tone),
}

/// Column widths as shares of the row's width.
pub struct Columns<'a>(pub &'a [f32]);

const ROW_PAD: f32 = 12.0;

fn column_rects(rect: egui::Rect, cols: &Columns) -> Vec<egui::Rect> {
    let total: f32 = cols.0.iter().sum();
    let width = rect.width() - ROW_PAD * 2.0;
    let mut x = rect.left() + ROW_PAD;
    cols.0
        .iter()
        .map(|share| {
            let w = width * share / total;
            let r = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(x + w - 8.0, rect.bottom()));
            x += w;
            r
        })
        .collect()
}

pub fn header_row(ui: &mut Ui, cols: &Columns, labels: &[&str]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let p = pal(ui);
    for (r, label) in column_rects(rect, cols).into_iter().zip(labels) {
        ui.painter().text(egui::pos2(r.left(), r.center().y), Align2::LEFT_CENTER, *label, FontId::proportional(12.0), p.muted);
    }
    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.line));
}

/// A clickable list row; returns its response (check `.clicked()`).
pub fn row(ui: &mut Ui, cols: &Columns, cells: Vec<Cell>, selected: bool, last: bool) -> Response {
    let p = pal(ui);
    let two_line = cells.iter().any(|c| matches!(c, Cell::Two(..)));
    let height = if two_line { 52.0 } else { 40.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter().rect_filled(rect, 0, p.brand.gamma_multiply(0.14));
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0, p.raised);
    }
    if !last {
        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.line_soft));
    }
    for (r, cell) in column_rects(rect, cols).into_iter().zip(cells) {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)));
        child.set_clip_rect(r.intersect(ui.clip_rect()));
        match cell {
            Cell::Text(t) => {
                child.add(egui::Label::new(RichText::new(t).color(p.ink)).truncate());
            }
            Cell::Muted(t) => {
                child.add(egui::Label::new(RichText::new(t).color(p.muted)).truncate());
            }
            Cell::Two(a, b) if b.is_empty() => {
                child.add(egui::Label::new(bold(a).color(p.ink)).truncate());
            }
            Cell::Two(a, b) => {
                child.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add_space((r.height() - 36.0) / 2.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(egui::Label::new(bold(a).color(p.ink)).truncate());
                    ui.add(egui::Label::new(RichText::new(b).size(12.0).color(p.muted)).truncate());
                });
            }
            Cell::Status(s) => {
                status_pill(&mut child, &s);
            }
            Cell::Pill(t, tone) => {
                pill(&mut child, &t, tone);
            }
        }
    }
    resp
}

/// The tick box in a row's first column (for bulk actions), drawn on top of the row so it
/// takes its own clicks. True when it was toggled.
pub fn row_check(ui: &mut Ui, row: &Response, checked: bool) -> bool {
    let rect = egui::Rect::from_center_size(egui::pos2(row.rect.left() + ROW_PAD + 9.0, row.rect.center().y), vec2(18.0, 18.0));
    let mut value = checked;
    ui.put(rect, egui::Checkbox::without_text(&mut value)).changed()
}

/// A header row whose first column is a "select all" tick box. True when it was toggled.
pub fn header_row_check(ui: &mut Ui, cols: &Columns, labels: &[&str], all: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let p = pal(ui);
    for (r, label) in column_rects(rect, cols).into_iter().zip(labels) {
        ui.painter().text(egui::pos2(r.left(), r.center().y), Align2::LEFT_CENTER, *label, FontId::proportional(12.0), p.muted);
    }
    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.line));
    let mut value = all;
    let check = egui::Rect::from_center_size(egui::pos2(rect.left() + ROW_PAD + 9.0, rect.center().y), vec2(18.0, 18.0));
    ui.put(check, egui::Checkbox::without_text(&mut value)).on_hover_text(if all { "Clear" } else { "Select all shown" }).changed()
}

/// A list of rows inside a card, with a tick-box header for bulk actions.
pub fn table_check(ui: &mut Ui, cols: &Columns, labels: &[&str], all: bool, rows: impl FnOnce(&mut Ui)) -> bool {
    let p = pal(ui);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(0, 2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let toggled = header_row_check(ui, cols, labels, all);
            rows(ui);
            toggled
        })
        .inner
}

/// A list of rows inside a card, with a header.
pub fn table(ui: &mut Ui, cols: &Columns, labels: &[&str], rows: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(0, 2)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        header_row(ui, cols, labels);
        rows(ui);
    });
}

/// A message shown where a list would be.
pub fn empty(ui: &mut Ui, icon_text: &str, text: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        let p = pal(ui);
        ui.label(RichText::new(icon_text).size(32.0).color(p.muted));
        ui.label(RichText::new(text).color(p.muted));
    });
}

/// Section heading inside a detail panel.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    let c = pal(ui).muted;
    ui.label(bold(text.to_uppercase()).size(11.0).color(c));
}
