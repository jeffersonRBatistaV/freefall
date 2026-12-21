//! What Freefall remembers between requests and between runs of the app:
//! the user's own earlier requests in this window and how each ended, in
//! `%APPDATA%\Freefall\memory.json`. Sent to the brain as `memory.set`, so
//! "ciérralo", "otra vez" or "lo de ayer" mean something. Never leaves this
//! machine except in that message to the user's own brain.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Requests kept on disk.
const KEPT: usize = 30;
/// The brain refuses a longer memory (MAX_MEMORY_CHARS); keep a margin.
const CAP: usize = 1900;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// Unix seconds when the request ended.
    pub at: u64,
    pub request: String,
    /// How it ended: done, stopped, failed, plus what Freefall last said or
    /// the error that stopped it.
    pub outcome: String,
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Freefall").join("memory.json"))
}

pub fn load() -> Vec<Entry> {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(entries: &[Entry]) {
    if let Some(p) = path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(entries) {
            let _ = std::fs::write(p, s);
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}

/// Add a finished request and keep the newest [`KEPT`].
pub fn remember(entries: &mut Vec<Entry>, request: &str, outcome: &str, at: u64) {
    let request = clip(request, 200);
    if request.is_empty() {
        return;
    }
    entries.push(Entry {
        at,
        request,
        outcome: clip(outcome, 240),
    });
    let extra = entries.len().saturating_sub(KEPT);
    entries.drain(..extra);
    save(entries);
}

pub fn forget(entries: &mut Vec<Entry>) {
    entries.clear();
    if let Some(p) = path() {
        let _ = std::fs::remove_file(p);
    }
}

fn age(secs: u64) -> String {
    match secs {
        0..120 => "just now".into(),
        120..7200 => format!("{} min ago", secs / 60),
        7200..172_800 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// The memory text for the brain. Never empty: with memory on, the brain
/// also keeps this session's earlier tasks for follow-ups (it drops them
/// when the memory is empty). Newest requests win when it is too long.
pub fn compose(entries: &[Entry], language: &str, now: u64) -> String {
    let lang = match language {
        "es" => "Spanish",
        "en" => "English",
        _ => "",
    };
    let mut head = String::from(
        "Freefall for Windows. The user's own earlier requests in this app and how each ended, oldest first. \
         Use them to resolve follow-ups (\"close it\", \"again\", \"the same as before\", \"that file\").",
    );
    if !lang.is_empty() {
        head.push_str(&format!(" The user writes in {lang}; reply in {lang}."));
    }
    let mut lines: Vec<String> = Vec::new();
    let mut used = head.len() + 1;
    for e in entries.iter().rev() {
        let line = format!("- {}: \"{}\" -> {}", age(now.saturating_sub(e.at)), e.request, e.outcome);
        if used + line.len() + 1 > CAP {
            break;
        }
        used += line.len() + 1;
        lines.push(line);
    }
    if lines.is_empty() {
        return head + "\n(no earlier requests yet)";
    }
    lines.reverse();
    head + "\n" + &lines.join("\n")
}

/// The request running now and what was learned about it so far.
#[derive(Default)]
pub struct Current {
    pub request: String,
    pub said: String,
    pub error: String,
}

impl Current {
    /// How it ended, in one line.
    pub fn outcome(&self, state: &str) -> String {
        let mut out = state.to_string();
        if !self.said.is_empty() {
            out.push_str(&format!("; Freefall said: {}", self.said));
        }
        if !self.error.is_empty() && state != "done" {
            out.push_str(&format!("; last error: {}", self.error));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_keeps_newest_and_stays_under_the_cap() {
        let mut v = Vec::new();
        for i in 0..30 {
            v.push(Entry {
                at: 1000 + i,
                request: format!("request {i} {}", "x".repeat(150)),
                outcome: "done".into(),
            });
        }
        let m = compose(&v, "es", 2000);
        assert!(m.len() <= CAP, "{}", m.len());
        assert!(m.contains("request 29"));
        assert!(!m.contains("request 0 "));
        assert!(m.contains("Spanish"));
        let i28 = m.find("request 28").unwrap();
        let i29 = m.find("request 29").unwrap();
        assert!(i28 < i29, "oldest first");
    }

    #[test]
    fn empty_memory_still_says_something() {
        assert!(!compose(&[], "", 0).trim().is_empty());
    }

    #[test]
    fn outcome_names_the_error_unless_done() {
        let c = Current {
            request: "abre notepad".into(),
            said: "Listo".into(),
            error: "interrupted".into(),
        };
        assert_eq!(c.outcome("done"), "done; Freefall said: Listo");
        assert!(c.outcome("stopped").contains("last error: interrupted"));
    }
}
