//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::{Duration, Instant};

use freefall_client_core::backend::{AxAction, Input};
use freefall_client_core::fakes::{self, FakeHandles};
use freefall_client_core::media;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{self, AxNode, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "ts": ts, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    session_of(mode, private, |_, _| {})
}

fn session_of(
    mode: Mode,
    private: bool,
    change: impl FnOnce(&mut ClientConfig, &mut freefall_client_core::backend::Backends),
) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    change(&mut cfg, &mut backends);
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode {
        role: "button".into(),
        title: Some(title.into()),
        enabled,
        owner: Some(APP),
        rect,
        ..Default::default()
    }
}

#[test]
fn frames_say_they_were_captured_after_the_inputs_before_them() {
    // The brain's settle counts a frame captured after a command's `at` as
    // showing that command, even when the frame beats the acknowledgement.
    let (mut c, mut brain, _h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let first = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"}]),
    );
    let at = r[0]["at"].as_f64().unwrap();
    assert!(first <= at);
    std::thread::sleep(Duration::from_millis(2));
    assert!(c.capture_once().unwrap());
    let ts = brain.expect("media")["ts"].as_f64().unwrap();
    let captured = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    assert!(at < captured && captured <= ts, "{at} < {captured} <= {ts}");
}

#[test]
fn full_screen_follows_the_window_in_use_to_the_other_screen() {
    let work = std::rc::Rc::new(std::cell::RefCell::new(None));
    let seen = work.clone();
    let (mut c, mut brain, h) = session_of(Mode::Drive, false, move |cfg, b| {
        cfg.drive_consent = true;
        let mut capture = fakes::FakeCapture::new();
        // A bigger screen on the left, a little higher.
        capture.second =
            Some(DisplayInfo { id: 2, width_pt: 1920.0, height_pt: 1080.0, scale: 1.0, origin: [-1920.0, -86.0] });
        capture.work = seen;
        b.capture = Box::new(capture);
    });
    let mut meta = |c: &mut Client<MemTransport>| {
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect(ev::FRAME_META)
    };
    let m = meta(&mut c);
    assert_eq!((&m["display"], &m["screens"]), (&json!(1), &json!([{"side": "left", "app": "app2"}])));
    *work.borrow_mut() = Some(WindowInfo { owner: APP, rect: [-1800.0, 0.0, 900.0, 700.0], on_screen: true });
    let m = meta(&mut c);
    assert_eq!((&m["display"], &m["screens"]), (&json!(2), &json!([{"side": "right", "app": "app1"}])));
    // Nothing says where the user works now: it stays.
    *work.borrow_mut() = None;
    assert_eq!(meta(&mut c)["display"], 2);
    // A click in that picture lands on that screen, left of the first one.
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "click 640 400", "frame_seq": 3}]));
    assert_eq!(r[0]["ok"], true, "{r:?}");
    let posted = format!("{:?}", h.posted.borrow());
    assert!(posted.contains("x: -959."), "{posted}");
}

#[test]
fn the_model_can_look_at_the_other_screen_until_the_user_works_elsewhere() {
    let work = std::rc::Rc::new(std::cell::RefCell::new(None));
    let seen = work.clone();
    let (mut c, mut brain, h) = session_of(Mode::Drive, false, move |cfg, b| {
        cfg.drive_consent = true;
        b.launcher = Some(Box::new(FindsOther));
        let mut capture = fakes::FakeCapture::new();
        capture.second =
            Some(DisplayInfo { id: 2, width_pt: 1920.0, height_pt: 1080.0, scale: 1.0, origin: [-1920.0, 0.0] });
        capture.work = seen;
        b.capture = Box::new(capture);
    });
    let at = |x: f64| Some(WindowInfo { owner: APP, rect: [x, 100.0, 900.0, 600.0], on_screen: true });
    *work.borrow_mut() = at(100.0);
    let shown = |c: &mut Client<MemTransport>, brain: &mut Brain| {
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect(ev::FRAME_META)["display"].clone()
    };
    let open = |side: &str, id: &str| json!([{"cmd_id": id, "line": format!("open \"screen {side}\""), "frame_seq": 1}]);
    assert_eq!(shown(&mut c, &mut brain), 1);
    let r = command(&mut brain, &mut c, open("left", "c1"));
    assert_eq!(r[0]["observed"]["open"], "screen", "{r:?}");
    assert_eq!((shown(&mut c, &mut brain), shown(&mut c, &mut brain)), (json!(2), json!(2)), "it stays there");
    assert!(h.posted.borrow().is_empty(), "looking touches nothing");
    // Another window in use: the picture follows it again.
    *work.borrow_mut() = at(200.0);
    assert_eq!(shown(&mut c, &mut brain), 1);
    let r = command(&mut brain, &mut c, open("right", "c2"));
    assert_eq!(r[0]["error"], "open_not_found", "no screen there");
}

