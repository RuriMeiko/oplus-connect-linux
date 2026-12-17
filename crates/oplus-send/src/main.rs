//! `oplus-send` — pure-Rust Linux replacement for O+ Connect's macOS FinderSync right-click
//! helper (`RightClickCLI.app` / `FinderSyncExc.appex`).
//!
//! It implements the exact API and logic that the official Electron frontend exposes on
//! `http://127.0.0.1:49889`:
//!
//!   GET  /               -> `Hello World!`
//!   POST /receive-path   {"path": "<local path>"} -> `Path received`
//!        (stats the path; for a directory walks it recursively and totals the file sizes,
//!         then emits the internal `RightClickSendAddress` event that triggers an OShare
//!         upload to the phone)
//!
//! On top of that it can either:
//!   * talk to the running Electron frontend via the port 49889 API (default `send` mode,
//!     identical to the macOS FinderSync extension),
//!   * talk directly to the Rust daemon's control socket `/tmp/oplus-connectd.sock`
//!     (`--direct`, `put ...` command, works headless without Electron),
//!   * or run the whole right-click HTTP server itself in Rust (`--serve`), which is a
//!     standalone reimplementation of the 49889 endpoint that forwards straight to the
//!     daemon — so the feature works even when the official renderer is not running.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_PORT: u16 = 49889;
const DEFAULT_CTL_SOCK: &str = "/tmp/oplus-connectd.sock";
const DEFAULT_STATE: &str = "/tmp/oplus-connectd-state.json";
const DEFAULT_LOG: &str = "/tmp/oplus-connectd.log";

#[derive(Clone, Debug)]
struct Opts {
    port: u16,
    ctl_sock: String,
    direct: bool,
    serve: bool,
    wait: bool,
    quiet: bool,
    status: bool,
    paths: Vec<String>,
}

fn usage() -> ! {
    eprintln!(
        "Usage:
  oplus-send [options] <file-or-folder>...
      Send files/folders to the paired phone (right-click helper replacement).
      Default: POST each file to the running O+ Connect app on 127.0.0.1:49889.
      Folders are expanded recursively (pure Rust) because the official renderer
      expects one file path per event.

  oplus-send --serve [--port 49889]
      Run the standalone Rust right-click HTTP API server (GET /, POST /receive-path)
      that forwards received paths straight to oplus-connectd.

  oplus-send --status
      Print the state of the app API, daemon socket and connection.

Options:
  --direct      Skip the Electron API; write `put` commands directly to oplus-connectd
  --port <p>    Right-click HTTP API port (default 49889)
  --ctl-sock <path>  Daemon control socket (default /tmp/oplus-connectd.sock)
  --wait        Wait for the daemon log to confirm transfer completion (implies notify)
  --quiet       No desktop notifications
  -h, --help    Show this help"
    );
    std::process::exit(2);
}

fn parse_args() -> Opts {
    let mut o = Opts {
        port: DEFAULT_PORT,
        ctl_sock: DEFAULT_CTL_SOCK.to_string(),
        direct: false,
        serve: false,
        wait: false,
        quiet: false,
        status: false,
        paths: Vec::new(),
    };
    let mut it = std::env::args().skip(1);
    let mut no_more_flags = false;
    while let Some(a) = it.next() {
        if no_more_flags {
            o.paths.push(a);
            continue;
        }
        match a.as_str() {
            "--" => no_more_flags = true,
            "-h" | "--help" => usage(),
            "--serve" => o.serve = true,
            "--direct" => o.direct = true,
            "--wait" => o.wait = true,
            "--quiet" => o.quiet = true,
            "--status" => o.status = true,
            "--port" => {
                o.port = it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage());
            }
            "--ctl-sock" => {
                o.ctl_sock = it.next().unwrap_or_else(|| usage());
            }
            s if s.starts_with("--port=") => {
                o.port = s[7..].parse().unwrap_or_else(|_| usage());
            }
            s if s.starts_with("--ctl-sock=") => {
                o.ctl_sock = s[11..].to_string();
            }
            s if s.starts_with('-') && s.len() > 1 => {
                eprintln!("Unknown option: {s}");
                usage();
            }
            _ => o.paths.push(a),
        }
    }
    o
}

