use crate::chrome::launch_chrome;
use crate::daemon_launcher::start_daemon_elevated;
use crate::i18n::{t, Lang};
use crate::ipc_client::{default_endpoint, send_ipc_request};
use crate::ui::logs_panel::render_logs_dock;
use crate::ui::profile_list::render_profile_list;
use crate::ui::profile_modal::{render_profile_modal, ProfileDraft};
use crate::ui::sidebar::render_header;
use router_core::{test_proxy, NoopBinder, ProxyTestResult};
use shared::{DaemonStatus, IpcRequest, IpcResponse, LogEntry, Profile, ProfileStore};
use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Child;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    Logs,
    ProcessTree,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    StartDaemon,
    StartTun,
    StopTun,
    TestProxy(Uuid),
    TestAllProxies,
}

enum BgResult {
    StatusOk(DaemonStatus),
    StatusErr,
    DaemonStartDone(Result<String, String>),
    ActionOk(String),
    ActionErr(String),
    ProxyTested(Uuid, ProxyTestResult),
}

pub struct RouterApp {
    pub rt: Arc<Runtime>,
    pub endpoint: String,
    pub store: ProfileStore,
    pub profiles: Vec<Profile>,
    pub running_children: HashMap<Uuid, Child>,
    pub daemon_connected: bool,
    pub starting_daemon: bool,
    pub daemon_status: DaemonStatus,
    pub proxy_test_results: HashMap<Uuid, ProxyTestResult>,
    pub testing_profiles: HashSet<Uuid>,
    pub modal_draft: Option<ProfileDraft>,
    pub lang: Lang,
    pub logs_expanded: bool,
    pub bottom_tab: BottomTab,
    pub gui_logs: VecDeque<LogEntry>,
    pub logo_texture: Option<egui::TextureHandle>,
    pub avatar_texture: Option<egui::TextureHandle>,
    pub status_banner: Option<(bool, String)>,
    pub banner_since: Instant,
    pub pending_delete: Option<Uuid>,
    bg_tx: mpsc::UnboundedSender<BgResult>,
    bg_rx: mpsc::UnboundedReceiver<BgResult>,
    last_poll: Instant,
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../../assets/fonts/Inter-Regular.ttf"
        ))),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("inter".to_owned());
    ctx.set_fonts(fonts);
}

fn load_header_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let bytes = include_bytes!("../../../assets/icon-64.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture("app_logo", color_image, egui::TextureOptions::LINEAR))
}