#[test]
fn commands_inherit_the_batch_frame_unless_they_name_their_own() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], 1);
    brain.expect(ev::FRAME_META);
    let mut send = |batch| {
        brain.say(ev::COMMANDS, batch);
        c.pump(T).unwrap();
        brain.expect(ev::COMMAND_RESULTS)["results"].take()
    };

    let results = send(json!({"frame_seq": 1, "cmds": [
        {"cmd_id": "batch", "line": "click 10 20"},
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 99},
        {"cmd_id": "own", "line": "click 10 20", "frame_seq": 0, "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true, "{results}");
    assert_eq!(results[0]["observed"]["planned"][0], "mouse_move 10.5 20.5");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[2]["error"], "no_frame_mapping");

    let results = send(json!({"frame_seq": 99, "cmds": [
        {"cmd_id": "override", "line": "click 10 20", "frame_seq": 1},
        {"cmd_id": "unavailable", "line": "click 10 20", "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");

    let results = send(json!({"cmds": [
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 1},
        {"cmd_id": "missing", "line": "click 10 20"}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        r[0]["observed"]["planned"],
        json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"])
    );
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_never_read_other_apps() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "q1", "app": null, "elements": []})
    );
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([
        button("Search", [600, 300, 80, 30], true),
        button("Later", [100, 100, 80, 30], false),
    ]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
            {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]),
    );
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn what_is_scrolled_out_of_view_comes_last_and_keeps_its_number_when_scrolled_in() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let row = |y: i64, off: bool| AxNode { off, ..button("Archive", [100, y, 80, 30], true) };
    let secret = AxNode { secure: true, off: true, ..button("Password", [100, 2000, 80, 30], true) };
    h.tree.borrow_mut().extend([row(100, false), row(900, true), button("Far", [100, 3000, 80, 30], true), secret]);
    assert!(c.capture_once().unwrap());
    let said = |brain: &mut Brain| {
        brain.expect("media");
        brain.expect("media.frame.meta");
        brain.expect("ax.elements")["elements"].as_array().unwrap().clone()
    };
    let first = said(&mut brain);
    let short = |e: &Value| (e["n"].as_u64().unwrap(), e["y"].as_i64().unwrap(), e["off"] == json!(true));
    // Neither what is outside the window without the page saying so, nor a password.
    assert_eq!(first.iter().map(short).collect::<Vec<_>>(), [(1, 100, false), (2, 900, true)]);
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "press #2", "frame_seq": 1, "mode": "background", "element": {"table": "t1", "n": 2}}]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    h.tree.borrow_mut().clear();
    h.tree.borrow_mut().extend([row(-700, true), row(100, false)]);
    assert!(c.capture_once().unwrap());
    let after = said(&mut brain);
    assert_eq!(after.iter().map(short).collect::<Vec<_>>(), [(2, 100, false), (1, -700, true)]);
}

#[test]
fn an_element_keeps_its_number_when_others_come_and_go() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let mut number = |titles: &[&str], want: &str| {
        *h.tree.borrow_mut() = titles
            .iter()
            .enumerate()
            .map(|(i, t)| button(t, [100, 100 + 50 * i as i64, 80, 30], true))
            .collect();
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect("media.frame.meta");
        let table = brain.expect("ax.elements");
        let e = table["elements"].as_array().unwrap().iter().find(|e| e["title"] == want).unwrap().clone();
        e["n"].as_u64().unwrap()
    };
    let next = number(&["Next"], "Next");
    assert_eq!(number(&["Previous", "Next"], "Next"), next);
    assert_ne!(number(&["Previous"], "Previous"), next);
    assert_eq!(number(&["Next", "Next"], "Next"), next, "the first of two alike");
}

#[test]
fn a_capture_that_fails_for_a_moment_does_not_end_the_session() {
    let open = |failing| {
        let (client_end, brain_end) = mem_pair();
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
        let (mut backends, _) = fakes::backends(None);
        backends.capture = Box::new(fakes::FakeCapture { failing, ..Default::default() });
        let mut c = Client::new(ClientConfig::new("freefall-windows/0.1"), client_end, backends);
        c.start(T).unwrap();
        (c, brain)
    };
    let (mut c, _brain) = open(3);
    assert_eq!((0..4).map(|_| c.capture_once().unwrap()).collect::<Vec<_>>(), [false, false, false, true]);
    let (mut c, _brain) = open(99);
    assert!((0..12).any(|_| c.capture_once().is_err()), "one that never works is reported");
}

#[test]
fn background_select_all_then_type_replaces_a_field_on_windows() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.cfg.platform = Some("windows".into());
    let field = AxNode {
        role: "field".into(),
        title: Some("Phone".into()),
        enabled: true,
        owner: Some(APP),
        rect: [300, 400, 200, 30],
        ..Default::default()
    };
    h.tree.borrow_mut().push(field);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("ax.elements");
    let line = |id: &str, l: &str| json!({"cmd_id": id, "line": l, "frame_seq": 1, "mode": "background"});
    let el = json!({"table": "t1", "n": 1});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            line("c1", "click 350 415"),
            line("c2", "press ctrl+a"),
            line("c3", "type \"+54 1\""),
            line("c4", "type \"2\""),
            line("c5", "press ctrl+a"),
            line("c6", "press delete"),
            line("c7", "press ctrl+a"),
            {"cmd_id": "c8", "line": "type #1 \"x\"", "frame_seq": 1, "mode": "background", "element": el},
            {"cmd_id": "c9", "line": "type #1 \"y\"", "frame_seq": 1, "mode": "background", "element": el},
        ]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    // The keys go first (the fake field ignores them), then its value is set.
    let acts: Vec<AxAction> = h.acted.borrow().iter().map(|(_, a)| a.clone()).collect();
    let replace = |t: &str| AxAction::Replace(t.into());
    let insert = |t: &str| AxAction::Insert(t.into());
    assert_eq!(acts, [replace(""), insert("+54 1"), insert("2"), replace(""), replace("x"), insert("y")]);
    // Pressing the field clicks it; what is typed next goes into it.
    let el = json!({"table": "t1", "n": 1});
    let posted = h.posted.borrow().len();
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "d1", "line": "press #1", "frame_seq": 1, "mode": "background", "element": el},
            line("d2", "type \"z\""),
            line("d3", "press tab"),
            line("d4", "press ctrl+a"),
            line("d5", "type \"no\""),
        ]),
    );
    let ok: Vec<bool> = r.iter().map(|r| r["ok"] == json!(true)).collect();
    assert_eq!(ok, [true, true, true, true, false], "{r:?}");
    assert_eq!(h.posted.borrow().len(), posted + 6, "the click (3 events), the text and tab (2)");
    assert_eq!(h.acted.borrow().last().unwrap().1, insert("z"));
}

#[test]
fn background_refuses_focus_stealing_element_lines_and_says_why() {
    // #747: in Background mode a focus line, or a press on a text field (which
    // focuses it), would pull the target to the front. The client refuses it
    // before the backend is called, and the refusal goes back to the brain as
    // a failed result with a reason, never dropped.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let field = AxNode {
        role: "field".into(),
        title: Some("Name".into()),
        enabled: true,
        owner: Some(APP),
        rect: [300, 400, 200, 30],
        ..Default::default()
    };
    h.tree
        .borrow_mut()
        .extend([button("Search", [600, 300, 80, 30], true), field]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["role"], json!("field"));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "focus #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c3", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c5", "line": "type #2 \"Ada\"", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    assert_eq!(r.len(), 5, "every line gets a result: {r:?}");
    for (i, id) in ["c1", "c2", "c3"].iter().enumerate() {
        assert_eq!(r[i]["cmd_id"], json!(id));
        assert_eq!(r[i]["ok"], json!(false), "{id} is refused: {}", r[i]);
        let why = r[i]["error"].as_str().expect("a refusal carries its reason");
        assert!(why.starts_with("background_focus: "), "{why}");
        assert!(why.contains("Drive mode"), "the reason says what to do instead: {why}");
    }
    // Pressing a button and typing into a field still run in Background.
    assert_eq!(r[3]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[4]["observed"]["via"], json!("ax-insert"));
    let acted = h.acted.borrow();
    assert_eq!(acted.len(), 2, "the refused lines never reached the backend: {acted:?}");
    assert!(acted.iter().all(|(_, a)| *a != AxAction::Focus));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": [], "released": []})
    );
    assert!(c.stopped());
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn guide_mode_refuses_every_acting_command_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let el = json!({"table": "t1", "n": 1});
    // A brain (buggy or compromised) sending acting lines in guide: every one refused here.
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "press return", "frame_seq": 1},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c5", "line": "focus #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c6", "line": "scroll 10 10 0 3", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c7", "line": "say \"It is the blue button\"", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    for res in &r[..6] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    assert_eq!(r[6]["observed"]["via"], json!("noop"), "say is not input");
    assert!(h.posted.borrow().is_empty(), "nothing posted in guide");
    assert!(h.acted.borrow().is_empty(), "no accessibility action in guide");
}

