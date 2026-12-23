//! What the Freefall window needs from this crate: start the bundled brain
//! with the model the user picked, and open a session with the real
//! Windows backends on a thread of its own.
//!
//! The model's key comes from the app (Windows Credential Manager) and is
//! handed only to the brain process, in its environment: never written to a
//! file or a log, as the Mac app does with the Keychain.

use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, Sender};

use freefall_client_core::agent::{Command as AgentCommand, Event};
use freefall_client_core::protocol::Mode;

use crate::brain::{self, StartedBrain};

/// The model setup the brain starts with (`freefall serve` flags).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelSetup {
    /// Planner, `vendor:model`.
    pub provider: String,
    /// Decision model; empty: the offline heuristic (`local`).
    pub decider: String,
    /// The model that thinks in long tasks; empty: the planner's own with more effort.
    pub thinker: String,
    /// Speech-to-text; empty: no push to talk.
    pub stt: String,
    /// ISO 639-1 code for speech-to-text, empty: detect.
    pub stt_language: String,
    /// Show the words while they are said, not only once the request ends.
    pub live_words: bool,
    /// Where the brain keeps what it learns; None: it learns nothing.
    pub learn_dir: Option<std::path::PathBuf>,
    /// Key environment variables for the brain (name, value).
    pub keys: Vec<(String, String)>,
}

impl ModelSetup {
    /// The `freefall serve` arguments after host and port. Hosted services
    /// are named here, so `--only-named-hosted` lets them run.
    pub fn args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if !self.provider.trim().is_empty() {
            a.extend(["--provider".into(), self.provider.trim().into()]);
        }
        let decider = if self.decider.trim().is_empty() {
            "local"
        } else {
            self.decider.trim()
        };
        a.extend(["--decider".into(), decider.into()]);
        if !self.stt.trim().is_empty() {
            a.extend(["--stt".into(), self.stt.trim().into()]);
        }
        if !self.stt_language.trim().is_empty() {
            a.extend(["--stt-language".into(), self.stt_language.trim().into()]);
        }
        a
    }
}

/// The key variable each vendor's adapter reads.
pub fn key_env(vendor: &str) -> Option<&'static str> {
    Some(match vendor {
        // The brain's vendor names and aliases (freefall.providers.VENDORS).
        "openai" | "openai-responses" | "openai-realtime" | "realtime" => "OPENAI_API_KEY",
        "anthropic" | "claude" => "ANTHROPIC_API_KEY",
        "gemini" | "google" | "gemini-live" | "gemini-computer-use" => "GEMINI_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "deepseek" => "DEEPSEEK_API_KEY",
        "vercel" => "AI_GATEWAY_API_KEY",
        "openai-compatible" => "OPENAI_COMPATIBLE_API_KEY",
        // Optional: stock local Ollama needs none.
        "ollama" => "OLLAMA_API_KEY",
        "groq" => "GROQ_API_KEY",
        "deepgram" => "DEEPGRAM_API_KEY",
        // lmstudio, vllm (local, no key), chatgpt/codex (Codex sign-in), fake.
        _ => return None,
    })
}

