//! The window's session (agent.rs) against a scripted brain in memory, with
//! the fake OS backends: consent first, frames only while a task runs, the
//! user's confirmations, the Stop button and quit.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use freefall_client_core::ClientConfig;
use freefall_client_core::agent::{self, Command, Event, Setup};
use freefall_client_core::fakes;
use freefall_client_core::media;
use freefall_client_core::protocol::Mode;
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use serde_json::{Value, json};

const T: Duration = Duration::from_secs(2);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next event the client sent that is not a frame or frame metadata.
    fn next_event(&mut self) -> (String, Value) {
        loop {
            match self.0.recv(T).unwrap().expect("client sent nothing") {
                Incoming::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    let kind = v["type"].as_str().unwrap().to_string();
                    if kind != "media.frame.meta" {
                        return (kind, v["data"].clone());
                    }
                }
                Incoming::Binary(b) => {
                    let (kind, ..) = media::decode(&b).unwrap();
                    if kind != media::MediaKind::ScreenFrame {
                        return ("audio".into(), json!(null));
                    }
                }
                Incoming::Closed => panic!("closed"),
            }
        }
    }
    /// Did the client send any screen frame within `d`?
    fn frame_within(&mut self, d: Duration) -> bool {
        let end = std::time::Instant::now() + d;
        while std::time::Instant::now() < end {
            if let Ok(Some(Incoming::Binary(b))) = self.0.recv(Duration::from_millis(50))
                && media::decode(&b).unwrap().0 == media::MediaKind::ScreenFrame
            {
                return true;
            }
        }
        false
    }
}

fn start(consent_dir: &str) -> (Sender<Command>, Receiver<Event>, Brain, std::thread::JoinHandle<()>) {
    start_with(consent_dir, false)
}

fn start_with(
    consent_dir: &str,
    share_for_tools: bool,
) -> (Sender<Command>, Receiver<Event>, Brain, std::thread::JoinHandle<()>) {
    start_full(consent_dir, share_for_tools, "")
}

fn start_full(
    consent_dir: &str,
    share_for_tools: bool,
    memory: &str,
) -> (Sender<Command>, Receiver<Event>, Brain, std::thread::JoinHandle<()>) {
    start_live(consent_dir, share_for_tools, memory, None)
}

fn start_live(
    consent_dir: &str,
    share_for_tools: bool,
    memory: &str,
    live: Option<&str>,
) -> (Sender<Command>, Receiver<Event>, Brain, std::thread::JoinHandle<()>) {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say(
        "session.created",
        json!({"session": "s_1", "brain": "freefall/0.3", "provider": "openai:gpt-6-luna"}),
    );
    let dir = std::env::temp_dir().join(format!("freefall-agent-{consent_dir}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = Mode::DryRun;
    let setup = Setup {
        brain_url: "ws://127.0.0.1:8765/v1/session".into(),
        cfg,
        consent_path: Some(dir.join("client-consent.json")),
        share_for_tools,
        memory: memory.to_string(),
        live: live.map(str::to_string),
    };
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let backends = fakes::backends(None).0;
        agent::run_on(client_end, setup, backends, Box::new(Vec::new), cmd_rx, move |e| {
            let _ = ev_tx.send(e);
        })
    });
    brain.next_event(); // session.create
    (cmd_tx, ev_rx, brain, worker)
}

#[test]
fn sharing_for_tools_sends_frames_between_tasks_but_never_before_consent() {
    let (cmds, events, mut brain, worker) = start_with("tools", true);
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    assert!(
        !brain.frame_within(Duration::from_millis(300)),
        "no frame before consent"
    );
    cmds.send(Command::Consent(true)).unwrap();
    wait_for(&events, |e| *e == Event::Ready);
    assert!(
        brain.frame_within(Duration::from_millis(1500)),
        "frames with no task, for tools"
    );
    cmds.send(Command::Stop).unwrap();
    wait_for(&events, |e| *e == Event::Stopped);
    // Frames already sent may still be in flight.
    while brain.frame_within(Duration::from_millis(100)) {}
    assert!(
        !brain.frame_within(Duration::from_millis(1500)),
        "Stop stops sharing too"
    );
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}

