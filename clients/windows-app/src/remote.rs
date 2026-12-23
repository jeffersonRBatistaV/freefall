//! The panel on a phone or another computer of the same network: a small web
//! server with the same page (ui/), off until the user turns it on.
//!
//! What it takes to act: the key in the link the QR code carries. It sits
//! after the `#`, which a browser never sends, and every request is signed
//! with it (HMAC-SHA256 over a server's session, a counter, the command and
//! its arguments), so listening to the network gives no way in and a request
//! cannot be played again. The traffic itself is plain HTTP: whoever can read
//! this network can read what is asked and answered. Keys, settings and
//! quitting are not reachable from here (`ALLOWED`), and only addresses of a
//! local network are answered.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::owner;
use serde_json::{Value, json};

pub const PORT: u16 = 8770;
/// The key's name in Credential Manager.
pub const KEY: &str = "REMOTE_LINK";
/// What a paired device may ask for. No keys, no settings, no microphone.
pub const ALLOWED: [&str; 13] = [
    "snapshot", "list_apps", "set_mode", "send_text", "stop", "confirm", "consent", "set_chat", "forget_chat",
    "files_undo", "learned_undo", "mirror", "events",
];
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 256 * 1024;
const MAX_CONNECTIONS: usize = 32;
const KEPT_EVENTS: usize = 600;
const POLL: Duration = Duration::from_secs(25);

struct Device {
    sid: String,
    seen: BTreeSet<u64>,
    known: bool,
}

#[derive(Default)]
struct Inner {
    key: String,
    /// This start of the app: a page from an earlier one starts over.
    run: String,
    devices: Vec<Device>,
    seq: u64,
    events: VecDeque<(u64, Value)>,
    // The panel's chats, as it shows them, for a page that opens now.
    chats: Value,
    feeds: BTreeMap<String, String>,
    brain: Value,
    busy: bool,
    /// Asked, and not yet a task: another page must not change chat under it.
    asked: bool,
    asking: Vec<(Instant, Value)>,
}

#[derive(Default)]
pub struct Hub {
    inner: Mutex<Inner>,
    wake: Condvar,
    server: Mutex<Option<Arc<AtomicBool>>>,
}

impl Hub {
    pub fn running(&self) -> bool {
        self.server.lock().unwrap().is_some()
    }

    /// Something every open page shows.
    pub fn publish(&self, name: &str, payload: Value) {
        let mut i = self.inner.lock().unwrap();
        match (name, payload["kind"].as_str().unwrap_or_default()) {
            ("brain", _) => i.brain = payload.clone(),
            ("agent", "confirm" | "consent_needed") => i.asking.push((Instant::now(), payload.clone())),
            ("agent", "task") => {
                i.asked = false;
                i.busy = payload["state"] == "active";
                if !i.busy {
                    i.asking.clear();
                }
            }
            ("agent", "ended" | "stopped") => {
                i.busy = false;
                i.asked = false;
                i.asking.clear();
            }
            ("peer", "asked") => i.asked = true,
            ("agent", "error") => i.asked = false,
            ("peer", "answered") => i.asking.retain(|(_, a)| a.get("id") != payload.get("id") && a["kind"] != payload["id"]),
            _ => {}
        }
        i.seq += 1;
        let n = i.seq;
        i.events.push_back((n, json!({ "name": name, "payload": payload })));
        if i.events.len() > KEPT_EVENTS {
            i.events.pop_front();
        }
        self.wake.notify_all();
    }

    pub fn busy(&self) -> bool {
        let i = self.inner.lock().unwrap();
        i.busy || i.asked
    }

    pub fn keep_chats(&self, chats: Value) {
        self.inner.lock().unwrap().chats = chats;
    }

    pub fn keep_feed(&self, id: String, html: String) {
        let mut i = self.inner.lock().unwrap();
        if html.len() <= MAX_BODY && (i.feeds.len() < 40 || i.feeds.contains_key(&id)) {
            i.feeds.insert(id, html);
        }
    }

