//! `open "name"` on Windows: an app from the Start menu's list, one of the
//! user's folders, a web page or a mail draft. Nothing is opened by path and
//! no arguments are passed, but for a checked web address to the browser a
//! Private session is bound to.

use freefall_client_core::backend::{Launcher, Opened};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::probe;
use crate::launch_names::{self, App};

pub struct WinLauncher;

fn text(item: &IShellItem, form: SIGDN) -> Option<String> {
    // SAFETY: GetDisplayName returns a string this frees once.
    unsafe {
        let p = item.GetDisplayName(form).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// The Start menu's app list (Store and desktop apps).
pub fn installed() -> Result<Vec<App>, String> {
    let mut out = Vec::new();
    // SAFETY: COM is initialized on this thread (win::init); every interface
    // is released by its wrapper.
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)
            .map_err(|e| format!("open_not_found: the app list could not be read: {e}"))?;
        let items: IEnumShellItems = folder
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(|e| format!("open_not_found: the app list could not be read: {e}"))?;
        loop {
            let mut one = [None];
            if items.Next(&mut one, None).is_err() {
                break;
            }
            let Some(item) = one[0].take() else { break };
            if let (Some(name), Some(id)) = (text(&item, SIGDN_NORMALDISPLAY), text(&item, SIGDN_PARENTRELATIVEPARSING)) {
                out.push(App { name, id });
            }
        }
    }
    Ok(out)
}

/// The installed app one of its names means ("vscode" is VSCodium here).
fn find(name: &str) -> Result<App, String> {
    let apps = installed()?;
    let mut first = None;
    for n in launch_names::names_for(name) {
        match launch_names::pick(&apps, n) {
            Ok(app) => return Ok(app.clone()),
            Err(e) => first = first.or(Some(e)),
        }
    }
    Err(first.unwrap_or_else(|| "open_not_found".into()))
}

fn shell_open(target: &str, forward: bool) -> Result<(), String> {
    // The shell may open it on the desktop in use, never on the unseen one a test runs on.
    #[cfg(debug_assertions)]
    if std::env::var("FREEFALL_TEST_UNSEEN_DESKTOP").as_deref() == Ok("1") {
        return Err("open_not_found: not running in this test".into());
    }
    let target = HSTRING::from(target);
    let show = if forward { SW_SHOWNORMAL } else { SW_SHOWNOACTIVATE };
    // SAFETY: the strings outlive the call; no parameters are passed.
    let r = unsafe { ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), show) };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("open_not_found: Windows could not open it (code {})", r.0 as isize))
    }
}

/// Bring a window of an app that already runs to the front, by executable
/// name or window title.
fn switch_to(name: &str) -> bool {
    let want = name.trim().to_lowercase();
    let want = want.trim_end_matches(".exe");
    let own = std::process::id();
    for w in probe::raw_windows() {
        if !w.visible || w.cloaked || w.tool || w.pid == own {
            continue;
        }
        let title = probe::title(w.hwnd).to_lowercase();
        if title.trim().is_empty() {
            continue;
        }
        let stem = probe::image_path(w.pid)
            .and_then(|p| std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        // "Document - Word": an app's name ends its title.
        if stem != want && title != want && !title.ends_with(&format!("- {want}")) {
            continue;
        }
        let h = probe::hwnd(w.hwnd);
        // SAFETY: a stale handle makes these calls fail, nothing else.
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            if SetForegroundWindow(h).as_bool() && GetForegroundWindow() == h {
                return true;
            }
            // Windows gives the front only to the program that got the last
            // input: a mouse record that moves and presses nothing.
            super::input::touch();
            let _ = SetForegroundWindow(h);
            if GetForegroundWindow() == h {
                return true;
            }
        }
    }
    false
}

/// An app just opened shows a window in front, within a few seconds.
fn came_forward(front: HWND, names: &[&str]) -> bool {
    let before = super::app_windows().len();
    for _ in 0..24 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if names.iter().any(|n| switch_to(n)) {
            return true;
        }
        // One that runs under a name nobody could guess.
        // SAFETY: a plain window query.
        let now = unsafe { GetForegroundWindow() };
        if super::app_windows().len() > before || (!now.is_invalid() && now != front) {
            return true;
        }
    }
    false
}

