use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::process::Command;

pub fn find_daemon_binary() -> Result<PathBuf> {
    #[cfg(windows)]
    let bin_name = "router-daemon.exe";
    #[cfg(not(windows))]
    let bin_name = "router-daemon";

    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(bin_name));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target").join("release").join(bin_name));
        candidates.push(cwd.join("target").join("debug").join(bin_name));
    }

    for path in &candidates {
        if path.exists() {
            return Ok(path.clone());
        }
    }

    bail!(
        "{bin_name} not found next to router-gui (checked {:?})",
        candidates
    );
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn read_log_tail(path: &std::path::Path) -> String {
    std::fs::read_to_string(path)
        .ok()
        .map(|content| {
            let lines: Vec<&str> = content
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            lines
                .iter()
                .rev()
                .take(5)
                .copied()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "no log output".to_string())
}

#[cfg(target_os = "macos")]
fn escape_sh_single(s: &str) -> String {
    s.replace('\'', "'\\''")
}

#[cfg(target_os = "macos")]
fn escape_applescript_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(target_os = "macos")]
pub fn start_daemon_elevated() -> Result<String> {
    let bin = find_daemon_binary()?;
    let bin_str = bin.to_string_lossy();
    let uid = unsafe { libc::getuid() };

    let shell_cmd = format!(
        "ulimit -n 65536 2>/dev/null || ulimit -n 10240 2>/dev/null; '{}' --client-uid {} --auto-start-tun </dev/null >/tmp/chrome-tun-router-daemon.log 2>&1 &",
        escape_sh_single(&bin_str),
        uid
    );
    let script = format!(
        "do shell script \"{}\" with administrator privileges",
        escape_applescript_str(&shell_cmd)
    );

    let out = Command::new("osascript")
        .args(["-e", &script])
        .output()
        .context("failed to invoke macOS authorization prompt (osascript)")?;

    if out.status.success() {
        let endpoint = shared::default_ipc_endpoint();
        for _ in 0..40 {
            if std::os::unix::net::UnixStream::connect(&endpoint).is_ok() {
                return Ok(format!("Started router-daemon ({})", bin.display()));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let log_tail = read_log_tail(std::path::Path::new("/tmp/chrome-tun-router-daemon.log"));
        bail!("router-daemon failed to start (check permissions/VPN conflict): {log_tail}");
    }

    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("-128") || stderr.contains("User canceled") {
        bail!("Administrator authorization was canceled");
    }
    bail!("Failed to start router-daemon: {}", stderr.trim());
}

#[cfg(target_os = "windows")]
pub fn start_daemon_elevated() -> Result<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let bin = find_daemon_binary()?;
    let escaped = bin.to_string_lossy().replace('\'', "''");
    let ps_cmd = format!(
        "Start-Process -FilePath '{}' -ArgumentList '--auto-start-tun' -Verb RunAs",
        escaped
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("failed to invoke Windows UAC prompt via PowerShell")?;

    if out.status.success() {
        let endpoint = shared::default_ipc_endpoint();
        const ERROR_PIPE_BUSY: i32 = 231;
        for _ in 0..40 {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&endpoint)
            {
                Ok(_) => return Ok(format!("Started router-daemon ({})", bin.display())),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    return Ok(format!("Started router-daemon ({})", bin.display()));
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
        let log_path = std::env::temp_dir().join("chrome-tun-router-daemon.log");
        let log_tail = read_log_tail(&log_path);
        bail!("router-daemon.exe failed to start: {log_tail}");
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    bail!("UAC prompt declined or failed: {}", stderr.trim());
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn start_daemon_elevated() -> Result<String> {
    bail!("Automatic privilege elevation is only implemented on macOS and Windows");
}
