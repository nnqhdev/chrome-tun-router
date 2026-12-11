use crate::app::{RouterApp, UiEvent};
use crate::i18n::{t, Lang};
use crate::ui::import_modal::ImportDraft;
use egui::{Color32, RichText};
use shared::ProxyKind;
use uuid::Uuid;

pub fn render_profile_list(app: &mut RouterApp, ui: &mut egui::Ui) {
    let lang = app.lang;
    let dark_mode = ui.visuals().dark_mode;
    let accent = crate::theme::accent(dark_mode);

    if let Some((is_error, msg)) = app.status_banner.clone() {
        let (fill, stroke, text_col) = if is_error {
            if dark_mode {
                (
                    Color32::from_rgb(70, 26, 26),
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(165, 65, 60)),
                    Color32::from_rgb(255, 195, 190),
                )
            } else {
                (
                    Color32::from_rgb(254, 236, 235),
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(230, 145, 140)),
                    Color32::from_rgb(165, 35, 30),
                )
            }
        } else if dark_mode {
            (
                Color32::from_rgb(24, 68, 44),
                egui::Stroke::new(1.0_f32, Color32::from_rgb(46, 155, 92)),
                Color32::from_rgb(130, 235, 170),
            )
        } else {
            (
                Color32::from_rgb(225, 247, 234),
                egui::Stroke::new(1.0_f32, Color32::from_rgb(65, 175, 108)),
                Color32::from_rgb(20, 125, 65),
            )
        };
        let mut dismiss = false;
        egui::Frame::NONE
            .fill(fill)
            .stroke(stroke)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let left_w = (ui.available_width() - 32.0).max(160.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(left_w);
                        ui.add(
                            egui::Label::new(RichText::new(&msg).size(12.5).color(text_col)).wrap(),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            dismiss = true;
                        }
                    });
                });
            });
        ui.add_space(8.0);
        if dismiss {
            app.status_banner = None;
        }
    }

    if app.profiles.is_empty() {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(t(lang, "No Chrome profiles yet", "Chưa có hồ sơ Chrome nào"))
                    .size(16.0)
                    .color(ui.visuals().weak_text_color()),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let total_btn_w = 240.0;
                let pad = ((ui.available_width() - total_btn_w) / 2.0).max(0.0);
                ui.add_space(pad);
                let new_btn = egui::Button::new(
                    RichText::new(t(lang, "+ New Profile", "+ Hồ sơ mới")).color(Color32::WHITE),
                )
                .fill(accent);
                if ui.add(new_btn).clicked() {
                    app.import_draft = None;
                    app.open_new_profile_modal();
                }
                if ui.button(t(lang, "Import list", "Nhập danh sách")).clicked() {
                    app.modal_draft = None;
                    app.import_draft = Some(ImportDraft::new());
                }
            });
        });
        return;
    }

    let weak_color = ui.visuals().weak_text_color();
    let total_count = app.profiles.len();
    let running_count = app
        .profiles
        .iter()
        .filter(|p| app.is_profile_running(p.id))
        .count();
    let online_count = app
        .profiles
        .iter()
        .filter(|p| app.proxy_test_results.get(&p.id).is_some_and(|r| r.ok))
        .count();
    let offline_count = app
        .profiles
        .iter()
        .filter(|p| app.proxy_test_results.get(&p.id).is_some_and(|r| !r.ok))
        .count();

    ui.horizontal(|ui| {
        let total_txt = match lang {
            Lang::En => format!("{total_count} profiles"),
            Lang::Vi => format!("{total_count} hồ sơ"),
        };
        ui.label(RichText::new(total_txt).size(12.5).color(weak_color));
        ui.label(RichText::new("·").size(12.5).color(weak_color));

        let run_col = if running_count > 0 {
            Color32::from_rgb(39, 174, 96)
        } else {
            weak_color
        };
        let run_txt = match lang {
            Lang::En => format!("{running_count} running"),
            Lang::Vi => format!("{running_count} đang chạy"),
        };
        ui.label(RichText::new(run_txt).size(12.5).color(run_col));

        if online_count > 0 {
            ui.label(RichText::new("·").size(12.5).color(weak_color));
            ui.label(
                RichText::new(format!("{online_count} online"))
                    .size(12.5)
                    .color(Color32::from_rgb(39, 174, 96)),
            );
        }
        if offline_count > 0 {
            ui.label(RichText::new("·").size(12.5).color(weak_color));
            let err_col = if dark_mode {
                Color32::from_rgb(235, 95, 85)
            } else {
                Color32::from_rgb(200, 50, 45)
            };
            let off_txt = match lang {
                Lang::En => format!("{offline_count} offline"),
                Lang::Vi => format!("{offline_count} lỗi"),
            };
            ui.label(RichText::new(off_txt).size(12.5).color(err_col));
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.search_query)
                    .hint_text(t(lang, "Search profiles…", "Tìm hồ sơ…"))
                    .desired_width(200.0),
            );
        });
    });
    ui.add_space(8.0);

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
                RichText::new(t(lang, "No matching profiles", "Không tìm thấy hồ sơ phù hợp"))
                    .size(14.0)
                    .color(weak_color),
            );
        });
        return;
    }

    let mut action_launch: Option<Uuid> = None;
    let mut action_stop: Option<Uuid> = None;
    let mut action_test: Option<Uuid> = None;
    let mut action_edit: Option<Uuid> = None;
    let mut action_delete: Option<Uuid> = None;
    let mut action_confirm_delete: Option<Uuid> = None;
    let mut action_cancel_delete = false;

    let card_fill = if dark_mode {
        Color32::from_rgb(31, 41, 55)
    } else {
        Color32::WHITE
    };
    let card_stroke = ui.visuals().widgets.noninteractive.bg_stroke;

    egui::ScrollArea::vertical().show(ui, |ui| {
        for id in profile_ids {
            let is_running = app.is_profile_running(id);
            let is_testing = app.testing_profiles.contains(&id);
            let is_confirming_delete = app.pending_delete == Some(id);
            let test_res = app.proxy_test_results.get(&id).cloned();
            let runtime_stats = if app.daemon_connected {
                app.daemon_status
                    .active_profiles
                    .iter()
                    .find(|s| s.profile_id == id)
                    .cloned()
            } else {
                None
            };
            let Some(profile) = app.profiles.iter().find(|p| p.id == id) else {
                continue;
            };

            let failed_last = test_res.as_ref().is_some_and(|r| !r.ok);
            let (avatar_bg, avatar_fg) = if is_running {
                if dark_mode {
                    (Color32::from_rgb(26, 72, 46), Color32::from_rgb(130, 235, 170))
                } else {
                    (Color32::from_rgb(220, 245, 230), Color32::from_rgb(20, 125, 65))
                }
            } else if failed_last {
                if dark_mode {
                    (Color32::from_rgb(76, 30, 30), Color32::from_rgb(255, 170, 165))
                } else {
                    (Color32::from_rgb(252, 228, 226), Color32::from_rgb(175, 40, 35))
                }
            } else if dark_mode {
                (Color32::from_rgb(44, 54, 68), Color32::from_rgb(175, 205, 240))
            } else {
                (Color32::from_rgb(228, 236, 248), Color32::from_rgb(45, 85, 145))
            };
            let initials = profile_initials(&profile.name);

            egui::Frame::NONE
                .fill(card_fill)
                .stroke(card_stroke)
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Left: 36x36 monogram avatar
                        egui::Frame::NONE
                            .fill(avatar_bg)
                            .corner_radius(9.0)
                            .show(ui, |ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(36.0, 36.0),
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        ui.label(
                                            RichText::new(initials)
                                                .strong()
                                                .size(13.5)
                                                .color(avatar_fg),
                                        );
                                    },
                                );
                            });
                        ui.add_space(8.0);

                        let buttons_w = if is_confirming_delete { 170.0 } else { 200.0 };
                        let left_w = (ui.available_width() - buttons_w).max(180.0);

                        // Middle: balanced 2-line profile summary
                        ui.vertical(|ui| {
                            ui.set_max_width(left_w);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(&profile.name).strong().size(15.0));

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

                                let notes = profile.notes.trim();
                                if !notes.is_empty() {
                                    ui.label(
                                        RichText::new(format!("—  {notes}"))
                                            .size(12.0)
                                            .color(weak_color),
                                    );
                                }
                            });

                            ui.add_space(2.0);
                            if is_running {
                                let mut status =
                                    t(lang, "● Running", "● Đang chạy").to_string();
                                if let Some(st) = &runtime_stats {
                                    if st.bytes_tx > 0 || st.bytes_rx > 0 {
                                        status.push_str(&format!(
                                            "  ·  ↑ {}  ↓ {}",
                                            format_bytes(st.bytes_tx),
                                            format_bytes(st.bytes_rx)
                                        ));
                                    }
                                }
                                if let Some(tr) = &test_res {
                                    if tr.ok {
                                        if let Some(ip) = &tr.exit_ip {
                                            status.push_str(&format!("  ·  IP {ip}"));
                                        }
                                    }
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status)
                                            .size(12.0)
                                            .color(Color32::from_rgb(39, 174, 96)),
                                    )
                                    .wrap(),
                                );
                            } else if is_testing {
                                let testing_color = if dark_mode {
                                    Color32::from_rgb(75, 145, 225)
                                } else {
                                    Color32::from_rgb(25, 100, 185)
                                };
                                ui.label(
                                    RichText::new(t(lang, "○ Testing…", "○ Đang kiểm tra…"))
                                        .size(12.0)
                                        .color(testing_color),
                                );
                            } else if let Some(tr) = test_res {
                                let color = if tr.ok {
                                    Color32::from_rgb(39, 174, 96)
                                } else if dark_mode {
                                    Color32::from_rgb(235, 95, 85)
                                } else {
                                    Color32::from_rgb(205, 50, 45)
                                };
                                let summary = if tr.ok {
                                    match &tr.exit_ip {
                                        Some(ip) => {
                                            format!("● Online  ·  {} ms  ·  IP {ip}", tr.latency_ms)
                                        }
                                        None => format!("● Online  ·  {} ms", tr.latency_ms),
                                    }
                                } else {
                                    match lang {
                                        Lang::En => format!("● Offline  ·  {}", tr.detail),
                                        Lang::Vi => format!("● Lỗi  ·  {}", tr.detail),
                                    }
                                };
                                ui.add(
                                    egui::Label::new(RichText::new(summary).size(12.0).color(color))
                                        .wrap(),
                                );
                            } else if profile.proxy.kind == ProxyKind::Direct {
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "● Direct connection",
                                        "● Kết nối trực tiếp",
                                    ))
                                    .size(12.0)
                                    .color(weak_color),
                                );
                            } else {
                                ui.label(
                                    RichText::new(t(
                                        lang,
                                        "○ Not tested yet",
                                        "○ Chưa kiểm tra",
                                    ))
                                    .size(12.0)
                                    .color(weak_color),
                                );
                            }
                        });

                        // Right: compact primary action + Test + "…" overflow menu
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if is_confirming_delete {
                                let confirm_btn = egui::Button::new(
                                    RichText::new(t(lang, "Delete", "Xoá luôn"))
                                        .color(Color32::WHITE),
                                )
                                .fill(Color32::from_rgb(200, 50, 45));
                                if ui.add(confirm_btn).clicked() {
                                    action_confirm_delete = Some(id);
                                }
                                if ui.button(t(lang, "Cancel", "Huỷ")).clicked() {
                                    action_cancel_delete = true;
                                }
                            } else {
                                ui.menu_button("…", |ui| {
                                    if ui.button(t(lang, "Edit", "Sửa")).clicked() {
                                        action_edit = Some(id);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    let del_col = if dark_mode {
                                        Color32::from_rgb(240, 100, 95)
                                    } else {
                                        Color32::from_rgb(200, 45, 40)
                                    };
                                    if ui
                                        .button(
                                            RichText::new(t(lang, "Delete", "Xoá")).color(del_col),
                                        )
                                        .clicked()
                                    {
                                        action_delete = Some(id);
                                        ui.close_menu();
                                    }
                                });
                                if profile.proxy.kind != ProxyKind::Direct
                                    && ui
                                        .add_enabled(
                                            !is_testing,
                                            egui::Button::new(t(lang, "Test", "Kiểm tra")),
                                        )
                                        .clicked()
                                {
                                    action_test = Some(id);
                                }
                                if is_running {
                                    let stop_btn = egui::Button::new(t(lang, "Stop", "Dừng"))
                                        .min_size(egui::vec2(64.0, 0.0));
                                    if ui.add(stop_btn).clicked() {
                                        action_stop = Some(id);
                                    }
                                } else {
                                    let open_btn = egui::Button::new(
                                        RichText::new(t(lang, "Open", "Mở")).color(Color32::WHITE),
                                    )
                                    .fill(accent)
                                    .stroke(egui::Stroke::NONE)
                                    .min_size(egui::vec2(64.0, 0.0));
                                    if ui.add(open_btn).clicked() {
                                        action_launch = Some(id);
                                    }
                                }
                            }
                        });
                    });
                });
            ui.add_space(8.0);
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
        app.pending_delete = Some(id);
    }
    if action_cancel_delete {
        app.pending_delete = None;
    }
    if let Some(id) = action_confirm_delete {
        app.delete_profile(id);
    }
}

fn profile_initials(name: &str) -> String {
    let tokens: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let raw = match tokens.len() {
        0 => "P".to_string(),
        1 => tokens[0].chars().take(2).collect(),
        _ => {
            let mut s = String::new();
            if let Some(first) = tokens.first().and_then(|t| t.chars().next()) {
                s.push(first);
            }
            if let Some(last) = tokens.last().and_then(|t| t.chars().next()) {
                s.push(last);
            }
            s
        }
    };
    raw.to_uppercase()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if bytes >= 1024 {
        format!("{} KB", (b / KB).round() as u64)
    } else {
        format!("{bytes} B")
    }
}