#[test]
fn live_names_its_company_first_then_watches_until_it_ends() {
    let (cmds, events, mut brain, worker) = start_live("live", false, "", Some("gemini-live:gemini-live-1"));
    let asked = wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    let Event::ConsentNeeded { recipients, .. } = asked else { unreachable!() };
    assert!(recipients.contains(&"OpenAI".to_string()) && recipients.contains(&"Google".to_string()), "{recipients:?}");
    assert!(!brain.frame_within(Duration::from_millis(300)), "no frame before consent");
    cmds.send(Command::Consent(true)).unwrap();
    let (kind, data) = brain.next_event();
    assert_eq!(kind, "live.start");
    assert_eq!(data, json!({"provider": "gemini-live:gemini-live-1", "speak": false}));
    brain.say("live.state", json!({"on": true, "provider": "gemini-live:gemini-live-1", "fps": 1.0}));
    wait_for(&events, |e| *e == Event::Live { on: true, error: None });
    // "Listening" ends a task, never what Live sees.
    brain.say("computer.label.updated", json!({"label": "Listening"}));
    for _ in 0..3 {
        assert!(brain.frame_within(Duration::from_millis(1500)), "the model watches with no task");
    }
    cmds.send(Command::Audio(vec![0; 480])).unwrap();
    assert_eq!(brain.next_event().0, "audio");
    brain.say("live.transcript", json!({"role": "agent", "text": "He", "final": false}));
    brain.say("live.transcript", json!({"role": "agent", "text": "Hecho", "final": true}));
    let said = wait_for(&events, |e| matches!(e, Event::Say { .. }));
    assert_eq!(said, Event::Say { text: "Hecho".into() });
    cmds.send(Command::LiveStop).unwrap();
    assert_eq!(brain.next_event().0, "live.stop");
    while brain.frame_within(Duration::from_millis(100)) {}
    assert!(!brain.frame_within(Duration::from_millis(1500)), "off: nothing is watched");
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}

#[test]
fn stop_ends_live_and_a_live_that_fails_says_why() {
    let (cmds, events, mut brain, worker) = start_live("live-stop", false, "", Some("gemini-live:gemini-live-1"));
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Consent(true)).unwrap();
    assert_eq!(brain.next_event().0, "live.start");
    brain.say("live.state", json!({"on": false, "error": "no Gemini API key"}));
    wait_for(&events, |e| *e == Event::Live { on: false, error: Some("no Gemini API key".into()) });
    brain.say("live.state", json!({"on": true}));
    wait_for(&events, |e| *e == Event::Live { on: true, error: None });
    cmds.send(Command::Stop).unwrap();
    wait_for(&events, |e| *e == Event::Live { on: false, error: None });
    while brain.frame_within(Duration::from_millis(100)) {}
    assert!(!brain.frame_within(Duration::from_millis(1500)));
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}

#[test]
fn memory_goes_after_consent_and_again_when_it_changes() {
    let (cmds, events, mut brain, worker) = start_full("memory", false, "Earlier: opened Notepad");
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Consent(true)).unwrap();
    wait_for(&events, |e| *e == Event::Ready);
    let (kind, data) = brain.next_event();
    assert_eq!(kind, "memory.set");
    assert_eq!(data["text"], "Earlier: opened Notepad");
    cmds.send(Command::Memory("x".repeat(3000))).unwrap();
    let (kind, data) = brain.next_event();
    assert_eq!(kind, "memory.set");
    assert_eq!(data["text"].as_str().unwrap().len(), 2000, "capped like the brain");
    cmds.send(Command::Text("and close it".into())).unwrap();
    assert_eq!(brain.next_event().0, "input.text.append");
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}

