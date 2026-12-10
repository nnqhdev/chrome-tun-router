# Chrome TUN Router

A 100% Rust Chrome Profile Manager and OS-level per-profile TUN proxy router for **macOS (`utun`)** and **Windows (`Wintun`)**.

It launches the **real Google Chrome binary** with isolated `--user-data-dir` folders (no `--proxy-server` flag, no proxy extensions, no browser fingerprint modification) and transparently routes each profile's **entire process tree** (Browser + Chrome Network Service child processes) through its assigned upstream proxy at the OS TUN layer.

---

## Download Ready-to-Use Apps

Pre-built installers for end users (no Rust or CLI required) are available on [**GitHub Releases**](https://github.com/nnqhdev/chrome-tun-router/releases/latest):

- **macOS (Apple Silicon + Intel):** `Chrome-TUN-Router-macOS-Universal.dmg` — open DMG, drag **Chrome TUN Router.app** into **Applications**, open it (Right-click → Open on first launch if Gatekeeper prompts), then click **Start Daemon**.
- **Windows x64 (Installer):** `Chrome-TUN-Router-Windows-x64-Setup.exe` — double-click to install (bundles `router-daemon.exe` and official Microsoft-signed `wintun.dll`).
- **Windows x64 (Portable):** `Chrome-TUN-Router-Windows-x64-Portable.zip` — extract anywhere and run `Chrome TUN Router.exe`.

---

## Architecture

```text
+---------------------------------------+         +--------------------------------------------+
|   router-gui (egui, normal user)      |   IPC   |   router-daemon (root / Administrator)     |
| - Manages Chrome profiles & proxy cfg | <-----> | - Creates utun (macOS) / Wintun (Windows)  |
| - Spawns real Chrome (--user-data-dir)|         | - Tracks Chrome child PID trees (250ms)    |
| - Displays live TCP/UDP/DNS counters  |         | - Runs smoltcp TCP/IP + UDP/DNS router     |
+---------------------------------------+         | - Binds outbound sockets to physical NIC   |
                                                  +--------------------------------------------+
```

### Key Network Behaviors
- **Process-tree tracking:** Chrome spawns its Network Service as a child utility process. `router-daemon` tracks all descendant PIDs of each launched Chrome root PID (`libproc` on macOS, `Toolhelp32` on Windows) and matches sockets directly to profiles.
- **SOCKS5 (`user:pass`):** Supports TCP `CONNECT` and UDP `ASSOCIATE`.
- **HTTP/HTTPS `CONNECT` (`user:pass`):** Supports TCP `CONNECT`. Non-DNS UDP traffic (WebRTC, QUIC/HTTP3) is **dropped fail-closed** so it never leaks over your physical NIC.
- **DNS-over-TCP & IPv6 DNS guard:** DNS queries (`:53`) from tracked profiles are forwarded over TCP through the profile's upstream proxy (falling back to `1.1.1.1:53` when the host DNS is a local RFC1918 router IP). Optionally synthesizes empty `NOERROR` responses for `AAAA` queries to prevent IPv6 leaks on IPv4 proxies.
- **No routing loops:** All daemon outbound sockets bind directly to the physical default interface (`IP_BOUND_IF` on macOS, `IP_UNICAST_IF` on Windows) before connecting.
- **Automatic route cleanup:** Split-default routes (`0.0.0.0/1` and `128.0.0.0/1`) are managed by an RAII `RouteGuard` and automatically deleted when TUN stops or the daemon receives `Ctrl+C` / `SIGTERM`.

---

## Running on macOS

No Apple Developer certificate or SIP modification is needed—`utun` is built into the macOS kernel and only requires `root` for `router-daemon`.

- **Quick start script:**
  ```bash
  ./scripts/run-macos.sh
  ```
- **Or manually in two terminals:**
  1. Build the workspace:
     ```bash
     cargo build --release --workspace
     ```
  2. Terminal 1 — Start the privileged daemon (as root):
     ```bash
     sudo ./target/release/router-daemon
     ```
     *(Or for dev: `sudo cargo run -p router-daemon`. The daemon reads `SUDO_UID` so your normal user can connect to `/tmp/chrome-tun-router.sock`.)*
  3. Terminal 2 — Start the GUI (as your normal user):
     ```bash
     ./target/release/router-gui
     ```
     *(Or `cargo run -p router-gui`.)*

---

## Running on Windows

No custom kernel driver or EV Code Signing certificate is needed—the daemon dynamically loads the official Microsoft-signed `wintun.dll` from WireGuard.

1. **Download `wintun.dll`:**
   Download the official archive from [https://www.wintun.net/](https://www.wintun.net/) and place `wintun\bin\amd64\wintun.dll` in the same folder as `router-daemon.exe` (`target\release\wintun.dll`).

2. **Quick start script (PowerShell):**
   ```powershell
   .\scripts\run-windows.ps1
   ```
   *(Or manually build with `cargo build --release --workspace`, start `router-daemon.exe` as Administrator, and launch `router-gui.exe` as your normal user over `\\.\pipe\chrome-tun-router`.)*

---

## Diagnostics & Verification

- **Test Proxy button:** Measures proxy latency, checks TCP + UDP Associate / HTTP CONNECT readiness, and queries `api.ipify.org` over the proxy tunnel to show the live **Exit IP**.
- **Verification commands (all passing with 0 warnings):**
  ```bash
  cargo check --workspace
  cargo test --workspace
  cargo check --workspace --target x86_64-pc-windows-gnu
  cargo build --release --workspace
  ```
