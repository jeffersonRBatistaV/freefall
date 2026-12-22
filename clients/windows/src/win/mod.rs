//! The real Windows backends. Compiled on Windows only; every decision they
//! make lives in the OS-neutral modules next to this one, tested on any OS.

pub mod ax;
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
    let own = std::process::id();
    let mut apps: Vec<(String, String)> = Vec::new();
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
        if !apps.iter().any(|(n, _)| n.eq_ignore_ascii_case(&stem)) {
            apps.push((stem, title));
        }
    }
    apps
}
