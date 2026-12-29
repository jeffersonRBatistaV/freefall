//! What a client may capture and read.
//!
//! Two capture scopes. Full screen is the default: the display the user picked.
//! Private mode binds the session to one app instance (pid plus process start
//! time) and fails closed: frames hold only that process's windows, a frame
//! from anything else or after the process is gone stops capture for good, and
//! no window means no frame (never a fallback to the full display).
//!
//! Accessibility reads are always limited to the bound target: element tables
//! never hold another process's elements, and secure (password) fields and
//! everything under them are never listed. The OS crates normalize roles
//! (UI Automation control types, AT-SPI roles) before calling in here.

use crate::protocol::{AxElement, DisplayInfo};

/// One app instance. A pid alone can be reused; the start time pins it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TargetBinding {
    pub pid: u32,
    /// OS process start time (Windows: creation FILETIME, Linux: /proc start ticks).
    pub start_time: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CaptureScope {
    FullScreen {
        display: u32,
    },
    Private {
        display: u32,
        binding: TargetBinding,
        name: String,
    },
}

impl CaptureScope {
    pub fn binding(&self) -> Option<TargetBinding> {
        match self {
            CaptureScope::Private { binding, .. } => Some(*binding),
            CaptureScope::FullScreen { .. } => None,
        }
    }
    pub fn display(&self) -> u32 {
        match self {
            CaptureScope::FullScreen { display } | CaptureScope::Private { display, .. } => *display,
        }
    }
}

/// A top-level window as the OS lists it, rect in global points.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub owner: TargetBinding,
    pub rect: [f64; 4],
    pub on_screen: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapturePlan {
    /// Area captured, `[x, y, w, h]` in global points.
    pub region: [f64; 4],
    /// Private mode: everything outside these rects (global points) is blacked out.
    pub keep: Option<Vec<[f64; 4]>>,
    /// Private mode: number of the target's windows in the frame.
    pub windows: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Private mode and the target has no on-screen window: capture nothing.
    NoTargetWindow,
}

pub const CROP_PADDING_PT: f64 = 8.0;

fn intersect(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = (a[0] + a[2]).min(b[0] + b[2]);
    let y2 = (a[1] + a[3]).min(b[1] + b[3]);
    (x2 > x1 && y2 > y1).then_some([x1, y1, x2 - x1, y2 - y1])
}

