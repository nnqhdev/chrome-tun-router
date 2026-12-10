use crate::app::{BottomTab, RouterApp};
use egui::{Color32, RichText};

pub fn render_bottom_panel(app: &mut RouterApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.bottom_tab, BottomTab::Logs, "Live Logs");
        ui.selectable_value(
            &mut app.bottom_tab,
            BottomTab::ProcessTree,
            "Process Tree Inspector",
        );
        if app.bottom_tab == BottomTab::Logs {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear GUI Logs").clicked() {
                    app.gui_logs.clear();
                }
            });
        }
    });
    ui.separator();

    match app.bottom_tab {
        BottomTab::Logs => {
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for entry in &app.gui_logs {
                        let color = match entry.level.as_str() {
                            "ERROR" => Color32::from_rgb(231, 76, 60),
                            "WARN" => Color32::from_rgb(241, 196, 15),
                            _ => Color32::from_gray(200),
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
                            "ERROR" => Color32::from_rgb(231, 76, 60),
                            "WARN" => Color32::from_rgb(241, 196, 15),
                            _ => Color32::from_rgb(155, 200, 230),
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
                        RichText::new("No active profiles registered with the daemon.")
                            .color(Color32::from_gray(150)),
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
