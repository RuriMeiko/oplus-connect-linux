//! O+ Connect for Linux — 1:1 macOS-styled native GPUI app.

mod account;
mod cast;
mod login_dialog;

use account::SavedAccount;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::borrow::Cow;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const CTRL_SOCK: &str = "/tmp/oplus-connectd.sock";
static NEXT_APP_CID: AtomicU32 = AtomicU32::new(1);

pub(crate) fn send_daemon_cmd(cmd: &str) -> Result<(), String> {
    let mut stream = UnixStream::connect(CTRL_SOCK)
        .map_err(|e| format!("Không kết nối được {CTRL_SOCK} (oplus-connectd chưa chạy?): {e}"))?;
    stream
        .write_all(format!("{cmd}\n").as_bytes())
        .map_err(|e| format!("Lỗi ghi socket: {e}"))?;
    let _ = stream.flush();
    Ok(())
}

pub(crate) fn quote_path(p: &str) -> String {
    let escaped = p.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn format_bytes(n: u64) -> String {
    if n >= 1_073_741_824 {
        format!("{:.1} GB", n as f64 / 1_073_741_824.0)
    } else if n >= 1_048_576 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

fn asset_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets")];
    if let Ok(root) = std::env::var("OPLUS_APP_ROOT") {
        roots.push(PathBuf::from(&root).join("assets"));
        roots.push(PathBuf::from(&root).join("app_unpacked").join("assets"));
        roots.push(PathBuf::from(&root).join("resources").join("assets"));
    }
    if let Ok(root) = std::env::var("OPLUS_EXEC") {
        if let Some(parent) = Path::new(&root).parent().and_then(|p| p.parent()) {
            roots.push(parent.join("app_unpacked").join("assets"));
        }
    }
    roots.push(home_dir().join(".local/share/oplus-connect/app_unpacked/assets"));
    roots
}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        for root in asset_roots() {
            let p = root.join(path);
            if let Ok(data) = std::fs::read(&p) {
                return Ok(Some(Cow::Owned(data)));
            }
            // Installed mac assets live one level deeper under `app_unpacked/assets/assets`.
            let p2 = root.join("assets").join(path);
            if let Ok(data) = std::fs::read(&p2) {
                return Ok(Some(Cow::Owned(data)));
            }
        }
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[derive(Clone, PartialEq)]
struct DaemonState {
    online: bool,
    connected: bool,
    peer: String,
}

fn read_daemon_state() -> DaemonState {
    let online = std::fs::metadata(CTRL_SOCK).is_ok();
    let mut connected = false;
    let mut peer = String::new();
    if let Ok(raw) = std::fs::read_to_string("/tmp/oplus-connectd-state.json") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            connected = v.get("connected").and_then(|x| x.as_bool()).unwrap_or(false);
            peer = v.get("peer").and_then(|x| x.as_str()).unwrap_or("").to_string();
        }
    }
    DaemonState { online, connected, peer }
}

fn read_paired_device() -> Option<(String, String)> {
    let raw = std::fs::read_to_string(
        home_dir().join(".config/oplus-connect-linux/paired_devices.json"),
    )
    .ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let first = v
        .get("devices")
        .and_then(|d| d.as_object())
        .and_then(|o| o.values().next())
        .or_else(|| v.as_array().and_then(|a| a.first()))
        .or_else(|| v.as_object().and_then(|o| o.values().next()))?;
    let ksc = first
        .get("ksc_hex")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    if ksc.is_empty() {
        return None;
    }
    let name = first
        .get("device_name")
        .and_then(|x| x.as_str())
        .unwrap_or("Điện thoại ColorOS")
        .to_string();
    let lan_ip = first
        .get("last_lan_ip")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let ip = if !lan_ip.is_empty() {
        lan_ip.to_string()
    } else {
        first
            .get("last_ip")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    Some((name, ip))
}

fn read_local_device_name() -> String {
    let mut candidates = vec![
        home_dir().join(".config/oplus-connect-linux-electron/config.json"),
        home_dir().join(".config/oplus-connect-linux/config.json"),
    ];
    if let Ok(root) = std::env::var("OPLUS_APP_ROOT") {
        candidates.push(PathBuf::from(root).join("config.json"));
    }
    for p in candidates {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(n) = v
                    .get("localDeviceInfo")
                    .and_then(|x| x.get("deviceName"))
                    .and_then(|x| x.as_str())
                    .or_else(|| {
                        v.get("devicePublicData")
                            .and_then(|x| x.get("deviceName"))
                            .and_then(|x| x.as_str())
                    })
                {
                    return n.to_string();
                }
            }
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux PC".to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Devices,
    Files,
    Cast,
    Notifications,
    Settings,
    Pairing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Search,
    Download,
    Package,
}

fn field_id(f: Field) -> u8 {
    match f {
        Field::Search => 0,
        Field::Download => 1,
        Field::Package => 2,
    }
}

fn local_lan_ip() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()? {
        std::net::SocketAddr::V4(a) => Some(a.ip().to_string()),
        _ => None,
    }
}

fn qr_code_url(account: Option<&SavedAccount>) -> String {
    let Some(mut v) = std::fs::read_to_string("/tmp/oplus-connectd-qr.json")
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
    else {
        return String::new();
    };
    if let Some(lan) = v.get_mut("lan_connect").and_then(|x| x.as_object_mut()) {
        if let Some(ip) = local_lan_ip() {
            let port = lan
                .get("addr")
                .and_then(|x| x.as_str())
                .and_then(|a| a.rsplit_once(':'))
                .map(|(_, p)| p.to_string())
                .unwrap_or_else(|| "10152".to_string());
            lan.insert("addr".into(), serde_json::Value::String(format!("{ip}:{port}")));
        }
    }
    let is_cn = account
        .map(|a| a.brand == account::AccountBrand::OppoChina)
        .unwrap_or(false);
    let base = if is_cn {
        "https://pc-assistant-cn.allawnfs.com/h5/index.html"
    } else {
        "https://pc-assistant-sg.allawnofs.com/h5/index.html"
    };
    match serde_json::to_string(&v) {
        Ok(json) => format!("{base}?param={json}"),
        Err(_) => String::new(),
    }
}

