//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{named_option, AxAction, Backends, KEYS_ONLY};
use crate::drawing::{self, Drawing};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent, UserEventKind};
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
    /// false: the brain asks only before quit and close shortcuts (the
    /// owner app's choice; the brain ignores it from anyone else).
    pub confirmations: bool,
    /// Full-screen Drive and dry-run: send the frontmost app's element table
    /// with each frame (capability ax.elements.front), so the planner acts
    /// on listed elements instead of guessing pixels. Only elements the
    /// frame already shows are listed.
    pub front_elements: bool,
    /// The app shows drawings on an overlay (capability `draw`).
    pub draw: bool,
    /// Private scope: the apps the user chose, by executable name, that
    /// `open "Name"` may move the session to. Empty: it stays in its app.
    pub apps: Vec<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
            confirmations: true,
            front_elements: false,
            draw: false,
            apps: Vec::new(),
        }
    }
}

/// The brain refuses a longer memory.set (MAX_MEMORY_CHARS).
pub const MEMORY_CAP: usize = 2000;

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// A small button beside a much larger text field: its toolbar.
fn is_tool_of(tool: &AxElement, field: &AxElement) -> bool {
    const NEAR: i64 = 160;
    const SMALL: i64 = 90;
    let gap = (field.y - (tool.y + tool.h)).max(tool.y - (field.y + field.h));
    matches!(tool.role.as_str(), "button" | "checkbox")
        && (tool.w <= SMALL && tool.h <= SMALL && field.h >= tool.h * 3 / 2)
        && gap <= NEAR
        && (tool.x + tool.w >= field.x && tool.x <= field.x + field.w)
}

/// How far, in frame pixels, a control may have moved and still be the one listed.
const MOVED: i64 = 80;
/// Frames come up to four a second, and a plan names elements of the one it was
/// made on: kept long enough for a slow model and the lines it wrote.
const KEEP_FRAMES: usize = 120;
const KEEP_TABLES: usize = 120;
/// Role, title, label, placeholder, id, and which one of those that are alike.
type ElementKey = (String, Option<String>, Option<String>, Option<String>, Option<String>, u32);
/// Then numbering starts again (a page with a clock names a new text a second).
const MAX_NUMBERS: usize = 5000;

/// A key name as the planner reads it: Return or Space, under any alias.
fn submit_key(key: &str) -> Option<&'static str> {
    match key {
        "return" | "enter" | "ret" | "↩" => Some("return"),
        "space" | "spacebar" => Some("space"),
        _ => None,
    }
}

/// Lines whose keys go into the focused field: typing, Return with any
/// modifiers (Ctrl+Return can submit a form), Space with Shift at most
/// (Ctrl+Space and Win+Space are shortcuts), pressed or held.
fn into_focused_field(line: &Line) -> bool {
    match line {
        Line::Type { .. } => true,
        Line::Press { keys } => {
            keys.iter().any(|k| submit_key(k) == Some("return"))
                || (keys.iter().any(|k| submit_key(k) == Some("space"))
                    && keys.iter().all(|k| submit_key(k) == Some("space") || k == "shift"))
        }
        Line::Hold { key } => submit_key(key).is_some(),
        _ => false,
    }
}

/// Typed text that leaves the field (Tab, backtab, Escape or another control
/// character but a line break) and then types or presses more.
fn leaves_field_then_types(line: &Line) -> bool {
    let (Line::Type { text } | Line::TypeElement { text, .. }) = line else {
        return false;
    };
    let breaks = ['\n', '\r'];
    match text
        .char_indices()
        .find(|(_, ch)| ch.is_control() && !breaks.contains(ch))
    {
        Some((i, ch)) => text[i + ch.len_utf8()..]
            .chars()
            .any(|c| breaks.contains(&c) || !c.is_control()),
        None => false,
    }
}

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Browsers a web address can be opened in, by executable name.
/// Between two looks for the window of an app just opened.
const OPENING: Duration = Duration::from_millis(250);
/// In `ClientConfig::apps`: `open "Name"` may move to any app.
pub const ANY_APP: &str = "*";
/// Consoles run whatever is typed: a task never picks one by itself.
const CONSOLES: &[&str] = &["windowsterminal", "wt", "cmd", "powershell", "pwsh", "conhost", "bash", "wsl", "mintty"];
const BROWSERS: &[&str] = &["chrome", "msedge", "brave", "firefox", "opera", "vivaldi", "chromium", "librewolf"];

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

const MAX_FAILED_GRABS: u32 = 10;

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    /// Element tables sent, with the app instance each one lists.
    tables: VecDeque<(String, Vec<AxElement>, TargetBinding)>,
    last_table: Option<(Vec<AxElement>, [u32; 2], TargetBinding)>,
    /// The number each element of the target got the first time it was listed.
    numbers: HashMap<ElementKey, u32>,
    numbered: Option<TargetBinding>,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// The last time the brain asked what the user presses.
    watching: Option<Instant>,
    user_clicks: Vec<crate::protocol::UserClick>,
    /// The last pixel click this client posted, with the frame it was in:
    /// a password field under it has focus for the `type` after it.
    clicked: Option<((i64, i64), Mapping)>,
    /// The last element line acted on a password field (`focus #N`,
    /// `press #N`, a confirmed `type #N`).
    secure_focus: bool,
    /// The field written in last, and whether the caret is known to be in it.
    /// (A value set through accessibility leaves it where it was.)
    editor: Option<(AxElement, bool)>,
    /// The text written in it ended with a space.
    spaced: bool,
    /// The user said yes to the line that runs now.
    confirmed: bool,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Confirmations waiting for the user ([`ConfirmPolicy::Ask`] only).
    pub pending_confirms: Vec<ConfirmRequest>,
    /// Sequence number of the next push-to-talk audio chunk.
    audio_seq: u32,
    /// Drawings for the app's overlay, oldest first.
    pub drawn: Vec<Drawing>,
    /// Background on Windows: the text field the last click landed on, and
    /// whether `ctrl+a` selected it. Posted messages carry no modifiers, so
    /// "select all, then type" sets the field's value instead.
    field: Option<AxElement>,
    selected: bool,
    /// Password fields on screen at the last frame, in global pixels: no
    /// drawing covers one. Only their frames are kept.
    secure: Vec<[f64; 4]>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
    /// Captures that failed in a row.
    failed_grabs: u32,
    /// `open "screen left"`: this display is shown, until the window in use
    /// is another one than it was then.
    look_at: Option<(u32, Option<privacy::WindowInfo>)>,
}

