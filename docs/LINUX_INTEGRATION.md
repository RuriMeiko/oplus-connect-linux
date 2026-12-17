# Linux Integration — Right-click send, KDE, and kernel/system setup

This document describes the Linux-native replacements added on top of the
clean-room `oplus-connectd` and the native GPUI `oplus-connect-ui` frontend
(replacing the earlier Electron shim for the official O+ Connect 17.100.15 frontend).

## 1. The RightClickCLI.app error (root cause)

The official macOS `background.js` starts a local HTTP server on port `49889`:

| Method | Path | Behaviour |
|--------|------|-----------|
| `GET`  | `/` | returns `Hello World!` |
| `POST` | `/receive-path` | body `{"path": "<local path>"}` — stats the path (file or recursive directory walk with total size), emits internal `RightClickSendAddress`, returns `Path received` |
| other | – | `404 Not Found` |

The `RightClickSendAddress` event is consumed by the renderer
(`js/9491.bee2112d.js` / `js/miniwindow.12eb259d.js`), which calls
`oshareUpload(...)` → `put "<path>"` → `oplus-connectd` OShare upload to the
phone (`/storage/emulated/0/Download/OPPO Connect/`).

On macOS the sender is a Finder Sync extension bundled at
`<userData>/Resources/RightClickCLI.app` (`FinderSyncExc.appex`, with
`menuConfig.json` holding the context-menu title). `background.js` runs
`execSync("open <userData>/Resources/RightClickCLI.app")` and
`pluginkit -e use -i com.oplus.devicespace.rightclick.findersyncext`.

On Linux `process.platform` is spoofed to `darwin`, so `open` is the
`xdg-open` symlink and fails if the fake `.app` bundle does not exist — the
Qt error dialog `.../Resources/RightClickCLI.app does not exist.` comes from
that failure.

Fix applied in `linux-electron-shim/launcher.js`:

* `execSync`/`exec` intercepts return empty output for `RightClickCLI.app`
  and `pluginkit` invocations;
* on startup the launcher creates the stub
  `~/.config/oplus-connect-linux-electron/Resources/RightClickCLI.app/Contents/PlugIns/FinderSyncExc.appex/Contents/Resources/menuConfig.json`
  so `GET_REMOTE_CONNECTION_STATE` can read/update the context-menu title.

## 2. Pure-Rust replacement: `oplus-send`

`crates/oplus-send` is a standalone Rust binary (`~/.local/bin/oplus-send`)
that replaces the macOS FinderSync helper.

```
oplus-send [options] <file-or-folder>...
  # Default: POSTs each expanded file to http://127.0.0.1:49889/receive-path
  # (exact same API the macOS extension calls). Directories are walked
  # recursively in Rust and each regular file is sent — the official
  # renderer expects one file path per event.
  # Kept for compatibility with the old port-49889 API; in the native GPUI
  # install the service menu uses --direct instead.

oplus-send --direct <paths>...
  # Talk directly to /tmp/oplus-connectd.sock (used by the installed service menu).

oplus-send --serve [--port 49889]
  # Standalone Rust reimplementation of the port-49889 HTTP API
  # (GET / -> Hello World!, POST /receive-path -> forwards `put` to daemon).
  # Standalone HTTP API if an external client still calls port 49889.

oplus-send --status
  # Prints app API, daemon socket, and phone connection state.
```

The daemon (`crates/oplus-connectd/src/oshare_transfer.rs`) now also expands
directory arguments in `queue_files()`, so `put "<dir>"` works natively too.

## 3. KDE / filesystem shell integration

Installed by `install.sh` (and already active on this machine):

* `~/.local/share/kio/servicemenus/oplus-connect-send.desktop` — Dolphin /
  Konqueror right-click menu entry **O+ Connect → Send to phone** for any file
  or folder, running `oplus-send --direct %F` (talks straight to `oplus-connectd`).
* Desktop notifications via `notify-send` for send start / completion /
  failure.
* `~/.local/bin/oplus-send` and executable at
  `~/.local/share/oplus-connect/bin/oplus-send`.

Reload KDE service menus: `kbuildsycoca6`.

## 4. Kernel / system integration (USB TUN + udev)

`oplus-connectd`'s `usb_tun.rs` implements the official `usbtun_ipv4` /
`vgate0` tunnel over ADB (`tcp:10157` ip_sync + `tcp:10156` usb_tunnel),
creating a Linux TUN interface `oplus_usb0` via `/dev/net/tun` and assigning
`172.31.192.1/16`.

Applied system setup:

1. **TUN capability** — the daemon binary carries
   `cap_net_admin=ep` so it can create `oplus_usb0` without sudo:
   ```bash
   sudo setcap cap_net_admin+ep ~/.local/share/oplus-connect/bin/oplus-connectd
   getcap ~/.local/share/oplus-connect/bin/oplus-connectd
   ```
   Note: `install.sh` rebuilds/replaces the binary, so re-apply `setcap`
   after reinstalling.

2. **udev rules** — `/etc/udev/rules.d/70-oplus-connect.rules`:
   ```udev
   # OPPO Electronics (22d9), OnePlus (2a70), Realme
   SUBSYSTEM=="usb", ATTR{idVendor}=="22d9", MODE="0666", GROUP="plugdev"
   SUBSYSTEM=="usb", ATTR{idVendor}=="2a70", MODE="0666", GROUP="plugdev"
   # TUN device usable by desktop user for oplus_usb0
   KERNEL=="tun", MODE="0666"
   ```
   Reload: `sudo udevadm control --reload-rules && sudo udevadm trigger`.
   The kernel has `CONFIG_TUN=y` built-in; `/dev/net/tun` already exists.

3. **ADB port forwards** — on `connect usb` / `request_connection` the daemon
   runs `adb forward tcp:10157 tcp:10157` and `tcp:10156 tcp:10156` and
   configures the TUN; `adb` must be on `PATH`.

## 5. Customize for your own phone

* Device name shown on phone: edit `localDeviceInfo.deviceName` /
  `devicePublicData.deviceName` in
  `~/.config/oplus-connect-linux-electron/config.json` (the launcher passes
  it to `oplus-connectd --name`).
* Paired device store: `~/.config/oplus-connect-linux/paired_devices.json`.
* Context menu title: first entry of
  `~/.config/oplus-connect-linux-electron/Resources/RightClickCLI.app/Contents/PlugIns/FinderSyncExc.appex/Contents/Resources/menuConfig.json`
  (also editable from the app UI).
* Service menu label: edit `Name[vi]` / `Name` in
  `~/.local/share/kio/servicemenus/oplus-connect-send.desktop`.
* Reprovision everything from the repo:
  `./install.sh --dmg ~/Downloads/OplusConnect_17.100.15_x64_export_261127224536_be6f75bad1.dmg`
  then re-apply `setcap` and the udev rule if needed.

## 6. NetworkManager / USB route note

The `oplus_usb0` TUN interface is created with address `172.31.192.1/16` and
is NOT managed by NetworkManager (it has no `.nmconnection` profile). If a
`connect usb` succeeds but traffic to the phone TUN IP (`172.31.x.x`) does
not flow, check:

```bash
ip -br addr show oplus_usb0
ip route get 172.31.228.54
nmcli connection show --active | grep oplus   # should be empty; NM ignores TUN
```

