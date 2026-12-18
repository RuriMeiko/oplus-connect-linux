<div align="center">

# O+ Connect for Linux

**Native Linux companion for OPPO, OnePlus, and realme phones running ColorOS.**

<p align="center">
  <a href="#requirements"><img src="https://img.shields.io/badge/platform-Linux%20x86__64-blue.svg" height="20" alt="Platform" /></a>
  <a href="#requirements"><img src="https://img.shields.io/badge/display-Wayland%20%2F%20X11-informational.svg" height="20" alt="Wayland" /></a>
  <a href="#architecture"><img src="https://img.shields.io/badge/backend-Rust%20%2B%20GPUI-orange.svg" height="20" alt="Rust" /></a>
  <a href="#what-works"><img src="https://img.shields.io/badge/ColorOS-15%20%2F%2016%20%2F%2017-0066FF.svg" height="20" alt="ColorOS" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green.svg" height="20" alt="MIT License" /></a>
</p>

[Features](#what-works) · [Architecture](#architecture) · [Requirements](#requirements) · [Installation](#installation) · [Usage](#usage) · [Environment Flags](#environment-flags) · [Troubleshooting](#troubleshooting) · [Credits](#credits)

</div>

---

**O+ Connect for Linux** brings OPPO's O+ Connect ecosystem natively to Linux desktops. Written in Rust, it speaks ColorOS's native **OAF**, **SCP/UKEY2**, **DataBus**, **OShare**, and **Odmf WebRTC** protocols via `oplus-connectd`, paired with a native **GPUI** desktop app (`oplus-connect-ui`) and a file-manager quick-send helper (`oplus-send`).

> This repository is an active continuation built on top of [Reiux/oplus-connect-linux](https://github.com/Reiux/oplus-connect-linux) (MIT), adding a full native GPUI UI, bidirectional screen casting with audio (Phone ↔ PC + Linux remote control via XDG Desktop Portal), `oplus-send`, 2.4GHz Bluetooth coexistence fixes, and popup-free reconnect behavior.

## Preview

| Main Window | Screen Mirroring (GPUI) |
| :---: | :---: |
| ![Main Window](docs/screenshots/main-window.png) | ![Cast Window](docs/screenshots/cast-window.png) |

## What works

| Feature | Details |
| :--- | :--- |
| **Pairing & LAN discovery** | QR code pairing, LAN SDP (`239.255.255.250:10150`) + mDNS discovery, and optional BLE discovery/advertising (`0x079A` / `FD70`). |
| **Phone → PC screen mirroring + audio** | H.264 over WebRTC (`vah264dec` hardware decode with automatic `avdec_h264` fallback), full mouse, keyboard, scroll, and pinch-to-zoom input, multi-window app casting, plus native WebRTC Opus audio → PipeWire (with automatic `scrcpy` raw PCM over USB/Wireless ADB or Bluetooth A2DP Sink fallback). |
| **PC → Phone screen cast & remote Linux control + audio** | Cast your Linux desktop to your phone via XDG Desktop Portal (`ScreenCast` + `RemoteDesktop` over PipeWire), stream system audio (`@DEFAULT_MONITOR@` → Opus PT 111), and control your Linux desktop remotely from your phone touchscreen. |
| **Remote wake & OLED off** | Casting while your phone is asleep wakes it over native ReverseControl so you can enter your PIN; after unlock, ColorOS `CastManagerService` turns the physical OLED off without locking the phone. |
| **File transfers, `oplus-send` & WebDAV** | High-speed OShare transfers in both directions, drag-and-drop onto the cast window or floating drop zone, right-click desktop send helper (`oplus-send --direct`), and a local WebDAV share at `webdav://127.0.0.1:46899/`. |
| **Clipboard & notifications** | Two-way text clipboard sync, phone screenshot sync to the Wayland clipboard (`MaterialFlow`), and desktop notification forwarding. |
| **2.4GHz wireless friendly** | Continuous BLE scanning and peripheral advertising are **disabled by default** to prevent 2.4GHz wireless keyboard/mouse interference on combo Wi-Fi/BT adapters (e.g., Intel AX201). |
| **Cast tools** | macOS-style cast titlebar, auto-hiding Back / Home / Recents pill, `Alt+A` PNG screenshots (`~/Pictures/O+Connect/`), and an optional `WASD` + `Space/J/K/L` game keymap. |

## Architecture

```text
┌──────────────────────────────────┐      UDS IPC       ┌────────────────────────────────────────┐
│  oplus-connect-ui (GPUI native)  │ ◄────────────────► │        oplus-connectd (Rust)           │
│  Main window · Cast · Drop zone  │   /tmp/oplus-*     │  OAF · SCP/UKEY2 · DataBus · OShare    │
└──────────────────────────────────┘                    │  Odmf WebRTC (Phone↔PC Video + Opus)   │
                                                        │  XDG RemoteDesktop / PipeWire Portal   │
┌──────────────────────────────────┐                    └───────────────────┬────────────────────┘
│  oplus-send (Right-click helper) │ ─── /tmp/oplus-connectd.sock ──────────┤
└──────────────────────────────────┘                                        ▼
                                                                 ColorOS 15 / 16 / 17 Phone
```

- **`crates/oplus-connectd`**: Rust background daemon handling LAN/BLE discovery, pairing, encrypted DataBus/OShare channels, bidirectional WebRTC H.264 + Opus transport, ReverseControl input, XDG `RemoteDesktop`/`ScreenCast` portal capture, and audio supervision.
- **`crates/oplus-connect-ui`**: Native GPUI desktop app (sidebar, device home, file manager, phone cast window, PC-to-phone remote cast toggle, notifications, settings) plus a GTK4/WebKit OPPO account login dialog.
- **`crates/oplus-send`**: Native file-manager / CLI helper to send files directly to `oplus-connectd`.

See also [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/PROTOCOL.md](docs/PROTOCOL.md), [docs/LINUX_INTEGRATION.md](docs/LINUX_INTEGRATION.md), and [docs/OOBKEY_PROTOCOL.md](docs/OOBKEY_PROTOCOL.md).

## Requirements

- Rust toolchain (`cargo` + `rustup`; `rust-toolchain.toml` pins `nightly-2026-11-03` for GPUI 0.3)
- `7z` (`p7zip`), `python3`, `ffmpeg`, `wl-clipboard` (Wayland)
- GTK4, libadwaita, WebKitGTK 6, PipeWire, XDG Desktop Portal (`xdg-desktop-portal` + compositor backend)
- GStreamer (`base`, `good`, `bad`, `ugly`/`libav` for `x264enc`/`avdec_h264`, and optionally `va` for hardware `vah264dec`)
- Optional: `scrcpy` and `adb` for wired/wireless raw PCM cast audio fallback

**Arch / CachyOS**

```bash
sudo pacman -S --needed rust p7zip python ffmpeg wl-clipboard \
  gtk4 libadwaita webkitgtk-6.0 gstreamer gst-plugins-base gst-plugins-good \
  gst-plugins-bad gst-plugins-ugly gst-libav gst-plugin-va scrcpy android-tools
```

**Fedora**

```bash
sudo dnf install rust cargo p7zip p7zip-plugins python3 ffmpeg wl-clipboard \
  gtk4-devel libadwaita-devel webkitgtk6.0-devel gstreamer1-devel \
  gstreamer1-plugins-base-devel gstreamer1-plugins-good gstreamer1-plugins-bad-free \
  gstreamer1-plugins-ugly gstreamer1-libav gstreamer1-vaapi android-tools
```

**Ubuntu / Debian**

```bash
sudo apt install cargo p7zip-full python3 ffmpeg wl-clipboard \
  libgtk-4-dev libadwaita-1-dev libwebkitgtk-6.0-dev libgstreamer1.0-dev \
  libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-plugins-ugly gstreamer1.0-libav gstreamer1.0-vaapi gstreamer1.0-pipewire \
  scrcpy adb
```

## Installation

This repository contains no proprietary OPPO binaries. Download the official macOS `O+Connect.dmg` installer from [connect.oppo.com](https://connect.oppo.com/), then run the installer script:

```bash
git clone https://github.com/RuriMeiko/oplus-connect-linux.git
cd oplus-connect-linux
chmod +x install.sh
./install.sh --dmg ~/Downloads/O+Connect.dmg
```

`install.sh` extracts the required cast icon assets from the official DMG locally, builds `oplus-connectd`, `oplus-connect-ui`, and `oplus-send` in release mode, and installs them into `~/.local/share/oplus-connect` with a launcher at `~/.local/bin/oplus-connect` and a desktop entry at `~/.local/share/applications/oplus-connect.desktop`.

### Optional: wired USB TUN mode

To use wired USB networking without enabling Android USB tethering, grant `CAP_NET_ADMIN` to the installed daemon binary once:

```bash
sudo setcap cap_net_admin+ep ~/.local/share/oplus-connect/bin/oplus-connectd
```

## Usage

- **Launch**: Open **O+ Connect** from your application menu or run `oplus-connect` in a terminal.
- **First-time pairing**: Click **+ Add device** in O+ Connect and scan the QR code from your phone (**Settings → Connection & sharing → Multi-Screen Connect**).
- **Reconnecting without a popup**:
  - From your phone: unlock the phone and tap your Linux PC in **O+ Connect / Multi-Screen Connect** — phone-initiated reconnects are accepted silently with **zero confirmation popup**.
  - From your PC: click **Connect** in the UI (or run `oplus-connectd --send "connect <phone_ip>"`) and tap **Allow** on the phone.
- **Phone → PC mirroring**: Click **Screen Mirroring** (or pick an app to open in its own floating window).
  - `Alt+A`: Save a PNG screenshot to `~/Pictures/O+Connect/`.
  - `Esc`: Back (in cast window).
  - Hover the bottom edge of the cast window for Back / Home / Recents; open `...` in the titlebar to switch audio output (`PC` / `Phone` / `Both`), rotate, or toggle the `WASD` game keymap.
- **PC → Phone (Remote Control Linux)**: Click **Chiếu màn hình máy tính** in the UI (or run `oplus-connectd --send "expand start 2"`), approve the XDG Desktop Portal prompt, and control your Linux desktop from your phone with system audio.
- **File manager access**: Open `webdav://127.0.0.1:46899/` in Dolphin or Nautilus to browse `~/Downloads/O+Connect/` and auto-upload dropped files to your phone.

## Environment Flags

| Variable | Default | Description |
| :--- | :---: | :--- |
| `OPLUS_BLE_SCAN=1` | Off | Enable background BlueZ BLE Central scanning (disabled by default to avoid 2.4GHz wireless keyboard/mouse interference). |
| `OPLUS_BLE_ADV=1` | Off | Enable BlueZ BLE Cross-Wakeup broadcast advertising (disabled by default for 2.4GHz coexistence). |
| `OPLUS_AUTO_DIAL_PROMPT=1` | Off | Re-enable background PC → Phone `UKEY2` auto-dialing (triggers ColorOS's 20s confirmation popup; see [docs/OOBKEY_PROTOCOL.md](docs/OOBKEY_PROTOCOL.md)). |

## Updating & Uninstalling

**Update:**

```bash
git pull
./install.sh --dmg ~/Downloads/O+Connect.dmg
```

**Uninstall:**

```bash
rm -rf ~/.local/share/oplus-connect \
  ~/.local/bin/oplus-connect \
  ~/.local/share/applications/oplus-connect.desktop \
  ~/.local/share/icons/hicolor/256x256/apps/oplus-connect.png \
  ~/.config/autostart/oplus-connect.desktop
```

To also remove saved logins and paired device keys:

```bash
rm -rf ~/.config/O+Connect ~/.config/oplus-connect-linux-electron ~/.config/oplus-connect-linux
```

## Troubleshooting

- **Daemon logs**: `tail -f /tmp/oplus-connectd.log`
- **UI logs**: Quit O+ Connect, then run `oplus-connect 2>&1 | tee /tmp/oplus-connect-ui.log`.
- **Audio logs**: `journalctl --user -u pipewire -u wireplumber -n 50 --no-pager`
- **Bluetooth A2DP stuttering on combo Wi-Fi/BT cards**: Restricting BlueZ A2DP codecs to `sbc_xq` / `sbc` / `aac` / `aptx` and raising `bluez5.decode-buffer.latency` in `~/.config/wireplumber/wireplumber.conf.d/` prevents dropouts during 60fps Wi-Fi casting.

## Known Limits

- **PC-initiated silent reconnect (`OOBKEY`)**: ColorOS `LanServerImpl` only silently accepts PC-initiated LAN SCP connections when authenticated via OPPO's proprietary NDSF TrustRing `OOBKEY` protocol; otherwise ColorOS shows a 20s confirmation popup. Phone-initiated reconnects have no popup. See [docs/OOBKEY_PROTOCOL.md](docs/OOBKEY_PROTOCOL.md) for reverse-engineering notes.
- Some ColorOS port ROMs lack OPPO's vendor `AUDIO_DEVICE_OUT_IP` HAL, causing native WebRTC Opus audio to arrive silent. The daemon automatically falls back to `scrcpy` raw PCM audio (over ADB) or Bluetooth A2DP Sink.
- Android's audio policy cannot output to Bluetooth A2DP and the phone speaker simultaneously.
- Sunlogin remote desktop, UWB handoff, and Xiaobu AI are not implemented.

## Credits

- Built upon the clean-room protocol & daemon foundation by [Reiux/oplus-connect-linux](https://github.com/Reiux/oplus-connect-linux) (MIT License).
- Extended and maintained by [RuriMeiko](https://github.com/RuriMeiko).

## Disclaimer

This is an independent, clean-room Linux compatibility project and is not affiliated with or endorsed by OPPO, OnePlus, or realme. Users must supply their own copy of the official macOS `O+Connect.dmg` installer from OPPO.

## License

Licensed under the [MIT License](LICENSE).
