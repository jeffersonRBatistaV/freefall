//! Freefall for Windows: the window.
//!
//! A tray app with a panel: type a request or hold the push-to-talk
//! shortcut (Ctrl+Space by default) and speak, pick a mode (Dry-run,
//! Background, Drive, Guide), follow what the agent plans and does, answer
//! its confirmations, Stop. A transparent overlay shows the companion where
//! the agent is about to act. Onboarding picks the model and its key (kept
//! in Credential Manager) and says what is sent and to whom.
//!
//! The app starts the bundled brain with the picked model and stops it when
//! it quits. Sessions use the Windows client's real backends through
//! `freefall_windows::app`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clone;
mod learned;
mod moves;
mod creds;
mod memory;
mod remote;
mod settings;
mod tasks;
mod usage;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::mpsc::Sender;

use freefall_client_core::agent::{Command, Event};
use freefall_client_core::drawing::Drawing;
use freefall_client_core::owner::{self, Place};
use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};
use freefall_windows::app::{self as winapp, ModelSetup, SessionSpec};
use freefall_windows::brain::{self, StartedBrain};
use serde::Serialize;
use settings::Settings;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

/// The brain this app started.
struct RunningBrain {
    /// Dropping it stops the brain.
    _process: StartedBrain,
    url: String,
    token: String,
}

#[derive(Default)]
struct Shared {
    settings: Mutex<Settings>,
    brain: Mutex<Option<RunningBrain>>,
    /// The open session, with the mode and app it was opened for.
    session: Mutex<Option<(Sender<Command>, Mode, Option<String>)>>,
    #[cfg(windows)]
    mic: Mutex<Option<freefall_windows::win::mic::Mic>>,
    /// Open while hands-free talking is on.
    #[cfg(windows)]
    hands: Mutex<Option<freefall_windows::win::mic::Mic>>,
    /// Live mode's microphone; open only while the model listens.
    #[cfg(windows)]
    live: Mutex<Option<freefall_windows::win::mic::Mic>>,
    /// The user turned Live on, and it has not ended.
    live_on: std::sync::atomic::AtomicBool,
    /// When Live last heard or did something: left alone, it turns itself off.
    live_used: Mutex<Option<std::time::Instant>>,
    /// Freefall is reading a reply aloud: it must not hear itself.
    deaf: std::sync::atomic::AtomicBool,
    /// Counts the sessions opened.
    serial: std::sync::atomic::AtomicU64,
    /// A session is being opened or replaced (one at a time).
    opening: Mutex<()>,
    /// Earlier requests (memory.rs), newest last.
    memory: Mutex<Vec<memory::Entry>>,
    /// The chat the panel shows (the panel picks it at start).
    chat: Mutex<String>,
    /// The request running now.
    current: Mutex<Option<memory::Current>>,
    /// What the request under way has taken so far.
    taking: Mutex<Option<tasks::Running>>,
    /// Sends counting down, by confirmation id.
    /// The app the user had in front when this session began, if the task
    /// picks its own.
    began_in: Mutex<Option<String>>,
    /// The app is closing or restarting its brain.
    leaving: std::sync::atomic::AtomicBool,
    /// The companion already stands somewhere for this task.
    placed: std::sync::atomic::AtomicBool,
    counting: Mutex<std::collections::HashSet<String>>,
    /// The same panel on a phone or another computer (remote.rs).
    remote: Arc<remote::Hub>,
    /// The panel minimized itself for a task, and the bar shows (step_aside).
    stepped_aside: std::sync::atomic::AtomicBool,
}

type State<'a> = tauri::State<'a, Shared>;

/// What the window shows about the brain.
#[derive(Clone, Serialize)]
struct BrainStatus {
    state: &'static str,
    message: String,
}

fn status(app: &AppHandle, state: &'static str, message: impl Into<String>) {
    let now = BrainStatus { state, message: message.into() };
    app.state::<Shared>().remote.publish("brain", serde_json::to_value(&now).unwrap_or_default());
    let _ = app.emit("brain", now);
}

/// The brain's Python: the install's bundled one (`<install>\brain\python`,
/// next to `bin\`), else FREEFALL_PYTHON (a source checkout).
fn python() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(p) = brain::bundled_python(&exe) {
        return Ok(p);
    }
    // The app may sit next to freefall-windows.exe in bin\, or one level up.
    if let Some(p) = exe.parent().map(|d| d.join("bin").join("x.exe")).and_then(|p| brain::bundled_python(&p)) {
        return Ok(p);
    }
    std::env::var_os("FREEFALL_PYTHON")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            "the bundled brain is missing: reinstall Freefall (or set FREEFALL_PYTHON to a Python with the brain \
             installed)"
                .to_string()
        })
}

/// %LOCALAPPDATA%\Freefall\brain.log: what the brain printed, for when a task
/// goes nowhere. Started fresh with each brain. No keys are in it: the brain
/// reads them from its environment and never prints them.
fn brain_log() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Freefall");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("brain.log");
    let _ = std::fs::write(&path, "");
    Some(path)
}

fn model_setup(s: &Settings) -> ModelSetup {
    let keys = settings::needed_keys(s)
        .into_iter()
        .filter_map(|name| creds::load(name).map(|v| (name.to_string(), v)))
        .collect();
    ModelSetup {
        provider: s.provider.clone(),
        decider: s.decider.clone(),
        thinker: s.thinker.clone(),
        stt: s.stt.clone(),
        stt_language: s.stt_language.clone(),
        live_words: s.live_words,
        learn_dir: if s.learn { learned::folder() } else { None },
        keys,
    }
}

/// Stop the session and the brain, start the brain with the current
/// settings, then open a session. On a thread: the brain may take a while.
fn restart(app: AppHandle) {
    std::thread::spawn(move || {
        let shared = app.state::<Shared>();
        shared.leaving.store(true, std::sync::atomic::Ordering::SeqCst);
        close_session(&shared);
        shared.brain.lock().unwrap().take();
        status(&app, "starting", "Starting the brain…");
        let setup = model_setup(&shared.settings.lock().unwrap());
        let started = (|| -> Result<RunningBrain, String> {
            let python = python()?;
            let mut asked = freefall_client_core::transport::loopback_addr(DEFAULT_BRAIN_URL)?;
            // FREEFALL_PORT, as the brain and `freefall mcp` read it.
            if let Some(port) = std::env::var("FREEFALL_PORT").ok().and_then(|p| p.parse().ok()) {
                asked.set_port(port);
            }
            let addr = match owner::place(asked, &|a| owner::listener(a, std::time::Duration::from_secs(1)))? {
                Place::Start { addr, .. } => addr,
                Place::Use(a) => {
                    return Err(format!(
                        "another Freefall brain is already running at {a}. Close the other Freefall (or the \
                         \"Freefall brain\" window) and try again."
                    ));
                }
            };
            let token = owner::random_hex()?;
            let process = winapp::start_brain(&python, addr, &token, &setup, brain_log().as_deref())?;
            Ok(RunningBrain {
                _process: process,
                url: owner::url(addr),
                token,
            })
        })();
        match started {
            Ok(b) => {
                *shared.brain.lock().unwrap() = Some(b);
                status(&app, "ready", "The brain is running");
                open_session(&app);
            }
            Err(e) => status(&app, "error", e),
        }
    });
}

fn close_session(shared: &Shared) {
    #[cfg(windows)]
    shared.mic.lock().unwrap().take();
    #[cfg(windows)]
    shared.live.lock().unwrap().take();
    if let Some((tx, ..)) = shared.session.lock().unwrap().take() {
        let _ = tx.send(Command::Quit);
    }
}

fn parse_mode(s: &str) -> Mode {
    Mode::parse(s).unwrap_or(Mode::DryRun)
}