/// Browsers bring themselves forward for a new tab. Put the user's window back
/// in front, for as long as the browser may still do it.
fn keep_in_front(before: HWND, browser: u32) {
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: plain window queries; a stale handle fails.
        unsafe {
            let now = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(now, Some(&mut pid));
            if now != before && pid == browser {
                let _ = SetForegroundWindow(before);
                return;
            }
        }
    }
}

impl Launcher for WinLauncher {
    fn open_in(
        &mut self,
        browser: freefall_client_core::privacy::TargetBinding,
        url: &str,
        forward: bool,
    ) -> Result<Opened, String> {
        if launch_names::link(url)? != Some("url") {
            return Err("open_invalid_url".into());
        }
        let exe = probe::image_path(browser.pid).ok_or("off_target_app")?;
        // SAFETY: plain window queries.
        let (before, owner) = unsafe {
            let w = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(w, Some(&mut pid));
            (w, pid)
        };
        // `link` let no space, quote or control character through, and it
        // starts with http: the browser cannot read it as a switch.
        // The same profile as the bound window, or the page would open in
        // another one, that this task cannot see.
        let profile = probe::command_line(browser.pid).map(|c| launch_names::profile_switches(&c)).unwrap_or_default();
        std::process::Command::new(exe).args(profile).arg(url).spawn().map_err(|e| format!("open_not_found: {e}"))?;
        if !forward && !before.is_invalid() && owner != browser.pid {
            keep_in_front(before, browser.pid);
        }
        Ok(Opened { kind: "url", app: None })
    }

    fn windows(&mut self) -> Vec<(String, String, freefall_client_core::privacy::TargetBinding)> {
        super::app_windows()
    }

    fn names(&mut self, name: &str) -> Vec<String> {
        let mut names = vec![name.to_string()];
        if let Ok(app) = find(name) {
            names.push(launch_names::program(&app.id));
            names.push(app.name);
        }
        names
    }

    fn front(&mut self) -> isize {
        // SAFETY: a plain window query.
        unsafe { GetForegroundWindow() }.0 as isize
    }

    fn stay_behind(&mut self, front: isize, app: freefall_client_core::privacy::TargetBinding) {
        let before = probe::hwnd(front);
        let mut pid = 0;
        // SAFETY: a plain window query; a stale handle fails.
        unsafe { GetWindowThreadProcessId(before, Some(&mut pid)) };
        if front != 0 && pid != app.pid {
            keep_in_front(before, app.pid);
        }
    }

    fn find(&mut self, name: &str) -> Result<freefall_client_core::privacy::TargetBinding, String> {
        super::find_target(name)
    }

    fn open(&mut self, name: &str, forward: bool) -> Result<Opened, String> {
        if let Some(kind) = launch_names::link(name)? {
            shell_open(name.trim(), forward)?;
            return Ok(Opened { kind, app: None });
        }
        if let Some(folder) = launch_names::folder(name) {
            shell_open(folder, forward)?;
            return Ok(Opened { kind: "folder", app: None });
        }
        if forward && switch_to(name) {
            return Ok(Opened { kind: "app", app: Some(name.trim().into()) });
        }
        let app = find(name)?;
        // An app that runs under its translated name.
        if !(forward && switch_to(&app.name)) {
            // SAFETY: a plain window query.
            let front = unsafe { GetForegroundWindow() };
            shell_open(&format!("shell:AppsFolder\\{}", app.id), forward)?;
            // "Opened" with nothing in front sent a task round and round
            // (live: Stremio, eight times).
            if forward && !came_forward(front, &[name.trim(), &app.name, &launch_names::program(&app.id)]) {
                return Err("open_not_in_front".into());
            }
        }
        Ok(Opened { kind: "app", app: Some(app.name.clone()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the real app list; opens nothing.
    #[test]
    fn the_start_menu_list_can_be_read() {
        crate::win::init().unwrap();
        let apps = installed().unwrap();
        assert!(!apps.is_empty());
        assert!(apps.iter().all(|a| !a.id.is_empty()));
        for n in ["Calculator", "Notepad"] {
            println!("{n}: {:?}", launch_names::pick(&apps, n));
        }
    }

    /// Opens Calculator for real, behind the window in use. Run by hand.
    #[test]
    #[ignore = "opens an app"]
    fn it_opens_an_app() {
        crate::win::init().unwrap();
        let opened = WinLauncher.open("Calculator", false).unwrap();
        assert_eq!((opened.kind, opened.app.as_deref()), ("app", Some("Calculator")));
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(crate::win::find_target("CalculatorApp.exe").is_ok());
    }
}
