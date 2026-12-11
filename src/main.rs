// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app;
mod art;
mod desktop;
mod install;
mod store;
mod theme;
mod titlebar;
mod update;

fn main() -> eframe::Result {
    // The copy an update replaced, now that it's no longer running.
    update::clean_up();
    // Already running: that copy shows its window, and this one stops here.
    if !desktop::claim_single_instance() {
        return Ok(());
    }
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Hosting Bot Admin")
        .with_inner_size([1240.0, 780.0])
        .with_min_inner_size([900.0, 560.0])
        // The app draws its own title bar (titlebar.rs).
        .with_decorations(false)
        .with_resizable(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("billing-admin", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
