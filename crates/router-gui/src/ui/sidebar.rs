use crate::app::{RouterApp, UiEvent};
use egui::{Color32, RichText};

pub fn render_header(app: &mut RouterApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if let Some(tex) = &app.logo_texture {
            ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(22.0, 22.0)));
        }
        ui.heading("Chrome Profiles");
        ui.add_space(8.0);

        if app.daemon_connected {
            if app.daemon_status.tun_running {
                ui.colored_label(Color32::from_rgb(39, 174, 96), "● Proxy Ready");
                if ui.small_button("Stop").clicked() {
                    app.send_event(UiEvent::StopTun);
                }
            } else {
                ui.colored_label(Color32::from_rgb(230, 145, 0), "● Standby");
                if ui.small_button("Enable Proxy").clicked() {
                    app.send_event(UiEvent::StartTun);
                }
                if ui.small_button("Quit Daemon").clicked() {
                    app.send_event(UiEvent::QuitDaemon);
                }
            }
        } else {
            ui.label(
                RichText::new("○ Local Only")
                    .size(12.5)
                    .color(ui.visuals().weak_text_color()),
            );
            let label = if app.starting_daemon {
                "Starting..."
            } else {
                "Start Daemon"
            };
            if ui
                .add_enabled(!app.starting_daemon, egui::Button::new(label).small())
                .on_hover_text("Prompt for administrator privileges to start OS-level proxy routing")
                .clicked()
            {
                app.send_event(UiEvent::StartDaemon);
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let logs_label = if app.show_logs { "Hide Logs" } else { "Logs" };
            if ui.selectable_label(app.show_logs, logs_label).clicked() {
                app.show_logs = !app.show_logs;
            }

            if ui.button("+ New Profile").clicked() {
                app.open_new_profile_modal();
            }

            ui.add(
                egui::TextEdit::singleline(&mut app.search_query)
                    .hint_text("Search...")
                    .desired_width(170.0),
            );
        });
    });
}
