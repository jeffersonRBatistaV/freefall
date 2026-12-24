//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freefall_client_core::backend::{named_option, Accessibility, AxAction, KEYS_ONLY, NO_OPTION};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationRangeValuePattern, IUIAutomationTextPattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, UIA_TextPatternId, IUIAutomationTogglePattern, IUIAutomationValuePattern, UIA_RangeValuePatternId, TreeScope_Descendants, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_EditControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_ListItemControlTypeId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_WindowIsModalPropertyId,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Controls::{COMBOBOXINFO, GetComboBoxInfo};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CB_GETCURSEL, CBN_EDITCHANGE, CBN_EDITUPDATE, CBN_SELCHANGE, CBN_SELENDOK, EN_CHANGE, GA_ROOT, GetAncestor, GetDlgCtrlID, GetForegroundWindow, GetParent,
    GetWindowThreadProcessId, IsChild, IsWindowVisible, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COMMAND, WM_NULL,
};
use windows::core::{Interface, BSTR};

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
    assert!(UIA_SelectionItemIsSelectedPropertyId.0 == property::IS_SELECTED);
    assert!(UIA_ToggleToggleStatePropertyId.0 == property::TOGGLE_STATE);
    assert!(UIA_HasKeyboardFocusPropertyId.0 == property::HAS_KEYBOARD_FOCUS);
    assert!(UIA_NativeWindowHandlePropertyId.0 == property::NATIVE_WINDOW_HANDLE);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;
/// Each cell asks the app: a sheet with thousands must not hold every look.
const CELLS_WITHIN: std::time::Duration = std::time::Duration::from_millis(250);