/// Open a session for the mode and app in the settings (closing the old one).
fn open_session(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let _one = shared.opening.lock().unwrap();
    close_session(&shared);
    let (url, token) = match shared.brain.lock().unwrap().as_ref() {
        Some(b) => (b.url.clone(), b.token.clone()),
        None => return,
    };
    let s = shared.settings.lock().unwrap().clone();
    let mode = parse_mode(&s.mode);
    let any = mode == Mode::Background && s.any_app;
    *shared.began_in.lock().unwrap() = if any { front_app() } else { None };
    let private = if any {
        Some(ANY.to_string())
    } else {
        (!s.private_app.is_empty() && (s.private_only || mode == Mode::Background))
        .then(|| s.private_app.clone())
    };
    let spec = SessionSpec {
        brain_url: url,
        owner_token: Some(token),
        mode,
        more_apps: s.more_apps.iter().filter(|a| !a.eq_ignore_ascii_case(&s.private_app)).take(7).cloned().collect(),
        private: private.clone(),
        drive_allowed: s.drive_allowed,
        share_for_tools: s.share_for_tools,
        confirmations: s.ask_before_risky,
        memory: memory_text(&shared, &s),
        live: shared.live_on.load(std::sync::atomic::Ordering::SeqCst).then(|| s.live_provider.clone()),
    };
    let handle = app.clone();
    let serial = shared.serial.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let tx = winapp::open_session(
        spec,
        Box::new(move |mut event| {
            // Closed on purpose: a cut connection is no error to show.
            if let Event::Ended { reason } = &mut event
                && handle.state::<Shared>().leaving.load(std::sync::atomic::Ordering::SeqCst)
            {
                *reason = None;
            }
            // The end of a session already replaced must not close the new
            // one, nor its Live.
            let newest = handle.state::<Shared>().serial.load(std::sync::atomic::Ordering::SeqCst) == serial;
            if newest || !matches!(event, Event::Ended { .. } | Event::Live { .. }) {
                forward(&handle, event);
            }
        }),
    );
    shared.leaving.store(false, std::sync::atomic::Ordering::SeqCst);
    *shared.session.lock().unwrap() = Some((tx, mode, private));
}

/// What goes to the brain as memory.set: empty with memory off.
fn memory_text(shared: &Shared, s: &Settings) -> String {
    if !s.remember {
        return String::new();
    }
    let chat = shared.chat.lock().unwrap().clone();
    memory::compose(&shared.memory.lock().unwrap(), &chat, &s.language, memory::now())
}

/// Follow the running request, and keep it once it ends.
fn track(app: &AppHandle, event: &Event) {
    let shared = app.state::<Shared>();
    let ended = {
        let mut cur = shared.current.lock().unwrap();
        match event {
            Event::Task { state, title } if state == "active" => {
                let c = cur.get_or_insert_with(Default::default);
                c.running = true;
                if c.request.is_empty() {
                    c.request = title.clone();
                }
                None
            }
            Event::Say { text } => {
                if let Some(c) = cur.as_mut() {
                    c.said = text.clone();
                }
                None
            }
            // `done "summary"` and `say "..."` lines carry what the task found.
            Event::Planned { line, .. } if line.starts_with("done ") || line.starts_with("say ") => {
                if let Some(c) = cur.as_mut() {
                    let (_, rest) = line.split_once(' ').unwrap_or_default();
                    c.said = rest.trim().trim_matches('"').to_string();
                }
                None
            }
            Event::Result { ok: false, error: Some(e), .. } => {
                if let Some(c) = cur.as_mut() {
                    c.error = e.clone();
                }
                None
            }
            Event::Error { message, .. } => {
                if let Some(c) = cur.as_mut() {
                    c.error = message.clone();
                }
                None
            }
            Event::Task { state, .. } => cur.take().map(|c| (c.request.clone(), c.outcome(state))),
            Event::Stopped => cur.take().map(|c| (c.request.clone(), c.outcome("stopped by the user"))),
            _ => None,
        }
    };
    if let Some((request, outcome)) = ended {
        let s = shared.settings.lock().unwrap().clone();
        if !s.remember {
            return;
        }
        let chat = shared.chat.lock().unwrap().clone();
        memory::remember(&mut shared.memory.lock().unwrap(), &chat, &request, &outcome, memory::now());
        let text = memory_text(&shared, &s);
        let _ = send(&shared, Command::Memory(text));
    }
}

/// Keep how long a request took, what it used and how it ended.
fn measure(app: &AppHandle, event: &Event) {
    let shared = app.state::<Shared>();
    let end = match event {
        Event::Task { state, .. } if state == "active" => {
            shared.taking.lock().unwrap().get_or_insert_with(tasks::Running::new);
            return;
        }
        Event::Result { error: Some(e), .. } if e.contains("interrupted by the user") => {
            if let Some(t) = shared.taking.lock().unwrap().as_mut() {
                t.taken_over = true;
            }
            return;
        }
        Event::Task { state, .. } if state == "done" => "done",
        Event::Task { state, .. } if state == "dismissed" => "stopped",
        Event::Stopped => "stopped",
        Event::Task { .. } | Event::Ended { .. } => "failed",
        _ => return,
    };
    let Some(t) = shared.taking.lock().unwrap().take() else { return };
    let (model, mode) = {
        let s = shared.settings.lock().unwrap();
        (s.provider.clone(), s.mode.clone())
    };
    if let Some(path) = tasks_file()
        && let Err(e) = tasks::add(&path, t.ended(end, today(), model, mode))
    {
        eprintln!("tasks: {e}");
    }
}

/// The panel stays over the other windows, except while a task works in them.
fn on_top(app: &AppHandle, on: bool) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_always_on_top(on);
    }
}

fn working(app: &AppHandle) -> bool {
    app.state::<Shared>().taking.lock().unwrap().is_some()
}

/// The companion's last look at a task. Taken over by the user: it waits.
fn how_it_ended(state: &str, taken_over: bool) -> &'static str {
    match state {
        "done" => "done",
        "dismissed" => "off",
        _ if taken_over => "pause",
        _ => "error",
    }
}

fn in_sight(app: &AppHandle, label: &str) -> bool {
    app.get_webview_window(label).is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(true))
}

/// A send is about to go: it stays in sight for a few seconds, with a way to
/// cancel, and then goes. With neither the bar nor the panel to show it, it
/// waits for the user's yes like any other question.
fn count_down(app: &AppHandle, id: &str, seconds: f64) {
    if in_sight(app, "bar") {
        // In Drive the mouse passes through the bar; not while it asks.
        if let Some(bar) = app.get_webview_window("bar") {
            let _ = bar.set_ignore_cursor_events(false);
        }
    } else {
        on_top(app, true);
        come_back(app);
        // The user minimized the panel: the bar shows it.
        if !in_sight(app, "main") {
            let shown = app.get_webview_window("main").is_some_and(|w| show_bar(app, &w, false).is_ok());
            if !shown || !in_sight(app, "bar") {
                return;
            }
        }
    }
    app.state::<Shared>().counting.lock().unwrap().insert(id.to_string());
    let (app, id) = (app.clone(), id.to_string());
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
        // Answered, cancelled or stopped meanwhile: it is no longer here.
        if app.state::<Shared>().counting.lock().unwrap().contains(&id) {
            let _ = answer(&app, "timer", id, true, None);
        }
    });
}

