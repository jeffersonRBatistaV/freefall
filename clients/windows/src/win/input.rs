//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use freefall_client_core::backend::Input;
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::{ERROR_INVALID_WINDOW_HANDLE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WindowsProgramming::{SYSTEM_PROCESS_INFORMATION, SYSTEM_THREAD_INFORMATION};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationScrollPattern, TreeScope_Subtree,
    UIA_IsScrollPatternAvailablePropertyId, UIA_ScrollPatternId, UIA_ScrollPatternNoScroll,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, GetAsyncKeyState, GetKeyboardState, SetKeyboardState, VK_LBUTTON, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, WS_CAPTION, WS_EX_NOACTIVATE,
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, GA_ROOT, GUITHREADINFO, GetAncestor, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId,
    CS_DBLCLKS, GCL_STYLE, GetClassLongW, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WindowFromPoint,
};

use super::{monitor, probe};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::winlist::{self, KeyWindow};

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The top-level window the last posted click went to.
static CLICKED: AtomicIsize = AtomicIsize::new(0);

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then
/// `winlist::key_window`. Each candidate must belong to the target.
pub(super) fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let order: Vec<KeyWindow> = winlist::paint_order(&windows, target)
        .into_iter()
        .map(|(handle, _)| {
            let h = probe::hwnd(handle);
            // SAFETY: plain queries; a window gone meanwhile answers 0.
            let (style, ex, enabled) =
                unsafe { (GetWindowLongW(h, GWL_STYLE), GetWindowLongW(h, GWL_EXSTYLE), IsWindowEnabled(h)) };
            KeyWindow {
                handle,
                enabled: enabled.as_bool(),
                titled: style as u32 & WS_CAPTION.0 == WS_CAPTION.0,
                passive: ex as u32 & WS_EX_NOACTIVATE.0 != 0,
            }
        })
        .collect();
    let top = winlist::key_window(&order, CLICKED.load(Ordering::Relaxed))
        .map(probe::hwnd)
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

/// The target's window at a screen point, also when other windows cover it:
/// Background mode works behind whatever the user has in front, and the
/// messages go to this window only.
fn target_at(p: POINT, target: TargetBinding) -> Option<HWND> {
    // SAFETY: plain query; the result is checked before use.
    let seen = unsafe { WindowFromPoint(p) };
    if owned_by(seen, target) {
        return Some(seen);
    }
    let windows = probe::windows();
    let inside = |r: &[f64; 4]| {
        let (x, y) = (f64::from(p.x), f64::from(p.y));
        x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]
    };
    // paint_order is bottom first.
    let (top, _) = winlist::paint_order(&windows, target).into_iter().rev().find(|(_, r)| inside(r))?;
    let mut h = probe::hwnd(top);
    // Down to the innermost child at the point (nesting is shallow).
    for _ in 0..32 {
        let mut client = p;
        // SAFETY: valid window and out pointer.
        let child = unsafe {
            let _ = ScreenToClient(h, &mut client);
            ChildWindowFromPointEx(h, client, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT)
        };
        if child.0.is_null() || child == h {
            break;
        }
        h = child;
    }
    owned_by(h, target).then_some(h)
}

/// Scroll a window that others cover. A posted wheel message does nothing
/// there in a browser: Chromium hands it to whatever window is on top at the
/// point. True when a scrollable part under the point moved.
fn scroll_behind(h: HWND, p: POINT, vertical: bool, delta: i16) -> bool {
    // SAFETY: COM is initialized (MTA) by win::init; pattern calls on live
    // elements of the target's window, whose owner was checked.
    let scroll = || unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let root = uia.ElementFromHandle(GetAncestor(h, GA_ROOT))?;
        let can = uia.CreatePropertyCondition(UIA_IsScrollPatternAvailablePropertyId, &VARIANT::from(true))?;
        let all = root.FindAll(TreeScope_Subtree, &can)?;
        let mut parts = Vec::new();
        for i in 0..all.Length()? {
            let e = all.GetElement(i)?;
            let r = e.CurrentBoundingRectangle()?;
            if p.x < r.left || p.y < r.top || p.x >= r.right || p.y >= r.bottom {
                continue;
            }
            parts.push((i64::from(r.right - r.left) * i64::from(r.bottom - r.top), r, e));
        }
        parts.sort_by_key(|(area, ..)| *area); // the innermost first, as the wheel does
        for (_, r, e) in parts {
            let Ok(s) = e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) else { continue };
            let (able, at, view, side) = if vertical {
                (s.CurrentVerticallyScrollable()?, s.CurrentVerticalScrollPercent()?, s.CurrentVerticalViewSize()?, r.bottom - r.top)
            } else {
                (s.CurrentHorizontallyScrollable()?, s.CurrentHorizontalScrollPercent()?, s.CurrentHorizontalViewSize()?, r.right - r.left)
            };
            if !able.as_bool() {
                continue;
            }
            let Some(to) = background::scroll_percent(at, view, f64::from(side), vertical, delta) else { continue };
            let still = UIA_ScrollPatternNoScroll;
            if vertical { s.SetScrollPercent(still, to)? } else { s.SetScrollPercent(to, still)? }
            return Ok(true);
        }
        windows::core::Result::Ok(false)
    };
    scroll().unwrap_or(false)
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(|e| {
        // The window closed meanwhile (a dialog, a menu): the next picture shows it.
        if e.code() == ERROR_INVALID_WINDOW_HANDLE.to_hresult() {
            "off_target_window".into()
        } else {
            err("post")(e)
        }
    })
}

