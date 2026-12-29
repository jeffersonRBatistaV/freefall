//! The way to the browser extension. The browser starts this same program as
//! its "native messaging host" ([`relay`]); that copy only carries messages
//! between the browser and the running Freefall, over a pipe that only this
//! user can open and whose two ends check that the other is this very program.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyW, RegSetKeyValueW};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use super::probe;

const HOST: &str = "com.freefall.browser";
/// The extension's id, from the key in its manifest.
pub const EXTENSION: &str = "jdgljimoaehkjgjcocbibhgjcpbbjdjm";
/// More than this is not a page: the browser's own limit is 64 MB.
const MAX_MESSAGE: usize = 8 << 20;
/// The relay answers for a browser that does not.
const BROWSER_WITHIN: Duration = Duration::from_secs(3);

/// One pipe name per copy of the program: a test build beside the installed
/// one does not take its browser.
fn pipe_name() -> Option<HSTRING> {
    use std::hash::{Hash, Hasher};
    let exe = std::env::current_exe().ok()?.to_string_lossy().to_lowercase();
    let mut h = std::hash::DefaultHasher::new();
    (exe, user()?).hash(&mut h);
    Some(HSTRING::from(format!(r"\\.\pipe\freefall-browser-{:016x}", h.finish())))
}

/// This user's SID, as text.
fn user() -> Option<String> {
    // SAFETY: plain queries on this process's own token, into buffers of the
    // length told; what the system allocated is given back.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let token = windows::core::Owned::new(token);
        let mut buf = [0u64; 32];
        let mut n = 0;
        GetTokenInformation(*token, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n).ok()?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text).ok()?;
        let s = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        s
    }
}

fn is_this_program(pid: u32) -> bool {
    let own = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase());
    probe::image_path(pid).is_some_and(|p| own.is_ok_and(|o| o.trim_start_matches(r"\\?\") == p.to_lowercase().trim_start_matches(r"\\?\")))
}

/// The browsers' framing: the length in four bytes, then JSON.
fn read_message(from: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut n = [0u8; 4];
    from.read_exact(&mut n)?;
    let n = u32::from_ne_bytes(n) as usize;
    if n > MAX_MESSAGE {
        return Err(std::io::Error::other("message too long"));
    }
    let mut body = vec![0; n];
    from.read_exact(&mut body)?;
    Ok(body)
}

fn write_message(to: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    let mut all = (body.len() as u32).to_ne_bytes().to_vec();
    all.extend_from_slice(body);
    to.write_all(&all)?;
    to.flush()
}

// ------------------------------------------------------------- in the browser

/// Whether the browser started this program for the extension.
pub fn is_relay(mut args: impl Iterator<Item = String>) -> bool {
    args.nth(1).is_some_and(|a| a.trim_end_matches('/') == format!("chrome-extension://{EXTENSION}"))
}

/// Carries messages until the browser lets go. Waits for Freefall when it is
/// not running: starting this again and again would cost more.
pub fn relay() {
    let (heard, answers) = channel();
    std::thread::spawn(move || {
        let mut from = std::io::stdin().lock();
        while let Ok(m) = read_message(&mut from) {
            if heard.send(m).is_err() {
                break;
            }
        }
        std::process::exit(0); // the browser closed, or the extension was removed
    });
    let Some(name) = pipe_name() else { return };
    loop {
        if let Some(pipe) = open(&name) {
            let _ = carry(pipe, &answers);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn open(name: &HSTRING) -> Option<File> {
    // SAFETY: a plain open; the handle goes to the File, which closes it. The
    // other end may learn who this is, not act as this user.
    unsafe {
        let flags = FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
        let h = CreateFileW(name, GENERIC_READ.0 | GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, flags, None).ok()?;
        let file = File::from_raw_handle(h.0);
        let mut pid = 0;
        GetNamedPipeServerProcessId(h, &mut pid).ok()?;
        is_this_program(pid).then_some(file)
    }
}

fn carry(mut pipe: File, answers: &Receiver<Vec<u8>>) -> std::io::Result<()> {
    loop {
        let ask = read_message(&mut pipe)?;
        while answers.try_recv().is_ok() {} // too late for the one before
        let id = serde_json::from_slice::<Value>(&ask).ok().and_then(|v| v["id"].as_u64());
        write_message(&mut std::io::stdout().lock(), &ask)?;
        let until = Instant::now() + BROWSER_WITHIN;
        let answer = loop {
            match answers.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(a) if serde_json::from_slice::<Value>(&a).is_ok_and(|v| v["id"].as_u64() == id) => break a,
                Ok(_) => {}
                Err(_) => break json!({ "id": id, "error": "timeout" }).to_string().into_bytes(),
            }
        };
        write_message(&mut pipe, &answer)?;
    }
}

// ------------------------------------------------------------- in Freefall

struct Ask {
    message: Value,
    answer: Sender<Value>,
}

/// One connected browser (one profile of it).
#[derive(Clone)]
pub struct Browser {
    asks: Sender<Ask>,
    gone: Arc<AtomicBool>,
}

static BROWSERS: Mutex<Vec<Browser>> = Mutex::new(Vec::new());
static LISTENING: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(false);

/// The browsers connected now. None while the user has it off.
pub fn connected() -> Vec<Browser> {
    if !ON.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let mut all = BROWSERS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|b| !b.gone.load(Ordering::Relaxed));
    all.clone()
}

impl Browser {
    pub fn ask(&self, mut message: Value, within: Duration) -> Result<Value, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        message["id"] = json!(NEXT.fetch_add(1, Ordering::Relaxed));
        let (answer, got) = channel();
        self.asks.send(Ask { message, answer }).map_err(|_| "browser: gone")?;
        let v = got.recv_timeout(within).map_err(|_| "browser: no answer")?;
        match v["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => Ok(v),
        }
    }
}

/// Take browsers in, from now until the program ends; `on` false: none is asked.
pub fn listen(on: bool) {
    ON.store(on, Ordering::Relaxed);
    if on && !LISTENING.swap(true, Ordering::Relaxed) {
        std::thread::spawn(|| {
            if let Err(e) = accept() {
                eprintln!("browser: {e}");
                LISTENING.store(false, Ordering::Relaxed);
            }
        });
    }
}

fn accept() -> Result<(), String> {
    let name = pipe_name().ok_or("no user")?;
    // Protected: this user and no one else, whatever the defaults say.
    let sddl = HSTRING::from(format!("D:P(A;;GA;;;{})", user().ok_or("no user")?));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the descriptor is kept for the life of the program, as the pipe is.
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None) }.map_err(|e| e.to_string())?;
    let security = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    let mut first = FILE_FLAG_FIRST_PIPE_INSTANCE; // someone else's pipe of this name is not joined
    loop {
        // SAFETY: plain calls; the handle goes to the File, which closes it.
        let pipe = unsafe {
            let h = CreateNamedPipeW(&name, PIPE_ACCESS_DUPLEX | first, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 1 << 16, 1 << 16, 0, Some(&security));
            if h.is_invalid() {
                return Err(windows::core::Error::from_thread().to_string());
            }
            first = FILE_FLAGS_AND_ATTRIBUTES(0);
            let file = File::from_raw_handle(h.0);
            if let Err(e) = ConnectNamedPipe(h, None)
                && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                continue;
            }
            let mut pid = 0;
            if GetNamedPipeClientProcessId(h, &mut pid).is_err() || !is_this_program(pid) {
                continue;
            }
            file
        };
        let (asks, todo) = channel();
        let gone = Arc::new(AtomicBool::new(false));
        BROWSERS.lock().unwrap_or_else(|e| e.into_inner()).push(Browser { asks, gone: gone.clone() });
        std::thread::spawn(move || {
            let _ = serve(pipe, &todo);
            gone.store(true, Ordering::Relaxed);
        });
    }
}