#[test]
fn a_request_typed_before_consent_runs_after_it_and_stop_takes_it_back() {
    let (cmds, events, mut brain, worker) = start("held");
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Text("never mind this".into())).unwrap();
    cmds.send(Command::Stop).unwrap();
    cmds.send(Command::Text("open settings".into())).unwrap();
    assert!(
        !brain.frame_within(Duration::from_millis(300)),
        "no frame before consent"
    );
    cmds.send(Command::Consent(true)).unwrap();
    let data = loop {
        let (kind, data) = brain.next_event();
        if kind == "input.text.append" {
            break data;
        }
    };
    assert_eq!(data["text"], "open settings");
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}

fn wait_for(events: &Receiver<Event>, want: impl Fn(&Event) -> bool) -> Event {
    loop {
        let e = events.recv_timeout(T).expect("no such event");
        if want(&e) {
            return e;
        }
    }
}

#[test]
fn consent_first_then_frames_only_while_a_task_runs() {
    let (cmds, events, mut brain, worker) = start("consent");
    let Event::ConsentNeeded { question, recipients } = wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }))
    else {
        unreachable!()
    };
    assert!(question.contains("OpenAI"), "{question}");
    assert!(!question.contains("Press Enter"));
    assert!(!recipients.is_empty());
    assert!(
        !brain.frame_within(Duration::from_millis(300)),
        "no frame before consent"
    );
    cmds.send(Command::Consent(true)).unwrap();
    wait_for(&events, |e| *e == Event::Ready);
    assert!(
        !brain.frame_within(Duration::from_millis(300)),
        "no frame between tasks"
    );

    cmds.send(Command::Text("open settings".into())).unwrap();
    assert_eq!(brain.next_event().0, "input.text.append");
    brain.say(
        "task.updated",
        json!({"task_id": 1, "state": "active", "title": "open settings"}),
    );
    wait_for(&events, |e| matches!(e, Event::Task { state, .. } if state == "active"));
    assert!(
        brain.frame_within(Duration::from_millis(1500)),
        "frames while the task runs"
    );

    brain.say(
        "computer.commands",
        json!({"cmds": [{"cmd_id": "c1", "line": "click 10 20", "mode": "dry-run", "target": {"x": 10, "y": 20}}]}),
    );
    let planned = wait_for(&events, |e| matches!(e, Event::Planned { .. }));
    assert_eq!(
        planned,
        Event::Planned {
            cmd_id: "c1".into(),
            line: "click 10 20".into(),
            // The fake frame shows its display 1:1: the pixel's center.
            x: Some(10.5),
            y: Some(20.5)
        }
    );
    wait_for(&events, |e| matches!(e, Event::Result { cmd_id, .. } if cmd_id == "c1"));

    brain.say(
        "task.updated",
        json!({"task_id": 1, "state": "done", "title": "open settings"}),
    );
    wait_for(&events, |e| matches!(e, Event::Task { state, .. } if state == "done"));
    // Drain the frames sent before "done" arrived.
    while brain.frame_within(Duration::from_millis(100)) {}
    assert!(
        !brain.frame_within(Duration::from_millis(1500)),
        "no frame once the task is done"
    );

    cmds.send(Command::Quit).unwrap();
    wait_for(&events, |e| *e == Event::Ended { reason: None });
    worker.join().unwrap();
}

#[test]
fn a_no_to_consent_ends_without_a_frame() {
    let (cmds, events, mut brain, worker) = start("refused");
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Consent(false)).unwrap();
    let Event::Ended { reason } = wait_for(&events, |e| matches!(e, Event::Ended { .. })) else {
        unreachable!()
    };
    assert!(reason.unwrap().contains("did not accept"));
    assert!(!brain.frame_within(Duration::from_millis(200)));
    worker.join().unwrap();
}

