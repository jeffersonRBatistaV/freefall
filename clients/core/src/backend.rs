//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    /// Private mode moved to another app the user chose (`ClientConfig::apps`).
    fn bind(&mut self, _target: TargetBinding) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// The window the user works in: the one in front, or the last one before
    /// this client's own came forward. None: unknown, the display stays.
    fn work_window(&self) -> Option<WindowInfo> {
        None
    }
    /// The app in front on a display, by the name `open "Name"` takes.
    fn app_on(&self, _display: u32) -> Option<String> {
        None
    }
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
    /// Set the field to exactly this text (Background's select all, then type).
    Replace(String),
    /// Leave the field with just this text; a rich text or a document gets it at its end.
    Fill(String),
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
    /// The caret behind the last character of a text field.
    fn caret_to_end(&mut self, _target: TargetBinding, _field: &AxElement) -> Result<(), String> {
        Err("bad_command: no caret here".into())
    }
}

/// An `Accessibility::act` answer: this field takes text from the keyboard only.
pub const KEYS_ONLY: &str = "keys_only";

/// An `Accessibility::act` answer: every option of the list is known, and none
/// has that name.
pub const NO_OPTION: &str = "bad_command: the list has no such option";

/// A name as people write it: "Word 2010–365" is typed with a plain hyphen,
/// and "(*.docx)" at the end says the same again.
fn plain_name(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{a0}' | '\u{202f}' => ' ',
            c => c,
        })
        .collect();
    let s = s.trim().to_lowercase();
    match s.rfind(" (*.") {
        Some(i) if s.ends_with(')') => s[..i].trim_end().into(),
        _ => s,
    }
}

/// The option that `want` names: the one with that name, or else the only one
/// that begins with it.
pub fn named_option<S: AsRef<str>>(names: &[S], want: &str) -> Option<usize> {
    let same = |n: &S| n.as_ref().trim().to_lowercase() == want.trim().to_lowercase();
    if let Some(i) = names.iter().position(same) {
        return Some(i).filter(|_| !want.trim().is_empty());
    }
    let want = plain_name(want);
    let names: Vec<String> = names.iter().map(|n| plain_name(n.as_ref())).collect();
    if want.is_empty() {
        return None;
    }
    names.iter().position(|n| *n == want).or_else(|| {
        let mut begin = names.iter().enumerate().filter(|(_, n)| n.starts_with(&want));
        begin.next().filter(|_| begin.next().is_none()).map(|(i, _)| i)
    })
}

#[cfg(test)]
mod option_tests {
    use super::named_option;

    #[test]
    fn an_option_is_named_whole_or_by_a_beginning_only_it_has() {
        let types = ["Text (*.txt)", "Word 2010-365 Document (*.docx)", "Word 2007 (*.doc)", "Text"];
        assert_eq!(named_option(&types, "word 2010-365 document"), Some(1));
        assert_eq!(named_option(&types, "Text"), Some(3));
        assert_eq!(named_option(&types, "Word"), None);
        assert_eq!(named_option(&types, " "), None);
        let live = ["ODF Text Document", "Word 2010–365 Document", "Word 2010–365 Document Template"];
        assert_eq!(named_option(&live, "Word 2010-365 Document (*.docx)"), Some(1));
        assert_eq!(named_option(&live, "Word 2010-365"), None);
    }
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
}

/// What an `open "..."` line opened.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    /// `observed.open`: app, folder, url or draft.
    pub kind: &'static str,
    /// The app's display name, when an app was opened or brought forward.
    pub app: Option<String>,
}

/// `open "name"`: start or switch to an app, open a folder, a web page or a
/// mail draft. Never runs a program by path or passes arguments.
pub trait Launcher {
    /// `forward`: Drive mode, where the app comes to the front. Errors start
    /// with the code the brain knows (open_not_found, open_scheme_refused,
    /// open_invalid_url).
    fn open(&mut self, name: &str, forward: bool) -> Result<Opened, String>;
    /// Open a web page in the browser a Private session is bound to, in a new
    /// tab. `forward` as in [`Launcher::open`]: else the user's window stays
    /// in front.
    fn open_in(&mut self, _browser: TargetBinding, _url: &str, _forward: bool) -> Result<Opened, String> {
        Err("off_target_app".into())
    }
    /// The apps with a window in sight, the front one first: executable
    /// name, window title and instance. Never consoles, the desktop or this app.
    fn windows(&mut self) -> Vec<(String, String, TargetBinding)> {
        Vec::new()
    }
    /// What else an app may be called: its name in the Start menu and its
    /// program's ("Calculadora" is "Calculator").
    fn names(&mut self, name: &str) -> Vec<String> {
        vec![name.to_string()]
    }
    /// The window in front, for [`Launcher::stay_behind`].
    fn front(&mut self) -> isize {
        0
    }
    /// An app just opened in the background came forward: put `front` back.
    fn stay_behind(&mut self, _front: isize, _app: TargetBinding) {}
    /// The running instance of an app, by executable name.
    fn find(&mut self, _name: &str) -> Result<TargetBinding, String> {
        Err("open_not_found".into())
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
    /// None: this client cannot open apps or folders yet.
    pub launcher: Option<Box<dyn Launcher>>,
}
