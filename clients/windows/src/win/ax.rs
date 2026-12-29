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
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationRangeValuePattern, IUIAutomationTextPattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, UIA_TextPatternId, IUIAutomationTogglePattern, IUIAutomationValuePattern, UIA_RangeValuePatternId, TreeScope_Descendants, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_EditControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_ListItemControlTypeId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_WindowIsModalPropertyId,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Controls::{COMBOBOXINFO, GetComboBoxInfo, TCM_SETCURFOCUS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, GetClientRect, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, CB_GETCURSEL, CBN_EDITCHANGE, CBN_EDITUPDATE, CBN_SELCHANGE, CBN_SELENDOK, EN_CHANGE, GA_ROOT, LBN_SELCHANGE, GetAncestor, GetDlgCtrlID, GetForegroundWindow, GetParent,
    GetWindowThreadProcessId, IsChild, IsWindowVisible, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COMMAND, WM_GETTEXT, WM_KEYDOWN, WM_KEYUP, WM_NULL, PostMessageW,
};
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SMONTHNAME1, LOCALE_SSHORTDATE};
use windows::core::{BSTR, Interface, PCWSTR};

use super::{browser, probe};
use crate::dates;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::web::{self, Web};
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
    /// What the browser said of the page in the last read, and who said it.
    webs: Vec<(browser::Browser, Web)>,
    /// The page as UI Automation read it, for the presses.
    under: Vec<UiaElement>,
    /// While a window is read: the process that made it for the app, and the app.
    helper: Option<(u32, u32)>,
    /// Time this read spent on what the cells of tables say.
    cells: std::time::Duration,
    /// How this user writes dates.
    style: dates::Style,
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
                webs: Vec::new(),
                under: Vec::new(),
                helper: None,
                cells: std::time::Duration::ZERO,
                style: date_style(),
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let wpf_cell = e.CachedClassName().is_ok_and(|c| uia::is_wpf_cell(control_type, &c.to_string()));
            let control_type = if wpf_cell { uia::control::DATA_ITEM } else { control_type };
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
            if let Some(kind) = uia::date_box(&out).filter(|_| !is_password && !under_password) {
                let said = date_text(e, kind);
                out.value = Some(dates::parse(&said, &self.style).map_or(said, |d| d.to_string()));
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

    /// The page in this window as the browser extension tells it, when one is
    /// connected and has it. Otherwise what UI Automation read stays.
    fn ask_browser(&mut self, root: &mut UiaElement, frame: [u32; 2]) {
        const WITHIN: std::time::Duration = std::time::Duration::from_millis(700);
        let browsers = browser::connected();
        if browsers.is_empty() || !root.class_name.starts_with("Chrome_WidgetWin") {
            return;
        }
        let Some(doc) = web::document(root) else { return };
        // SAFETY: ValuePattern of a document is its address; a live element.
        let url = self.store.get(doc.handle).and_then(|d| unsafe {
            d.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|p| p.CurrentValue()).ok()
        });
        let Some(url) = url.map(|u| u.to_string()).filter(|u| u.starts_with("http")) else { return };
        for b in browsers {
            let Ok(mut said) = b.ask(serde_json::json!({ "op": "snapshot", "url": url }), WITHIN) else { continue };
            let pages: Vec<web::Page> = serde_json::from_value(said["pages"].take()).unwrap_or_default();
            // Two windows of the same shape on one address: nobody can say which.
            let mut fit = pages.iter().filter(|p| web::fits(doc, p));
            let (Some(page), None) = (fit.next(), fit.next()) else { continue };
            self.under.push(doc.clone());
            let first = self.webs.len();
            let webs = web::lay_over(root, page, web::FIRST + first, frame);
            self.webs.extend(webs.into_iter().map(|w| (b.clone(), w)));
            return;
        }
    }

    fn web(&self, handle: usize) -> Option<&(browser::Browser, Web)> {
        self.webs.get(handle.checked_sub(web::FIRST)?)
    }

    /// The live element behind a handle, a page's through its twin.
    fn live(&self, handle: usize) -> Option<IUIAutomationElement> {
        let handle = self.web(handle).map_or(Some(handle), |(_, w)| w.twin)?;
        self.store.get(handle).cloned()
    }

    /// Do it in the page. None: it goes the usual way, by its twin.
    fn act_in_page(&self, e: &UiaElement, action: &AxAction) -> Option<Result<&'static str, String>> {
        const WITHIN: std::time::Duration = std::time::Duration::from_secs(2);
        let (b, w) = self.web(e.handle)?;
        // "fill": all of a plain field, the end of a rich text.
        let replace = match action {
            AxAction::Fill(_) => serde_json::json!("fill"),
            other => serde_json::json!(matches!(other, AxAction::Replace(_))),
        };
        let ask = |op: &str, text: &str| {
            b.ask(serde_json::json!({ "op": op, "tab": w.tab, "page": w.page, "ref": w.id, "text": text, "replace": replace }), WITHIN)
        };
        if e.is_password {
            return None;
        }
        let said = match action {
            AxAction::Insert(t) | AxAction::Replace(t) | AxAction::Fill(t) => {
                if let Some(live) = self.live(e.handle).filter(|_| self.background && e.control_type != uia::control::COMBO_BOX) {
                    let _ = focus(&live, true); // the keys after it go to this field
                }
                ask("set", t).map(|_| "ax-value")
            }
            AxAction::Press if e.off || w.twin.is_none() && !matches!(uia::role(e.control_type), "field" | "combobox" | "text" | "image") => ask("press", "").map(|_| "ax-press"),
            _ => return None,
        };
        match said {
            // Refused by the page for a reason the planner can act on. The rest
            // did nothing, unless the browser fell silent halfway.
            Err(why) if why.starts_with("bad_command") || ["stale_target", "element_disabled"].contains(&why.as_str()) => Some(Err(why)),
            Err(why) if why == "timeout" || why.starts_with("browser:") => Some(Err("stale_target".into())),
            Err(_) if w.twin.is_none() => Some(Err("bad_command: element takes no text".into())),
            Err(_) => None,
            Ok(via) => Some(Ok(via)),
        }
    }

    /// A web page's drop-down that holds this option. None when another of its
    /// options has the same name: a value could not tell them apart.
    fn web_combo_of(&self, option: &UiaElement) -> Option<IUIAutomationElement> {
        let combo = self.last.iter().find_map(|r| uia::web_combo_around(r, option))?;
        self.live(combo)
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

/// A click as messages on something a window draws itself. False when it is
/// not there to be clicked: nothing was sent.
fn click_in(live: &IUIAutomationElement, h: HWND) -> bool {
    // SAFETY: plain queries, and messages without pointers to a window of the target.
    unsafe {
        let Ok(r) = live.CurrentBoundingRectangle() else { return false };
        let mut p = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        let mut inside = RECT::default();
        if r.right <= r.left || !ScreenToClient(h, &mut p).as_bool() || GetClientRect(h, &mut inside).is_err() {
            return false;
        }
        if p.x < 0 || p.y < 0 || p.x >= inside.right || p.y >= inside.bottom {
            return false;
        }
        let at = LPARAM(((p.y as isize) << 16) | p.x as isize);
        PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), at).is_ok()
            && PostMessageW(Some(h), WM_LBUTTONDOWN, WPARAM(1), at).is_ok()
            && PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), at).is_ok()
    }
}