/// One session event: to the panel, and the companion's part to the overlay.
fn forward(app: &AppHandle, mut event: Event) {
    if let Event::Confirm { auto: true, countdown_s, .. } = &mut event {
        *countdown_s = f64::from(app.state::<Shared>().settings.lock().unwrap().send_wait.clamp(1, 60));
    }
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("FREEFALL_TEST_EVENTS") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", serde_json::to_string(&event).unwrap_or_default());
        }
    }
    track(app, &event);
    if let Event::Label { label, detail: Some(d) } = &event
        && label == "Tokens"
        && let Ok(used) = serde_json::from_str(d)
        && let Some(path) = usage_file()
    {
        let model = app.state::<Shared>().settings.lock().unwrap().provider.clone();
        if let Some(t) = app.state::<Shared>().taking.lock().unwrap().as_mut() {
            t.add(&used);
        }
        if let Err(e) = usage::add(&path, &today(), &model, &used) {
            eprintln!("usage: {e}");
        }
    }
    // Read before `measure` lets go of it.
    let taken_over = app.state::<Shared>().taking.lock().unwrap().as_ref().is_some_and(|t| t.taken_over);
    measure(app, &event);
    if matches!(event, Event::Task { .. } | Event::Stopped | Event::Ended { .. }) {
        app.state::<Shared>().counting.lock().unwrap().clear();
    }
    app.state::<Shared>().remote.publish("agent", serde_json::to_value(&event).unwrap_or_default());
    match &event {
        Event::Planned { x: Some(x), y: Some(y), line, .. } => companion(app, (*x, *y), line),
        Event::Label { label, .. } if working(app) => match label.as_str() {
            "Thinking" => {
                let asked = app.state::<Shared>().current.lock().unwrap().as_ref().map(|c| c.request.clone());
                mood(app, "think", asked.as_deref());
            }
            "Waiting for you" => mood(app, "pause", None),
            _ => {}
        },
        Event::Draw { drawing } => draw(app, drawing),
        Event::Heard { text, .. } => {
            caption(app, text);
            if !working(app) {
                mood(app, "listen", None);
            }
        }
        Event::Task { state, .. } if state == "active" => on_top(app, false),
        Event::Task { state, .. } => {
            mood(app, how_it_ended(state, taken_over), None);
            on_top(app, true);
            come_back(app);
        }
        Event::Stopped | Event::Ended { .. } => {
            let _ = app.emit_to("overlay", "draw", Drawing { shape: "clear".into(), ..Default::default() });
            mood(app, "off", None);
            on_top(app, true);
            come_back(app);
        }
        Event::Confirm { auto: true, id, countdown_s, .. } => count_down(app, id, *countdown_s),
        Event::Confirm { .. } | Event::ConsentNeeded { .. } => {
            on_top(app, true);
            come_back(app);
        }
        _ => {}
    }
    live_follow(app, &event);
    // Stop (Esc twice) closes the microphone too.
    #[cfg(windows)]
    if matches!(event, Event::Stopped) && app.state::<Shared>().hands.lock().unwrap().is_some() {
        let _ = hands_free(app.clone(), false);
    }
    if let Event::Ended { .. } = &event {
        // The session is gone; a request opens a new one.
        let shared = app.state::<Shared>();
        shared.session.lock().unwrap().take();
    }
    // Once: every page listens to all of them, so one sent to each window
    // reached the panel twice (tokens counted double, answers shown twice).
    let _ = app.emit("agent", &event);
}

#[derive(Clone, Default, Serialize)]
struct Companion {
    /// idle, listen, think, work, pause, error, done, or off.
    state: &'static str,
    /// CSS pixels in the overlay window; None: it stays where it is.
    x: Option<f64>,
    y: Option<f64>,
    /// The command under way, or other words to show. Neither: the state's own.
    line: Option<String>,
    text: Option<String>,
}

/// The companion flies to a global screen point (physical pixels) for `line`.
fn companion(app: &AppHandle, at: (f64, f64), line: &str) {
    show_companion(app, Some(at), Companion { state: "work", line: Some(line.into()), ..Default::default() });
}

/// What the companion looks like now, where it already is. The first time in
/// a task it starts at the user's pointer.
fn mood(app: &AppHandle, state: &'static str, text: Option<&str>) {
    let start = if app.state::<Shared>().placed.load(std::sync::atomic::Ordering::SeqCst) {
        None
    } else {
        app.cursor_position().ok().map(|p| (p.x + 24.0, p.y + 24.0))
    };
    show_companion(app, start, Companion { state, text: text.map(str::to_string), ..Default::default() });
}

fn show_companion(app: &AppHandle, at: Option<(f64, f64)>, mut what: Companion) {
    use std::sync::atomic::Ordering::SeqCst;
    let shared = app.state::<Shared>();
    if !shared.settings.lock().unwrap().companion {
        return;
    }
    let Some(overlay) = app.get_webview_window("overlay") else { return };
    if let Some((x, y)) = at {
        let (ox, oy, scale) = origin(&overlay, at);
        (what.x, what.y) = (Some((x - ox) / scale), Some((y - oy) / scale));
        shared.placed.store(true, SeqCst);
    }
    // The next task starts at the pointer again.
    if matches!(what.state, "off" | "done" | "error") {
        shared.placed.store(false, SeqCst);
    }
    if what.state != "off" {
        let _ = overlay.show();
        unseen(&overlay);
    }
    let _ = app.emit_to("overlay", "companion", what);
}

/// A drawing on the overlay, in its CSS pixels. An `answer` is text for the
/// panel, which gets every event anyway.
fn draw(app: &AppHandle, d: &Drawing) {
    if d.shape == "answer" {
        return;
    }
    let Some(overlay) = app.get_webview_window("overlay") else { return };
    let (ox, oy, scale) = origin(&overlay, d.points.first().map(|p| (p[0], p[1])));
    let mut d = d.clone();
    for p in &mut d.points {
        *p = [(p[0] - ox) / scale, (p[1] - oy) / scale];
    }
    let _ = overlay.show();
    unseen(&overlay);
    let _ = app.emit_to("overlay", "draw", d);
}

/// What is heard, at the foot of the screen while the panel is out of sight:
/// the talk shortcut works from any app.
fn caption(app: &AppHandle, text: &str) {
    let seen = app.get_webview_window("main").is_some_and(|w| {
        w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(true) && w.is_focused().unwrap_or(false)
    });
    let Some(overlay) = app.get_webview_window("overlay") else { return };
    if !seen {
        let _ = overlay.show();
    unseen(&overlay);
    }
    let _ = app.emit_to("overlay", "heard", if seen { "" } else { text });
}

/// The overlay on the monitor that shows this global point (it covers one at
/// a time): that monitor's corner in screen pixels and its scale. What was
/// drawn for another screen is wiped when it moves.
fn origin(overlay: &tauri::WebviewWindow, at: Option<(f64, f64)>) -> (f64, f64, f64) {
    let there = at.and_then(|(x, y)| {
        overlay.available_monitors().ok()?.into_iter().find(|m| {
            let (p, s) = (m.position(), m.size());
            x >= p.x as f64 && y >= p.y as f64 && x < p.x as f64 + s.width as f64 && y < p.y as f64 + s.height as f64
        })
    });
    let Some(m) = there.or_else(|| overlay.current_monitor().ok().flatten()) else { return (0.0, 0.0, 1.0) };
    if overlay.outer_position().is_ok_and(|p| p != *m.position()) {
        let _ = overlay.emit_to("overlay", "draw", Drawing { shape: "clear".into(), ..Default::default() });
        let _ = overlay.set_position(*m.position());
        // After the move: Windows resizes it for the new screen's scale.
        let _ = overlay.set_size(*m.size());
    }
    (m.position().x as f64, m.position().y as f64, m.scale_factor())
}

fn send(shared: &Shared, cmd: Command) -> Result<(), String> {
    match shared.session.lock().unwrap().as_ref() {
        Some((tx, ..)) => tx.send(cmd).map_err(|_| "the session has ended".to_string()),
        None => Err("no session: check the brain status above".into()),
    }
}

// ---- commands the panel calls ----

#[derive(Serialize)]
struct Snapshot {
    settings: Settings,
    /// Key variable -> saved in Credential Manager.
    keys: BTreeMap<String, bool>,
    session_open: bool,
    version: &'static str,
    /// Windows' regional format, e.g. "es-DO": the language "auto" picks.
    /// WebView2's navigator.language follows the display language instead.
    locale: String,
}

#[cfg(windows)]
fn user_locale() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    // SAFETY: the buffer is LOCALE_NAME_MAX_LENGTH wide characters.
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if n <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize - 1])
}

