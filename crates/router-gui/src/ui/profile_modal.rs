use crate::app::RouterApp;
use crate::i18n::{t, Lang};
use egui::{Color32, RichText};
use shared::{parse_proxy_string, Ipv6Mode, Profile, ProxyConfig, ProxyKind};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ProfileDraft {
    pub editing_id: Option<Uuid>,
    pub name: String,
    pub notes: String,
    pub uri_paste: String,
    pub uri_error: Option<String>,
    pub uri_ok: bool,
    pub focus_done: bool,
    pub kind: ProxyKind,
    pub host: String,
    pub port_text: String,
    pub username: String,
    pub password: String,
    pub show_password: bool,
    pub udp_enabled: bool,
    pub ipv6_mode: Ipv6Mode,
    pub user_data_dir: String,
    pub chrome_override: String,
    pub validation_error: Option<String>,
}

impl ProfileDraft {
    pub fn new_empty(default_dir: String) -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            notes: String::new(),
            uri_paste: String::new(),
            uri_error: None,
            uri_ok: false,
            focus_done: false,
            kind: ProxyKind::Direct,
            host: String::new(),
            port_text: "1080".to_string(),
            username: String::new(),
            password: String::new(),
            show_password: false,
            udp_enabled: true,
            ipv6_mode: Ipv6Mode::Block,
            user_data_dir: default_dir,
            chrome_override: String::new(),
            validation_error: None,
        }
    }

    pub fn from_profile(p: &Profile) -> Self {
        Self {
            editing_id: Some(p.id),
            name: p.name.clone(),
            notes: p.notes.clone(),
            uri_paste: String::new(),
            uri_error: None,
            uri_ok: false,
            focus_done: false,
            kind: p.proxy.kind,
            host: p.proxy.host.clone(),
            port_text: if p.proxy.port == 0 {
                "1080".to_string()
            } else {
                p.proxy.port.to_string()
            },
            username: p.proxy.username.clone().unwrap_or_default(),
            password: p.proxy.password.clone().unwrap_or_default(),
            show_password: false,
            udp_enabled: p.proxy.udp_enabled,
            ipv6_mode: p.proxy.ipv6_mode,
            user_data_dir: p.user_data_dir.display().to_string(),
            chrome_override: p
                .chrome_binary_override
                .as_ref()
                .map(|x| x.display().to_string())
                .unwrap_or_default(),
            validation_error: None,
        }
    }
}