/// A press on something a dialog blocks, or that just closed, is for the
/// planner to correct: as an unknown error it ended the whole task.
fn act_error(e: windows::core::Error) -> String {
    const NOT_ENABLED: u32 = 0x8004_0200; // UIA_E_ELEMENTNOTENABLED
    const NOT_AVAILABLE: u32 = 0x8004_0201; // UIA_E_ELEMENTNOTAVAILABLE
    match e.code().0 as u32 {
        NOT_ENABLED => "element_disabled".into(),
        NOT_AVAILABLE => "stale_target".into(),
        _ => format!("uia: act: {e}"),
    }
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

/// A cached number property; None when the element does not have it.
unsafe fn cached_i32(e: &IUIAutomationElement, id: i32) -> Option<i32> {
    // SAFETY: a cached read on an element from this thread's UIA client.
    // Without the default value an unsupported property is not a number.
    let v = unsafe { e.GetCachedPropertyValueEx(UIA_PROPERTY_ID(id), true) }.ok()?;
    i32::try_from(&v).ok()
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
    /// While a window is read: the process that made it for the app, and the app.
    helper: Option<(u32, u32)>,
    /// Time this read spent on what the cells of tables say.
    cells: std::time::Duration,
}

/// How long one read or action waits for an app that does not answer.
const GIVES_UP_MS: u32 = 8000;

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            // Windows 8's object lets a call to an app that hangs give up; by
            // default it waits 20 seconds, and the brain ends a session that
            // is silent for that long.
            let uia: IUIAutomation = match CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) {
                Ok(uia) => {
                    let _ = uia.SetTransactionTimeout(GIVES_UP_MS);
                    if background {
                        // On by default: every press asked for its window to
                        // come to the front and waited two seconds when it
                        // could not. Nothing here may come to the front.
                        let _ = uia.SetAutoSetFocus(false);
                    }
                    uia.cast().map_err(err("CUIAutomation8"))?
                }
                Err(_) => CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?,
            };
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in property::DIALOG.into_iter().chain(property::STATE) {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                background,
                uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
                helper: None,
                cells: std::time::Duration::ZERO,
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                has_keyboard_focus: e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
                native_window: e.CachedNativeWindowHandle().map(|h| h.0 as isize).unwrap_or(0),
                process_id: match (e.CachedProcessId().unwrap_or(0) as u32, self.helper) {
                    (pid, Some((helper, app))) if pid == helper => app,
                    (pid, _) => pid,
                },
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog: cached_bool(e, property::IS_DIALOG),
                is_modal: cached_bool(e, property::WINDOW_IS_MODAL),
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if uia::reads_cell(control_type, is_password, under_password)
                && self.cells < CELLS_WITHIN
                && r.right > r.left
            {
                let t = std::time::Instant::now();
                if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    && let Ok(v) = p.CurrentValue()
                    && !v.is_empty()
                {
                    out.value = Some(uia::clip_value(&v.to_string()));
                }
                self.cells += t.elapsed();
            }
            if control_type == uia::control::SLIDER
                && !is_password
                && !under_password
                && out.value.as_deref().unwrap_or_default().is_empty()
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(v.to_string());
            }
            if !is_password && !under_password && out.value.is_none() {
                let toggle = cached_i32(e, property::TOGGLE_STATE);
                let state = uia::state(control_type, toggle, cached_bool(e, property::IS_SELECTED));
                out.value = state.map(Into::into);
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    /// The native drop-down whose open list has this option: its list is often
    /// a window of its own.
    fn combo_of(&self, option: usize) -> Option<IUIAutomationElement> {
        fn all<'a>(e: &'a UiaElement, out: &mut Vec<&'a UiaElement>) {
            out.push(e);
            e.children.iter().for_each(|c| all(c, out));
        }
        let mut found = Vec::new();
        self.last.iter().for_each(|r| all(r, &mut found));
        let lists: Vec<isize> = found.iter().filter(|e| e.native_window != 0 && uia::holds(e, option)).map(|e| e.native_window).collect();
        let combo = found.iter().filter(|e| e.control_type == uia::control::COMBO_BOX && e.native_window != 0).find(|e| {
            let mut info = COMBOBOXINFO { cbSize: size_of::<COMBOBOXINFO>() as u32, ..Default::default() };
            uia::holds(e, option)
                // SAFETY: a plain query; the structure says its size.
                || unsafe { GetComboBoxInfo(probe::hwnd(e.native_window), &mut info) }.is_ok() && lists.contains(&(info.hwndList.0 as isize))
        })?;
        self.store.get(combo.handle).cloned()
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

/// A classic control is a window of its own: its program is told directly that
/// it has the focus, which brings nothing to the front. Through UI Automation
/// each field took four seconds.
fn focus_native(live: &IUIAutomationElement) -> bool {
    // SAFETY: plain calls on a window of the target and its thread; the
    // attachment is undone before returning.
    unsafe {
        let Ok(h) = live.CurrentNativeWindowHandle() else { return false };
        if h.0.is_null() || GetAncestor(h, GA_ROOT) == h || !IsWindowVisible(h).as_bool() || !IsWindowEnabled(h).as_bool() {
            return false;
        }
        let (ours, theirs) = (GetCurrentThreadId(), GetWindowThreadProcessId(h, None));
        let front = GetForegroundWindow();
        // The user is in another window of that program: it would take their keys.
        if theirs == 0 || (GetWindowThreadProcessId(front, None) == theirs && GetAncestor(h, GA_ROOT) != front) {
            return false;
        }
        // One that does not answer would hold this thread too.
        if SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 500, None).0 == 0 {
            return false;
        }
        if !AttachThreadInput(ours, theirs, true).as_bool() {
            return false;
        }
        let _ = SetFocus(Some(h));
        let now = GetFocus();
        let _ = AttachThreadInput(ours, theirs, false);
        // A combo box hands it to the field inside it.
        now == h || IsChild(h, now).as_bool()
    }
}

