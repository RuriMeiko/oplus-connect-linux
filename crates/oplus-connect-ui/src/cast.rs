//! GPUI phone-cast window — 1:1 macOS `手机投屏.app` styling with GPU video,
//! touch/mouse/keyboard forwarding, audio/rotate/game-keymap controls and overlays.

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui::TaskExt;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image::{Frame as ImgFrame, RgbaImage};
use smallvec::SmallVec;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{quote_path, send_daemon_cmd};

const TITLEBAR_H: f32 = 40.0;
const VIDEO_SOCK: &str = "/tmp/oplus-connectd-video.sock";

struct FrameData {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

pub struct CastWindow {
    cid: u32,
    title: SharedString,
    pending: Arc<Mutex<Option<FrameData>>>,
    ended: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    privacy_path: PathBuf,
    rotation_path: PathBuf,
    audio_path: PathBuf,

    frame: Option<Arc<RenderImage>>,
    raw_w: u32,
    raw_h: u32,
    frame_w: f32,
    frame_h: f32,
    applied_rot: i32,
    last_fit: (u32, u32, i32),
    loading: bool,
    privacy: bool,
    rotation: i32,

    nav_visible: bool,
    nav_pinned: bool,
    mouse_pos: Point<Pixels>,
    controls_open: bool,
    traffic_hover: bool,
    audio_mode: u8,
    game_mode: bool,
    game_wasd: u8,
    dragging: bool,
    drop_msg: Option<(String, Instant)>,

    focus_handle: FocusHandle,
    _task: Task<()>,
}

fn read_flag(path: &PathBuf) -> i32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(0)
}

fn audio_mode_from_flag(path: &PathBuf) -> u8 {
    match std::fs::read_to_string(path).unwrap_or_default().trim() {
        "phone" => 1,
        "both" => 2,
        _ => 0,
    }
}

fn audio_flag_for_mode(mode: u8) -> (&'static str, &'static str) {
    match mode {
        1 => ("phone", "audio phone"),
        2 => ("both", "audio both"),
        _ => ("pc", "audio pc"),
    }
}