pub fn render_profile_modal(app: &mut RouterApp, ctx: &egui::Context) {
    let Some(mut draft) = app.modal_draft.take() else {
        return;
    };

    let lang = app.lang;
    let dark = ctx.style().visuals.dark_mode;
    let accent = crate::theme::accent(dark);

    let mut keep_open = true;
    let mut save_requested = false;
    let title = if draft.editing_id.is_some() {
        t(lang, "Edit Profile", "Sửa hồ sơ")
    } else {
        t(lang, "New Profile", "Thêm hồ sơ")
    };

    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .auto_sized()
        .min_width(430.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let max_body_h = (ctx.screen_rect().height() - 120.0).max(240.0);
            egui::ScrollArea::vertical()
                .max_height(max_body_h)
                .show(ui, |ui| {
                    egui::Grid::new("profile_basic_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(t(lang, "Name:", "Tên:"));
                            let name_resp = ui.add(
                                egui::TextEdit::singleline(&mut draft.name)
                                    .hint_text("Work, Shopping, acc-1…")
                                    .desired_width(280.0),
                            );
                            if !draft.focus_done {
                                name_resp.request_focus();
                                draft.focus_done = true;
                            }
                            ui.end_row();

                            ui.label(t(lang, "Notes:", "Ghi chú:"));
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.notes)
                                    .hint_text(t(lang, "Optional", "Không bắt buộc"))
                                    .desired_width(280.0),
                            );
                            ui.end_row();

                            ui.label(t(lang, "Proxy:", "Proxy:"));
                            ui.horizontal(|ui| {
                                ui.radio_value(
                                    &mut draft.kind,
                                    ProxyKind::Direct,
                                    t(lang, "No Proxy", "Không proxy"),
                                );
                                ui.radio_value(&mut draft.kind, ProxyKind::Socks5, "SOCKS5");
                                ui.radio_value(&mut draft.kind, ProxyKind::Http, "HTTP");
                            });
                            ui.end_row();
                        });

                    if draft.kind != ProxyKind::Direct {
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        egui::Grid::new("proxy_fields_grid")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| {
                                ui.label(t(lang, "Quick Paste:", "Dán nhanh:"));
                                ui.horizontal(|ui| {
                                    let paste_resp = ui.add(
                                        egui::TextEdit::singleline(&mut draft.uri_paste)
                                            .hint_text("ip:port:user:pass / socks5://…")
                                            .desired_width(205.0),
                                    );
                                    if paste_resp.changed() {
                                        if draft.uri_paste.trim().is_empty() {
                                            draft.uri_error = None;
                                            draft.uri_ok = false;
                                        } else {
                                            match parse_proxy_string(&draft.uri_paste) {
                                                Ok(cfg) => {
                                                    let has_explicit_scheme = draft
                                                        .uri_paste
                                                        .contains("://")
                                                        || draft
                                                            .uri_paste
                                                            .trim()
                                                            .eq_ignore_ascii_case("direct");
                                                    if has_explicit_scheme {
                                                        draft.kind = cfg.kind;
                                                        draft.udp_enabled = cfg.udp_enabled;
                                                    } else {
                                                        draft.udp_enabled =
                                                            draft.kind == ProxyKind::Socks5;
                                                    }
                                                    draft.host = cfg.host;
                                                    draft.port_text = cfg.port.to_string();
                                                    draft.username =
                                                        cfg.username.unwrap_or_default();
                                                    draft.password =
                                                        cfg.password.unwrap_or_default();
                                                    draft.ipv6_mode = cfg.ipv6_mode;
                                                    draft.uri_error = None;
                                                    draft.uri_ok = true;
                                                }
                                                Err(e) => {
                                                    draft.uri_error = Some(e.to_string());
                                                    draft.uri_ok = false;
                                                }
                                            }
                                        }
                                    }
                                    if draft.uri_ok {
                                        ui.label(
                                            RichText::new(t(
                                                lang,
                                                "✓ Proxy detected",
                                                "✓ Đã nhận proxy",
                                            ))
                                            .size(11.5)
                                            .color(Color32::from_rgb(39, 174, 96)),
                                        );
                                    }
                                });
                                ui.end_row();

                                ui.label(t(lang, "Host:", "Máy chủ:"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.host)
                                        .hint_text(t(
                                            lang,
                                            "IP or hostname (empty = No Proxy)",
                                            "IP hoặc tên miền (trống = Không proxy)",
                                        ))
                                        .desired_width(280.0),
                                );
                                ui.end_row();

                                ui.label(t(lang, "Port:", "Cổng:"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.port_text)
                                        .desired_width(100.0),
                                );
                                ui.end_row();

                                ui.label(t(lang, "Username:", "Tài khoản:"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.username)
                                        .hint_text(t(lang, "Optional", "Không bắt buộc"))
                                        .desired_width(280.0),
                                );
                                ui.end_row();

                                ui.label(t(lang, "Password:", "Mật khẩu:"));
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.password)
                                            .password(!draft.show_password)
                                            .hint_text(t(lang, "Optional", "Không bắt buộc"))
                                            .desired_width(216.0),
                                    );
                                    ui.checkbox(&mut draft.show_password, t(lang, "Show", "Hiện"));
                                });
                                ui.end_row();

                                ui.label("IPv6:");
                                ui.horizontal(|ui| {
                                    ui.radio_value(
                                        &mut draft.ipv6_mode,
                                        Ipv6Mode::Block,
                                        t(lang, "Block", "Chặn"),
                                    );
                                    ui.radio_value(
                                        &mut draft.ipv6_mode,
                                        Ipv6Mode::Direct,
                                        t(lang, "Direct", "Trực tiếp"),
                                    );
                                    ui.radio_value(
                                        &mut draft.ipv6_mode,
                                        Ipv6Mode::Proxy,
                                        t(lang, "Proxy", "Qua proxy"),
                                    );
                                });
                                ui.end_row();
                            });

                        if let Some(err) = &draft.uri_error {
                            ui.colored_label(Color32::from_rgb(220, 60, 50), err);
                        }
                    }

                    ui.add_space(4.0);
                    ui.collapsing(t(lang, "Advanced", "Nâng cao"), |ui| {
                        if draft.kind == ProxyKind::Socks5 {
                            ui.checkbox(
                                &mut draft.udp_enabled,
                                t(lang, "Allow UDP via SOCKS5", "Cho phép UDP qua SOCKS5"),
                            );
                        } else if draft.kind == ProxyKind::Http {
                            ui.label(
                                RichText::new(t(
                                    lang,
                                    "UDP traffic is blocked for HTTP proxies.",
                                    "Proxy HTTP không hỗ trợ UDP (sẽ bị chặn).",
                                ))
                                .size(11.5)
                                .color(ui.visuals().weak_text_color()),
                            );
                        }
                        egui::Grid::new("chrome_advanced_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(t(lang, "Data Folder:", "Thư mục dữ liệu:"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.user_data_dir)
                                        .desired_width(280.0),
                                );
                                ui.end_row();

                                ui.label(t(lang, "Chrome Path:", "Đường dẫn Chrome:"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut draft.chrome_override)
                                        .hint_text(t(lang, "Auto-detected", "Tự động"))
                                        .desired_width(280.0),
                                );
                                ui.end_row();
                            });
                    });

                    if let Some(err) = &draft.validation_error {
                        ui.add_space(4.0);
                        ui.colored_label(Color32::from_rgb(220, 60, 50), err);
                    }
                });

            if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                save_requested = true;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep_open = false;
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let save_btn =
                    egui::Button::new(RichText::new(t(lang, "Save", "Lưu")).color(Color32::WHITE))
                        .fill(accent);
                if ui.add(save_btn).clicked() {
                    save_requested = true;
                }
                if ui.button(t(lang, "Cancel", "Huỷ")).clicked() {
                    keep_open = false;
                }
            });
        });

    if save_requested {
        match build_profile_from_draft(&draft, app, lang) {
            Ok(profile) => {
                app.upsert_profile(profile);
                return;
            }
            Err(err) => {
                draft.validation_error = Some(err);
                app.modal_draft = Some(draft);
                return;
            }
        }
    }

    if keep_open {
        app.modal_draft = Some(draft);
    }
}