fn qr_grid(url: &str) -> Div {
    let Ok(code) = qrcode::QrCode::new(url.as_bytes()) else {
        return div()
            .text_size(px(13.))
            .text_color(rgba(0x0000008c))
            .child("Không tạo được mã QR");
    };
    let width = code.width();
    let colors = code.to_colors();
    let mut grid = div()
        .flex()
        .flex_col()
        .bg(rgb(0xffffff))
        .border_1()
        .border_color(rgba(0x00000012))
        .rounded_lg()
        .p(px(10.));
    for y in 0..width {
        let mut row = div().flex().flex_row();
        for x in 0..width {
            let dark = colors[y * width + x] == qrcode::Color::Dark;
            row = row.child(
                div()
                    .w(px(4.))
                    .h(px(4.))
                    .flex_none()
                    .bg(if dark { rgb(0x000000) } else { rgb(0xffffff) }),
            );
        }
        grid = grid.child(row);
    }
    grid
}

fn svg_icon(path: &'static str, size: f32) -> Svg {
    svg()
        .path(path)
        .w(px(size))
        .h(px(size))
        .text_color(rgba(0x000000a6))
}

fn primary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(36.))
        .px(px(22.))
        .rounded_full()
        .bg(rgb(0x006aff))
        .hover(|s| s.bg(rgb(0x3388ff)))
        .active(|s| s.bg(rgb(0x005fe6)))
        .cursor_pointer()
        .text_color(rgb(0xffffff))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
        .on_click(on_click)
}

fn secondary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(36.))
        .px(px(18.))
        .rounded_full()
        .bg(rgba(0x0000000f))
        .hover(|s| s.bg(rgba(0x0000001c)))
        .cursor_pointer()
        .text_color(rgba(0x000000e6))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
        .on_click(on_click)
}

fn status_dot(online: bool) -> Div {
    div()
        .size(px(8.))
        .rounded_full()
        .flex_none()
        .bg(if online { rgb(0x1faa5a) } else { rgb(0x9a9aa2) })
}

struct AppRoot {
    page: Page,
    sidebar_collapsed: bool,
    search: String,
    search_focus: FocusHandle,
    download_path: String,
    download_focus: FocusHandle,
    package: String,
    package_focus: FocusHandle,
    daemon: DaemonState,
    device_name: String,
    device_ip: String,
    device_known: bool,
    account: Option<SavedAccount>,
    account_key: u64,
    local_name: String,
    status: Option<(String, Instant)>,
    login_busy: bool,
    qr_url: String,
    files_path: String,
    files_requested_path: String,
    files_json: String,
    files_loaded: bool,
    files_next_retry: Instant,
    notifs_json: String,
    expand_active: bool,
    _tasks: Vec<Task<()>>,
}

