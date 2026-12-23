//! A session that stays open for a window: the app sends requests (typed or
//! spoken), the Stop button and the user's answers to confirmations; the
//! session sends back what the brain plans and what ran.
//!
//! The command-line runner (`runner.rs`) runs one request and exits. A UI
//! keeps one session per mode and target instead, as the Mac app does, and
//! captures only while a task is running: nothing is sent between tasks.
//!
//! Consent comes first, as on the command line: once the brain names the
//! services that will receive the screen, [`Event::ConsentNeeded`] asks
//! (unless every one was accepted before), and no frame is captured until
//! the app answers with [`Command::Consent`]`(true)`.

use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::backend::Backends;
use crate::consent;
use crate::disclosure;
use crate::protocol::{BrainEvent, Mode, brain::Speaker};
use crate::safety::ConfirmPolicy;
use crate::session::{Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};

/// What the app asks of the session.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// The user's answer to [`Event::ConsentNeeded`].
    Consent(bool),
    /// A typed request.
    Text(String),
    /// Go on with the task that stopped; with none here, ask for the text.
    GoOn(String),
    /// Push to talk: PCM16, 24 kHz, mono, little endian.
    Audio(Vec<u8>),
    /// Push to talk released, with the pointer in global pixels.
    AudioEnd(Option<(f64, f64)>),
    /// The Stop button: the same as Esc twice.
    Stop,
    /// The user's answer to [`Event::Confirm`].
    Confirm { id: String, approved: bool, always: bool },
    /// The user's memory (earlier tasks, preferences) for the planner:
    /// `memory.set`. Empty: memory off, and the brain forgets this session's
    /// earlier tasks too.
    Memory(String),
    /// Another chat: its memory, and the brain drops the earlier tasks of
    /// this session (they belong to the chat before).
    MemoryReset(String),
    /// End Live mode; the session stays open.
    LiveStop,
    /// Close the session.
    Quit,
}

/// What the session tells the app. Serialized for a web UI as
/// `{"kind": "...", ...}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// The session is open.
    Connected {
        brain: String,
        provider: Option<String>,
        stt: Option<String>,
        /// One plain line: who receives the screen, text and audio.
        disclosure: String,
        mode: Mode,
    },
    /// Ask the user before the first frame. `question` names the recipients.
    ConsentNeeded { question: String, recipients: Vec<String> },
    /// Consent is settled (now or on an earlier run); requests may go.
    Ready,
    /// What the agent is doing ("Thinking", "Paused", "Listening" ...).
    Label { label: String, detail: Option<String> },
    /// What the user said, as understood so far; `last`: the whole request.
    Heard { text: String, last: bool },
    /// A reply to show (and speak, when spoken replies are on).
    Say { text: String },
    /// A command line the brain planned, with where it acts on the screen
    /// (global pixels), if anywhere.
    Planned {
        cmd_id: String,
        line: String,
        x: Option<f64>,
        y: Option<f64>,
    },
    /// A drawing for the overlay, in global pixels (an `answer` is for the
    /// panel).
    Draw { drawing: crate::drawing::Drawing },
    /// The result of a planned command.
    Result {
        cmd_id: String,
        ok: bool,
        error: Option<String>,
    },
    /// A confirmation for the user: answer with [`Command::Confirm`].
    Confirm {
        id: String,
        summary: String,
        countdown_s: f64,
        /// The button and app "always allow" would cover, if it may.
        always: Option<(String, String)>,
        /// Asked before the task starts: the kinds of step it will need
        /// (`send`, `delete`, `login`, `close`). Empty: one step.
        ahead: Vec<String>,
        /// A yes covers the next steps of this kind until the task ends.
        rest: bool,
        /// The app says yes by itself after a few seconds in sight, unless
        /// the user cancels.
        auto: bool,
    },
    /// Live mode came on (the microphone may open now), or is off; `error`
    /// says why when nobody turned it off.
    Live { on: bool, error: Option<String> },
    /// A task changed (`active`, `done`, `stopped` ...).
    Task { state: String, title: String },
    /// An error the brain reported.
    Error { code: String, message: String },
    /// Esc twice or the Stop button stopped everything.
    Stopped,
    /// A local note for the log view (never sent anywhere).
    Log { line: String },
    /// The session ended; `reason` is None when the app closed it.
    Ended { reason: Option<String> },
}

