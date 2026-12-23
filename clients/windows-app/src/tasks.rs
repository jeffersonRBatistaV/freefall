//! How each request went, in `%APPDATA%\\Freefall\\tasks.json`: how it ended,
//! how long it took and what it used. Nothing of what was asked. This is how
//! the user sees what their model really gets done, at no extra cost.

use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::usage::Used;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub day: String,
    pub model: String,
    pub mode: String,
    /// "done" (the model says so), "stopped" (by the user) or "failed".
    pub end: String,
    pub seconds: u64,
    pub calls: u64,
    pub tokens: u64,
    /// The user said it was not right, whatever the model claimed.
    pub wrong: bool,
}
const KEPT: usize = 2000;

/// The request under way.
pub struct Running {
    since: Instant,
    pub used: Used,
    /// The user took the mouse or keyboard: not the model's failure.
    pub taken_over: bool,
}

impl Running {
    pub fn new() -> Self {
        Self { since: Instant::now(), used: Used::default(), taken_over: false }
    }

    pub fn add(&mut self, u: &Used) {
        self.used.calls += u.calls;
        self.used.input += u.input;
        self.used.output += u.output;
    }

    pub fn ended(&self, end: &str, day: String, model: String, mode: String) -> Task {
        Task {
            day,
            model,
            mode,
            end: if end == "failed" && self.taken_over { "stopped" } else { end }.into(),
            seconds: self.since.elapsed().as_secs(),
            calls: self.used.calls,
            tokens: self.used.input + self.used.output,
            wrong: false,
        }
    }
}

pub fn load(path: &Path) -> Vec<Task> {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(path: &Path, tasks: &[Task]) -> Result<(), String> {
    let text = serde_json::to_string(tasks).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("cannot save {}: {e}", path.display()))
}

pub fn add(path: &Path, task: Task) -> Result<(), String> {
    let mut all = load(path);
    all.push(task);
    let extra = all.len().saturating_sub(KEPT);
    all.drain(..extra);
    save(path, &all)
}

/// The last request was not right after all, or was.
pub fn mark(path: &Path, wrong: bool) -> Result<(), String> {
    let mut all = load(path);
    all.last_mut().ok_or("no task yet")?.wrong = wrong;
    save(path, &all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_kept_with_what_it_took_and_can_be_marked_wrong() {
        let path = std::env::temp_dir().join(format!("freefall-tasks-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut r = Running::new();
        r.add(&Used { calls: 2, input: 900, output: 40, silent: 0 });
        r.add(&Used { calls: 1, input: 500, output: 10, silent: 0 });
        for _ in 0..2 {
            add(&path, r.ended("done", "2026-12-23".into(), "m".into(), "drive".into())).unwrap();
        }
        r.taken_over = true;
        assert_eq!(r.ended("failed", String::new(), String::new(), String::new()).end, "stopped");
        assert_eq!(r.ended("done", String::new(), String::new(), String::new()).end, "done");
        mark(&path, true).unwrap();
        let all = load(&path);
        assert_eq!((all.len(), all[0].wrong, all[1].wrong), (2, false, true));
        assert_eq!((all[1].calls, all[1].tokens), (3, 1450));
        std::fs::remove_file(&path).unwrap();
    }
}