#[cfg(not(windows))]
fn user_locale() -> String {
    String::new()
}

/// Every key the window can save, for "saved" marks in setup and settings.
const KEY_NAMES: [&str; 10] = [
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
    "AI_GATEWAY_API_KEY",
    "OPENAI_COMPATIBLE_API_KEY",
    "OLLAMA_API_KEY",
    "GROQ_API_KEY",
    "DEEPGRAM_API_KEY",
];

#[tauri::command]
fn snapshot(state: State) -> Snapshot {
    let s = state.settings.lock().unwrap().clone();
    let mut keys = BTreeMap::new();
    for name in KEY_NAMES {
        keys.insert(name.to_string(), creds::load(name).is_some());
    }
    Snapshot {
        settings: s,
        keys,
        session_open: state.session.lock().unwrap().is_some(),
        version: env!("CARGO_PKG_VERSION"),
        locale: user_locale(),
    }
}

/// Save settings and any keys typed (empty: keep; "-": delete), then
/// restart the brain when the model changed, else reopen the session.
#[tauri::command]
fn save_settings(app: AppHandle, state: State, settings: Settings, keys: BTreeMap<String, String>) -> Result<(), String> {
    for (name, value) in &keys {
        if !name.ends_with("_API_KEY") || !name.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
            return Err(format!("not a key name: {name}"));
        }
        match value.trim() {
            "" => {}
            "-" => creds::delete(name),
            v => creds::save(name, v)?,
        }
    }
    let old = state.settings.lock().unwrap().clone();
    settings::save(&settings)?;
    if old.shortcut != settings.shortcut {
        register_shortcut(&app, &old.shortcut, &settings.shortcut)?;
    }
    if old.browser != settings.browser {
        browser(settings.browser, old.browser)?;
    }
    *state.settings.lock().unwrap() = settings.clone();
    let model_changed = old.provider != settings.provider
        || old.decider != settings.decider
        || old.thinker != settings.thinker
        || old.stt != settings.stt
        || old.stt_language != settings.stt_language
        || old.live_words != settings.live_words
        || old.live_provider != settings.live_provider
        || old.learn != settings.learn
        || keys.values().any(|v| !v.trim().is_empty());
    if model_changed || state.brain.lock().unwrap().is_none() {
        restart(app);
    } else {
        let a = app.clone();
        std::thread::spawn(move || open_session(&a));
    }
    Ok(())
}

#[derive(Serialize)]
struct AppInfo {
    name: String,
    title: String,
}

#[tauri::command]
fn list_apps() -> Vec<AppInfo> {
    #[cfg(windows)]
    {
        freefall_windows::win::visible_apps()
            .into_iter()
            .map(|(name, title)| AppInfo { name, title })
            .collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// "Freefall picks the app", as the panel and the session write it.
const ANY: &str = "*";

fn front_app() -> Option<String> {
    list_apps().into_iter().next().map(|a| a.name)
}

/// Switch mode (and app): a new session, as the brain is told the mode
/// when the session starts.
#[tauri::command]
fn set_mode(
    app: AppHandle,
    state: State,
    mode: String,
    private_app: String,
    private_only: bool,
    more_apps: Option<Vec<String>>,
) -> Result<(), String> {
    let m = Mode::parse(&mode).ok_or("unknown mode")?;
    let any = private_app == ANY;
    if m == Mode::Background && private_app.is_empty() {
        return Err("Background acts inside one app: pick it first".into());
    }
    if m == Mode::Drive && !state.settings.lock().unwrap().drive_allowed {
        return Err("Drive is off: allow it in Settings first".into());
    }
    {
        let mut s = state.settings.lock().unwrap();
        s.mode = mode;
        if m == Mode::Background {
            s.any_app = any;
        }
        if !any {
            s.private_app = private_app;
        }
        s.private_only = private_only;
        if let Some(more) = more_apps {
            s.more_apps = more;
        }
        settings::save(&s)?;
    }
    let a = app.clone();
    std::thread::spawn(move || open_session(&a));
    Ok(())
}

/// A typed request. Opens a session first when there is none.
#[tauri::command]
fn send_text(app: AppHandle, text: String) -> Result<(), String> {
    ask(&app, HERE, text)
}

/// Go on with the task that stopped. `text` asks for it when this session
/// no longer knows it.
#[tauri::command]
fn go_on(app: AppHandle, state: State, text: String) -> Result<(), String> {
    if state.session.lock().unwrap().is_none() {
        return ask(&app, HERE, text);
    }
    step_aside(&app);
    send(&state, Command::GoOn(text))
}

/// The panel's own window, among the pages that show the same chats.
const HERE: &str = "pc";

/// Tell the other pages what one of them did.
fn peers(app: &AppHandle, from: &str, mut what: serde_json::Value) {
    what["from"] = from.into();
    if from != HERE {
        let _ = app.emit_to("main", "peer", &what);
    }
    app.state::<Shared>().remote.publish("peer", what);
}

fn ask(app: &AppHandle, from: &str, text: String) -> Result<(), String> {
    peers(app, from, serde_json::json!({ "kind": "asked", "text": text }));
    let state = app.state::<Shared>();
    let moved = {
        let idle = !state.current.lock().unwrap().as_ref().is_some_and(|c| c.running);
        let began = state.began_in.lock().unwrap().clone();
        // "This page" is the one the user has in front now.
        idle && began.is_some() && front_app().is_some_and(|now| Some(now) != began)
    };
    if moved || state.session.lock().unwrap().is_none() {
        open_session(app);
    }
    {
        // Said while a task runs: it steers that task, so they are one
        // request in the memory.
        let mut cur = state.current.lock().unwrap();
        match cur.as_mut() {
            Some(c) if c.running && !c.request.is_empty() => c.request = format!("{}; {text}", c.request),
            _ => *cur = Some(memory::Current { request: text.clone(), ..Default::default() }),
        }
    }
    step_aside(app);
    send(&state, Command::Text(text))
}

fn driving(app: &AppHandle) -> bool {
    app.state::<Shared>().session.lock().unwrap().as_ref().is_some_and(|(_, m, _)| *m == Mode::Drive)
}

/// In Drive, the panel gets out of the way before the screen is captured:
/// left in front it is what the model sees and clicks (it once typed the
/// request into the panel's own box). It comes back when the task ends.
fn step_aside(app: &AppHandle) {
    // Let the minimize animation finish before the frame is taken.
    if driving(app) && give_way(app, true) {
        std::thread::sleep(std::time::Duration::from_millis(350));
    }
}

/// The panel minimizes and the bar takes its place. False: it was not in sight.
fn give_way(app: &AppHandle, drive: bool) -> bool {
    let Some(w) = app.get_webview_window("main") else { return false };
    if !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false) {
        return false;
    }
    if let Err(e) = show_bar(app, &w, drive) {
        eprintln!("bar: {e}");
    }
    set_minimized(&w, true, false);
    app.state::<Shared>().stepped_aside.store(true, std::sync::atomic::Ordering::SeqCst);
    true
}

/// The bar: bottom right of the panel's monitor, over the taskbar's edge.
/// In Drive the mouse passes through it, so the task never clicks it.
fn show_bar(app: &AppHandle, panel: &tauri::WebviewWindow, drive: bool) -> tauri::Result<()> {
    let Some(bar) = app.get_webview_window("bar") else { return Ok(()) };
    if let Some(m) = panel.current_monitor()?.or(app.primary_monitor()?) {
        let (area, scale) = (m.work_area(), m.scale_factor());
        let (w, h) = ((BAR.0 * scale) as i32, (BAR.1 * scale) as i32);
        let gap = (16.0 * scale) as i32;
        let x = area.position.x + area.size.width as i32 - w - gap;
        let y = area.position.y + area.size.height as i32 - h - gap;
        bar.set_position(tauri::PhysicalPosition::new(x, y))?;
        bar.set_size(tauri::PhysicalSize::new(w, h))?;
    }
    bar.set_ignore_cursor_events(drive)?;
    app.emit_to("bar", "bar", drive)?;
    bar.show()?;
    // Windows forgets this when the window hides.
    unseen(&bar);
    Ok(())
}

/// The panel's page asks for it when a background task takes its first step.
#[tauri::command]
fn shrink(app: AppHandle) {
    if !driving(&app) {
        give_way(&app, false);
    }
}

/// The bar was clicked: the panel is back, and stays for this task.
#[tauri::command]
fn open_panel(app: AppHandle) {
    show_main(&app);
}

fn hide_bar(app: &AppHandle) {
    if let Some(bar) = app.get_webview_window("bar") {
        let _ = bar.hide();
    }
}

/// The task ended or asks something: bring the panel back if it stepped
/// aside. After a background task the user is at work in another app: the
/// panel shows, but the keyboard stays where it is.
fn come_back(app: &AppHandle) {
    hide_bar(app); // also one shown for a countdown, the panel minimized
    if app.state::<Shared>().stepped_aside.swap(false, std::sync::atomic::Ordering::SeqCst)
        && let Some(w) = app.get_webview_window("main")
    {
        if driving(app) {
            set_minimized(&w, false, true);
            let _ = w.show();
            let _ = w.set_focus();
        } else {
            set_minimized(&w, false, false);
        }
        // Windows may refuse the focus to a background app: flash it then.
        let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
    }
}

/// Minimize or restore through Windows itself. Tauri keeps its own idea of
/// whether the window is minimized, and has no restore that leaves the
/// keyboard alone; mixing the two, the second minimize did nothing.
#[cfg(windows)]
fn set_minimized(w: &tauri::WebviewWindow, on: bool, focus: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, ShowWindow};
    if let Ok(hwnd) = w.hwnd() {
        let how = if on {
            SW_MINIMIZE
        } else if focus {
            SW_RESTORE
        } else {
            SW_SHOWNOACTIVATE
        };
        // SAFETY: hwnd is this app's own live window.
        let _ = unsafe { ShowWindow(windows::Win32::Foundation::HWND(hwnd.0), how) };
    }
}
#[cfg(not(windows))]
fn set_minimized(w: &tauri::WebviewWindow, on: bool, _focus: bool) {
    let _ = if on { w.minimize() } else { w.unminimize() };
}