/// A menu told to open that is still closed: WPF shuts it when its window is
/// not the active one.
fn stays_shut(live: &IUIAutomationElement) -> bool {
    for _ in 0..6 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: pattern calls on a live element of the bound target.
        let state = unsafe {
            live.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).and_then(|p| p.CurrentExpandCollapseState())
        };
        if !state.is_ok_and(|s| s == ExpandCollapseState_Collapsed) {
            return false;
        }
    }
    true
}

fn date_style() -> dates::Style {
    let info = |kind: u32| {
        let mut buf = [0u16; 80];
        // SAFETY: a plain query into a buffer of its length; None is the user's locale.
        let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), kind, Some(&mut buf)) } as usize;
        String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
    };
    dates::Style::new(&info(LOCALE_SSHORTDATE), (0..12).map(|i| info(LOCALE_SMONTHNAME1 + i)).collect())
}

fn date_text(live: &IUIAutomationElement, kind: uia::DateBox) -> String {
    // SAFETY: a pattern read, or WM_GETTEXT into a buffer of the length told,
    // on a live element of the bound target.
    unsafe {
        if kind == uia::DateBox::Wpf {
            // "1/1/2026 12:00:00 AM": the time is not shown.
            let value = live.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|p| p.CurrentValue());
            return value.map(|v| v.to_string().split(' ').next().unwrap_or_default().to_string()).unwrap_or_default();
        }
        let Ok(h) = live.CurrentNativeWindowHandle() else { return String::new() };
        let mut buf = [0u16; 128];
        let mut n = 0usize;
        SendMessageTimeoutW(h, WM_GETTEXT, WPARAM(buf.len()), LPARAM(buf.as_mut_ptr() as isize), SMTO_ABORTIFHUNG, 500, Some(&mut n));
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }
}