fn notify(quiet: bool, summary: &str, body: &str) {
    if quiet {
        return;
    }
    let _ = Command::new("notify-send")
        .args(["-a", "O+ Connect", summary, body])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn basename(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn abs_path(p: &str) -> PathBuf {
    let pb = if let Some(rest) = p.strip_prefix("~/") {
        match std::env::var("HOME") {
            Ok(h) => PathBuf::from(h).join(rest),
            Err(_) => PathBuf::from(p),
        }
    } else {
        PathBuf::from(p)
    };
    if pb.is_absolute() {
        pb
    } else {
        std::env::current_dir().map(|c| c.join(&pb)).unwrap_or(pb)
    }
}

/// Recursively collect regular files under `dir` (pure Rust equivalent of the Node walk in
/// background.js's `/receive-path` handler).
fn walk_dir(dir: &Path, out: &mut Vec<PathBuf>, total: &mut u64) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_dir() {
            // do not follow directory symlinks into loops
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    continue;
                }
            }
            walk_dir(&path, out, total)?;
        } else if ft.is_file() || ft.is_symlink() {
            if let Ok(meta) = fs::metadata(&path) {
                if meta.is_file() {
                    *total += meta.len();
                    out.push(path);
                }
            }
        }
    }
    Ok(())
}

fn describe_path(p: &Path) -> Value {
    match fs::metadata(p) {
        Ok(meta) if meta.is_file() => json!({
            "size": meta.len(),
            "type": "file",
            "fileName": basename(p),
            "addressStr": p.to_string_lossy(),
        }),
        Ok(meta) if meta.is_dir() => {
            let mut files = Vec::new();
            let mut total = 0u64;
            let _ = walk_dir(p, &mut files, &mut total);
            json!({
                "size": total,
                "type": "directory",
                "fileName": files.iter().map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            })
        }
        _ => json!({ "size": 0, "type": "error", "fileName": "" }),
    }
}

/// Minimal HTTP/1.1 request over a TCP socket.
fn http_request(port: u16, method: &str, path: &str, body: Option<&str>) -> std::io::Result<(u16, String)> {
    let addr = ("127.0.0.1", port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "no socket addr"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes())?;
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp)?;
    let text = String::from_utf8_lossy(&resp).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let body_part = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((status, body_part))
}

fn api_post_path(port: u16, path: &Path) -> std::io::Result<u16> {
    let payload = json!({ "path": path.to_string_lossy() }).to_string();
    let (status, _) = http_request(port, "POST", "/receive-path", Some(&payload))?;
    Ok(status)
}

fn api_alive(port: u16) -> bool {
    matches!(http_request(port, "GET", "/", None), Ok((200, _)))
}

