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
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Descendants, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HelpTextPropertyId, UIA_EditControlTypeId, UIA_ListItemControlTypeId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_ToggleToggleStatePropertyId, UIA_WindowIsModalPropertyId,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::{
    CB_GETCURSEL, CBN_EDITCHANGE, CBN_EDITUPDATE, CBN_SELCHANGE, CBN_SELENDOK, EN_CHANGE, GetDlgCtrlID, GetParent,
    GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COMMAND,
};
use windows::core::BSTR;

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
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;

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
}

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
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
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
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
    let inside = || unsafe {
        let edit = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0)).ok()?;
        let field = live.FindFirst(TreeScope_Descendants, &edit).ok()?;
        let p = field.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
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
    let is = |h: HWND, class: &str| probe::class_name(h).eq_ignore_ascii_case(class);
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
    let mut owner = 0;
    // SAFETY: plain queries with a valid out pointer.
    let id = unsafe {
        GetWindowThreadProcessId(to, Some(&mut owner));
        GetDlgCtrlID(control) as usize & 0xffff
    };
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
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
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
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        .map_err(act_error)?;
        if let (UiaAct::SetValue(_), AxAction::Insert(text) | AxAction::Replace(text)) = (&act, action)
            && e.control_type == uia::control::COMBO_BOX
            && !text.is_empty()
        {
            choose(&self.uia, &live, current.as_deref().unwrap_or_default(), text, !in_libreoffice)?;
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
