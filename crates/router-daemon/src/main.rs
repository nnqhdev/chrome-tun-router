#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc_server;
mod platform;
mod service;

use anyhow::Result;
use clap::Parser;
use service::DaemonService;
use shared::default_ipc_endpoint;
use std::sync::Arc;
use tokio::sync::Notify;
use tracing::info;

#[derive(Debug, Parser)]
#[command(name = "router-daemon", about = "Privileged TUN routing daemon for chrome-tun-router")]
struct Cli {
    /// IPC socket path (macOS) or Named Pipe path (Windows)
    #[arg(long, default_value_t = default_ipc_endpoint())]
    ipc_endpoint: String,

    /// Optional UID granted ownership of the Unix IPC socket
    #[arg(long)]
    client_uid: Option<u32>,

    /// Automatically start the TUN interface immediately on startup
    #[arg(long, default_value_t = false)]
    auto_start_tun: bool,
}

#[cfg(unix)]
fn raise_nofile_limit() {
    unsafe {
        let mut rl = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) != 0 {
            return;
        }
        for target in [65536 as libc::rlim_t, 10240 as libc::rlim_t] {
            let next = libc::rlimit {
                rlim_cur: target,
                rlim_max: if rl.rlim_max < target {
                    target
                } else {
                    rl.rlim_max
                },
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &next) == 0 {
                let mut verified = next;
                let _ = libc::getrlimit(libc::RLIMIT_NOFILE, &mut verified);
                info!(
                    "raised RLIMIT_NOFILE to soft={} hard={}",
                    verified.rlim_cur, verified.rlim_max
                );
                return;
            }
        }
        info!(
            "RLIMIT_NOFILE remains soft={} hard={}",
            rl.rlim_cur, rl.rlim_max
        );
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    #[cfg(unix)]
    raise_nofile_limit();

    let cli = Cli::parse();
    let shutdown_notify = Arc::new(Notify::new());
    let svc = Arc::new(DaemonService::with_shutdown(Arc::clone(&shutdown_notify)));

    if cli.auto_start_tun {
        if let Err(e) = svc.start_tun(None).await {
            tracing::error!("auto-start TUN failed: {e}");
        }
    }

    let svc_tree = Arc::clone(&svc);
    tokio::spawn(async move {
        svc_tree.start_process_tree_refresher().await;
    });

    let svc_ipc = Arc::clone(&svc);
    let endpoint = cli.ipc_endpoint.clone();
    let client_uid = cli.client_uid;
    let ipc_task = tokio::spawn(async move {
        if let Err(e) = ipc_server::serve_ipc(&endpoint, client_uid, svc_ipc).await {
            tracing::error!("IPC server error: {e:#}");
        }
    });

    info!(
        "router-daemon listening on {} (PID {})",
        cli.ipc_endpoint,
        std::process::id()
    );

    tokio::select! {
        res = tokio::signal::ctrl_c() => {
            res?;
            info!("received ctrl-c, stopping TUN and cleaning up routes...");
        }
        _ = shutdown_notify.notified() => {
            info!("received IPC shutdown, stopping TUN and cleaning up routes...");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    let _ = svc.stop_tun().await;
    ipc_task.abort();
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(&cli.ipc_endpoint);
    }
    Ok(())
}