impl AppRoot {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (device_name, device_ip, device_known) = match read_paired_device() {
            Some((n, ip)) => (n, ip, true),
            None => ("Điện thoại ColorOS".to_string(), String::new(), false),
        };
        let account = account::load_saved_account();
        let account_key = account.as_ref().map(|a| a.signed_in_at).unwrap_or(0);
        let start_pairing = std::env::var("OPLUS_OPEN_PAIRING").is_ok();
        let initial_qr = if start_pairing {
            qr_code_url(account.as_ref())
        } else {
            String::new()
        };
        let mut this = Self {
            page: if start_pairing { Page::Pairing } else { Page::Devices },
            sidebar_collapsed: false,
            search: String::new(),
            search_focus: cx.focus_handle(),
            download_path: String::new(),
            download_focus: cx.focus_handle(),
            package: String::new(),
            package_focus: cx.focus_handle(),
            daemon: read_daemon_state(),
            device_name,
            device_ip,
            device_known,
            account,
            account_key,
            local_name: read_local_device_name(),
            status: None,
            login_busy: false,
            qr_url: initial_qr,
            files_path: "/storage/emulated/0".to_string(),
            files_requested_path: String::new(),
            files_json: String::new(),
            files_loaded: false,
            files_next_retry: Instant::now(),
            notifs_json: String::new(),
            expand_active: std::fs::read_to_string("/tmp/oplus-connect-expand.flag")
                .map(|s| s.trim() == "1")
                .unwrap_or(false),
            _tasks: Vec::new(),
        };
        let task = this.poll_task(window, cx);
        this._tasks.push(task);
        this
    }

    fn poll_task(&self, window: &Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let res = this.update(cx, |this, cx| {
                let mut changed = false;
                let daemon = read_daemon_state();
                if daemon != this.daemon {
                    this.daemon = daemon;
                    changed = true;
                }
                let paired = read_paired_device();
                let (name, ip, known) = match paired {
                    Some((n, ip)) => (n, ip, true),
                    None => ("Điện thoại ColorOS".to_string(), String::new(), false),
                };
                if name != this.device_name || ip != this.device_ip || known != this.device_known {
                    this.device_name = name;
                    this.device_ip = ip;
                    this.device_known = known;
                    changed = true;
                }
                let acc = account::load_saved_account();
                let key = acc.as_ref().map(|a| a.signed_in_at).unwrap_or(0);
                if key != this.account_key {
                    this.account_key = key;
                    this.account = acc;
                    changed = true;
                }
                let files_raw = std::fs::read_to_string("/tmp/oplus-connectd-files.json").unwrap_or_default();
                if files_raw != this.files_json {
                    this.files_json = files_raw;
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&this.files_json) {
                        if v.get("path").and_then(|x| x.as_str()) == Some(this.files_path.as_str()) {
                            this.files_loaded = true;
                        }
                    }
                    changed = true;
                }
                let notifs_raw = std::fs::read_to_string("/tmp/oplus-connectd-notifs.json").unwrap_or_default();
                if notifs_raw != this.notifs_json {
                    this.notifs_json = notifs_raw;
                    changed = true;
                }
                let expand = std::fs::read_to_string("/tmp/oplus-connect-expand.flag")
                    .map(|s| s.trim() == "1")
                    .unwrap_or(false);
                if expand != this.expand_active {
                    this.expand_active = expand;
                    changed = true;
                }
                if this.page == Page::Files
                    && this.daemon.connected
                    && (!this.files_loaded || this.files_requested_path != this.files_path)
                    && Instant::now() >= this.files_next_retry
                {
                    let path = this.files_path.clone();
                    let _ = send_daemon_cmd(&format!("ls {}", quote_path(&path)));
                    this.files_requested_path = path;
                    this.files_next_retry = Instant::now() + Duration::from_millis(1800);
                }
                if this.page == Page::Pairing {
                    let qr = qr_code_url(this.account.as_ref());
                    if qr != this.qr_url {
                        this.qr_url = qr;
                        changed = true;
                    }
                    if this.daemon.connected {
                        this.page = Page::Devices;
                        this.status = Some((
                            "Đã kết nối điện thoại".to_string(),
                            Instant::now() + Duration::from_secs(4),
                        ));
                        changed = true;
                    }
                }
                if let Some((_, until)) = &this.status {
                    if Instant::now() >= *until {
                        this.status = None;
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
            if res.is_err() {
                break;
            }
        })
    }

    fn set_status(&mut self, msg: impl Into<String>, secs: u64, cx: &mut Context<Self>) {
        self.status = Some((
            msg.into(),
            Instant::now() + Duration::from_secs(secs),
        ));
        cx.notify();
    }

    fn send_command(&mut self, cmd: &str, ok_msg: Option<&str>, cx: &mut Context<Self>) {
        match send_daemon_cmd(cmd) {
            Ok(()) => {
                if let Some(m) = ok_msg {
                    self.set_status(m, 4, cx);
                } else {
                    cx.notify();
                }
            }
            Err(e) => self.set_status(e, 5, cx),
        }
    }

    fn field_mut(&mut self, field: Field) -> &mut String {
        match field {
            Field::Search => &mut self.search,
            Field::Download => &mut self.download_path,
            Field::Package => &mut self.package,
        }
    }

    fn submit_field(&mut self, field: Field, cx: &mut Context<Self>) {
        match field {
            Field::Search => {
                cx.notify();
            }
            Field::Download => {
                let p = self.download_path.trim().to_string();
                if p.is_empty() {
                    return;
                }
                let cmd = format!("get {}", quote_path(&p));
                self.send_command(
                    &cmd,
                    Some(&format!("Đang tải {p} tới ~/Downloads/O+Connect/…")),
                    cx,
                );
            }
            Field::Package => {
                let pkg = self.package.trim().to_string();
                if pkg.is_empty() {
                    return;
                }
                let cid = NEXT_APP_CID.fetch_add(1, Ordering::Relaxed).max(1);
                self.package.clear();
                cast::open_cast_window(cx, pkg.clone(), pkg, cid);
            }
        }
    }

    fn open_phone_dir(&mut self, path: &str, cx: &mut Context<Self>) {
        self.files_path = path.to_string();
        self.files_requested_path = path.to_string();
        self.files_loaded = false;
        let _ = send_daemon_cmd(&format!("ls {}", quote_path(path)));
        self.files_next_retry = Instant::now() + Duration::from_millis(1800);
        cx.notify();
    }

    fn refresh_phone_files(&mut self, cx: &mut Context<Self>) {
        let path = self.files_path.clone();
        self.files_requested_path = path.clone();
        self.files_loaded = false;
        let _ = send_daemon_cmd(&format!("ls {}", quote_path(&path)));
        self.files_next_retry = Instant::now() + Duration::from_millis(1800);
        cx.notify();
    }

    fn send_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let quoted: Vec<String> = paths
            .iter()
            .map(|p| quote_path(&p.to_string_lossy()))
            .collect();
        let cmd = format!("put {}", quoted.join(" "));
        let count = paths.len();
        self.send_command(
            &cmd,
            Some(&format!("Đang gửi {count} mục tới điện thoại…")),
            cx,
        );
    }

    fn open_picker(&mut self, folder: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move { pick_paths(folder) });
            let paths = task.await;
            if !paths.is_empty() {
                let _ = this.update(cx, |this, cx| this.send_paths(paths, cx));
            }
        })
        .detach();
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        if self.login_busy {
            return;
        }
        self.login_busy = true;
        self.set_status("Đang mở cửa sổ đăng nhập OPPO…", 30, cx);
        let Ok(exe) = std::env::current_exe() else {
            self.login_busy = false;
            return;
        };
        cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move {
                std::process::Command::new(exe)
                    .env("OPLUS_LOGIN_HELPER", "1")
                    .status()
                    .is_ok()
            });
            let _ = task.await;
            let _ = this.update(cx, |this, cx| {
                this.login_busy = false;
                let acc = account::load_saved_account();
                this.account_key = acc.as_ref().map(|a| a.signed_in_at).unwrap_or(0);
                let ok = acc.is_some();
                this.account = acc;
                this.set_status(
                    if ok {
                        "Đăng nhập thành công"
                    } else {
                        "Đã đóng cửa sổ đăng nhập"
                    },
                    4,
                    cx,
                );
            });
        })
        .detach();
    }

    fn logout(&mut self, cx: &mut Context<Self>) {
        if let Some(acc) = self.account.take() {
            self.account_key = 0;
            std::thread::spawn(move || account::logout_account(&acc));
            self.set_status("Đã đăng xuất tài khoản OPPO", 3, cx);
        }
    }

    fn open_pairing(&mut self, cx: &mut Context<Self>) {
        self.qr_url = qr_code_url(self.account.as_ref());
        self.page = Page::Pairing;
        cx.notify();
    }

    fn open_mirror(&self, cx: &mut Context<Self>) {
        cast::open_cast_window(cx, self.device_name.clone(), String::new(), 0);
    }

    fn render_input(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        field: Field,
        value: String,
        placeholder: &'static str,
        focus: &FocusHandle,
        prefix_icon: Option<&'static str>,
    ) -> Stateful<Div> {
        let focused = focus.is_focused(window);
        let focus_handle = focus.clone();
        let handle_for_key = focus.clone();
        let mut el = div()
            .id(("text-input", field_id(field) as usize))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(34.))
            .px(px(10.))
            .rounded_lg()
            .bg(if focused { rgb(0xffffff) } else { rgba(0xffffffd9) })
            .border_1()
            .border_color(if focused { rgb(0x247cff) } else { rgba(0x00000014) })
            .cursor_text()
            .track_focus(focus)
            .on_click(cx.listener(move |_, _, window, cx| {
                window.focus(&focus_handle, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let ks = &event.keystroke;
                match ks.key.as_str() {
                    "backspace" => {
                        this.field_mut(field).pop();
                        cx.notify();
                        return;
                    }
                    "escape" => {
                        window.blur(cx);
                        cx.notify();
                        return;
                    }
                    "enter" => {
                        this.submit_field(field, cx);
                        return;
                    }
                    _ => {}
                }
                if !ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt {
                    if let Some(ch) = ks.key_char.as_deref() {
                        if !ch.is_empty() && !ch.chars().any(|c| c.is_control()) {
                            this.field_mut(field).push_str(ch);
                            cx.notify();
                        }
                    }
                }
                let _ = &handle_for_key;
            }));
        if let Some(icon) = prefix_icon {
            el = el.child(
                svg_icon(icon, 14.)
                    .text_color(if focused { rgba(0x00000099) } else { rgba(0x00000066) }),
            );
        }
        if value.is_empty() {
            el.child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .text_size(px(13.))
                    .text_color(rgba(0x00000066))
                    .child(placeholder),
            )
        } else {
            el.child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .text_size(px(13.))
                    .text_color(rgba(0x000000e6))
                    .child(value),
            )
        }
    }

    fn render_nav_item(
        &self,
        id: &'static str,
        icon: &'static str,
        label: &'static str,
        page: Page,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.page == page || (page == Page::Devices && self.page == Page::Pairing);
        let collapsed = self.sidebar_collapsed;
        let mut el = div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(9.))
            .h(px(32.))
            .px(if collapsed { px(0.) } else { px(10.) })
            .justify_start()
            .when(collapsed, |s| s.justify_center())
            .rounded_lg()
            .cursor_pointer()
            .text_color(if active {
                rgba(0x000000f2)
            } else {
                rgba(0x000000a6)
            })
            .when(active, |s| s.bg(rgba(0x00000012)))
            .hover(|s| s.bg(rgba(0x0000000f)))
            .child(img(icon).w(px(16.)).h(px(16.)).flex_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }));
        if !collapsed {
            el = el.child(
                div()
                    .text_size(px(13.))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(label),
            );
        }
        el
    }

    fn render_sidebar(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let collapsed = self.sidebar_collapsed;
        let search_value = self.search.clone();
        let nav = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .mt(px(6.))
            .child(self.render_nav_item(
                "nav-devices",
                "macos-ui/sidebar_device_manager.svg",
                "Thiết bị",
                Page::Devices,
                cx,
            ));

        let mut sidebar = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if collapsed { 56. } else { 190. }))
            .h_full()
            .pt(px(38.))
            .px(px(if collapsed { 8. } else { 10. }))
            .pb(px(8.));
        if !collapsed {
            sidebar = sidebar.child(
                self.render_input(
                    window,
                    cx,
                    Field::Search,
                    search_value,
                    "Tìm kiếm",
                    &self.search_focus,
                    Some("macos-ui/search.svg"),
                )
                .h(px(30.))
                .rounded_md(),
            );
        } else {
            sidebar = sidebar.child(
                div()
                    .id("nav-search-collapsed")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x0000000f)))
                    .child(svg_icon("macos-ui/search.svg", 15.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_collapsed = false;
                        cx.notify();
                    })),
            );
        }
        sidebar = sidebar.child(nav).child(div().flex_1());

        // footer: account + settings + collapse toggle
        let account_icon = if let Some(acc) = &self.account {
            let ch = acc
                .user_name
                .chars()
                .next()
                .unwrap_or('O')
                .to_uppercase()
                .to_string();
            div()
                .size(px(22.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(0x247cff))
                .text_color(rgb(0xffffff))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(ch)
        } else {
            div()
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .child(svg_icon("macos-ui/user.svg", 18.).text_color(rgba(0x00000073)))
        };

        let mut footer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(if collapsed { 2. } else { 6. }))
            .h(px(40.))
            .px(if collapsed { px(0.) } else { px(6.) })
            .justify_start()
            .when(collapsed, |s| s.justify_center());
        footer = footer.child(
            div()
                .id("sidebar-account")
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0x0000000f)))
                .child(account_icon)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.account.is_none() {
                        this.start_login(cx);
                    } else {
                        this.page = Page::Settings;
                        cx.notify();
                    }
                })),
        );
        footer = footer
            .child(
                div()
                    .id("sidebar-settings")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x0000000f)))
                    .child(svg_icon("macos-ui/setting.svg", 18.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Settings;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("sidebar-toggle")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x0000000f)))
                    .child(svg_icon("macos-ui/toggle_nav.svg", 18.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_collapsed = !this.sidebar_collapsed;
                        cx.notify();
                    })),
            );
        sidebar.child(footer)
    }

    fn render_devices_page(&mut self, cx: &mut Context<Self>) -> Div {
        let page = div().size_full().flex().flex_col().items_center().justify_center();

        if self.daemon.connected {
            let name = self.device_name.clone();
            let ip = if !self.daemon.peer.is_empty() {
                self.daemon.peer.clone()
            } else {
                self.device_ip.clone()
            };
            let subtitle = if ip.is_empty() {
                "Đã kết nối qua mạng cục bộ".to_string()
            } else {
                format!("Đã kết nối ({ip}) • Tự động kết nối lại")
            };
            return page.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(84.))
                            .rounded_full()
                            .bg(rgba(0x247cff1a))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img("macos-ui/sidebar_device_manager.svg").w(px(42.)).h(px(42.))),
                    )
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0x000000e6))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(status_dot(true))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgba(0x0000008c))
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .mt(px(10.))
                            .child(primary_button("dev-mirror", "Phát màn hình", cx.listener(|this, _, _, cx| {
                                this.open_mirror(cx);
                            })))
                            .child(secondary_button("dev-send", "Gửi tệp", cx.listener(|this, _, _, cx| {
                                this.open_picker(false, cx);
                            })))
                            .child(secondary_button("dev-disconnect", "Ngắt kết nối", cx.listener(|this, _, _, cx| {
                                this.send_command("disconnect", Some("Đã ngắt kết nối điện thoại"), cx);
                            }))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(18.))
                            .mt(px(6.))
                            .child(
                                div()
                                    .id("dev-link-files")
                                    .cursor_pointer()
                                    .text_size(px(13.))
                                    .text_color(rgba(0x006aff))
                                    .hover(|s| s.text_color(rgba(0x005fe6)))
                                    .child("Tệp & tải xuống")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.page = Page::Files;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("dev-link-apps")
                                    .cursor_pointer()
                                    .text_size(px(13.))
                                    .text_color(rgba(0x006aff))
                                    .hover(|s| s.text_color(rgba(0x005fe6)))
                                    .child("Ứng dụng")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.page = Page::Cast;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("dev-link-notifs")
                                    .cursor_pointer()
                                    .text_size(px(13.))
                                    .text_color(rgba(0x006aff))
                                    .hover(|s| s.text_color(rgba(0x005fe6)))
                                    .child("Thông báo")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.page = Page::Notifications;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        if self.device_known {
            let name = self.device_name.clone();
            let ip = self.device_ip.clone();
            let sub = if ip.is_empty() {
                "Chưa kết nối".to_string()
            } else {
                format!("Chưa kết nối • {ip}")
            };
            return page.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(84.))
                            .rounded_full()
                            .bg(rgba(0x0000000a))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img("macos-ui/sidebar_device_manager.svg").w(px(42.)).h(px(42.))),
                    )
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0x000000e6))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(status_dot(self.daemon.connected))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgba(0x0000008c))
                                    .child(sub),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .mt(px(10.))
                            .child(primary_button("dev-connect", "Kết nối", cx.listener(|this, _, _, cx| {
                                this.send_command("connect", Some("Đang kết nối tới điện thoại…"), cx);
                            })))
                            .child(secondary_button("dev-connect-usb", "Kết nối USB", cx.listener(|this, _, _, cx| {
                                this.send_command("connect usb", Some("Đang kết nối USB…"), cx);
                            }))),
                    )
                    .child(
                        div()
                            .id("dev-add-new")
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(rgba(0x006aff))
                            .hover(|s| s.text_color(rgba(0x005fe6)))
                            .mt(px(4.))
                            .child("Thêm thiết bị…")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_pairing(cx);
                            })),
                    ),
            );
        }

        let signed_in = self.account.is_some();
        let mut content = page
            .child(
                img("macos-ui/connecthistoricaldevice_icon.png")
                    .w(px(270.))
                    .h(px(218.)),
            )
            .child(
                div()
                    .mt(px(2.))
                    .text_size(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(0x000000e6))
                    .child("Multi-Screen Connect"),
            )
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_size(px(13.))
                    .line_height(relative(1.6))
                    .text_color(rgba(0x0000008c))
                    .child(if signed_in {
                        "Điện thoại của bạn đã sẵn sàng. Chọn Kết nối thủ công để tìm điện thoại hoặc bật kết nối USB."
                    } else {
                        "Đăng nhập vào tài khoản đang dùng trên điện thoại hoặc máy tính bảng của bạn để tự động kết nối, cho phép xem và quản lý tệp tin trên các thiết bị."
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .mt(px(8.))
                    .child(primary_button(
                        "welcome-login",
                        if signed_in { "Kết nối tự động" } else { "Đăng nhập để kết nối tự động" },
                        cx.listener(|this, _, _, cx| {
                            if this.account.is_some() {
                                this.send_command("connect", Some("Đang kết nối tới điện thoại…"), cx);
                            } else {
                                this.start_login(cx);
                            }
                        }),
                    ))
                    .child(
                        div()
                            .id("welcome-manual")
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(rgba(0x0000008c))
                            .hover(|s| s.text_color(rgba(0x000000e6)))
                            .child("Kết nối thủ công")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_pairing(cx);
                            })),
                    ),
            );
        if signed_in {
            if let Some(acc) = &self.account {
                content = content.child(
                    div()
                        .mt(px(4.))
                        .text_size(px(12.))
                        .text_color(rgba(0x00000066))
                        .child(format!("Đã đăng nhập: {} • OPPO ID {}", acc.user_name, acc.account_digest)),
                );
            }
        }
        content
    }

    fn render_files_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let path_val = self.download_path.clone();
        let current = self.files_path.clone();
        let mut entries: Vec<(String, bool, u64, String)> = Vec::new();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&self.files_json) {
            if v.get("path").and_then(|x| x.as_str()) == Some(current.as_str()) {
                if let Some(arr) = v.get("items").and_then(|x| x.as_array()) {
                    for it in arr {
                        let name = it.get("name").and_then(|x| x.as_str()).unwrap_or("?").to_string();
                        let is_dir = it.get("is_dir").and_then(|x| x.as_bool()).unwrap_or(false);
                        let size = it.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
                        let path = it.get("path").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        entries.push((name, is_dir, size, path));
                    }
                }
            }
        }
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        let parent_path = if current == "/storage/emulated/0" || current == "/" {
            None
        } else {
            current.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/".to_string() } else { p.to_string() })
        };
        let mut list = div().flex().flex_col().gap(px(2.));
        if entries.is_empty() {
            let empty_text = if !self.daemon.connected {
                "Chưa kết nối điện thoại — mở O+ Connect trên điện thoại để duyệt tệp."
            } else if !self.files_loaded {
                "Đang tải danh sách thư mục từ điện thoại…"
            } else {
                "Thư mục trống."
            };
            list = list.child(
                div()
                    .p(px(18.))
                    .text_size(px(13.))
                    .text_color(rgba(0x00000080))
                    .child(empty_text.to_string()),
            );
        } else {
            for (idx, (name, is_dir, size, full)) in entries.into_iter().enumerate() {
                let path_click = full.clone();
                let path_dl = full.clone();
                let mut row = div()
                    .id(SharedString::from(format!("file-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded_lg()
                    .hover(|st| st.bg(rgba(0x0000000a)));
                if is_dir {
                    row = row.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        this.open_phone_dir(&path_click, cx);
                    }));
                }
                let icon = if is_dir { "📁" } else { "📄" };
                let size_text = if is_dir { "Thư mục".to_string() } else { format_bytes(size) };
                let mut inner = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .flex_1()
                    .child(div().text_size(px(18.)).child(icon))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgba(0x000000e6))
                                    .overflow_hidden()
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgba(0x00000073))
                                    .child(size_text),
                            ),
                    );
                if !is_dir {
                    inner = inner.child(secondary_button(
                        SharedString::from(format!("file-dl-{idx}")),
                        "Tải xuống",
                        cx.listener(move |this, _, _, cx| {
                            let cmd = format!("get {}", quote_path(&path_dl));
                            let msg = format!("Đang tải {path_dl} tới ~/Downloads/O+Connect/…");
                            this.send_command(&cmd, Some(&msg), cx);
                        }),
                    ));
                } else {
                    inner = inner.child(div().text_size(px(13.)).text_color(rgba(0x00000066)).child("›"));
                }
                row = row.child(inner);
                list = list.child(row);
            }
        }
        let mut nav_row = div().flex().flex_row().items_center().gap(px(8.));
        if let Some(parent) = parent_path {
            nav_row = nav_row.child(secondary_button(
                "files-up",
                "↑ Thư mục cha",
                cx.listener(move |this, _, _, cx| {
                    this.open_phone_dir(&parent, cx);
                }),
            ));
        }
        nav_row = nav_row
            .child(
                div()
                    .flex_1()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded_lg()
                    .bg(rgba(0x00000008))
                    .text_size(px(12.5))
                    .text_color(rgba(0x000000b3))
                    .overflow_hidden()
                    .child(current.clone()),
            )
            .child(secondary_button(
                "files-refresh",
                "Làm mới",
                cx.listener(|this, _, _, cx| this.refresh_phone_files(cx)),
            ));
        div()
            .id("files-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(26.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(0x000000e6))
                    .child("Tệp"),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgba(0x0000008c))
                    .child("Duyệt tệp trên điện thoại hoặc gửi/tải tệp giữa máy tính và điện thoại."),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Gửi tệp tới điện thoại"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgba(0x00000073))
                                    .child("Chọn tệp hoặc thư mục, hoặc kéo thả tệp trực tiếp vào cửa sổ."),
                            ),
                    )
                    .child(primary_button("files-pick", "Gửi tệp…", cx.listener(|this, _, _, cx| {
                        this.open_picker(false, cx);
                    })))
                    .child(secondary_button("files-pick-dir", "Gửi thư mục…", cx.listener(|this, _, _, cx| {
                        this.open_picker(true, cx);
                    }))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Tệp trên điện thoại"),
                            )
                            .child(nav_row),
                    )
                    .child(list),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Tải theo đường dẫn"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                self.render_input(
                                    window,
                                    cx,
                                    Field::Download,
                                    path_val,
                                    "/storage/emulated/0/Download/file.jpg",
                                    &self.download_focus,
                                    None,
                                )
                                .flex_1(),
                            )
                            .child(primary_button("files-download", "Tải xuống máy tính", cx.listener(|this, _, _, cx| {
                                this.submit_field(Field::Download, cx);
                            }))),
                    ),
            )
    }

    fn render_app_tile(
        &self,
        id: &'static str,
        name: &'static str,
        pkg: &'static str,
        color: u32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let pkg = pkg.to_string();
        let name_s = name.to_string();
        div()
            .id(id)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .w(px(96.))
            .p(px(8.))
            .rounded_xl()
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0x0000000a)))
            .child(
                div()
                    .size(px(42.))
                    .rounded_xl()
                    .bg(rgb(color))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0xffffff))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.chars().next().unwrap_or('A').to_uppercase().to_string()),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgba(0x000000cc))
                    .child(name),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                let cid = NEXT_APP_CID.fetch_add(1, Ordering::Relaxed).max(1);
                cast::open_cast_window(cx, name_s.clone(), pkg.clone(), cid);
            }))
    }

    fn render_cast_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let pkg_val = self.package.clone();
        let mut grid = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.))
            .child(self.render_app_tile("app-settings", "Cài đặt", "com.android.settings", 0x636e7b, cx))
            .child(self.render_app_tile("app-x", "X", "com.twitter.android", 0x111111, cx))
            .child(self.render_app_tile("app-msgr", "Messenger", "com.facebook.orca", 0x0084ff, cx))
            .child(self.render_app_tile("app-msg", "Messages", "com.android.mms", 0x1faa5a, cx))
            .child(self.render_app_tile("app-files", "Tệp", "com.coloros.filemanager", 0xff8a00, cx))
            .child(self.render_app_tile("app-clock", "Clock", "com.coloros.alarmclock", 0x7a5cff, cx));
        let _ = &mut grid;
        div()
            .id("cast-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(26.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(0x000000e6))
                    .child("Phát màn hình"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Màn hình điện thoại"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgba(0x00000073))
                                    .child("Cửa sổ phát màn hình với điều khiển chuột, bàn phím và thao tác cảm ứng."),
                            ),
                    )
                    .child(primary_button("cast-mirror", "Phát màn hình điện thoại", cx.listener(|this, _, _, cx| {
                        this.open_mirror(cx);
                    }))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Màn hình máy tính"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgba(0x00000073))
                                    .child("Chiếu màn hình máy tính lên điện thoại và điều khiển bằng cảm ứng."),
                            ),
                    )
                    .child(if self.expand_active {
                        secondary_button("expand-stop", "Dừng chiếu máy tính", cx.listener(|this, _, _, cx| {
                            this.send_command("expand stop", Some("Đã dừng chiếu màn hình máy tính"), cx);
                        }))
                    } else {
                        primary_button("expand-start", "Chiếu màn hình máy tính", cx.listener(|this, _, _, cx| {
                            this.send_command("expand start 2", Some("Đang chiếu màn hình máy tính lên điện thoại"), cx);
                        }))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Phát ứng dụng"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                self.render_input(
                                    window,
                                    cx,
                                    Field::Package,
                                    pkg_val,
                                    "Nhập gói ứng dụng (vd: com.reddit.frontpage)",
                                    &self.package_focus,
                                    None,
                                )
                                .flex_1(),
                            )
                            .child(primary_button("cast-open-app", "Mở cửa sổ ứng dụng", cx.listener(|this, _, _, cx| {
                                this.submit_field(Field::Package, cx);
                            }))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0x00000073))
                            .child("Ứng dụng gần đây — bấm để mở cửa sổ riêng"),
                    )
                    .child(grid),
            )
    }

    fn render_notifications_page(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let notifs: Vec<serde_json::Value> =
            serde_json::from_str::<Vec<serde_json::Value>>(&self.notifs_json).unwrap_or_default();
        let mut list = div().flex().flex_col().gap(px(10.));
        if notifs.is_empty() {
            list = list.child(
                div()
                    .p(px(18.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(0x000000cc))
                            .child("Chưa có thông báo nào từ điện thoại"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgba(0x00000080))
                            .child("Bật đồng bộ thông báo trên điện thoại (O+ Connect) và gửi thử một thông báo để kiểm tra."),
                    ),
            );
        } else {
            for n in notifs.iter() {
                let id = n.get("id").and_then(|x| x.as_u64()).unwrap_or(0);
                let app = n.get("app").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let title = n.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let body = n.get("body").and_then(|x| x.as_str()).unwrap_or("").to_string();
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(12.))
                        .p(px(14.))
                        .rounded_xl()
                        .bg(rgba(0xffffffd9))
                        .border_1()
                        .border_color(rgba(0x00000012))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgba(0x00000080))
                                        .child(app),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgba(0x000000e6))
                                        .child(if title.is_empty() { "(không tiêu đề)".to_string() } else { title }),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(rgba(0x00000099))
                                        .child(body),
                                ),
                        )
                        .child(secondary_button(
                            SharedString::from(format!("notif-x-{id}")),
                            "Xóa",
                            cx.listener(move |this, _, _, cx| {
                                let cmd = format!("dismiss {id}");
                                this.send_command(&cmd, Some("Đã xóa thông báo"), cx);
                            }),
                        )),
                );
            }
        }
        div()
            .id("notifs-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(26.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0x000000e6))
                            .child("Thông báo"),
                    )
                    .child(primary_button("notifs-dismiss", "Xóa tất cả", cx.listener(|this, _, _, cx| {
                        this.send_command("dismiss all", Some("Đã xóa tất cả thông báo"), cx);
                    }))),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgba(0x0000008c))
                    .child("Thông báo điện thoại được đồng bộ trực tiếp trong trung tâm thông báo Linux với biểu tượng ứng dụng và thao tác nhanh."),
            )
            .child(list)
    }

    fn render_settings_page(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let acc_row = if let Some(acc) = &self.account {
            let ch = acc
                .user_name
                .chars()
                .next()
                .unwrap_or('O')
                .to_uppercase()
                .to_string();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .size(px(42.))
                        .rounded_full()
                        .bg(rgb(0x247cff))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(0xffffff))
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(ch),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(acc.user_name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgba(0x00000073))
                                .child(format!("OPPO ID • {}", acc.account_digest)),
                        ),
                )
                .child(secondary_button("settings-logout", "Đăng xuất", cx.listener(|this, _, _, cx| {
                    this.logout(cx);
                })))
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .text_color(rgba(0x000000b3))
                        .child("Đăng nhập bằng tài khoản OPPO / OnePlus để đồng bộ danh tính và mở khóa các tính năng O+ Connect."),
                )
                .child(primary_button("settings-login", "Đăng nhập", cx.listener(|this, _, _, cx| {
                    this.start_login(cx);
                })))
        };

        let dev_state = if self.daemon.connected {
            "Đã kết nối"
        } else if self.daemon.online {
            "Chưa kết nối"
        } else {
            "oplus-connectd chưa chạy"
        };

        div()
            .id("settings-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(26.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(0x000000e6))
                    .child("Cài đặt & Tài khoản OPPO"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Tài khoản OPPO"),
                    )
                    .child(acc_row),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .rounded_xl()
                    .bg(rgba(0xffffffd9))
                    .border_1()
                    .border_color(rgba(0x00000012))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Thiết bị"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .text_size(px(13.))
                            .text_color(rgba(0x000000b3))
                            .child(format!("Máy tính: {}", self.local_name))
                            .child(format!("Điện thoại: {} {}", self.device_name, self.device_ip))
                            .child(format!("Daemon: {dev_state}")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .child(secondary_button("settings-connect", "Kết nối LAN", cx.listener(|this, _, _, cx| {
                                this.send_command("connect", Some("Đang kết nối tới điện thoại…"), cx);
                            })))
                            .child(secondary_button("settings-connect-usb", "Kết nối USB", cx.listener(|this, _, _, cx| {
                                this.send_command("connect usb", Some("Đang kết nối USB…"), cx);
                            })))
                            .child(secondary_button("settings-disconnect", "Ngắt kết nối", cx.listener(|this, _, _, cx| {
                                this.send_command("disconnect", Some("Đã ngắt kết nối điện thoại"), cx);
                            }))),
                    ),
            )
    }

    fn render_pairing_page(&mut self, cx: &mut Context<Self>) -> Div {
        let qr_el: AnyElement = if self.qr_url.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(240.))
                .rounded_lg()
                .bg(rgba(0xffffffd9))
                .border_1()
                .border_color(rgba(0x00000012))
                .text_size(px(13.))
                .text_color(rgba(0x0000008c))
                .child("Đang lấy mã QR từ oplus-connectd…")
                .into_any_element()
        } else {
            qr_grid(&self.qr_url).into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(26.))
            .gap(px(10.))
            .child(
                div()
                    .id("pairing-back")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(rgba(0x006aff))
                    .hover(|s| s.text_color(rgba(0x005fe6)))
                    .child("‹ Thiết bị")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Devices;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0x000000e6))
                            .child("Quét mã QR để kết nối"),
                    )
                    .child(
                        div()
                            .max_w(px(430.))
                            .text_center()
                            .text_size(px(13.))
                            .line_height(relative(1.5))
                            .text_color(rgba(0x0000008c))
                            .child("Trên điện thoại, mở O+ Connect (hoặc Cài đặt → Kết nối & chia sẻ → Ghép nhiều màn hình) rồi quét mã QR bên dưới."),
                    )
                    .child(qr_el)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .child(secondary_button(
                                "pairing-refresh",
                                "Làm mới mã QR",
                                cx.listener(|this, _, _, cx| {
                                    this.open_pairing(cx);
                                }),
                            )),
                    ),
            )
    }

    fn render_main_page(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Devices => self.render_devices_page(cx).into_any_element(),
            Page::Files => self.render_files_page(window, cx).into_any_element(),
            Page::Cast => self.render_cast_page(window, cx).into_any_element(),
            Page::Notifications => self.render_notifications_page(cx).into_any_element(),
            Page::Settings => self.render_settings_page(cx).into_any_element(),
            Page::Pairing => self.render_pairing_page(cx).into_any_element(),
        }
    }

    fn render_titlebar_overlay(&self, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(34.))
            .flex()
            .flex_row()
            .items_center()
            .px(px(14.))
            .gap(px(8.))
            .child(
                div()
                    .id("main-traffic")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("main-close")
                            .size(px(12.))
                            .cursor_pointer()
                            .child(img("macos-cast/close.svg").w(px(12.)).h(px(12.)))
                            .on_click(cx.listener(|_, _, window, _cx| {
                                window.remove_window();
                            })),
                    )
                    .child(
                        div()
                            .id("main-min")
                            .size(px(12.))
                            .cursor_pointer()
                            .child(img("macos-cast/min.svg").w(px(12.)).h(px(12.)))
                            .on_click(cx.listener(|_, _, window, _cx| {
                                window.minimize_window();
                            })),
                    )
                    .child(
                        div()
                            .id("main-max")
                            .size(px(12.))
                            .cursor_pointer()
                            .child(img("macos-cast/max.svg").w(px(12.)).h(px(12.)))
                            .on_click(cx.listener(|_, _, window, _cx| {
                                window.zoom_window();
                            })),
                    ),
            )
            .child(
                div()
                    .id("main-drag-area")
                    .flex_1()
                    .h_full()
                    .on_mouse_down(MouseButton::Left, |ev: &MouseDownEvent, window, _cx| {
                        if ev.click_count >= 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    }),
            )
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.render_sidebar(window, cx);
        let main_page = self.render_main_page(window, cx);
        let titlebar = self.render_titlebar_overlay(cx);
        let status_bar = self.status.clone().map(|(msg, _)| {
            div()
                .absolute()
                .bottom(px(16.))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px(px(14.))
                        .py(px(8.))
                        .rounded_full()
                        .bg(rgba(0x1c1c1eee))
                        .text_color(rgb(0xffffff))
                        .text_size(px(12.))
                        .shadow_md()
                        .child(msg),
                )
        });

        div()
            .id("main-root")
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(0xf5f5f7))
            .text_color(rgba(0x000000e6))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.send_paths(paths.paths().to_vec(), cx);
            }))
            .can_drop(|v, _, _| v.is::<ExternalPaths>())
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .my(px(8.))
                    .mr(px(8.))
                    .rounded_xl()
                    .bg(rgba(0xffffffa6))
                    .border_1()
                    .border_color(rgba(0x0000000d))
                    .overflow_hidden()
                    .child(main_page),
            )
            .child(titlebar)
            .when_some(status_bar, |this, bar| this.child(bar))
    }
}

