//! UI Automation elements to the core's normalized accessibility nodes. Pure:
//! the real backend reads these fields with IUIAutomation (cached properties,
//! a cache request scoped to the target's top-level windows) and hands them
//! here, so the mapping and the privacy rules are tested on any OS.

use freefall_client_core::backend::AxAction;
use freefall_client_core::privacy::{AxNode, SECURE_BACKGROUND_FOCUS, SECURE_ROLE, TargetBinding};
use freefall_client_core::protocol::AxElement;

/// UIA_*ControlTypeId values.
pub mod control {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_BAR: i32 = 50010;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TREE_ITEM: i32 = 50024;
    pub const CUSTOM: i32 = 50025;
    pub const GROUP: i32 = 50026;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const WINDOW: i32 = 50032;
}

pub fn role(control_type: i32) -> &'static str {
    use control::*;
    match control_type {
        BUTTON | SPLIT_BUTTON => "button",
        // A number box (Chrome reports it as a spinner) takes text as a field does.
        EDIT | SPINNER => "field",
        DOCUMENT => "document", // a whole page or document: not a text field for the focus floor
        HYPERLINK => "link",
        TAB_ITEM => "tab",
        MENU_ITEM => "menuitem",
        DATA_ITEM => "cell",
        LIST_ITEM | TREE_ITEM => "row",
        CHECK_BOX => "checkbox",
        RADIO_BUTTON => "radio",
        COMBO_BOX => "combobox",
        SLIDER => "slider",
        TEXT => "text",
        IMAGE => "image",
        WINDOW => "window",
        _ => "group",
    }
}

/// UIA_*PropertyId values the backend's one cache request holds. The value
/// (ValuePattern.Value) is deliberately not cached: it is read afterwards for
/// text fields and table cells only, and never for a password field or anything under it.
pub mod property {
    pub const BOUNDING_RECTANGLE: i32 = 30001;
    pub const PROCESS_ID: i32 = 30002;
    pub const CONTROL_TYPE: i32 = 30003;
    pub const NAME: i32 = 30005;
    pub const HAS_KEYBOARD_FOCUS: i32 = 30008;
    pub const IS_ENABLED: i32 = 30010;
    pub const AUTOMATION_ID: i32 = 30011;
    pub const HELP_TEXT: i32 = 30013;
    pub const IS_PASSWORD: i32 = 30019;
    pub const CLASS_NAME: i32 = 30012;
    /// WindowPattern.IsModal.
    pub const WINDOW_IS_MODAL: i32 = 30077;
    /// Windows 10 1809 and later; added to the cache request when the
    /// system knows it (an older one refuses the id).
    pub const IS_DIALOG: i32 = 30174;
    pub const NATIVE_WINDOW_HANDLE: i32 = 30020;

    pub const CACHED: [i32; 10] = [
        BOUNDING_RECTANGLE,
        PROCESS_ID,
        CONTROL_TYPE,
        NAME,
        HAS_KEYBOARD_FOCUS,
        IS_ENABLED,
        AUTOMATION_ID,
        HELP_TEXT,
        IS_PASSWORD,
        NATIVE_WINDOW_HANDLE,
    ];

    /// Cached too, each only when the system accepts it: they tell a dialog
    /// (`uia::is_dialog`), and an unknown one reads as "not a dialog".
    pub const DIALOG: [i32; 3] = [CLASS_NAME, WINDOW_IS_MODAL, IS_DIALOG];

    /// SelectionItemPattern.IsSelected and TogglePattern.ToggleState, cached
    /// the same way: what `uia::state` reads.
    pub const IS_SELECTED: i32 = 30079;
    pub const TOGGLE_STATE: i32 = 30086;
    pub const STATE: [i32; 2] = [IS_SELECTED, TOGGLE_STATE];
}

/// The window class of a classic Win32 dialog box (MessageBox, the common
/// dialogs, DialogBox).
pub const DIALOG_CLASS: &str = "#32770";

/// A dialog or alert: UIA's IsDialog (set by apps and browsers for
/// role="dialog" and role="alertdialog"), a modal window (WindowPattern
/// IsModal), or a classic Win32 dialog box window. Its name and text are the
/// `dialog` of every element in it.
pub fn is_dialog(e: &UiaElement) -> bool {
    e.is_dialog || e.is_modal || (e.control_type == control::WINDOW && e.class_name == DIALOG_CLASS)
}

/// What a control that is on or off, or chosen, says in the table: without it
/// a checkbox reads the same before and after a press, and the model presses
/// it again. `toggle` is TogglePattern's 0 off, 1 on, 2 mixed.
pub fn state(control_type: i32, toggle: Option<i32>, selected: bool) -> Option<&'static str> {
    match role(control_type) {
        "checkbox" | "button" => match toggle? {
            0 => Some("off"),
            1 => Some("on"),
            _ => Some("mixed"),
        },
        "tab" | "radio" | "row" => selected.then_some("selected"),
        _ => None,
    }
}

/// Longest field value put in an element table.
pub const MAX_VALUE_CHARS: usize = 200;

/// Is the value of this element read for the table? Text fields, combo
/// boxes and sliders only, never a password field, never anything under one.
pub fn reads_value(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password && !under_password && matches!(control_type, control::EDIT | control::COMBO_BOX | control::SPINNER | control::SLIDER)
}