#[test]
fn windows_private_session_announces_the_selected_display_before_the_first_frame() {
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};

    struct Screens(fakes::FakeCapture);

    impl Capture for Screens {
        fn displays(&self) -> Vec<DisplayInfo> {
            let screen = |id, origin| DisplayInfo {
                id,
                origin,
                ..self.0.display.clone()
            };
            vec![
                screen(1, [0.0, 0.0]),
                screen(3, [1280.0, 0.0]),
                screen(7, [-1280.0, -200.0]),
            ]
        }
        fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
            let d = self.displays().into_iter().find(|d| d.id == display)?;
            Some([d.origin[0], d.origin[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            vec![WindowInfo {
                owner: APP,
                rect: [-1280.0, -200.0, 1280.0, 800.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.0.grab(display, plan)
        }
    }

    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Screens(fakes::FakeCapture {
        owner: Some(APP),
        ..Default::default()
    }));
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 7,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create: SessionCreate = serde_json::from_value(brain.expect("session.create")).unwrap();
    assert_eq!(create.displays.iter().map(|d| d.id).collect::<Vec<_>>(), [7, 1, 3]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["display"], 7);
    assert_eq!(meta["region"], json!([-1280.0, -200.0, 1280.0, 800.0]));
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "p", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["planned"][0], "mouse_move -1269.5 -189.5");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn each_capture_cycle_reads_the_live_display_layout() {
    // Public #748: a monitor moved after startup. The session refreshes the
    // layout before it reads bounds, so the frame's region follows the
    // monitor instead of the startup coordinates (Private mode found no
    // target window there before).
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Moving {
        inner: fakes::FakeCapture,
        /// Where the OS has the monitor now; `live` catches up on refresh.
        os: Rc<Cell<[f64; 2]>>,
        live: [f64; 2],
    }

    impl Capture for Moving {
        fn refresh(&mut self) {
            self.live = self.os.get();
        }
        fn displays(&self) -> Vec<DisplayInfo> {
            vec![DisplayInfo {
                origin: self.live,
                ..self.inner.display.clone()
            }]
        }
        fn display_bounds(&self, _display: u32) -> Option<[f64; 4]> {
            let d = &self.inner.display;
            Some([self.live[0], self.live[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            // Windows are always read live, as on Windows.
            let o = self.os.get();
            vec![WindowInfo {
                owner: APP,
                rect: [o[0] + 10.0, o[1] + 10.0, 400.0, 300.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.inner.grab(display, plan)
        }
    }

    let os = Rc::new(Cell::new([0.0, 0.0]));
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Moving {
        inner: fakes::FakeCapture {
            owner: Some(APP),
            ..Default::default()
        },
        os: os.clone(),
        live: [0.0, 0.0],
    });
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([2.0, 2.0, 416.0, 316.0])
    );
    brain.expect("ax.elements");

    // The user moves the monitor 1280 points right and 200 down. The
    // window keeps its place on it; the region (8 points of padding)
    // follows.
    os.set([1280.0, 200.0]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([1282.0, 202.0, 416.0, 316.0])
    );
}

#[test]
fn session_create_carries_the_platform() {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(
        ClientConfig::new("freefall-windows/0.1"),
        client_end,
        fakes::backends(None).0,
    );
    c.start(Duration::from_secs(1)).unwrap();
    assert_eq!(brain.expect("session.create")["platform"], json!("windows"));
    let (_, mut brain2) = {
        let (client_end, brain_end) = mem_pair();
        let mut b = Brain(brain_end);
        b.say("session.created", json!({"session": "s_2", "brain": "freefall/0.2"}));
        let mut c = Client::new(
            ClientConfig::new("freefall-test/0.1"),
            client_end,
            fakes::backends(None).0,
        );
        c.start(Duration::from_secs(1)).unwrap();
        (c, b)
    };
    assert_eq!(
        brain2.expect("session.create").get("platform"),
        None,
        "absent means macos"
    );
}

fn drive_session() -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, handles)
}

fn cmd(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"})
}

/// A monitor that hands out one batch of user events per poll, in order.
fn monitor(polls: Vec<Vec<UserEvent>>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut polls = polls.into_iter();
    Box::new(move || polls.next().unwrap_or_default())
}

const CLICK: UserEvent = UserEvent {
    kind: UserEventKind::MouseDown,
    tag: 0,
    t: 1.0,
};

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn escape_twice_releases_what_the_agent_holds() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(h.held.borrow().names(), ["control", "mouse_left"]);
    c.on_user_event(esc(1.0)).unwrap();
    // The first Esc while the agent holds keys is already a takeover: it lets go.
    let first = brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"));
    assert_eq!(first["released"], json!(["control", "mouse_left"]));
    assert_eq!(c.on_user_event(esc(1.3)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(h.held.borrow().is_empty());
    let posted = h.posted.borrow();
    let tail: Vec<String> = posted.iter().rev().take(2).map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        tail,
        ["key_up control", "mouse_up left"],
        "button up, then the key, actually posted"
    );
}

#[test]
fn a_stop_mid_drag_lets_go_where_the_button_went_down() {
    // Esc twice, a takeover or exit while the agent drags: letting go over
    // whatever the pointer was dragged onto would fire it.
    let lines = ["move 10 72", "hold mouse", "move 640 360"];
    for stop in ["esc", "exit"] {
        let (mut c, mut brain, h) = drive_session();
        let batch: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| cmd(&format!("c{i}"), l))
            .collect();
        let r = command(&mut brain, &mut c, json!(batch));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        let down = h.posted.borrow()[0].1.to_string(); // the move before the button went down
        if stop == "esc" {
            c.on_user_event(esc(1.0)).unwrap();
        } else {
            drop(c);
        }
        let posted = h.posted.borrow();
        let tail: Vec<String> = posted.iter().rev().take(2).rev().map(|(_, e)| e.to_string()).collect();
        assert_eq!(tail, [down.as_str(), "mouse_up left"], "{stop}");
        assert!(h.held.borrow().is_empty());
    }
    // The brain's own `release all` ends the drag where the pointer is.
    let (mut c, mut brain, h) = drive_session();
    let mut batch: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| cmd(&format!("c{i}"), l))
        .collect();
    batch.push(cmd("c9", "release all"));
    command(&mut brain, &mut c, json!(batch));
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(posted.len(), 4, "{posted:?}"); // no move back
    assert_eq!(posted[3], "mouse_up left");
}

#[test]
fn takeover_fires_while_a_batch_runs_and_the_rest_never_runs() {
    let (mut c, mut brain, h) = drive_session();
    // Nothing before c1; the user clicks before c2.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "press a"), cmd("c3", "press b")]}),
    );
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        nack,
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(results[0]["ok"], json!(true));
    for r in &results[1..] {
        assert_eq!(r["error"], json!("bad_command: interrupted by the user"));
    }
    let keys: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        keys,
        ["key_down shift", "key_up shift"],
        "c2 and c3 never posted, shift let go"
    );
}

#[test]
fn escape_twice_mid_batch_stops_before_the_next_command_in_any_mode() {
    // Background: takeover is off, Esc twice still stops the batch at once.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![esc(1.0), esc(1.2)]]));
    let bg = |id: &str, n: u32| json!({"cmd_id": id, "line": format!("click {n} {n}"), "frame_seq": 1, "mode": "background"});
    brain.say(
        "computer.commands",
        json!({"cmds": [bg("c1", 10), bg("c2", 20), bg("c3", 30)]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only c1's move, down and up");
    // Every later batch is refused.
    let r = command(&mut brain, &mut c, json!([bg("c4", 40)]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
    assert_eq!(h.posted.borrow().len(), 3);
}

#[test]
fn the_runner_loop_sees_takeover_while_the_agent_holds_a_key() {
    // Between brain messages nothing is in flight; a held key still makes the agent busy.
    let (mut c, mut brain, h) = drive_session();
    command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(brain.expect("computer.input.nack")["released"], json!(["control"]));
    assert!(h.held.borrow().is_empty());
    // Nothing held, nothing in flight: a click is the user's own business.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn background_mode_never_takes_over_but_esc_twice_still_stops() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK], vec![CLICK]]));
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "click 10 10"), bg("c2", "click 20 20")]),
    );
    assert!(
        r.iter().all(|r| r["ok"] == json!(true)),
        "the user keeps working elsewhere: {r:?}"
    );
    assert_eq!(h.posted.borrow().len(), 6);
    c.set_user_monitor(monitor(vec![vec![esc(2.0), esc(2.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
}

#[test]
fn a_failed_post_releases_and_so_do_release_all_and_exit() {
    let (mut c, mut brain, h) = drive_session();
    // Windows cuts the post short after the first event of `press control+c`.
    *h.fail_after.borrow_mut() = Some(1);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press control+c")]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty(), "control was let go");
    assert!(
        h.released.borrow().contains(&vec!["control".to_string()]),
        "{:?}",
        h.released.borrow()
    );
    assert_eq!(h.posted.borrow().last().unwrap().1.to_string(), "key_up control");
    // `release all` lets go of everything.
    command(&mut brain, &mut c, json!([cmd("c2", "hold shift")]));
    let r = command(&mut brain, &mut c, json!([cmd("c3", "release all")]));
    assert_eq!(r[0]["observed"]["released"], json!(["shift"]));
    // Exit (or an error unwinding the client) lets go too.
    command(&mut brain, &mut c, json!([cmd("c4", "hold option")]));
    drop(c);
    assert_eq!(h.released.borrow().last().unwrap(), &vec!["option".to_string()]);
    assert!(h.held.borrow().is_empty());
}

#[test]
fn open_is_planned_in_dry_run_and_never_leaves_the_target() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": mode}]);
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["open"]}));
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, open("Notepad", "background"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    let r = command(&mut brain, &mut c, open("fixtureapp.exe", "background"));
    assert_eq!(
        r[0]["error"],
        json!("bad_command: this client cannot open apps or folders yet")
    );
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_wait_holds_back_later_commands_and_the_session_stays_responsive() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let ids = |v: Value| -> Vec<Value> {
        let results = v["results"].as_array().unwrap();
        results.iter().map(|r| r["cmd_id"].clone()).collect()
    };
    let start = Instant::now();
    let line = |id: &str, line: &str| json!({"cmd_id": id, "line": line});
    brain.say(
        "computer.commands",
        json!({"cmds": [line("c1", "say \"a\""), line("c2", "wait 150"), line("c3", "say \"b\"")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(ids(brain.expect("computer.command.results")), ["c1"]);
    // Frames, queries and more commands are handled while it waits.
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    brain.expect("ax.result");
    brain.say("computer.commands", json!({"cmds": [line("c4", "say \"c\"")]}));
    c.pump(T).unwrap();
    assert!(brain.idle(), "c4 keeps its place in the queue");
    while c.results.len() < 4 {
        c.pump(Duration::from_secs(5)).unwrap(); // returns when the wait is over, not after 5 s
    }
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(150) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(ids(brain.expect("computer.command.results")), ["c2", "c3", "c4"]);
}

#[test]
fn stop_cuts_a_wait_short_and_drops_what_follows() {
    let batch = json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "wait 60"), cmd("c3", "press a")]});
    let (mut c, mut brain, h) = drive_session();
    brain.say("computer.commands", batch.clone());
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    assert_eq!(c.on_user_event(CLICK).unwrap(), Decision::Interrupt);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let refused = brain.expect("computer.command.results")["results"].clone();
    assert_eq!(refused[1]["error"], json!("bad_command: interrupted by the user"));

    // The brain ends the task: nothing is sent back, and Shift comes up.
    brain.say("computer.commands", batch);
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    brain.say("computer.label.updated", json!({"label": "Paused"}));
    std::thread::sleep(Duration::from_millis(80)); // the wait is over too, but the task ended first
    c.pump(T).unwrap();
    c.pump(Duration::ZERO).unwrap();
    assert!(brain.idle());
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    let once = ["key_down shift", "key_up shift"];
    assert_eq!(posted, [once, once].concat(), "never `press a`");
}

/// Accept a move between refusals. Leave input classification to the session.
struct OffTargetInput {
    inner: Box<dyn Input>,
    error: &'static str,
}

impl Input for OffTargetInput {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if matches!(events, [PlannedEvent::MouseMove { .. }]) {
            self.inner.post(events, mode, target)
        } else {
            Err(self.error.into())
        }
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
}

fn off_target_session(client: &str, mode: Mode, error: &'static str) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.input = Box::new(OffTargetInput {
        inner: backends.input,
        error,
    });
    let mut cfg = ClientConfig::new(client);
    cfg.mode = mode;
    cfg.drive_consent = mode == Mode::Drive;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, h)
}

#[test]
fn background_off_target_window_refusals_get_distinct_local_hints() {
    let (mut c, mut brain, h) = off_target_session("freefall-windows/0.1", Mode::Background, "off_target_window");
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg("p1", "click 10 20"),
            bg("ok", "move 30 40"),
            bg("k1", r#"type "search words""#),
            bg("k2", "press return"),
            bg("p2", "scroll 20 30 0 1"),
        ]),
    );
    assert_eq!(r.len(), 5);
    for (res, id) in r.iter().zip(["p1", "ok", "k1", "k2", "p2"]) {
        assert_eq!(res["cmd_id"], id);
        assert_eq!(res["ok"], id == "ok");
        if id == "ok" {
            assert_eq!(res["observed"]["via"], "pid-events");
        } else {
            assert_eq!(res["error"], "off_target_window");
            assert!(res.get("observed").is_none());
        }
    }
    let pointer = "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
    let keyboard = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";
    assert_eq!(
        c.refusal_hints().collect::<Vec<_>>(),
        [
            format!("p1: {pointer}"),
            format!("k1: {keyboard}"),
            format!("k2: {keyboard}"),
            format!("p2: {pointer}")
        ]
    );
    assert!(c.log.is_empty() && c.said.is_empty());
    assert_eq!(h.posted.borrow().len(), 1);
    assert_eq!(h.released.borrow().len(), 4);
}