/// The brain command for the window: the bundled brain's usual command plus
/// the model setup and its keys, with no console window.
pub fn brain_command(python: &Path, addr: SocketAddr, token: &str, setup: &ModelSetup) -> Command {
    let mut cmd = brain::command(python, addr, token);
    cmd.args(setup.args());
    for (name, value) in &setup.keys {
        cmd.env(name, value);
    }
    // The window is for whole tasks: more turns and time than the brain's
    // defaults, unless the user set their own.
    for (name, value) in [("FREEFALL_ACTING_TURNS", "120"), ("FREEFALL_MAX_SECONDS", "3600")] {
        if std::env::var_os(name).is_none() {
            cmd.env(name, value);
        }
    }
    if std::env::var_os("FREEFALL_STT_LIVE").is_none() {
        cmd.env("FREEFALL_STT_LIVE", if setup.live_words { "on" } else { "final" });
    }
    let thinker = setup.thinker.trim();
    cmd.env("FREEFALL_THINKER", if thinker.is_empty() { "auto" } else { thinker });
    match &setup.learn_dir {
        Some(dir) => cmd.env("FREEFALL_LEARN_DIR", dir),
        None => cmd.env_remove("FREEFALL_LEARN_DIR"),
    };
    // Files the user asks for: the brain runs on this computer.
    if std::env::var_os("FREEFALL_FILES_DIR").is_none()
        && let Some(home) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty())
    {
        cmd.env("FREEFALL_FILES_DIR", Path::new(&home).join("Freefall"));
    }
    if std::env::var_os("FREEFALL_FOLDERS_HOME").is_none() {
        cmd.env("FREEFALL_FOLDERS_HOME", "auto");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Start the brain for the window on `addr` and wait until it listens.
pub fn start_brain(
    python: &Path,
    addr: SocketAddr,
    token: &str,
    setup: &ModelSetup,
    log: Option<&Path>,
) -> Result<StartedBrain, String> {
    StartedBrain::start_logged(brain_command(python, addr, token, setup), addr, brain::START_WAIT, log)
}

/// One picture of an app's own windows and the names of its controls.
pub struct Look {
    pub jpeg: Vec<u8>,
    /// `role "name" x y w h`, in pixels of the picture. No password fields,
    /// and no field values.
    pub controls: Vec<String>,
}

/// Look at an app once, as Private mode does: only its windows, everything
/// else masked. Nothing is sent or posted.
#[cfg(windows)]
pub fn look(name: &str) -> Result<Look, String> {
    use freefall_client_core::privacy::{self, CaptureScope};

    use crate::win;

    let name = name.to_string();
    // Its own thread: COM and the capture live there.
    std::thread::spawn(move || {
        win::init()?;
        let binding = win::find_target(&name)?;
        let mut b = win::backends(Some(binding), true)?;
        let windows = b.capture.windows();
        let display = privacy::private_display(binding, &b.capture.displays(), &windows)
            .ok_or_else(|| format!("no visible window of {name}"))?;
        let bounds = b.capture.display_bounds(display).ok_or("unknown display")?;
        let scope = CaptureScope::Private { display, binding, name: name.clone() };
        let plan = privacy::plan_capture(&scope, bounds, &windows).map_err(|e| format!("{name}: {e:?}"))?;
        let frame = b.capture.grab(display, &plan)?;
        let size = [frame.width, frame.height];
        // Best effort: some apps expose nothing.
        let tree = b.ax.tree(binding, plan.region, size).unwrap_or_default();
        let controls = privacy::element_table(&tree, binding, size)
            .0
            .iter()
            .filter_map(|e| {
                let label = e.title.as_ref().or(e.label.as_ref()).or(e.placeholder.as_ref())?;
                Some(format!("{} {label:?} {} {} {} {}", e.role, e.x, e.y, e.w, e.h))
            })
            .collect();
        Ok(Look { jpeg: frame.jpeg, controls })
    })
    .join()
    .map_err(|_| "looking at the app failed".to_string())?
}

#[cfg(not(windows))]
pub fn look(_: &str) -> Result<Look, String> {
    Err("the Freefall window runs on Windows only".into())
}

/// How a window session is opened.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub brain_url: String,
    pub owner_token: Option<String>,
    pub mode: Mode,
    /// Private mode: the executable name of the one app shared and acted on.
    pub private: Option<String>,
    /// Private mode: more apps the user lets the task move to.
    pub more_apps: Vec<String>,
    /// The user allowed Drive in the window (its own confirmation).
    pub drive_allowed: bool,
    /// Share the screen between tasks, for tools over MCP (agent::Setup).
    pub share_for_tools: bool,
    /// false: the brain asks only before closing apps (ClientConfig).
    pub confirmations: bool,
    /// The user's memory for the planner (agent::Setup).
    pub memory: String,
    /// Start Live mode with this model (agent::Setup).
    pub live: Option<String>,
}

/// Open a session on its own thread (COM, capture and hooks live there) and
/// return where to send commands. Every [`Event`] goes to `emit`; the last
/// is `Ended`, also when the session could not open.
pub fn open_session(spec: SessionSpec, emit: Box<dyn FnMut(Event) + Send>) -> Sender<AgentCommand> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || session_thread(spec, rx, emit));
    tx
}

