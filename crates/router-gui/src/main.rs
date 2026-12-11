#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod chrome;
mod daemon_launcher;
mod i18n;
mod ipc_client;
mod theme;
mod ui;

use app::RouterApp;
use eframe::egui;
use std::sync::Arc;

fn load_window_icon() -> Option<Arc<egui::IconData>> {
    let bytes = include_bytes!("../../../assets/icon-256.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }))
}

fn native_options(renderer: eframe::Renderer) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([920.0, 620.0])
        .with_min_inner_size([840.0, 540.0]);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions {
        viewport,
        renderer,
        ..Default::default()
    }
}

fn run(renderer: eframe::Renderer) -> eframe::Result {
    tracing::info!("starting GUI with {renderer:?} renderer");
    eframe::run_native(
        "Chrome TUN Router",
        native_options(renderer),
        Box::new(|cc| Ok(Box::new(RouterApp::new(cc)))),
    )
}

#[cfg(windows)]
fn show_startup_error(msg: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let title: Vec<u16> = "Chrome TUN Router\0".encode_utf16().collect();
    let body: Vec<u16> = format!(
        "Không thể mở cửa sổ ứng dụng (cần DirectX 12 hoặc OpenGL 2.0+).\n\n{msg}"
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();

    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_startup_error(_msg: &str) {}

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let result = match run(eframe::Renderer::Wgpu) {
        Err(err) => {
            tracing::warn!("wgpu renderer failed ({err}); falling back to OpenGL");
            run(eframe::Renderer::Glow)
        }
        ok => ok,
    };
    if let Err(err) = &result {
        tracing::error!("GUI failed to start: {err}");
        show_startup_error(&err.to_string());
    }
    result
}