fn serve(mut pipe: File, todo: &Receiver<Ask>) -> std::io::Result<()> {
    while let Ok(ask) = todo.recv() {
        write_message(&mut pipe, ask.message.to_string().as_bytes())?;
        let answer = read_message(&mut pipe)?;
        let _ = ask.answer.send(serde_json::from_slice(&answer).unwrap_or_else(|_| json!({ "error": "bad answer" })));
    }
    Ok(())
}

// ------------------------------------------------------------- set up

const BROWSER_KEYS: &[&str] = &[
    r"Software\Microsoft\Edge",
    r"Software\Google\Chrome",
    #[cfg(debug_assertions)]
    r"Software\Google\Chrome for Testing",
    #[cfg(debug_assertions)]
    r"Software\Chromium",
];

fn host_key(browser: &str) -> HSTRING {
    HSTRING::from(format!(r"{browser}\NativeMessagingHosts\{HOST}"))
}

/// Tell this user's browsers which program the extension may talk to.
pub fn register() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("no LOCALAPPDATA folder")?).join("Freefall");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join("browser-host.json");
    let manifest = json!({
        "name": HOST,
        "description": "Freefall",
        "path": exe,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION}/")],
    });
    std::fs::write(&file, manifest.to_string()).map_err(|e| e.to_string())?;
    let path = HSTRING::from(file.as_os_str());
    for b in keys() {
        // SAFETY: a string with its ending zero, of the length told.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &host_key(b), PCWSTR::null(), REG_SZ.0, Some(path.as_ptr().cast()), (path.len() as u32 + 1) * 2) }
            .ok()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn unregister() {
    for b in keys() {
        // SAFETY: deletes only this program's own key.
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &host_key(b)) };
    }
}

/// A test copy (FREEFALL_TEST_INBOX) leaves the user's own browsers alone.
fn keys() -> impl Iterator<Item = &'static str> {
    let test = cfg!(debug_assertions) && std::env::var_os("FREEFALL_TEST_INBOX").is_some();
    BROWSER_KEYS.iter().enumerate().filter(move |(i, _)| !test || *i >= 2).map(|(_, b)| *b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_go_whole_and_a_huge_one_is_refused() {
        let mut buf = Vec::new();
        write_message(&mut buf, "{\"a\":\"ñ\"}".as_bytes()).unwrap();
        assert_eq!(read_message(&mut buf.as_slice()).unwrap(), "{\"a\":\"ñ\"}".as_bytes());
        assert!(read_message(&mut u32::MAX.to_ne_bytes().as_slice()).is_err());
    }

    #[test]
    fn only_our_extension_makes_it_a_relay() {
        let args = |a: &str| vec!["freefall-app.exe".to_string(), a.to_string()].into_iter();
        assert!(is_relay(args(&format!("chrome-extension://{EXTENSION}/"))));
        assert!(!is_relay(args("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/")));
        assert!(!is_relay(args("--minimized")));
    }

    #[test]
    fn the_manifest_key_gives_the_id() {
        let manifest: Value = serde_json::from_str(include_str!("../../../browser-extension/manifest.json")).unwrap();
        assert!(manifest["key"].as_str().is_some_and(|k| k.len() > 300));
        assert_eq!(EXTENSION.len(), 32);
        assert!(user().unwrap().starts_with("S-1-"));
    }
}