/// Send a `put "..."` command line to the daemon control socket.
fn daemon_put(ctl_sock: &str, files: &[PathBuf]) -> std::io::Result<()> {
    let mut stream = std::os::unix::net::UnixStream::connect(ctl_sock)?;
    let quoted = files
        .iter()
        .map(|p| format!("\"{}\"", p.to_string_lossy().replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(" ");
    stream.write_all(format!("put {quoted}\n").as_bytes())?;
    stream.flush()
}

fn daemon_connected() -> bool {
    let Ok(text) = fs::read_to_string(DEFAULT_STATE) else {
        return false;
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("connected").and_then(|c| c.as_bool()))
        .unwrap_or(false)
}

/// Run one standard `put` of all files and return whether the daemon accepted it.
fn send_via_direct(opts: &Opts, files: &[PathBuf]) -> bool {
    if !Path::new(&opts.ctl_sock).exists() {
        notify(opts.quiet, "O+ Connect", "oplus-connectd chưa chạy");
        eprintln!("oplus-connectd control socket not found: {}", opts.ctl_sock);
        return false;
    }
    if !daemon_connected() {
        notify(opts.quiet, "O+ Connect", "Điện thoại chưa được kết nối");
        eprintln!("phone is not connected ({} reports not connected)", DEFAULT_STATE);
        return false;
    }
    let log_offset = fs::metadata(DEFAULT_LOG).map(|m| m.len()).unwrap_or(0);
    if let Err(e) = daemon_put(&opts.ctl_sock, files) {
        notify(opts.quiet, "O+ Connect", "Không kết nối được tới oplus-connectd");
        eprintln!("failed to write to {}: {e}", opts.ctl_sock);
        return false;
    }
    let label = if files.len() == 1 {
        basename(&files[0])
    } else {
        format!("{} tệp", files.len())
    };
    notify(opts.quiet, "O+ Connect", &format!("Đang gửi {label} tới điện thoại..."));
    if opts.wait {
        wait_for_log(opts, &files, log_offset);
    }
    true
}

fn wait_for_log(opts: &Opts, files: &[PathBuf], log_offset: u64) {
    let started = Instant::now();
    let total: u64 = files
        .iter()
        .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
        .sum();
    loop {
        if let Ok(meta) = fs::metadata(DEFAULT_LOG) {
            if meta.len() > log_offset {
                use std::io::{Seek, SeekFrom};
                if let Ok(mut f) = fs::File::open(DEFAULT_LOG) {
                    let _ = f.seek(SeekFrom::Start(log_offset));
                    let mut buf = Vec::new();
                    let _ = f.read_to_end(&mut buf);
                    let tail = String::from_utf8_lossy(&buf);
                    if tail.contains("`put` failed:") {
                        notify(opts.quiet, "O+ Connect", "Gửi tới điện thoại thất bại");
                        return;
                    }
                    let done = files.iter().all(|p| {
                        let n = basename(p);
                        tail.contains(&format!("UPLOAD STREAMED RAW! *** \"{n}\""))
                            || tail.contains(&format!("UPLOAD STREAMED ZIP! *** \"{n}\""))
                    });
                    if done {
                        if total > 1024 * 1024 {
                            notify(
                                opts.quiet,
                                "O+ Connect",
                                &format!("Đã gửi {} ({:.1} MB) tới thư mục OPPO Connect", files.len(), total as f64 / (1024.0 * 1024.0)),
                            );
                        } else {
                            notify(opts.quiet, "O+ Connect", "Đã gửi tới thư mục OPPO Connect!");
                        }
                        return;
                    }
                }
            }
        }
        if started.elapsed() > Duration::from_secs(180) {
            notify(opts.quiet, "O+ Connect", "Gửi quá thời gian chờ");
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Expand CLI arguments into a flat list of regular files.
fn expand_paths(paths: &[String]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for raw in paths {
        let p = abs_path(raw);
        match fs::metadata(&p) {
            Ok(m) if m.is_dir() => {
                let mut sub = Vec::new();
                let mut total = 0u64;
                if let Err(e) = walk_dir(&p, &mut sub, &mut total) {
                    eprintln!("warning: cannot read directory {}: {e}", p.display());
                }
                files.extend(sub);
            }
            Ok(m) if m.is_file() => files.push(p),
            Ok(_) => eprintln!("warning: not a regular file, skipping: {}", p.display()),
            Err(e) => eprintln!("warning: {}: {e}", p.display()),
        }
    }
    files
}

fn cmd_status(opts: &Opts) -> i32 {
    let api = api_alive(opts.port);
    let sock = Path::new(&opts.ctl_sock).exists();
    let conn = daemon_connected();
    println!("app API   http://127.0.0.1:{}/receive-path : {}", opts.port, if api { "up" } else { "down" });
    println!("daemon    {} : {}", opts.ctl_sock, if sock { "up" } else { "down" });
    println!("phone     connected : {conn}");
    if api || sock { 0 } else { 1 }
}

fn cmd_send(opts: &Opts) -> i32 {
    if opts.paths.is_empty() {
        usage();
    }
    let files = expand_paths(&opts.paths);
    if files.is_empty() {
        notify(opts.quiet, "O+ Connect", "Không có tệp để gửi");
        eprintln!("Nothing to send: no regular files in the given paths");
        return 1;
    }

    if opts.direct {
        return if send_via_direct(opts, &files) { 0 } else { 1 };
    }

    // Prefer the official Electron app API (exact FinderSync replacement).
    if api_alive(opts.port) {
        let log_offset = fs::metadata(DEFAULT_LOG).map(|m| m.len()).unwrap_or(0);
        let mut sent = 0usize;
        let mut failed = false;
        for f in &files {
            match api_post_path(opts.port, f) {
                Ok(200) => sent += 1,
                Ok(code) => {
                    eprintln!("error: app rejected {} (HTTP {code})", f.display());
                    failed = true;
                }
                Err(e) => {
                    eprintln!("error: POST /receive-path for {}: {e}", f.display());
                    failed = true;
                }
            }
        }
        if sent == 0 {
            notify(opts.quiet, "O+ Connect", "Gửi tới điện thoại thất bại");
            return 1;
        }
        let label = if files.len() == 1 {
            basename(&files[0])
        } else {
            format!("{sent} tệp")
        };
        notify(opts.quiet, "O+ Connect", &format!("Đang gửi {label} tới điện thoại..."));
        if opts.wait {
            wait_for_log(opts, &files, log_offset);
        }
        return if failed { 1 } else { 0 };
    }

    // App not running: fall back to direct daemon control socket.
    eprintln!("note: app API on 127.0.0.1:{} is not reachable, using daemon socket", opts.port);
    if send_via_direct(opts, &files) { 0 } else { 1 }
}

fn healthy_200(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn handle_http_client(mut stream: TcpStream, opts: &Opts) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let Ok(n) = stream.read(&mut tmp) else { return };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return;
        }
    };
    let req_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let first = req_str.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");

    let content_len: usize = req_str
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);

    let mut body: Vec<u8> = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let Ok(n) = stream.read(&mut tmp) else { return };
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    let resp = if method == "GET" && path == "/" {
        println!("GET /");
        healthy_200("Hello World!")
    } else if method == "POST" && path == "/receive-path" {
        let parsed: Result<Value, _> = serde_json::from_slice(&body);
        match parsed.ok().and_then(|v| v.get("path").and_then(|p| p.as_str()).map(|s| s.to_string())) {
            Some(p) => {
                let pb = abs_path(&p);
                let info = describe_path(&pb);
                println!("Received path: {p} {info}");
                // Forward to the daemon exactly like the renderer would (one `put` per file).
                let files = expand_paths(&[p.clone()]);
                if !files.is_empty() {
                    if let Err(e) = daemon_put(&opts.ctl_sock, &files) {
                        eprintln!("daemon put failed for {p}: {e}");
                    }
                }
                healthy_200("Path received")
            }
            None => {
                let r = "Invalid JSON";
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    r.len(),
                    r
                )
            }
        }
    } else {
        let r = "Not Found";
        format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            r.len(),
            r
        )
    };
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn cmd_serve(opts: &Opts) -> i32 {
    let addr = format!("127.0.0.1:{}", opts.port);
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("failed to bind {addr}: {e}");
            return 1;
        }
    };
    println!("O+ Connect right-click API server listening on http://{addr} (pure Rust)");
    println!("  GET  /             -> Hello World!");
    println!("  POST /receive-path {{\"path\":\"...\"}} -> forwards `put` to {}", opts.ctl_sock);
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let o = opts.clone();
                std::thread::spawn(move || handle_http_client(s, &o));
            }
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
    0
}

fn main() {
    let opts = parse_args();
    let code = if opts.serve {
        cmd_serve(&opts)
    } else if opts.status {
        cmd_status(&opts)
    } else {
        cmd_send(&opts)
    };
    std::process::exit(code);
}
