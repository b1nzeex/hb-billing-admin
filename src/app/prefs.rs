//! App settings (the gear in the sidebar): which notifications, when, and with what sound;
//! the taskbar badge; the tray; keyboard shortcuts; the version and updates.

use std::sync::atomic::Ordering;

use eframe::egui::{self, Frame, Margin, RichText, Stroke, vec2};

use super::{Action, Msg, Session};
use crate::desktop::{self, Rules};
use crate::install;
use crate::store::{self, Settings};
use crate::theme::{self, icon, pal};

const SHORTCUTS: [(&str, &str); 6] = [
    ("Ctrl+K", "Search everything"),
    ("Ctrl+1 to 6", "Switch tabs"),
    ("Ctrl+Enter", "Send the reply or note"),
    ("Esc", "Close the open panel, form or search"),
    ("F5", "Refresh"),
    ("Ctrl+F", "Search (same as Ctrl+K)"),
];

impl Session {
    pub(super) fn prefs_ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, watcher: &desktop::Watcher) {
        if !self.prefs_open {
            return;
        }
        let p = pal(ui);
        let mut changed = false;
        let resp = egui::Modal::new(egui::Id::NULL.with("prefs"))
            .frame(Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::same(22)))
            .show(ui.ctx(), |ui| {
                ui.set_width(460.0);
                ui.horizontal(|ui| {
                    ui.label(theme::bold(format!("{}  Settings", icon::GEAR)).size(17.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new(icon::X).color(p.muted)).frame(false)).clicked() {
                            self.prefs_open = false;
                        }
                    });
                });
                // As tall as the window allows, so nothing is cut off on a small screen.
                let height = (ui.ctx().content_rect().height() - 180.0).clamp(240.0, 640.0);
                egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height.min(560.0)).auto_shrink([false, true]).show(ui, |ui| {
                    theme::section(ui, "Notifications");
                    changed |= ui.checkbox(&mut settings.notifications, "Show Windows notifications").changed();
                    ui.add_enabled_ui(settings.notifications, |ui| {
                        ui.indent("types", |ui| {
                            changed |= ui.checkbox(&mut settings.notify_tickets, "New tickets").changed();
                            changed |= ui.checkbox(&mut settings.notify_replies, "Client replies").changed();
                            changed |= ui.checkbox(&mut settings.notify_orders, "Orders held for review").changed();
                            changed |= ui.checkbox(&mut settings.notify_jobs, "New remote hands jobs").changed();
                            ui.add_space(4.0);
                            let mine = if self.my_departments.is_empty() { "Only my departments (you're in every department)" } else { "Only tickets in my departments" };
                            changed |= ui.checkbox(&mut settings.only_my_departments, mine).changed();
                            changed |= ui.checkbox(&mut settings.only_high_priority, "Only high-priority tickets").changed();
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                changed |= ui.checkbox(&mut settings.quiet_hours, "Quiet hours from").changed();
                                changed |= ui.add(egui::DragValue::new(&mut settings.quiet_from).range(0..=23).suffix(":00")).changed();
                                ui.label("to");
                                changed |= ui.add(egui::DragValue::new(&mut settings.quiet_to).range(0..=23).suffix(":00")).changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label(format!("{}  Sound", icon::SPEAKER_HIGH));
                                let label = match settings.sound.as_str() {
                                    "all" => "For every notification",
                                    "off" => "Off",
                                    _ => "Only urgent (high priority, held orders)",
                                };
                                egui::ComboBox::from_id_salt("sound").selected_text(label).width(260.0).show_ui(ui, |ui| {
                                    for (v, l) in [("urgent", "Only urgent (high priority, held orders)"), ("all", "For every notification"), ("off", "Off")] {
                                        changed |= ui.selectable_value(&mut settings.sound, v.to_string(), l).changed();
                                    }
                                });
                            });
                            if theme::button(ui, format!("{}  Send a test notification", icon::BELL)).clicked() {
                                desktop::toast("Hosting Bot Admin", "Notifications are working.", None, settings.sound != "off");
                            }
                        });
                    });

                    theme::section(ui, "Appearance");
                    let mut look = match settings.theme.as_str() {
                        "dark" => "dark",
                        "light" => "light",
                        _ => "system",
                    };
                    if theme::segments(ui, &mut look, &[("system", "As Windows"), ("dark", "Dark"), ("light", "Light")]) {
                        settings.theme = look.to_string();
                        super::remember::apply_theme(ui.ctx(), look);
                        store::save_settings(settings);
                    }

                    theme::section(ui, "This computer");
                    self.install_section(ui, settings);

                    theme::section(ui, "Taskbar and tray");
                    changed |= ui.checkbox(&mut settings.taskbar_badge, "Show how many things are waiting on the taskbar icon").changed();
                    changed |= ui.checkbox(&mut settings.close_to_tray, "Keep running in the tray when the window is closed").changed();

                    theme::section(ui, "Keyboard shortcuts");
                    egui::Grid::new("shortcut-list").num_columns(2).spacing(vec2(16.0, 6.0)).show(ui, |ui| {
                        for (keys, what) in SHORTCUTS {
                            Frame::new().fill(p.raised).stroke(Stroke::new(1.0, p.line)).corner_radius(5).inner_margin(Margin::symmetric(6, 2)).show(ui, |ui| {
                                ui.label(RichText::new(keys).monospace().size(12.0));
                            });
                            ui.label(RichText::new(what).color(p.muted));
                            ui.end_row();
                        }
                    });

                    theme::section(ui, "About");
                    ui.horizontal(|ui| {
                        theme::muted(ui, format!("Hosting Bot Admin {}", env!("CARGO_PKG_VERSION")));
                        if theme::button(ui, "Check for updates").clicked() {
                            self.notice = None;
                            self.check_for_update();
                            self.update_checked_by_hand = true;
                        }
                    });
                });
            });
        if resp.should_close() {
            self.prefs_open = false;
        }
        if changed {
            store::save_settings(settings);
            self.apply_rules(settings, watcher);
        }
    }

    /// Hands the notification settings to the watcher thread.
    pub(super) fn apply_rules(&self, settings: &Settings, watcher: &desktop::Watcher) {
        watcher.enabled.store(settings.notifications, Ordering::Relaxed);
        if let Ok(mut r) = watcher.rules.lock() {
            *r = Rules::from(settings, &self.my_departments);
        }
    }
}

