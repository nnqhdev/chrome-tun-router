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
struct PipeSecurity {
    sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR,
    sa: windows_sys::Win32::Security::SECURITY_ATTRIBUTES,
}

#[cfg(windows)]
unsafe impl Send for PipeSecurity {}

#[cfg(windows)]
impl PipeSecurity {
    fn for_local_users() -> Result<Self> {
        use std::ffi::c_void;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

        // Administrators full, SYSTEM full, Authenticated Users read/write.
        let sddl: Vec<u16> = "D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;GRGW;;;AU)\0"
            .encode_utf16()
            .collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd as *mut c_void,
            bInheritHandle: 0,
        };
        Ok(Self { sd, sa })
    }

    fn as_mut_ptr(&mut self) -> *mut std::ffi::c_void {
        &mut self.sa as *mut windows_sys::Win32::Security::SECURITY_ATTRIBUTES
            as *mut std::ffi::c_void
    }
}

#[cfg(windows)]
impl Drop for PipeSecurity {
    fn drop(&mut self) {
        if !self.sd.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::LocalFree(self.sd as _);
            }
            self.sd = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
pub async fn serve_ipc(endpoint: &str, _client_uid: Option<u32>, service: Arc<DaemonService>) -> Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut sec = PipeSecurity::for_local_users()?;
    let create_pipe = |first: bool, sec_ptr: *mut std::ffi::c_void| -> std::io::Result<_> {
        let mut opts = ServerOptions::new();
        opts.first_pipe_instance(first).reject_remote_clients(true);
        unsafe { opts.create_with_security_attributes_raw(endpoint, sec_ptr) }
    };

    let mut server = create_pipe(true, sec.as_mut_ptr())?;

    debug!("IPC Named Pipe listening at {endpoint}");
    loop {
        server.connect().await?;
        let connected = server;
        server = create_pipe(false, sec.as_mut_ptr())?;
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