/// Whether a thread sleeps until its next message, so its queue is empty: it
/// took everything posted to it. None: Windows did not say.
fn waits_for_messages(pid: u32, thread: u32) -> Option<bool> {
    const WAITING: u32 = 5;
    const FOR_A_MESSAGE: u32 = 13; // KWAIT_REASON::WrUserRequest
    let mut buf: Vec<u64> = vec![0; 1 << 17];
    loop {
        let (mut need, room) = (0u32, (buf.len() * 8) as u32);
        // SAFETY: writes at most `room` bytes to the buffer.
        let status = unsafe {
            NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), room, &mut need)
        };
        if status.is_ok() {
            break;
        }
        if need <= room || need > 1 << 26 {
            return None;
        }
        buf.resize(need as usize / 8 + (1 << 13), 0);
    }
    let (base, end) = (buf.as_ptr().cast::<u8>(), buf.len() * 8);
    let (head, each) = (size_of::<SYSTEM_PROCESS_INFORMATION>(), size_of::<SYSTEM_THREAD_INFORMATION>());
    let mut at = 0;
    while at + head <= end {
        // SAFETY: inside the buffer Windows filled; read by copy.
        let p = unsafe { base.add(at).cast::<SYSTEM_PROCESS_INFORMATION>().read_unaligned() };
        if p.UniqueProcessId.0 as usize == pid as usize {
            for i in 0..p.NumberOfThreads as usize {
                let from = at + head + i * each;
                if from + each > end {
                    return None;
                }
                // SAFETY: as above.
                let t = unsafe { base.add(from).cast::<SYSTEM_THREAD_INFORMATION>().read_unaligned() };
                if t.ClientId.UniqueThread.0 as usize == thread as usize {
                    return Some(t.ThreadState == WAITING && t.WaitReason == FOR_A_MESSAGE);
                }
            }
            return None;
        }
        if p.NextEntryOffset == 0 {
            return None;
        }
        at += p.NextEntryOffset as usize;
    }
    None
}