    pub fn drop_feed(&self, id: &str) {
        self.inner.lock().unwrap().feeds.remove(id);
    }

    fn mirror(&self) -> Value {
        let i = self.inner.lock().unwrap();
        let asking: Vec<Value> = i
            .asking
            .iter()
            .filter_map(|(at, a)| {
                let mut a = a.clone();
                if let Some(s) = a["countdown_s"].as_f64().filter(|s| *s > 0.0) {
                    let left = s - at.elapsed().as_secs_f64();
                    if left < 1.0 {
                        return None;
                    }
                    a["countdown_s"] = json!(left);
                }
                Some(a)
            })
            .collect();
        json!({ "seq": i.seq, "chats": i.chats, "feeds": i.feeds, "brain": i.brain, "busy": i.busy || i.asked, "asking": asking })
    }

    /// The events after `after`, waiting for one. `reset`: some are gone.
    fn events(&self, after: u64, wait: Duration, stop: &AtomicBool) -> Value {
        let mut i = self.inner.lock().unwrap();
        let until = Instant::now() + wait;
        while i.seq <= after && !stop.load(Ordering::SeqCst) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            i = self.wake.wait_timeout(i, left).unwrap().0;
        }
        if after > i.seq || i.events.front().is_some_and(|(n, _)| *n > after + 1) {
            return json!({ "reset": true });
        }
        let new: Vec<&Value> = i.events.iter().filter(|(n, _)| *n > after).map(|(_, e)| e).collect();
        json!({ "seq": i.seq, "events": new })
    }

    fn hello(&self) -> Result<Value, String> {
        let sid = owner::random_hex()?;
        let mut i = self.inner.lock().unwrap();
        if i.devices.len() >= 64 {
            // One that never signed anything goes first.
            let gone = i.devices.iter().position(|d| !d.known).unwrap_or(0);
            i.devices.remove(gone);
        }
        i.devices.push(Device { sid: sid.clone(), seen: BTreeSet::new(), known: false });
        Ok(json!({ "sid": sid, "run": i.run }))
    }

    /// `Err("sid")`: say hello again. `Err("key")`: the link is not valid.
    fn check(&self, sid: &str, n: &str, mac: &str, cmd: &str, body: &str) -> Result<(), &'static str> {
        let count: u64 = n.parse().map_err(|_| "key")?;
        let mut i = self.inner.lock().unwrap();
        if i.key.is_empty() {
            return Err("key");
        }
        let right = owner::hmac_hex(&i.key, &format!("{sid}\n{count}\n{cmd}\n{body}"));
        let d = i.devices.iter_mut().find(|d| d.sid == sid).ok_or("sid")?;
        if !owner::matches(&right, mac) {
            return Err("key");
        }
        d.known = true;
        // Requests may cross on the way, but each number counts once.
        let old = d.seen.len() >= 256 && d.seen.first().is_some_and(|f| count < *f);
        if old || !d.seen.insert(count) {
            return Err("sid");
        }
        if d.seen.len() > 256 {
            d.seen.pop_first();
        }
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(s) = self.server.lock().unwrap().take() {
            s.store(true, Ordering::SeqCst);
        }
        let mut i = self.inner.lock().unwrap();
        i.key.clear();
        i.devices.clear();
        drop(i);
        self.wake.notify_all();
    }
}

/// Runs one allowed command: (device, command, arguments).
pub type Run = Arc<dyn Fn(&str, &str, Value) -> Result<Value, String> + Send + Sync>;

