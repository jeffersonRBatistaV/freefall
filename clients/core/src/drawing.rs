//! Drawings the brain asks for (`box`, `circle`, `arrow`, `step`, `label`,
//! `card`, ink, `erase`, `clear`, `answer`; `x-draw` in the protocol): parsed
//! here and handed to the app's overlay in screen pixels. They never post
//! input. The brain has already checked the grammar, sizes and text.

use serde::Serialize;

use crate::plan::Mapping;

/// Capability `draw` in session.create.
pub const DRAW: &str = "draw";

const VERBS: [&str; 16] = [
    "box", "highlight", "circle", "ellipse", "line", "arrow", "stroke", "step", "label", "card", "text", "pen",
    "marker", "erase", "answer", "clear",
];
const MAX_NUMBERS: usize = 130;

/// One drawing for the overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Drawing {
    pub shape: String,
    /// Points in global screen pixels. box, highlight, ellipse and erase: two
    /// opposite corners; circle: its centre and a point on its right edge.
    pub points: Vec<[f64; 2]>,
    /// The label, tag, card or answer text.
    pub text: String,
    /// The number of a `step` badge.
    pub n: Option<u32>,
    pub id: Option<String>,
    pub color: Option<String>,
    pub width: Option<f64>,
    pub keep: bool,
    pub straight: bool,
}

/// A parsed line, still in frame pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Sketch {
    d: Drawing,
    nums: Vec<f64>,
    /// `#N`: an element of the line's table instead of a place.
    pub element: Option<u32>,
}

fn verb_of(line: &str) -> &str {
    let l = line.trim_start();
    &l[..l.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(l.len())]
}

pub fn is_drawing(line: &str) -> bool {
    VERBS.contains(&verb_of(line))
}

/// Words, with quoted text kept whole (escapes resolved) and marked.
fn words(rest: &str) -> Result<Vec<(String, bool)>, String> {
    let mut out = Vec::new();
    let mut it = rest.chars().peekable();
    while let Some(&c) = it.peek() {
        if c.is_whitespace() || c == ',' {
            it.next();
        } else if c == '"' || c == '\'' {
            it.next();
            let mut s = String::new();
            loop {
                match it.next().ok_or("unterminated string")? {
                    '\\' => match it.next().ok_or("unterminated string")? {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        e if e == '"' || e == '\'' || e == '\\' => s.push(e),
                        e => s.extend(['\\', e]),
                    },
                    e if e == c => break,
                    e => s.push(e),
                }
            }
            out.push((s, true));
        } else {
            let mut s = String::new();
            while let Some(&c) = it.peek() {
                if c.is_whitespace() || c == ',' {
                    break;
                }
                s.push(c);
                it.next();
            }
            out.push((s, false));
        }
    }
    Ok(out)
}

pub fn parse(line: &str) -> Result<Sketch, String> {
    let verb = verb_of(line);
    if !VERBS.contains(&verb) {
        return Err(format!("unknown drawing {verb}"));
    }
    let mut d = Drawing { shape: verb.to_string(), ..Default::default() };
    let (mut nums, mut element) = (Vec::new(), None);
    for (w, quoted) in words(&line.trim_start()[verb.len()..])? {
        if quoted {
            d.text = w;
        } else if let Some(n) = w.strip_prefix('#') {
            element = Some(n.parse().map_err(|_| "bad element id")?);
        } else if let Some(id) = w.strip_prefix('@') {
            d.id = Some(id.to_string());
        } else if let Ok(v) = w.parse::<f64>() {
            if !v.is_finite() || nums.len() >= MAX_NUMBERS {
                return Err("bad drawing numbers".into());
            }
            nums.push(v);
        } else if w == "keep" {
            d.keep = true;
        } else if w == "straight" {
            d.straight = true;
        } else if let Some(c) = w.strip_prefix("color=") {
            let ok = c.strip_prefix('#').map_or(c.chars().all(|c| c.is_ascii_lowercase()), |h| {
                matches!(h.len(), 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit())
            });
            if !ok {
                return Err("bad color".into());
            }
            d.color = Some(c.to_string());
        } else if let Some(v) = w.strip_prefix("width=") {
            d.width = v.parse::<f64>().ok().filter(|v| (1.0..=24.0).contains(v));
        } else if !w.starts_with("icon=") && !w.starts_with("speed=") {
            return Err(format!("unknown drawing option {w}"));
        }
    }
    if verb == "step" {
        if nums.is_empty() {
            return Err("step needs a number".into());
        }
        d.n = Some(nums.remove(0) as u32);
    }
    let need: &[usize] = match verb {
        _ if element.is_some() => &[0],
        "box" | "highlight" | "ellipse" | "line" | "arrow" => &[4],
        "circle" => &[3],
        "step" | "label" | "card" | "text" => &[2],
        "answer" => &[0, 2],
        "erase" => &[0, 4],
        "clear" => &[0],
        _ if nums.len() >= 4 && nums.len() % 2 == 0 => &[],
        _ => return Err(format!("{verb} needs points")),
    };
    if !need.is_empty() && !need.contains(&nums.len()) {
        return Err(format!("{verb} has the wrong numbers"));
    }
    Ok(Sketch { d, nums, element })
}