/// A date into a date box. The classic one takes no text: its parts are typed
/// one by one. Which part has the caret is told by what an arrow changes, so
/// it works however the program shows its dates.
fn set_date(live: &IUIAutomationElement, kind: uia::DateBox, text: &str, style: &dates::Style, background: bool) -> Result<&'static str, String> {
    const UP: usize = 0x26;
    const RIGHT: usize = 0x27;
    let want = dates::parse(text, style).ok_or("bad_command: write the date as 2026-03-15")?;
    let mut style = style.clone();
    if kind == uia::DateBox::Wpf {
        // SAFETY: ValuePattern on a live element of the bound target.
        unsafe { live.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|p| p.SetValue(&BSTR::from(want.to_string()))) }
            .map_err(act_error)?;
        let now = dates::parse(&date_text(live, kind), &style);
        return if now == Some(want) { Ok("ax-value") } else { Err("bad_command: the box did not take that date".into()) };
    }
    focus(live, background).map_err(act_error)?;
    // SAFETY: a plain query on a live element.
    let h = unsafe { live.CurrentNativeWindowHandle() }.map_err(act_error)?;
    let keys = |keys: &[usize]| {
        for k in keys {
            let arrow = if *k < 0x30 { 1 << 24 } else { 0 };
            // SAFETY: messages without pointers to a window of the target.
            unsafe {
                let _ = PostMessageW(Some(h), WM_KEYDOWN, WPARAM(*k), LPARAM(1 | arrow));
                let _ = PostMessageW(Some(h), WM_KEYUP, WPARAM(*k), LPARAM(0xC000_0001 | arrow));
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        date_text(live, kind)
    };
    let digits = |s: String| s.bytes().map(|b| b as usize).collect::<Vec<_>>();
    let has_13 = |s: &str| s.split(|c: char| !c.is_ascii_digit()).any(|n| n == "13");
    let mut sure = false;
    for _ in 0..14 {
        let shown = date_text(live, kind);
        let now = dates::parse(&shown, &style).ok_or("bad_command: this box does not show a whole date: click its parts and type each")?;
        if now == want && sure {
            return Ok("ax-value");
        }
        let after = keys(&[UP]);
        let part = dates::parse(&after, &style).and_then(|a| dates::changed(now, a));
        if let Some(p @ (dates::Part::Month | dates::Part::Day)) = part
            && !sure
        {
            // Only a day can be 13: 5/3 may be written either way here.
            let took = has_13(&keys(&[0x31, 0x33, RIGHT, 0x25]));
            sure = true;
            if took != (p == dates::Part::Day) {
                style.day_first = !style.day_first;
            }
            continue;
        }
        match part {
            Some(dates::Part::Year) => keys(&digits(format!("{:04}", want.y))),
            Some(dates::Part::Month) => keys(&digits(want.m.to_string())),
            Some(dates::Part::Day) => keys(&digits(want.d.to_string())),
            None => String::new(), // the name of the day, or a limit
        };
        keys(&[RIGHT]);
    }
    let now = date_text(live, kind);
    Err(format!("bad_command: the box did not take that date, it shows {now}"))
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

/// Close a web page's drop-down: while it is open it takes no value.
fn shut(combo: &IUIAutomationElement) {
    // SAFETY: pattern calls on a live element of the bound target.
    unsafe {
        let Ok(p) = combo.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) else { return };
        if !p.CurrentExpandCollapseState().is_ok_and(|s| s == ExpandCollapseState_Expanded) || p.Collapse().is_err() {
            return;
        }
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if !p.CurrentExpandCollapseState().is_ok_and(|s| s == ExpandCollapseState_Expanded) {
                return;
            }
        }
    }
}