fn load_profile_avatar(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let bytes = include_bytes!("../../../assets/profile-avatar.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture("profile_avatar", color_image, egui::TextureOptions::LINEAR))
}

impl RouterApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        crate::theme::apply_theme(&cc.egui_ctx);
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime"),
        );
        let store = ProfileStore::new_default().expect("failed to init profile store");
        let profiles = store.load().unwrap_or_default();
        let lang: Lang = cc
            .storage
            .and_then(|s| eframe::get_value(s, "lang"))
            .unwrap_or_default();
        let logs_expanded: bool = cc
            .storage
            .and_then(|s| eframe::get_value(s, "logs_expanded"))
            .unwrap_or(true);
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();
        let logo_texture = load_header_logo(&cc.egui_ctx);
        let avatar_texture = load_profile_avatar(&cc.egui_ctx);

        let mut app = Self {
            rt,
            endpoint: default_endpoint(),
            store,
            profiles,
            running_children: HashMap::new(),
            daemon_connected: false,
            starting_daemon: false,
            daemon_status: DaemonStatus::default(),
            proxy_test_results: HashMap::new(),
            testing_profiles: HashSet::new(),
            modal_draft: None,
            lang,
            logs_expanded,
            bottom_tab: BottomTab::Logs,
            gui_logs: VecDeque::with_capacity(100),
            logo_texture,
            avatar_texture,
            status_banner: None,
            banner_since: Instant::now(),
            pending_delete: None,
            bg_tx,
            bg_rx,
            last_poll: Instant::now() - Duration::from_secs(5),
        };
        app.push_gui_log(
            "INFO",
            format!(
                "Loaded {} profile(s) from {}",
                app.profiles.len(),
                app.store.root_dir().display()
            ),
        );
        app
    }

    pub fn push_gui_log(&mut self, level: &str, msg: impl Into<String>) {
        if self.gui_logs.len() >= 100 {
            self.gui_logs.pop_front();
        }
        self.gui_logs.push_back(LogEntry {
            timestamp_ms: 0,
            level: level.to_string(),
            message: msg.into(),
        });
    }

    pub fn show_banner(&mut self, is_error: bool, msg: impl Into<String>) {
        self.status_banner = Some((is_error, msg.into()));
        self.banner_since = Instant::now();
    }

    pub fn is_profile_running(&self, id: Uuid) -> bool {
        self.running_children.contains_key(&id)
            || (self.daemon_connected
                && self
                    .daemon_status
                    .active_profiles
                    .iter()
                    .any(|p| p.profile_id == id))
    }

    pub fn open_new_profile_modal(&mut self) {
        let id = Uuid::new_v4();
        let dir = self.store.default_profile_data_dir(id).display().to_string();
        let mut draft = ProfileDraft::new_empty(dir);
        draft.editing_id = None;
        self.modal_draft = Some(draft);
    }

    pub fn open_edit_profile_modal(&mut self, id: Uuid) {
        if let Some(p) = self.profiles.iter().find(|p| p.id == id) {
            self.modal_draft = Some(ProfileDraft::from_profile(p));
        }
    }

    pub fn upsert_profile(&mut self, profile: Profile) {
        let id = profile.id;
        let proxy_clone = profile.proxy.clone();
        self.proxy_test_results.remove(&id);
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
            *existing = profile;
            self.push_gui_log("INFO", "Updated profile");
            if self.is_profile_running(id) && self.daemon_connected {
                self.dispatch_ipc(IpcRequest::UpdateProfileProxy {
                    profile_id: id,
                    proxy: proxy_clone,
                });
            }
        } else {
            self.push_gui_log("INFO", format!("Created profile '{}'", profile.name));
            self.profiles.push(profile);
        }
        if let Err(e) = self.store.save(&self.profiles) {
            self.push_gui_log("ERROR", format!("Failed to save profiles: {e}"));
        }
    }

    pub fn delete_profile(&mut self, id: Uuid) {
        if self.pending_delete == Some(id) {
            self.pending_delete = None;
        }
        if self.is_profile_running(id) {
            self.stop_profile(id);
        }
        self.proxy_test_results.remove(&id);
        self.testing_profiles.remove(&id);
        self.profiles.retain(|p| p.id != id);
        if let Err(e) = self.store.save(&self.profiles) {
            self.push_gui_log("ERROR", format!("Failed to save profiles: {e}"));
        } else {
            self.push_gui_log("INFO", format!("Deleted profile {id}"));
        }
    }

    fn is_profile_proxied(&self, id: Uuid) -> bool {
        self.profiles
            .iter()
            .find(|p| p.id == id)
            .map_or(true, |p| p.proxy.kind != shared::ProxyKind::Direct)
    }

    fn has_running_proxied_profiles(&self) -> bool {
        self.running_children
            .keys()
            .any(|&id| self.is_profile_proxied(id))
    }

    fn kill_all_proxied_profiles(&mut self, banner_en: &'static str, banner_vi: &'static str) -> usize {
        let proxied_ids: Vec<Uuid> = self
            .running_children
            .keys()
            .copied()
            .filter(|&id| self.is_profile_proxied(id))
            .collect();
        if proxied_ids.is_empty() {
            return 0;
        }
        let count = proxied_ids.len();
        for id in proxied_ids {
            if let Some(mut child) = self.running_children.remove(&id) {
                crate::chrome::kill_chrome_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let msg = t(self.lang, banner_en, banner_vi).to_string();
        self.show_banner(true, msg.clone());
        self.push_gui_log("WARN", msg);
        count
    }

    pub fn launch_profile(&mut self, id: Uuid) {
        let Some(profile) = self.profiles.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let is_direct = profile.proxy.kind == shared::ProxyKind::Direct;
        if !is_direct && (!self.daemon_connected || !self.daemon_status.tun_running) {
            let msg = t(
                self.lang,
                "Proxy is OFF — click 'Proxy: OFF' in the header to turn it ON first.",
                "Proxy đang TẮT — bấm nút 'Proxy: TẮT' trên thanh tiêu đề để bật trước.",
            )
            .to_string();
            self.show_banner(true, msg.clone());
            self.push_gui_log("WARN", msg);
            return;
        }

        match launch_chrome(&profile) {
            Ok(mut child) => {
                let root_pid = child.id();
                if !is_direct {
                    let req = IpcRequest::RegisterProfile {
                        profile_id: id,
                        profile_name: profile.name.clone(),
                        root_pid,
                        proxy: profile.proxy.clone(),
                    };
                    let reg_res = self
                        .rt
                        .block_on(send_ipc_request(&self.endpoint, req));
                    let err_msg = match reg_res {
                        Ok(IpcResponse::Ok { .. }) => None,
                        Ok(IpcResponse::Error { message }) => Some(message),
                        Ok(_) => Some("Unexpected IPC response from daemon".to_string()),
                        Err(e) => Some(format!("{e:#}")),
                    };
                    if let Some(detail) = err_msg {
                        crate::chrome::kill_chrome_tree(root_pid);
                        let _ = child.kill();
                        let _ = child.wait();
                        let msg = t(
                            self.lang,
                            "Cannot register proxy with daemon — closed Chrome to prevent real-IP leak.",
                            "Không thể đăng ký proxy với daemon — đã đóng Chrome để tránh lộ IP thật.",
                        )
                        .to_string();
                        self.show_banner(true, msg.clone());
                        self.push_gui_log("ERROR", format!("{msg} ({detail})"));
                        return;
                    }
                } else if self.daemon_connected {
                    self.dispatch_ipc(IpcRequest::RegisterProfile {
                        profile_id: id,
                        profile_name: profile.name.clone(),
                        root_pid,
                        proxy: profile.proxy,
                    });
                }

                self.status_banner = None;
                self.push_gui_log(
                    "INFO",
                    format!("Launched '{}' (PID {root_pid})", profile.name),
                );
                self.running_children.insert(id, child);
            }
            Err(e) => {
                let msg = match self.lang {
                    Lang::En => format!("Launch failed: {e:#}"),
                    Lang::Vi => format!("Không mở được Chrome: {e:#}"),
                };
                self.show_banner(true, msg.clone());
                self.push_gui_log("ERROR", msg);
            }
        }
    }

    pub fn stop_profile(&mut self, id: Uuid) {
        if let Some(mut child) = self.running_children.remove(&id) {
            let pid = child.id();
            crate::chrome::kill_chrome_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
            self.push_gui_log("INFO", format!("Stopped Chrome PID {pid}"));
        }
        if self.daemon_connected {
            self.dispatch_ipc(IpcRequest::UnregisterProfile { profile_id: id });
        }
    }

    pub fn send_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::StartDaemon => {
                if self.starting_daemon {
                    return;
                }
                self.starting_daemon = true;
                let tx = self.bg_tx.clone();
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(start_daemon_elevated)
                        .await
                        .map_err(|e| format!("task join error: {e}"))
                        .and_then(|r| r.map_err(|e| format!("{e:#}")));
                    let _ = tx.send(BgResult::DaemonStartDone(res));
                });
            }
            UiEvent::StartTun => self.dispatch_ipc(IpcRequest::StartTun { tun_ip: None }),
            UiEvent::StopTun => {
                self.kill_all_proxied_profiles(
                    "Closed proxied Chrome profile(s) to prevent real-IP leak.",
                    "Đã tự động đóng Chrome dùng proxy để tránh lộ IP thật.",
                );
                self.dispatch_ipc(IpcRequest::StopTun);
            }
            UiEvent::TestProxy(id) => {
                if self.testing_profiles.contains(&id) {
                    return;
                }
                let Some(profile) = self.profiles.iter().find(|p| p.id == id).cloned() else {
                    return;
                };
                self.testing_profiles.insert(id);
                let tx = self.bg_tx.clone();
                self.rt.spawn(async move {
                    let res = test_proxy(&profile.proxy, &NoopBinder).await;
                    let _ = tx.send(BgResult::ProxyTested(id, res));
                });
            }
            UiEvent::TestAllProxies => {
                let targets: Vec<(Uuid, shared::ProxyConfig)> = self
                    .profiles
                    .iter()
                    .filter(|p| {
                        p.proxy.kind != shared::ProxyKind::Direct
                            && !self.testing_profiles.contains(&p.id)
                    })
                    .map(|p| (p.id, p.proxy.clone()))
                    .collect();
                if targets.is_empty() {
                    return;
                }
                let sem = Arc::new(tokio::sync::Semaphore::new(16));
                for (id, proxy) in targets {
                    self.testing_profiles.insert(id);
                    let tx = self.bg_tx.clone();
                    let sem_c = Arc::clone(&sem);
                    self.rt.spawn(async move {
                        let _permit = sem_c.acquire_owned().await.ok();
                        let res = test_proxy(&proxy, &NoopBinder).await;
                        let _ = tx.send(BgResult::ProxyTested(id, res));
                    });
                }
            }
        }
    }

    fn dispatch_ipc(&self, req: IpcRequest) {
        let ep = self.endpoint.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            match send_ipc_request(&ep, req).await {
                Ok(IpcResponse::Ok { message }) => {
                    let _ = tx.send(BgResult::ActionOk(message));
                }
                Ok(IpcResponse::Error { message }) => {
                    let _ = tx.send(BgResult::ActionErr(message));
                }
                Ok(IpcResponse::Status(s)) => {
                    let _ = tx.send(BgResult::StatusOk(s));
                }
                Ok(IpcResponse::Pong { version, .. }) => {
                    let _ = tx.send(BgResult::ActionOk(format!("Daemon pong v{version}")));
                }
                Err(e) => {
                    let _ = tx.send(BgResult::ActionErr(format!("{e:#}")));
                }
            }
        });
    }

    fn poll_background(&mut self) {
        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgResult::StatusOk(s) => {
                    let was_tun_running = self.daemon_status.tun_running;
                    self.daemon_connected = true;
                    self.daemon_status = s;
                    if !self.daemon_status.tun_running
                        && (was_tun_running || self.has_running_proxied_profiles())
                    {
                        self.kill_all_proxied_profiles(
                            "Proxy turned OFF — closed proxied Chrome profile(s) to prevent real-IP leak.",
                            "Proxy đã tắt — đã tự động đóng Chrome dùng proxy để tránh lộ IP thật.",
                        );
                    } else if !was_tun_running && self.daemon_status.tun_running {
                        self.status_banner = None;
                    }
                }
                BgResult::StatusErr => {
                    let was_connected = self.daemon_connected;
                    self.daemon_connected = false;
                    if was_connected && self.has_running_proxied_profiles() {
                        self.kill_all_proxied_profiles(
                            "Lost connection to Proxy daemon — closed proxied Chrome profile(s) to protect your IP.",
                            "Mất kết nối tới Proxy daemon — đã tự động đóng Chrome dùng proxy để bảo vệ IP thật.",
                        );
                    }
                }
                BgResult::DaemonStartDone(res) => {
                    self.starting_daemon = false;
                    self.last_poll = Instant::now() - Duration::from_secs(5);
                    match res {
                        Ok(msg) => {
                            self.status_banner = None;
                            self.push_gui_log("INFO", msg);
                        }
                        Err(err) => {
                            self.show_banner(true, err.clone());
                            self.push_gui_log("ERROR", err);
                        }
                    }
                }
                BgResult::ActionOk(m) => {
                    self.push_gui_log("INFO", m);
                }
                BgResult::ActionErr(m) => {
                    self.show_banner(true, m.clone());
                    self.push_gui_log("ERROR", m);
                }
                BgResult::ProxyTested(id, res) => {
                    self.testing_profiles.remove(&id);
                    if self.profiles.iter().any(|p| p.id == id) {
                        self.proxy_test_results.insert(id, res);
                    }
                }
            }
        }

        // Reap exited Chrome processes.
        let mut exited = Vec::new();
        for (&id, child) in &mut self.running_children {
            if let Ok(Some(_status)) = child.try_wait() {
                exited.push(id);
            }
        }
        for id in exited {
            self.running_children.remove(&id);
            self.push_gui_log("INFO", format!("Chrome exited for profile {id}"));
            self.dispatch_ipc(IpcRequest::UnregisterProfile { profile_id: id });
        }

        if matches!(self.status_banner, Some((false, _)))
            && self.banner_since.elapsed() > Duration::from_secs(4)
        {
            self.status_banner = None;
        }

        let poll_every = if self.has_running_proxied_profiles() {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(1)
        };
        if self.last_poll.elapsed() >= poll_every {
            self.last_poll = Instant::now();
            let ep = self.endpoint.clone();
            let tx = self.bg_tx.clone();
            self.rt.spawn(async move {
                match send_ipc_request(&ep, IpcRequest::GetStatus).await {
                    Ok(IpcResponse::Status(s)) => {
                        let _ = tx.send(BgResult::StatusOk(s));
                    }
                    _ => {
                        let _ = tx.send(BgResult::StatusErr);
                    }
                }
            });
        }
    }
}