/// A cell of a table that names its place ("Plan Row 0") and not what it says:
/// a grid of a Windows program. Read while there is time for it, never under a
/// password field.
pub fn reads_cell(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password && !under_password && control_type == control::DATA_ITEM
}

/// WPF calls the cells of its tables "custom".
pub fn is_wpf_cell(control_type: i32, class: &str) -> bool {
    control_type == control::CUSTOM && class == "DataGridCell"
}

/// The row of a WPF table that a cell is in.
pub fn wpf_row(roots: &[UiaElement], cell: usize) -> Option<usize> {
    roots.iter().find_map(|r| {
        let mine = r.class_name == "DataGridRow" && r.children.iter().any(|c| c.handle == cell && c.class_name == "DataGridCell");
        if mine { Some(r.handle) } else { wpf_row(&r.children, cell) }
    })
}

/// Is this window class that classic control? Windows Forms and Delphi call
/// theirs "WindowsForms10.COMBOBOX.app.0..." and "TComboBox".
pub fn is_classic(class: &str, control: &str) -> bool {
    let same = |s: &str| s.eq_ignore_ascii_case(control);
    same(class)
        || class.strip_prefix('T').is_some_and(same)
        || (class.starts_with("WindowsForms") && class.split('.').nth(1).is_some_and(same))
}

/// A box that holds a date: the classic one, which takes only keys and is told
/// as a pane, or WPF's, whose inner field has no name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateBox {
    Classic,
    Wpf,
}

pub fn date_box(e: &UiaElement) -> Option<DateBox> {
    if is_classic(&e.class_name, "SysDateTimePick32") {
        return Some(DateBox::Classic);
    }
    (e.class_name == "DatePicker" && e.control_type == control::CUSTOM).then_some(DateBox::Wpf)
}

/// The number a text gives a slider: "70", "70%", "12,5".
pub fn slider_number(text: &str) -> Option<f64> {
    let t = text.trim().trim_end_matches('%').trim_end().replace(',', ".");
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// A field value as the table holds it: at most MAX_VALUE_CHARS characters.
pub fn clip_value(v: &str) -> String {
    v.chars().take(MAX_VALUE_CHARS).collect()
}

/// The control patterns an element supports, asked at act time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Patterns {
    pub invoke: bool,
    pub toggle: bool,
    pub selection_item: bool,
    pub expand_collapse: bool,
    pub value: bool,
    /// LegacyIAccessiblePattern: classic Win32 controls that offer none of
    /// the patterns above still have a default action (from public #75).
    pub default_action: bool,
}

/// The UIA properties the backend caches for each element.
#[derive(Debug, Clone, Default)]
pub struct UiaElement {
    /// Index of the live IUIAutomationElement in the backend's store.
    pub handle: usize,
    pub patterns: Patterns,
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    /// ValuePattern.Value; never read for password fields.
    pub value: Option<String>,
    pub is_enabled: bool,
    /// UIA_IsPasswordPropertyId.
    pub is_password: bool,
    /// UIA_HasKeyboardFocusPropertyId (true only while the app is in front),
    /// or the element is the target's focus window (`mark_focus_window`).
    pub has_keyboard_focus: bool,
    /// UIA_NativeWindowHandlePropertyId (0 for windowless elements).
    pub native_window: isize,
    pub process_id: u32,
    /// BoundingRectangle mapped to frame pixels by the backend.
    pub rect: [i64; 4],
    /// UIA_ClassNamePropertyId.
    pub class_name: String,
    /// UIA_IsDialogPropertyId.
    pub is_dialog: bool,
    /// UIA_WindowIsModalPropertyId.
    pub is_modal: bool,
    /// A web page's, scrolled out of view: only the page itself acts on it.
    pub off: bool,
    pub children: Vec<UiaElement>,
}

fn non_empty(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.to_string())
}

/// The arrow of a classic drop-down or split button. Windows names it like the
/// button itself: a file dialog showed three buttons called "Open".
fn list_arrow(e: &UiaElement) -> bool {
    role(e.control_type) == "button" && e.automation_id == "DropDown" && !e.name.is_empty()
}

/// `start_time` answers the start time of a pid (GetProcessTimes), so each
/// node carries the app instance it belongs to and the core can drop nodes
/// of any other process.
pub fn to_ax(e: &UiaElement, start_time: &dyn Fn(u32) -> Option<u64>) -> AxNode {
    AxNode {
        role: if date_box(e).is_some() { "field" } else { role(e.control_type) }.to_string(),
        title: if list_arrow(e) { Some(format!("{} (arrow that opens its list)", e.name)) } else { non_empty(&e.name) },
        label: non_empty(&e.help_text),
        placeholder: None,
        // Windows Forms gives the window's own number, another one each time.
        id: non_empty(&e.automation_id).filter(|id| e.native_window == 0 || *id != e.native_window.to_string()),
        value: if e.is_password { None } else { e.value.clone() },
        enabled: e.is_enabled,
        secure: e.is_password,
        focused: e.has_keyboard_focus,
        owner: start_time(e.process_id).map(|start_time| TargetBinding {
            pid: e.process_id,
            start_time,
        }),
        rect: e.rect,
        dialog: !e.is_password && is_dialog(e),
        off: e.off,
        children: if e.is_password || date_box(e).is_some() {
            Vec::new()
        } else {
            e.children.iter().map(|c| to_ax(c, start_time)).collect()
        },
    }
}