#[tauri::command]
fn stop(state: State) -> Result<(), String> {
    send(&state, Command::Stop)
}

/// The model picker: the vendor's models, read by the brain's Python with
/// the vendor's key (`freefall models --picker`). `key`: one the user typed
/// and has not saved yet; else the saved one. The key goes only to that
/// child process's environment, never to its command line.
#[tauri::command]
async fn list_models(vendor: String, key: Option<String>) -> Result<serde_json::Value, String> {
    if !vendor.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || vendor.is_empty() {
        return Err("unknown provider".into());
    }
    let py = python()?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(py);
        cmd.args(["-I", "-B", "-m", "freefall.cli", "models", "--picker", "--provider", &vendor]);
        if let Some(name) = freefall_windows::app::key_env(&vendor) {
            let value = key.filter(|k| !k.trim().is_empty()).map(|k| k.trim().to_string()).or_else(|| creds::load(name));
            if let Some(v) = value {
                cmd.env(name, v);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let out = cmd.output().map_err(|e| format!("cannot run the brain's Python: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().rev().find(|l| l.trim_start().starts_with('{')).unwrap_or("");
        let v: serde_json::Value =
            serde_json::from_str(line).map_err(|_| "the model list could not be read".to_string())?;
        match v.get("error").and_then(|e| e.as_str()) {
            Some(e) => Err(e.to_string()),
            None => Ok(v),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The chat the panel shows now. Its own requests lead the memory, and the
/// brain drops the session's earlier tasks, which belong to the chat before.
#[tauri::command]
fn set_chat(app: AppHandle, id: String) -> Result<(), String> {
    show_chat(&app, HERE, id)
}

fn show_chat(app: &AppHandle, from: &str, id: String) -> Result<(), String> {
    let state = app.state::<Shared>();
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    if *state.chat.lock().unwrap() == id {
        return Ok(());
    }
    *state.chat.lock().unwrap() = id.clone();
    peers(app, from, serde_json::json!({ "kind": "chat", "id": id }));
    let s = state.settings.lock().unwrap().clone();
    let text = memory_text(&state, &s);
    let _ = send(&state, Command::MemoryReset(text));
    Ok(())
}

/// A deleted chat: its requests leave the memory.
#[tauri::command]
fn forget_chat(app: AppHandle, id: String) -> Result<(), String> {
    drop_chat(&app, HERE, id)
}

fn drop_chat(app: &AppHandle, from: &str, id: String) -> Result<(), String> {
    let state = app.state::<Shared>();
    state.remote.drop_feed(&id);
    peers(app, from, serde_json::json!({ "kind": "forgot", "id": id }));
    memory::forget_chat(&mut state.memory.lock().unwrap(), &id);
    let s = state.settings.lock().unwrap().clone();
    let text = memory_text(&state, &s);
    let _ = send(&state, Command::Memory(text));
    Ok(())
}

/// Settings > Forget: drop every earlier request, here and in the brain.
#[tauri::command]
fn forget_memory(state: State) -> Result<(), String> {
    memory::forget(&mut state.memory.lock().unwrap());
    let s = state.settings.lock().unwrap().clone();
    let text = memory_text(&state, &s);
    // No open session: the next one starts with the empty memory.
    let _ = send(&state, Command::Memory(text));
    Ok(())
}

fn learned_folder() -> Result<PathBuf, String> {
    learned::folder().ok_or_else(|| "APPDATA is not set".to_string())
}

#[tauri::command]
fn files_undo(id: String) -> Result<moves::Undone, String> {
    moves::undo(&moves::folder().ok_or("USERPROFILE is not set")?, &id)
}

#[tauri::command]
fn learned_list() -> Result<learned::Learned, String> {
    Ok(learned::list(&learned_folder()?))
}

#[tauri::command]
fn learned_forget(kind: String, id: String) -> Result<(), String> {
    learned::forget(&learned_folder()?, &kind, &id)
}

#[tauri::command]
fn learned_undo(kind: String, id: String) -> Result<(), String> {
    learned::undo(&learned_folder()?, &kind, &id)
}

#[tauri::command]
fn learned_edit(kind: String, id: String, text: String) -> Result<(), String> {
    learned::edit(&learned_folder()?, &kind, &id, &text)
}

#[tauri::command]
fn confirm(app: AppHandle, id: String, approved: bool, always: Option<bool>) -> Result<(), String> {
    answer(&app, HERE, id, approved, always)
}

fn answer(app: &AppHandle, from: &str, id: String, approved: bool, always: Option<bool>) -> Result<(), String> {
    peers(app, from, serde_json::json!({ "kind": "answered", "id": id }));
    let _ = app.emit_to("bar", "answered", &id);
    let state = app.state::<Shared>();
    if state.counting.lock().unwrap().remove(&id)
        && driving(app)
        && let Some(bar) = app.get_webview_window("bar")
    {
        let _ = bar.set_ignore_cursor_events(true);
    }
    // Allowed: the task goes on, so the panel steps aside again first, before
    // the allowed command runs and the next screen is taken.
    if approved {
        step_aside(app);
    }
    send(&state, Command::Confirm { id, approved, always: always == Some(true) })
}

#[tauri::command]
fn consent(app: AppHandle, yes: bool) -> Result<(), String> {
    agree(&app, HERE, yes)
}

fn agree(app: &AppHandle, from: &str, yes: bool) -> Result<(), String> {
    peers(app, from, serde_json::json!({ "kind": "answered", "id": "consent_needed" }));
    send(&app.state::<Shared>(), Command::Consent(yes))
}

// ---- the same panel on a phone or another computer ----

/// What a paired page asked for: the panel's own commands, named as there
/// (remote::ALLOWED has the list).
fn from_afar(app: &AppHandle, from: &str, cmd: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
    let text = |k: &str| args[k].as_str().unwrap_or_default().to_string();
    let yes = |k: &str| args[k].as_bool() == Some(true);
    let done = |r: Result<(), String>| r.map(|()| serde_json::Value::Null);
    let value = |v: serde_json::Result<serde_json::Value>| v.map_err(|e| e.to_string());
    match cmd {
        "snapshot" => value(serde_json::to_value(snapshot(app.state::<Shared>()))),
        "list_apps" => value(serde_json::to_value(list_apps())),
        "set_mode" => {
            let more = serde_json::from_value(args["moreApps"].clone()).ok();
            done(set_mode(app.clone(), app.state::<Shared>(), text("mode"), text("privateApp"), yes("privateOnly"), more))
                .inspect(|_| peers(app, from, serde_json::json!({ "kind": "settings" })))
        }
        "send_text" => done(ask(app, from, text("text"))),
        "stop" => done(stop(app.state::<Shared>())),
        "confirm" => done(answer(app, from, text("id"), yes("approved"), Some(yes("always")))),
        "consent" => done(agree(app, from, yes("yes"))),
        "set_chat" if app.state::<Shared>().remote.busy() && *app.state::<Shared>().chat.lock().unwrap() != text("id") => {
            Err("a task is under way".into())
        }
        "set_chat" => done(show_chat(app, from, text("id"))),
        "forget_chat" => done(drop_chat(app, from, text("id"))),
        "files_undo" => value(serde_json::to_value(files_undo(text("id"))?)),
        "learned_undo" => done(learned_undo(text("kind"), text("id"))),
        _ => Err("unknown command".into()),
    }
}

/// Where the web page listens. A test copy keeps to this computer
/// (FREEFALL_REMOTE_AT), so Windows' firewall never asks anyone.
fn remote_at() -> std::net::SocketAddr {
    #[cfg(debug_assertions)]
    if let Some(at) = std::env::var("FREEFALL_REMOTE_AT").ok().and_then(|a| a.parse().ok()) {
        return at;
    }
    ([0, 0, 0, 0], remote::PORT).into()
}

/// The link's key. A test copy brings its own and leaves the saved one alone.
fn remote_key() -> Option<String> {
    #[cfg(debug_assertions)]
    if let Ok(k) = std::env::var("FREEFALL_REMOTE_KEY") {
        return Some(k);
    }
    creds::load(remote::KEY)
}

fn remote_start(app: &AppHandle) -> Result<(), String> {
    let key = match remote_key() {
        Some(k) => k,
        None => {
            let k: String = owner::random_hex()?.chars().take(32).collect();
            creds::save(remote::KEY, &k)?;
            k
        }
    };
    let handle = app.clone();
    let run: remote::Run = Arc::new(move |from, cmd, args| from_afar(&handle, from, cmd, args));
    remote::start(app.state::<Shared>().remote.clone(), remote_at(), key, run).map(|_| ())
}

#[derive(Serialize)]
struct RemoteInfo {
    on: bool,
    /// The link to open, with the key; empty with no local network.
    link: String,
    /// The link as a QR code: an SVG path, and its width in squares.
    qr: String,
    size: i32,
}

/// Settings > phone. The link is shown only here, on the computer itself.
#[tauri::command]
fn remote_info(state: State) -> RemoteInfo {
    let on = state.remote.running();
    let at = remote_at();
    let ip = if at.ip().is_unspecified() { remote::address() } else { Some(at.ip()) };
    let link = match (on, ip, remote_key()) {
        (true, Some(ip), Some(key)) => format!("http://{ip}:{}/#k={key}", at.port()),
        _ => String::new(),
    };
    let (qr, size) = remote::qr(&link).filter(|_| !link.is_empty()).unwrap_or_default();
    RemoteInfo { on, link, qr, size }
}

/// `renew`: a new link; every page opened with the old one stops working.
#[tauri::command]
fn remote_set(app: AppHandle, state: State, on: bool, renew: bool) -> Result<RemoteInfo, String> {
    state.remote.stop();
    if renew {
        creds::delete(remote::KEY);
    }
    if on {
        remote_start(&app)?;
    }
    {
        let mut s = state.settings.lock().unwrap();
        s.remote = on;
        settings::save(&s)?;
    }
    Ok(remote_info(state))
}

/// The panel's chats, kept in memory for a page that opens later.
#[tauri::command]
fn mirror_chats(state: State, chats: serde_json::Value) {
    state.remote.keep_chats(chats);
}

#[tauri::command]
fn mirror_feed(state: State, id: String, html: String) {
    state.remote.keep_feed(id, html);
}

// ---- tokens ----

fn tasks_file() -> Option<PathBuf> {
    Some(settings::dir()?.join("tasks.json"))
}

fn usage_file() -> Option<PathBuf> {
    Some(settings::dir()?.join("usage.json"))
}

#[cfg(windows)]
fn today() -> String {
    // SAFETY: no arguments.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}
#[cfg(not(windows))]
fn today() -> String {
    String::new()
}

#[derive(Serialize)]
struct Usage {
    today: String,
    days: usage::Days,
    tasks: Vec<tasks::Task>,
}

/// The user says whether the last request was right.
#[tauri::command]
fn task_wrong(wrong: bool) -> Result<(), String> {
    tasks::mark(&tasks_file().ok_or("no settings folder")?, wrong)
}

#[tauri::command]
fn usage_list() -> Usage {
    Usage { today: today(), days: usage_file().map(|p| usage::load(&p)).unwrap_or_default(), tasks: tasks_file().map(|p| tasks::load(&p)).unwrap_or_default() }
}

#[tauri::command]
fn talk(app: AppHandle, down: bool) -> Result<(), String> {
    push_to_talk(&app, down)
}

#[tauri::command]
fn restart_brain(app: AppHandle) {
    restart(app);
}

#[tauri::command]
fn quit(app: AppHandle) {
    let shared = app.state::<Shared>();
    shared.leaving.store(true, std::sync::atomic::Ordering::SeqCst);
    close_session(&shared);
    shared.brain.lock().unwrap().take();
    app.exit(0);
}

// ---- push to talk ----

#[cfg(windows)]
fn pointer() -> Option<(f64, f64)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    // SAFETY: p is a valid out parameter.
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some((p.x as f64, p.y as f64))
}

#[cfg(windows)]
fn push_to_talk(app: &AppHandle, down: bool) -> Result<(), String> {
    use freefall_windows::win::mic::Mic;
    let shared = app.state::<Shared>();
    if down {
        if shared.mic.lock().unwrap().is_some()
            || shared.hands.lock().unwrap().is_some()
            || shared.live_on.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(()); // key repeat, or it hears already
        }
        if shared.settings.lock().unwrap().stt.trim().is_empty() {
            let _ = app.emit_to("main", "talk", "off");
            return Err("push to talk is off: pick a speech-to-text service in Settings".into());
        }
        if shared.session.lock().unwrap().is_none() {
            open_session(app);
        }
        let tx = match shared.session.lock().unwrap().as_ref() {
            Some((tx, ..)) => tx.clone(),
            None => return Err("no session".into()),
        };
        let mic = Mic::start(Box::new(move |pcm| {
            let _ = tx.send(Command::Audio(pcm));
        }))?;
        *shared.mic.lock().unwrap() = Some(mic);
        let _ = app.emit_to("main", "talk", "listening");
    } else {
        // Dropping the microphone delivers the last block before the end.
        let Some(mic) = shared.mic.lock().unwrap().take() else {
            return Ok(());
        };
        drop(mic);
        let _ = app.emit_to("main", "talk", "sent");
        step_aside(app);
        send(&shared, Command::AudioEnd(pointer()))?;
    }
    Ok(())
}

/// Live left alone this long turns itself off: it is paid by the minute.
const LIVE_IDLE: std::time::Duration = std::time::Duration::from_secs(180);

/// Live mode on or off. On opens a new session, so the consent question can
/// name the live model's company before anything goes to it; the microphone
/// opens once the model listens (live_follow).
#[tauri::command]
fn live_mode(app: AppHandle, on: bool) -> Result<(), String> {
    use std::sync::atomic::Ordering::SeqCst;
    let shared = app.state::<Shared>();
    if !on {
        if shared.live_on.load(SeqCst) {
            let _ = send(&shared, Command::LiveStop);
            live_end(&app, None);
        }
        return Ok(());
    }
    if shared.settings.lock().unwrap().live_provider.is_empty() {
        return Err("Live is not available in this version".into());
    }
    if shared.live_on.swap(true, SeqCst) {
        return Ok(());
    }
    #[cfg(windows)]
    {
        let _ = hands_free(app.clone(), false);
        shared.mic.lock().unwrap().take();
    }
    let _ = app.emit_to("main", "live", serde_json::json!({ "state": "starting" }));
    std::thread::spawn(move || open_session(&app));
    Ok(())
}

/// Live is over: microphone closed, panel back, the switch off.
fn live_end(app: &AppHandle, error: Option<&str>) {
    let shared = app.state::<Shared>();
    if !shared.live_on.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    #[cfg(windows)]
    {
        let mic = shared.live.lock().unwrap().take();
        // Not here: this may run on the microphone's own thread.
        std::thread::spawn(move || drop(mic));
    }
    mood(app, "off", None);
    come_back(app);
    let _ = app.emit_to("main", "live", serde_json::json!({ "state": "off", "error": error }));
}

/// What a session event means for Live.
fn live_follow(app: &AppHandle, event: &Event) {
    let shared = app.state::<Shared>();
    if !shared.live_on.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    match event {
        Event::Live { on: true, .. } => {
            *shared.live_used.lock().unwrap() = Some(std::time::Instant::now());
            if let Err(e) = live_listen(app) {
                let _ = send(&shared, Command::LiveStop);
                live_end(app, Some(&e));
                return;
            }
            let _ = app.emit_to("main", "live", serde_json::json!({ "state": "on" }));
            step_aside(app);
        }
        Event::Live { on: false, error } => live_end(app, error.as_deref()),
        Event::Ended { reason } => live_end(app, reason.as_deref()),
        Event::Heard { .. } | Event::Planned { .. } | Event::Say { .. } => {
            *shared.live_used.lock().unwrap() = Some(std::time::Instant::now());
        }
        _ => {}
    }
}

#[cfg(windows)]
fn live_listen(app: &AppHandle) -> Result<(), String> {
    // A test copy never opens the real microphone.
    #[cfg(debug_assertions)]
    if std::env::var_os("FREEFALL_TEST_NO_MIC").is_some() {
        return Ok(());
    }
    let shared = app.state::<Shared>();
    let tx = match shared.session.lock().unwrap().as_ref() {
        Some((tx, ..)) => tx.clone(),
        None => return Err("no session".into()),
    };
    let handle = app.clone();
    let mic = freefall_windows::win::mic::Mic::start(Box::new(move |mut pcm| {
        let shared = handle.state::<Shared>();
        // Its own voice reading a reply is no request: silence instead.
        if shared.deaf.load(std::sync::atomic::Ordering::SeqCst) {
            pcm.fill(0);
        }
        let _ = tx.send(Command::Audio(pcm));
        let idle = shared.live_used.lock().unwrap().is_some_and(|t| t.elapsed() > LIVE_IDLE);
        if idle && shared.live_on.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = tx.send(Command::LiveStop);
            live_end(&handle, Some("idle"));
        }
    }))?;
    *shared.live.lock().unwrap() = Some(mic);
    Ok(())
}

#[cfg(not(windows))]
fn live_listen(_: &AppHandle) -> Result<(), String> {
    Err("Live mode is Windows only".into())
}

/// Hands-free: the microphone stays open and each thing said is sent when
/// the speaker stops. Only speech is sent (hands_free.rs).
#[cfg(windows)]
#[tauri::command]
fn hands_free(app: AppHandle, on: bool) -> Result<(), String> {
    use freefall_windows::win::mic::Mic;
    let shared = app.state::<Shared>();
    let old = shared.hands.lock().unwrap().take();
    drop(old);
    if !on {
        let _ = app.emit_to("main", "talk", "off");
        return Ok(());
    }
    if shared.settings.lock().unwrap().stt.trim().is_empty() {
        return Err("pick a speech-to-text service in Settings".into());
    }
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mic = Mic::start(Box::new(move |pcm| {
        let _ = tx.send(pcm);
    }))?;
    *shared.hands.lock().unwrap() = Some(mic);
    let _ = app.emit_to("main", "talk", "ready");
    listen_for_speech(app.clone(), rx);
    Ok(())
}

/// Send what is said in these 100 ms blocks, each utterance when it ends.
#[cfg(windows)]
fn listen_for_speech(app: AppHandle, rx: std::sync::mpsc::Receiver<Vec<u8>>) {
    use freefall_windows::hands_free::{Heard, Listener};
    // Its own thread: opening a session must not hold up the recording.
    std::thread::spawn(move || {
        let shared = app.state::<Shared>();
        let mut ear = Listener::default();
        let mut speaking = false;
        let end = |shared: &Shared| {
            let _ = app.emit_to("main", "talk", "sent");
            step_aside(&app);
            let _ = send(shared, Command::AudioEnd(pointer()));
        };
        while let Ok(pcm) = rx.recv() {
            if shared.deaf.load(std::sync::atomic::Ordering::SeqCst) {
                if ear.deaf() {
                    speaking = false;
                    end(&shared);
                }
                continue;
            }
            match ear.hear(pcm) {
                Some(Heard::Start(blocks)) => {
                    if shared.session.lock().unwrap().is_none() {
                        open_session(&app);
                    }
                    speaking = true;
                    let _ = app.emit_to("main", "talk", "listening");
                    for b in blocks {
                        let _ = send(&shared, Command::Audio(b));
                    }
                }
                Some(Heard::Go(b)) => {
                    let _ = send(&shared, Command::Audio(b));
                }
                Some(Heard::End) => {
                    speaking = false;
                    end(&shared);
                }
                Some(Heard::Idle) => {
                    let app = app.clone();
                    std::thread::spawn(move || hands_free(app, false));
                }
                None => {}
            }
        }
        if speaking {
            end(&shared);
        }
    });
}

#[cfg(not(windows))]
#[tauri::command]
fn hands_free(_: AppHandle, _: bool) -> Result<(), String> {
    Err("hands-free talking is Windows only".into())
}

/// The panel starts or ends reading a reply aloud.
#[tauri::command]
fn speaking(state: State, on: bool) {
    state.deaf.store(on, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(not(windows))]
fn push_to_talk(_: &AppHandle, _: bool) -> Result<(), String> {
    Err("push to talk is Windows only".into())
}

fn register_shortcut(app: &AppHandle, old: &str, new: &str) -> Result<(), String> {
    let gs = app.global_shortcut();
    if !old.is_empty() {
        let _ = gs.unregister(old);
    }
    if new.is_empty() {
        return Ok(());
    }
    gs.register(new)
        .map_err(|e| format!("cannot use {new} as the talk shortcut (another program may hold it): {e}"))
}

// ---- windows and tray ----

fn show_main(app: &AppHandle) {
    if app.state::<Shared>().stepped_aside.swap(false, std::sync::atomic::Ordering::SeqCst) {
        // Opened by hand mid-task, from the tray or a second launch.
        hide_bar(app);
        let _ = app.emit_to("main", "opened", ());
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        if w.is_minimized().unwrap_or(false) {
            set_minimized(&w, false, true);
        }
        let _ = w.set_focus();
    }
}

fn build_overlay(app: &AppHandle) -> tauri::Result<()> {
    let monitor = app.primary_monitor()?.ok_or(tauri::Error::WindowNotFound)?;
    let scale = monitor.scale_factor();
    let pos = monitor.position().to_logical::<f64>(scale);
    let size = monitor.size().to_logical::<f64>(scale);
    let w = WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("Freefall companion")
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .shadow(false)
        .resizable(false)
        .visible(false)
        .position(pos.x, pos.y)
        .inner_size(size.width, size.height)
        .build()?;
    w.set_ignore_cursor_events(true)?;
    unseen(&w);
    build_bar(app)
}

/// The bar's size, in logical pixels.
const BAR: (f64, f64) = (380.0, 52.0);

fn build_bar(app: &AppHandle) -> tauri::Result<()> {
    let w = WebviewWindowBuilder::new(app, "bar", WebviewUrl::App("bar.html".into()))
        .title("Freefall bar")
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false) // Stop pressed: the user's app keeps the keyboard
        .shadow(false)
        .resizable(false)
        .visible(false)
        .inner_size(BAR.0, BAR.1)
        .build()?;
    unseen(&w);
    Ok(())
}

/// You see the companion and the bar; the model's screenshots do not.
fn unseen(w: &tauri::WebviewWindow) {
    #[cfg(windows)]
    if let Ok(hwnd) = w.hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
        // SAFETY: hwnd is this app's own live window.
        let _ = unsafe { SetWindowDisplayAffinity(windows::Win32::Foundation::HWND(hwnd.0), WDA_EXCLUDEFROMCAPTURE) };
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show Freefall", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Stop (Esc twice)", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit Freefall", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &stop, &sep, &quit_item])?;
    TrayIconBuilder::with_id("freefall")
        .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?)
        .tooltip("Freefall")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "show" => show_main(app),
            "stop" => {
                let _ = send(&app.state::<Shared>(), Command::Stop);
            }
            "quit" => quit(app.clone()),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// The browser extension on or off: which program the browsers may start, and
/// whether this one listens to them.
#[cfg(windows)]
fn browser(on: bool, was: bool) -> Result<(), String> {
    use freefall_windows::win::browser;
    browser::listen(on);
    if on {
        browser::register()
    } else {
        if was {
            browser::unregister();
        }
        Ok(())
    }
}

#[cfg(not(windows))]
fn browser(_: bool, _: bool) -> Result<(), String> {
    Ok(())
}

/// The folder of the extension, shown so the user can add it to the browser.
#[tauri::command]
fn browser_folder() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // Installed: beside bin\. Built here: in clients\.
    let folder = exe
        .ancestors()
        .flat_map(|d| [d.join("browser-extension"), d.join("clients").join("browser-extension")])
        .find(|d| d.join("manifest.json").is_file())
        .ok_or("the extension's folder is not here")?;
    std::process::Command::new("explorer.exe").arg(folder).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn browser_connected() -> bool {
    #[cfg(windows)]
    return !freefall_windows::win::browser::connected().is_empty();
    #[cfg(not(windows))]
    false
}

fn main() {
    #[cfg(windows)]
    if freefall_windows::win::browser::is_relay(std::env::args()) {
        return freefall_windows::win::browser::relay();
    }
    let s = settings::load();
    if s.browser
        && let Err(e) = browser(true, true)
    {
        eprintln!("browser: {e}");
    }
    let shortcut = s.shortcut.clone();
    let shared = Shared {
        settings: Mutex::new(s),
        memory: Mutex::new(memory::load()),
        chat: Mutex::new(String::new()),
        ..Default::default()
    };
    let mut builder = tauri::Builder::default();
    // First: a second launch exits here and shows this window instead. A
    // debug test copy (FREEFALL_TEST_INBOX) runs beside an installed app.
    if !(cfg!(debug_assertions) && std::env::var_os("FREEFALL_TEST_INBOX").is_some()) {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)));
    }
    builder
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    let down = event.state() == ShortcutState::Pressed;
                    if let Err(e) = push_to_talk(app, down) {
                        let _ = app.emit_to("main", "notice", e);
                    }
                })
                .build(),
        )
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            snapshot,
            save_settings,
            list_apps,
            set_mode,
            send_text,
            stop,
            shrink,
            open_panel,
            confirm,
            consent,
            talk,
            restart_brain,
            forget_memory,
            files_undo,
            learned_list,
            learned_forget,
            learned_undo,
            learned_edit,
            browser_folder,
            browser_connected,
            remote_info,
            remote_set,
            mirror_chats,
            mirror_feed,
            usage_list,
            task_wrong,
            go_on,
            list_models,
            set_chat,
            forget_chat,
            hands_free,
            live_mode,
            speaking,
            clone::clone_open,
            quit
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            build_tray(&handle)?;
            if handle.state::<Shared>().settings.lock().unwrap().remote
                && let Err(e) = remote_start(&handle)
            {
                eprintln!("remote: {e}");
            }
            if let Err(e) = build_overlay(&handle) {
                eprintln!("companion overlay: {e}");
            }
            if let Err(e) = register_shortcut(&handle, "", &shortcut) {
                let _ = handle.emit_to("main", "notice", e);
            }
            // Development builds only: FREEFALL_TEST_INBOX names a file whose
            // lines are sent as requests, with no window shown, so a test
            // never takes the keyboard or the focus from whoever uses the PC.
            #[cfg(debug_assertions)]
            let testing = std::env::var_os("FREEFALL_TEST_INBOX");
            #[cfg(not(debug_assertions))]
            let testing: Option<std::ffi::OsString> = None;
            if let Some(inbox) = testing {
                let h = handle.clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let Ok(text) = std::fs::read_to_string(&inbox) else { continue };
                    let _ = std::fs::remove_file(&inbox);
                    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                        if let Some(path) = line.strip_prefix("/hear ") {
                            // A 24 kHz mono PCM16 recording, at its own pace, as if hands-free.
                            if let Ok(wav) = std::fs::read(path) {
                                let (tx, rx) = std::sync::mpsc::channel();
                                listen_for_speech(h.clone(), rx);
                                std::thread::spawn(move || {
                                    for b in wav.get(44..).unwrap_or_default().chunks(4800) {
                                        let _ = tx.send(b.to_vec());
                                        std::thread::sleep(std::time::Duration::from_millis(100));
                                    }
                                });
                            }
                        } else if line == "/live" || line == "/live off" {
                            let _ = live_mode(h.clone(), line == "/live");
                        } else if let Some(at) = line.strip_prefix("/click ").or(line.strip_prefix("/enter ")) {
                            // The user's mouse, which no hook hears on an unseen desktop.
                            #[cfg(debug_assertions)]
                            if let Some((x, y)) = at.split_once(' ').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))) {
                                if line.starts_with("/enter") {
                                    freefall_windows::win::monitor::test_enter(x, y);
                                } else {
                                    freefall_windows::win::monitor::test_click(x, y);
                                }
                            }
                            #[cfg(not(debug_assertions))]
                            let _ = at;
                        } else if line == "/stop" {
                            let _ = send(&h.state::<Shared>(), Command::Stop);
                        } else {
                            let _ = send_text(h.clone(), line.to_string());
                        }
                    }
                });
            } else {
                show_main(&handle);
            }
            // Clicks and keys in the panel answer Freefall; they do not take over.
            #[cfg(windows)]
            if let Some(Ok(hwnd)) = handle.get_webview_window("main").map(|w| w.hwnd()) {
                freefall_windows::win::monitor::set_panel(hwnd.0 as isize);
            }
            if handle.state::<Shared>().settings.lock().unwrap().onboarded {
                restart(handle);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the panel quits Freefall, brain included: people expect
            // the X to close it, and a hidden Freefall still listening for
            // the talk shortcut surprised them.
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                api.prevent_close();
                quit(window.app_handle().clone());
            }
        })
        .run(tauri::generate_context!())
        .expect("Freefall could not start its window");
}