/// Serve on `at` until `Hub::stop`. The port that was taken.
pub fn start(hub: Arc<Hub>, at: SocketAddr, key: String, run: Run) -> Result<u16, String> {
    hub.stop();
    let listener = TcpListener::bind(at)
        .map_err(|e| format!("cannot open port {} for the phone (another program may hold it): {e}", at.port()))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut i = hub.inner.lock().unwrap();
        i.key = key;
        i.run = owner::random_hex()?;
    }
    *hub.server.lock().unwrap() = Some(stop.clone());
    std::thread::spawn(move || {
        let open = Arc::new(AtomicUsize::new(0));
        while !stop.load(Ordering::SeqCst) {
            let Ok((stream, peer)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(60));
                continue;
            };
            if !local(peer.ip()) || open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                continue;
            }
            open.fetch_add(1, Ordering::SeqCst);
            let (hub, run, stop, open) = (hub.clone(), run.clone(), stop.clone(), open.clone());
            std::thread::spawn(move || {
                let _ = serve(stream, &hub, &run, &stop);
                open.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    Ok(port)
}

/// An address of a home or office network, or this computer.
fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_link_local() || v.is_loopback(),
        IpAddr::V6(v) => v.to_ipv4_mapped().is_some_and(|v| local(IpAddr::V4(v))),
    }
}

/// This computer's address on the local network. Nothing is sent: a UDP
/// socket only picks the way out.
pub fn address() -> Option<IpAddr> {
    let s = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    s.connect(("10.255.255.255", 1)).or_else(|_| s.connect(("192.0.2.1", 1))).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (local(ip) && !ip.is_loopback()).then_some(ip)
}

/// A QR code as one SVG path, and how many squares it is wide.
pub fn qr(text: &str) -> Option<(String, i32)> {
    let q = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let n = q.size();
    let dots = (0..n).flat_map(|y| (0..n).map(move |x| (x, y))).filter(|(x, y)| q.get_module(*x, *y));
    Some((dots.map(|(x, y)| format!("M{x} {y}h1v1h-1z")).collect(), n))
}

fn serve(mut s: TcpStream, hub: &Hub, run: &Run, stop: &AtomicBool) -> std::io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mine = s.local_addr()?;
    let Some((head, body)) = read(&mut s)? else { return reply(&mut s, 400, "text/plain", b"bad request") };
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
    let header = |name: &str| {
        head.split("\r\n").skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    };
    // By address only: a web page whose name is pointed at this computer
    // (DNS rebinding) names itself here.
    if header("host") != Some(mine.to_string().as_str()) {
        return reply(&mut s, 403, "text/plain", b"open Freefall by its address");
    }
    if method == "GET" {
        return match page(path.split(['?', '#']).next().unwrap_or("/")) {
            Some((kind, bytes)) => reply(&mut s, 200, kind, &bytes),
            None => reply(&mut s, 404, "text/plain", b"not found"),
        };
    }
    let Some(cmd) = path.strip_prefix("/api/").filter(|_| method == "POST") else {
        return reply(&mut s, 404, "text/plain", b"not found");
    };
    let answer = |s: &mut TcpStream, code, v: Value| reply(s, code, "application/json", v.to_string().as_bytes());
    if cmd == "hello" {
        return match hub.hello() {
            Ok(v) => answer(&mut s, 200, v),
            Err(e) => answer(&mut s, 500, json!({ "error": e })),
        };
    }
    let sid = header("x-sid").unwrap_or_default().to_string();
    let signed = hub.check(&sid, header("x-n").unwrap_or_default(), header("x-mac").unwrap_or_default(), cmd, &body);
    if let Err(why) = signed {
        return answer(&mut s, 401, json!({ "error": why }));
    }
    if !ALLOWED.contains(&cmd) {
        return answer(&mut s, 403, json!({ "error": "only on the computer itself" }));
    }
    let args: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let done = match cmd {
        "mirror" => Ok(hub.mirror()),
        "events" => Ok(hub.events(args["after"].as_u64().unwrap_or(0), POLL, stop)),
        _ => run(&sid, cmd, args),
    };
    match done {
        Ok(v) => answer(&mut s, 200, json!({ "ok": v })),
        Err(e) => answer(&mut s, 400, json!({ "error": e })),
    }
}