fn secure_rects(nodes: &[privacy::AxNode], map: &Mapping, out: &mut Vec<[f64; 4]>) {
    let (sx, sy) = (map.region[2] / map.frame[0] as f64, map.region[3] / map.frame[1] as f64);
    for n in nodes {
        if n.secure {
            let [x, y, w, h] = n.rect.map(|v| v as f64);
            out.push([map.region[0] + x * sx, map.region[1] + y * sy, w * sx, h * sy]);
        } else {
            secure_rects(&n.children, map, out);
        }
    }
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            numbers: HashMap::new(),
            numbered: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            monitor: None,
            watching: None,
            user_clicks: Vec::new(),
            clicked: None,
            secure_focus: false,
            editor: None,
            spaced: false,
            confirmed: false,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            pending_confirms: Vec::new(),
            audio_seq: 0,
            drawn: Vec::new(),
            field: None,
            selected: false,
            secure: Vec::new(),
            refusals: Vec::new(),
            failed_grabs: 0,
            look_at: None,
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    fn front_elements_on(&self) -> bool {
        self.cfg.front_elements
            && matches!(self.cfg.scope, CaptureScope::FullScreen { .. })
            && matches!(self.cfg.mode, Mode::Drive | Mode::DryRun)
    }

    /// The app whose element table goes with a full-screen frame: the
    /// topmost sizeable window on this display that is not this client's
    /// own (its panel and overlay) and not a bar such as the taskbar.
    fn front_target(&self, windows: &[privacy::WindowInfo], display: [f64; 4]) -> Option<TargetBinding> {
        if !self.front_elements_on() {
            return None;
        }
        front_app(windows, display, std::process::id())
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string(), crate::protocol::AX_TEXT.to_string()];
        if cfg!(windows) {
            capabilities.push(crate::protocol::AX_CLICKS.to_string());
        }
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        } else if self.front_elements_on() {
            capabilities.push(FRONT_ELEMENTS.to_string());
        }
        if self.cfg.draw {
            capabilities.push(drawing::DRAW.to_string());
        }
        if self.b.launcher.is_some() {
            capabilities.push(crate::protocol::OPEN_APPS.to_string());
        }
        if self.cfg.confirm == ConfirmPolicy::Ask {
            capabilities.push(crate::protocol::CONFIRM_AHEAD.to_string());
            capabilities.push(crate::protocol::CONFIRM_AUTO.to_string());
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            apps: if target_app.is_some() { self.cfg.apps.clone() } else { Vec::new() },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            confirmations: (!self.cfg.confirmations).then_some(false),
            owner_nonce: None,
            owner_proof: None,
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        let Some(expected) = expected else {
            while Instant::now() < deadline {
                let event = self.pump(deadline - Instant::now()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(deadline - Instant::now()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    /// `memory.set`: the user's memory for the planner, capped like the
    /// brain caps it (2000 characters). Empty turns memory off.
    pub fn set_memory(&mut self, text: &str) -> Result<(), String> {
        let text: String = text.chars().take(MEMORY_CAP).collect();
        self.send(ev::MEMORY_SET, &json!({ "text": text }))
    }

    /// `memory.set` for another chat: the brain also forgets this
    /// session's earlier tasks.
    pub fn reset_memory(&mut self, text: &str) -> Result<(), String> {
        let text: String = text.chars().take(MEMORY_CAP).collect();
        self.send(ev::MEMORY_SET, &json!({ "text": text, "reset": true }))
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    /// Take up a stopped task again: the brain knows what it already did.
    pub fn resume_task(&mut self, task_id: &Value) -> Result<(), String> {
        self.send(ev::TASK_ACTIVATE, &json!({ "task_id": task_id }))
    }

    /// The user's answer to a confirmation the session kept for them
    /// ([`ConfirmPolicy::Ask`]). After Esc twice every answer is a no.
    /// Err when no such confirmation is waiting (already answered).
    /// `always`: the user ticked "always allow"; it counts only for a step the
    /// brain offered it for.
    pub fn reply_confirm(&mut self, confirm_id: &str, approved: bool, always: bool) -> Result<(), String> {
        let Some(i) = self.pending_confirms.iter().position(|r| r.confirm_id == confirm_id) else {
            return Err(format!("no confirmation {confirm_id} is waiting"));
        };
        let r = self.pending_confirms.remove(i);
        let approved = approved && !self.stopped;
        self.log.push(format!("confirm {approved:?}: {}", r.summary));
        self.send(
            ev::CONFIRM_REPLY,
            &ConfirmReply {
                confirm_id: r.confirm_id,
                approved,
                always: (approved && always && r.always.is_some()).then_some(true),
            },
        )
    }

    /// One chunk of push-to-talk audio: PCM16, 24 kHz, mono, little endian.
    pub fn send_audio(&mut self, pcm: &[u8]) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.audio_seq = self.audio_seq.wrapping_add(1);
        let frame = media::encode(MediaKind::AudioIn, self.now(), self.audio_seq, pcm);
        self.t.send_binary(frame)
    }

    /// Live mode: one realtime model hears the user and watches the screen
    /// until [`Client::stop_live`]. Audio then goes to it as it is recorded,
    /// with no `end_audio`. Its voice stays off: replies come as text.
    pub fn start_live(&mut self, provider: &str) -> Result<(), String> {
        self.send(ev::LIVE_START, &json!({ "provider": provider, "speak": false }))
    }

    pub fn stop_live(&mut self) -> Result<(), String> {
        self.send(ev::LIVE_STOP, &json!({}))
    }

    /// Push to talk released: the brain transcribes what it got. `pointer`
    /// is where the user points, in global screen pixels, so a spoken
    /// "click" lands there.
    pub fn end_audio(&mut self, pointer: Option<(f64, f64)>) -> Result<(), String> {
        let data = match pointer {
            Some((x, y)) => json!({ "pointer": { "x": x.round(), "y": y.round() } }),
            None => json!({}),
        };
        self.send(ev::INPUT_AUDIO_END, &data)
    }

    /// Where a point of frame `frame_seq` (the newest frame when None) is
    /// on the screen, in global pixels: for the companion that shows where
    /// the agent is about to act. None when that frame is gone or the point
    /// is outside it.
    pub fn to_screen(&self, frame_seq: Option<u32>, x: f64, y: f64) -> Option<(f64, f64)> {
        let m = match frame_seq {
            Some(seq) => self.frames.iter().find(|(s, _)| *s == seq).map(|(_, m)| m),
            None => self.frames.back().map(|(_, m)| m),
        }?;
        m.to_global(x.round() as i64, y.round() as i64).ok()
    }

    /// Clear a stop from Esc twice so the next request can run, as the Mac
    /// app does when the user asks again. Nothing held survives a stop.
    pub fn resume(&mut self) {
        self.stopped = false;
        self.arbiter.kill.reset();
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        self.capture(2)
    }

    /// `again`: how often it may start over when the app's windows change
    /// between the picture and the reading of its elements. A menu that opened
    /// there was in the list and not in the picture, or off its edge and in
    /// neither.
    fn capture(&mut self, again: u32) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        // The app's front window may be on another screen than the one it
        // started on: a dialog opens where the app last showed it.
        if let CaptureScope::Private { display, binding, .. } = &mut self.cfg.scope {
            // Not after a tooltip: its few pixels would be all there is to see.
            let mut windows = self.b.capture.windows();
            windows.retain(|w| w.owner != *binding || w.rect[2] >= 200.0 && w.rect[3] >= 100.0);
            if let Some(now) = privacy::private_display(*binding, &self.b.capture.displays(), &windows) {
                *display = now;
            }
        }
        // Full screen shows one display: the one with the window in use, not
        // always the first (live: the app was on the second screen and every
        // picture showed the other one).
        let displays = self.b.capture.displays();
        if let CaptureScope::FullScreen { display } = &mut self.cfg.scope
            && displays.len() > 1
        {
            let work = self.b.capture.work_window();
            if self.look_at.as_ref().is_some_and(|(d, was)| *was != work || !displays.iter().any(|x| x.id == *d)) {
                self.look_at = None;
            }
            if let Some((now, _)) = &self.look_at {
                *display = *now;
            } else if let Some(now) = work.and_then(|w| privacy::private_display(w.owner, &displays, std::slice::from_ref(&w))) {
                *display = now;
            } else if !displays.iter().any(|d| d.id == *display) {
                *display = displays[0].id; // unplugged
            }
        }
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let captured = self.now();
        let frame = match self.b.capture.grab(display, &plan) {
            Ok(f) => f,
            // A window that opened or closed at this instant: the next frame
            // shows the new layout. Only a capture that keeps failing ends it.
            Err(e) if self.failed_grabs < MAX_FAILED_GRABS => {
                self.failed_grabs += 1;
                self.log.push(format!("no frame: {e}"));
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        self.failed_grabs = 0;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        let size = [frame.width, frame.height];
        let target = self.binding().or_else(|| self.front_target(&windows, bounds));
        let tree = target.map(|t| (t, self.b.ax.tree(t, plan.region, size)));
        if let Some(target) = target
            && again > 0
            && !windows.iter().filter(|w| w.owner == target).eq(self.b.capture.windows().iter().filter(|w| w.owner == target))
        {
            return self.capture(again - 1);
        }
        self.seq += 1;
        let seq = self.seq;
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let screens = if private || displays.len() < 2 {
            None
        } else {
            let others = displays.iter().filter(|d| d.id != display);
            Some(
                others
                    .map(|d| {
                        let at = privacy::side(bounds, [d.origin[0], d.origin[1], d.width_pt, d.height_pt]);
                        let app = self.b.capture.app_on(d.id).unwrap_or_default();
                        crate::protocol::Screen { side: at.into(), app: app.chars().take(80).collect() }
                    })
                    .collect(),
            )
        };
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
            screens,
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some((target, tree)) = tree {
            self.send_table(target, tree?, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(
        &mut self,
        target: TargetBinding,
        tree: Vec<privacy::AxNode>,
        seq: u32,
        region: [f64; 4],
        size: [u32; 2],
    ) -> Result<(), String> {
        self.secure.clear();
        secure_rects(&tree, &Mapping { region, frame: size }, &mut self.secure);
        let (mut elements, truncated) = privacy::element_table(&tree, target, size);
        self.number(&mut elements, target);
        if self.last_table.as_ref() == Some(&(elements.clone(), size, target))
            && let Some((table, _, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone(), target));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size, target));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(_)) => return Ok(None), // agent voice: not in this skeleton
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.release_input();
                }
                self.labels.push(l.label.clone());
            }
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) if self.cfg.confirm == ConfirmPolicy::Ask && !self.stopped => {
                // The UI shows it and answers with reply_confirm; the brain's
                // own countdown denies it if no one does.
                self.log.push(format!("confirm asked: {}", r.summary));
                self.pending_confirms.push(r.clone());
            }
            BrainEvent::ConfirmRequest(r) => {
                let approved = self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped;
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(),
                        approved,
                        always: None,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let mut text = None;
                if q.clicks {
                    self.watching = Some(Instant::now());
                }
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        if q.text {
                            text = Some(privacy::window_text(&tree, target));
                            (Vec::new(), Some(m.frame))
                        } else {
                            (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                        }
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                let clicks = q.clicks.then(|| std::mem::take(&mut self.user_clicks));
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                        text,
                        clicks,
                    },
                )?;
            }
            // The next request is about the screen the user works on.
            BrainEvent::TaskUpdated(t) if t.state != "active" => self.look_at = None,
            BrainEvent::TaskUpdated(_) | BrainEvent::Transcript(_) | BrainEvent::Live(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            self.finished.push(result);
            self.queue.pop_front();
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if drawing::is_drawing(&c.line) {
            return self.draw(c);
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        self.confirmed = c.confirmed == Some(true);
        // Text that leaves the field with Tab and goes on lands in a field
        // no check saw: it needs the yes wherever a password field is, or
        // could be. A table or a form without one is filled unasked.
        if self.cfg.mode != Mode::DryRun
            && !self.confirmed
            && leaves_field_then_types(&line)
            && self.may_hold_secure()
        {
            return Err(privacy::SECURE_FIELD.into());
        }
        if self.cfg.mode == Mode::Background
            && self.cfg.platform.as_deref() == Some("windows")
            && let Some(target) = target
        {
            let editor = self.editor.take();
            if let Line::Type { text } | Line::TypeElement { text, .. } = &line {
                self.spaced = text.ends_with(' ');
            }
            if let Some(done) = self.replace_field(c, &line, target) {
                self.editor = self.field.clone().filter(|_| done.is_ok()).map(|f| (f, false));
                return done;
            }
            match (&line, editor) {
                (Line::Click { .. }, _) => self.editor = self.field.clone().map(|f| (f, true)),
                (Line::TypeElement { n, .. }, _) => {
                    let table = c.element.as_ref().and_then(|r| self.tables.iter().find(|(t, _, _)| *t == r.table));
                    let field = table.and_then(|(_, t, _)| t.iter().find(|e| e.n == Some(*n) && e.role == "field")).cloned();
                    let done = self.run_element(c, &line);
                    self.editor = field.filter(|_| done.is_ok()).map(|f| (f, false));
                    return done;
                }
                (Line::PressElement { n }, Some((field, there))) => {
                    if let Some(done) = self.press_tool(c, *n, &field, there, target) {
                        if done.is_ok() {
                            self.editor = Some((field, true));
                        }
                        return done;
                    }
                }
                (Line::Type { text }, Some((field, true))) => {
                    self.editor = Some((field.clone(), true));
                    return self.type_on(target, &field, text);
                }
                (Line::Press { .. } | Line::Wait { .. }, editor) => self.editor = editor,
                _ => {}
            }
        }
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        // Fail closed: typing into a password field needs the user's yes on
        // this very line, whatever the brain could name. Nothing is typed;
        // the brain asks and sends the line again with `confirmed`.
        // Return submits the field and Space presses what has focus, so they
        // need the yes too.
        if into_focused_field(&line) {
            self.check_secure()?;
        }
        let via = self.post(&c.cmd_id, &events, target)?;
        match line {
            Line::Click { x, y, .. } | Line::Double { x, y } => {
                self.clicked = Some(((x, y), mapping));
                self.secure_focus = false;
            }
            _ => {}
        }
        Ok(json!({ "via": via }))
    }

    fn post(
        &mut self,
        cmd_id: &str,
        events: &[plan::PlannedEvent],
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        self.b.input.post(events, self.cfg.mode, target).inspect_err(|e| {
            // Part of the events may have gone out: let go of anything
            // the agent still holds before reporting the failure.
            let released = self.release_input();
            if !released.is_empty() {
                self.log.push(format!("released after a failed post: {released:?}"));
            }
            if self.cfg.platform.as_deref() == Some("windows")
                && self.cfg.mode == Mode::Background
                && e == "off_target_window"
                && let Some(hint) = refusal_hint(events)
            {
                self.refusals.push(InputRefusal {
                    cmd_id: cmd_id.to_string(),
                    hint,
                });
            }
        })
    }

    /// Every way of typing goes through here before its keys go out.
    fn check_secure(&mut self) -> Result<(), String> {
        if !self.confirmed && self.types_into_secure() {
            return Err(privacy::SECURE_FIELD.into());
        }
        Ok(())
    }

    /// Whether the bound target shows a password field anywhere. Fails closed:
    /// also when its tree cannot be read, or is too long to be read whole.
    fn may_hold_secure(&mut self) -> bool {
        const LONG: usize = 2500;
        fn count(nodes: &[privacy::AxNode]) -> usize {
            nodes.iter().map(|n| 1 + count(&n.children)).sum()
        }
        let (Some(target), Some((_, m))) = (self.binding(), self.frames.back().copied()) else {
            return true;
        };
        self.b
            .ax
            .tree(target, m.region, m.frame)
            .map_or(true, |t| privacy::has_secure(&t, target) || count(&t) >= LONG)
    }

    /// Whether keys would land in a password field of the bound target: the
    /// last element line focused one, it has keyboard focus, or the last
    /// click landed in one. Reads roles, frames and focus only (no value).
    /// Fails closed: a read that fails (a timeout, a dead bus) or no frame
    /// to read it for counts as a password field. Without a target nothing
    /// is read (no other app's tree): Background needs a target, and this
    /// client refuses Drive, so it counts as one too.
    fn types_into_secure(&mut self) -> bool {
        if self.secure_focus {
            return true;
        }
        let Some(target) = self.binding() else {
            return true;
        };
        let (clicked, m) = match self.clicked {
            Some((p, m)) => (Some(p), m),
            None => match self.frames.back() {
                Some((_, m)) => (None, *m),
                None => return true,
            },
        };
        // The Start menu just opened cannot be read for a moment (live: typing
        // an app's name there was taken for a password, and ended the task).
        let mut read = self.b.ax.tree(target, m.region, m.frame);
        for _ in 0..4 {
            if read.is_ok() {
                break;
            }
            std::thread::sleep(OPENING);
            read = self.b.ax.tree(target, m.region, m.frame);
        }
        match read {
            Ok(tree) => privacy::types_into_secure(&tree, target, clicked),
            Err(e) => {
                self.log
                    .push(format!("focus read failed, counted as a password field: {e}"));
                true
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// A drawing line: checked and queued for the app's overlay. No input.
    fn draw(&mut self, c: &WireCommand) -> Result<Value, String> {
        if !self.cfg.draw {
            return Ok(json!({ "via": "noop" }));
        }
        let sketch = drawing::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let map = self.frames.iter().find(|(s, _)| *s == seq).map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let at = match (sketch.element, &c.element) {
            (Some(n), Some(r)) if r.n == n => self
                .tables
                .iter()
                .find(|(t, _, _)| *t == r.table)
                .and_then(|(_, els, _)| els.iter().find(|e| e.n == Some(n)))
                .map(|e| [e.x, e.y, e.w, e.h]),
            _ => None,
        };
        let d = sketch.place(&map, at)?;
        if drawing::covers(&d, &self.secure) {
            return Err("draw_secure_field".into());
        }
        self.drawn.push(d);
        Ok(json!({ "via": "overlay" }))
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it. A client
    /// without a launcher says so instead of acknowledging it.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, binding, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            // Live: "play a song" was refused the results page it asked for,
            // and took a dozen more turns to reach it by hand.
            let web = ["https://", "http://"].iter().any(|s| name.trim().to_ascii_lowercase().starts_with(s));
            if web && BROWSERS.contains(&app(target).as_str()) {
                if self.cfg.mode == Mode::DryRun {
                    return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
                }
                let (binding, forward) = (*binding, self.cfg.mode == Mode::Drive);
                let launcher = self.b.launcher.as_mut().ok_or("off_target_app")?;
                let opened = launcher.open_in(binding, name.trim(), forward)?;
                return Ok(json!({ "via": "launch", "open": opened.kind }));
            }
            if self.cfg.apps.iter().any(|a| a == ANY_APP) {
                return self.open_any(name.trim(), web);
            }
            let chosen = self.cfg.apps.iter().find(|a| app(a) == app(name)).cloned();
            return self.switch_app(&chosen.ok_or("off_target_app")?);
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        if let Some(side) = name.trim().strip_prefix("screen ") {
            return self.look(side.trim());
        }
        let forward = self.cfg.mode == Mode::Drive;
        let Some(launcher) = self.b.launcher.as_mut() else {
            return Err("bad_command: this client cannot open apps or folders yet".into());
        };
        let opened = match launcher.open(name, forward) {
            // Not in the Start menu, but it is the program in use.
            Err(e) if e.starts_with("open_not_found") => match &self.cfg.scope {
                CaptureScope::Private { name: target, binding, .. }
                    if app(name) == app(target) && launcher.windows().iter().any(|w| w.2 == *binding) =>
                {
                    return Ok(json!({ "via": "launch", "open": "app", "opened_app": target }));
                }
                _ => return Err(e),
            },
            opened => opened?,
        };
        let mut observed = json!({ "via": "launch", "open": opened.kind });
        if let Some(app) = opened.app {
            observed["opened_app"] = json!(app);
        }
        Ok(observed)
    }

    /// Show the brain the screen on that side of the one it sees. Nothing is
    /// clicked or brought forward.
    fn look(&mut self, side: &str) -> Result<Value, String> {
        let from = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(from).ok_or("open_not_found")?;
        let there = self.b.capture.displays().into_iter().find(|d| {
            d.id != from && privacy::side(bounds, [d.origin[0], d.origin[1], d.width_pt, d.height_pt]) == side
        });
        self.look_at = Some((there.ok_or("open_not_found")?.id, self.b.capture.work_window()));
        Ok(json!({ "via": "launch", "open": "screen" }))
    }

    /// The task picks its app: the running one with that name, or a new one.
    /// A web page goes to the browser in use.
    fn open_any(&mut self, name: &str, web: bool) -> Result<Value, String> {
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        let forward = self.cfg.mode == Mode::Drive;
        let bare = |s: &str| {
            let s = s.trim().to_lowercase();
            s.trim_end_matches(".exe").chars().filter(|c| c.is_alphanumeric()).collect::<String>()
        };
        let launcher = self.b.launcher.as_mut().ok_or("off_target_app")?;
        let names: Vec<String> = if web { Vec::new() } else { launcher.names(name) };
        if names.iter().any(|n| CONSOLES.contains(&bare(n).as_str())) {
            return Err("off_target_app: a console is never opened by a task".into());
        }
        let wanted = |(exe, title, _): &(String, String, TargetBinding)| {
            if web {
                return BROWSERS.contains(&exe.to_lowercase().as_str());
            }
            names.iter().any(|n| {
                let (n, t) = (n.trim().to_lowercase(), title.trim().to_lowercase());
                bare(exe) == bare(&n) || t == n || ["- ", "\u{2013} ", "\u{2014} "].iter().any(|d| t.ends_with(&format!("{d}{n}")))
            })
        };
        let before = launcher.windows();
        let front = launcher.front();
        let mut found = before.iter().find(|w| wanted(w)).cloned();
        let mut kind = "app";
        if let (Some((_, _, browser)), true) = (&found, web) {
            kind = launcher.open_in(*browser, name, forward)?.kind;
        } else if found.is_none() {
            kind = launcher.open(name, forward)?.kind;
            if !matches!(kind, "app" | "url") {
                // A folder or a mail draft shows in a program of its own.
                return Ok(json!({ "via": "launch", "open": kind }));
            }
            for _ in 0..40 {
                std::thread::sleep(OPENING);
                let now = launcher.windows();
                let new = |w: &&(String, String, TargetBinding)| !web && !before.iter().any(|b| b.2 == w.2);
                found = now.iter().find(|w| wanted(w)).or_else(|| now.iter().find(new)).cloned();
                if found.is_some() {
                    break;
                }
            }
        }
        let (exe, _, binding) = found.ok_or("open_not_found")?;
        if !forward {
            launcher.stay_behind(front, binding);
        }
        self.b.capture.refresh();
        let display = privacy::private_display(binding, &self.b.capture.displays(), &self.b.capture.windows())
            .ok_or("open_not_found")?;
        self.move_to(binding, display, &exe);
        Ok(json!({ "via": "launch", "open": kind, "opened_app": exe, "target_app": exe }))
    }

    /// Move a Private session to another app the user chose. From here on only
    /// its windows are captured, read and acted on, as with the first one.
    fn switch_app(&mut self, name: &str) -> Result<Value, String> {
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        let forward = self.cfg.mode == Mode::Drive;
        let Some(launcher) = self.b.launcher.as_mut() else {
            return Err("off_target_app".into());
        };
        let mut found = launcher.find(name).ok();
        let shown = |b: &Backends, t: TargetBinding| privacy::private_display(t, &b.capture.displays(), &b.capture.windows());
        let mut display = found.and_then(|t| shown(&self.b, t));
        if display.is_none() || forward {
            // Not running, minimized, or to be brought to the front.
            let app = name.trim().trim_end_matches(".exe").trim_end_matches(".EXE");
            let opened = self.b.launcher.as_mut().ok_or("off_target_app")?.open(app, forward);
            if display.is_none() {
                opened?;
            }
            for _ in 0..40 {
                if display.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
                found = self.b.launcher.as_mut().and_then(|l| l.find(name).ok());
                self.b.capture.refresh();
                display = found.and_then(|t| shown(&self.b, t));
            }
        }
        let (Some(binding), Some(display)) = (found, display) else {
            return Err("open_not_found".into());
        };
        self.move_to(binding, display, name);
        Ok(json!({ "via": "launch", "open": "app", "opened_app": name, "target_app": name }))
    }

    fn move_to(&mut self, binding: TargetBinding, display: u32, name: &str) {
        self.release_input();
        self.cfg.scope = CaptureScope::Private { display, binding, name: name.to_string() };
        self.b.capture.bind(binding);
        self.guard = FrameGuard::new(&self.cfg.scope);
        // Nothing seen in the other app is a place to act in this one.
        self.frames.clear();
        self.tables.clear();
        self.last_table = None;
        self.field = None;
        self.selected = false;
        self.secure.clear();
    }

    /// Background's select all. None: the line runs as usual.
    fn replace_field(&mut self, c: &WireCommand, line: &Line, target: TargetBinding) -> Option<Result<Value, String>> {
        let editable = |e: &AxElement| matches!(e.role.as_str(), "field" | "combobox");
        if let Line::Press { keys } = line
            && let [m, a] = keys.as_slice()
            && matches!(m.as_str(), "ctrl" | "control")
            && a == "a"
        {
            // Without a field there is nothing it could select: refused as before.
            let any = self.field.is_some() || self.tables.back().is_some_and(|(_, t, _)| t.iter().any(editable));
            self.selected = any;
            return any.then(|| Ok(json!({ "via": "ax-value" })));
        }
        let selected = std::mem::take(&mut self.selected);
        let text = match line {
            Line::Click { x, y, .. } | Line::Double { x, y } => {
                self.field = self.tables.back().and_then(|(_, t, _)| {
                    t.iter()
                        .filter(|e| editable(e) && *x >= e.x && *y >= e.y && *x < e.x + e.w && *y < e.y + e.h)
                        .min_by_key(|e| e.w * e.h)
                        .cloned()
                });
                return None;
            }
            Line::TypeElement { text, .. } if selected => {
                let r = c.element.as_ref()?;
                let (_, t, _) = self.tables.iter().find(|(t, _, _)| *t == r.table)?;
                self.field = t.iter().find(|e| e.n == Some(r.n)).cloned();
                text.clone()
            }
            Line::Type { text } if selected => {
                let Some(field) = self.field.clone() else {
                    return Some(Err("background_shortcut: no field was clicked before ctrl+a".into()));
                };
                return Some(self.type_into(target, &field, text, true));
            }
            Line::Type { text } if !text.contains(['\n', '\t']) => {
                let field = self.field.clone()?;
                return Some(self.type_into(target, &field, text, false));
            }
            Line::Press { keys } if matches!(keys.as_slice(), [k] if k == "delete" || k == "backspace") => {
                if !selected {
                    return None;
                }
                String::new()
            }
            Line::Wait { .. } => {
                self.selected = selected;
                return None;
            }
            // Return, Tab, arrows, another element: the caret is elsewhere now.
            _ => {
                self.field = None;
                return None;
            }
        };
        let Some(field) = self.field.clone() else {
            return Some(Err("background_shortcut: no field was clicked before ctrl+a".into()));
        };
        Some(self.set_field(target, &field, AxAction::Replace(text)))
    }

    /// Text for the field that was clicked: its keys, as from the keyboard,
    /// so the app reacts to them (LibreOffice's name box ignores a value set
    /// from outside). A field the keys did not reach gets its value set.
    fn type_into(
        &mut self,
        target: TargetBinding,
        field: &AxElement,
        text: &str,
        replace: bool,
    ) -> Result<Value, String> {
        if text.contains(['\n', '\t']) || replace && self.set_field(target, field, AxAction::Replace(String::new())).is_err()
        {
            let action = if replace { AxAction::Replace } else { AxAction::Insert };
            return self.set_field(target, field, action(text.to_string()));
        }
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let before = self.find_field(target, field)?.value;
        let line = Line::Type { text: text.to_string() };
        self.check_secure()?;
        let via = self.b.input.post(&plan::plan(&line, &m)?, self.cfg.mode, Some(target))?;
        for ms in [80, 150, 300] {
            std::thread::sleep(Duration::from_millis(ms));
            // Gone or changed: the app took the keys.
            if self.find_field(target, field).map_or(true, |f| f.value != before) {
                return Ok(json!({ "via": via }));
            }
        }
        self.set_field(target, field, AxAction::Insert(text.to_string()))
    }

    /// One number per element for the whole session. Numbered by place, "#46"
    /// was Next on one page and Previous on the following one: models reuse
    /// the number they remember.
    fn number(&mut self, elements: &mut [AxElement], target: TargetBinding) {
        if self.numbered != Some(target) || self.numbers.len() > MAX_NUMBERS {
            self.numbered = Some(target);
            self.numbers.clear();
        }
        let mut seen: HashMap<ElementKey, u32> = HashMap::new();
        // From top to bottom, with what is scrolled out of view: the second
        // "Delete" of a page stays the second after scrolling.
        let mut order: Vec<&mut AxElement> = elements.iter_mut().collect();
        let kind = |e: &AxElement| match e.role.as_str() {
            "text" | "image" => 2,
            _ if e.enabled == Some(false) => 1,
            _ => 0,
        };
        order.sort_by_key(|e| (e.layer.is_none(), kind(e), e.y, e.x));
        for e in order {
            let mut key = (e.role.clone(), e.title.clone(), e.label.clone(), e.placeholder.clone(), e.id.clone(), 0);
            let nth = seen.entry(key.clone()).or_insert(0);
            key.5 = *nth;
            *nth += 1;
            let next = self.numbers.len() as u32 + 1;
            e.n = Some(*self.numbers.entry(key).or_insert(next));
        }
    }

    /// A small button at an editor (bold, a list) pressed right after writing
    /// in it: with a click, as a person does. Pressed through accessibility it
    /// takes the focus, and the text that follows is lost. None: not such a
    /// button, it is pressed as any other.
    fn press_tool(
        &mut self,
        c: &WireCommand,
        n: u32,
        field: &AxElement,
        there: bool,
        target: TargetBinding,
    ) -> Option<Result<Value, String>> {
        let r = c.element.as_ref()?;
        let (_, table, _) = self.tables.iter().find(|(t, _, _)| *t == r.table)?;
        let tool = table.iter().find(|e| e.n == Some(n)).filter(|_| r.n == n)?.clone();
        let m = self.frames.back().map(|(_, m)| *m)?;
        let field = self.find_field(target, field).ok()?;
        if !is_tool_of(&tool, &field) {
            return None;
        }
        let tool = self.find_field(target, &tool).ok().filter(|t| t.enabled != Some(false) && is_tool_of(t, &field))?;
        if !there {
            self.b.ax.caret_to_end(target, &field).ok()?;
            // A web editor drops a space set at the end of its text.
            let kept = field.value.as_deref().is_none_or(|v| v.is_empty() || v.ends_with(char::is_whitespace));
            if self.spaced && !kept {
                let space = plan::plan(&Line::Type { text: " ".into() }, &m).ok()?;
                if let Err(e) = self.check_secure().and_then(|()| self.b.input.post(&space, self.cfg.mode, Some(target))) {
                    return Some(Err(e));
                }
            }
        }
        Some(self.click_middle(target, &tool, &m))
    }

    /// Text where the caret is, in the field written in last. Checked: said to
    /// be typed only when the field shows it, or is gone.
    fn type_on(&mut self, target: TargetBinding, field: &AxElement, text: &str) -> Result<Value, String> {
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let before = self.find_field(target, field).map(|f| f.value);
        self.check_secure()?;
        let events = plan::plan(&Line::Type { text: text.into() }, &m)?;
        let via = self.b.input.post(&events, self.cfg.mode, Some(target))?;
        // A space at the end, or text past what the table holds, does not show.
        let long = matches!(&before, Ok(Some(v)) if v.chars().count() >= 200);
        // The same text over itself with Return changes nothing to see: a
        // spreadsheet's name box, told to go to the cell it is on.
        let same = text.ends_with('\n') && matches!(&before, Ok(Some(v)) if v == text.trim());
        if text.trim().is_empty() || long || same {
            return Ok(json!({ "via": via }));
        }
        for ms in [60, 100, 200, 400, 600] {
            std::thread::sleep(Duration::from_millis(ms));
            let now = self.find_field(target, field).map(|f| f.value);
            if now.is_err() || before.is_err() || now != before {
                return Ok(json!({ "via": via }));
            }
        }
        Err("bad_command: the text did not reach the field: click where it goes, then type".into())
    }

    /// The same field now; an error message above it may have moved it.
    fn find_field(&mut self, target: TargetBinding, field: &AxElement) -> Result<AxElement, String> {
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let now = privacy::element_table(&tree, target, m.frame)
            .0
            .into_iter()
            .filter(|e| {
                (&e.role, &e.title, &e.label, &e.placeholder, &e.id)
                    == (&field.role, &field.title, &field.label, &field.placeholder, &field.id)
            })
            .min_by_key(|e| (e.x - field.x).abs() + (e.y - field.y).abs());
        Ok(now.ok_or("stale_target")?)
    }

    fn set_field(&mut self, target: TargetBinding, field: &AxElement, action: AxAction) -> Result<Value, String> {
        let now = self.find_field(target, field)?;
        if now.enabled == Some(false) {
            return Err("element_disabled".into());
        }
        match (self.b.ax.act(target, &now, &action), action) {
            (Err(e), AxAction::Insert(text)) if e == KEYS_ONLY => self.type_keys(target, &now, &text, false),
            (Err(e), AxAction::Replace(text) | AxAction::Fill(text)) if e == KEYS_ONLY => self.type_keys(target, &now, &text, true),
            (via, _) => Ok(json!({
                "via": via?, "element": { "role": now.role, "title": now.title, "label": now.label }
            })),
        }
    }

    /// Text into a field as from the keyboard: a click in it, to its end, its
    /// old text away if it is replaced, the new one. Checked: the field must
    /// hold it, unless a Return or Tab in it moved on.
    fn type_keys(&mut self, target: TargetBinding, field: &AxElement, text: &str, replace: bool) -> Result<Value, String> {
        const MAX_ERASED: usize = 500;
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let old = field.value.clone().unwrap_or_default();
        let erase = if replace { old.chars().count() } else { 0 };
        if erase > MAX_ERASED {
            return Err("bad_command: the field did not take that text".into());
        }
        let done = self.click_middle(target, field, &m)?;
        let key = |k: &str| plan::plan(&Line::Press { keys: vec![k.into()] }, &m);
        let mut events = key("end")?;
        let back = key("backspace")?;
        for _ in 0..erase {
            events.extend(back.iter().cloned());
        }
        if !text.is_empty() {
            events.extend(plan::plan(&Line::Type { text: text.into() }, &m)?);
        }
        self.check_secure()?;
        self.b.input.post(&events, self.cfg.mode, Some(target))?;
        if text.contains(['\n', '\t']) {
            return Ok(done);
        }
        let want = if replace { text.to_string() } else { format!("{old}{text}") };
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(60));
            // Gone: the app moved on with it.
            if self.find_field(target, field).map_or(true, |f| f.value.unwrap_or_default() == want) {
                return Ok(done);
            }
        }
        Err("bad_command: the field did not take that text".into())
    }

    /// Background: a click posted at the middle of an element.
    fn click_middle(&mut self, target: TargetBinding, e: &AxElement, m: &Mapping) -> Result<Value, String> {
        let (x, y) = (e.x + e.w / 2, e.y + e.h / 2);
        let line = Line::Click { x, y, button: lines::Button::Left, count: 1 };
        let via = self.b.input.post(&plan::plan(&line, m)?, self.cfg.mode, Some(target))?;
        self.clicked = Some(((x, y), *m));
        self.secure_focus = false;
        Ok(json!({ "via": via, "element": { "role": e.role, "title": e.title, "label": e.label } }))
    }

    /// Choose an option as a person does: open the list, move to the option,
    /// Return. For lists that ignore a value set from outside (LibreOffice's
    /// answer with the new one and keep the old). Only what is seen marked is
    /// accepted, and no key goes out unless the list is open: a Return or an
    /// Escape without it would answer the dialog around it.
    fn choose_with_keys(&mut self, target: TargetBinding, list: &AxElement, text: &str) -> Result<Value, String> {
        const REFUSED: &str = "bad_command: the list did not take that text";
        let wanted = |rows: &[AxElement]| {
            named_option(&rows.iter().map(|r| r.title.as_deref().unwrap_or_default()).collect::<Vec<_>>(), text)
        };
        let marked = |e: &AxElement| e.value.as_deref() == Some("selected");
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let before = self.rows(target)?;
        let mut open: Vec<AxElement> = Vec::new();
        // One that can be typed in opens with the arrow at its end; a click in
        // its middle only puts the caret there.
        let arrow = AxElement { x: list.x + (list.w - list.h).max(0), w: list.w.min(list.h), ..list.clone() };
        for spot in [list, &arrow] {
            self.click_middle(target, spot, &m)?;
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(80));
                open = self.rows(target)?;
                open.retain(|r| !before.iter().any(|b| (&b.title, b.x, b.y) == (&r.title, r.x, r.y)));
                if !open.is_empty() {
                    break;
                }
            }
            if !open.is_empty() {
                break;
            }
        }
        if open.is_empty() {
            return Err(REFUSED.into());
        }
        let spot = (open.iter().position(marked), wanted(&open));
        let line = match spot {
            (Some(from), Some(to)) => {
                let key = if to > from { "down" } else { "up" };
                Some((Line::Press { keys: vec![key.into()] }, to.abs_diff(from)))
            }
            // Further down than the list shows: its first letters go there.
            _ => Some((Line::Type { text: text.trim().into() }, 1)),
        };
        if let Some((line, times)) = line {
            self.check_secure()?;
            let events = plan::plan(&line, &m)?;
            for _ in 0..times {
                self.b.input.post(&events, self.cfg.mode, Some(target))?;
            }
        }
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(60));
            open = self.rows(target)?;
            if wanted(&open).is_some_and(|i| marked(&open[i])) {
                let enter = plan::plan(&Line::Press { keys: vec!["return".into()] }, &m)?;
                let via = self.b.input.post(&enter, self.cfg.mode, Some(target))?;
                return Ok(json!({
                    "via": via, "element": { "role": list.role, "title": list.title, "label": list.label }
                }));
            }
        }
        if open.iter().any(|r| !before.iter().any(|b| (&b.title, b.x, b.y) == (&r.title, r.x, r.y))) {
            let close = plan::plan(&Line::Press { keys: vec!["escape".into()] }, &m)?;
            self.b.input.post(&close, self.cfg.mode, Some(target))?;
        }
        Err(REFUSED.into())
    }

    /// The options and list rows on screen now, from top to bottom.
    fn rows(&mut self, target: TargetBinding) -> Result<Vec<AxElement>, String> {
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let mut rows = privacy::element_table(&tree, target, m.frame).0;
        rows.retain(|e| e.role == "row");
        rows.sort_by_key(|e| (e.y, e.x));
        Ok(rows)
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        // The bound target, or (full screen) the app the table listed.
        let listed = self.tables.iter().find(|(t, _, _)| *t == r.table).map(|(_, _, b)| *b);
        let target = match self.binding() {
            Some(b) => b,
            None if self.front_elements_on() => listed.ok_or("stale_target")?,
            None => return Err("no_target_app".into()),
        };
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table, _) = self.tables.iter().find(|(t, _, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let alike = |e: &AxElement| {
            e.role == el.role
                && e.dialog == el.dialog
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
        };
        let same = |e: &AxElement| {
            alike(e)
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        // Pushed along by what is next to it (a calendar's "next" beside the
        // month's name): the only one of its name, then and now, as big as
        // before, in the same dialog and near where it was.
        let moved = |e: &AxElement| {
            let named = [&el.title, &el.label, &el.placeholder].iter().any(|t| t.is_some());
            named
                && alike(e)
                && ((e.w - el.w).abs() <= 1 && (e.h - el.h).abs() <= 1)
                && ((e.x - el.x).abs() <= MOVED && (e.y - el.y).abs() <= MOVED)
                && table.iter().filter(|t| alike(t)).count() == 1
                && now.iter().filter(|t| alike(t)).count() == 1
        };
        let current = now.iter().find(|e| same(e)).or_else(|| now.iter().find(|e| moved(e)));
        let current = current.cloned().ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } if c.fill == Some(true) && current.role != privacy::SECURE_ROLE => {
                AxAction::Fill(text.clone())
            }
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        // A password row: every element line on it would focus it (`type #N`
        // focuses it before the keys), so in Background it is refused here,
        // before the `secure_field` check, whether or not the line carries the
        // yes: the user is never asked for a line that cannot run.
        let secure_row = current.role == privacy::SECURE_ROLE;
        if self.cfg.mode == Mode::Background && secure_row {
            return Err(privacy::SECURE_BACKGROUND_FOCUS.into());
        }
        if self.cfg.mode == Mode::Background
            && current.off != Some(true)
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            // A posted click puts the caret there without taking the foreground.
            if self.cfg.platform.as_deref() == Some("windows") && matches!(current.role.as_str(), "field" | "combobox")
            {
                self.field = Some(current.clone());
                return self.click_middle(target, &current, &m);
            }
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) | AxAction::Replace(_) | AxAction::Fill(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        // Focus moves to this element (or stays where it was if acting fails).
        self.clicked = None;
        let secure = current.role == privacy::SECURE_ROLE;
        if secure && let AxAction::Insert(text) = &action {
            // Never typed into without the user's yes on this line. With it:
            // AX focus, then the keys (a password field's value is never read
            // or set through accessibility).
            if c.confirmed != Some(true) {
                return Err(privacy::SECURE_FIELD.into());
            }
            self.b.ax.act(target, &current, &AxAction::Focus)?;
            self.secure_focus = true;
            let events = plan::plan(&Line::Type { text: text.clone() }, &m)?;
            let via = self.post(&c.cmd_id, &events, Some(target))?;
            return Ok(json!({ "via": via, "element": read_back }));
        }
        let acted = self.b.ax.act(target, &current, &action);
        if acted.is_ok() {
            self.secure_focus = secure;
        }
        let via = match acted {
            Err(e)
                if e == "bad_command: element has no press action"
                    && self.cfg.mode == Mode::Background
                    && self.cfg.platform.as_deref() == Some("windows") =>
            {
                return self.click_middle(target, &current, &m);
            }
            Err(e)
                if e == "bad_command: the list did not take that text"
                    && self.cfg.mode == Mode::Background
                    && self.cfg.platform.as_deref() == Some("windows") =>
            {
                let Line::TypeElement { text, .. } = line else { return Err(e) };
                // One to type in, whose options do not have it ("Find:").
                let inner = |t: &[AxElement]| {
                    let c = &current;
                    t.iter()
                        .find(|e| {
                            e.role == "field"
                                && (e.x >= c.x && e.y >= c.y && e.x + e.w <= c.x + c.w && e.y + e.h <= c.y + c.h)
                        })
                        .cloned()
                };
                return self.choose_with_keys(target, &current, text).or_else(|e| {
                    let tree = self.b.ax.tree(target, m.region, m.frame)?;
                    match inner(&privacy::element_table(&tree, target, m.frame).0) {
                        Some(field) => self.type_keys(target, &field, text, true),
                        None => Err(e),
                    }
                });
            }
            Err(e) if e == KEYS_ONLY => {
                let Line::TypeElement { text, .. } = line else { return Err(e) };
                return self.type_keys(target, &current, text, false);
            }
            other => other?,
        };
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background,
    /// guide or dry-run mode (the user keeps working there; dry-run posts no
    /// input, so there is nothing to take over from). Esc twice applies in
    /// every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        if let UserEventKind::Click { x, y, pid } = e.kind {
            self.user_click(Some((x, y)), pid);
            return Ok(Decision::Ignore);
        }
        if let UserEventKind::Enter { pid } = e.kind {
            self.user_click(None, pid);
            return Ok(Decision::Ignore);
        }
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide | Mode::DryRun);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                NackScope::Escape
            }
        };
        self.nack_all(scope)?;
        Ok(d)
    }

    /// The user pressed something while they show how a process is done: which
    /// control it was, read before the button is let go and the page changes.
    /// Only the bound target's, and nothing when nobody asked lately.
    fn user_click(&mut self, at: Option<(i32, i32)>, pid: u32) {
        const ASKED: Duration = Duration::from_secs(3);
        if !self.watching.is_some_and(|t| t.elapsed() < ASKED) || self.user_clicks.len() >= 50 {
            return;
        }
        let (Some(target), Some(m)) = (self.binding(), self.frames.back().map(|(_, m)| *m)) else { return };
        if pid != target.pid || m.region[2] <= 0.0 || m.region[3] <= 0.0 {
            return;
        }
        let Ok(tree) = self.b.ax.tree(target, m.region, m.frame) else { return };
        let elements = privacy::element_table(&tree, target, m.frame).0;
        let Some((x, y)) = at else {
            self.user_clicks.push(crate::protocol::UserClick { element: None, elements });
            return;
        };
        let px = ((x as f64 - m.region[0]) * m.frame[0] as f64 / m.region[2]) as i64;
        let py = ((y as f64 - m.region[1]) * m.frame[1] as f64 / m.region[3]) as i64;
        let on = |e: &&AxElement| {
            px >= e.x && py >= e.y && px < e.x + e.w && py < e.y + e.h && !matches!(e.role.as_str(), "text" | "image" | "document" | "group")
        };
        if let Some(element) = elements.iter().filter(on).min_by_key(|e| e.w * e.h).cloned() {
            self.user_clicks.push(crate::protocol::UserClick { element: Some(element), elements });
        }
    }

    /// The Stop button: the same as Esc twice (nothing in flight runs,
    /// everything held is let go, the session stays stopped until
    /// [`Client::resume`]).
    pub fn stop_all(&mut self) -> Result<(), String> {
        self.stopped = true;
        self.arbiter.kill.trigger("stopped from the Freefall window");
        self.nack_all(NackScope::Escape)
    }

    fn nack_all(&mut self, scope: NackScope) -> Result<(), String> {
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

/// The frontmost app for a full-screen element table: the topmost visible
/// window on `display` at least 200x150 points (bars and tooltips are
/// smaller) that `own_pid` does not own.
pub fn front_app(windows: &[privacy::WindowInfo], display: [f64; 4], own_pid: u32) -> Option<TargetBinding> {
    let [dx, dy, dw, dh] = display;
    windows
        .iter()
        .find(|w| {
            let [x, y, ww, wh] = w.rect;
            w.on_screen
                && w.owner.pid != own_pid
                && ww >= 200.0
                && wh >= 150.0
                && x < dx + dw
                && x + ww > dx
                && y < dy + dh
                && y + wh > dy
        })
        .map(|w| w.owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}

#[cfg(test)]
mod front_app_tests {
    use super::*;
    use crate::privacy::WindowInfo;

    fn win(pid: u32, rect: [f64; 4]) -> WindowInfo {
        WindowInfo {
            owner: TargetBinding { pid, start_time: 1 },
            rect,
            on_screen: true,
        }
    }

    #[test]
    fn the_front_app_skips_our_own_windows_and_bars() {
        let display = [0.0, 0.0, 1920.0, 1080.0];
        let windows = [
            win(99, [0.0, 0.0, 1920.0, 1080.0]),  // our overlay
            win(5, [0.0, 1032.0, 1920.0, 48.0]),  // the taskbar
            win(7, [2000.0, 0.0, 800.0, 600.0]),  // on another display
            win(8, [100.0, 100.0, 900.0, 700.0]), // the app in front
            win(9, [0.0, 0.0, 1920.0, 1080.0]),
        ];
        assert_eq!(front_app(&windows, display, 99).map(|b| b.pid), Some(8));
        assert_eq!(front_app(&windows[..3], display, 99), None);
    }
}