/// What installing, uninstalling or a Startup change came to.
#[derive(Debug)]
pub enum SetUp {
    Installed(std::path::PathBuf),
    Startup(bool),
    Uninstalled,
}

impl Session {
    fn install(&mut self) {
        self.setup_busy = true;
        let startup = self.install_startup;
        self.jobs.run(move || Msg::SetUp(install::install(startup).map(SetUp::Installed)));
    }

    /// Install, Startup and uninstall, in the settings window.
    fn install_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        let p = pal(ui);
        if self.setup_busy {
            ui.horizontal(|ui| {
                ui.spinner();
                theme::muted(ui, "Working on it…");
            });
            return;
        }
        let dir = install::dir().map(|d| d.display().to_string()).unwrap_or_default();
        if install::running_installed() {
            ui.label(RichText::new(format!("{}  Installed for you, in the Start menu.", icon::CHECK)).color(p.success));
            theme::small(ui, &dir);
            let mut startup = install::starts_with_windows();
            if ui.checkbox(&mut startup, "Start with Windows (in the tray, so notifications come from login)").changed() {
                self.setup_busy = true;
                self.jobs.run(move || Msg::SetUp(install::set_start_with_windows(startup).map(|_| SetUp::Startup(startup))));
            }
            if theme::danger(ui, "Uninstall").clicked() {
                self.confirm(
                    "Uninstall Hosting Bot Admin?",
                    "It's removed from the Start menu, Startup and this PC, and closes. Your sign-in and settings stay, so installing again picks up where you left off.",
                    "Uninstall",
                    true,
                    Action::Uninstall,
                );
                self.prefs_open = false;
            }
        } else {
            if install::is_installed() {
                theme::muted(ui, "Hosting Bot Admin is installed, but this is a different copy (a download or a build).");
            } else {
                theme::muted(ui, "Install it to find it in the Start menu and keep it up to date. No admin rights needed.");
            }
            ui.checkbox(&mut self.install_startup, "Start with Windows");
            ui.horizontal(|ui| {
                let label = if install::is_installed() { "Install this copy over it" } else { "Install on this PC" };
                if theme::primary(ui, format!("{}  {label}", icon::DOWNLOAD_SIMPLE)).clicked() {
                    settings.install_offer_dismissed = true;
                    store::save_settings(settings);
                    self.install();
                }
                if install::is_installed() && theme::danger(ui, "Uninstall").clicked() {
                    self.confirm("Uninstall Hosting Bot Admin?", "The installed copy is removed from the Start menu, Startup and this PC.", "Uninstall", true, Action::Uninstall);
                    self.prefs_open = false;
                }
            });
        }
    }

    /// The offer to install, until it's taken or put off.
    pub(super) fn install_banner(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        if settings.install_offer_dismissed || install::running_installed() || install::is_installed() {
            return;
        }
        let p = pal(ui);
        egui::Panel::top("install-offer").frame(Frame::new().fill(p.canvas).inner_margin(Margin { left: 20, right: 20, top: 12, bottom: 0 })).show(ui, |ui| {
            Frame::new().fill(p.brand.gamma_multiply(0.12)).stroke(Stroke::new(1.0, p.brand.gamma_multiply(0.4))).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}  Install Hosting Bot Admin on this PC", icon::DOWNLOAD_SIMPLE)).color(p.brand_strong));
                    theme::small(ui, "Find it in the Start menu and start it with Windows. No admin rights needed.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.setup_busy {
                            ui.spinner();
                            return;
                        }
                        if theme::primary(ui, "Install").clicked() {
                            settings.install_offer_dismissed = true;
                            store::save_settings(settings);
                            self.install();
                        }
                        if ui.add(egui::Button::new(RichText::new("Not now").color(p.muted)).frame(false)).on_hover_text("You can install it later from Settings").clicked() {
                            settings.install_offer_dismissed = true;
                            store::save_settings(settings);
                        }
                    });
                });
            });
        });
    }

    pub(super) fn set_up_done(&mut self, r: Result<SetUp, String>) {
        self.setup_busy = false;
        match r {
            Ok(SetUp::Installed(path)) => {
                if install::running_installed() {
                    self.done("Added to the Start menu");
                } else {
                    // Carry on from the installed copy; this one steps aside.
                    match std::process::Command::new(&path).arg(desktop::TAKEOVER).spawn() {
                        Ok(_) => std::process::exit(0),
                        Err(e) => self.error = Some(format!("Installed, but couldn't start it: {e}. Open it from the Start menu.")),
                    }
                }
            }
            Ok(SetUp::Startup(on)) => self.done(if on { "Starts with Windows" } else { "No longer starts with Windows" }),
            Ok(SetUp::Uninstalled) => {
                if install::running_installed() {
                    std::process::exit(0);
                }
                self.done("Uninstalled");
            }
            Err(e) => self.error = Some(e),
        }
    }
}
