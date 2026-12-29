//! The real Windows backends. Compiled on Windows only; every decision they
//! make lives in the OS-neutral modules next to this one, tested on any OS.

pub mod ax;
pub mod browser;
pub mod capture;
pub mod input;
pub mod jpeg;
pub mod launch;
pub mod mic;
pub mod monitor;
pub mod probe;

use freefall_client_core::backend::Backends;
use freefall_client_core::privacy::TargetBinding;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

use crate::winlist;

/// Once per process, on the thread that runs the session: per-monitor DPI
/// awareness (every coordinate is a physical pixel) and a COM apartment.
pub fn init() -> Result<(), String> {
    // SAFETY: process-wide settings, called before any window or COM object.
    unsafe {
        // Fails when already set (by a manifest): fine either way.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            return Err(format!("COM: {}", windows::core::Error::from(hr)));
        }
    }
    Ok(())
}

/// The app instance for `--private NAME`: the process of the topmost visible
/// window whose executable is NAME.exe (a Store app's through its frame).
/// When none matches, the error lists the windows that were considered.
pub fn find_target(name: &str) -> Result<TargetBinding, String> {
    winlist::find_target_in(
        &probe::raw_windows(),
        name,
        &probe::memo_start_time(),
        &probe::image_path,
        &probe::title,
    )
}

/// Capture, UI Automation, input and the process probe. `target` is the
/// bound instance in Private mode; None for full screen.
pub fn backends(target: Option<TargetBinding>, background: bool) -> Result<Backends, String> {
    Ok(Backends {
        capture: Box::new(capture::WinCapture::new(target)?),
        ax: Box::new(ax::WinAx::new(background)?),
        input: Box::new(input::WinInput::default()),
        probe: Box::new(probe::WinProbe),
        launcher: Some(Box::new(launch::WinLauncher)),
    })
}

/// The apps the window can bind Private and Background mode to: one entry
/// per executable with a visible, titled top-level window on this desktop,
/// as (name for `--private`, a window title). The names `--private` refuses
/// (Windows Terminal, the Store app frame host) are left out.
pub fn visible_apps() -> Vec<(String, String)> {
    app_windows().into_iter().map(|(name, title, _)| (name, title)).collect()
}

/// The app a task starts in when it picks its own: the one the user has in
/// front, else a browser opened behind.
pub fn start_app() -> Result<String, String> {
    use freefall_client_core::backend::Launcher as _;
    if let Some((name, _, _)) = app_windows().into_iter().next() {
        return Ok(name);
    }
    launch::WinLauncher.open("Microsoft Edge", false)?;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Some((name, _, _)) = app_windows().into_iter().next() {
            return Ok(name);
        }
    }
    Err("no app has a window open: open any app first".into())
}

/// [`visible_apps`] with the instance each window belongs to, the front one
/// first.
pub fn app_windows() -> Vec<(String, String, TargetBinding)> {
    let own = std::process::id();
    let mut apps: Vec<(String, String, TargetBinding)> = Vec::new();
    for w in probe::raw_windows() {
        if !w.visible || w.cloaked || w.iconic || w.tool || w.pid == own {
            continue;
        }
        let title = probe::title(w.hwnd);
        if title.trim().is_empty() {
            continue;
        }
        let Some(path) = probe::image_path(w.pid) else { continue };
        // The name `winlist::exe_matches` finds again: only .exe is dropped
        // (LibreOffice runs as soffice.bin).
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        let stem = file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string();
        if ["WindowsTerminal", "ApplicationFrameHost", "explorer", "TextInputHost", "freefall-app"]
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&stem))
        {
            continue;
        }
        if !apps.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(&stem)) {
            // A Store app's window belongs to a frame host: its own process.
            let Ok(binding) = find_target(&stem) else { continue };
            apps.push((stem, title, binding));
        }
    }
    apps
}
