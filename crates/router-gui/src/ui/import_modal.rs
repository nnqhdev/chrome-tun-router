use crate::app::RouterApp;
use crate::i18n::{t, Lang};
use egui::{Color32, RichText};
use shared::{parse_proxy_string, Ipv6Mode, Profile, ProxyConfig, ProxyKind};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ImportDraft {
    pub text: String,
    pub default_kind: ProxyKind,
    pub prefix: String,
    pub ipv6_mode: Ipv6Mode,
}

impl ImportDraft {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            default_kind: ProxyKind::Http,
            prefix: "acc".to_string(),
            ipv6_mode: Ipv6Mode::Block,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportPreview {
    pub valid: Vec<ProxyConfig>,
    pub duplicates: usize,
    pub errors: Vec<(usize, String)>,
}

type ProxyKey = (String, u16, Option<String>);

fn proxy_key(cfg: &ProxyConfig) -> ProxyKey {
    (
        cfg.host.trim().to_ascii_lowercase(),
        cfg.port,
        cfg.username.clone(),
    )
}

pub fn parse_import_lines(
    text: &str,
    default_kind: ProxyKind,
    ipv6_mode: Ipv6Mode,
    existing: &[Profile],
) -> ImportPreview {
    let mut seen: HashSet<ProxyKey> = existing
        .iter()
        .filter(|p| p.proxy.kind != ProxyKind::Direct)
        .map(|p| proxy_key(&p.proxy))
        .collect();

    let mut valid = Vec::new();
    let mut duplicates = 0usize;
    let mut errors = Vec::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match parse_proxy_string(line) {
            Ok(mut cfg) => {
                if cfg.kind == ProxyKind::Direct {
                    errors.push((line_no, "not a proxy".to_string()));
                    continue;
                }
                if !line.contains("://") {
                    cfg.kind = default_kind;
                    cfg.udp_enabled = default_kind == ProxyKind::Socks5;
                }
                cfg.ipv6_mode = ipv6_mode;
                cfg.block_ipv6_dns = ipv6_mode == Ipv6Mode::Block;

                let key = proxy_key(&cfg);
                if seen.contains(&key) {
                    duplicates += 1;
                } else {
                    seen.insert(key);
                    valid.push(cfg);
                }
            }
            Err(e) => {
                errors.push((line_no, e.to_string()));
            }
        }
    }

    ImportPreview {
        valid,
        duplicates,
        errors,
    }
}

pub fn next_index(prefix: &str, profiles: &[Profile]) -> usize {
    let trimmed = prefix.trim();
    let base = if trimmed.is_empty() { "acc" } else { trimmed };
    let needle = format!("{base}-");
    let mut max_n = 0usize;
    for p in profiles {
        if let Some(rest) = p.name.strip_prefix(&needle) {
            if let Ok(n) = rest.parse::<usize>() {
                if n > max_n {
                    max_n = n;
                }
            }
        }
    }
    max_n + 1
}