#[test]
fn off_target_window_hints_stay_gated_to_exact_windows_background_post_failures() {
    let windows = "freefall-windows/0.1";
    for (client, mode, error) in [
        ("freefall-linux/0.1", Mode::Background, "off_target_window"),
        (windows, Mode::Drive, "off_target_window"),
        (
            windows,
            Mode::Background,
            "off_target_window: the target app is not in front",
        ),
        (windows, Mode::Background, "input: blocked part way (fake)"),
    ] {
        let (mut c, mut brain, _) = off_target_session(client, mode, error);
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1}]),
        );
        assert_eq!(r[0]["error"], error);
        assert!(c.refusal_hints().next().is_none());
    }

    let (mut c, mut brain, _) = off_target_session(windows, Mode::Background, "off_target_window");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 99},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "element": {"table": "t9", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["error"], "no_frame_mapping");
    assert_eq!(r[1]["error"], "stale_target");
    assert!(c.refusal_hints().next().is_none());

    c.cfg.scope = CaptureScope::FullScreen { display: 1 };
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c3", "line": "press return", "frame_seq": 1}]),
    );
    assert_eq!(r[0]["error"], "no_target_app");
    assert!(c.refusal_hints().next().is_none());
}

#[test]
fn a_ui_client_keeps_confirmations_for_the_user_and_answers_once() {
    let (mut c, mut brain, _) = session(Mode::Background, true);
    c.cfg.confirm = ConfirmPolicy::Ask;
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert!(brain.idle(), "nothing is answered before the user decides");
    assert_eq!(c.pending_confirms.len(), 1);
    assert_eq!(c.pending_confirms[0].summary, "press return (send)");
    c.reply_confirm("k1", true, true).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": true})
    );
    assert!(c.pending_confirms.is_empty());
    assert!(c.reply_confirm("k1", true, false).is_err(), "answered once");

    // "Always allow" goes back only for a step the brain offered it for.
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k3", "summary": "press #4", "countdown_s": 60, "always": {"name": "Send", "app": "mail"}}),
    );
    c.pump(T).unwrap();
    c.reply_confirm("k3", true, true).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k3", "approved": true, "always": true})
    );

    // After a stop every answer is a no, whatever the user clicks.
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k2", "summary": "delete file", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    c.stop_all().unwrap();
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    while !brain.idle() {}
    c.reply_confirm("k2", true, false).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k2", "approved": false})
    );
}

