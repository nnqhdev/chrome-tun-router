use crate::app::{RouterApp, UiEvent};
use crate::i18n::{t, Lang};
use crate::ui::import_modal::ImportDraft;
use egui::{Color32, RichText};

pub fn render_header(app: &mut RouterApp, ui: &mut egui::Ui) {
    let lang = app.lang;
    let dark = ui.visuals().dark_mode;
    let accent = crate::theme::accent(dark);

    ui.horizontal(|ui| {
        if let Some(tex) = &app.logo_texture {
            ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(24.0, 24.0)));
        }
        ui.heading(t(lang, "Chrome Profiles", "Hồ sơ Chrome"));
        ui.add_space(10.0);

        if app.starting_daemon {
            let (fill, stroke, text_col) = if dark {
                (
                    Color32::from_rgb(52, 56, 64),
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(90, 96, 108)),
                    Color32::from_gray(205),
                )
            } else {
                (
                    Color32::from_rgb(238, 240, 244),
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(198, 203, 212)),
                    Color32::from_gray(80),
                )
            };
            let btn = egui::Button::new(
                RichText::new(t(lang, "○ Starting…", "○ Đang khởi động…"))
                    .size(12.5)
                    .color(text_col),
            )
            .fill(fill)
            .stroke(stroke)
            .corner_radius(12.0);
            ui.add_enabled(false, btn).on_disabled_hover_text(t(
                lang,
                "Starting proxy routing...",
                "Đang khởi động bộ định tuyến proxy...",
            ));
        } else if app.daemon_connected && app.daemon_status.tun_running {
            let (fill, stroke, text_col) = if dark {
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
            let btn = egui::Button::new(
                RichText::new(t(lang, "● Proxy: ON", "● Proxy: BẬT"))
                    .size(12.5)
                    .color(text_col),
            )
            .fill(fill)
            .stroke(stroke)
            .corner_radius(12.0);
            if ui
                .add(btn)
                .on_hover_text(t(
                    lang,
                    "Proxy routing is ON — click to turn OFF",
                    "Proxy đang BẬT — bấm để tắt",
                ))
                .clicked()
            {
                app.send_event(UiEvent::StopTun);
            }
        } else {
            let (fill, stroke, text_col) = if dark {
                (
                    Color32::from_rgb(48, 52, 58),
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(84, 90, 100)),
                    Color32::from_gray(195),
                )
            } else {
                (
                    Color32::from_rgb(240, 242, 245),
                    egui::Stroke::new(1.0_f32, Color32::from_rgb(198, 204, 214)),
                    Color32::from_gray(85),
                )
            };
            let btn = egui::Button::new(
                RichText::new(t(lang, "○ Proxy: OFF", "○ Proxy: TẮT"))
                    .size(12.5)
                    .color(text_col),
            )
            .fill(fill)
            .stroke(stroke)
            .corner_radius(12.0);
            if ui
                .add(btn)
                .on_hover_text(t(
                    lang,
                    "Proxy routing is OFF — click to turn ON",
                    "Proxy đang TẮT — bấm để bật",
                ))
                .clicked()
            {
                if app.daemon_connected {
                    app.send_event(UiEvent::StartTun);
                } else {
                    app.send_event(UiEvent::StartDaemon);
                }
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Segmented VI | EN control
            egui::Frame::NONE
                .fill(ui.visuals().faint_bg_color)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(7.0)
                .inner_margin(egui::Margin::same(2))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding = egui::vec2(8.0, 2.0);
                    ui.spacing_mut().interact_size.y = 22.0;
                    ui.horizontal(|ui| {
                        for (candidate, label) in [(Lang::Vi, "VI"), (Lang::En, "EN")] {
                            let selected = app.lang == candidate;
                            let text_color = if selected {
                                Color32::WHITE
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            let fill = if selected {
                                accent
                            } else {
                                Color32::TRANSPARENT
                            };
                            let btn = egui::Button::new(RichText::new(label).size(12.0).color(text_color))
                                .fill(fill)
                                .stroke(egui::Stroke::NONE)
                                .corner_radius(5.0);
                            if ui.add(btn).clicked() {
                                app.lang = candidate;
                            }
                        }
                    });
                });

            ui.add_space(4.0);

            let logs_label = if app.show_logs {
                t(lang, "Hide Logs", "Ẩn nhật ký")
            } else {
                t(lang, "Logs", "Nhật ký")
            };
            if ui.selectable_label(app.show_logs, logs_label).clicked() {
                app.show_logs = !app.show_logs;
            }

            ui.separator();

            let new_label = t(lang, "+ New Profile", "+ Hồ sơ mới");
            let new_tip = if cfg!(target_os = "macos") {
                "Cmd+N"
            } else {
                "Ctrl+N"
            };
            let new_btn = egui::Button::new(RichText::new(new_label).color(Color32::WHITE))
                .fill(accent)
                .stroke(egui::Stroke::NONE);
            if ui.add(new_btn).on_hover_text(new_tip).clicked() {
                app.import_draft = None;
                app.open_new_profile_modal();
            }

            let import_tip = if cfg!(target_os = "macos") {
                "Cmd+I"
            } else {
                "Ctrl+I"
            };
            if ui
                .button(t(lang, "Import", "Nhập list"))
                .on_hover_text(import_tip)
                .clicked()
            {
                app.modal_draft = None;
                app.import_draft = Some(ImportDraft::new());
            }

            let has_proxies = app
                .profiles
                .iter()
                .any(|p| p.proxy.kind != shared::ProxyKind::Direct);
            let testing_count = app.testing_profiles.len();
            let test_all_label = if testing_count > 0 {
                match lang {
                    Lang::En => format!("Testing ({testing_count})…"),
                    Lang::Vi => format!("Đang kiểm ({testing_count})…"),
                }
            } else {
                t(lang, "Test All", "Kiểm tra hết").to_string()
            };
            let test_all_hover = if has_proxies {
                t(
                    lang,
                    "Test all proxy profiles concurrently",
                    "Kiểm tra toàn bộ proxy song song",
                )
            } else {
                t(lang, "No proxy profiles to test", "Chưa có proxy nào để kiểm tra")
            };
            if ui
                .add_enabled(
                    has_proxies && testing_count == 0,
                    egui::Button::new(test_all_label),
                )
                .on_hover_text(test_all_hover)
                .on_disabled_hover_text(test_all_hover)
                .clicked()
            {
                app.send_event(UiEvent::TestAllProxies);
            }
        });
    });
}