/// Keyboard focus inside its window. SetFocus also asks for the window to come
/// to the front, and waits two seconds when it may not: in Background the
/// older interface's "take focus" is tried first, which moves only the focus.
fn focus(live: &IUIAutomationElement, background: bool) -> windows::core::Result<()> {
    const TAKE_FOCUS: i32 = 1; // SELFLAG_TAKEFOCUS
    // SAFETY: pattern calls on a live element of the bound target.
    unsafe {
        if background && focus_native(live) {
            return Ok(());
        }
        if background
            && let Ok(p) = live.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
        {
            if p.Select(TAKE_FOCUS).is_ok() {
                for _ in 0..15 {
                    if live.CurrentHasKeyboardFocus().is_ok_and(|b| b.as_bool()) {
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        live.SetFocus()
    }
}

/// A press that is not waited for to the end: a classic button answers only
/// when the dialog it opened is closed, and the session was gone by then. What
/// it did shows on the screen.
fn press(live: &IUIAutomationElement, act: UiaAct) -> windows::core::Result<()> {
    const ANSWERS_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);
    struct Element(IUIAutomationElement);
    // SAFETY: UI Automation's client objects are free-threaded, and every
    // thread here is in the multithreaded apartment (win::init).
    unsafe impl Send for Element {}
    let (done, answer) = std::sync::mpsc::channel();
    let live = Element(live.clone());
    std::thread::spawn(move || {
        let live = live;
        let e = &live.0;
        // SAFETY: pattern calls on a live element of the bound target.
        let r = unsafe {
            match act {
                UiaAct::Invoke => {
                    e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).and_then(|p| p.Invoke())
                }
                UiaAct::Toggle => {
                    e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).and_then(|p| p.Toggle())
                }
                UiaAct::Select => e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                _ => e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
            }
        };
        let _ = done.send(r);
    });
    answer.recv_timeout(ANSWERS_WITHIN).unwrap_or(Ok(()))
}

/// A slider to a value. Text was added to the value it had, as in a field:
/// "70" on one at 50 made 5070, which it took as its maximum, 100.
fn slide(live: &IUIAutomationElement, text: &str) -> Result<&'static str, String> {
    let want = uia::slider_number(text).ok_or("bad_command: a slider takes a number")?;
    // SAFETY: RangeValuePattern on a live, non-password element of the target.
    unsafe {
        let p = live
            .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
            .map_err(|_| "bad_command: this slider cannot be set by number: drag it")?;
        if p.CurrentIsReadOnly().is_ok_and(|b| b.as_bool()) {
            return Err("bad_command: the slider is read-only".into());
        }
        if let (Ok(min), Ok(max)) = (p.CurrentMinimum(), p.CurrentMaximum())
            && max > min
            && !(min..=max).contains(&want)
        {
            return Err(format!("bad_command: this slider goes from {min} to {max}"));
        }
        p.SetValue(want).map_err(act_error)?;
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if p.CurrentValue().is_ok_and(|v| (v - want).abs() < 1e-3) {
                return Ok("ax-value");
            }
        }
        match p.CurrentValue() {
            Ok(v) => Err(format!("bad_command: the slider is at {v}, it did not take {want}")),
            Err(_) => Err("bad_command: the slider did not take that value".into()),
        }
    }
}

