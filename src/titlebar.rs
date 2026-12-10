//! The window has no Windows frame (see main.rs), so this draws its own title bar and
//! gives back what the frame did: dragging to move (with snapping), double-click to
//! maximise, the minimise/maximise/close buttons, and resizing from the edges.

use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Rect, ResizeDirection, Sense, Stroke, Ui, ViewportCommand, vec2};

use crate::theme::{self, icon, pal};

pub const HEIGHT: f32 = 40.0;
pub const BRAND_WIDTH: f32 = 180.0;
const BUTTON_WIDTH: f32 = 46.0;

/// What the middle of the bar shows, filled in by the app.
pub struct Middle<'a> {
    pub page: &'a str,
    pub search: Option<&'a mut String>,
    pub online: Option<bool>,
}

pub enum Event {
    Search,
    /// The close button: the app decides between hiding to the tray and quitting.
    Close,
}

pub fn show(ui: &mut Ui, logo: Option<&egui::TextureHandle>, middle: Middle) -> Option<Event> {
    let p = pal(ui);
    let mut event = None;
    egui::Panel::top("titlebar").exact_size(HEIGHT).frame(egui::Frame::new().fill(p.side)).show(ui, |ui| {
        let bar = ui.max_rect();
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, p.line_soft));

        // Dragging anywhere that isn't a control moves the window. Made first, so the
        // controls drawn after it sit on top and take their own clicks.
        let drag = ui.interact(bar, ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.double_clicked() {
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }

        // Brand, lined up with the sidebar below it.
        let brand = Rect::from_min_size(bar.min, vec2(BRAND_WIDTH, HEIGHT));
        ui.painter().vline(brand.right(), bar.y_range(), Stroke::new(1.0, p.line_soft));
        let mut x = brand.left() + 14.0;
        if let Some(logo) = logo {
            let r = Rect::from_center_size(egui::pos2(x + 11.0, bar.center().y), vec2(22.0, 22.0));
            ui.painter().image(logo.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            x += 30.0;
        }
        ui.painter().text(egui::pos2(x, bar.center().y), Align2::LEFT_CENTER, "HOSTING BOT", FontId::new(13.0, egui::FontFamily::Name(theme::BOLD.into())), p.ink);

        // Window buttons, right to left.
        let mut right = bar.right();
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        for (glyph, kind) in [(icon::X, 0), (if maximized { icon::COPY } else { icon::SQUARE }, 1), (icon::MINUS, 2)] {
            let r = Rect::from_min_max(egui::pos2(right - BUTTON_WIDTH, bar.top()), egui::pos2(right, bar.bottom()));
            right -= BUTTON_WIDTH;
            let resp = ui.interact(r, ui.scope_id().with(("win", kind)), Sense::click());
            let close = kind == 0;
            let (fill, fg) = match (resp.hovered(), close) {
                (true, true) => (Color32::from_rgb(0xc4, 0x2b, 0x1c), Color32::WHITE),
                (true, false) => (p.raised, p.ink),
                _ => (Color32::TRANSPARENT, p.muted),
            };
            ui.painter().rect_filled(r, 0, fill);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(15.0), fg);
            let tip = ["Close", if maximized { "Restore" } else { "Maximise" }, "Minimise"][kind];
            if resp.on_hover_text(tip).clicked() {
                match kind {
                    0 => event = Some(Event::Close),
                    1 => ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                    _ => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                }
            }
        }

        // Page name, search and connection state.
        let middle_rect = Rect::from_min_max(egui::pos2(brand.right() + 16.0, bar.top()), egui::pos2(right - 12.0, bar.bottom()));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(middle_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        child.label(egui::RichText::new(middle.page).color(p.muted));
        child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(online) = middle.online {
                let (c, t) = if online { (p.success, "Connected") } else { (p.danger, "Can't reach the panel") };
                ui.label(egui::RichText::new(t).size(12.0).color(c));
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, c);
                ui.add_space(8.0);
            }
            if let Some(search) = middle.search {
                let field = ui.add(
                    egui::TextEdit::singleline(search)
                        .id(crate::app::search_field_id())
                        .hint_text(format!("{}  Search everything   Ctrl+K", icon::MAGNIFYING_GLASS))
                        .desired_width(300.0)
                        .margin(egui::Margin::symmetric(10, 5)),
                );
                // For the results popup (app/search.rs), which opens under it.
                ui.ctx().data_mut(|d| d.insert_temp(crate::app::search_rect_id(), field.rect));
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !search.trim().is_empty() {
                    event = Some(Event::Search);
                }
            }
        });
    });
    event
}

/// Invisible handles along the window's edges for resizing. Call last, over everything.
pub fn resize_edges(ctx: &egui::Context, screen: Rect) {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let t = 5.0;
    let c = 12.0;
    let (l, r, top, b) = (screen.left(), screen.right(), screen.top(), screen.bottom());
    let edges = [
        (Rect::from_min_max(egui::pos2(l + c, top), egui::pos2(r - c, top + t)), ResizeDirection::North, CursorIcon::ResizeNorth),
        (Rect::from_min_max(egui::pos2(l + c, b - t), egui::pos2(r - c, b)), ResizeDirection::South, CursorIcon::ResizeSouth),
        (Rect::from_min_max(egui::pos2(l, top + c), egui::pos2(l + t, b - c)), ResizeDirection::West, CursorIcon::ResizeWest),
        (Rect::from_min_max(egui::pos2(r - t, top + c), egui::pos2(r, b - c)), ResizeDirection::East, CursorIcon::ResizeEast),
        (Rect::from_min_max(egui::pos2(l, top), egui::pos2(l + c, top + c)), ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (Rect::from_min_max(egui::pos2(r - c, top), egui::pos2(r, top + c)), ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (Rect::from_min_max(egui::pos2(l, b - c), egui::pos2(l + c, b)), ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (Rect::from_min_max(egui::pos2(r - c, b - c), egui::pos2(r, b)), ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
    ];
    egui::Area::new(egui::Id::unique("resize-edges")).order(egui::Order::Foreground).fixed_pos(screen.min).interactable(true).show(ctx, |ui| {
        for (i, (rect, dir, cursor)) in edges.into_iter().enumerate() {
            let resp = ui.interact(rect, egui::Id::unique(("edge", i)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(cursor);
            }
            if resp.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    });
    // A hairline border, as the Windows frame would have drawn.
    let p = if ctx.theme() == egui::Theme::Dark { &theme::DARK } else { &theme::LIGHT };
    ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("border"))).rect_stroke(screen, 0, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
}