/// Background mode posts keys to the target's focus window
/// (GetGUIThreadInfo) even while another app is in front, when UIA reports
/// no keyboard focus: the element that is that window counts as focused, so
/// a Win32 password edit there is known to take the typing.
pub fn mark_focus_window(e: &mut UiaElement, hwnd: isize) {
    if hwnd != 0 && e.native_window == hwnd {
        e.has_keyboard_focus = true;
    }
    for c in &mut e.children {
        mark_focus_window(c, hwnd);
    }
}

/// A BoundingRectangle (`[left, top, width, height]` in screen pixels) to
/// pixels of the frame that shows `region` (global points; on Windows the
/// client is per-monitor DPI aware, so points are physical pixels) at `frame`.
pub fn frame_rect(screen: [f64; 4], region: [f64; 4], frame: [u32; 2]) -> [i64; 4] {
    let sx = frame[0] as f64 / region[2];
    let sy = frame[1] as f64 / region[3];
    [
        ((screen[0] - region[0]) * sx).round() as i64,
        ((screen[1] - region[1]) * sy).round() as i64,
        (screen[2] * sx).round() as i64,
        (screen[3] * sy).round() as i64,
    ]
}

/// The element with this handle.
pub fn by_handle(e: &UiaElement, handle: usize) -> Option<&UiaElement> {
    if e.handle == handle { Some(e) } else { e.children.iter().find_map(|c| by_handle(c, handle)) }
}

/// Whether the element with this handle is `e` or under it.
pub fn holds(e: &UiaElement, handle: usize) -> bool {
    e.handle == handle || e.children.iter().any(|c| holds(c, handle))
}

/// The drop-down without a window of its own (a web page's) nearest around this
/// option, when no other option in it has the same name.
pub fn web_combo_around(root: &UiaElement, option: &UiaElement) -> Option<usize> {
    fn named(e: &UiaElement, name: &str) -> usize {
        usize::from(e.control_type == control::LIST_ITEM && e.name == name) + e.children.iter().map(|c| named(c, name)).sum::<usize>()
    }
    if !holds(root, option.handle) {
        return None;
    }
    if let Some(inner) = root.children.iter().find(|c| holds(c, option.handle))
        && inner.handle != option.handle
        && let Some(found) = web_combo_around(inner, option)
    {
        return Some(found);
    }
    (root.control_type == control::COMBO_BOX && root.native_window == 0 && named(root, &option.name) == 1).then_some(root.handle)
}

/// The classic control of that class an item is in, and the item's place in it.
pub fn classic_around(roots: &[UiaElement], handle: usize, class: &str) -> Option<(isize, usize)> {
    roots.iter().find_map(|r| {
        if r.native_window != 0 && is_classic(&r.class_name, class) {
            let kind = r.children.iter().find(|c| c.handle == handle)?.control_type;
            let place = r.children.iter().filter(|c| c.control_type == kind).position(|c| c.handle == handle)?;
            return Some((r.native_window, place));
        }
        classic_around(&r.children, handle, class)
    })
}

/// The window that draws a menu option or toolbar button of Windows Forms,
/// which has none of its own. Not a menu's title: a press opens that one well.
pub fn forms_strip(roots: &[UiaElement], handle: usize) -> Option<isize> {
    fn walk(e: &UiaElement, handle: usize, window: isize) -> Option<isize> {
        let window = match e.native_window {
            0 => window,
            w if e.class_name.starts_with("WindowsForms") => w,
            _ => 0,
        };
        e.children.iter().find_map(|c| {
            if c.handle == handle {
                let item = matches!(c.control_type, control::MENU_ITEM | control::BUTTON) && e.control_type != control::MENU_BAR;
                return (item && c.native_window == 0 && window != 0).then_some(window);
            }
            walk(c, handle, window)
        })
    }
    roots.iter().find_map(|r| walk(r, handle, 0))
}

/// Is this the text of a number box, one with up and down arrows? It holds one
/// number: "12" typed into the one that says 5 is 12, not 512. The text of a
/// drop-down is the same: "ventas" for "informe" was saved as "informeventas".
pub fn holds_one_value(roots: &[UiaElement], handle: usize) -> bool {
    roots.iter().any(|r| {
        let mine = r.children.iter().any(|c| c.handle == handle);
        (mine && (matches!(r.control_type, control::SPINNER | control::COMBO_BOX) || r.children.iter().any(|c| c.control_type == control::SPINNER && c.handle != handle)))
            || holds_one_value(&r.children, handle)
    })
}