/// A drop-down that only takes one of its options says nothing when it drops
/// a text: "Elige…" plus "Ana Ruiz" was reported as typed, and the form went
/// out without it. Tried once more as the whole value, then refused.
/// `whole`: the list tells all its options, not only those in view.
fn choose(
    uia: &IUIAutomation,
    live: &IUIAutomationElement,
    before: &str,
    text: &str,
    whole: bool,
    pid: u32,
) -> Result<(), String> {
    // SAFETY: ValuePattern on a live, non-password element of the target.
    let value = || unsafe {
        live.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|p| p.CurrentValue())
            .map(|v| v.to_string())
    };
    // The box inside shows what is really chosen: LibreOffice answered "C" for
    // the list, kept "A" inside, and sorted by the wrong column.
    // SAFETY: a search and ValuePattern under the same live element.
    let field = || unsafe {
        let edit = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0)).ok()?;
        live.FindFirst(TreeScope_Descendants, &edit).ok()
    };
    // SAFETY: ValuePattern on that field.
    let inside = || unsafe {
        let p = field()?.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
        p.CurrentValue().ok().map(|v| v.to_string())
    };
    let took = || {
        for _ in 0..6 {
            // Unreadable or gone: the app took it (a page that moved on).
            if value().map_or(true, |v| v != before && inside().is_none_or(|i| i == v)) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        before == text // it was already the value
    };
    if took() {
        return Ok(());
    }
    // One to type in ("File name:"): what is typed need not be an option, and
    // its list stays closed (opened, it hung the file dialog).
    if whole && let Some(field) = field() {
        // SAFETY: ValuePattern on the field inside the same live element.
        let set = unsafe {
            field
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|p| p.SetValue(&BSTR::from(text)))
        };
        if set.is_ok() && inside().as_deref() == Some(text) {
            tell(&field, pid);
            return Ok(());
        }
    }
    // SAFETY: as above.
    let set = unsafe {
        live.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|p| p.SetValue(&BSTR::from(text)))
    };
    if set.is_ok() && took() {
        return Ok(());
    }
    match pick(uia, live, text) {
        Ok(Picked::Yes) if took() => return Ok(()),
        // Keys would leave it on another option: "Save as" went out as csv.
        Ok(Picked::NotListed) if whole => return Err(NO_OPTION.into()),
        _ => {}
    }
    Err("bad_command: the list did not take that text".into())
}

/// Tell the dialog around a classic Windows control that its value changed, as
/// the control does when a person changes it. A value set through UI Automation
/// does not: "Save as" showed the new name and type and saved over the old file.
fn tell(live: &IUIAutomationElement, pid: u32) {
    // SAFETY: plain query on a live element.
    if let Ok(h) = unsafe { live.CurrentNativeWindowHandle() }
        && !h.is_invalid()
    {
        tell_window(h, pid);
    }
}

fn tell_window(h: HWND, pid: u32) {
    // SAFETY: plain window queries; the messages carry no pointers.
    let send = |to: HWND, m: u32, w: usize, l: isize| unsafe {
        let mut out = 0usize;
        let ok = SendMessageTimeoutW(to, m, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG, 1000, Some(&mut out));
        (ok.0 != 0).then_some(out)
    };
    let is = |h: HWND, class: &str| uia::is_classic(&probe::class_name(h), class);
    let parent = |h: HWND| unsafe { GetParent(h) }.unwrap_or_default();
    let (control, codes): (HWND, &[u32]) = if is(h, "Edit") && is(parent(h), "ComboBox") {
        (parent(h), &[CBN_EDITUPDATE, CBN_EDITCHANGE])
    } else if is(h, "Edit") {
        (h, &[EN_CHANGE])
    } else if !is(h, "ComboBox") {
        return;
    } else if send(h, CB_GETCURSEL, 0, 0).is_some_and(|i| i as i32 >= 0) {
        (h, &[CBN_SELENDOK, CBN_SELCHANGE])
    } else {
        (h, &[CBN_EDITUPDATE, CBN_EDITCHANGE])
    };
    let to = parent(control);
    let owner = probe::pid_of(to);
    // SAFETY: a plain query.
    let id = unsafe { GetDlgCtrlID(control) as usize & 0xffff };
    if to.is_invalid() || owner != pid {
        return;
    }
    for code in codes {
        send(to, WM_COMMAND, (*code as usize) << 16 | id, control.0 as isize);
    }
}

enum Picked {
    Yes,
    NotListed,
    /// It showed no options, or the wanted one is disabled.
    No,
}