fn build_profile_from_draft(
    draft: &ProfileDraft,
    app: &RouterApp,
    lang: Lang,
) -> Result<Profile, String> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Err(t(lang, "Profile name is required", "Vui lòng nhập tên hồ sơ").to_string());
    }

    let host = draft.host.trim();
    let proxy = if draft.kind == ProxyKind::Direct || host.is_empty() {
        ProxyConfig::direct()
    } else {
        let port: u16 = draft.port_text.trim().parse().map_err(|_| {
            t(
                lang,
                "Port must be a number 1-65535",
                "Cổng phải là số từ 1–65535",
            )
            .to_string()
        })?;
        if port == 0 {
            return Err(t(
                lang,
                "Port must be a number 1-65535",
                "Cổng phải là số từ 1–65535",
            )
            .to_string());
        }
        let username = non_empty(&draft.username);
        let password = non_empty(&draft.password);
        ProxyConfig {
            kind: draft.kind,
            host: host.to_string(),
            port,
            username,
            password,
            udp_enabled: if draft.kind == ProxyKind::Socks5 {
                draft.udp_enabled
            } else {
                false
            },
            block_ipv6_dns: draft.ipv6_mode == Ipv6Mode::Block,
            ipv6_mode: draft.ipv6_mode,
        }
    };

    let id = draft.editing_id.unwrap_or_else(Uuid::new_v4);
    let user_data_dir = if draft.user_data_dir.trim().is_empty() {
        app.store.default_profile_data_dir(id)
    } else {
        PathBuf::from(draft.user_data_dir.trim())
    };
    let chrome_binary_override = non_empty(&draft.chrome_override).map(PathBuf::from);
    let created_at = draft
        .editing_id
        .and_then(|eid| app.profiles.iter().find(|p| p.id == eid).map(|p| p.created_at))
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        });

    Ok(Profile {
        id,
        name: name.to_string(),
        notes: draft.notes.trim().to_string(),
        user_data_dir,
        proxy,
        chrome_binary_override,
        created_at,
    })
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}
