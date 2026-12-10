use crate::service::DaemonService;
use anyhow::Result;
use shared::{IpcRequest, IpcResponse};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tracing::{debug, warn};

async fn handle_stream<S>(stream: S, service: Arc<DaemonService>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (rd, mut wr) = tokio::io::split(stream);
    let mut lines = BufReader::new(rd).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<IpcRequest>(trimmed) {
            Ok(req) => service.handle_request(req).await,
            Err(e) => IpcResponse::Error {
                message: format!("invalid IPC JSON: {e}"),
            },
        };
        match serde_json::to_string(&resp) {
            Ok(mut json) => {
                json.push('\n');
                if wr.write_all(json.as_bytes()).await.is_err() {
                    break;
                }
            }
            Err(e) => {
                warn!("failed to serialize IPC response: {e}");
                break;
            }
        }
    }
}

#[cfg(unix)]
pub async fn serve_ipc(endpoint: &str, client_uid: Option<u32>, service: Arc<DaemonService>) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    let path = std::path::Path::new(endpoint);
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;

    // Allow unprivileged GUI user to connect to the root-owned socket.
    let uid = client_uid.or_else(|| {
        std::env::var("SUDO_UID")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
    });
    if let Some(uid) = uid {
        if let Ok(c_path) = CString::new(endpoint) {
            unsafe {
                libc::chown(c_path.as_ptr(), uid as libc::uid_t, u32::MAX as libc::gid_t);
            }
        }
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660));
    } else {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666));
    }

    debug!("IPC Unix socket listening at {endpoint}");
    loop {
        let (stream, _) = listener.accept().await?;
        let svc = Arc::clone(&service);
        tokio::spawn(async move {
            handle_stream(stream, svc).await;
        });
    }
}

#[cfg(windows)]
pub async fn serve_ipc(endpoint: &str, _client_uid: Option<u32>, service: Arc<DaemonService>) -> Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(endpoint)?;

    debug!("IPC Named Pipe listening at {endpoint}");
    loop {
        server.connect().await?;
        let connected = server;
        server = ServerOptions::new().create(endpoint)?;
        let svc = Arc::clone(&service);
        tokio::spawn(async move {
            handle_stream(connected, svc).await;
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::net::UnixStream;

    #[tokio::test]
    async fn unix_ipc_ping_roundtrip() {
        let sock_path = std::env::temp_dir()
            .join(format!("ctr_ipc_test_{}.sock", uuid::Uuid::new_v4()))
            .to_string_lossy()
            .into_owned();
        let svc = Arc::new(DaemonService::new());
        let sock_clone = sock_path.clone();
        let server_task = tokio::spawn(async move {
            let _ = serve_ipc(&sock_clone, None, svc).await;
        });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let mut client = UnixStream::connect(&sock_path).await.unwrap();
        let req = serde_json::to_string(&IpcRequest::Ping).unwrap() + "\n";
        client.write_all(req.as_bytes()).await.unwrap();

        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
        assert!(matches!(resp, IpcResponse::Pong { .. }));

        server_task.abort();
        let _ = std::fs::remove_file(&sock_path);
    }
}
