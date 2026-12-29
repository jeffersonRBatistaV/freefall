//! The window's settings, in `%APPDATA%\Freefall\settings.json`. No key is
//! ever stored here (Credential Manager holds them, see `creds`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Onboarding finished (model picked, what is sent accepted).
    pub onboarded: bool,
    /// Planner, `vendor:model`.
    pub provider: String,
    /// Decision model; empty: the offline heuristic.
    pub decider: String,
    /// The model that thinks in long tasks; empty: `provider` with more effort.
    pub thinker: String,
    /// Speech-to-text; empty: push to talk is off.
    pub stt: String,
    /// ISO 639-1 code, empty: detect.
    pub stt_language: String,
    /// Show what is heard while the user talks (more audio to a paid service).
    pub live_words: bool,
    /// Live mode's model, `vendor:model`: it hears and watches while Live is on.
    /// Empty: Live is off and nothing of it shows. Not offered yet.
    pub live_provider: String,
    /// The mode a new session starts in: dry-run, background, drive, guide.
    pub mode: String,
    /// The app Private and Background mode bind to (executable name).
    pub private_app: String,
    /// Background: the task picks its app by itself, starting in the one in
    /// front. Off: it stays in `private_app` (and `more_apps`).
    pub any_app: bool,
    /// More apps a Background or Private task may move to.
    pub more_apps: Vec<String>,
    /// Share only `private_app`, in every mode.
    pub private_only: bool,
    /// Drive was allowed by typing "drive" in Settings.
    pub drive_allowed: bool,
    /// Keep sharing the screen between tasks, so Claude Code (freefall mcp)
    /// can look and start tasks.
    pub share_for_tools: bool,
    /// Ask before risky steps (send, delete, pay, credentials). Off: only
    /// before closing apps; the brain's deny rules still hold.
    pub ask_before_risky: bool,
    /// Seconds a send stays in sight, to cancel, before it goes by itself
    /// (with `ask_before_risky` off).
    pub send_wait: u32,
    /// Remember earlier requests (memory.json) and send them to the brain.
    pub remember: bool,
    /// Learn from finished tasks and from what the user decides (learned.rs).
    pub learn: bool,
    /// Read replies aloud with a Windows voice.
    pub speak_replies: bool,
    /// The panel answers a paired phone or computer on this network (remote.rs).
    pub remote: bool,
    /// Read and fill in web pages through the browser extension.
    pub browser: bool,
    /// Push-to-talk shortcut, Tauri's accelerator syntax.
    pub shortcut: String,
    /// Show the companion where the agent is about to act.
    pub companion: bool,
    /// UI language: "auto", "en" or "es".
    pub language: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            onboarded: false,
            provider: "openai:gpt-6-luna".into(),
            decider: "openai:gpt-6-luna".into(),
            thinker: String::new(),
            stt: "openai:gpt-4o-mini-transcribe".into(),
            stt_language: String::new(),
            live_words: true,
            live_provider: String::new(),
            mode: "dry-run".into(),
            private_app: String::new(),
            any_app: true,
            more_apps: Vec::new(),
            private_only: false,
            drive_allowed: false,
            share_for_tools: false,
            ask_before_risky: true,
            send_wait: 3,
            remember: true,
            learn: true,
            speak_replies: false,
            remote: false,
            browser: false,
            shortcut: "Control+Space".into(),
            companion: true,
            language: "auto".into(),
        }
    }
}

pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Freefall"))
}

fn path() -> Option<PathBuf> {
    Some(dir()?.join("settings.json"))
}

pub fn load() -> Settings {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) -> Result<(), String> {
    let p = path().ok_or("no APPDATA folder")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    let text = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(&p, text).map_err(|e| format!("cannot save {}: {e}", p.display()))
}

/// The key variables the chosen services need, without duplicates.
pub fn needed_keys(s: &Settings) -> Vec<&'static str> {
    let mut keys = Vec::new();
    for spec in [&s.provider, &s.decider, &s.thinker, &s.stt, &s.live_provider] {
        let vendor = spec.split(':').next().unwrap_or_default();
        // A local Ollama needs no key (one is optional, for a remote one).
        if vendor == "ollama" {
            continue;
        }
        if let Some(k) = freefall_windows::app::key_env(vendor)
            && !keys.contains(&k)
        {
            keys.push(k);
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_follow_the_vendors_once_each() {
        let s = Settings::default();
        assert_eq!(needed_keys(&s), ["OPENAI_API_KEY"]);
        let s = Settings {
            provider: "anthropic:claude-haiku-5-5".into(),
            decider: String::new(),
            stt: "gemini:gemini-3.1-flash-lite".into(),
            ..Settings::default()
        };
        assert_eq!(needed_keys(&s), ["ANTHROPIC_API_KEY", "GEMINI_API_KEY"]);
        let local = Settings {
            provider: "ollama:qwen3-vl".into(),
            decider: "local".into(),
            stt: "whisper-local".into(),
            live_provider: String::new(),
            ..Settings::default()
        };
        assert!(needed_keys(&local).is_empty());
    }

    #[test]
    fn old_files_keep_defaults_for_new_fields() {
        let s: Settings = serde_json::from_str(r#"{"onboarded": true, "provider": "x:y"}"#).unwrap();
        assert!(s.onboarded);
        assert_eq!(s.provider, "x:y");
        assert_eq!(s.shortcut, "Control+Space");
        assert!(!s.drive_allowed, "Drive stays off unless allowed");
    }
}