/// How to open the session.
pub struct Setup {
    pub brain_url: String,
    pub cfg: ClientConfig,
    /// Where accepted recipients are kept (`~/.freefall/client-consent.json`).
    pub consent_path: Option<std::path::PathBuf>,
    /// Frames go between tasks too, a second apart, so tools over MCP (a task
    /// Claude Code starts, freefall_observe) find a fresh screen. Off: frames
    /// go only while one of this window's tasks runs.
    pub share_for_tools: bool,
    /// Sent as `memory.set` once the session is open (see [`Command::Memory`]).
    /// The brain keeps follow-ups within the session only while it is set.
    pub memory: String,
    /// Start Live mode with this model (`gemini-live:...`) once the session is
    /// open. Its company is named in the consent question like the others.
    pub live: Option<String>,
}

/// How often a frame goes while a task runs (the command line uses the same).
const FRAME_EVERY: Duration = Duration::from_secs(1);
/// Right after an action the screen changes: frames come faster for a moment,
/// so the next step is planned on what the action did and not on the picture
/// from before it.
const FRAME_EVERY_AFTER_ACTION: Duration = Duration::from_millis(250);
const AFTER_ACTION: Duration = Duration::from_secs(2);
/// Frames keep going this long after the last request even before the brain
/// says a task started, so the planner sees the screen it plans on.
const WARM: Duration = Duration::from_secs(3);

/// Open the session and serve the app until [`Command::Quit`], the brain
/// closes it, or an error. `emit` gets every [`Event`]; the last is
/// [`Event::Ended`].
pub fn run(
    setup: Setup,
    backends: Backends,
    monitor: UserMonitor,
    commands: Receiver<Command>,
    mut emit: impl FnMut(Event),
) {
    let reason = match serve(setup, backends, monitor, &commands, &mut emit) {
        Ok(()) => None,
        Err(e) => Some(e),
    };
    emit(Event::Ended { reason });
}

fn serve(
    setup: Setup,
    backends: Backends,
    monitor: UserMonitor,
    commands: &Receiver<Command>,
    emit: &mut impl FnMut(Event),
) -> Result<(), String> {
    let t = WsTransport::connect(&setup.brain_url, Duration::from_secs(5))?;
    serve_on(t, setup, backends, monitor, commands, emit)
}

/// [`run`] over a given transport (tests use an in-memory brain).
pub fn run_on<T: Transport>(
    t: T,
    setup: Setup,
    backends: Backends,
    monitor: UserMonitor,
    commands: Receiver<Command>,
    mut emit: impl FnMut(Event),
) {
    let reason = serve_on(t, setup, backends, monitor, &commands, &mut emit).err();
    emit(Event::Ended { reason });
}

fn serve_on<T: Transport>(
    t: T,
    mut setup: Setup,
    backends: Backends,
    monitor: UserMonitor,
    commands: &Receiver<Command>,
    emit: &mut impl FnMut(Event),
) -> Result<(), String> {
    setup.cfg.confirm = ConfirmPolicy::Ask;
    let mut c = Client::new(setup.cfg, t, backends);
    c.set_user_monitor(monitor);
    let created = c.start(Duration::from_secs(10))?;
    let mut recipients = disclosure::recipients(&created, &disclosure::env_base_url);
    recipients.extend(disclosure::brain_recipient(&setup.brain_url));
    if let Some(to) = setup.live.as_deref().and_then(|l| disclosure::recipient(l, &disclosure::env_base_url))
        && !recipients.contains(&to)
    {
        recipients.push(to);
    }
    emit(Event::Connected {
        brain: created.brain.clone(),
        provider: created.provider.clone(),
        stt: created.stt.clone(),
        disclosure: disclosure::line(&created, &disclosure::env_base_url),
        mode: c.cfg.mode,
    });
    let Some(held) = settle_consent(setup.consent_path, &recipients, commands, emit)? else {
        return Ok(());
    };
    emit(Event::Ready);
    let mut session = Session::new(c);
    session.always = setup.share_for_tools;
    if !setup.memory.trim().is_empty() {
        session.c.set_memory(&setup.memory)?;
    }
    if let Some(provider) = &setup.live {
        // The model starts with a picture of the screen, not with nothing.
        session.c.capture_once()?;
        session.last_frame = Some(Instant::now());
        session.c.start_live(provider)?;
    }
    for cmd in held {
        session.command(cmd, emit)?;
    }
    session.serve(commands, emit)
}