/// The head as text and the body, or None for what is no request of ours.
fn read(s: &mut TcpStream) -> std::io::Result<Option<(String, String)>> {
    let until = Instant::now() + Duration::from_secs(20);
    let mut got = Vec::new();
    let mut part = [0u8; 8192];
    let mut end = None;
    loop {
        if end.is_none() {
            end = got.windows(4).position(|w| w == b"\r\n\r\n");
        }
        if let Some(e) = end {
            let Ok(head) = std::str::from_utf8(&got[..e]) else { return Ok(None) };
            let size = head
                .split("\r\n")
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(Some(0), |(_, v)| v.trim().parse::<usize>().ok());
            let Some(size) = size.filter(|n| *n <= MAX_BODY) else { return Ok(None) };
            if got.len() >= e + 4 + size {
                let body = String::from_utf8(got[e + 4..e + 4 + size].to_vec());
                return Ok(body.ok().map(|b| (head.to_string(), b)));
            }
        } else if got.len() > MAX_HEAD {
            return Ok(None);
        }
        let n = s.read(&mut part)?;
        if n == 0 || Instant::now() > until {
            return Ok(None);
        }
        got.extend_from_slice(&part[..n]);
    }
}

fn reply(s: &mut TcpStream, code: u16, kind: &str, body: &[u8]) -> std::io::Result<()> {
    let say = match code {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let head = format!(
        "HTTP/1.1 {code} {say}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: \
         no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
         frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)
}

/// The panel's own files. The page loads remote.js, which stands in for
/// Tauri and then loads app.js.
fn page(path: &str) -> Option<(&'static str, Vec<u8>)> {
    const JS: &str = "text/javascript; charset=utf-8";
    Some(match path {
        "/" | "/index.html" => {
            let html = include_str!("../ui/index.html")
                .replace("<script src=\"app.js\"></script>", "<script src=\"remote.js\"></script>")
                .replace("initial-scale=1\">", "initial-scale=1, viewport-fit=cover, interactive-widget=resizes-content\">\n  <link rel=\"icon\" href=\"icon.png\">\n  <link rel=\"apple-touch-icon\" href=\"icon.png\">")
                .replace("<html lang", "<html class=\"remote\" lang");
            ("text/html; charset=utf-8", html.into_bytes())
        }
        "/app.js" => (JS, include_bytes!("../ui/app.js").to_vec()),
        "/i18n.js" => (JS, include_bytes!("../ui/i18n.js").to_vec()),
        "/remote.js" => (JS, include_bytes!("../ui/remote.js").to_vec()),
        "/style.css" => ("text/css; charset=utf-8", include_bytes!("../ui/style.css").to_vec()),
        "/icon.png" => ("image/png", include_bytes!("../icons/icon.png").to_vec()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "0123456789abcdef0123456789abcdef";

    fn up() -> (Arc<Hub>, SocketAddr) {
        let hub = Arc::new(Hub::default());
        let run: Run = Arc::new(|_, cmd, args| Ok(json!([cmd, args])));
        let port = start(hub.clone(), ([127, 0, 0, 1], 0).into(), LINK.into(), run).unwrap();
        (hub, ([127, 0, 0, 1], port).into())
    }

    fn ask(at: SocketAddr, text: &str) -> (u16, String) {
        let mut s = TcpStream::connect(at).unwrap();
        s.write_all(text.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
    }

    fn post(at: SocketAddr, cmd: &str, sid: &str, n: u64, key: &str, body: &str) -> (u16, Value) {
        let mac = owner::hmac_hex(key, &format!("{sid}\n{n}\n{cmd}\n{body}"));
        let (code, text) = ask(
            at,
            &format!(
                "POST /api/{cmd} HTTP/1.1\r\nHost: {at}\r\nX-Sid: {sid}\r\nX-N: {n}\r\nX-Mac: {mac}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        (code, serde_json::from_str(&text).unwrap())
    }

    fn hello(at: SocketAddr) -> String {
        let (_, v) = post(at, "hello", "", 0, "", "");
        v["sid"].as_str().unwrap().to_string()
    }

    #[test]
    fn only_a_signed_request_acts_and_only_once() {
        let (hub, at) = up();
        let sid = hello(at);
        let body = r#"{"text":"hola"}"#;
        assert_eq!(post(at, "send_text", &sid, 1, LINK, body), (200, json!({ "ok": ["send_text", { "text": "hola" }] })));
        assert_eq!(post(at, "send_text", &sid, 1, LINK, body), (401, json!({ "error": "sid" })), "played again");
        assert_eq!(post(at, "send_text", &sid, 2, "another key", body), (401, json!({ "error": "key" })));
        assert_eq!(post(at, "send_text", "nobody", 3, LINK, body), (401, json!({ "error": "sid" })));
        for (n, private) in (10..).zip(["save_settings", "quit", "list_models", "remote_info", "talk"]) {
            assert_eq!(post(at, private, &sid, n, LINK, "{}").0, 403, "{private}");
        }
        hub.stop();
        assert!(!hub.running());
        assert_eq!(hub.check(&sid, "99", "", "stop", ""), Err("key"), "turned off: nothing is signed right");
    }

    #[test]
    fn the_page_is_the_panels_and_only_by_address() {
        let (_hub, at) = up();
        let get = |path: &str, host: &str| ask(at, &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n"));
        let (code, html) = get("/", &at.to_string());
        assert!(code == 200 && html.contains("remote.js") && !html.contains("src=\"app.js\"") && html.contains("class=\"remote\""));
        for file in ["/app.js", "/i18n.js", "/style.css", "/remote.js"] {
            assert_eq!(get(file, &at.to_string()).0, 200, "{file}");
        }
        assert_eq!(get("/", "evil.example").0, 403);
        assert_eq!(get("/../settings.json", &at.to_string()).0, 404);
        assert_eq!(ask(at, &format!("POST /api/hello HTTP/1.1\r\nHost: {at}\r\nContent-Length: 99999999\r\n\r\n")).0, 400);
    }

    #[test]
    fn a_page_that_opens_late_sees_what_waits_for_an_answer() {
        let hub = Hub::default();
        hub.publish("agent", json!({ "kind": "task", "state": "active", "title": "x" }));
        hub.publish("agent", json!({ "kind": "confirm", "id": "k1", "summary": "Send", "countdown_s": 60.0 }));
        let m = hub.mirror();
        assert!(m["busy"] == true && m["asking"][0]["id"] == "k1" && m["asking"][0]["countdown_s"].as_f64().unwrap() <= 60.0);
        hub.publish("peer", json!({ "kind": "answered", "id": "k1" }));
        assert_eq!(hub.mirror()["asking"], json!([]));
        let stop = AtomicBool::new(false);
        let e = hub.events(1, Duration::ZERO, &stop);
        assert_eq!((e["seq"].as_u64(), e["events"].as_array().unwrap().len()), (Some(3), 2));
        assert_eq!(hub.events(99, Duration::ZERO, &stop), json!({ "reset": true }));
    }

    #[test]
    fn only_local_addresses_are_answered() {
        for (ip, ok) in [("192.168.1.20", true), ("10.0.0.4", true), ("127.0.0.1", true), ("8.8.8.8", false), ("::ffff:172.16.0.9", true), ("2001:db8::1", false)] {
            assert_eq!(local(ip.parse().unwrap()), ok, "{ip}");
        }
        let (path, n) = qr("http://192.168.1.20:8770/#k=0123456789abcdef0123456789abcdef").unwrap();
        assert!(n >= 25 && path.starts_with("M0 0h1"));
    }
}