fn pick_paths(folder: bool) -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let has_kdialog = std::process::Command::new("which")
        .arg("kdialog")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let output = if has_kdialog {
        if folder {
            std::process::Command::new("kdialog")
                .args(["--getexistingdirectory", &home, "Chọn thư mục gửi tới điện thoại"])
                .output()
        } else {
            std::process::Command::new("kdialog")
                .args([
                    "--getopenfilename",
                    "--multiple",
                    "--separate-output",
                    &home,
                    "Tất cả tệp (*)",
                    "--title",
                    "Gửi tệp tới điện thoại (O+ Connect)",
                ])
                .output()
        }
    } else if folder {
        std::process::Command::new("zenity")
            .args(["--file-selection", "--directory", "--title", "Chọn thư mục gửi tới điện thoại"])
            .output()
    } else {
        std::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--multiple",
                "--separator=\n",
                "--title",
                "Gửi tệp tới điện thoại (O+ Connect)",
            ])
            .output()
    };
    let Ok(out) = output else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

// ===================== Drop-zone floating window =====================

struct DropZone {
    status: String,
    until: Option<Instant>,
    _task: Task<()>,
}

impl DropZone {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let task = cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let res = this.update(cx, |this, cx| {
                if let Some(until) = this.until {
                    if Instant::now() >= until {
                        this.status = "Thả tệp vào đây".to_string();
                        this.until = None;
                        cx.notify();
                    }
                }
            });
            if res.is_err() {
                break;
            }
        });
        Self {
            status: "Thả tệp vào đây".to_string(),
            until: None,
            _task: task,
        }
    }
}

