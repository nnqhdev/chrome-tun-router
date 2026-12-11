# AGENTS.md — Chrome TUN Router

Official project root: `/Users/quochung/Project/Outlier`  
Remote: `https://github.com/nnqhdev/chrome-tun-router` (branch `main`)

## 1. Repository Layout

- `crates/shared`: Shared models (`Profile`, `ProxyConfig`, `Ipv6Mode`, `DaemonStatus`), IPC schema (`IpcRequest`/`IpcResponse`), proxy URI parsing, and atomic `profiles.json` storage (`ProjectDirs`).
- `crates/router-core`: User-space `smoltcp` TCP/IP bridge (`netstack.rs`), TUN packet routing (`engine.rs`), PID policy table (`policy.rs`), per-profile `DnsCache` & DNS-over-TCP (`dns.rs`), SOCKS5 & HTTP CONNECT clients with per-proxy throttling and `429`/`503` backoff (`proxy/`).
- `crates/router-daemon`: Privileged TUN daemon (`utun` on macOS, `wintun.dll` on Windows), physical interface socket binding (`IP_BOUND_IF` / `IP_UNICAST_IF`), 250ms descendant PID tree tracking, RAII `RouteGuard`, IPC server, and daemon-side Kill Switch (`service.rs`).
- `crates/router-gui`: `eframe`/`egui` GUI launching real Google Chrome (`--user-data-dir`, no `--proxy-server`, no extensions), `wgpu` primary renderer with `glow` fallback (`main.rs`), VI/EN localization (`i18n.rs`), global theme (`theme.rs`), and GUI-side Kill Switch (`app.rs`, `chrome.rs`).
- `assets/`: App icons, logos, bundled `fonts/Inter-Regular.ttf` (`OFL-Inter.txt`), and `profile-avatar.png`.
- `packaging/` & `.github/workflows/release.yml`: macOS Universal `.dmg` and Windows x64 `Setup.exe` / `Portable.zip` build scripts.

## 2. Critical Invariants & Pitfalls

- **Kill Switch ordering (never leak real IP):** Proxied Chrome profiles must register synchronously before Chrome traffic relies on direct fallback, and `terminate_process_tree` / `kill_chrome_tree` MUST kill all proxied Chrome process trees **before** dropping `RouteGuard` or stopping TUN. Unknown/deleted profiles in `running_children` fail closed (treated as proxied).
- **Renderer compatibility:** Keep `eframe` with `features = ["persistence", "wgpu"]` plus default `glow` fallback, and keep Windows `wgpu` `dx12` enabled in `crates/router-gui/Cargo.toml` so Windows machines/VMs without OpenGL 2.0+ (using DirectX 12 / WARP) still open the GUI cleanly.
- **Bundled Inter font glyph gaps:** `Inter-Regular.ttf` does not include `◐`, `⋯`, `▾`, or `▴`. Use `○`, `…`, or draw UI shapes with `egui::Painter` (as in `chevron_button`).
- **Compiler warning hygiene:** Always pass explicit `f32` literals such as `1.0_f32` to `egui::Stroke::new(...)`. Keep workspace crates at **0 warnings**.
- **Privacy & secrets:** Never commit `profiles.json`, logs, or any user proxy IPs/credentials into source files, docs, or commit messages.

## 3. Standing Workflow Rules

- **Verify before claiming done or committing:** Run in `/Users/quochung/Project/Outlier`:
  ```bash
  cargo test --workspace && cargo check --workspace --target x86_64-pc-windows-gnu && cargo build --release --workspace
  ```
- **Always commit and push after every verified update:** Check `git status --short` (no `target/`, `dist/`, secrets, or `profiles.json`), commit cleanly, and run `git push origin main`. Do not create or push `v*` release tags unless explicitly requested.
- **Keep `PROJECT_STATUS.md` up to date** whenever major features, bug fixes, or milestones change.