impl CastWindow {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        title: String,
        cid: u32,
    ) -> Self {
        let privacy_path = PathBuf::from(format!("/tmp/oplus-connect-privacy-{cid}.flag"));
        let rotation_path = PathBuf::from(format!("/tmp/oplus-connect-rotation-{cid}.flag"));
        let audio_path = PathBuf::from("/tmp/oplus-connect-audio-mode.flag");
        let _ = std::fs::write(&privacy_path, "0");
        let _ = std::fs::write(&rotation_path, "0");

        let pending: Arc<Mutex<Option<FrameData>>> = Arc::new(Mutex::new(None));
        let ended = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));

        spawn_video_thread(
            cid,
            pending.clone(),
            ended.clone(),
            running.clone(),
        );

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let close_running = running.clone();
        window.on_window_should_close(cx, move |_window, _cx| {
            close_running.store(false, Ordering::Release);
            let _ = send_daemon_cmd(&format!("cast stop {cid}"));
            true
        });

        let audio_mode = audio_mode_from_flag(&audio_path);

        let this = Self {
            cid,
            title: title.into(),
            pending,
            ended,
            running,
            privacy_path,
            rotation_path,
            audio_path,
            frame: None,
            raw_w: 1220,
            raw_h: 2712,
            frame_w: 1220.0,
            frame_h: 2712.0,
            applied_rot: 0,
            last_fit: (0, 0, -1),
            loading: true,
            privacy: false,
            rotation: 0,
            nav_visible: false,
            nav_pinned: false,
            mouse_pos: point(px(0.), px(0.)),
            controls_open: false,
            traffic_hover: false,
            audio_mode,
            game_mode: false,
            game_wasd: 0,
            dragging: false,
            drop_msg: None,
            focus_handle,
            _task: Task::ready(()),
        };
        this
    }

    fn poll_task(&self, window: &Window, cx: &mut Context<Self>) -> Task<()> {
        let pending = self.pending.clone();
        let ended = self.ended.clone();
        let privacy_path = self.privacy_path.clone();
        let rotation_path = self.rotation_path.clone();
        let audio_path = self.audio_path.clone();
        let _ = window;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(14))
                    .await;
                let res = this.update_in(cx, |this, window, cx| {
                    if !this.running.load(Ordering::Acquire) {
                        return;
                    }
                    let privacy = read_flag(&privacy_path) != 0;
                    if privacy != this.privacy {
                        this.privacy = privacy;
                        cx.notify();
                    }
                    let rot = read_flag(&rotation_path);
                    if rot != this.rotation {
                        this.rotation = rot;
                        cx.notify();
                    }
                    let audio = audio_mode_from_flag(&audio_path);
                    if audio != this.audio_mode {
                        this.audio_mode = audio;
                        cx.notify();
                    }
                    if let Some((_, until)) = &this.drop_msg {
                        if Instant::now() >= *until {
                            this.drop_msg = None;
                            cx.notify();
                        }
                    }
                    let maybe_frame = pending.lock().ok().and_then(|mut g| g.take());
                    if let Some(fd) = maybe_frame {
                        this.apply_frame(window, cx, fd);
                    }
                    if ended.load(Ordering::Acquire) && this.running.swap(false, Ordering::AcqRel) {
                        let _ = send_daemon_cmd(&format!("cast stop {}", this.cid));
                        window.remove_window();
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
    }

    fn apply_frame(&mut self, window: &mut Window, cx: &mut Context<Self>, fd: FrameData) {
        self.loading = false;
        self.raw_w = fd.width;
        self.raw_h = fd.height;
        let rot = if fd.width > fd.height { 0 } else { self.rotation };
        let (w, h, bytes) = rotate_bgra(&fd.bgra, fd.width, fd.height, rot);
        self.applied_rot = rot;
        self.frame_w = w as f32;
        self.frame_h = h as f32;

        if self.last_fit != (w, h, rot) {
            self.last_fit = (w, h, rot);
            let (mon_w, mon_h) = cx
                .primary_display()
                .map(|d| {
                    let b = d.visible_bounds();
                    (f32::from(b.size.width), f32::from(b.size.height))
                })
                .unwrap_or((1920.0, 1080.0));
            if let Some((tw, th)) = fit_window_size(w, h, mon_w, mon_h) {
                window.resize(size(px(tw), px(th)));
            }
        }

        if let Some(img) = RgbaImage::from_raw(w, h, bytes) {
            let mut frames: SmallVec<[ImgFrame; 1]> = SmallVec::new();
            frames.push(ImgFrame::new(img));
            self.frame = Some(Arc::new(RenderImage::new(frames)));
        }
        cx.notify();
    }

    fn map_coords(&self, window: &Window, pos: Point<Pixels>) -> Option<(u32, u32, u16, u16)> {
        let vp = window.viewport_size();
        let area_w = f32::from(vp.width);
        let area_h = f32::from(vp.height) - TITLEBAR_H;
        if area_w <= 1.0 || area_h <= 1.0 || self.frame_w <= 1.0 || self.frame_h <= 1.0 {
            return None;
        }
        let x = f32::from(pos.x);
        let y = f32::from(pos.y) - TITLEBAR_H;
        if y < 0.0 {
            return None;
        }
        let scale = (area_w / self.frame_w).min(area_h / self.frame_h);
        let disp_w = self.frame_w * scale;
        let disp_h = self.frame_h * scale;
        let off_x = (area_w - disp_w) * 0.5;
        let off_y = (area_h - disp_h) * 0.5;
        let nx = ((x - off_x) / disp_w).clamp(0.0, 1.0);
        let ny = ((y - off_y) / disp_h).clamp(0.0, 1.0);
        Some((
            (nx * self.frame_w) as u32,
            (ny * self.frame_h) as u32,
            self.frame_w as u16,
            self.frame_h as u16,
        ))
    }

    fn send_shortcut(&self, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            "home" => {
                let _ = send_daemon_cmd(&format!("key 3 0 tap {}", self.cid));
            }
            "zoom_in" => {
                let vp = window.viewport_size();
                let w = (f32::from(vp.width) * 1.15).clamp(320.0, 900.0);
                let h = (f32::from(vp.height) * 1.15).clamp(520.0, 1600.0);
                window.resize(size(px(w), px(h)));
            }
            "zoom_out" => {
                let vp = window.viewport_size();
                let w = (f32::from(vp.width) * 0.87).max(240.0);
                let h = (f32::from(vp.height) * 0.87).max(300.0);
                window.resize(size(px(w), px(h)));
            }
            "shot" => self.take_screenshot(),
            "toggle" => window.minimize_window(),
            _ => {
                let _ = cx;
            }
        }
    }

    fn take_screenshot(&self) {
        let Some(ri) = &self.frame else { return };
        let Some(src) = ri.as_bytes(0) else { return };
        let sz = ri.size(0);
        let w = sz.width.0 as u32;
        let h = sz.height.0 as u32;
        if w == 0 || h == 0 || src.len() < (w * h * 4) as usize {
            return;
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for px in src.chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        let Some(img) = RgbaImage::from_raw(w, h, rgba) else { return };
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let dir = format!("{home}/Pictures/O+Connect");
        let _ = std::fs::create_dir_all(&dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let path = format!("{dir}/Screenshot_{ts}.png");
        if image::DynamicImage::ImageRgba8(img).save(&path).is_ok() {
            let _ = Command::new("notify-send")
                .args(["O+ Connect", &format!("Đã lưu ảnh chụp màn hình: {path}")])
                .spawn();
        }
    }

    fn send_put(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let quoted: Vec<String> = paths
            .iter()
            .map(|p| quote_path(&p.to_string_lossy()))
            .collect();
        let cmd = format!("put {}", quoted.join(" "));
        match send_daemon_cmd(&cmd) {
            Ok(()) => {
                self.drop_msg = Some((
                    format!("Đang gửi {} tệp tới điện thoại...", paths.len()),
                    Instant::now() + Duration::from_secs(2),
                ));
            }
            Err(e) => {
                self.drop_msg = Some((format!("Lỗi gửi tệp: {e}"), Instant::now() + Duration::from_secs(3)));
            }
        }
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let sc = shortcut_map();
        if match_shortcut(&sc.home, ks) {
            self.send_shortcut("home", window, cx);
            return;
        }
        if match_shortcut(&sc.zoom_in, ks) {
            self.send_shortcut("zoom_in", window, cx);
            return;
        }
        if match_shortcut(&sc.zoom_out, ks) {
            self.send_shortcut("zoom_out", window, cx);
            return;
        }
        if match_shortcut(&sc.shot, ks) {
            self.send_shortcut("shot", window, cx);
            return;
        }
        if match_shortcut(&sc.toggle, ks) {
            self.send_shortcut("toggle", window, cx);
            return;
        }

        if self.game_mode {
            let key = ks.key.to_lowercase();
            let w = self.frame_w.max(1220.0) as u32;
            let h = self.frame_h.max(2712.0) as u32;
            let bit = match key.as_str() {
                "w" => Some(1u8),
                "s" => Some(2u8),
                "a" => Some(4u8),
                "d" => Some(8u8),
                _ => None,
            };
            if let Some(b) = bit {
                let prev = self.game_wasd;
                let next = prev | b;
                self.game_wasd = next;
                let cx_px = (w as f64 * 0.20) as i32;
                let cy_px = (h as f64 * 0.72) as i32;
                let rad = (w.min(h) as f64 * 0.10) as i32;
                let dx = (if next & 8 != 0 { rad } else { 0 }) - (if next & 4 != 0 { rad } else { 0 });
                let dy = (if next & 2 != 0 { rad } else { 0 }) - (if next & 1 != 0 { rad } else { 0 });
                let tx = (cx_px + dx).clamp(10, w as i32 - 10) as u32;
                let ty = (cy_px + dy).clamp(10, h as i32 - 10) as u32;
                if prev == 0 {
                    let _ = send_daemon_cmd(&format!("touch down {cx_px} {cy_px} {w} {h} {}", self.cid));
                }
                let _ = send_daemon_cmd(&format!("touch move {tx} {ty} {w} {h} {}", self.cid));
                return;
            }
            if let Some((rx, ry)) = action_point(&key) {
                let tx = (w as f64 * rx) as u32;
                let ty = (h as f64 * ry) as u32;
                let _ = send_daemon_cmd(&format!("touch down {tx} {ty} {w} {h} {}", self.cid));
                return;
            }
        }

        if let Some((kc, meta)) = map_key_to_android(&ks.key, ks.key_char.as_deref(), &ks.modifiers) {
            let _ = send_daemon_cmd(&format!("key {kc} {meta} down {}", self.cid));
        }
    }

    fn handle_key_up(&mut self, event: &KeyUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        if self.game_mode {
            let key = ks.key.to_lowercase();
            let w = self.frame_w.max(1220.0) as u32;
            let h = self.frame_h.max(2712.0) as u32;
            let bit = match key.as_str() {
                "w" => Some(1u8),
                "s" => Some(2u8),
                "a" => Some(4u8),
                "d" => Some(8u8),
                _ => None,
            };
            if let Some(b) = bit {
                let next = self.game_wasd & !b;
                self.game_wasd = next;
                let cx_px = (w as f64 * 0.20) as i32;
                let cy_px = (h as f64 * 0.72) as i32;
                if next == 0 {
                    let _ = send_daemon_cmd(&format!("touch up {cx_px} {cy_px} {w} {h} {}", self.cid));
                } else {
                    let rad = (w.min(h) as f64 * 0.10) as i32;
                    let dx = (if next & 8 != 0 { rad } else { 0 }) - (if next & 4 != 0 { rad } else { 0 });
                    let dy = (if next & 2 != 0 { rad } else { 0 }) - (if next & 1 != 0 { rad } else { 0 });
                    let tx = (cx_px + dx).clamp(10, w as i32 - 10) as u32;
                    let ty = (cy_px + dy).clamp(10, h as i32 - 10) as u32;
                    let _ = send_daemon_cmd(&format!("touch move {tx} {ty} {w} {h} {}", self.cid));
                }
                return;
            }
            if let Some((rx, ry)) = action_point(&key) {
                let tx = (w as f64 * rx) as u32;
                let ty = (h as f64 * ry) as u32;
                let _ = send_daemon_cmd(&format!("touch up {tx} {ty} {w} {h} {}", self.cid));
                return;
            }
        }
        if let Some((kc, meta)) = map_key_to_android(&ks.key, ks.key_char.as_deref(), &ks.modifiers) {
            let _ = send_daemon_cmd(&format!("key {kc} {meta} up {}", self.cid));
        }
    }

    fn render_traffic_lights(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = self.traffic_hover;
        div()
            .id("cast-traffic")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                if this.traffic_hover != *h {
                    this.traffic_hover = *h;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("cast-close")
                    .size(px(12.))
                    .cursor_pointer()
                    .child(
                        img(if hover { "macos-cast/close_hover.svg" } else { "macos-cast/close.svg" })
                            .w(px(12.))
                            .h(px(12.)),
                    )
                    .on_click(cx.listener(|this, _, window, _cx| {
                        let _ = send_daemon_cmd(&format!("cast stop {}", this.cid));
                        this.running.store(false, Ordering::Release);
                        window.remove_window();
                    })),
            )
            .child(
                div()
                    .id("cast-min")
                    .size(px(12.))
                    .cursor_pointer()
                    .child(
                        img(if hover { "macos-cast/min_hover.svg" } else { "macos-cast/min.svg" })
                            .w(px(12.))
                            .h(px(12.)),
                    )
                    .on_click(cx.listener(|_, _, window, _cx| {
                        window.minimize_window();
                    })),
            )
            .child(
                div()
                    .id("cast-max")
                    .size(px(12.))
                    .cursor_pointer()
                    .child(
                        img(if hover { "macos-cast/max_hover.svg" } else { "macos-cast/max.svg" })
                            .w(px(12.))
                            .h(px(12.)),
                    )
                    .on_click(cx.listener(|_, _, window, _cx| {
                        window.toggle_fullscreen();
                    })),
            )
    }

    fn render_titlebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.title.clone();
        let nav_pinned = self.nav_pinned;
        let controls_open = self.controls_open;
        div()
            .id("cast-titlebar")
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(TITLEBAR_H))
            .w_full()
            .px(px(12.))
            .bg(rgb(0x1f1f22))
            .border_b_1()
            .border_color(rgba(0xffffff14))
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(self.render_traffic_lights(cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(0xffffffe6))
                            .truncate()
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("cast-btn-shot")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff1f)))
                            .child(
                                svg()
                                    .path("macos-cast/screenshot_dark.svg")
                                    .w(px(15.))
                                    .h(px(15.))
                                    .text_color(rgba(0xffffffe6)),
                            )
                            .on_click(cx.listener(|this, _, _, _cx| {
                                this.take_screenshot();
                            })),
                    )
                    .child(
                        div()
                            .id("cast-btn-pin")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff1f)))
                            .when(nav_pinned, |s| s.bg(rgba(0x247cff4d)))
                            .child(
                                svg()
                                    .path(if nav_pinned { "macos-cast/unpin_dark.svg" } else { "macos-cast/pin_dark.svg" })
                                    .w(px(15.))
                                    .h(px(15.))
                                    .text_color(rgba(0xffffffe6)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.nav_pinned = !this.nav_pinned;
                                this.nav_visible = this.nav_pinned;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("cast-btn-more")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(0xffffff1f)))
                            .when(controls_open, |s| s.bg(rgba(0xffffff26)))
                            .child(
                                div()
                                    .text_color(rgba(0xffffffe6))
                                    .text_size(px(18.))
                                    .child("⋯"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controls_open = !this.controls_open;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_controls_popover(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let audio = self.audio_mode;
        let rotation = self.rotation;
        let game_mode = self.game_mode;
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(0xffffff73))
                .child("Âm thanh")
                .into_any_element(),
        );
        for (idx, label) in [(0u8, "Máy tính"), (1, "Điện thoại"), (2, "Cả hai")] {
            let selected = audio == idx;
            rows.push(
                div()
                    .id(("cast-audio", idx as usize))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |s| s.bg(rgba(0x247cff40)))
                    .hover(|s| s.bg(rgba(0xffffff14)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0xffffffe6))
                            .child(label),
                    )
                    .child(
                        div()
                            .size(px(10.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgba(0xffffff66))
                            .when(selected, |s| s.bg(rgb(0x247cff)).border_color(rgb(0x247cff))),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.audio_mode = idx;
                        let (flag, cmd) = audio_flag_for_mode(idx);
                        let _ = std::fs::write(&this.audio_path, flag);
                        let _ = send_daemon_cmd(cmd);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .id("cast-rotate")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(8.))
                .py(px(7.))
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff14)))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgba(0xffffffe6))
                        .child("Xoay dọc / ngang"),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgba(0xffffff73))
                        .child(if rotation == 0 { "Dọc" } else { "Ngang" }),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.rotation = if this.rotation == 0 { 1 } else { 0 };
                    let _ = std::fs::write(&this.rotation_path, this.rotation.to_string());
                    cx.notify();
                }))
                .into_any_element(),
        );
        rows.push(
            div()
                .id("cast-game-mode")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(8.))
                .py(px(7.))
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff14)))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgba(0xffffffe6))
                        .child("Bàn phím chơi game (WASD + J/K/L)"),
                )
                .child(
                    div()
                        .size(px(10.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgba(0xffffff66))
                        .when(game_mode, |s| s.bg(rgb(0x247cff)).border_color(rgb(0x247cff))),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.game_mode = !this.game_mode;
                    if !this.game_mode {
                        this.game_wasd = 0;
                    }
                    cx.notify();
                }))
                .into_any_element(),
        );

        div()
            .id("cast-popover")
            .absolute()
            .top(px(TITLEBAR_H + 4.0))
            .right(px(8.))
            .w(px(236.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(8.))
            .rounded_xl()
            .bg(rgb(0x2a2a2e))
            .border_1()
            .border_color(rgba(0xffffff1f))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.controls_open = false;
                cx.notify();
            }))
            .children(rows)
    }

    fn render_nav_pill(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cid = self.cid;
        let make_btn = |id: &'static str, svg_path: &'static str, keycode: u32, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(34.))
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff24)))
                .child(
                    svg()
                        .path(svg_path)
                        .w(px(15.))
                        .h(px(15.))
                        .text_color(rgba(0xffffffe6)),
                )
                .on_click(cx.listener(move |_, _, _, _cx| {
                    let _ = send_daemon_cmd(&format!("key {keycode} 0 tap {cid}"));
                }))
        };
        div()
            .id("cast-nav-pill")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(6.))
            .rounded_full()
            .bg(rgba(0x000000a6))
            .shadow_md()
            .child(make_btn("cast-nav-back", "macos-cast/back_dark.svg", 4, cx))
            .child(make_btn("cast-nav-home", "macos-cast/home_dark.svg", 3, cx))
            .child(make_btn("cast-nav-recent", "macos-cast/list_dark.svg", 187, cx))
    }

    fn render_video(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.frame.clone();
        let cid = self.cid;
        let mut video = div()
            .id("cast-video")
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .bg(rgb(0x0c0c0e))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.focus_handle.focus(window, cx);
                    this.dragging = true;
                    if let Some((px_, py_, w, h)) = this.map_coords(window, ev.position) {
                        let _ = send_daemon_cmd(&format!("touch down {px_} {py_} {w} {h} {}", this.cid));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    this.dragging = false;
                    if let Some((px_, py_, w, h)) = this.map_coords(window, ev.position) {
                        let _ = send_daemon_cmd(&format!("touch up {px_} {py_} {w} {h} {}", this.cid));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                this.mouse_pos = ev.position;
                let vp_h = f32::from(window.viewport_size().height);
                let y = f32::from(ev.position.y);
                let near_bottom = y >= vp_h - 88.0;
                let show_nav = this.nav_pinned || near_bottom;
                if show_nav != this.nav_visible {
                    this.nav_visible = show_nav;
                    cx.notify();
                } else if ev.pressed_button == Some(MouseButton::Left) && this.dragging {
                    if let Some((px_, py_, w, h)) = this.map_coords(window, ev.position) {
                        let _ = send_daemon_cmd(&format!("touch move {px_} {py_} {w} {h} {}", this.cid));
                    }
                } else {
                    cx.notify();
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.controls_open {
                    this.controls_open = false;
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                let (dx, dy) = match ev.delta {
                    ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                    ScrollDelta::Lines(p) => (p.x * 24.0, p.y * 24.0),
                };
                if dx.abs() < 0.01 && dy.abs() < 0.01 {
                    return;
                }
                let Some((px_, py_, w, h)) = this.map_coords(window, ev.position) else { return };
                let ctrl = ev.modifiers.control;
                let cid_c = this.cid;
                let mut cmd_list: Vec<String> = Vec::new();
                if ctrl {
                    let zoom_in = dy < 0.0;
                    let r0 = if zoom_in { 90 } else { 220 };
                    let r1 = if zoom_in { 220 } else { 90 };
                    let clamp_x = |v: i32| v.clamp(10, (w as i32).saturating_sub(10)) as u32;
                    let xa0 = clamp_x(px_ as i32 - r0);
                    let xb0 = clamp_x(px_ as i32 + r0);
                    cmd_list.push(format!("mtouch 0 {w} {h} {cid_c} 0,{xa0},{py_}"));
                    cmd_list.push(format!("mtouch 261 {w} {h} {cid_c} 0,{xa0},{py_} 1,{xb0},{py_}"));
                    for step in 1..=4 {
                        let r = r0 + (r1 - r0) * step / 4;
                        let xa = clamp_x(px_ as i32 - r);
                        let xb = clamp_x(px_ as i32 + r);
                        cmd_list.push(format!("mtouch 2 {w} {h} {cid_c} 0,{xa},{py_} 1,{xb},{py_}"));
                    }
                    let xa1 = clamp_x(px_ as i32 - r1);
                    let xb1 = clamp_x(px_ as i32 + r1);
                    cmd_list.push(format!("mtouch 262 {w} {h} {cid_c} 0,{xa1},{py_} 1,{xb1},{py_}"));
                    cmd_list.push(format!("mtouch 1 {w} {h} {cid_c} 0,{xa1},{py_}"));
                } else {
                    let swipe_dx = (-dx * 160.0).clamp(-360.0, 360.0) as i32;
                    let swipe_dy = (-dy * 220.0).clamp(-480.0, 480.0) as i32;
                    let clamp_x = |v: i32| v.clamp(10, (w as i32).saturating_sub(10)) as u32;
                    let clamp_y = |v: i32| v.clamp(10, (h as i32).saturating_sub(10)) as u32;
                    cmd_list.push(format!("touch down {px_} {py_} {w} {h} {cid_c}"));
                    for step in 1..=4 {
                        let nx = clamp_x(px_ as i32 + swipe_dx * step / 4);
                        let ny = clamp_y(py_ as i32 + swipe_dy * step / 4);
                        cmd_list.push(format!("touch move {nx} {ny} {w} {h} {cid_c}"));
                    }
                    let ex = clamp_x(px_ as i32 + swipe_dx);
                    let ey = clamp_y(py_ as i32 + swipe_dy);
                    cmd_list.push(format!("touch up {ex} {ey} {w} {h} {cid_c}"));
                }
                std::thread::spawn(move || {
                    for c in cmd_list {
                        let _ = send_daemon_cmd(&c);
                        std::thread::sleep(Duration::from_millis(11));
                    }
                });
                let _ = cx;
            }))
            .on_pinch(cx.listener(|this, ev: &PinchEvent, window, cx| {
                let Some((px_, py_, w, h)) = this.map_coords(window, ev.position) else { return };
                let cid_c = this.cid;
                let r = (120.0 * (1.0 + ev.delta)).clamp(30.0, 480.0) as i32;
                let clamp_x = |v: i32| v.clamp(10, (w as i32).saturating_sub(10)) as u32;
                let xa = clamp_x(px_ as i32 - r);
                let xb = clamp_x(px_ as i32 + r);
                let _ = send_daemon_cmd(&format!("mtouch 2 {w} {h} {cid_c} 0,{xa},{py_} 1,{xb},{py_}"));
                let _ = cx;
            }));

        if let Some(ri) = frame {
            video = video.child(
                img(ImageSource::Render(ri))
                    .object_fit(ObjectFit::Contain)
                    .w_full()
                    .h_full(),
            );
        }

        if self.loading {
            let title = self.title.clone();
            video = video.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .bg(rgb(0x1a1a1a))
                    .child(
                        img("macos-cast/loading.png")
                            .w(px(36.))
                            .h(px(36.)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgba(0xffffff8c))
                            .child(format!("Đang kết nối tới {title}…")),
                    ),
            );
        }

        if self.privacy {
            video = video.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .bg(rgba(0x141416f2))
                    .child(
                        svg()
                            .path("macos-cast/lock.svg")
                            .w(px(76.))
                            .h(px(76.))
                            .text_color(rgba(0xffffffe6)),
                    )
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(0xffffffe6))
                            .child("Nội dung ứng dụng đã được ẩn để bảo vệ quyền riêng tư"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0xffffff73))
                            .child("Tiếp tục xem trên điện thoại"),
                    ),
            );
        }

        if let Some((msg, _)) = &self.drop_msg {
            let msg = msg.clone();
            video = video.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .bg(rgba(0x0066ff99))
                    .child(
                        svg()
                            .path("macos-cast/drag.svg")
                            .w(px(52.))
                            .h(px(52.))
                            .text_color(rgba(0xffffffff)),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0xffffffff))
                            .child(msg),
                    ),
            );
        }

        if self.nav_visible || self.nav_pinned {
            video = video.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(16.))
                    .flex()
                    .justify_center()
                    .child(self.render_nav_pill(cx)),
            );
        }

        let _ = (window, cid);
        video
    }

    fn render_root(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let titlebar = self.render_titlebar(cx);
        let video = self.render_video(window, cx);
        let mut root = div()
            .id("cast-root")
            .track_focus(&self.focus_handle)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x1a1a1c))
            .text_color(rgba(0xffffffe6))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key_down(event, window, cx);
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                this.handle_key_up(event, window, cx);
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let _ = window;
                this.send_put(paths.paths(), cx);
            }))
            .can_drop(|v, _, _| v.is::<ExternalPaths>())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.controls_open {
                    this.controls_open = false;
                    cx.notify();
                }
            }))
            .child(titlebar)
            .child(video);

        if self.controls_open {
            root = root.child(self.render_controls_popover(cx));
        }
        root
    }
}