/// Ask once per new set of recipients, as the command line does. None when
/// the app quit; else what the user asked meanwhile, to run now that they
/// agreed (it used to be dropped, and the app waited for an answer forever).
fn settle_consent(
    path: Option<std::path::PathBuf>,
    recipients: &[String],
    commands: &Receiver<Command>,
    emit: &mut impl FnMut(Event),
) -> Result<Option<Vec<Command>>, String> {
    let mut held = Vec::new();
    // The gate's question goes to the app; its answer comes back as a command.
    let (ask_tx, ask_rx) = std::sync::mpsc::channel::<String>();
    let (answer_tx, answer_rx) = std::sync::mpsc::channel::<Option<String>>();
    let names = recipients.to_vec();
    // The gate is built on its own thread (its question box is not Send).
    let worker = std::thread::spawn(move || {
        let mut gate = consent::Gate::new(
            path,
            false,
            Box::new(move |question| {
                ask_tx.send(question.to_string()).ok()?;
                answer_rx.recv().ok().flatten()
            }),
        );
        gate.check(&names, &mut |_| {})
    });
    loop {
        if worker.is_finished() {
            return worker
                .join()
                .map_err(|_| "the consent check failed".to_string())?
                .map(|()| Some(held));
        }
        if let Ok(question) = ask_rx.try_recv() {
            emit(Event::ConsentNeeded {
                question: plain_question(&question),
                recipients: recipients.to_vec(),
            });
        }
        match commands.recv_timeout(Duration::from_millis(50)) {
            Ok(Command::Consent(yes)) => {
                let _ = answer_tx.send(Some(if yes { "y".into() } else { "n".into() }));
            }
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => {
                let _ = answer_tx.send(None);
                let _ = worker.join();
                return Ok(None);
            }
            // Stop also takes back what was asked and has not started.
            Ok(Command::Stop) => held.retain(|c| matches!(c, Command::Memory(_) | Command::MemoryReset(_))),
            Ok(
                cmd @ (Command::Text(_)
                | Command::Audio(_)
                | Command::AudioEnd(_)
                | Command::Memory(_)
                | Command::MemoryReset(_)),
            ) => held.push(cmd),
            Ok(other) => emit(Event::Log {
                line: format!("ignored before consent: {}", command_name(&other)),
            }),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The terminal question without its "Press Enter" instructions: the app
/// shows buttons.
fn plain_question(q: &str) -> String {
    match q.find(" Press Enter") {
        Some(i) => q[..i].to_string(),
        None => q.to_string(),
    }
}

fn command_name(c: &Command) -> &'static str {
    match c {
        Command::Consent(_) => "consent",
        Command::Text(_) | Command::GoOn(_) => "a request",
        Command::Audio(_) | Command::AudioEnd(_) => "push to talk",
        Command::Stop => "stop",
        Command::Confirm { .. } => "a confirmation",
        Command::Memory(_) | Command::MemoryReset(_) => "memory",
        Command::LiveStop => "Live off",
        Command::Quit => "quit",
    }
}

/// The open session after consent.
struct Session<T: Transport> {
    c: Client<T>,
    /// A task is running (or a request was just sent): frames go.
    busy: bool,
    /// Live mode is on: the model watches the screen until it ends.
    live: bool,
    /// Share the screen between tasks too (Setup::share_for_tools).
    always: bool,
    warm_until: Option<Instant>,
    last_frame: Option<Instant>,
    /// When the last command ran, seen by the number of results.
    acted: Option<Instant>,
    results_at_frame: usize,
    results_seen: usize,
    confirms_seen: usize,
    was_stopped: bool,
    /// The last task, while it is not done.
    halted: Option<Value>,
}

impl<T: Transport> Session<T> {
    fn new(c: Client<T>) -> Self {
        Session {
            c,
            busy: false,
            live: false,
            always: false,
            warm_until: None,
            last_frame: None,
            acted: None,
            results_at_frame: 0,
            results_seen: 0,
            confirms_seen: 0,
            was_stopped: false,
            halted: None,
        }
    }

    fn serve(mut self, commands: &Receiver<Command>, emit: &mut impl FnMut(Event)) -> Result<(), String> {
        loop {
            loop {
                match commands.try_recv() {
                    Ok(Command::Quit) | Err(TryRecvError::Disconnected) => {
                        self.c.release_input();
                        return Ok(());
                    }
                    Ok(cmd) => self.command(cmd, emit)?,
                    Err(TryRecvError::Empty) => break,
                }
            }
            self.c.poll_user()?;
            let event = self.c.pump(Duration::from_millis(50))?;
            if let Some(event) = event {
                self.event(event, emit);
            }
            self.flush(emit);
            self.capture(emit)?;
        }
    }

    /// The task ended: no frame goes until the next request.
    fn idle(&mut self) {
        self.busy = false;
        self.warm_until = None;
    }

    fn start_request(&mut self) {
        if self.c.stopped() {
            self.c.resume();
            self.was_stopped = false;
        }
        self.busy = true;
        self.warm_until = Some(Instant::now() + WARM);
    }

    fn command(&mut self, cmd: Command, emit: &mut impl FnMut(Event)) -> Result<(), String> {
        match cmd {
            Command::Memory(text) => self.c.set_memory(&text)?,
            Command::MemoryReset(text) => self.c.reset_memory(&text)?,
            Command::Text(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return Ok(());
                }
                self.start_request();
                // The planner needs the screen the request is about.
                self.c.capture_once()?;
                self.last_frame = Some(Instant::now());
                self.c.send_text(text)?;
            }
            Command::GoOn(text) => {
                let Some(id) = self.halted.clone() else { return self.command(Command::Text(text), emit) };
                self.start_request();
                self.c.capture_once()?;
                self.last_frame = Some(Instant::now());
                self.c.resume_task(&id)?;
            }
            Command::Audio(pcm) => {
                if self.c.stopped() {
                    self.c.resume();
                    self.was_stopped = false;
                }
                self.c.send_audio(&pcm)?;
            }
            Command::AudioEnd(pointer) => {
                self.start_request();
                self.c.capture_once()?;
                self.last_frame = Some(Instant::now());
                self.c.end_audio(pointer)?;
            }
            Command::Stop => {
                self.c.stop_all()?;
            }
            Command::Confirm { id, approved, always } => {
                if let Err(e) = self.c.reply_confirm(&id, approved, always) {
                    emit(Event::Log { line: e });
                }
            }
            Command::LiveStop => {
                self.live = false;
                self.c.stop_live()?;
            }
            Command::Consent(_) => {}
            Command::Quit => unreachable!("handled by serve"),
        }
        Ok(())
    }

    fn event(&mut self, event: BrainEvent, emit: &mut impl FnMut(Event)) {
        match event {
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    self.idle();
                }
                emit(Event::Label {
                    label: l.label,
                    detail: l.detail,
                });
            }
            BrainEvent::Transcript(t) if t.role == Speaker::User => emit(Event::Heard {
                text: t.text,
                last: t.is_final == Some(true),
            }),
            // What the live model answered, once it finished saying it.
            BrainEvent::Transcript(t) if t.is_final == Some(true) => emit(Event::Say { text: t.text }),
            BrainEvent::Live(l) => {
                self.live = l.on;
                emit(Event::Live { on: l.on, error: l.error });
            }
            BrainEvent::Say(s) => emit(Event::Say { text: s.text }),
            BrainEvent::Commands(cmds) => {
                for w in cmds.cmds {
                    // Frame pixels to screen pixels, for the companion.
                    let at = w.target.and_then(|t| self.c.to_screen(w.frame_seq.or(w.seq), t.x, t.y));
                    emit(Event::Planned {
                        cmd_id: w.cmd_id,
                        line: w.line,
                        x: at.map(|p| p.0),
                        y: at.map(|p| p.1),
                    });
                }
            }
            BrainEvent::TaskUpdated(t) => {
                self.halted = (t.state != "done" && t.state != "dismissed").then(|| t.task_id.clone());
                match t.state.as_str() {
                    "done" | "stopped" | "failed" | "dismissed" => self.idle(),
                    _ => self.busy = true,
                }
                emit(Event::Task {
                    state: t.state,
                    title: t.title,
                });
            }
            BrainEvent::Error(e) => emit(Event::Error {
                code: e.code,
                message: e.message,
            }),
            // Kept by the client (pending_confirms) and sent by flush.
            BrainEvent::ConfirmRequest(_)
            | BrainEvent::SessionCreated(_)
            | BrainEvent::AxQuery(_)
            | BrainEvent::Transcript(_)
            | BrainEvent::Other(_) => {}
        }
    }

    /// Results, confirmations and a stop the client recorded since last time.
    fn flush(&mut self, emit: &mut impl FnMut(Event)) {
        for r in &self.c.results[self.results_seen..] {
            emit(Event::Result {
                cmd_id: r.cmd_id.clone(),
                ok: r.ok,
                error: r.error.clone(),
            });
        }
        self.results_seen = self.c.results.len();
        for drawing in self.c.drawn.drain(..) {
            emit(Event::Draw { drawing });
        }
        // pending_confirms shrinks when answered: announce only new ones.
        let pending = &self.c.pending_confirms;
        if pending.len() > self.confirms_seen {
            for r in &pending[self.confirms_seen..] {
                emit(Event::Confirm {
                    id: r.confirm_id.clone(),
                    summary: r.summary.clone(),
                    countdown_s: r.countdown_s,
                    always: r.always.as_ref().map(|a| (a.name.clone(), a.app.clone())),
                    ahead: r.ahead.clone().unwrap_or_default(),
                    rest: r.rest == Some(true),
                    auto: r.auto == Some(true),
                });
            }
        }
        self.confirms_seen = pending.len();
        for line in self.c.log.drain(..) {
            emit(Event::Log { line });
        }
        if self.c.stopped() && !self.was_stopped {
            self.was_stopped = true;
            // The brain ends Live on Esc twice; the screen stops going now.
            if std::mem::take(&mut self.live) {
                emit(Event::Live { on: false, error: None });
            }
            self.idle();
            emit(Event::Stopped);
        }
    }

    /// A frame a second while a task runs; none between tasks, unless the
    /// screen is shared for tools.
    fn capture(&mut self, emit: &mut impl FnMut(Event)) -> Result<(), String> {
        let warm = self.warm_until.is_some_and(|t| Instant::now() < t);
        if !(self.always || self.live || self.busy || warm) || self.c.stopped() {
            return Ok(());
        }
        if self.c.results.len() != self.results_at_frame {
            self.results_at_frame = self.c.results.len();
            self.acted = Some(Instant::now());
        }
        let every = if self.acted.is_some_and(|t| t.elapsed() < AFTER_ACTION) {
            FRAME_EVERY_AFTER_ACTION
        } else {
            FRAME_EVERY
        };
        if self.last_frame.is_some_and(|t| t.elapsed() < every) {
            return Ok(());
        }
        self.c.capture_once()?;
        self.last_frame = Some(Instant::now());
        for line in self.c.log.drain(..) {
            emit(Event::Log { line });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_gets_the_question_without_terminal_instructions() {
        let q = "Freefall sends your screen ... to OpenAI, while this run lasts. No screen is sent before you \
                 accept. Press Enter to accept, or type n and Enter to stop: ";
        let plain = plain_question(q);
        assert!(plain.ends_with("before you accept."), "{plain}");
        assert_eq!(plain_question("no instructions"), "no instructions");
    }

    #[test]
    fn events_serialize_with_a_kind_for_the_web_ui() {
        let v = serde_json::to_value(Event::Confirm {
            id: "k1".into(),
            summary: "send".into(),
            countdown_s: 10.0,
            always: None,
            ahead: Vec::new(),
            rest: false,
            auto: false,
        })
        .unwrap();
        assert_eq!(v["kind"], "confirm");
        assert_eq!(v["id"], "k1");
        let v = serde_json::to_value(Event::Ended { reason: None }).unwrap();
        assert_eq!(v["kind"], "ended");
    }
}
