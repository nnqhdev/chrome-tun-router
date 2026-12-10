use crate::app::{RouterApp, UiEvent};
use egui::{Color32, RichText};
use shared::{Ipv6Mode, ProxyKind};
use uuid::Uuid;

pub fn render_profile_list(app: &mut RouterApp, ui: &mut egui::Ui) {
    if app.profiles.is_empty() {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No Chrome profiles yet")
                    .size(16.0)
                    .color(ui.visuals().weak_text_color()),
            );
            ui.add_space(10.0);
            if ui.button("+ New Profile").clicked() {
                app.open_new_profile_modal();
            }
        });
        return;
    }

    let query = app.search_query.trim().to_ascii_lowercase();
    let profile_ids: Vec<Uuid> = app
        .profiles
        .iter()
        .filter(|p| {
            query.is_empty()
                || p.name.to_ascii_lowercase().contains(&query)
                || p.proxy.host.to_ascii_lowercase().contains(&query)
                || p.notes.to_ascii_lowercase().contains(&query)
        })
        .map(|p| p.id)
        .collect();

    if profile_ids.is_empty() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No matching profiles")
                    .size(14.0)
                    .color(ui.visuals().weak_text_color()),
            );
        });
        return;
    }

    let mut action_launch: Option<Uuid> = None;
    let mut action_stop: Option<Uuid> = None;
    let mut action_test: Option<Uuid> = None;
    let mut action_edit: Option<Uuid> = None;
    let mut action_delete: Option<Uuid> = None;
    let mut action_cycle_ipv6: Option<Uuid> = None;

    let dark_mode = ui.visuals().dark_mode;
    let card_fill = ui.visuals().faint_bg_color;
    let card_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let weak_color = ui.visuals().weak_text_color();

    egui::ScrollArea::vertical().show(ui, |ui| {
        for id in profile_ids {
            let Some(profile) = app.profiles.iter().find(|p| p.id == id) else {
                continue;
            };
            let is_running = app.running_children.contains_key(&id);
            let test_res = app.proxy_test_results.get(&id).cloned();

            egui::Frame::NONE
                .fill(card_fill)
                .stroke(card_stroke)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Left: 2-line profile summary
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(RichText::new(&profile.name).size(15.0));

                                let (badge_bg, badge_fg, kind_text) = match (profile.proxy.kind, dark_mode) {
                                    (ProxyKind::Socks5, true) => (
                                        Color32::from_rgb(30, 75, 120),
                                        Color32::from_rgb(165, 220, 255),
                                        "SOCKS5",
                                    ),
                                    (ProxyKind::Socks5, false) => (
                                        Color32::from_rgb(220, 236, 255),
                                        Color32::from_rgb(20, 75, 145),
                                        "SOCKS5",
                                    ),
                                    (ProxyKind::Http, true) => (
                                        Color32::from_rgb(95, 65, 25),
                                        Color32::from_rgb(255, 210, 145),
                                        "HTTP",
                                    ),
                                    (ProxyKind::Http, false) => (
                                        Color32::from_rgb(255, 240, 212),
                                        Color32::from_rgb(145, 85, 10),
                                        "HTTP",
                                    ),
                                    (ProxyKind::Direct, true) => (
                                        Color32::from_rgb(55, 62, 70),
                                        Color32::from_gray(215),
                                        "Direct",
                                    ),
                                    (ProxyKind::Direct, false) => (
                                        Color32::from_gray(232),
                                        Color32::from_gray(75),
                                        "Direct",
                                    ),
                                };

                                egui::Frame::NONE
                                    .fill(badge_bg)
                                    .corner_radius(4.0)
                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(kind_text).size(11.0).color(badge_fg));
                                    });

                                if profile.proxy.kind != ProxyKind::Direct {
                                    let mode = profile.proxy.ipv6_mode;
                                    let hover = match mode {
                                        Ipv6Mode::Block => {
                                            "IPv6 blocked for this profile (click to switch to Direct)"
                                        }
                                        Ipv6Mode::Direct => {
                                            "IPv6 goes direct via host network (click to switch to Proxy)"
                                        }
                                        Ipv6Mode::Proxy => {
                                            "IPv6 tunneled through proxy (click to switch to Block)"
                                        }
                                    };
                                    if ui
                                        .small_button(mode.label())
                                        .on_hover_text(hover)
                                        .clicked()
                                    {
                                        action_cycle_ipv6 = Some(id);
                                    }
                                }

                                if is_running {
                                    ui.label(
                                        RichText::new("● Running")
                                            .size(11.5)
                                            .color(Color32::from_rgb(39, 174, 96)),
                                    );
                                }
                            });

                            ui.add_space(2.0);
                            let endpoint = if profile.proxy.kind == ProxyKind::Direct {
                                "No proxy".to_string()
                            } else {
                                profile.proxy.display_masked()
                            };
                            let subtitle = if profile.notes.trim().is_empty() {
                                endpoint
                            } else {
                                format!("{endpoint}  —  {}", profile.notes.trim())
                            };
                            ui.label(RichText::new(subtitle).size(12.0).color(weak_color));

                            if let Some(tr) = test_res {
                                let color = if tr.ok {
                                    Color32::from_rgb(39, 174, 96)
                                } else {
                                    Color32::from_rgb(220, 60, 50)
                                };
                                let summary = if tr.ok {
                                    match &tr.exit_ip {
                                        Some(ip) => format!("OK · {} ms · IP {ip}", tr.latency_ms),
                                        None => format!("OK · {} ms", tr.latency_ms),
                                    }
                                } else {
                                    format!("Failed · {}", tr.detail)
                                };
                                ui.label(RichText::new(summary).size(11.5).color(color));
                            }
                        });

                        // Right: clean action buttons
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Delete").clicked() {
                                action_delete = Some(id);
                            }
                            if ui.button("Edit").clicked() {
                                action_edit = Some(id);
                            }
                            if profile.proxy.kind != ProxyKind::Direct && ui.button("Test").clicked() {
                                action_test = Some(id);
                            }
                            if is_running {
                                if ui.button("Stop").clicked() {
                                    action_stop = Some(id);
                                }
                            } else if ui.button("Open").clicked() {
                                action_launch = Some(id);
                            }
                        });
                    });
                });
            ui.add_space(6.0);
        }
    });

    if let Some(id) = action_launch {
        app.launch_profile(id);
    }
    if let Some(id) = action_stop {
        app.stop_profile(id);
    }
    if let Some(id) = action_test {
        app.send_event(UiEvent::TestProxy(id));
    }
    if let Some(id) = action_edit {
        app.open_edit_profile_modal(id);
    }
    if let Some(id) = action_delete {
        app.delete_profile(id);
    }
    if let Some(id) = action_cycle_ipv6 {
        app.cycle_profile_ipv6(id);
    }
}
