use anyhow::{Context, Result};
use shared::{default_ipc_endpoint, IpcRequest, IpcResponse};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::timeout;

const IPC_TIMEOUT: Duration = Duration::from_secs(2);

async fn roundtrip_stream<S>(stream: S, req: &IpcRequest) -> Result<IpcResponse>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (rd, mut wr) = tokio::io::split(stream);
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    wr.write_all(line.as_bytes()).await?;
    wr.flush().await?;

    let mut reader = BufReader::new(rd);
    let mut resp_line = String::new();
    let n = reader.read_line(&mut resp_line).await?;
    if n == 0 {
        anyhow::bail!("daemon closed IPC connection without response");
    }
    let resp: IpcResponse = serde_json::from_str(resp_line.trim())?;
    Ok(resp)
}

#[cfg(unix)]
pub async fn send_ipc_request(endpoint: &str, req: IpcRequest) -> Result<IpcResponse> {
    use tokio::net::UnixStream;
    let ep = endpoint.to_string();
    timeout(IPC_TIMEOUT, async move {
        let stream = UnixStream::connect(&ep)
            .await
            .with_context(|| format!("cannot connect to daemon socket {ep}"))?;
        roundtrip_stream(stream, &req).await
    })
    .await
    .context("IPC request timed out")?
}

#[cfg(windows)]
pub async fn send_ipc_request(endpoint: &str, req: IpcRequest) -> Result<IpcResponse> {
    use tokio::net::windows::named_pipe::ClientOptions;
    let ep = endpoint.to_string();
    timeout(IPC_TIMEOUT, async move {
        const ERROR_PIPE_BUSY: i32 = 231;
        let client = loop {
            match ClientOptions::new().open(&ep) {
                Ok(c) => break c,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => {
                    return Err(anyhow::Error::new(e))
                        .with_context(|| format!("cannot open daemon pipe {ep}"));
                }
            }
        };
        roundtrip_stream(client, &req).await
    })
    .await
    .context("IPC request timed out")?
}

pub fn default_endpoint() -> String {
    default_ipc_endpoint()
}