#[test]
fn stop_all_stops_like_esc_twice_until_resume() {
    let (mut c, mut brain, _) = session(Mode::Background, true);
    c.stop_all().unwrap();
    assert!(c.stopped());
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    c.resume();
    assert!(!c.stopped());
}

#[test]
fn push_to_talk_sends_audio_frames_then_the_end_with_the_pointer() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    c.send_audio(&[0u8, 0, 1, 0]).unwrap();
    c.send_audio(&[2u8, 0]).unwrap();
    let first = brain.expect("media");
    let second = brain.expect("media");
    assert_eq!(first["kind"], json!(2), "audio_in");
    assert_eq!((first["seq"].as_u64(), second["seq"].as_u64()), (Some(1), Some(2)));
    c.end_audio(Some((10.4, 20.6))).unwrap();
    assert_eq!(
        brain.expect("input.audio.end"),
        json!({"pointer": {"x": 10.0, "y": 21.0}})
    );
    c.stop_all().unwrap();
    brain.expect("computer.input.nack");
    while !brain.idle() {}
    c.send_audio(&[1u8, 0]).unwrap();
    assert!(brain.idle(), "a stopped session sends no audio");
}

/// Finds one more app, the way the Windows launcher does.
struct FindsOther;
const OTHER_APP: TargetBinding = TargetBinding { pid: 77, start_time: 3 };
impl freefall_client_core::backend::Launcher for FindsOther {
    fn open(&mut self, _: &str, _: bool) -> Result<freefall_client_core::backend::Opened, String> {
        Err("open_not_found".into())
    }
    fn find(&mut self, _: &str) -> Result<TargetBinding, String> {
        Ok(OTHER_APP)
    }
}

#[test]
fn a_task_moves_only_between_the_apps_the_user_ticked() {
    let open = |id: &str, name: &str| json!([{"cmd_id": id, "line": format!("open \"{name}\""), "frame_seq": 1, "mode": "background"}]);
    let (mut c, mut brain, h) = session_of(Mode::Background, true, |cfg, b| {
        cfg.apps = vec!["FixtureApp".into(), "Sheets".into()];
        b.launcher = Some(Box::new(FindsOther));
        let mut capture = freefall_client_core::fakes::FakeCapture::new();
        for owner in [APP, OTHER_APP] {
            capture.windows.push(freefall_client_core::privacy::WindowInfo { owner, rect: [100.0, 100.0, 800.0, 500.0], on_screen: true });
        }
        capture.owner = Some(OTHER_APP);
        b.capture = Box::new(capture);
    });
    h.alive.borrow_mut().insert(OTHER_APP.pid, OTHER_APP.start_time);
    let r = command(&mut brain, &mut c, open("c1", "Banking"));
    assert_eq!(r[0]["error"], json!("off_target_app"), "not ticked");
    let r = command(&mut brain, &mut c, open("c2", "sheets.exe"));
    assert_eq!(r[0]["observed"]["target_app"], json!("Sheets"));
    assert!(c.capture_once().unwrap());
    assert_eq!(h.ax_reads.borrow().last(), Some(&OTHER_APP), "reads the new app, not the old one");
    while !brain.idle() {}
    // A place in the app it left is no place here.
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c3", "line": "click 10 10", "frame_seq": 0, "mode": "background"}]));
    assert_eq!(r[0]["error"], json!("no_frame_mapping"));
    assert!(h.posted.borrow().is_empty());
}

/// Two screens; the app's windows as the test sets them, the front one first.
struct TwoScreens {
    windows: std::rc::Rc<std::cell::RefCell<Vec<freefall_client_core::privacy::WindowInfo>>>,
    inner: freefall_client_core::fakes::FakeCapture,
}
impl freefall_client_core::backend::Capture for TwoScreens {
    fn displays(&self) -> Vec<DisplayInfo> {
        let one = self.inner.displays().remove(0);
        vec![one.clone(), DisplayInfo { id: 2, origin: [-1280.0, 0.0], ..one }]
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        Some([if display == 2 { -1280.0 } else { 0.0 }, 0.0, 1280.0, 800.0])
    }
    fn windows(&self) -> Vec<freefall_client_core::privacy::WindowInfo> {
        self.windows.borrow().clone()
    }
    fn grab(
        &mut self,
        display: u32,
        plan: &freefall_client_core::privacy::CapturePlan,
    ) -> Result<freefall_client_core::backend::Frame, String> {
        self.inner.grab(display, plan)
    }
}

#[test]
fn a_dialog_on_the_other_screen_is_seen() {
    let win = |rect| freefall_client_core::privacy::WindowInfo { owner: APP, rect, on_screen: true };
    let main = win([100.0, 100.0, 800.0, 500.0]);
    let windows = std::rc::Rc::new(std::cell::RefCell::new(vec![main.clone()]));
    let shared = windows.clone();
    let (mut c, mut brain, _) = session_of(Mode::Background, true, move |_, b| {
        let mut inner = freefall_client_core::fakes::FakeCapture::new();
        inner.owner = Some(APP);
        b.capture = Box::new(TwoScreens { windows: shared, inner });
    });
    let shown = |c: &mut Client<MemTransport>, brain: &mut Brain| {
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        let display = brain.expect("media.frame.meta")["display"].clone();
        while !brain.idle() {}
        display
    };
    assert_eq!(shown(&mut c, &mut brain), json!(1));
    windows.borrow_mut().insert(0, win([-1200.0, 100.0, 400.0, 300.0]));
    assert_eq!(shown(&mut c, &mut brain), json!(2));
    windows.borrow_mut().remove(0);
    assert_eq!(shown(&mut c, &mut brain), json!(1), "back once it closed");
    windows.borrow_mut().insert(0, win([-1200.0, 100.0, 80.0, 24.0]));
    assert_eq!(shown(&mut c, &mut brain), json!(1), "a tooltip is not followed");
}