/// The live element the session picked from the table: walked with the same
/// rules as the table (other processes and password subtrees skipped), same
/// role and names, rect within a pixel. A password field is found by its
/// role and rect only, as the table lists it. None when it is gone.
pub fn locate<'a>(
    roots: &'a [UiaElement],
    el: &AxElement,
    start_time: &dyn Fn(u32) -> Option<u64>,
    target: TargetBinding,
) -> Option<&'a UiaElement> {
    fn walk<'a>(
        e: &'a UiaElement,
        el: &AxElement,
        start_time: &dyn Fn(u32) -> Option<u64>,
        target: TargetBinding,
    ) -> Option<&'a UiaElement> {
        if start_time(e.process_id) != Some(target.start_time) || e.process_id != target.pid {
            return None;
        }
        let close = |a: i64, b: i64| (a - b).abs() <= 1;
        let rect_close = |r: [i64; 4]| close(r[0], el.x) && close(r[1], el.y) && close(r[2], el.w) && close(r[3], el.h);
        if e.is_password {
            // Never anything under it.
            return (el.role == SECURE_ROLE && rect_close(e.rect)).then_some(e);
        }
        let n = to_ax(
            &UiaElement {
                children: Vec::new(),
                ..e.clone()
            },
            start_time,
        );
        if n.role == el.role
            && (n.title.as_ref(), n.label.as_ref(), n.id.as_ref())
                == (el.title.as_ref(), el.label.as_ref(), el.id.as_ref())
            && close(n.rect[0], el.x)
            && close(n.rect[1], el.y)
            && close(n.rect[2], el.w)
            && close(n.rect[3], el.h)
        {
            return Some(e);
        }
        e.children.iter().find_map(|c| walk(c, el, start_time, target))
    }
    roots.iter().find_map(|r| walk(r, el, start_time, target))
}

/// What the backend does through UI Automation for one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaAct {
    Invoke,
    Toggle,
    Select,
    Expand,
    /// LegacyIAccessiblePattern.DoDefaultAction: the last press fallback.
    DefaultAction,
    Focus,
    /// ValuePattern.SetValue with the whole new value.
    SetValue(String),
}

impl UiaAct {
    /// `observed.via` for the result.
    pub fn via(&self) -> &'static str {
        match self {
            UiaAct::Invoke | UiaAct::Toggle | UiaAct::Select | UiaAct::Expand | UiaAct::DefaultAction => "ax-press",
            UiaAct::Focus => "ax-focus",
            UiaAct::SetValue(_) => "ax-value",
        }
    }
}