impl Render for DropZone {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("drop-root")
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0xf5f5f7))
            .rounded_xl()
            .border_1()
            .border_color(rgba(0x0000001f))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if paths.paths().is_empty() {
                    return;
                }
                let quoted: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| quote_path(&p.to_string_lossy()))
                    .collect();
                let count = quoted.len();
                let _ = send_daemon_cmd(&format!("put {}", quoted.join(" ")));
                this.status = format!("Đang gửi {count} mục...");
                this.until = Some(Instant::now() + Duration::from_secs(3));
                cx.notify();
            }))
            .can_drop(|v, _, _| v.is::<ExternalPaths>())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(28.))
                    .px(px(12.))
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(0x0000008c))
                            .child("Gửi tới điện thoại"),
                    )
                    .child(
                        div()
                            .id("drop-close")
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0x00000014)))
                            .text_size(px(12.))
                            .text_color(rgba(0x00000073))
                            .child("×")
                            .on_click(cx.listener(|_, _, window, _cx| {
                                window.remove_window();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .mx(px(12.))
                    .mb(px(12.))
                    .mt(px(2.))
                    .h(px(38.))
                    .px(px(14.))
                    .rounded_full()
                    .bg(rgba(0x0000000a))
                    .child(svg_icon("macos-ui/file.svg", 20.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgba(0x000000cc))
                            .child(self.status.clone()),
                    ),
            )
    }
}