#[test]
fn the_user_answers_confirmations_and_stop_stops() {
    let (cmds, events, mut brain, worker) = start("confirm");
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Consent(true)).unwrap();
    wait_for(&events, |e| *e == Event::Ready);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "summary": "press return (send)", "countdown_s": 30}),
    );
    let Event::Confirm { id, summary, .. } = wait_for(&events, |e| matches!(e, Event::Confirm { .. })) else {
        unreachable!()
    };
    assert_eq!((id.as_str(), summary.as_str()), ("k1", "press return (send)"));
    cmds.send(Command::Confirm {
        id: "k1".into(),
        approved: true,
        always: true, // not offered by the brain: it stays here
    })
    .unwrap();
    assert_eq!(
        brain.next_event(),
        (
            "confirm.reply".to_string(),
            json!({"confirm_id": "k1", "approved": true})
        )
    );

    cmds.send(Command::Stop).unwrap();
    assert_eq!(brain.next_event().0, "computer.input.nack");
    wait_for(&events, |e| *e == Event::Stopped);
    // A new request clears the stop.
    cmds.send(Command::Text("again".into())).unwrap();
    assert_eq!(brain.next_event().0, "input.text.append");
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}

#[test]
fn consent_is_asked_once_per_set_of_recipients() {
    let (cmds, events, _brain, worker) = start("once");
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Consent(true)).unwrap();
    wait_for(&events, |e| *e == Event::Ready);
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
    // Same directory name: start() clears it, so reuse it by hand.
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say(
        "session.created",
        json!({"session": "s_2", "brain": "freefall/0.3", "provider": "openai:gpt-6-luna"}),
    );
    let dir = std::env::temp_dir().join(format!("freefall-agent-once-{}", std::process::id()));
    let setup = Setup {
        brain_url: "ws://127.0.0.1:8765/v1/session".into(),
        cfg: ClientConfig::new("freefall-windows/0.3"),
        consent_path: Some(dir.join("client-consent.json")),
        share_for_tools: false,
        memory: String::new(),
        live: None,
    };
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    let w = std::thread::spawn(move || {
        agent::run_on(
            client_end,
            setup,
            fakes::backends(None).0,
            Box::new(Vec::new),
            cmd_rx,
            move |e| {
                let _ = ev_tx.send(e);
            },
        )
    });
    let first = wait_for(&ev_rx, |e| matches!(e, Event::ConsentNeeded { .. } | Event::Ready));
    assert_eq!(first, Event::Ready, "accepted before: not asked again");
    cmd_tx.send(Command::Quit).unwrap();
    w.join().unwrap();
}

#[test]
fn going_on_takes_up_the_stopped_task_and_only_a_finished_one_is_asked_again() {
    let (cmds, events, mut brain, worker) = start("goon");
    wait_for(&events, |e| matches!(e, Event::ConsentNeeded { .. }));
    cmds.send(Command::Consent(true)).unwrap();
    wait_for(&events, |e| matches!(e, Event::Ready));
    cmds.send(Command::Text("save the form".into())).unwrap();
    assert_eq!(brain.next_event().0, "input.text.append");
    let task = |state: &str| json!({"task_id": 7, "state": state, "title": "save the form"});
    brain.say("task.updated", task("active"));
    brain.say("task.updated", task("stopped"));
    wait_for(&events, |e| matches!(e, Event::Task { state, .. } if state == "stopped"));
    cmds.send(Command::GoOn("go on".into())).unwrap();
    assert_eq!(brain.next_event(), ("task.activate".into(), json!({"task_id": 7})));
    brain.say("task.updated", task("done"));
    wait_for(&events, |e| matches!(e, Event::Task { state, .. } if state == "done"));
    cmds.send(Command::GoOn("go on".into())).unwrap();
    assert_eq!(brain.next_event().0, "input.text.append");
    cmds.send(Command::Quit).unwrap();
    worker.join().unwrap();
}