/// Wait until the target took what was posted to it. A fixed wait is not
/// enough for an app just opened or a busy computer, and an answered message
/// is not either: it may pass the ones before it.
fn taken(h: HWND) {
    let mut pid = 0;
    // SAFETY: plain query with a valid out pointer.
    let thread = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let since = Instant::now();
    let mut quiet = 0;
    while since.elapsed() < TAKEN_WITHIN {
        match waits_for_messages(pid, thread) {
            None => return,
            Some(true) => quiet += 1,
            Some(false) => quiet = 0,
        }
        if quiet == 2 {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
const TAKEN_WITHIN: Duration = Duration::from_millis(1500);

/// Time for the target to take a posted key before the text behind it.
const AFTER_KEY: Duration = Duration::from_millis(100);
thread_local! {
    static LAST_KEY: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Text was posted and no key since.
    static TEXT_BEFORE: Cell<bool> = const { Cell::new(false) };
}

/// The target's thread takes the left button as down, as it is for the app
/// that got the messages. Without it, a drag the app gives to Windows ends at
/// once, and drops what it carries where the user's pointer is.
struct ButtonDown {
    ours: u32,
    theirs: u32,
}

impl ButtonDown {
    fn on(h: HWND) -> Option<ButtonDown> {
        // SAFETY: plain calls on live threads; undone in `drop`.
        unsafe {
            let (ours, theirs) = (GetCurrentThreadId(), GetWindowThreadProcessId(h, None));
            if !AttachThreadInput(ours, theirs, true).as_bool() {
                return None;
            }
            let on = ButtonDown { ours, theirs };
            on.set(0x80).then_some(on)
        }
    }

    fn set(&self, state: u8) -> bool {
        let mut keys = [0u8; 256];
        // SAFETY: a buffer of the size the calls ask for.
        unsafe {
            if GetKeyboardState(&mut keys).is_err() {
                return false;
            }
            keys[VK_LBUTTON.0 as usize] = state;
            SetKeyboardState(&keys).is_ok()
        }
    }
}

impl Drop for ButtonDown {
    fn drop(&mut self) {
        self.set(0);
        // SAFETY: undoes the attachment made in `on`.
        let _ = unsafe { AttachThreadInput(self.ours, self.theirs, false) };
    }
}

/// A drag from one place to another that the app gave to Windows (a card on a
/// board, a file) follows the real mouse, not the messages: it would end where
/// the user's pointer is, even in another app. It is called off, and the
/// planner told.
fn end_system_drag(h: HWND, at: isize) -> Result<(), String> {
    let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries on a live window's thread; the structure says its size.
    let held = unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(h, None), &mut gui) }.is_ok();
    let class = probe::class_name(gui.hwndCapture);
    if !held || class != "CLIPBRDWNDCLASS" {
        return Ok(());
    }
    let _ = post(gui.hwndCapture, background::WM_KEYDOWN, 0x1B, 1);
    let _ = post(h, background::WM_LBUTTONUP, 0, at);
    Err("bad_command: this drag follows the real mouse, which Background does not use".into())
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    let mut pressed = None;
    let mut button: Option<ButtonDown> = None;
    for m in msgs {
        if matches!(m, Msg::Char { .. }) && let Some(at) = LAST_KEY.get() {
            // An app that gets a key looks in its queue for the character that
            // goes with it: one posted right behind Return is taken for it and
            // lost (LibreOffice: "=B2-C2" on a new row arrived as "B2-C2").
            // The same after a click that ends the edit of another cell. The
            // key or click may be the line before this one.
            std::thread::sleep(AFTER_KEY.saturating_sub(at.elapsed()));
            LAST_KEY.set(None);
            let h = match focus {
                Some(h) => h,
                None => *focus.insert(focus_window(target)?),
            };
            taken(h);
            focus = None; // the key or click may have moved it (Tab in a dialog)
        }
        if matches!(m, Msg::Key { .. }) && TEXT_BEFORE.replace(false) {
            // A Return that comes while the app is still busy with the text
            // before it is lost (LibreOffice, reading a dictionary at the
            // first word: two lines of a list became one).
            taken(match focus {
                Some(h) => h,
                None => *focus.insert(focus_window(target)?),
            });
        }
        if matches!(m, Msg::Key { .. } | Msg::Mouse { .. }) {
            LAST_KEY.set(Some(Instant::now()));
        }
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                let h = target_at(screen, target).ok_or("off_target_window")?;
                // WPF looks for the real mouse at every press, and takes none
                // that comes while it is elsewhere: a click did nothing and
                // was told as done.
                if wparam != 0 && probe::class_name(h).starts_with("HwndWrapper[") {
                    return Err("bad_command: this program takes no clicks by position in Background".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                    CLICKED.store(GetAncestor(h, GA_ROOT).0 as isize, Ordering::Relaxed);
                }
                // Posted to an app that Windows stretches (an old program on a
                // display at 125%), the point is translated by Windows.
                let at = background::point_lparam(client.x, client.y);
                // SAFETY: a plain query on a window of the target.
                let doubles = || unsafe { GetClassLongW(h, GCL_STYLE) } & CS_DBLCLKS.0 != 0;
                let msg = background::plain_press(msg).filter(|_| !doubles()).unwrap_or(msg);
                if msg == background::WM_MOUSEMOVE && wparam != 0 && button.is_none() {
                    button = Some(ButtonDown::on(h).ok_or("bad_command: this drag follows the real mouse, which Background does not use")?);
                }
                // Tk asks Windows whether the button is down instead of reading
                // the message: a click is nothing to it otherwise.
                let tk = probe::class_name(h).starts_with("Tk");
                if tk && wparam != 0 && button.is_none() {
                    button = ButtonDown::on(h);
                } else if tk && wparam == 0 && button.is_some() {
                    taken(h);
                    button = None;
                }
                post(h, msg, wparam, at)?;
                pressed = (wparam != 0).then_some((h, at));
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                let h = target_at(screen, target).ok_or("off_target_window")?;
                // SAFETY: plain query; the result is only compared.
                let seen = unsafe { WindowFromPoint(screen) };
                if !owned_by(seen, target) && scroll_behind(h, screen, msg == background::WM_MOUSEWHEEL, delta) {
                    continue;
                }
                for part in keys::notches(delta.into()) {
                    let at = background::point_lparam(screen.x, screen.y);
                    post(h, msg, ((part as i16 as u16) as usize) << 16, at)?;
                }
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
                TEXT_BEFORE.set(true);
            }
            Msg::Sleep { ms } => {
                std::thread::sleep(Duration::from_millis(ms));
                if let Some((h, at)) = pressed {
                    end_system_drag(h, at)?;
                }
            }
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// An input record that does nothing, tagged as the agent's.
pub fn touch() {
    send(&[Record::Mouse { dx: 0, dy: 0, data: 0, flags: 0 }]);
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| owned_by(HWND(w as *mut _), t));
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let driven = keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut send,
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                watch.check(held)
            },
        );
        self.held_layout.after_batch(&self.held, layout);
        driven?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}

#[cfg(test)]
mod idle_tests {
    use super::*;
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, PostThreadMessageW, WM_QUIT};

    /// A thread that waits for messages is told from one that works.
    #[test]
    fn a_thread_with_nothing_left_to_take_is_seen() {
        let (tx, rx) = std::sync::mpsc::channel();
        let waiting = std::thread::spawn(move || unsafe {
            tx.send(GetCurrentThreadId()).unwrap();
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
        });
        let id = rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let (pid, me) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
        assert_eq!(waits_for_messages(pid, id), Some(true));
        assert_eq!(waits_for_messages(pid, me), Some(false), "this one is running");
        let started = Instant::now();
        waits_for_messages(pid, id);
        println!("one look: {:?}", started.elapsed());
        unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap() };
        waiting.join().unwrap();
    }
}
