use crate::chrome::launch_chrome;
use crate::daemon_launcher::start_daemon_elevated;
use crate::ipc_client::{default_endpoint, send_ipc_request};
use crate::ui::logs_panel::render_bottom_panel;
use crate::ui::profile_list::render_profile_list;
use crate::ui::profile_modal::{render_profile_modal, ProfileDraft};
use crate::ui::sidebar::render_header;
use router_core::{test_proxy, NoopBinder, ProxyTestResult};
use shared::{DaemonStatus, IpcRequest, IpcResponse, LogEntry, Profile, ProfileStore};
use std::collections::{HashMap, VecDeque};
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
    QuitDaemon,
    StartTun,
    StopTun,
    TestProxy(Uuid),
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
    pub search_query: String,
    pub modal_draft: Option<ProfileDraft>,
    pub show_logs: bool,
    pub bottom_tab: BottomTab,
    pub gui_logs: VecDeque<LogEntry>,
    pub logo_texture: Option<egui::TextureHandle>,
    bg_tx: mpsc::UnboundedSender<BgResult>,
    bg_rx: mpsc::UnboundedReceiver<BgResult>,
    last_poll: Instant,
}

fn load_header_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let bytes = include_bytes!("../../../assets/icon-64.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture("app_logo", color_image, egui::TextureOptions::LINEAR))
}

impl RouterApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime"),
        );
        let store = ProfileStore::new_default().expect("failed to init profile store");
        let profiles = store.load().unwrap_or_default();
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();
        let logo_texture = load_header_logo(&cc.egui_ctx);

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
            search_query: String::new(),
            modal_draft: None,
            show_logs: false,
            bottom_tab: BottomTab::Logs,
            gui_logs: VecDeque::with_capacity(100),
            logo_texture,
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
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
            *existing = profile;
            self.push_gui_log("INFO", "Updated profile");
            if self.running_children.contains_key(&id) {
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
        if self.running_children.contains_key(&id) {
            self.stop_profile(id);
        }
        self.profiles.retain(|p| p.id != id);
        if let Err(e) = self.store.save(&self.profiles) {
            self.push_gui_log("ERROR", format!("Failed to save profiles: {e}"));
        } else {
            self.push_gui_log("INFO", format!("Deleted profile {id}"));
        }
    }

    pub fn cycle_profile_ipv6(&mut self, id: Uuid) {
        let Some(profile) = self.profiles.iter_mut().find(|p| p.id == id) else {
            return;
        };
        let next_mode = profile.proxy.ipv6_mode.next();
        profile.proxy.ipv6_mode = next_mode;
        profile.proxy.block_ipv6_dns = next_mode == shared::Ipv6Mode::Block;
        let name = profile.name.clone();
        let proxy_clone = profile.proxy.clone();

        if let Err(e) = self.store.save(&self.profiles) {
            self.push_gui_log("ERROR", format!("Failed to save profiles: {e}"));
        } else {
            self.push_gui_log("INFO", format!("'{name}' -> {}", next_mode.label()));
        }

        if self.running_children.contains_key(&id) && self.daemon_connected {
            self.dispatch_ipc(IpcRequest::UpdateProfileProxy {
                profile_id: id,
                proxy: proxy_clone,
            });
        }
    }

    pub fn launch_profile(&mut self, id: Uuid) {
        let Some(profile) = self.profiles.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let is_direct = profile.proxy.kind == shared::ProxyKind::Direct;
        if !is_direct {
            if !self.daemon_connected {
                self.push_gui_log(
                    "WARN",
                    "Daemon is offline — Chrome would bypass TUN routing. Start router-daemon first.",
                );
                return;
            }
            if !self.daemon_status.tun_running {
                self.dispatch_ipc(IpcRequest::StartTun { tun_ip: None });
            }
        }

        match launch_chrome(&profile) {
            Ok(child) => {
                let root_pid = child.id();
                self.push_gui_log(
                    "INFO",
                    format!("Launched '{}' (PID {root_pid})", profile.name),
                );
                self.running_children.insert(id, child);
                if self.daemon_connected {
                    self.dispatch_ipc(IpcRequest::RegisterProfile {
                        profile_id: id,
                        profile_name: profile.name,
                        root_pid,
                        proxy: profile.proxy,
                    });
                }
            }
            Err(e) => {
                self.push_gui_log("ERROR", format!("Launch failed: {e:#}"));
            }
        }
    }

    pub fn stop_profile(&mut self, id: Uuid) {
        if let Some(mut child) = self.running_children.remove(&id) {
            let pid = child.id();
            let _ = child.kill();
            let _ = child.wait();
            self.push_gui_log("INFO", format!("Stopped Chrome PID {pid}"));
        }
        self.dispatch_ipc(IpcRequest::UnregisterProfile { profile_id: id });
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
            UiEvent::QuitDaemon => {
                self.dispatch_ipc(IpcRequest::Shutdown);
                self.daemon_connected = false;
            }
            UiEvent::StartTun => self.dispatch_ipc(IpcRequest::StartTun { tun_ip: None }),
            UiEvent::StopTun => self.dispatch_ipc(IpcRequest::StopTun),
            UiEvent::TestProxy(id) => {
                let Some(profile) = self.profiles.iter().find(|p| p.id == id).cloned() else {
                    return;
                };
                let tx = self.bg_tx.clone();
                self.rt.spawn(async move {
                    let res = test_proxy(&profile.proxy, &NoopBinder).await;
                    let _ = tx.send(BgResult::ProxyTested(id, res));
                });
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
                    self.daemon_connected = true;
                    self.daemon_status = s;
                }
                BgResult::StatusErr => {
                    self.daemon_connected = false;
                }
                BgResult::DaemonStartDone(res) => {
                    self.starting_daemon = false;
                    self.last_poll = Instant::now() - Duration::from_secs(5);
                    match res {
                        Ok(msg) => self.push_gui_log("INFO", msg),
                        Err(err) => self.push_gui_log("ERROR", err),
                    }
                }
                BgResult::ActionOk(m) => {
                    self.push_gui_log("INFO", m);
                }
                BgResult::ActionErr(m) => {
                    self.push_gui_log("ERROR", m);
                }
                BgResult::ProxyTested(id, res) => {
                    self.proxy_test_results.insert(id, res);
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

        if self.last_poll.elapsed() >= Duration::from_secs(1) {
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
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(14, 10)))
            .show(ctx, |ui| {
                render_header(self, ui);
            });

        if self.show_logs {
            egui::TopBottomPanel::bottom("bottom_logs")
                .resizable(true)
                .default_height(150.0)
                .min_height(100.0)
                .show(ctx, |ui| {
                    render_bottom_panel(self, ui);
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::same(14)))
            .show(ctx, |ui| {
                render_profile_list(self, ui);
            });

        render_profile_modal(self, ctx);
    }
}
