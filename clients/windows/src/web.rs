//! What the browser extension (`clients/browser-extension`) says about the
//! page on screen, laid over what UI Automation read of the same window.
//!
//! The page's elements take the place of the document's: only what can be
//! seen, with the options of each list. Each is tied to the UI Automation
//! element in the same place (its twin), which goes on doing the presses.

use serde::Deserialize;

use crate::uia::{UiaElement, control, role};

/// Handles from here on are places in the list of web elements, not in the
/// UI Automation store.
pub const FIRST: usize = 1 << 40;
/// The value of a document that is still arriving.
pub const LOADING: &str = "loading";

#[derive(Debug, Clone, Deserialize)]
pub struct Page {
    pub tab: i64,
    pub page: String,
    pub width: f64,
    pub height: f64,
    /// Something in it cannot be read from inside (another site's frame, a
    /// large drawing).
    pub partial: bool,
    /// All of it has arrived.
    #[serde(default = "yes")]
    pub ready: bool,
    pub nodes: Vec<Node>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Node {
    #[serde(rename = "ref")]
    pub id: u64,
    pub role: String,
    /// In the page's own pixels, from the corner of what is visible of it.
    pub rect: [f64; 4],
    #[serde(default)]
    pub dialog: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub focused: Option<bool>,
    #[serde(default)]
    pub options: Option<Vec<String>>,
    #[serde(default)]
    pub more: Option<bool>,
    /// Scrolled out of view.
    #[serde(default)]
    pub off: bool,
}

/// One element of the page: how the extension calls it, and its twin.
#[derive(Debug, Clone, PartialEq)]
pub struct Web {
    pub tab: i64,
    pub page: String,
    pub id: u64,
    pub twin: Option<usize>,
}

fn control_type(role: &str) -> Option<i32> {
    Some(match role {
        "button" => control::BUTTON,
        "link" => control::HYPERLINK,
        "checkbox" => control::CHECK_BOX,
        "radio" => control::RADIO_BUTTON,
        "combobox" => control::COMBO_BOX,
        "field" | "password" => control::EDIT,
        "tab" => control::TAB_ITEM,
        "menuitem" => control::MENU_ITEM,
        "slider" => control::SLIDER,
        "row" => control::LIST_ITEM,
        "text" => control::TEXT,
        "image" => control::IMAGE,
        _ => return None,
    })
}

/// The page a window shows: its document, never one inside it.
pub fn document(root: &UiaElement) -> Option<&UiaElement> {
    if root.control_type == control::DOCUMENT {
        return Some(root);
    }
    root.children.iter().find_map(document)
}

fn document_mut(root: &mut UiaElement) -> Option<&mut UiaElement> {
    if root.control_type == control::DOCUMENT {
        return Some(root);
    }
    root.children.iter_mut().find_map(document_mut)
}

/// Whether this is the page in that document: the same shape. Two windows may
/// be on one address.
pub fn fits(doc: &UiaElement, page: &Page) -> bool {
    let [_, _, w, h] = doc.rect;
    if page.partial || page.width < 1.0 || page.height < 1.0 || w < 1 || h < 1 {
        return false;
    }
    let (sx, sy) = (w as f64 / page.width, h as f64 / page.height);
    (sx / sy - 1.0).abs() < 0.04
}

fn near(a: [i64; 4], b: [i64; 4]) -> bool {
    (0..4).all(|i| (a[i] - b[i]).abs() <= 3)
}

fn each<'a>(e: &'a UiaElement, f: &mut impl FnMut(&'a UiaElement)) {
    f(e);
    e.children.iter().for_each(|c| each(c, f));
}

/// The page's elements in place of the document's. What stays of the old ones:
/// the open list of a drop-down (the system draws it, not the page) and a
/// password field the page did not tell of. `first`: the first handle. Returns what the handles stand for.
pub fn lay_over(root: &mut UiaElement, page: &Page, first: usize, frame: [u32; 2]) -> Vec<Web> {
    let Some(doc) = document_mut(root) else { return Vec::new() };
    let old = std::mem::take(&mut doc.children);
    let mut flat: Vec<&UiaElement> = Vec::new();
    old.iter().for_each(|o| each(o, &mut |e| flat.push(e)));
    let (sx, sy) = (doc.rect[2] as f64 / page.width, doc.rect[3] as f64 / page.height);
    let mut webs = Vec::new();
    let mut out: Vec<UiaElement> = Vec::new();
    let mut secure: Vec<[i64; 4]> = Vec::new();
    for n in &page.nodes {
        let Some(control_type) = control_type(&n.role) else { continue };
        let rect = [
            doc.rect[0] + (n.rect[0] * sx).round() as i64,
            doc.rect[1] + (n.rect[1] * sy).round() as i64,
            (n.rect[2] * sx).round() as i64,
            (n.rect[3] * sy).round() as i64,
        ];
        // Or in a part of the window that lies outside the screen.
        let (x, y) = (rect[0] + rect[2] / 2, rect[1] + rect[3] / 2);
        let off = n.off || x < 0 || y < 0 || x >= frame[0] as i64 || y >= frame[1] as i64;
        let is_password = n.role == "password";
        let twin = flat.iter().filter(|_| !n.off).find(|t| t.is_password == is_password && near(t.rect, rect) && (is_password || role(t.control_type) == role(control_type)));
        let text = |s: &Option<String>| s.clone().unwrap_or_default();
        let mut e = UiaElement {
            handle: first + webs.len(),
            control_type,
            is_enabled: n.enabled.unwrap_or(true),
            is_password,
            has_keyboard_focus: n.focused.unwrap_or(false),
            process_id: doc.process_id,
            rect,
            off,
            ..Default::default()
        };
        if is_password {
            secure.push(rect);
        } else {
            e.name = text(&n.name);
            e.value = n.value.clone();
            e.help_text = match &n.options {
                Some(o) if !o.is_empty() => format!("options: {}{}", o.join(" | "), if n.more == Some(true) { " | ..." } else { "" }),
                _ => text(&n.placeholder),
            };
            if e.name.is_empty() && n.options.is_none() {
                e.name = std::mem::take(&mut e.help_text);
            }
        }
        if let Some(t) = twin.filter(|t| t.control_type == control::COMBO_BOX) {
            each(t, &mut |o| {
                if o.control_type == control::LIST_ITEM && o.rect[2] > 0 && o.rect[3] > 0 {
                    e.children.push(UiaElement { children: Vec::new(), ..o.clone() });
                }
            });
        }
        webs.push(Web { tab: page.tab, page: page.page.clone(), id: n.id, twin: twin.map(|t| t.handle) });
        match n.dialog.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => match out.last_mut().filter(|l| l.is_dialog && l.name == d) {
                Some(l) => l.children.push(e),
                None => out.push(UiaElement {
                    handle: usize::MAX,
                    control_type: control::GROUP,
                    name: d.into(),
                    is_dialog: true,
                    is_enabled: true,
                    process_id: doc.process_id,
                    rect: doc.rect,
                    children: vec![e],
                    ..Default::default()
                }),
            },
            None => out.push(e),
        }
    }
    for p in flat.iter().filter(|e| e.is_password && !secure.iter().any(|s| near(*s, e.rect))) {
        out.push(UiaElement { children: Vec::new(), ..(*p).clone() });
    }
    doc.children = out;
    if !page.ready {
        doc.value = Some(LOADING.into()); // the brain waits for the rest of it
    }
    webs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(control_type: i32, handle: usize, name: &str, rect: [i64; 4], children: Vec<UiaElement>) -> UiaElement {
        UiaElement { control_type, handle, name: name.into(), rect, children, is_enabled: true, process_id: 7, ..Default::default() }
    }