impl Render for CastWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._task.is_ready() {
            // Replace the placeholder task once the view is alive and has a window.
            self._task = self.poll_task(window, cx);
        }
        self.render_root(window, cx)
    }
}

impl Drop for CastWindow {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = send_daemon_cmd(&format!("cast stop {}", self.cid));
    }
}

impl Focusable for CastWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn open_cast_window(cx: &mut App, title: String, component: String, cid: u32) {
    let cmd = if component.is_empty() {
        format!("cast --cid {cid}")
    } else {
        format!("cast --cid {cid} {component}")
    };
    if let Err(e) = send_daemon_cmd(&cmd) {
        eprintln!("Failed to start cast: {e}");
    }
    let bounds = Bounds::centered(None, size(px(407.), px(950.)), cx);
    let title_for_win = title.clone();
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("oplus-connect-ui-cast".into()),
            ..Default::default()
        },
        move |window, cx| {
            let title = title_for_win;
            cx.new(|cx| CastWindow::new(window, cx, title, cid))
        },
    )
    .detach_and_log_err(cx);
}

fn spawn_video_thread(
    cid: u32,
    pending: Arc<Mutex<Option<FrameData>>>,
    ended: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let sock_paths: Vec<String> = if cid == 0 {
            vec![
                VIDEO_SOCK.to_string(),
                "/tmp/oplus-cast-video-0.sock".to_string(),
            ]
        } else {
            vec![
                format!("/tmp/oplus-connectd-video-{cid}.sock"),
                format!("/tmp/oplus-cast-video-{cid}.sock"),
            ]
        };
        let mut stream = None;
        // The daemon only binds the video socket after WebRTC ICE/SDP completes,
        // which can take several seconds on a sleeping phone.
        for _ in 0..300 {
            if !running.load(Ordering::Acquire) {
                return;
            }
            for p in &sock_paths {
                if let Ok(s) = UnixStream::connect(p) {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
                    stream = Some(s);
                    break;
                }
            }
            if stream.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(mut stream) = stream else {
            ended.store(true, Ordering::Release);
            return;
        };

        let decode_and_convert = if gst::ElementFactory::find("vah264dec").is_some() {
            "vah264dec compliance=flexible ! queue leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! videoconvert n-threads=2"
        } else {
            "avdec_h264 max-threads=2 ! queue leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! videoconvert n-threads=2"
        };
        let desc = format!(
            "appsrc name=src is-live=true format=time do-timestamp=true max-bytes=0 ! h264parse ! {decode_and_convert} ! video/x-raw,format=BGRA ! appsink name=sink sync=false max-buffers=1 drop=true"
        );
        let pipeline = match gst::parse::launch(&desc) {
            Ok(p) => p.downcast::<gst::Pipeline>().unwrap(),
            Err(e) => {
                eprintln!("gst parse failed: {e}");
                ended.store(true, Ordering::Release);
                return;
            }
        };
        let appsrc = pipeline
            .by_name("src")
            .unwrap()
            .downcast::<gst_app::AppSrc>()
            .unwrap();
        let appsink = pipeline
            .by_name("sink")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();

        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let caps = sample.caps().ok_or(gst::FlowError::Error)?;
                    let info = gst_video::VideoInfo::from_caps(caps)
                        .map_err(|_| gst::FlowError::Error)?;
                    let buffer = sample.buffer_owned().ok_or(gst::FlowError::Error)?;
                    let mapped = buffer
                        .into_mapped_buffer_readable()
                        .map_err(|_| gst::FlowError::Error)?;
                    let width = info.width();
                    let height = info.height();
                    let stride = info.stride()[0] as usize;
                    let row_bytes = width as usize * 4;
                    let bytes: &[u8] = mapped.as_ref();
                    if stride < row_bytes || bytes.len() < stride * height as usize {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let mut bgra = vec![0u8; row_bytes * height as usize];
                    for y in 0..height as usize {
                        let src_off = y * stride;
                        let dst_off = y * row_bytes;
                        bgra[dst_off..dst_off + row_bytes]
                            .copy_from_slice(&bytes[src_off..src_off + row_bytes]);
                    }
                    if let Ok(mut g) = pending.lock() {
                        *g = Some(FrameData { width, height, bgra });
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        let _ = pipeline.set_state(gst::State::Playing);
        let mut buf = vec![0u8; 65536];
        while running.load(Ordering::Acquire) {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let gbuf = gst::Buffer::from_slice(buf[..n].to_vec());
                    if appsrc.push_buffer(gbuf).is_err() {
                        break;
                    }
                }
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(_) => break,
            }
        }
        let _ = appsrc.end_of_stream();
        let _ = pipeline.set_state(gst::State::Null);
        if running.load(Ordering::Acquire) {
            ended.store(true, Ordering::Release);
        }
    });
}