/// Windows lists windows topmost first. For the first visible window of
/// this app instance, pick the display showing the largest part of it.
/// On equal areas keep the earlier display (primary first).
pub fn private_display(binding: TargetBinding, displays: &[DisplayInfo], windows: &[WindowInfo]) -> Option<u32> {
    for window in windows.iter().filter(|w| w.owner == binding && w.on_screen) {
        let mut best = None;
        let mut area = 0.0;
        for d in displays {
            let [x, y] = d.origin;
            if let Some([_, _, w, h]) = intersect(window.rect, [x, y, d.width_pt, d.height_pt])
                && w * h > area
            {
                area = w * h;
                best = Some(d.id);
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

/// Where a display lies from another, for the model: "left of it".
pub fn side(from: [f64; 4], to: [f64; 4]) -> &'static str {
    let (dx, dy) = (to[0] + to[2] / 2.0 - from[0] - from[2] / 2.0, to[1] + to[3] / 2.0 - from[1] - from[3] / 2.0);
    match (dx.abs() >= dy.abs(), dx < 0.0, dy < 0.0) {
        (true, true, _) => "left",
        (true, false, _) => "right",
        (false, _, true) => "above",
        (false, _, false) => "below",
    }
}

/// Decide what one frame may show.
pub fn plan_capture(
    scope: &CaptureScope,
    display_bounds: [f64; 4],
    windows: &[WindowInfo],
) -> Result<CapturePlan, Refusal> {
    let binding = match scope {
        CaptureScope::FullScreen { .. } => {
            return Ok(CapturePlan {
                region: display_bounds,
                keep: None,
                windows: None,
            });
        }
        CaptureScope::Private { binding, .. } => *binding,
    };
    let mine: Vec<[f64; 4]> = windows
        .iter()
        .filter(|w| w.owner == binding && w.on_screen && w.rect[2] > 0.0 && w.rect[3] > 0.0)
        .filter_map(|w| intersect(w.rect, display_bounds))
        .collect();
    if mine.is_empty() {
        return Err(Refusal::NoTargetWindow);
    }
    let (mut x1, mut y1, mut x2, mut y2) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for r in &mine {
        x1 = x1.min(r[0]);
        y1 = y1.min(r[1]);
        x2 = x2.max(r[0] + r[2]);
        y2 = y2.max(r[1] + r[3]);
    }
    let p = CROP_PADDING_PT;
    let region = intersect([x1 - p, y1 - p, x2 - x1 + 2.0 * p, y2 - y1 + 2.0 * p], display_bounds)
        .ok_or(Refusal::NoTargetWindow)?;
    Ok(CapturePlan {
        region,
        windows: Some(mine.len() as u32),
        keep: Some(mine),
    })
}

/// Answers whether a pid is still the same process.
pub trait ProcessProbe {
    fn start_time(&self, pid: u32) -> Option<u64>;
}

/// Checks every frame before it is sent. In Private mode the first frame from
/// another process, or any frame after the target exited or its pid was
/// reused, latches the guard: capture stops for the rest of the session.
#[derive(Debug, Clone)]
pub struct FrameGuard {
    binding: Option<TargetBinding>,
    tripped: Option<String>,
}

impl FrameGuard {
    pub fn new(scope: &CaptureScope) -> Self {
        FrameGuard {
            binding: scope.binding(),
            tripped: None,
        }
    }
    pub fn tripped(&self) -> Option<&str> {
        self.tripped.as_deref()
    }
    /// `owner` is the process the capture backend says the frame came from.
    pub fn allow(&mut self, owner: Option<TargetBinding>, probe: &dyn ProcessProbe) -> bool {
        if self.tripped.is_some() {
            return false;
        }
        let Some(binding) = self.binding else { return true };
        let why = if owner != Some(binding) {
            Some("frame not from the bound target")
        } else if probe.start_time(binding.pid) != Some(binding.start_time) {
            Some("target exited or its pid was reused")
        } else {
            None
        };
        if let Some(why) = why {
            self.tripped = Some(why.to_string());
            return false;
        }
        true
    }
}

/// One accessibility node as an OS backend reads it, rect in frame pixels.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AxNode {
    /// Normalized role: button, field, link, tab, menuitem, cell, row, checkbox,
    /// radio, combobox, slider, text, image, group, window, ...
    pub role: String,
    pub title: Option<String>,
    pub label: Option<String>,
    pub placeholder: Option<String>,
    pub id: Option<String>,
    pub value: Option<String>,
    pub enabled: bool,
    /// Password or other protected text: listed by role (`SECURE_ROLE`) and
    /// frame only, never a name or value, and nothing under it is listed.
    pub secure: bool,
    /// It has keyboard focus (UIA HasKeyboardFocus or the target's focus
    /// window, AT-SPI STATE_FOCUSED). Read so the client knows when typing
    /// would land in a password field; never sent.
    pub focused: bool,
    pub owner: Option<TargetBinding>,
    pub rect: [i64; 4],
    /// A dialog, sheet or alert (AT-SPI dialog, alert or file chooser; a UI
    /// Automation dialog or modal window). Its title and text become the
    /// `dialog` of every element under it, as on macOS: the gate reads an OK
    /// button under "Delete Report 12? This cannot be undone." as a delete.
    pub dialog: bool,
    /// Scrolled out of view, and usable all the same (a web page's, through
    /// the browser extension): listed after what is in view.
    pub off: bool,
    pub children: Vec<AxNode>,
}

/// Longest `dialog` text, in characters (as on macOS).
pub const DIALOG_LIMIT: usize = 200;
/// Nodes read under a dialog for its text.
const DIALOG_NODES: usize = 80;

/// A dialog's title (its name, else its description), then the text nodes
/// under it, whitespace collapsed, repeats dropped, on one line and capped
/// at DIALOG_LIMIT characters. A bounded walk that never reads under a
/// secure field nor into another process's nodes.
pub fn dialog_text(d: &AxNode, binding: TargetBinding) -> String {
    let own = d
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .or(d.label.as_deref());
    let mut parts: Vec<&str> = own.into_iter().collect();
    let mut stack: Vec<&AxNode> = d.children.iter().rev().collect();
    let mut seen = 0;
    while let Some(n) = stack.pop() {
        if seen >= DIALOG_NODES {
            break;
        }
        seen += 1;
        if n.secure || n.owner != Some(binding) {
            continue; // and nothing under it
        }
        if n.role == "text"
            && let Some(t) = n.title.as_deref().or(n.value.as_deref())
        {
            parts.push(t);
        }
        stack.extend(n.children.iter().rev());
    }
    let mut out: Vec<String> = Vec::new();
    for p in parts {
        let p = p.split_whitespace().collect::<Vec<_>>().join(" ");
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out.join(" ").chars().take(DIALOG_LIMIT).collect()
}

pub const MAX_ELEMENTS: usize = 150;
/// The role of a password field in the element table. The brain reads it as
/// a text field that always asks (credentials) and keeps no text with it.
pub const SECURE_ROLE: &str = "password";
/// The error of a line that would type into a password field without the
/// user's yes on that line (`WireCommand::confirmed`). Nothing is typed.
pub const SECURE_FIELD: &str = "secure_field";
/// The error of an element line on a password row in Background mode: it
/// would focus the field and bring the app to the front. A click into the
/// field (Background keys follow it) and then a confirmed `type` work.
pub const SECURE_BACKGROUND_FOCUS: &str = "background_focus: a password field is focused before typing, which would steal the foreground in Background mode; click it, then type";
const CONTROLS: [&str; 13] = [
    "button", "field", "link", "tab", "menuitem", "cell", "row", "checkbox", "radio", "combobox", "slider", "document",
    "terminal",
];
const CONTENT: [&str; 2] = ["text", "image"];

/// Longest `window_text`, in characters.
pub const TEXT_LIMIT: usize = 60_000;

/// What the front window says, what is scrolled out of view included: a line
/// per row of the page, its cells apart. Of a browser only the page, not its
/// own buttons. A small window in front of it (a dialog, "Translate this
/// page?") is told too, before it. The same rule as `element_table`: nothing of another process,
/// nothing of a password field nor of what is under one.
pub fn window_text(roots: &[AxNode], binding: TargetBinding) -> String {
    fn document(n: &AxNode, binding: TargetBinding) -> Option<&AxNode> {
        if n.owner != Some(binding) || n.secure {
            return None;
        }
        if n.role == "document" && !n.children.is_empty() {
            return Some(n);
        }
        // The largest: a side panel is a page of its own.
        n.children.iter().filter_map(|c| document(c, binding)).max_by_key(|d| area(d))
    }
    fn area(n: &AxNode) -> i64 {
        n.rect[2].max(0) * n.rect[3].max(0)
    }
    /// `said`: what the control around it already told.
    fn walk(n: &AxNode, binding: TargetBinding, said: &str, out: &mut Vec<([i64; 4], String)>) {
        if n.owner != Some(binding) || n.secure {
            return;
        }
        let name = n.title.as_deref().unwrap_or("").trim();
        let value = n.value.as_deref().unwrap_or("").trim();
        let told = match n.role.as_str() {
            "document" | "window" | "group" => String::new(),
            _ if value.is_empty() || value == name => name.to_string(),
            _ if name.is_empty() => value.to_string(),
            _ => format!("{name}: {value}"),
        };
        let new = !told.is_empty() && !said.contains(&told);
        if new {
            let kind = match n.role.as_str() {
                "text" | "cell" | "row" | "listitem" => "",
                other => other,
            };
            let off = if n.enabled { "" } else { " (disabled)" };
            let line = if kind.is_empty() { told.clone() } else { format!("[{kind}] {told}{off}") };
            out.push((n.rect, line));
        }
        for c in &n.children {
            walk(c, binding, if new { &told } else { said }, out);
        }
    }
    let largest = roots.iter().map(area).max().unwrap_or(0);
    let mut text = String::new();
    for root in roots {
        let mut found = Vec::new();
        walk(document(root, binding).unwrap_or(root), binding, "", &mut found);
        if found.is_empty() {
            continue; // a tooltip, a clear layer
        }
        if !text.is_empty() {
            text.push('\n');
        }
        let mut before: Option<[i64; 4]> = None;
        for (r, line) in found {
            // Beside the one before it: the same row.
            let beside = before.is_some_and(|b| {
                let middle = r[1] + r[3] / 2;
                r[3] > 0 && b[3] > 0 && middle >= b[1] && middle < b[1] + b[3] && r[0] >= b[0] + b[2] / 2
            });
            if before.is_some() {
                text.push_str(if beside { " | " } else { "\n" });
            }
            text.push_str(&line);
            before = Some(r);
            if text.chars().count() > TEXT_LIMIT {
                break;
            }
        }
        if area(root) * 4 >= largest {
            break; // the window itself: what is behind it is not in use
        }
    }
    text.chars().take(TEXT_LIMIT).collect()
}

/// Build the numbered element table of the bound target: enabled controls,
/// then disabled ones, then text and images, each in reading order; at most
/// 150 (`truncated` when more: the front window's come first, and what a row
/// says about itself last, so a dialog's own fields and buttons are always
/// there). A window listed twice, by itself and inside its owner, counts
/// once. Nodes of other processes and their subtrees, everything under a
/// password field, and nodes whose centre is outside the frame are dropped. A
/// password field itself is listed by role (`SECURE_ROLE`) and frame only, so
/// the brain's gate can tell that a click or typing lands in one; its name and
/// value never leave.
pub fn element_table(roots: &[AxNode], binding: TargetBinding, frame: [u32; 2]) -> (Vec<AxElement>, bool) {
    /// Group, node, dialog text, and whether it only describes its row.
    type Found<'a> = Vec<(u8, &'a AxNode, Option<String>, bool)>;
    let mut found: Found = Vec::new();
    /// `dialog`: the text of the innermost dialog `n` sits in. A dialog with
    /// no text keeps the one around it: the field is never dropped.
    fn walk<'a>(
        n: &'a AxNode,
        binding: TargetBinding,
        frame: [u32; 2],
        dialog: Option<&str>,
        in_row: bool,
        out: &mut Found<'a>,
    ) {
        if n.owner != Some(binding) {
            return; // the whole subtree
        }
        let (cx, cy) = (n.rect[0] + n.rect[2] / 2, n.rect[1] + n.rect[3] / 2);
        let inside = cx >= 0 && cy >= 0 && cx < frame[0] as i64 && cy < frame[1] as i64;
        if n.secure {
            if inside && n.rect[2] > 1 && n.rect[3] > 1 {
                out.push((if n.enabled { 0 } else { 1 }, n, None, false));
            }
            return; // nothing under it
        }
        let group = if CONTROLS.contains(&n.role.as_str()) {
            Some(if n.enabled { 0 } else { 1 })
        } else if CONTENT.contains(&n.role.as_str()) {
            Some(2)
        } else {
            None
        };
        if let (Some(g), true) = (group, inside || n.off) {
            let detail = in_row && ["field", "text", "image"].contains(&n.role.as_str());
            out.push((g, n, dialog.map(str::to_string), detail));
        }
        let own = n.dialog.then(|| dialog_text(n, binding)).filter(|t| !t.is_empty());
        let inner = own.as_deref().or(dialog);
        for c in &n.children {
            walk(c, binding, frame, inner, n.role == "row" || n.role == "listitem", out);
        }
    }
    // The front window is read first.
    let mut ranked: Vec<(usize, _)> = Vec::new();
    let mut seen = std::collections::HashMap::new();
    // Windows in front that have controls. What they cover is not on the
    // screenshot: of two open documents the list gave two "Data" menus, and
    // the one behind sorted the wrong sheet. A window without controls (a
    // tooltip, a clear layer over the app) covers nothing.
    let mut covers: Vec<[i64; 4]> = Vec::new();
    for (window, r) in roots.iter().enumerate() {
        walk(r, binding, frame, None, false, &mut found);
        let covered = |n: &AxNode| {
            let (x, y) = (n.rect[0] + n.rect[2] / 2, n.rect[1] + n.rect[3] / 2);
            covers.iter().any(|c| x >= c[0] && y >= c[1] && x < c[0] + c[2] && y < c[1] + c[3])
        };
        let hides = r.role == "window" && found.iter().any(|f| f.0 == 0);
        for f in found.drain(..) {
            let n = f.1;
            let key = (&n.role, &n.title, &n.label, &n.placeholder, &n.id, &n.value, n.rect);
            if !seen.contains_key(&key) && !n.off && covered(n) {
                continue;
            }
            let at = *seen.entry(key).or_insert(ranked.len());
            if at == ranked.len() {
                ranked.push((window, f));
            } else if ranked[at].1.2.is_none() {
                ranked[at].1.2 = f.2; // what the gate reads about a dialog's button
            }
        }
        if hides {
            covers.push(r.rect);
        }
    }
    let truncated = ranked.iter().filter(|(_, f)| !f.1.off).count() > MAX_ELEMENTS;
    if ranked.len() > MAX_ELEMENTS {
        // Of what is out of view the nearest, whatever it is: a row stays whole.
        let away = |n: &AxNode| if n.off { n.rect[1].abs() } else { 0 };
        ranked.sort_by_key(|(window, (g, n, _, detail))| {
            (n.off, away(n), *window, *detail, *g, n.rect[1], n.rect[0])
        });
        ranked.truncate(MAX_ELEMENTS);
    }
    let mut found: Found = ranked.into_iter().map(|(_, f)| f).collect();
    // What is on top comes first: "Close" of a dialog, not of the window it covers.
    found.sort_by_key(|(g, n, dialog, _)| (n.off, dialog.is_none(), *g, n.rect[1], n.rect[0]));
    let table = found
        .into_iter()
        .enumerate()
        .map(|(i, (_, n, dialog, _))| {
            if n.secure {
                // Role and frame only: no name, value or dialog text.
                AxElement {
                    n: Some(i as u32 + 1),
                    role: SECURE_ROLE.to_string(),
                    x: n.rect[0],
                    y: n.rect[1],
                    w: n.rect[2],
                    h: n.rect[3],
                    ..Default::default()
                }
            } else {
                AxElement {
                    n: Some(i as u32 + 1),
                    role: n.role.clone(),
                    title: n.title.clone(),
                    label: n.label.clone(),
                    placeholder: n.placeholder.clone(),
                    id: n.id.clone(),
                    value: n.value.clone(),
                    enabled: (!n.enabled).then_some(false),
                    layer: dialog.is_some().then(|| "dialog".to_string()),
                    dialog,
                    off: n.off.then_some(true),
                    x: n.rect[0],
                    y: n.rect[1],
                    w: n.rect[2],
                    h: n.rect[3],
                }
            }
        })
        .collect();
    (table, truncated)
}

/// Whether typing would land in a password field of the bound target: one
/// that has keyboard focus, or the one under `clicked` (the last click, in
/// the frame pixels the tree was read in). Only roles, frames and focus are
/// read; other processes' nodes are skipped.
/// Whether the bound target shows a password field anywhere: then Tab may lead into one.
pub fn has_secure(roots: &[AxNode], binding: TargetBinding) -> bool {
    roots.iter().any(|n| n.owner == Some(binding) && (n.secure || has_secure(&n.children, binding)))
}

pub fn types_into_secure(roots: &[AxNode], binding: TargetBinding, clicked: Option<(i64, i64)>) -> bool {
    fn walk(n: &AxNode, binding: TargetBinding, clicked: Option<(i64, i64)>) -> bool {
        if n.owner != Some(binding) {
            return false;
        }
        if n.secure {
            let [x, y, w, h] = n.rect;
            return n.focused || clicked.is_some_and(|(cx, cy)| cx >= x && cy >= y && cx < x + w && cy < y + h);
        }
        n.children.iter().any(|c| walk(c, binding, clicked))
    }
    roots.iter().any(|r| walk(r, binding, clicked))
}

/// `client.state.frontmost_app`: the target's name when it is frontmost, else
/// None. Another app's name never leaves the client.
pub fn frontmost_for_wire(frontmost: Option<TargetBinding>, scope: &CaptureScope) -> Option<String> {
    match scope {
        CaptureScope::Private { binding, name, .. } if frontmost == Some(*binding) => Some(name.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: TargetBinding = TargetBinding {
        pid: 42,
        start_time: 1000,
    };
    const OTHER: TargetBinding = TargetBinding { pid: 7, start_time: 5 };
    const REUSED: TargetBinding = TargetBinding {
        pid: 42,
        start_time: 2000,
    };

    fn private() -> CaptureScope {
        CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        }
    }

    struct Probe(Option<u64>);
    impl ProcessProbe for Probe {
        fn start_time(&self, _pid: u32) -> Option<u64> {
            self.0
        }
    }

    #[test]
    fn full_screen_is_the_default_scope_and_captures_the_display() {
        let plan = plan_capture(
            &CaptureScope::FullScreen { display: 1 },
            [0.0, 0.0, 1920.0, 1080.0],
            &[],
        )
        .unwrap();
        assert_eq!(
            plan,
            CapturePlan {
                region: [0.0, 0.0, 1920.0, 1080.0],
                keep: None,
                windows: None
            }
        );
    }

    #[test]
    fn private_display_follows_the_top_window_of_the_bound_instance() {
        let display = |id, origin| DisplayInfo {
            id,
            origin,
            width_pt: 1280.0,
            height_pt: 800.0,
            scale: 1.0,
        };
        let displays = [display(1, [0.0, 0.0]), display(7, [-1280.0, -200.0])];
        let win = |owner, rect, on_screen| WindowInfo { owner, rect, on_screen };
        let primary = [50.0, 50.0, 800.0, 500.0];
        let windows = [
            win(OTHER, primary, true),
            win(REUSED, primary, true),
            win(APP, primary, false),
            win(APP, [10.0, -150.0, 100.0, 50.0], true), // gap between displays
            win(APP, [-320.0, 50.0, 400.0, 200.0], true),
            win(APP, primary, true),
        ];
        assert_eq!(private_display(APP, &displays, &windows), Some(7));
        assert_eq!(private_display(APP, &displays, &windows[..4]), None);
        let tie = win(APP, [-100.0, 10.0, 200.0, 50.0], true);
        assert_eq!(private_display(APP, &displays, &[tie]), Some(1));
    }

    #[test]
    fn private_mode_crops_to_the_target_and_fails_closed() {
        let win = |owner, rect, on_screen| WindowInfo { owner, rect, on_screen };
        let windows = [
            win(APP, [100.0, 100.0, 400.0, 300.0], true),
            win(APP, [600.0, 120.0, 100.0, 100.0], true),
            win(OTHER, [0.0, 0.0, 1920.0, 1080.0], true),
            win(REUSED, [50.0, 50.0, 10.0, 10.0], true),
            win(APP, [900.0, 900.0, 50.0, 50.0], false),
        ];
        let plan = plan_capture(&private(), [0.0, 0.0, 1920.0, 1080.0], &windows).unwrap();
        assert_eq!(plan.region, [92.0, 92.0, 616.0, 316.0]);
        assert_eq!(plan.windows, Some(2));
        assert_eq!(plan.keep.unwrap().len(), 2);
        // Only other apps' windows, or the target minimized: nothing at all.
        assert_eq!(
            plan_capture(&private(), [0.0, 0.0, 1920.0, 1080.0], &windows[2..]),
            Err(Refusal::NoTargetWindow)
        );
    }

    #[test]
    fn frame_guard_latches_on_a_foreign_frame_or_pid_reuse() {
        let alive = Probe(Some(1000));
        let mut g = FrameGuard::new(&private());
        assert!(g.allow(Some(APP), &alive));
        assert!(!g.allow(Some(OTHER), &alive));
        assert!(!g.allow(Some(APP), &alive), "stays stopped for good");
        let mut g = FrameGuard::new(&private());
        assert!(!g.allow(Some(APP), &Probe(Some(2000))), "pid reused");
        let mut g = FrameGuard::new(&private());
        assert!(!g.allow(None, &alive), "unknown owner");
        let mut g = FrameGuard::new(&CaptureScope::FullScreen { display: 1 });
        assert!(g.allow(None, &Probe(None)));
    }

    fn node(role: &str, title: &str, owner: TargetBinding, rect: [i64; 4]) -> AxNode {
        AxNode {
            role: role.into(),
            title: Some(title.into()),
            enabled: true,
            owner: Some(owner),
            rect,
            ..Default::default()
        }
    }

    #[test]
    fn a_dialog_in_front_keeps_its_field_and_buttons_in_a_long_list() {
        let mut dialog = node("window", "Open", APP, [0, 0, 700, 700]);
        dialog.dialog = true;
        for i in 0..60 {
            let mut row = node("row", &format!("file {i}"), APP, [10, 10 + i, 600, 1]);
            for (k, x) in ["Name", "Date", "Size"].iter().zip([10, 200, 400]) {
                row.children.push(node("field", &format!("{k} {i}"), APP, [x, 10 + i, 100, 1]));
            }
            dialog.children.push(row);
        }
        dialog.children.push(node("field", "File name:", APP, [100, 620, 300, 20]));
        dialog.children.push(node("button", "Open", APP, [500, 660, 80, 20]));
        let mut main = node("window", "Sheet", APP, [0, 0, 900, 900]);
        for i in 0..100 {
            main.children.push(node("button", &format!("tool {i}"), APP, [i * 5, 1, 4, 4]));
        }
        // The owner lists it again, without saying that it is a dialog.
        let mut again = dialog.clone();
        again.dialog = false;
        main.children.push(again);
        let (table, truncated) = element_table(&[dialog.clone(), main.clone()], APP, [1000, 1000]);
        assert_eq!((table.len(), truncated), (MAX_ELEMENTS, true));
        let named = |t: &str| table.iter().filter(|e| e.title.as_deref() == Some(t)).count();
        assert_eq!((named("File name:"), named("Open"), named("file 59")), (1, 1, 1));
        // Whichever copy is read first, the dialog's text stays on its button.
        main.children.truncate(0);
        main.children.push(dialog.children.last().unwrap().clone());
        let (table, _) = element_table(&[main, dialog], APP, [1000, 1000]);
        let open = table.iter().find(|e| e.title.as_deref() == Some("Open")).unwrap();
        assert!(open.dialog.is_some());
    }

    #[test]
    fn what_a_window_in_front_covers_is_not_listed() {
        let sheet = |name: &str, x: i64| {
            let mut w = node("window", name, APP, [x, 0, 500, 500]);
            w.children.push(node("menuitem", "Data", APP, [x + 300, 10, 40, 20]));
            w.children.push(node("button", &format!("Close {name}"), APP, [x + 470, 10, 20, 20]));
            w
        };
        let names = |roots: &[AxNode]| -> Vec<String> {
            element_table(roots, APP, [1000, 1000]).0.into_iter().map(|e| e.title.unwrap()).collect()
        };
        let (front, behind) = (sheet("a", 0), sheet("b", 100));
        assert_eq!(names(&[front.clone(), behind]), ["Data", "Close a", "Close b"], "one Data: the visible one");
        // A tooltip or a clear layer over the app hides nothing.
        let layer = node("window", "", APP, [0, 0, 1000, 1000]);
        assert_eq!(names(&[layer, front]), ["Data", "Close a"]);
    }

    #[test]
    fn element_table_holds_only_the_target_and_lists_password_fields_by_role_and_frame_only() {
        let mut login = node("group", "login", APP, [0, 0, 400, 300]);
        let mut password = node("field", "Password", APP, [10, 50, 200, 20]);
        password.secure = true;
        password.label = Some("Your password".into());
        password.placeholder = Some("hunter2 hint".into());
        password.id = Some("pw".into());
        password.value = Some("hunter2".into());
        password.children.push(node("text", "inner", APP, [12, 52, 10, 10]));
        let mut other_pw = node("field", "Other password", OTHER, [10, 250, 200, 20]);
        other_pw.secure = true;
        let mut disabled = node("button", "Later", APP, [10, 10, 50, 20]);
        disabled.enabled = false;
        login.children = vec![
            node("text", "Welcome", APP, [10, 0, 80, 10]),
            password,
            node("button", "Sign in", APP, [100, 100, 60, 20]),
            disabled,
            node("field", "User", APP, [10, 20, 200, 20]),
            node("button", "Other app", OTHER, [10, 200, 60, 20]),
            other_pw,
            node("button", "Offscreen", APP, [5000, 5000, 10, 10]),
        ];
        let (table, truncated) = element_table(&[login], APP, [400, 300]);
        let names: Vec<_> = table
            .iter()
            .map(|e| (e.n.unwrap(), e.role.as_str(), e.title.clone(), e.enabled))
            .collect();
        assert_eq!(
            names,
            vec![
                (1, "field", Some("User".to_string()), None),
                (2, SECURE_ROLE, None, None),
                (3, "button", Some("Sign in".to_string()), None),
                (4, "button", Some("Later".to_string()), Some(false)),
                (5, "text", Some("Welcome".to_string()), None),
            ]
        );
        // The password row: role and frame, nothing else, nothing under it.
        assert_eq!(
            table[1],
            AxElement {
                n: Some(2),
                role: "password".into(),
                x: 10,
                y: 50,
                w: 200,
                h: 20,
                ..Default::default()
            }
        );
        let wire = serde_json::to_string(&table).unwrap();
        for secret in ["hunter2", "Your password", "\"pw\"", "inner", "Other password"] {
            assert!(!wire.contains(secret), "{secret} leaked: {wire}");
        }
        assert!(!truncated);
        let many: Vec<AxNode> = (0..200).map(|i| node("button", "b", APP, [i, 0, 1, 1])).collect();
        let (table, truncated) = element_table(&many, APP, [400, 300]);
        assert_eq!((table.len(), truncated), (MAX_ELEMENTS, true));
    }

    #[test]
    fn elements_in_a_dialog_carry_its_title_and_text() {
        let mut win = node("window", "Reports", APP, [0, 0, 400, 300]);
        let mut dialog = node("group", "Delete report", APP, [50, 50, 300, 200]);
        dialog.dialog = true;
        let mut pw = node("field", "Password", APP, [60, 100, 100, 20]);
        pw.secure = true;
        pw.children.push(node("text", "hunter2", APP, [60, 100, 10, 10]));
        dialog.children = vec![
            node("text", "Delete  \"Report 12\"?", APP, [60, 60, 200, 20]),
            node("text", "This cannot\nbe undone.", APP, [60, 80, 200, 20]),
            node("text", "Delete report", APP, [60, 90, 200, 5]), // the title again: once
            pw,
            node("text", "Other app", OTHER, [60, 120, 50, 10]),
            node("button", "OK", APP, [60, 150, 50, 20]),
        ];
        win.children = vec![node("button", "New", APP, [10, 10, 50, 20]), dialog];
        let (table, _) = element_table(&[win], APP, [400, 300]);
        let ok = table.iter().find(|e| e.title.as_deref() == Some("OK")).unwrap();
        let text = "Delete report Delete \"Report 12\"? This cannot be undone.";
        assert_eq!(ok.dialog.as_deref(), Some(text));
        let new = table.iter().find(|e| e.title.as_deref() == Some("New")).unwrap();
        assert_eq!(new.dialog, None, "outside the dialog");
        assert!(
            serde_json::to_value(new).unwrap().get("dialog").is_none(),
            "omitted outside"
        );
        assert_eq!(serde_json::to_value(ok).unwrap()["dialog"], text);
        // The password row in it: role and frame only, no dialog text.
        let pw = table.iter().find(|e| e.role == SECURE_ROLE).unwrap();
        assert_eq!((pw.title.as_deref(), pw.dialog.as_deref()), (None, None));
        assert!(!serde_json::to_string(&table).unwrap().contains("hunter2"));
    }

    #[test]
    fn dialog_text_is_capped_and_an_empty_inner_dialog_keeps_the_outer_one() {
        let mut outer = node("window", "Erase disk?", APP, [0, 0, 400, 300]);
        outer.dialog = true;
        let mut inner = node("group", "", APP, [0, 0, 400, 300]);
        inner.title = None;
        inner.dialog = true;
        inner.children = vec![node("button", "Erase", APP, [10, 10, 50, 20])];
        outer.children = vec![inner];
        let (table, _) = element_table(&[outer], APP, [400, 300]);
        assert_eq!(table[0].dialog.as_deref(), Some("Erase disk?"));
        let mut long = node("window", &"x".repeat(500), APP, [0, 0, 400, 300]);
        long.dialog = true;
        assert_eq!(dialog_text(&long, APP).chars().count(), DIALOG_LIMIT);
    }

    #[test]
    fn typing_lands_in_a_password_field_when_it_has_focus_or_was_clicked() {
        let mut window = node("window", "Sign in", APP, [0, 0, 400, 300]);
        let mut password = node("field", "Password", APP, [10, 50, 200, 20]);
        password.secure = true;
        let mut foreign = node("field", "Other", OTHER, [10, 200, 200, 20]);
        foreign.secure = true;
        foreign.focused = true;
        let mut user = node("field", "User", APP, [10, 20, 200, 20]);
        user.focused = true;
        window.children = vec![user, password, foreign];
        let roots = [window];
        assert!(!types_into_secure(&roots, APP, None), "a focused plain field");
        assert!(
            types_into_secure(&roots, APP, Some((20, 55))),
            "clicked into the password field"
        );
        assert!(
            !types_into_secure(&roots, APP, Some((20, 25))),
            "clicked into the user field"
        );
        assert!(
            !types_into_secure(&roots, APP, Some((20, 205))),
            "another app's field is never read"
        );
        let mut focused = roots.clone();
        focused[0].children[1].focused = true;
        assert!(types_into_secure(&focused, APP, None), "the password field has focus");
        assert!(types_into_secure(&focused, APP, Some((20, 25))));
    }

    #[test]
    fn other_apps_names_never_reach_the_wire() {
        assert_eq!(frontmost_for_wire(Some(APP), &private()), Some("FixtureApp".into()));
        assert_eq!(frontmost_for_wire(Some(OTHER), &private()), None);
        assert_eq!(
            frontmost_for_wire(Some(OTHER), &CaptureScope::FullScreen { display: 1 }),
            None
        );
    }

    #[test]
    fn the_whole_text_of_a_window_but_never_a_password() {
        let me = TargetBinding { pid: 7, start_time: 1 };
        let node = |role: &str, title: &str, rect: [i64; 4], children: Vec<AxNode>| AxNode {
            role: role.into(),
            title: (!title.is_empty()).then(|| title.into()),
            enabled: true,
            owner: Some(me),
            rect,
            children,
            ..Default::default()
        };
        let mut secret = node("field", "Clave", [0, 60, 90, 20], vec![node("text", "abc", [0, 60, 90, 20], vec![])]);
        secret.secure = true;
        let mut other = node("text", "de otra app", [0, 90, 90, 20], vec![]);
        other.owner = Some(TargetBinding { pid: 8, start_time: 1 });
        let page = node(
            "document",
            "Pedidos",
            [0, 0, 500, 9000],
            vec![
                node("cell", "7034", [0, 0, 50, 20], vec![node("text", "7034", [0, 0, 50, 20], vec![])]),
                node("cell", "Ana", [60, 0, 50, 20], vec![]),
                node("button", "Siguiente", [0, 8000, 50, 20], vec![node("text", "Siguiente", [0, 8000, 50, 20], vec![])]),
                secret,
                other,
            ],
        );
        let window = node("window", "Chrome", [0, 0, 500, 500], vec![node("button", "Atrás", [0, 0, 9, 9], vec![]), page]);
        // A bubble in front of it hides neither itself nor the page.
        let mut bubble = window.clone();
        bubble.rect = [0, 0, 60, 30];
        bubble.children = vec![AxNode { role: "text".into(), title: Some("Translate?".into()), ..bubble.children[0].clone() }];
        bubble.children[0].children.clear();
        let both = window_text(&[bubble, window.clone()], me);
        assert!(both.starts_with("Translate?\n") && both.ends_with("7034 | Ana\n[button] Siguiente"), "{both}");
        assert_eq!(window_text(&[window], me), "7034 | Ana\n[button] Siguiente");
    }
}