/// Pick the pattern for an action, without the pointer. `current` is the
/// field's ValuePattern.Value read just before (never for a password field);
/// typed text is appended to it. A password field is only focused (`focus`
/// and `press`); the session types keys into it after the user's yes.
/// `background` is the session mode: in Background mode the client must not
/// steal foreground focus (#747), so actions whose whole point is focusing
/// (a password field's too) are refused with a recoverable
/// `background_focus` error the planner can work around (invoke by
/// coordinate, or switch modes). Invoke/SetValue still run: refusing
/// them would break background element work entirely, and whether the
/// target window incidentally activates is the app's doing, reported
/// honestly in the issue thread for the maintainer's call.
pub fn plan_act(e: &UiaElement, action: &AxAction, current: Option<&str>, background: bool) -> Result<UiaAct, String> {
    if background && e.is_password {
        // Every action on it would focus it: click it, then type.
        return Err(SECURE_BACKGROUND_FOCUS.into());
    }
    if background {
        let wants_focus = match action {
            AxAction::Focus => true,
            // Press on a field plans to Focus (below): same refusal.
            AxAction::Press => matches!(role(e.control_type), "field" | "combobox" | "document"),
            AxAction::Insert(_) | AxAction::Replace(_) | AxAction::Fill(_) => false,
        };
        if wants_focus {
            return Err("background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode".into());
        }
    }
    if e.is_password {
        return match action {
            AxAction::Focus | AxAction::Press => Ok(UiaAct::Focus),
            AxAction::Insert(_) | AxAction::Replace(_) | AxAction::Fill(_) => Err("bad_command: secure text fields are never read or typed by element".into()),
        };
    }
    let p = e.patterns;
    let field = matches!(role(e.control_type), "field" | "combobox" | "document");
    Ok(match action {
        AxAction::Focus => UiaAct::Focus,
        AxAction::Press if p.invoke => UiaAct::Invoke,
        AxAction::Press if p.toggle => UiaAct::Toggle,
        AxAction::Press if p.selection_item => UiaAct::Select,
        AxAction::Press if p.expand_collapse => UiaAct::Expand,
        // "press #N" on a text field focuses it (the planner prompt says so).
        AxAction::Press if field => UiaAct::Focus,
        // Only when no modern pattern is there: one action, chosen here, never a try-and-fall-through.
        AxAction::Press if p.default_action => UiaAct::DefaultAction,
        AxAction::Press => return Err("bad_command: element has no press action".into()),
        // A list with a value ("Save as type", "File name:") takes another, not
        // more of it: "Untitled 2" became "Untitled 2C:\report.pptx".
        AxAction::Insert(text) if p.value && e.control_type == control::COMBO_BOX => UiaAct::SetValue(text.clone()),
        // A cell takes a new value, as in a spreadsheet: 25 typed over 20 was 2025.
        AxAction::Insert(text) if p.value && e.control_type == control::DATA_ITEM => UiaAct::SetValue(text.clone()),
        AxAction::Fill(text) if p.value && e.control_type != control::DOCUMENT => UiaAct::SetValue(text.clone()),
        AxAction::Insert(text) | AxAction::Fill(text) if p.value => {
            let current = current.ok_or("bad_command: could not read the current field value")?;
            UiaAct::SetValue(format!("{current}{text}"))
        }
        AxAction::Replace(text) if p.value => UiaAct::SetValue(text.clone()),
        AxAction::Insert(_) | AxAction::Replace(_) | AxAction::Fill(_) => return Err("bad_command: element takes no text".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::privacy::element_table;

    #[test]
    fn text_for_a_list_takes_the_place_of_its_value() {
        let mut e = UiaElement { control_type: control::COMBO_BOX, ..Default::default() };
        e.patterns.value = true;
        let act = |e: &UiaElement| plan_act(e, &AxAction::Insert("b".into()), Some("a"), true).unwrap();
        assert_eq!(act(&e), UiaAct::SetValue("b".into()));
        e.control_type = control::DATA_ITEM;
        assert_eq!(act(&e), UiaAct::SetValue("b".into()), "a cell too");
        e.control_type = control::EDIT;
        assert_eq!(act(&e), UiaAct::SetValue("ab".into()), "a field gets more of it");
    }

    #[test]
    fn an_option_is_tied_to_the_web_list_around_it() {
        let el = |control_type, handle, name: &str, children| UiaElement { control_type, handle, name: name.into(), children, ..Default::default() };
        let options = |second: &str| vec![el(control::LIST_ITEM, 3, "Lima", vec![]), el(control::LIST_ITEM, 4, second, vec![])];
        let page = |second: &str| el(control::DOCUMENT, 1, "", vec![el(control::COMBO_BOX, 2, "Origen", options(second))]);
        let lima = el(control::LIST_ITEM, 3, "Lima", vec![]);
        assert_eq!(web_combo_around(&page("Quito"), &lima), Some(2));
        assert_eq!(web_combo_around(&page("Lima"), &lima), None, "two with one name");
        let mut native = page("Quito");
        native.children[0].native_window = 9;
        assert_eq!(web_combo_around(&native, &lima), None, "a classic one has its own way");
        assert_eq!(web_combo_around(&el(control::DOCUMENT, 1, "", options("Quito")), &lima), None, "a list alone");
    }

    #[test]
    fn a_document_is_not_a_text_field() {
        // The brain treats "field" as a text field that keeps focus; a
        // Document is a whole web page or document.
        assert_eq!(role(control::DOCUMENT), "document");
        assert_eq!(role(control::EDIT), "field");
        assert_eq!(role(control::SPINNER), "field");
        assert_eq!(state(control::CHECK_BOX, Some(1), false), Some("on"));
        assert_eq!(state(control::CHECK_BOX, Some(0), false), Some("off"));
        assert_eq!(state(control::BUTTON, None, false), None, "a plain button has no state");
        assert_eq!(state(control::TAB_ITEM, None, true), Some("selected"));
        assert_eq!(state(control::TAB_ITEM, None, false), None);
        assert_eq!(state(control::EDIT, Some(1), true), None);
    }

    #[test]
    fn a_slider_shows_its_value_and_takes_a_number() {
        assert!(reads_value(control::SLIDER, false, false));
        for (text, n) in [("70", Some(70.0)), (" 70 %", Some(70.0)), ("12,5", Some(12.5)), ("-3", Some(-3.0))] {
            assert_eq!(slider_number(text), n, "{text}");
        }
        for text in ["alta", "", "1.000,5", "inf"] {
            assert_eq!(slider_number(text), None, "{text}");
        }
    }

    #[test]
    fn the_arrow_of_a_list_is_not_named_like_the_button() {
        let named = |id: &str| {
            let e = UiaElement {
                control_type: control::BUTTON,
                name: "Open".into(),
                automation_id: id.into(),
                ..Default::default()
            };
            to_ax(&e, &|_| Some(1)).title.unwrap()
        };
        assert_eq!(named("DropDown"), "Open (arrow that opens its list)");
        assert_eq!(named("1"), "Open");
    }

    #[test]
    fn maps_controls_lists_password_fields_by_role_and_frame_only_and_never_other_processes() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let el = |control_type, name: &str, pid, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: pid,
            rect,
            ..Default::default()
        };
        let mut pw = el(control::EDIT, "Password", 10, [0, 40, 100, 20]);
        pw.is_password = true;
        pw.value = Some("hunter2".into());
        let mut window = el(control::WINDOW, "Sign in", 10, [0, 0, 400, 300]);
        window.children = vec![
            el(control::EDIT, "User", 10, [0, 10, 100, 20]),
            pw,
            el(control::BUTTON, "OK", 10, [0, 80, 50, 20]),
            el(control::BUTTON, "Injected", 11, [0, 120, 50, 20]),
        ];
        let start = |pid: u32| Some(if pid == 10 { 99 } else { 1 });
        let node = to_ax(&window, &start);
        assert_eq!(node.children[1].value, None);
        let (table, _) = element_table(&[node], me, [400, 300]);
        let names: Vec<_> = table.iter().map(|e| (e.role.as_str(), e.title.clone())).collect();
        assert_eq!(
            names,
            vec![
                ("field", Some("User".to_string())),
                ("password", None),
                ("button", Some("OK".to_string()))
            ]
        );
        // The password row: role and frame only, never its name or value.
        assert_eq!((table[1].x, table[1].y, table[1].w, table[1].h), (0, 40, 100, 20));
        let listed = format!("{table:?}");
        assert!(!listed.contains("hunter2") && !listed.contains("Password"), "{listed}");
        assert_eq!(role(control::SPLIT_BUTTON), "button");
        assert_eq!(role(12345), "group");
    }

    #[test]
    fn a_button_in_a_dialog_carries_its_text() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let start = |pid: u32| (pid == 10).then_some(99);
        let el = |control_type, name: &str, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: 10,
            rect,
            ..Default::default()
        };
        type Mark = fn(&mut UiaElement);
        let dialogs: [(&str, Mark); 4] = [
            ("IsDialog", |d| d.is_dialog = true),
            ("modal window", |d| d.is_modal = true),
            ("Win32 dialog box", |d| d.class_name = DIALOG_CLASS.into()),
            ("pane with IsDialog (a web dialog)", |d| {
                d.control_type = 50033; // Pane
                d.is_dialog = true;
            }),
        ];
        for (what, mark) in dialogs {
            let mut d = el(control::WINDOW, "Delete report?", [50, 50, 300, 200]);
            mark(&mut d);
            d.children = vec![
                el(control::TEXT, "This cannot be undone.", [60, 60, 200, 20]),
                el(control::BUTTON, "OK", [60, 150, 50, 20]),
            ];
            let mut main = el(control::WINDOW, "Reports", [0, 0, 400, 300]);
            main.children = vec![el(control::BUTTON, "New", [10, 10, 50, 20]), d];
            let (table, _) = element_table(&[to_ax(&main, &start)], me, [400, 300]);
            let dialog = |t: &str| {
                table
                    .iter()
                    .find(|e| e.title.as_deref() == Some(t))
                    .unwrap()
                    .dialog
                    .clone()
            };
            assert_eq!(
                dialog("OK").as_deref(),
                Some("Delete report? This cannot be undone."),
                "{what}"
            );
            assert_eq!(dialog("New"), None, "{what}: outside the dialog");
        }
        // An ordinary window, and a pane that only has the dialog class name, are not dialogs.
        let mut pane = el(50033, "x", [0, 0, 1, 1]);
        pane.class_name = DIALOG_CLASS.into();
        assert!(!is_dialog(&el(control::WINDOW, "Reports", [0, 0, 1, 1])) && !is_dialog(&pane));
    }

    #[test]
    fn rects_map_into_the_frame() {
        // A 2560-wide region shown in a 1280-wide frame, offset by its origin.
        assert_eq!(
            frame_rect([300.0, 200.0, 100.0, 40.0], [100.0, 100.0, 2560.0, 1600.0], [1280, 800]),
            [100, 50, 50, 20]
        );
        assert_eq!(
            frame_rect([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 100.0, 100.0], [100, 100]),
            [0, 0, 10, 10]
        );
    }

    fn fixture() -> (UiaElement, TargetBinding) {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let mut field = UiaElement {
            handle: 1,
            control_type: control::EDIT,
            name: "Name".into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 20, 200, 24],
            ..Default::default()
        };
        field.patterns.value = true;
        let mut button = UiaElement {
            handle: 2,
            control_type: control::BUTTON,
            name: "Press me".into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 100, 90, 30],
            ..Default::default()
        };
        button.patterns.invoke = true;
        let mut pw = UiaElement {
            handle: 3,
            control_type: control::EDIT,
            name: "Press me".into(),
            is_password: true,
            is_enabled: true,
            process_id: 10,
            rect: [10, 100, 90, 30],
            ..Default::default()
        };
        pw.patterns = Patterns {
            invoke: true,
            value: true,
            ..Default::default()
        };
        let window = UiaElement {
            handle: 0,
            control_type: control::WINDOW,
            name: "Fixture".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 400, 300],
            children: vec![pw, field, button],
            ..Default::default()
        };
        (window, me)
    }

    #[test]
    fn locate_finds_the_table_element_and_never_a_password_field() {
        let (window, me) = fixture();
        let start = |pid: u32| (pid == 10).then_some(99);
        let (table, _) = element_table(&[to_ax(&window, &start)], me, [400, 300]);
        let button = table.iter().find(|e| e.role == "button").unwrap();
        // The password field has the same name and rect; it is skipped, the button found.
        assert_eq!(
            locate(std::slice::from_ref(&window), button, &start, me)
                .unwrap()
                .handle,
            2
        );
        let mut moved = button.clone();
        moved.y += 5;
        assert!(locate(std::slice::from_ref(&window), &moved, &start, me).is_none());
        let reused = TargetBinding { pid: 10, start_time: 1 };
        assert!(
            locate(std::slice::from_ref(&window), button, &start, reused).is_none(),
            "pid reused"
        );
        // The password row is found by role and rect (for focus #N and a
        // confirmed type #N), never by a name.
        let pw = table.iter().find(|e| e.role == "password").unwrap();
        assert_eq!(pw.title, None);
        assert_eq!(locate(std::slice::from_ref(&window), pw, &start, me).unwrap().handle, 3);
    }

    #[test]
    fn the_focus_window_marks_a_password_edit_focused() {
        let (mut window, me) = fixture();
        window.children[0].native_window = 0x1234;
        window.children[1].native_window = 0x5678;
        let start = |pid: u32| (pid == 10).then_some(99);
        let typing_secure =
            |w: &UiaElement| freefall_client_core::privacy::types_into_secure(&[to_ax(w, &start)], me, None);
        assert!(!typing_secure(&window));
        let mut plain = window.clone();
        mark_focus_window(&mut plain, 0x5678);
        assert!(!typing_secure(&plain), "the Name field has focus");
        mark_focus_window(&mut window, 0x1234);
        assert!(window.children[0].has_keyboard_focus);
        assert!(typing_secure(&window), "the password edit is the focus window");
        mark_focus_window(&mut window, 0);
        let mut fg = fixture().0;
        fg.children[0].has_keyboard_focus = true; // UIA HasKeyboardFocus, app in front
        assert!(typing_secure(&fg));
    }

    #[test]
    fn actions_pick_a_pattern_without_the_pointer() {
        let (window, _) = fixture();
        let [pw, field, button] = [&window.children[0], &window.children[1], &window.children[2]];
        assert_eq!(plan_act(button, &AxAction::Press, None, false).unwrap(), UiaAct::Invoke);
        assert_eq!(
            plan_act(button, &AxAction::Focus, None, false).unwrap().via(),
            "ax-focus"
        );
        assert!(plan_act(button, &AxAction::Insert("x".into()), None, false).is_err());
        assert_eq!(plan_act(field, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        let insert = AxAction::Insert("lo".into());
        let set = plan_act(field, &insert, Some("hel"), false).unwrap();
        assert_eq!((set.via(), set), ("ax-value", UiaAct::SetValue("hello".into())));
        let empty = plan_act(field, &insert, Some(""), false).unwrap();
        assert_eq!(empty, UiaAct::SetValue("lo".into()));
        assert!(plan_act(field, &insert, None, false).is_err());
        let replace = AxAction::Replace("new".into());
        assert_eq!(plan_act(field, &replace, Some("old"), true).unwrap(), UiaAct::SetValue("new".into()));
        assert!(plan_act(pw, &replace, None, true).is_err());
        assert!(plan_act(pw, &AxAction::Insert("secret".into()), Some(""), false).is_err());
        let fill = AxAction::Fill("new".into());
        assert_eq!(plan_act(field, &fill, Some("old"), true).unwrap(), UiaAct::SetValue("new".into()));
        let mut letter = field.clone();
        letter.control_type = control::DOCUMENT;
        assert_eq!(plan_act(&letter, &fill, Some("old "), true).unwrap(), UiaAct::SetValue("old new".into()));
        assert!(plan_act(pw, &fill, Some(""), false).is_err());
        assert_eq!(plan_act(pw, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        assert_eq!(plan_act(pw, &AxAction::Focus, None, false).unwrap(), UiaAct::Focus);
        // Background: every action on a password field would focus it and
        // steal the foreground: refused with the click-then-type hint.
        for a in [AxAction::Press, AxAction::Focus, AxAction::Insert("secret".into())] {
            assert_eq!(plan_act(pw, &a, Some(""), true).unwrap_err(), SECURE_BACKGROUND_FOCUS);
        }
        let mut check = UiaElement {
            control_type: control::CHECK_BOX,
            ..Default::default()
        };
        check.patterns.toggle = true;
        assert_eq!(plan_act(&check, &AxAction::Press, None, false).unwrap(), UiaAct::Toggle);
        let text = UiaElement {
            control_type: control::TEXT,
            ..Default::default()
        };
        assert!(plan_act(&text, &AxAction::Press, None, false).is_err());
    }

    #[test]
    fn default_action_is_the_last_press_fallback_and_never_for_passwords() {
        // A classic Win32 control with only LegacyIAccessible: pressable without the pointer.
        let mut legacy = UiaElement {
            control_type: control::BUTTON,
            ..Default::default()
        };
        legacy.patterns.default_action = true;
        let act = plan_act(&legacy, &AxAction::Press, None, false).unwrap();
        assert_eq!((act.via(), act), ("ax-press", UiaAct::DefaultAction));
        // A modern pattern always wins; a text field is still focused, not "pressed".
        legacy.patterns.invoke = true;
        assert_eq!(
            plan_act(&legacy, &AxAction::Press, None, false).unwrap(),
            UiaAct::Invoke
        );
        let mut field = UiaElement {
            control_type: control::EDIT,
            ..Default::default()
        };
        field.patterns.default_action = true;
        assert_eq!(plan_act(&field, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        // Never on a password field, and never for typing.
        let mut pw = UiaElement {
            control_type: control::EDIT,
            is_password: true,
            ..Default::default()
        };
        pw.patterns.default_action = true;
        assert_eq!(
            plan_act(&pw, &AxAction::Press, None, false).unwrap(),
            UiaAct::Focus,
            "focus only"
        );
        let mut other = UiaElement {
            control_type: control::BUTTON,
            ..Default::default()
        };
        other.patterns.default_action = true;
        assert!(plan_act(&other, &AxAction::Insert("x".into()), None, false).is_err());
    }

    #[test]
    fn values_are_read_for_plain_fields_only() {
        assert!(reads_value(control::EDIT, false, false));
        assert!(!reads_value(control::EDIT, true, false), "password field");
        assert!(!reads_value(control::EDIT, false, true), "under a password field");
        assert!(!reads_value(control::BUTTON, false, false));
        assert!(!reads_value(control::DOCUMENT, false, false), "documents can be huge");
        assert!(reads_cell(control::DATA_ITEM, false, false));
        assert!(!reads_cell(control::DATA_ITEM, false, true) && !reads_cell(control::DATA_ITEM, true, false));
        assert_eq!(clip_value(&"x".repeat(500)).len(), MAX_VALUE_CHARS);
        assert!(
            !property::CACHED.contains(&30045) && !property::DIALOG.contains(&30045),
            "the value is never in the cache request"
        );
    }
    #[test]
    fn a_control_of_windows_forms_is_the_classic_one() {
        assert!(is_classic("ComboBox", "COMBOBOX") && is_classic("TComboBox", "ComboBox"));
        assert!(is_classic("WindowsForms10.COMBOBOX.app.0.bb8560_r6_ad1", "ComboBox"));
        assert!(!is_classic("WindowsForms10.Window.8.app.0.EDIT", "Edit") && !is_classic("ComboBoxEx32", "ComboBox"));
    }

    #[test]
    fn a_tab_is_found_by_its_place_in_the_control() {
        let item = |handle, control_type| UiaElement { handle, control_type, ..Default::default() };
        let tabs = UiaElement {
            native_window: 9,
            class_name: "WindowsForms10.SysTabControl32.app.0.1".into(),
            children: vec![item(3, control::WINDOW), item(4, control::TAB_ITEM), item(5, control::TAB_ITEM)],
            ..Default::default()
        };
        let top = [UiaElement { handle: 1, children: vec![tabs], ..Default::default() }];
        assert_eq!(classic_around(&top, 5, "SysTabControl32"), Some((9, 1)));
        assert_eq!(classic_around(&top, 5, "ListBox"), None);
        assert_eq!(classic_around(&top, 7, "SysTabControl32"), None);
    }

    #[test]
    fn a_number_box_takes_one_number() {
        let item = |handle, control_type| UiaElement { handle, control_type, ..Default::default() };
        let of = |kind, children| [UiaElement { handle: 1, control_type: kind, children, ..Default::default() }];
        assert!(holds_one_value(&of(control::SPINNER, vec![item(2, control::EDIT)]), 2));
        assert!(holds_one_value(&of(control::WINDOW, vec![item(3, control::SPINNER), item(2, control::EDIT)]), 2));
        assert!(holds_one_value(&of(control::COMBO_BOX, vec![item(2, control::EDIT)]), 2));
        assert!(!holds_one_value(&of(control::WINDOW, vec![item(2, control::EDIT)]), 2));
    }

    #[test]
    fn an_option_of_a_forms_menu_is_clicked_in_the_window_that_draws_it() {
        let item = UiaElement { handle: 2, control_type: control::MENU_ITEM, ..Default::default() };
        let of = |class: &str, kind| {
            [UiaElement { handle: 1, native_window: 9, class_name: class.into(), control_type: kind, children: vec![item.clone()], ..Default::default() }]
        };
        let forms = "WindowsForms10.Window.8.app.0.1";
        assert_eq!(forms_strip(&of(forms, 50009), 2), Some(9));
        assert_eq!(forms_strip(&of(forms, control::MENU_BAR), 2), None);
        assert_eq!(forms_strip(&of("Notepad", 50009), 2), None);
    }

    #[test]
    fn a_wpf_cell_is_a_cell() {
        let el = |handle, class: &str, children| UiaElement { handle, class_name: class.into(), children, ..Default::default() };
        let top = [el(1, "Window", vec![el(2, "DataGridRow", vec![el(3, "DataGridCell", vec![])]), el(4, "DataGridCell", vec![])])];
        assert_eq!((wpf_row(&top, 3), wpf_row(&top, 4)), (Some(2), None));
        assert!(is_wpf_cell(control::CUSTOM, "DataGridCell"));
        assert!(!is_wpf_cell(control::DATA_ITEM, "DataGridRow") && !is_wpf_cell(control::CUSTOM, "DatePicker"));
    }

    #[test]
    fn a_window_number_is_no_name() {
        let e = UiaElement { automation_id: "4070".into(), native_window: 4070, ..Default::default() };
        assert_eq!(to_ax(&e, &|_| None).id, None);
        assert_eq!(to_ax(&UiaElement { native_window: 1, ..e }, &|_| None).id.as_deref(), Some("4070"));
    }

    #[test]
    fn background_refuses_focus_stealing_actions() {
        // #747: in Background mode, Focus and Press-on-a-field (which plans
        // to Focus) would steal the foreground window. Refuse recoverably.
        let button = UiaElement {
            control_type: control::BUTTON,
            patterns: Patterns {
                invoke: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let field = UiaElement {
            control_type: control::EDIT,
            patterns: Patterns {
                value: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let err = plan_act(&button, &AxAction::Focus, None, true).unwrap_err();
        assert!(err.starts_with("background_focus"), "{err}");
        let err = plan_act(&field, &AxAction::Press, None, true).unwrap_err();
        assert!(err.starts_with("background_focus"), "{err}");
        // Invoke and SetValue still run in Background.
        assert_eq!(plan_act(&button, &AxAction::Press, None, true).unwrap(), UiaAct::Invoke);
        assert!(matches!(
            plan_act(&field, &AxAction::Insert("x".into()), Some(""), true).unwrap(),
            UiaAct::SetValue(_)
        ));
        // Drive mode (background=false) keeps Focus.
        assert_eq!(plan_act(&button, &AxAction::Focus, None, false).unwrap(), UiaAct::Focus);
    }
}