fn rotate_bgra(src: &[u8], w: u32, h: u32, rot: i32) -> (u32, u32, Vec<u8>) {
    let wu = w as usize;
    let hu = h as usize;
    if src.len() < wu * hu * 4 {
        return (w, h, src.to_vec());
    }
    if rot == 0 || !(1..=3).contains(&rot) {
        return (w, h, src.to_vec());
    }
    if rot == 2 {
        let mut out = vec![0u8; src.len()];
        let n = wu * hu;
        for i in 0..n {
            let si = (n - 1 - i) * 4;
            let di = i * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
        return (w, h, out);
    }
    let (nw, nh) = (hu, wu);
    let mut out = vec![0u8; src.len()];
    for y in 0..hu {
        for x in 0..wu {
            let (dx, dy) = if rot == 1 {
                (y, wu - 1 - x)
            } else {
                (hu - 1 - y, x)
            };
            let si = (y * wu + x) * 4;
            let di = (dy * nw + dx) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    (nw as u32, nh as u32, out)
}

fn fit_window_size(video_w: u32, video_h: u32, mon_w: f32, mon_h: f32) -> Option<(f32, f32)> {
    if video_w == 0 || video_h == 0 {
        return None;
    }
    let is_landscape = video_w > video_h;
    let aspect = video_w as f32 / video_h as f32;
    let max_h = (mon_h * 0.88).max(600.0);
    let max_w = (mon_w * 0.80).max(400.0);
    let (tw, th) = if !is_landscape {
        let vid_h = (max_h - TITLEBAR_H).max(400.0);
        let vid_w = (vid_h * aspect).min(max_w);
        let final_vid_h = vid_w / aspect;
        (vid_w, final_vid_h + TITLEBAR_H)
    } else {
        let mut vid_w = (mon_w * 0.72).min(max_w);
        let mut vid_h = vid_w / aspect;
        if vid_h + TITLEBAR_H > max_h {
            vid_h = (max_h - TITLEBAR_H).max(300.0);
            vid_w = vid_h * aspect;
        }
        (vid_w, vid_h + TITLEBAR_H)
    };
    Some((tw.max(300.0), th.max(300.0)))
}

fn action_point(key: &str) -> Option<(f64, f64)> {
    match key {
        "space" => Some((0.84, 0.78)),
        "j" => Some((0.76, 0.70)),
        "k" => Some((0.86, 0.62)),
        "l" => Some((0.90, 0.50)),
        _ => None,
    }
}

fn map_key_to_android(key: &str, key_char: Option<&str>, mods: &Modifiers) -> Option<(u32, u32)> {
    let mut meta = 0u32;
    if mods.shift {
        meta |= 0x01;
    }
    if mods.alt {
        meta |= 0x02;
    }
    if mods.control {
        meta |= 0x1000;
    }
    let special = match key.to_lowercase().as_str() {
        "escape" => Some(4u32),
        "home" => Some(3u32),
        "enter" => Some(66u32),
        "backspace" => Some(67u32),
        "delete" => Some(112u32),
        "tab" => Some(61u32),
        "space" => Some(62u32),
        "up" => Some(19u32),
        "down" => Some(20u32),
        "left" => Some(21u32),
        "right" => Some(22u32),
        "pageup" => Some(92u32),
        "pagedown" => Some(93u32),
        "end" => Some(123u32),
        _ => None,
    };
    if let Some(kc) = special {
        return Some((kc, meta));
    }
    let ch = key_char
        .and_then(|s| s.chars().next())
        .or_else(|| key.chars().next())?;
    let (kc, need_shift) = match ch {
        'a'..='z' => (29 + (ch as u32 - 'a' as u32), false),
        'A'..='Z' => (29 + (ch as u32 - 'A' as u32), true),
        '0'..='9' => (7 + (ch as u32 - '0' as u32), false),
        '!' => (8, true),
        '@' => (9, true),
        '#' => (10, true),
        '$' => (11, true),
        '%' => (12, true),
        '^' => (13, true),
        '&' => (14, true),
        '*' => (15, true),
        '(' => (16, true),
        ')' => (7, true),
        '-' => (69, false),
        '_' => (69, true),
        '=' => (70, false),
        '+' => (70, true),
        '[' => (71, false),
        '{' => (71, true),
        ']' => (72, false),
        '}' => (72, true),
        '\\' => (73, false),
        '|' => (73, true),
        ';' => (74, false),
        ':' => (74, true),
        '\'' => (75, false),
        '"' => (75, true),
        ',' => (55, false),
        '<' => (55, true),
        '.' => (56, false),
        '>' => (56, true),
        '/' => (76, false),
        '?' => (76, true),
        '`' => (68, false),
        '~' => (68, true),
        _ => return None,
    };
    if need_shift {
        meta |= 0x01;
    }
    Some((kc, meta))
}

struct Shortcuts {
    home: String,
    zoom_in: String,
    zoom_out: String,
    shot: String,
    toggle: String,
}

fn shortcut_map() -> Shortcuts {
    let sc: serde_json::Value = std::fs::read_to_string("/tmp/oplus-connect-shortcuts.json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let get = |k: &str, d: &str| {
        sc.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or(d)
            .to_string()
    };
    Shortcuts {
        home: get("screen_home", "Alt H"),
        zoom_in: get("zoom_in", "Alt ="),
        zoom_out: get("zoom_out", "Alt -"),
        shot: get("screen_shot", "Alt A"),
        toggle: get("screen_control", "Alt W"),
    }
}

fn match_shortcut(binding: &str, ks: &Keystroke) -> bool {
    let mut need_alt = false;
    let mut need_ctrl = false;
    let mut need_shift = false;
    let mut key_tok = String::new();
    for tok in binding.replace('+', " + ").split_whitespace() {
        match tok.to_lowercase().as_str() {
            "alt" | "⌥" | "option" => need_alt = true,
            "ctrl" | "control" | "⌃" | "cmd" | "⌘" => need_ctrl = true,
            "shift" | "⇧" => need_shift = true,
            "+" => {
                if !key_tok.is_empty() {
                    continue;
                }
            }
            other => key_tok = other.to_string(),
        }
    }
    if key_tok.is_empty() {
        if binding.trim().ends_with('+') {
            key_tok = "+".to_string();
        } else {
            return false;
        }
    }
    if need_alt != ks.modifiers.alt
        || need_ctrl != (ks.modifiers.control || ks.modifiers.platform)
        || (need_shift && !ks.modifiers.shift)
    {
        return false;
    }
    let kname = ks.key.to_lowercase();
    let kchar = ks
        .key_char
        .as_deref()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_lowercase().to_string())
        .unwrap_or_default();
    match key_tok.as_str() {
        "=" | "+" | "equal" | "plus" => matches!(kname.as_str(), "=" | "+" | "plus" | "equal"),
        "-" | "minus" => matches!(kname.as_str(), "-" | "_" | "minus"),
        other => kname == other || kchar == other,
    }
}
