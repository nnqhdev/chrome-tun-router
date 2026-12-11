use crate::app::{BottomTab, RouterApp};
use crate::i18n::t;
use egui::{Color32, RichText};

pub fn render_bottom_panel(app: &mut RouterApp, ui: &mut egui::Ui) {
    let lang = app.lang;
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.bottom_tab, BottomTab::Logs, t(lang, "Live Logs", "Nhật ký"));
        ui.selectable_value(
            &mut app.bottom_tab,
            BottomTab::ProcessTree,
            t(lang, "Process Tree Inspector", "Tiến trình"),
        );
        if app.bottom_tab == BottomTab::Logs {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(t(lang, "Clear GUI Logs", "Xoá log")).clicked() {
                    app.gui_logs.clear();
                }
            });
        }
    });
    ui.separator();

    match app.bottom_tab {
        BottomTab::Logs => {
            let dark = ui.visuals().dark_mode;
            let info_gui_color = ui.visuals().text_color();
            let info_daemon_color = if dark {
                Color32::from_rgb(155, 200, 230)
            } else {
                Color32::from_rgb(20, 95, 165)
            };
            let warn_color = if dark {
                Color32::from_rgb(241, 196, 15)
            } else {
                Color32::from_rgb(175, 115, 0)
            };
            let err_color = if dark {
                Color32::from_rgb(231, 76, 60)
            } else {
                Color32::from_rgb(190, 40, 35)
            };

            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for entry in &app.gui_logs {
                        let color = match entry.level.as_str() {
                            "ERROR" => err_color,
                            "WARN" => warn_color,
                            _ => info_gui_color,
                        };
                        ui.label(
                            RichText::new(format!("[GUI {}] {}", entry.level, entry.message))
                                .monospace()
                                .size(11.5)
                                .color(color),
                        );
                    }
                    for entry in &app.daemon_status.recent_logs {
                        let color = match entry.level.as_str() {
                            "ERROR" => err_color,
                            "WARN" => warn_color,
                            _ => info_daemon_color,
                        };
                        ui.label(
                            RichText::new(format!("[DAEMON {}] {}", entry.level, entry.message))
                                .monospace()
                                .size(11.5)
                                .color(color),
                        );
                    }
                });
        }
        BottomTab::ProcessTree => {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if app.daemon_status.active_profiles.is_empty() {
                    ui.label(
                        RichText::new(t(
                            lang,
                            "No active profiles registered with the daemon.",
                            "Chưa có hồ sơ nào đang chạy qua daemon.",
                        ))
                        .color(ui.visuals().weak_text_color()),
                    );
                    return;
                }
                for st in &app.daemon_status.active_profiles {
                    let pids_str: Vec<String> =
                        st.tracked_pids.iter().map(|p| p.to_string()).collect();
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&st.profile_name);
                        ui.label(format!("root={} ->", st.root_pid));
                        ui.code(pids_str.join(", "));
                    });
                }
            });
        }
    }
}
