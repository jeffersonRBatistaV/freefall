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
    /// The chat it was asked in ("" before chats existed).
    #[serde(default)]
    pub chat: String,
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
pub fn remember(entries: &mut Vec<Entry>, chat: &str, request: &str, outcome: &str, at: u64) {
    let request = clip(request, 200);
    if request.is_empty() {
        return;
    }
    entries.push(Entry {
        at,
        request,
        outcome: clip(outcome, 240),
        chat: chat.to_string(),
    });
    let extra = entries.len().saturating_sub(KEPT);
    entries.drain(..extra);
    save(entries);
}

/// A deleted chat: its requests go too.
pub fn forget_chat(entries: &mut Vec<Entry>, chat: &str) {
    entries.retain(|e| e.chat != chat);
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
/// when the memory is empty). This chat's requests come first and take most
/// of the room; the other chats' newest follow, for "lo de ayer" across
/// chats. Newest requests win when it is too long.
pub fn compose(entries: &[Entry], chat: &str, language: &str, now: u64) -> String {
    let lang = match language {
        "es" => "Spanish",
        "en" => "English",
        _ => "",
    };
    let mut head = String::from(
        "Freefall for Windows. The user's own earlier requests and how each ended, oldest first. \
         Use this chat's requests to resolve follow-ups (\"close it\", \"again\", \"the same as before\", \"that file\"); \
         use the other chats' only when the user refers to them.",
    );
    if !lang.is_empty() {
        head.push_str(&format!(" The user writes in {lang}; reply in {lang}."));
    }
    let line = |e: &Entry| format!("- {}: \"{}\" -> {}", age(now.saturating_sub(e.at)), e.request, e.outcome);
    let mut used = head.len() + 40;
    let pick = |filter: &dyn Fn(&Entry) -> bool, room: usize, used: &mut usize| {
        let mut out = Vec::new();
        for e in entries.iter().rev().filter(|e| filter(e)) {
            let l = line(e);
            if *used + l.len() + 1 > room {
                break;
            }
            *used += l.len() + 1;
            out.push(l);
        }
        out.reverse();
        out
    };
    let here = pick(&|e: &Entry| e.chat == chat, CAP * 3 / 4, &mut used);
    let other = pick(&|e: &Entry| e.chat != chat, CAP, &mut used);
    let mut text = head;
    text.push_str("\nThis chat:\n");
    text.push_str(&if here.is_empty() { "(no earlier requests yet)".to_string() } else { here.join("\n") });
    if !other.is_empty() {
        text.push_str("\nOther chats:\n");
        text.push_str(&other.join("\n"));
    }
    text
}

/// The request running now and what was learned about it so far.
#[derive(Default)]
pub struct Current {
    /// The brain said the task started: what comes next steers it.
    pub running: bool,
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
                chat: "a".into(),
            });
        }
        let m = compose(&v, "a", "es", 2000);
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
        assert!(!compose(&[], "", "", 0).trim().is_empty());
    }

    #[test]
    fn this_chat_first_then_the_others() {
        let e = |chat: &str, request: &str| Entry {
            at: 10,
            request: request.into(),
            outcome: "done".into(),
            chat: chat.into(),
        };
        let v = vec![e("a", "abre notepad"), e("b", "abre calc"), e("a", "escribe hola")];
        let m = compose(&v, "a", "es", 20);
        let (here, other) = m.split_once("Other chats:").unwrap();
        assert!(here.contains("abre notepad") && here.contains("escribe hola") && !here.contains("abre calc"));
        assert!(other.contains("abre calc"));
        assert!(!compose(&v, "c", "es", 20).split_once("Other chats:").unwrap().0.contains("abre"));
    }

    #[test]
    fn outcome_names_the_error_unless_done() {
        let c = Current {
            running: false,
            request: "abre notepad".into(),
            said: "Listo".into(),
            error: "interrupted".into(),
        };
        assert_eq!(c.outcome("done"), "done; Freefall said: Listo");
        assert!(c.outcome("stopped").contains("last error: interrupted"));
    }
}
