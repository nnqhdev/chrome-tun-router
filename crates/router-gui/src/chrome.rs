use anyhow::{bail, Context, Result};
use shared::Profile;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub fn detect_chrome_binary() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
        ];
        if let Ok(home) = std::env::var("HOME") {
            let user_apps = PathBuf::from(home).join("Applications");
            candidates.push(user_apps.join("Google Chrome.app/Contents/MacOS/Google Chrome"));
            candidates.push(
                user_apps.join("Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary"),
            );
        }
        for p in candidates {
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    #[cfg(target_os = "windows")]
    {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Ok(base) = std::env::var(env_key) {
                candidates.push(
                    PathBuf::from(base)
                        .join("Google")
                        .join("Chrome")
                        .join("Application")
                        .join("chrome.exe"),
                );
            }
        }
        for p in candidates {
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Launches the real Chrome binary with an isolated `--user-data-dir`.
/// Intentionally passes NO `--proxy-server` flag and installs NO extensions:
/// all traffic isolation happens transparently at the OS TUN layer.
pub fn launch_chrome(profile: &Profile) -> Result<Child> {
    let binary: PathBuf = match &profile.chrome_binary_override {
        Some(p) if !p.as_os_str().is_empty() => p.clone(),
        _ => detect_chrome_binary().context(
            "Google Chrome executable not found; specify Chrome path override in profile settings",
        )?,
    };

    if !Path::new(&binary).exists() {
        bail!("Chrome binary does not exist at {}", binary.display());
    }

    std::fs::create_dir_all(&profile.user_data_dir).with_context(|| {
        format!(
            "failed to create user data dir {}",
            profile.user_data_dir.display()
        )
    })?;

    let mut cmd = Command::new(&binary);
    cmd.arg(format!("--user-data-dir={}", profile.user_data_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check");

    cmd.spawn()
        .with_context(|| format!("failed to launch Chrome at {}", binary.display()))
}

pub fn kill_chrome_tree(root_pid: u32) {
    if root_pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let _ = Command::new("pkill")
            .args(["-9", "-P", &root_pid.to_string()])
            .output();
        unsafe {
            libc::kill(root_pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &root_pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
}