/// A drop-down that ignores a value set from outside: only a click opens it,
/// arrows move the mark and Return takes it. `opens`: false for a dead one.
struct KeysOnlyList {
    posted: std::rc::Rc<std::cell::RefCell<Vec<(Mode, freefall_client_core::plan::PlannedEvent)>>>,
    /// The click that opens it; 0: none.
    opens: usize,
}
impl freefall_client_core::backend::Accessibility for KeysOnlyList {
    fn tree(&mut self, _: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
        let events = format!("{:?}", self.posted.borrow()).to_lowercase();
        let mut list = button("Column", [100, 100, 200, 20], true);
        list.role = "combobox".into();
        let mut tree = vec![list];
        if self.opens > 0 && events.matches("mousedown").count() >= self.opens && !events.contains(r#"keydown { key: "return""#) {
            let mark = events.matches(r#"keydown { key: "down""#).count();
            for (i, name) in ["A", "B", "C", "D"].iter().enumerate() {
                let mut row = button(name, [100, 130 + 20 * i as i64, 200, 20], true);
                row.role = "row".into();
                row.value = (i == mark).then(|| "selected".into());
                tree.push(row);
            }
        }
        Ok(tree)
    }
    fn act(
        &mut self,
        _: TargetBinding,
        _: &freefall_client_core::protocol::AxElement,
        _: &freefall_client_core::backend::AxAction,
    ) -> Result<&'static str, String> {
        Err("bad_command: the list did not take that text".into())
    }
}

#[test]
fn a_list_that_ignores_a_set_value_is_chosen_with_the_keys() {
    for (opens, option, ok) in [(1, "C", true), (2, "C", true), (1, "d", true), (1, "Nope", false), (0, "C", false)] {
        let (mut c, mut brain, handles) = session_of(Mode::Background, true, |cfg, b| {
            cfg.platform = Some("windows".into());
            let input = freefall_client_core::fakes::FakeInput::default();
            b.ax = Box::new(KeysOnlyList { posted: input.posted.clone(), opens });
            b.input = Box::new(input);
        });
        let _ = handles;
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect("media.frame.meta");
        let table = brain.expect("ax.elements")["table"].clone();
        let r = command(&mut brain, &mut c, json!([{
            "cmd_id": "c1", "line": format!("type #1 \"{option}\""), "frame_seq": 1, "mode": "background",
            "element": {"table": table, "n": 1}
        }]));
        assert_eq!(r[0]["ok"], json!(ok), "{option} {opens}: {r:?}");
        if !ok {
            assert_eq!(r[0]["error"], json!("bad_command: the list did not take that text"));
        }
    }
}

/// A field that takes only keys: a set value is answered with KEYS_ONLY.
/// `deaf`: it ignores the keys too.
struct KeysOnlyField {
    posted: std::rc::Rc<std::cell::RefCell<Vec<(Mode, freefall_client_core::plan::PlannedEvent)>>>,
    deaf: bool,
}
impl freefall_client_core::backend::Accessibility for KeysOnlyField {
    fn tree(&mut self, _: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
        use freefall_client_core::plan::PlannedEvent as E;
        let mut value = String::from("$C$1");
        for (_, e) in self.posted.borrow().iter().filter(|_| !self.deaf) {
            match e {
                E::KeyDown { key } if key == "backspace" => drop(value.pop()),
                E::Unicode { text } => value.push_str(text),
                _ => {}
            }
        }
        let mut field = button("Data range:", [100, 100, 200, 20], true);
        field.role = "field".into();
        field.value = Some(value);
        Ok(vec![field])
    }
    fn act(
        &mut self,
        _: TargetBinding,
        _: &freefall_client_core::protocol::AxElement,
        _: &freefall_client_core::backend::AxAction,
    ) -> Result<&'static str, String> {
        Err(freefall_client_core::backend::KEYS_ONLY.into())
    }
}

#[test]
fn a_field_that_takes_only_keys_is_typed_and_checked() {
    for (replace, deaf, end) in [(true, false, "A1:C7"), (false, false, "$C$1A1:C7"), (true, true, "$C$1")] {
        let (mut c, mut brain, _) = session_of(Mode::Background, true, |cfg, b| {
            cfg.platform = Some("windows".into());
            let input = freefall_client_core::fakes::FakeInput::default();
            b.ax = Box::new(KeysOnlyField { posted: input.posted.clone(), deaf });
            b.input = Box::new(input);
        });
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect("media.frame.meta");
        let table = brain.expect("ax.elements")["table"].clone();
        let mut cmds = vec![json!({
            "cmd_id": "c2", "line": "type #1 \"A1:C7\"", "frame_seq": 1, "mode": "background",
            "element": {"table": table, "n": 1}
        })];
        if replace {
            cmds.insert(0, json!({"cmd_id": "c1", "line": "press ctrl+a", "frame_seq": 1, "mode": "background"}));
        }
        let r = command(&mut brain, &mut c, json!(cmds)).pop().unwrap();
        assert_eq!(r["ok"], json!(!deaf), "{end}: {r:?}");
        if deaf {
            assert_eq!(r["error"], json!("bad_command: the field did not take that text"));
        }
    }
}

fn login_tree() -> Vec<AxNode> {
    let field = |title: &str, rect| AxNode {
        role: "field".into(),
        title: Some(title.into()),
        enabled: true,
        owner: Some(APP),
        rect,
        ..Default::default()
    };
    let mut password = field("Password", [100, 200, 200, 30]);
    password.secure = true;
    password.value = Some("hunter2".into());
    vec![
        field("User", [100, 100, 200, 30]),
        password,
        button("Sign in", [100, 300, 80, 30], true),
    ]
}

#[test]
fn a_password_field_is_listed_by_role_and_frame_and_never_typed_into_without_a_yes() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend(login_tree());
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(
        table["elements"][1],
        json!({"n": 2, "role": "password", "x": 100, "y": 200, "w": 200, "h": 30}),
        "role and frame only"
    );
    assert!(!table.to_string().contains("hunter2") && !table.to_string().contains("Password"));

    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let yes = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background", "confirmed": true});
    let el = |n| json!({"table": "t1", "n": n});
    let posted = |h: &FakeHandles| h.posted.borrow().len();

    // Click into the password field, then type: refused until the yes.
    let r = command(&mut brain, &mut c, json!([bg("c1", "click 150 215")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = posted(&h);
    let r = command(&mut brain, &mut c, json!([bg("c2", "type \"hunter2\"")]));
    assert_eq!(
        (r[0]["ok"].clone(), r[0]["error"].clone()),
        (json!(false), json!("secure_field"))
    );
    assert_eq!(posted(&h), before, "nothing typed");
    let r = command(
        &mut brain,
        &mut c,
        // Return in the password field submits it: it needs its own yes.
        json!([yes("c3", "type \"hunter2\""), yes("c4", "press return")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );
    assert!(posted(&h) > before, "typed after the yes");

    // A click into the user field: typing there runs unasked.
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c5", "click 150 115"), bg("c6", "type \"ada\"")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );

    // Any element line on the password row, with or without the yes, is
    // refused first in Background: it would focus the field and steal the
    // foreground. So the brain never asks for a line that cannot run, and
    // the hint says how: click it, then type.
    let before = posted(&h);
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c7", "line": "type #2 \"x\"", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c8", "line": "type #2 \"x\"", "frame_seq": 1, "mode": "background", "element": el(2), "confirmed": true},
            {"cmd_id": "c9", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c9b", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    for res in &r {
        assert_eq!(res["error"], json!(privacy::SECURE_BACKGROUND_FOCUS), "{r:?}");
    }
    assert!(privacy::SECURE_BACKGROUND_FOCUS.ends_with("click it, then type"));
    assert_eq!(posted(&h), before, "nothing typed");
    assert!(h.acted.borrow().is_empty(), "not focused");

    // A click into the user field: typing runs unasked.
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c10", "click 150 115"), bg("c11", "type \"y\"")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );

    // The OS reports the password field focused (Tab, autofocus): refused.
    h.tree.borrow_mut()[1].focused = true;
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c12", "type \"y\""), yes("c13", "type \"y\"")]),
    );
    assert_eq!(r[0]["error"], json!("secure_field"));
    assert_eq!(r[1]["ok"], json!(true));
}