    fn window() -> UiaElement {
        let mut secret = el(control::EDIT, 5, "Clave", [100, 300, 80, 20], vec![]);
        secret.is_password = true;
        let options = vec![el(control::LIST_ITEM, 4, "Lima", [100, 170, 80, 20], vec![])];
        el(control::WINDOW, 0, "Viaje - Edge", [0, 0, 1000, 900], vec![
            el(control::BUTTON, 1, "Atrás", [5, 5, 20, 20], vec![]),
            el(control::DOCUMENT, 2, "Viaje", [0, 100, 1000, 800], vec![
                el(control::COMBO_BOX, 3, "Origen", [100, 150, 80, 20], options),
                secret,
                el(control::BUTTON, 6, "Tapado", [400, 400, 80, 20], vec![]),
            ]),
        ])
    }

    fn page(nodes: Vec<Node>) -> Page {
        Page { tab: 1, page: "p".into(), width: 500.0, height: 400.0, partial: false, ready: true, nodes }
    }

    fn node(id: u64, role: &str, rect: [f64; 4]) -> Node {
        Node { id, role: role.into(), rect, name: Some("Origen".into()), ..Default::default() }
    }

    #[test]
    fn the_page_takes_the_documents_place_and_keeps_the_rest_of_the_window() {
        let mut w = window();
        let list = Node { options: Some(vec!["Bogotá".into(), "Lima".into()]), value: Some("Bogotá".into()), ..node(9, "combobox", [50.0, 25.0, 40.0, 10.0]) };
        let webs = lay_over(&mut w, &page(vec![list]), FIRST, [1000, 900]);
        assert_eq!(webs, [Web { tab: 1, page: "p".into(), id: 9, twin: Some(3) }]);
        assert_eq!(w.children[0].name, "Atrás", "the browser's own buttons stay");
        let doc = document(&w).unwrap();
        let combo = &doc.children[0];
        assert_eq!((combo.rect, combo.handle), ([100, 150, 80, 20], FIRST), "twice the page's pixels");
        assert_eq!(combo.help_text, "options: Bogotá | Lima");
        assert_eq!(combo.children[0].name, "Lima", "its open list");
        assert!(doc.children.iter().any(|e| e.is_password), "a password field is never lost");
        assert!(!doc.children.iter().any(|e| e.name == "Tapado"), "what the page says is not visible");
    }