impl Sketch {
    /// In screen pixels. `at`: the frame rect `[x, y, w, h]` of its element.
    pub fn place(self, map: &Mapping, at: Option<[i64; 4]>) -> Result<Drawing, String> {
        let Sketch { mut d, nums, element } = self;
        let mut n = nums;
        if element.is_some() {
            let [x, y, w, h] = at.ok_or("stale_target")?.map(|v| v as f64);
            n = match d.shape.as_str() {
                "circle" => vec![x + w / 2.0, y + h / 2.0, w.max(h) / 2.0 + 6.0],
                "arrow" => {
                    // From below and beside, or from above near the bottom edge.
                    let down = y + h + 90.0 < map.frame[1] as f64;
                    let tip = if down { y + h + 4.0 } else { y - 4.0 };
                    let tail = if down { tip + 80.0 } else { tip - 80.0 };
                    vec![x + w / 2.0 + 60.0, tail, x + w / 2.0, tip]
                }
                // Its far corner too: a badge alone lies over the control beside it.
                "step" => vec![x - 3.0, y - 3.0, x + w + 3.0, y + h + 3.0],
                "label" | "card" | "text" | "answer" => vec![x, y + h + 6.0],
                _ => vec![x - 3.0, y - 3.0, w + 6.0, h + 6.0],
            };
        }
        let points: Vec<[f64; 2]> = match d.shape.as_str() {
            _ if n.is_empty() => vec![],
            "box" | "highlight" | "ellipse" | "erase" => vec![[n[0], n[1]], [n[0] + n[2], n[1] + n[3]]],
            "circle" => vec![[n[0], n[1]], [n[0] + n[2], n[1]]],
            "pen" | "marker" => {
                let (mut x, mut y) = (0.0, 0.0);
                n.chunks(2)
                    .map(|p| {
                        (x, y) = (x + p[0], y + p[1]);
                        [x, y]
                    })
                    .collect()
            }
            _ => n.chunks(2).map(|p| [p[0], p[1]]).collect(),
        };
        let [fw, fh] = map.frame.map(f64::from);
        let [rx, ry, rw, rh] = map.region;
        d.points = points.into_iter().map(|[x, y]| [rx + x * rw / fw, ry + y * rh / fh]).collect();
        Ok(d)
    }
}

/// Does the drawing cover any of these screen rects (password fields)?
/// `answer`, `erase` and `clear` draw nothing there.
pub fn covers(d: &Drawing, rects: &[[f64; 4]]) -> bool {
    if d.points.is_empty() || matches!(d.shape.as_str(), "erase" | "clear" | "answer") {
        return false;
    }
    let over = |v: usize, f: fn(f64, f64) -> f64, start: f64| d.points.iter().map(|p| p[v]).fold(start, f);
    let (mut x1, mut x2) = (over(0, f64::min, f64::MAX), over(0, f64::max, f64::MIN));
    let (mut y1, mut y2) = (over(1, f64::min, f64::MAX), over(1, f64::max, f64::MIN));
    if d.shape == "circle" {
        let r = x2 - x1;
        (x1, y1, y2) = (x1 - r, y1 - r, y2 + r);
    }
    if !d.text.is_empty() || d.n.is_some() {
        // Room for the text next to it.
        x2 += 320.0;
        y2 += if d.shape == "card" { 160.0 } else { 34.0 };
        y1 -= 34.0;
    }
    rects.iter().any(|[x, y, w, h]| x1 < x + w && x2 > *x && y1 < y + h && y2 > *y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: Mapping = Mapping { region: [100.0, 0.0, 2000.0, 1000.0], frame: [1000, 500] };

    #[test]
    fn shapes_land_in_screen_pixels() {
        let d = parse(r#"box 10 20 30 40 "Save \"it\"" @a color=red keep"#).unwrap().place(&MAP, None).unwrap();
        assert_eq!(d.points, [[120.0, 40.0], [180.0, 120.0]]);
        assert_eq!((d.text.as_str(), d.id.as_deref(), d.keep), ("Save \"it\"", Some("a"), true));
        let d = parse("pen 10 10 5 0 0 5").unwrap().place(&MAP, None).unwrap();
        assert_eq!(d.points, [[120.0, 20.0], [130.0, 20.0], [130.0, 30.0]]);
        let d = parse(r#"step 2 10 10 "here""#).unwrap().place(&MAP, None).unwrap();
        assert_eq!((d.n, d.points.len()), (Some(2), 1));
        assert!(parse("clear").unwrap().place(&MAP, None).unwrap().points.is_empty());
        assert_eq!(parse(r#"answer "a\nb""#).unwrap().place(&MAP, None).unwrap().text, "a\nb");
    }

    #[test]
    fn an_element_gives_the_place() {
        let s = parse(r#"box #3 "This""#).unwrap();
        assert_eq!(s.element, Some(3));
        assert_eq!(s.clone().place(&MAP, None).unwrap_err(), "stale_target");
        assert_eq!(s.place(&MAP, Some([10, 10, 20, 20])).unwrap().points, [[114.0, 14.0], [166.0, 66.0]]);
    }

    #[test]
    fn bad_lines_and_other_commands_are_refused() {
        for bad in ["box 1 2 3", "circle 1 2", "pen 1 2 3", "box 1 2 3 4 color=url(x)", "label 1 2 \"x", "box 1 2 3 4 zap"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(!is_drawing("click 1 2") && is_drawing("clear"));
    }

    #[test]
    fn password_fields_are_never_covered() {
        let field = [[120.0, 40.0, 100.0, 20.0]];
        let at = |l: &str| parse(l).unwrap().place(&MAP, None).unwrap();
        assert!(covers(&at("box 5 15 50 20"), &field));
        assert!(covers(&at("circle 30 25 5"), &field));
        assert!(!covers(&at("box 300 300 10 10"), &field));
        assert!(!covers(&at("clear"), &field));
    }
}