fn login_session(mode: Mode) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (mut c, mut brain, h) = session(mode, true);
    h.tree.borrow_mut().extend(login_tree());
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("ax.elements");
    (c, brain, h)
}

#[test]
fn a_confirmed_type_into_a_password_row_focuses_it_and_types_keys_in_drive() {
    let (mut c, mut brain, h) = login_session(Mode::Drive);
    c.cfg.drive_consent = true;
    let drive = |id: &str, line: &str, confirmed: bool| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": 2}, "confirmed": confirmed});
    let before = h.posted.borrow().len();
    let r = command(&mut brain, &mut c, json!([drive("d1", "type #2 \"x\"", false)]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    assert!(h.acted.borrow().is_empty(), "not even focused");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            drive("d2", "type #2 \"x\"", true),
            {"cmd_id": "d3", "line": "type \"more\"", "frame_seq": 1, "mode": "drive"},
        ]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(
        *h.acted.borrow(),
        vec![(String::new(), AxAction::Focus)],
        "focused by role and frame only, never an AX value"
    );
    assert!(h.posted.borrow().len() > before, "typed as keys");
    assert_eq!(r[1]["error"], json!("secure_field"), "focus is there now");
}

fn bg(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"})
}

fn yes(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background", "confirmed": true})
}

/// Found in review: Return and Space into a focused password field were
/// posted without a yes.
#[test]
fn return_or_space_into_a_password_field_needs_a_yes() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    h.tree.borrow_mut()[1].focused = true;
    let before = h.posted.borrow().len();
    let lines = [
        "press return",
        "press enter",
        "press space",
        "press shift+return",
        "press cmd+return",
        "hold return",
        "hold space",
    ];
    for (i, line) in lines.iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg(&format!("c{i}"), line)]));
        assert_eq!(r[0]["error"], json!("secure_field"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted");
    let r = command(&mut brain, &mut c, json!([yes("y1", "press return")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    // Other keys are not refused for the field: Tab moves on, Cmd+Space is a shortcut.
    for (i, line) in ["press tab", "press cmd+space", "press escape"].iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg(&format!("o{i}"), line)]));
        assert_eq!(r[0]["ok"], json!(true), "{line}: {r:?}");
    }
}

