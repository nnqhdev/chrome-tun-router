#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "[1/3] Building release binaries (router-daemon & router-gui)..."
cargo build --release --workspace

DAEMON_BIN="$ROOT_DIR/target/release/router-daemon"
GUI_BIN="$ROOT_DIR/target/release/router-gui"

echo "[2/3] Starting router-daemon as root (you may be prompted for sudo password)..."
sudo -b "$DAEMON_BIN" --client-uid "$(id -u)" --auto-start-tun

sleep 1
echo "[3/3] Launching router-gui as $(whoami)..."
"$GUI_BIN"
