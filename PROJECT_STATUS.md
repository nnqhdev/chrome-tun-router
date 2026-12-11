# Chrome TUN Router — Tổng quan & Tiến độ Dự án

- **Thư mục dự án chính thức:** `/Users/quochung/Project/Outlier`
- **Repository GitHub:** https://github.com/nnqhdev/chrome-tun-router (nhánh `main`)
- **Mốc commit hiện tại:** `b797d24`

---

## 1. Tổng quan kiến trúc

Ứng dụng desktop viết bằng Rust gồm **4 crate** trong workspace, chạy trên **macOS (`utun`)** và **Windows (`Wintun`)**:

- **`crates/shared`**: Kiểu dữ liệu cấu hình (`Profile`, `ProxyConfig`, `Ipv6Mode`), IPC (`IpcRequest`/`IpcResponse`), bộ parse proxy URI, và lưu trữ nguyên tử `profiles.json` trong thư mục app-data của hệ điều hành (`ProjectDirs`: `~/Library/Application Support/local.chrome-tun-router.chrome-tun-router` trên macOS, `%APPDATA%\chrome-tun-router\chrome-tun-router` trên Windows).
- **`crates/router-core`**: Lõi định tuyến mạng user-space (`smoltcp` TCP/IP, UDP NAT, `DnsCache` theo từng profile, DNS-over-TCP qua proxy, SOCKS5 TCP + UDP Associate, HTTP `CONNECT` kèm điều tiết kết nối và retry, kiểm tra IPv6 uplink, bảng chính sách `PolicyTable` theo cây PID).
- **`crates/router-daemon`**: Tiến trình chạy quyền root/Administrator (`utun` trên macOS, `wintun.dll` trên Windows), gắn split-default routes (`0.0.0.0/1`, `128.0.0.0/1`, `::/1`, `8000::/1`), bind socket ra card vật lý (`IP_BOUND_IF` / `IP_UNICAST_IF`) để tránh routing loop, theo dõi cây PID con của từng Chrome (`libproc` / `Toolhelp32`), phục vụ IPC qua Unix socket (`/tmp/chrome-tun-router.sock`) hoặc Named Pipe (`\\.\pipe\chrome-tun-router`).
- **`crates/router-gui`**: Giao diện `eframe`/`egui` chạy quyền user thường; khởi chạy trình duyệt Google Chrome thật với `--user-data-dir` tách biệt (không cài extension proxy, không truyền `--proxy-server`, không chỉnh fingerprint trình duyệt) và thực thi Kill Switch.

---

## 2. Tiến độ đã hoàn thành (tính đến commit `b797d24`)

### Core mạng & độ ổn định
- User-space TCP/IP qua `smoltcp` (buffer `128 KB` / `256 KB`), gửi TCP RST ngay (`sock.abort()`) khi dial upstream lỗi.
- Hỗ trợ **SOCKS5** (TCP + UDP Associate) và **HTTP `CONNECT`** (TCP + chặn UDP non-DNS fail-closed).
- **Điều tiết & chống quá tải HTTP CONNECT:** giới hạn tối đa 4 handshake `CONNECT` đồng thời mỗi proxy, tự động đợi cooldown và retry tối đa 4 lần (backoff `300ms / 600ms / 1200ms` + jitter) khi proxy trả `429 Too Many Requests`, `503`, hoặc đóng kết nối sớm.
- **DNS-over-TCP & Cache DNS theo profile:** chuyển truy vấn DNS (`:53`) đi xuyên qua proxy (fallback `1.1.1.1:53` nếu DNS máy là IP nội bộ router), lưu cache riêng từng profile (TTL 30–300s, tối đa 1024 mục) để giảm tải proxy; tổng hợp `AAAA` rỗng khi chặn IPv6 DNS.
- **Chính sách IPv6 & Uplink Health Gate:** cấu hình IPv6 riêng cho từng hồ sơ (`Chặn` / `Trực tiếp` / `Qua proxy`); daemon tự kiểm tra kết nối IPv6 ra ngoài mỗi 30s (`probe_ipv6_uplink`), nếu mạng gốc không thông IPv6 sẽ từ chối nhanh IPv6 direct bằng `ICMPv6 Prohibited` để các app bên ngoài chuyển ngay sang IPv4 mà không bị treo.
- **TCP Keepalive:** bật `TcpKeepalive` (30s idle / 10s interval) trên kết nối outbound của daemon.