/// Open the list, press the option with that name, close it again.
fn pick(uia: &IUIAutomation, live: &IUIAutomationElement, text: &str) -> windows::core::Result<Picked> {
    // SAFETY: pattern calls on a live element of the target and its options.
    unsafe {
        let list = live.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)?;
        list.Expand()?;
        let item = VARIANT::from(UIA_ListItemControlTypeId.0);
        let items = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &item)?;
        let mut end = Picked::No;
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let all = live.FindAll(TreeScope_Subtree, &items)?;
            let mut names = Vec::new();
            for i in 0..all.Length()? {
                names.push(all.GetElement(i)?.CurrentName()?.to_string());
            }
            if !names.is_empty() {
                end = Picked::NotListed;
            }
            if let Some(i) = named_option(&names, text) {
                let option = all.GetElement(i as i32)?;
                if !option.CurrentIsEnabled()?.as_bool() {
                    end = Picked::No;
                    break;
                }
                if let Ok(p) = option.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                    p.Invoke()?;
                } else {
                    option
                        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)?
                        .Select()?;
                }
                let _ = list.Collapse(); // often closed by the choice
                return Ok(Picked::Yes);
            }
        }
        let _ = list.Collapse();
        Ok(end)
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        self.cells = std::time::Duration::ZERO;
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        let windows = probe::windows();
        let classes: Vec<(isize, String)> = winlist::paint_order(&windows, target)
            .into_iter()
            .rev()
            .map(|(hwnd, _)| (hwnd, probe::class_name(probe::hwnd(hwnd))))
            .collect();
        let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
        for hwnd in winlist::ax_windows(&classes) {
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root_hwnd) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root_hwnd), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let made_by = probe::real_pid_of(probe::hwnd(hwnd));
            self.helper = (made_by != pid && root_hwnd == hwnd).then_some((made_by, pid));
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        // Keys in Background go to the target's focus window even while
        // another app is in front (UIA then reports no keyboard focus).
        if let Ok(h) = super::input::focus_window(target) {
            for e in &mut self.last {
                uia::mark_focus_window(e, h.0 as isize);
            }
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn caret_to_end(&mut self, target: TargetBinding, field: &AxElement) -> Result<(), String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, field, &start, target).filter(|e| !e.is_password).ok_or("stale_target")?;
        let live = self.store.get(found.handle).ok_or("stale_target")?;
        // SAFETY: TextPattern on a live, non-password element of the target.
        let put = || unsafe {
            let all = live.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)?.DocumentRange()?;
            all.MoveEndpointByRange(TextPatternRangeEndpoint_Start, &all.Clone()?, TextPatternRangeEndpoint_End)?;
            all.Select()
        };
        put().map_err(act_error)
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        if e.control_type == uia::control::SLIDER
            && !e.is_password
            && let AxAction::Insert(text) | AxAction::Replace(text) = action
        {
            return slide(&live, text);
        }
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_) | AxAction::Replace(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        let in_libreoffice = self.last.iter().any(|r| r.class_name.starts_with("SAL") && uia::holds(r, e.handle));
        // LibreOffice shows a value set this way and goes on with the old one.
        if matches!(act, UiaAct::SetValue(_))
            && self.background
            && e.control_type != uia::control::COMBO_BOX
            && in_libreoffice
        {
            return Err(KEYS_ONLY.into());
        }
        // An option of an open native drop-down: selecting it there only marks
        // it, and the box kept the value it had.
        if matches!(act, UiaAct::Select | UiaAct::Invoke | UiaAct::DefaultAction)
            && e.control_type == uia::control::LIST_ITEM
            && let Some(combo) = self.combo_of(e.handle)
        {
            // SAFETY: pattern calls on a live element of the bound target.
            let before = unsafe {
                combo
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.CurrentValue())
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            };
            choose(&self.uia, &combo, &before, &e.name, true, target.pid as u32)?;
            tell(&combo, target.pid as u32);
            // SAFETY: as above.
            unsafe {
                if let Ok(p) = combo.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                    let _ = p.Collapse();
                }
            }
            return Ok(act.via());
        }
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke | UiaAct::Toggle | UiaAct::Select | UiaAct::Expand | UiaAct::DefaultAction => {
                    press(&live, act.clone())
                }
                UiaAct::Focus => focus(&live, self.background),
                UiaAct::SetValue(v) => {
                    if self.background {
                        let _ = focus(&live, true); // the keys after it go to this field
                    }
                    live.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .and_then(|p| p.SetValue(&BSTR::from(v.as_str())))
                }
            }
        }
        .map_err(act_error)?;
        if let (UiaAct::SetValue(_), AxAction::Insert(text) | AxAction::Replace(text)) = (&act, action)
            && e.control_type == uia::control::COMBO_BOX
            && !text.is_empty()
        {
            choose(&self.uia, &live, current.as_deref().unwrap_or_default(), text, !in_libreoffice, target.pid as u32)?;
        }
        if matches!(act, UiaAct::SetValue(_)) {
            tell(&live, target.pid as u32);
        }
        Ok(act.via())
    }
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn a_blocked_or_closed_element_is_not_the_end_of_the_task() {
        let of = |code: u32| act_error(windows::core::Error::from_hresult(windows::core::HRESULT(code as i32)));
        assert_eq!(of(0x8004_0200), "element_disabled");
        assert_eq!(of(0x8004_0201), "stale_target");
        assert!(of(0x8000_4005).starts_with("uia: act: "));
    }

    use std::cell::RefCell;
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, w};

    thread_local! {
        static HEARD: RefCell<Vec<(u32, u32)>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn parent(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_COMMAND {
            HEARD.with_borrow_mut(|v| v.push((w.0 as u32 & 0xffff, w.0 as u32 >> 16)));
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    /// Hidden windows with the real Windows controls of a "Save as" dialog.
    #[test]
    fn a_dialog_hears_of_a_new_name_and_a_new_type() {
        unsafe {
            let class = w!("FreefallNoticeTest");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(parent), lpszClassName: class, ..Default::default() });
            let make = |class: PCWSTR, style: u32, to: Option<HWND>, id: isize| {
                let menu = (id != 0).then_some(HMENU(id as *mut _));
                let style = WINDOW_STYLE(style);
                CreateWindowExW(Default::default(), class, w!(""), style, 0, 0, 200, 200, to, menu, None, None).unwrap()
            };
            let top = make(class, 0, None, 0);
            let kind = make(w!("COMBOBOX"), WS_CHILD.0 | CBS_DROPDOWNLIST as u32, Some(top), 7);
            let name = make(w!("COMBOBOX"), WS_CHILD.0 | CBS_DROPDOWN as u32, Some(top), 8);
            let plain = make(w!("EDIT"), WS_CHILD.0, Some(top), 9);
            let text = LPARAM(w!("Excel 2007").0 as isize);
            SendMessageW(kind, CB_ADDSTRING, None, Some(text));
            SendMessageW(kind, CB_SETCURSEL, Some(WPARAM(0)), None);
            let heard = |h: HWND, pid: u32| {
                HEARD.with_borrow_mut(Vec::clear);
                tell_window(h, pid);
                HEARD.with_borrow(Vec::clone)
            };
            let me = GetCurrentProcessId();
            assert_eq!(heard(kind, me), [(7, CBN_SELENDOK), (7, CBN_SELCHANGE)]);
            let edit = GetWindow(name, GW_CHILD).unwrap();
            assert_eq!(heard(edit, me), [(8, CBN_EDITUPDATE), (8, CBN_EDITCHANGE)]);
            assert_eq!(heard(name, me), [(8, CBN_EDITUPDATE), (8, CBN_EDITCHANGE)]);
            assert_eq!(heard(plain, me), [(9, EN_CHANGE)]);
            assert_eq!(heard(top, me), [], "only for the classic controls");
            assert_eq!(heard(kind, me + 1), [], "never to another program");
            DestroyWindow(top).unwrap();
        }
    }
}