/// Found in review: a focus read that fails (a timeout, a dead bus) counted as "not a
/// password field", so the keys went out. It counts as one now.
#[test]
fn a_focus_read_that_fails_counts_as_a_password_field() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    *h.ax_fail.borrow_mut() = Some("probe: AX read timed out".into());
    let before = h.posted.borrow().len();
    for (i, line) in ["type \"hunter2\"", "press return", "press space"].iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg(&format!("c{i}"), line)]));
        assert_eq!(r[0]["error"], json!("secure_field"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted");
    let r = command(&mut brain, &mut c, json!([yes("y1", "type \"hunter2\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert!(h.posted.borrow().len() > before);
}

/// Found in review: the client reads focus once, before it types, so a Tab inside the
/// line moves into a field it never checked (the password field). Such a
/// line needs a yes; Tab at the end, with nothing after it, does not.
#[test]
fn a_tab_then_more_text_in_one_line_needs_a_yes() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let r = command(&mut brain, &mut c, json!([bg("c1", "click 150 115")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = h.posted.borrow().len();
    for (i, line) in [
        "type \"ada\\thunter2\"",
        "type \"ada\\thunter2\\n\"",
        "type \"ada\\t \"",
    ]
    .iter()
    .enumerate()
    {
        let r = command(&mut brain, &mut c, json!([bg(&format!("t{i}"), line)]));
        assert_eq!(r[0]["error"], json!("secure_field"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");
    let r = command(&mut brain, &mut c, json!([yes("y1", "type \"ada\\thunter2\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c2", "click 150 115"), bg("c3", "type \"ada\\t\"")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );
}

#[test]
fn dry_run_types_nothing_so_it_is_never_refused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    h.tree.borrow_mut().extend(login_tree());
    h.tree.borrow_mut()[1].focused = true;
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "type \"x\"", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn tabs_fill_a_table_unasked_where_no_password_field_is() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let r = command(&mut brain, &mut c, json!([bg("c1", "type \"Name\\tTotal\\t42\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    *h.ax_fail.borrow_mut() = Some("probe: AX read timed out".into());
    let r = command(&mut brain, &mut c, json!([bg("c2", "type \"Name\\tTotal\"")]));
    assert_eq!(r[0]["error"], json!("secure_field"), "a failed read asks");
}

/// A page that moves the focus to a password field by itself: the text meant
/// for the field clicked before does not go there without a yes.
#[test]
fn a_page_that_jumps_to_the_password_field_is_not_typed_into() {
    let (mut c, mut brain, h) = session_of(Mode::Background, true, |cfg, _| cfg.platform = Some("windows".into()));
    h.tree.borrow_mut().extend(login_tree());
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let r = command(&mut brain, &mut c, json!([bg("c1", "click 150 115")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    for n in h.tree.borrow_mut().iter_mut().filter(|n| n.secure) {
        n.focused = true;
    }
    let before = h.posted.borrow().len();
    let r = command(&mut brain, &mut c, json!([bg("c2", "type \"ada\"")]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");
}

/// "›" beside a month's name moves when the name changes: three presses in
/// one plan stopped at the second.
#[test]
fn a_control_pushed_aside_is_still_the_one_listed() {
    let next = |x: i64, dialog: bool| {
        let b = button("›", [x, 40, 20, 20], true);
        if !dialog {
            return b;
        }
        AxNode { role: "window".into(), title: Some("Otro".into()), dialog: true, rect: [0, 0, 300, 200], owner: Some(APP), children: vec![b], ..Default::default() }
    };
    let press = |change: &dyn Fn(&mut Vec<AxNode>)| {
        let (mut c, mut brain, h) = session(Mode::Background, true);
        *h.tree.borrow_mut() = vec![next(120, false)];
        assert!(c.capture_once().unwrap());
        while !brain.idle() {}
        change(&mut h.tree.borrow_mut());
        let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "press #1", "frame_seq": 1, "mode": "background", "element": {"table": "t1", "n": 1}}]));
        r[0]["error"].clone()
    };
    assert_eq!(press(&|t| t[0].rect[0] = 83), json!(null));
    assert_eq!(press(&|t| t[0].rect[0] = 20), json!("stale_target"), "too far");
    assert_eq!(press(&|t| t[0].rect[2] = 60), json!("stale_target"), "another size too");
    assert_eq!(press(&|t| { t[0].rect[0] = 90; t.push(next(140, false)); }), json!("stale_target"), "two of them");
    assert_eq!(press(&|t| t[0] = next(100, true)), json!("stale_target"), "in a dialog now");
}

/// A web editor with a bold button above it. Text set through accessibility
/// loses its last space, as in Chrome. `deaf`: the keys go somewhere else.
#[derive(Default)]
struct Editor {
    posted: std::rc::Rc<std::cell::RefCell<Vec<(Mode, PlannedEvent)>>>,
    acted: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    set: String,
    carets: usize,
    deaf: bool,
}
impl freefall_client_core::backend::Accessibility for Editor {
    fn tree(&mut self, _: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
        let mut text = self.set.clone();
        for (_, e) in self.posted.borrow().iter().filter(|_| !self.deaf) {
            if let PlannedEvent::Unicode { text: t } = e {
                text.push_str(t);
            }
        }
        let mut field = button("Text", [100, 100, 300, 80], true);
        field.role = "field".into();
        field.value = Some(text);
        Ok(vec![field, button("B", [100, 60, 30, 30], true), button("Save", [100, 60, 200, 30], true)])
    }
    fn act(
        &mut self,
        _: TargetBinding,
        e: &freefall_client_core::protocol::AxElement,
        action: &freefall_client_core::backend::AxAction,
    ) -> Result<&'static str, String> {
        self.acted.borrow_mut().push(e.title.clone().unwrap_or_default());
        if let freefall_client_core::backend::AxAction::Insert(t) = action {
            self.set = t.trim_end().into();
        }
        Ok("ax")
    }
    fn caret_to_end(&mut self, _: TargetBinding, _: &freefall_client_core::protocol::AxElement) -> Result<(), String> {
        self.carets += 1;
        assert_eq!(self.carets, 1, "the caret is put at the end once");
        Ok(())
    }
}

#[test]
fn a_bold_button_is_clicked_so_the_editor_keeps_the_caret() {
    for deaf in [false, true] {
        let input = freefall_client_core::fakes::FakeInput::default();
        let (posted, acted) = (input.posted.clone(), std::rc::Rc::default());
        let editor = Editor { posted: posted.clone(), acted: std::rc::Rc::clone(&acted), deaf, ..Default::default() };
        let (mut c, mut brain, _) = session_of(Mode::Background, true, |cfg, b| {
            cfg.platform = Some("windows".into());
            b.ax = Box::new(editor);
            b.input = Box::new(input);
        });
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        brain.expect("media.frame.meta");
        let table = brain.expect("ax.elements")["table"].clone();
        while !brain.idle() {}
        // Numbered from the top: B, Save, Text.
        let on = |id: &str, line: &str, n: u32| {
            json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background", "element": {"table": table, "n": n}})
        };
        let r = command(&mut brain, &mut c, json!([on("c1", "type #3 \"It is \"", 3), on("c2", "press #1", 1)]));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        assert_eq!(*acted.borrow(), ["Text"], "the button is not pressed through accessibility");
        let events: Vec<_> = posted.borrow().iter().map(|(_, e)| e.clone()).collect();
        assert!(matches!(&events[0], PlannedEvent::Unicode { text } if text == " "), "the space that was lost: {events:?}");
        assert!(events.iter().any(|e| matches!(e, PlannedEvent::MouseDown { .. })), "{events:?}");
        let r = command(&mut brain, &mut c, json!([bg("c3", "type \"urgent\"")]));
        assert_eq!(r[0]["ok"], json!(!deaf), "said to be typed only when the field shows it: {r:?}");

        // A wide button is no tool of the text: pressed as any other.
        command(&mut brain, &mut c, json!([on("c4", "press #2", 2)]));
        assert_eq!(acted.borrow().last().unwrap(), "Save");
    }
}

/// A menu that opened between the picture and the reading of the elements was
/// in the list with places that the picture did not have.
#[test]
fn a_window_that_opens_while_the_elements_are_read_is_in_the_picture_too() {
    let grabs = std::rc::Rc::new(std::cell::RefCell::new(0));
    let (mut c, mut brain, _) = session_of(Mode::Background, true, |_, b| {
        let owner = Some(APP);
        let window = |rect| WindowInfo { owner: APP, rect, on_screen: true };
        b.capture = Box::new(fakes::FakeCapture {
            windows: vec![window([100.0, 100.0, 640.0, 480.0])],
            opens: Some(window([100.0, 60.0, 300.0, 200.0])),
            grabs: grabs.clone(),
            owner,
            ..fakes::FakeCapture::new()
        });
    });
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(brain.expect("media.frame.meta")["windows"], json!(2));
    assert_eq!(brain.expect("ax.elements")["frame_seq"], json!(1));
    assert_eq!(*grabs.borrow(), 2, "the first picture is not sent");
}

/// Apps with windows, as the Windows launcher lists them; `open` adds one.
struct Desk {
    windows: Vec<(String, String, TargetBinding)>,
    log: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}
impl freefall_client_core::backend::Launcher for Desk {
    fn open(&mut self, name: &str, _: bool) -> Result<freefall_client_core::backend::Opened, String> {
        self.log.borrow_mut().push(format!("open {name}"));
        if name != "Calculadora" {
            return Err("open_not_found".into());
        }
        self.windows.push(("CalculatorApp".into(), "Calculadora".into(), OTHER_APP));
        Ok(freefall_client_core::backend::Opened { kind: "app", app: Some(name.into()) })
    }
    fn open_in(
        &mut self,
        app: TargetBinding,
        url: &str,
        _: bool,
    ) -> Result<freefall_client_core::backend::Opened, String> {
        self.log.borrow_mut().push(format!("{url} in {}", app.pid));
        Ok(freefall_client_core::backend::Opened { kind: "url", app: None })
    }
    fn windows(&mut self) -> Vec<(String, String, TargetBinding)> {
        self.windows.clone()
    }
    fn stay_behind(&mut self, _: isize, app: TargetBinding) {
        self.log.borrow_mut().push(format!("behind {}", app.pid));
    }
}

#[test]
fn a_task_that_picks_its_app_moves_to_any_but_a_console() {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = log.clone();
    let browser = TargetBinding { pid: 78, start_time: 4 };
    let (mut c, mut brain, h) = session_of(Mode::Background, true, move |cfg, b| {
        cfg.apps = vec!["FixtureApp".into(), "*".into()];
        b.launcher = Some(Box::new(Desk {
            windows: vec![("brave".into(), "Inbox - Brave".into(), browser)],
            log: seen,
        }));
        let mut capture = freefall_client_core::fakes::FakeCapture::new();
        for owner in [APP, OTHER_APP, browser] {
            capture.windows.push(freefall_client_core::privacy::WindowInfo { owner, rect: [100.0, 100.0, 800.0, 500.0], on_screen: true });
        }
        b.capture = Box::new(capture);
    });
    for app in [OTHER_APP, browser] {
        h.alive.borrow_mut().insert(app.pid, app.start_time);
    }
    let mut open = |id: &str, name: &str| {
        command(&mut brain, &mut c, json!([{"cmd_id": id, "line": format!("open \"{name}\""), "frame_seq": 1, "mode": "background"}]))
    };
    // Not running: opened behind, and found by the window that appeared.
    assert_eq!(open("c1", "Calculadora")[0]["observed"]["target_app"], json!("CalculatorApp"));
    // A page goes to the browser in use, whatever app it was in.
    let r = open("c2", "https://example.com/");
    assert_eq!((&r[0]["observed"]["target_app"], &r[0]["observed"]["open"]), (&json!("brave"), &json!("url")));
    // Running already: nothing is opened again.
    assert_eq!(open("c3", "calculadora")[0]["observed"]["target_app"], json!("CalculatorApp"));
    assert_eq!(*log.borrow(), ["open Calculadora", "behind 77", "https://example.com/ in 78", "behind 78", "behind 77"]);
    assert!(open("c4", "PowerShell")[0]["error"].as_str().unwrap().starts_with("off_target_app"));
    assert_eq!(open("c5", "Nada")[0]["error"], json!("open_not_found"));
}