### Bảo mật chống lộ IP thật (Kill Switch — Fail-Closed)
- **Đăng ký đồng bộ khi mở hồ sơ dùng proxy:** GUI gửi `RegisterProfile` đồng bộ và kiểm tra daemon trả OK (daemon từ chối nếu TUN chưa chạy); nếu lỗi, GUI đóng ngay tiến trình Chrome vừa mở.
- **Đóng cây tiến trình Chrome trước khi gỡ route TUN:** khi bấm tắt Proxy (`Proxy: BẬT` -> `TẮT`), bấm dừng hồ sơ, hoặc daemon dừng/mất kết nối, cả GUI (`kill_chrome_tree`) và daemon (`terminate_process_tree` + chờ root PID thoát) đều đóng toàn bộ cây tiến trình Chrome dùng proxy **trước khi** hạ `RouteGuard`. GUI tăng tần suất kiểm tra daemon lên `500ms` khi đang chạy hồ sơ có proxy.

### Giao diện (GUI)
- Chuyển `eframe` sang **`wgpu`** (DirectX 12 + WARP fallback trên Windows, Metal trên macOS) với cơ chế tự fallback về OpenGL (`glow`) và hiển thị hộp thoại `MessageBoxW` trên Windows nếu không khởi tạo được đồ hoạ.
- Theme toàn cục Light/Dark ([theme.rs](crates/router-gui/src/theme.rs)), font Inter tiếng Việt ([assets/fonts/Inter-Regular.ttf](assets/fonts/Inter-Regular.ttf)), nút chuyển ngôn ngữ `EN | VI`, avatar tùy chỉnh cho mọi card ([assets/profile-avatar.png](assets/profile-avatar.png)).
- Khung nhật ký & tiến trình ở đáy màn hình hiện sẵn mặc định, có nút mũi tên thu gọn/mở rộng ở bên phải và tự lưu trạng thái.
- Hỗ trợ kiểm tra từng proxy (`Kiểm tra`) hoặc kiểm tra hàng loạt song song (`Kiểm tra hết`). Đã gỡ bỏ thanh tóm tắt/tìm kiếm, nút bật/tắt log trên header và modal nhập danh sách theo yêu cầu tinh gọn giao diện.

### Đóng gói & CI
- Workflow [.github/workflows/release.yml](.github/workflows/release.yml) build **macOS Universal `.dmg`** (`aarch64` + `x86_64`) và **Windows x64 `Setup.exe` + `Portable.zip`** (kèm `wintun.dll` 0.14.1 xác thực SHA-256) khi push tag `v*` hoặc chạy thủ công.

---

## 3. Trạng thái kiểm thử đã xác nhận

- **`cargo test --workspace`:** **26/26** unit tests pass (`router-core`: 18, `router-daemon`: 2, `shared`: 6).
- **`cargo check --workspace --target x86_64-pc-windows-gnu`:** pass, 0 cảnh báo từ code dự án.
- **Kiểm thử thực tế:**
  - **macOS:** đã kiểm tra giao diện `wgpu`/Metal, kiểm tra luồng proxy và chẩn đoán log daemon.
  - **Windows 11 Pro ARM64 VM:** đã kiểm thử Wintun tunnel, GUI `wgpu`/DX12, và kiểm tra rò rỉ trên `ipleak.net` (đúng IP proxy, DNS đi qua Cloudflare qua proxy, WebRTC ẩn `.local`, chặn IPv6 thành công).

---

## 4. Đang làm & Việc tiếp theo (Backlog)

1. **Dọn tiến trình daemon cũ & test thực tế sau bản vá `b797d24`:**
   - Chạy `sudo pkill -f router-daemon` một lần trên Mac để dừng 2 daemon cũ còn sót từ trước (`PID 18272`, `18708`), rồi bật lại Proxy và xác nhận độ ổn định kết nối + Kill Switch khi tắt Proxy.
   - Sau khi đã dừng hẳn các daemon cũ đó, có thể xoá thư mục cũ `~/.gemini/antigravity/scratch/chrome-tun-router`.
2. **Phát hành bản cài đặt mới cho Windows/macOS:**
   - Build lại `Chrome-TUN-Router-Windows-x64-Portable.zip` hoặc tạo tag mới (ví dụ `v0.1.1`) để GitHub Actions tự build `.dmg`, `Setup.exe`, và `Portable.zip`.
3. **Cải tiến tùy chọn:**
   - Lọc bớt log shader HLSL của `wgpu` trên Windows để file log gọn hơn.
   - Cho phép tùy chọn máy chủ DNS upstream riêng cho từng hồ sơ (ngoài mặc định `1.1.1.1:53` khi DNS host là IP nội bộ).

---

## 5. Lệnh thường dùng

```bash
# Chạy toàn bộ unit test
cargo test --workspace

# Kiểm tra biên dịch chéo sang Windows x64
cargo check --workspace --target x86_64-pc-windows-gnu

# Build bản release trên macOS và chạy GUI
cargo build --release --workspace
./target/release/router-gui

# Build bản release Windows x64 trên macOS (MinGW)
cargo build --release --workspace --target x86_64-pc-windows-gnu

# Dọn daemon cũ trên macOS nếu còn kẹt route
sudo pkill -f router-daemon

# Phát hành bản build mới trên GitHub Actions
git tag v0.1.1 && git push origin v0.1.1
```