#[cfg(windows)]
fn session_thread(spec: SessionSpec, rx: mpsc::Receiver<AgentCommand>, mut emit: Box<dyn FnMut(Event) + Send>) {
    use freefall_client_core::agent::{self, Setup};
    use freefall_client_core::consent;
    use freefall_client_core::privacy::CaptureScope;
    use freefall_client_core::session::{ANY_APP, ClientConfig};

    use crate::win;

    let prepared = (|| -> Result<_, String> {
        if spec.mode == Mode::Background && spec.private.is_none() {
            return Err("Background acts on one app: pick the app first".into());
        }
        if spec.mode == Mode::Drive && !spec.drive_allowed {
            return Err("Drive is off: allow it in Settings first".into());
        }
        win::init()?;
        let mut spec = SessionSpec { ..spec };
        if spec.private.as_deref() == Some(ANY_APP) {
            let start = win::start_app()?;
            spec.more_apps = std::iter::once(ANY_APP.to_string())
                .chain(win::visible_apps().into_iter().map(|(n, _)| n).filter(|n| *n != start).take(5))
                .collect();
            spec.private = Some(start);
        }
        let target = spec.private.as_deref().map(win::find_target).transpose()?;
        let backends = win::backends(target, spec.mode == Mode::Background)?;
        let monitor = win::monitor::Monitor::start()?;
        let mut cfg = ClientConfig::new(crate::CLIENT_NAME);
        cfg.mode = spec.mode;
        cfg.drive_consent = spec.mode == Mode::Drive && spec.drive_allowed;
        cfg.owner_token = spec.owner_token.clone();
        if let (Some(name), Some(binding)) = (&spec.private, target) {
            let display = match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => {
                    freefall_client_core::privacy::private_display(binding, displays, &backends.capture.windows())
                        .ok_or_else(|| format!("no visible window of {name} on any display"))?
                }
            };
            cfg.scope = CaptureScope::Private {
                display,
                binding,
                name: name.clone(),
            };
            if !spec.more_apps.is_empty() {
                cfg.apps = std::iter::once(name).chain(&spec.more_apps).cloned().collect();
            }
        }
        cfg.confirmations = spec.confirmations;
        // Full screen: the frontmost app's elements go with each frame.
        cfg.front_elements = true;
        cfg.draw = true;
        let setup = Setup {
            brain_url: spec.brain_url.clone(),
            cfg,
            consent_path: consent::default_path(),
            share_for_tools: spec.share_for_tools,
            memory: spec.memory.clone(),
            live: spec.live.clone(),
        };
        Ok((setup, backends, monitor))
    })();
    match prepared {
        Ok((setup, backends, monitor)) => {
            agent::run(setup, backends, Box::new(move || monitor.drain()), rx, emit);
        }
        Err(reason) => emit(Event::Ended { reason: Some(reason) }),
    }
}

#[cfg(not(windows))]
fn session_thread(_: SessionSpec, _: mpsc::Receiver<AgentCommand>, mut emit: Box<dyn FnMut(Event) + Send>) {
    emit(Event::Ended {
        reason: Some("the Freefall window runs on Windows only".into()),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_services_are_named_and_the_decider_defaults_to_local() {
        assert_eq!(key_env("claude"), Some("ANTHROPIC_API_KEY"));
        assert_eq!(key_env("vercel"), Some("AI_GATEWAY_API_KEY"));
        assert_eq!(key_env("lmstudio"), None);
        let s = ModelSetup {
            provider: "anthropic:claude-haiku-5-5".into(),
            ..Default::default()
        };
        assert_eq!(
            s.args(),
            ["--provider", "anthropic:claude-haiku-5-5", "--decider", "local"]
        );
        let s = ModelSetup {
            provider: "openai:gpt-6-luna".into(),
            decider: "openai:gpt-6-luna".into(),
            thinker: String::new(),
            stt: "openai:gpt-4o-mini-transcribe".into(),
            stt_language: "es".into(),
            live_words: true,
            learn_dir: Some("learned".into()),
            keys: vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        };
        let args = s.args();
        assert!(args.windows(2).any(|w| w == ["--stt", "openai:gpt-4o-mini-transcribe"]));
        assert!(args.windows(2).any(|w| w == ["--stt-language", "es"]));
        assert!(
            !args.iter().any(|a| a.contains("sk-test")),
            "keys never go on the command line"
        );
    }

    #[test]
    fn keys_go_in_the_brains_environment_only() {
        let s = ModelSetup {
            provider: "openai:gpt-6-luna".into(),
            keys: vec![("OPENAI_API_KEY".into(), "sk-test".into())],
            ..Default::default()
        };
        let cmd = brain_command(Path::new("python.exe"), "127.0.0.1:8765".parse().unwrap(), "t", &s);
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(
            envs.iter()
                .any(|(k, v)| *k == "OPENAI_API_KEY" && v.is_some_and(|v| v == "sk-test"))
        );
        assert!(!cmd.get_args().any(|a| a.to_string_lossy().contains("sk-test")));
        let live = envs.iter().find(|(k, _)| *k == "FREEFALL_STT_LIVE");
        assert!(live.is_some_and(|(_, v)| v.is_some_and(|v| v == "final")), "the request is shown in any case");
        assert_eq!(key_env("openai"), Some("OPENAI_API_KEY"));
        assert_eq!(key_env("nope"), None);
    }
}