pub fn render_import_modal(app: &mut RouterApp, ctx: &egui::Context) {
    let Some(mut draft) = app.import_draft.take() else {
        return;
    };

    let lang = app.lang;
    let dark = ctx.style().visuals.dark_mode;
    let accent = crate::theme::accent(dark);

    let prefix_trimmed = draft.prefix.trim();
    let effective_prefix = if prefix_trimmed.is_empty() {
        "acc".to_string()
    } else {
        prefix_trimmed.to_string()
    };
    let start_idx = next_index(&effective_prefix, &app.profiles);
    let preview = parse_import_lines(&draft.text, draft.default_kind, draft.ipv6_mode, &app.profiles);

    let mut keep_open = true;
    let mut submit = false;

    egui::Window::new(t(lang, "Import proxy list", "Nhập danh sách proxy"))
        .collapsible(false)
        .resizable(false)
        .auto_sized()
        .min_width(480.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(
                RichText::new(t(
                    lang,
                    "One proxy per line: ip:port, ip:port:user:pass, http://user:pass@ip:port, socks5://…",
                    "Mỗi dòng 1 proxy: ip:port, ip:port:user:pass, http://user:pass@ip:port, socks5://…",
                ))
                .size(12.0)
                .color(ui.visuals().weak_text_color()),
            );
            ui.add_space(6.0);

            ui.add(
                egui::TextEdit::multiline(&mut draft.text)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(8)
                    .desired_width(460.0)
                    .hint_text("113.160.0.1:8080:user:pass"),
            );
            ui.add_space(8.0);

            egui::Grid::new("import_options_grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(t(lang, "Default type:", "Loại mặc định:"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut draft.default_kind, ProxyKind::Http, "HTTP");
                        ui.radio_value(&mut draft.default_kind, ProxyKind::Socks5, "SOCKS5");
                    });
                    ui.end_row();

                    ui.label(t(lang, "Name:", "Tên:"));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.prefix)
                                .desired_width(110.0)
                                .hint_text("acc"),
                        );
                        ui.label(
                            RichText::new(format!(
                                "→ {effective_prefix}-{start_idx}, {effective_prefix}-{}, …",
                                start_idx + 1
                            ))
                            .size(12.0)
                            .color(ui.visuals().weak_text_color()),
                        );
                    });
                    ui.end_row();

                    ui.label("IPv6:");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut draft.ipv6_mode, Ipv6Mode::Block, t(lang, "Block", "Chặn"));
                        ui.radio_value(&mut draft.ipv6_mode, Ipv6Mode::Direct, t(lang, "Direct", "Trực tiếp"));
                        ui.radio_value(&mut draft.ipv6_mode, Ipv6Mode::Proxy, t(lang, "Proxy", "Qua proxy"));
                    });
                    ui.end_row();
                });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let valid_n = preview.valid.len();
                let green = Color32::from_rgb(39, 174, 96);
                let red = if dark {
                    Color32::from_rgb(235, 95, 85)
                } else {
                    Color32::from_rgb(205, 50, 45)
                };
                let weak = ui.visuals().weak_text_color();

                let valid_lbl = match lang {
                    Lang::En => format!("{valid_n} valid"),
                    Lang::Vi => format!("{valid_n} hợp lệ"),
                };
                ui.label(RichText::new(valid_lbl).size(12.0).color(if valid_n > 0 { green } else { weak }));

                if preview.duplicates > 0 {
                    ui.label(RichText::new("·").size(12.0).color(weak));
                    let dup_lbl = match lang {
                        Lang::En => format!("{} duplicate (skipped)", preview.duplicates),
                        Lang::Vi => format!("{} trùng (bỏ qua)", preview.duplicates),
                    };
                    ui.label(RichText::new(dup_lbl).size(12.0).color(weak));
                }

                if !preview.errors.is_empty() {
                    ui.label(RichText::new("·").size(12.0).color(weak));
                    let err_lbl = match lang {
                        Lang::En => format!("{} invalid", preview.errors.len()),
                        Lang::Vi => format!("{} lỗi", preview.errors.len()),
                    };
                    ui.label(RichText::new(err_lbl).size(12.0).color(red));
                }
            });

            if !preview.errors.is_empty() {
                let red = if dark {
                    Color32::from_rgb(235, 95, 85)
                } else {
                    Color32::from_rgb(205, 50, 45)
                };
                for (line_no, err) in preview.errors.iter().take(3) {
                    let msg = match lang {
                        Lang::En => format!("Line {line_no}: {err}"),
                        Lang::Vi => format!("Dòng {line_no}: {err}"),
                    };
                    ui.label(RichText::new(msg).size(11.5).color(red));
                }
            }

            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter))
                && !preview.valid.is_empty()
            {
                submit = true;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep_open = false;
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let valid_n = preview.valid.len();
                let add_label = match lang {
                    Lang::En => format!("Add {valid_n} profiles"),
                    Lang::Vi => format!("Thêm {valid_n} hồ sơ"),
                };
                let add_btn = egui::Button::new(RichText::new(add_label).color(Color32::WHITE))
                    .fill(accent);
                if ui.add_enabled(valid_n > 0, add_btn).clicked() {
                    submit = true;
                }
                if ui.button(t(lang, "Cancel", "Huỷ")).clicked() {
                    keep_open = false;
                }
            });
        });

    if submit && !preview.valid.is_empty() {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let new_profiles: Vec<Profile> = preview
            .valid
            .into_iter()
            .enumerate()
            .map(|(i, proxy)| {
                let id = Uuid::new_v4();
                Profile {
                    id,
                    name: format!("{effective_prefix}-{}", start_idx + i),
                    notes: String::new(),
                    user_data_dir: app.store.default_profile_data_dir(id),
                    proxy,
                    chrome_binary_override: None,
                    created_at: now_secs,
                }
            })
            .collect();
        let count = new_profiles.len();
        app.add_profiles_bulk(new_profiles);
        let banner_msg = match lang {
            Lang::En => format!("Added {count} profiles"),
            Lang::Vi => format!("Đã thêm {count} hồ sơ"),
        };
        app.show_banner(false, banner_msg);
        return;
    }

    if keep_open {
        app.import_draft = Some(draft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dummy_profile(name: &str, host: &str, port: u16, user: Option<&str>) -> Profile {
        let id = Uuid::new_v4();
        Profile {
            id,
            name: name.to_string(),
            notes: String::new(),
            user_data_dir: PathBuf::from("/tmp/p"),
            proxy: ProxyConfig {
                kind: ProxyKind::Http,
                host: host.to_string(),
                port,
                username: user.map(str::to_string),
                password: None,
                udp_enabled: false,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            },
            chrome_binary_override: None,
            created_at: 0,
        }
    }

    #[test]
    fn parses_mixed_lines_dedupes_and_reports_errors() {
        let input = "1.2.3.4:8080:u:p\nhttp://a:b@5.6.7.8:3128\n1.2.3.4:8080:u:p\nbad-line\n\n# comment";
        let prev = parse_import_lines(input, ProxyKind::Http, Ipv6Mode::Block, &[]);
        assert_eq!(prev.valid.len(), 2);
        assert_eq!(prev.duplicates, 1);
        assert_eq!(prev.errors.len(), 1);
        assert_eq!(prev.errors[0].0, 4);
        assert_eq!(prev.valid[0].kind, ProxyKind::Http);
        assert!(!prev.valid[0].udp_enabled);
    }

    #[test]
    fn next_index_continues_after_existing_acc_numbers() {
        let existing = vec![
            dummy_profile("acc-1", "1.1.1.1", 8080, None),
            dummy_profile("acc-4", "2.2.2.2", 8080, None),
            dummy_profile("work", "3.3.3.3", 8080, None),
        ];
        assert_eq!(next_index("acc", &existing), 5);
        assert_eq!(next_index("vip", &existing), 1);
    }
}