    #[test]
    fn a_password_has_no_name_or_value() {
        let mut w = window();
        let secret = Node { value: Some("1234".into()), ..node(2, "password", [50.0, 100.0, 40.0, 10.0]) };
        lay_over(&mut w, &page(vec![secret]), FIRST, [1000, 900]);
        let all: Vec<_> = document(&w).unwrap().children.iter().filter(|e| e.is_password).collect();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].name.as_str(), all[0].value.as_deref()), ("", None));
    }

    #[test]
    fn another_shape_or_a_page_seen_in_part_is_left_to_windows() {
        let w = window();
        let doc = document(&w).unwrap();
        assert!(fits(doc, &page(vec![])));
        assert!(!fits(doc, &Page { width: 300.0, ..page(vec![]) }));
        assert!(!fits(doc, &Page { partial: true, ..page(vec![]) }));
    }

    #[test]
    fn what_is_in_a_dialog_is_told_with_it() {
        let mut w = window();
        let ok = Node { dialog: Some("¿Borrar todo?".into()), ..node(3, "button", [10.0, 10.0, 40.0, 10.0]) };
        lay_over(&mut w, &page(vec![ok]), FIRST, [1000, 900]);
        let d = &document(&w).unwrap().children[0];
        assert!(d.is_dialog && d.name == "¿Borrar todo?" && d.children.len() == 1);
    }

    #[test]
    fn what_is_out_of_view_or_out_of_the_screen_is_told_apart() {
        let mut w = window();
        let far = Node { off: true, ..node(8, "button", [50.0, 700.0, 40.0, 10.0]) };
        lay_over(&mut w, &page(vec![node(7, "button", [50.0, 50.0, 40.0, 10.0]), node(9, "button", [50.0, 300.0, 40.0, 10.0]), far]), FIRST, [1000, 600]);
        let off: Vec<bool> = document(&w).unwrap().children.iter().filter(|e| !e.is_password).map(|e| e.off).collect();
        assert_eq!(off, [false, true, true]);
    }
}