/// Give a web page's drop-down the option with that name, and see it stay.
fn choose_web(combo: &IUIAutomationElement, name: &str) -> bool {
    shut(combo);
    // SAFETY: ValuePattern on a live, non-password element of the target.
    unsafe {
        let Ok(p) = combo.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) else { return false };
        if p.CurrentIsReadOnly().map_or(true, |b| b.as_bool()) || p.SetValue(&BSTR::from(name)).is_err() {
            return false;
        }
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if p.CurrentValue().is_ok_and(|v| v.to_string().trim() == name.trim()) {
                return true;
            }
        }
    }
    false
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
    } else if is(h, "ListBox") {
        (h, &[LBN_SELCHANGE])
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
        self.webs.clear();
        self.under.clear();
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
        let began = std::time::Instant::now();
        for hwnd in winlist::ax_windows(&classes) {
            // One window that does not answer is waited for, not each of them.
            if began.elapsed().as_millis() >= u128::from(GIVES_UP_MS) {
                break;
            }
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
            self.ask_browser(&mut e, frame);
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
        let live = self.live(found.handle).ok_or("stale_target")?;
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
        if let Some(done) = self.act_in_page(&found, action) {
            return done;
        }
        let live = self.live(found.handle).ok_or("bad_command: element has no press action")?;
        let mut e = found;
        if let Some(twin) = self.web(e.handle).and_then(|(_, w)| w.twin) {
            e = self.under.iter().find_map(|d| uia::by_handle(d, twin)).ok_or("stale_target")?.clone();
        }
        e.patterns = Self::patterns(&live);
        if e.control_type == uia::control::SLIDER
            && !e.is_password
            && let AxAction::Insert(text) | AxAction::Replace(text) | AxAction::Fill(text) = action
        {
            return slide(&live, text);
        }
        if let Some(kind) = uia::date_box(&e).filter(|_| !e.is_password)
            && let AxAction::Insert(text) | AxAction::Replace(text) | AxAction::Fill(text) = action
        {
            return set_date(&live, kind, text, &self.style, self.background);
        }
        // A drop-down that takes no text of its own (WPF): its option is chosen.
        if e.control_type == uia::control::COMBO_BOX
            && !e.is_password
            && e.is_enabled
            && !e.patterns.value
            && e.patterns.expand_collapse
            && let AxAction::Insert(text) | AxAction::Replace(text) | AxAction::Fill(text) = action
            && !text.is_empty()
        {
            return match pick(&self.uia, &live, text) {
                Ok(Picked::Yes) => Ok("ax-value"),
                Ok(Picked::NotListed) => Err(NO_OPTION.into()),
                _ => Err("bad_command: the list did not take that text".into()),
            };
        }
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_) | AxAction::Replace(_) | AxAction::Fill(_)) && !e.is_password {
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
        let number = matches!(action, AxAction::Insert(_)) && uia::holds_one_value(&self.last, e.handle);
        let current = if number { Some(String::new()) } else { current };
        let mut act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        // Windows Forms gives the options of a list box a press that is a
        // double click and chooses nothing.
        let list = uia::classic_around(&self.last, e.handle, "ListBox").map(|(list, _)| probe::hwnd(list));
        if list.is_some() && matches!(act, UiaAct::Invoke) && e.patterns.selection_item {
            act = UiaAct::Select;
        }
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
        // The same in a web page: pressed, the option was only marked, and the
        // box went back to its old value when the list closed.
        if matches!(act, UiaAct::Select | UiaAct::Invoke | UiaAct::DefaultAction)
            && e.control_type == uia::control::LIST_ITEM
            && e.is_enabled
            && let Some(combo) = self.web_combo_of(&e)
            && choose_web(&combo, &e.name)
        {
            return Ok(act.via());
        }
        // A Windows Forms button runs what it does inside the call that presses
        // it: when that opens a dialog, nothing of the program can be read until
        // it closes. The same press as a message returns at once.
        if matches!(act, UiaAct::Invoke)
            && e.is_enabled
            && e.control_type == uia::control::BUTTON
            && e.class_name.starts_with("WindowsForms")
            && uia::is_classic(&e.class_name, "Button")
        {
            // SAFETY: a message without pointers to a window of the target.
            if unsafe { PostMessageW(Some(probe::hwnd(e.native_window)), BM_CLICK, WPARAM(0), LPARAM(0)) }.is_ok() {
                return Ok(act.via());
            }
        }
        // The same for the options of its menus and toolbars ("Open...").
        if matches!(act, UiaAct::Invoke)
            && e.is_enabled
            && let Some(strip) = uia::forms_strip(&self.last, e.handle)
        {
            // An open menu is told as part of its bar and drawn by a window of its own.
            let windows = probe::windows();
            let open = winlist::paint_order(&windows, target).into_iter().rev().map(|(h, _)| h).filter(|h| {
                *h != strip && !self.last.iter().any(|r| r.native_window == *h && uia::holds(r, e.handle)) && probe::class_name(probe::hwnd(*h)).starts_with("WindowsForms")
            });
            if std::iter::once(strip).chain(open).any(|h| click_in(&live, probe::hwnd(h))) {
                return Ok(act.via());
            }
        }
        // Selecting a classic tab lit it and left the old page: the control
        // tells its program only when the choice moves as with the keyboard.
        if matches!(act, UiaAct::Select)
            && e.control_type == uia::control::TAB_ITEM
            && let Some((tabs, place)) = uia::classic_around(&self.last, e.handle, "SysTabControl32")
        {
            let mut out = 0usize;
            // SAFETY: a message without pointers to a window of the target.
            let sent = unsafe { SendMessageTimeoutW(probe::hwnd(tabs), TCM_SETCURFOCUS, WPARAM(place), LPARAM(0), SMTO_ABORTIFHUNG, 2000, Some(&mut out)) };
            if sent.0 != 0 {
                return Ok(act.via());
            }
        }
        if matches!(act, UiaAct::SetValue(_)) && e.control_type == uia::control::COMBO_BOX && e.native_window == 0 {
            shut(&live);
        }
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke | UiaAct::Toggle | UiaAct::Select | UiaAct::Expand | UiaAct::DefaultAction => {
                    let done = press(&live, act.clone());
                    if self.background && matches!(act, UiaAct::Expand) && e.control_type == uia::control::MENU_ITEM && done.is_ok() && stays_shut(&live) {
                        return Err("bad_command: this menu opens only while its program is in front, which Background never does: look for a button or tab that does the same, or tell the user to use Drive mode".into());
                    }
                    done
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
        if let (UiaAct::SetValue(_), AxAction::Insert(text) | AxAction::Replace(text) | AxAction::Fill(text)) = (&act, action)
            && e.control_type == uia::control::COMBO_BOX
            && !text.is_empty()
        {
            choose(&self.uia, &live, current.as_deref().unwrap_or_default(), text, !in_libreoffice, target.pid as u32)?;
        }
        if matches!(act, UiaAct::Select)
            && let Some(list) = list
        {
            tell_window(list, target.pid as u32);
        }
        // What a branch holds is seen, and can be pressed, only once it is open.
        if matches!(act, UiaAct::Select) && e.control_type == uia::control::TREE_ITEM && e.patterns.expand_collapse {
            let _ = press(&live, UiaAct::Expand);
        }
        // WPF keeps what a cell was given until its row ends being edited: the
        // table showed 25 and the program still had 20. A press on a row that
        // is being edited ends it.
        if matches!(act, UiaAct::SetValue(_))
            && let Some(row) = uia::wpf_row(&self.last, e.handle).and_then(|r| self.store.get(r))
        {
            let _ = press(row, UiaAct::Invoke);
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
    use windows::core::w;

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
            let list = make(w!("LISTBOX"), WS_CHILD.0, Some(top), 10);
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
            assert_eq!(heard(list, me), [(10, LBN_SELCHANGE)]);
            assert_eq!(heard(top, me), [], "only for the classic controls");
            assert_eq!(heard(kind, me + 1), [], "never to another program");
            DestroyWindow(top).unwrap();
        }
    }
}