fn open_drop_zone(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(250.), px(86.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("oplus-connect-ui-drop".into()),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| DropZone::new(window, cx)),
    )
    .detach_and_log_err(cx);
}

fn open_main_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(900.), px(640.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(760.), px(540.))),
            titlebar: Some(TitlebarOptions {
                title: Some("O+ Connect".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("oplus-connect-ui".into()),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| AppRoot::new(window, cx)),
    )
    .detach_and_log_err(cx);
}

fn main() {
    if std::env::var("OPLUS_LOGIN_HELPER").is_ok() {
        login_dialog::run_login_helper();
        return;
    }

    if let Err(e) = gstreamer::init() {
        eprintln!("[oplus-connect-ui] GStreamer init warning: {e}");
    }

    let drop_zone_only = std::env::var("OPLUS_DROP_ZONE").is_ok();
    let mirror_only = std::env::var("OPLUS_MIRROR_ONLY").is_ok();
    let mirror_pkg = std::env::var("OPLUS_MIRROR_PKG").unwrap_or_default();
    let mirror_title = std::env::var("OPLUS_MIRROR_TITLE").unwrap_or_default();
    let mirror_cid = std::env::var("OPLUS_MIRROR_CID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            if drop_zone_only {
                open_drop_zone(cx);
            } else if mirror_only {
                let title = if !mirror_title.is_empty() {
                    mirror_title.clone()
                } else if !mirror_pkg.is_empty() {
                    mirror_pkg.clone()
                } else {
                    "Màn hình điện thoại".to_string()
                };
                cast::open_cast_window(cx, title, mirror_pkg.clone(), mirror_cid);
            } else {
                open_main_window(cx);
            }
            cx.activate(true);
        });
}