impl eframe::App for RouterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background();
        ctx.request_repaint_after(Duration::from_millis(250));

        egui::TopBottomPanel::top("header")
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(16, 10)))
            .show(ctx, |ui| {
                render_header(self, ui);
            });

        render_logs_dock(self, ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(16, 12)))
            .show(ctx, |ui| {
                render_profile_list(self, ui);
            });

        render_profile_modal(self, ctx);

        if self.modal_draft.is_none()
            && ctx.input_mut(|i| {
                i.consume_shortcut(&egui::KeyboardShortcut::new(
                    egui::Modifiers::COMMAND,
                    egui::Key::N,
                ))
            })
        {
            self.open_new_profile_modal();
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "lang", &self.lang);
        eframe::set_value(storage, "logs_expanded", &self.logs_expanded);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.daemon_connected && self.has_running_proxied_profiles() {
            self.kill_all_proxied_profiles(
                "Closed proxied Chrome profile(s) on exit.",
                "Đã đóng Chrome dùng proxy khi thoát.",
            );
        }
        if self.daemon_connected
            && self.running_children.is_empty()
            && self.daemon_status.active_profiles.is_empty()
        {
            let ep = self.endpoint.clone();
            let _ = self.rt.block_on(tokio::time::timeout(
                Duration::from_secs(1),
                send_ipc_request(&ep, IpcRequest::Shutdown),
            ));
        }
    }
}
