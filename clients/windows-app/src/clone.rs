//! Clone an app: pictures of a window the user picks (or a public web page),
//! then `freefall clone` in the bundled Python writes a local, offline copy.
//! Everything of one clone is in `%APPDATA%\Freefall\clones\<id>\`.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::{Shared, creds, python, settings};

/// Pictures one clone may use (clone.py MAX_REFERENCES).
const MAX_LOOKS: usize = 6;

/// The clone being built, one at a time.
#[derive(Default)]
pub struct Building(Mutex<Option<(String, Child)>>);

#[derive(Serialize)]
pub struct Looks {
    count: usize,
    /// The new picture, as a data URL: the user sees what will be sent.
    picture: String,
}

fn folder(id: &str) -> Result<PathBuf, String> {
    let ok = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !ok {
        return Err("unknown clone".into());
    }
    Ok(settings::dir().ok_or("no APPDATA folder")?.join("clones").join(id))
}

fn pictures(id: &str) -> Result<usize, String> {
    let dir = folder(id)?.join("reference");
    Ok(std::fs::read_dir(dir)
        .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "jpg")).count())
        .unwrap_or(0))
}

/// Add a picture of the app's window, and the names of its controls.
#[tauri::command]
pub async fn clone_look(id: String, app_name: String) -> Result<Looks, String> {
    let n = pictures(&id)?;
    if n >= MAX_LOOKS {
        return Err(format!("{MAX_LOOKS} pictures at most"));
    }
    let look = tauri::async_runtime::spawn_blocking(move || freefall_windows::app::look(&app_name))
        .await
        .map_err(|e| e.to_string())??;
    let dir = folder(&id)?.join("reference");
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{:02}.jpg", n + 1)), &look.jpeg)?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("controls.txt"))?;
        writeln!(f, "Picture {}:\n{}", n + 1, look.controls.join("\n"))
    };
    write().map_err(|e| format!("cannot save the picture: {e}"))?;
    Ok(Looks { count: n + 1, picture: format!("data:image/jpeg;base64,{}", base64(&look.jpeg)) })
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            let digit = A[(v >> (18 - 6 * i)) as usize & 63] as char;
            out.push(if i <= c.len() { digit } else { '=' });
        }
    }
    out
}

/// Build it. Progress goes to the panel as `clone` events, the last one
/// `done` or `error`.
#[tauri::command]
pub fn clone_start(app: AppHandle, id: String, name: String, url: String, request: String) -> Result<(), String> {
    let dir = folder(&id)?;
    let looks = pictures(&id)?;
    if looks == 0 && url.trim().is_empty() {
        return Err("take a picture of the app first".into());
    }
    let building = app.state::<Building>();
    let mut slot = building.0.lock().unwrap();
    if slot.as_mut().is_some_and(|(_, c)| matches!(c.try_wait(), Ok(None))) {
        return Err("another clone is being built".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let provider = app.state::<Shared>().settings.lock().unwrap().provider.clone();
    let mut cmd = Command::new(python()?);
    cmd.args(["-I", "-B", "-X", "utf8", "-m", "freefall.cli", "clone"]);
    // `--flag=value`: text that starts with a dash stays a value.
    cmd.arg(format!("--provider={provider}"));
    cmd.arg(format!("--name={}", name.trim().chars().take(80).collect::<String>()));
    cmd.arg(format!("--request={}", request.trim().chars().take(2000).collect::<String>()));
    cmd.arg(format!("--out={}", dir.display()));
    if looks > 0 {
        cmd.arg(format!("--reference={}", dir.join("reference").display()));
    }
    if !url.trim().is_empty() {
        cmd.arg(format!("--url={}", url.trim()));
    }
    if let Some(key) = freefall_windows::app::key_env(provider.split(':').next().unwrap_or_default())
        && let Some(v) = creds::load(key)
    {
        cmd.env(key, v);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot run the brain's Python: {e}"))?;
    let out = child.stdout.take().ok_or("no output")?;
    *slot = Some((id.clone(), child));
    drop(slot);
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut ended = false;
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            let step = v["step"].as_str().unwrap_or_default().to_string();
            ended = ended || step == "done" || step == "error";
            v["id"] = id.clone().into();
            report(&handle, &v);
        }
        if !ended {
            report(&handle, &serde_json::json!({ "id": id, "step": "error", "message": "" }));
        }
        let building = handle.state::<Building>();
        if let Some((_, mut child)) = building.0.lock().unwrap().take_if(|(i, _)| *i == id) {
            let _ = child.wait();
        }
    });
    Ok(())
}

fn report(app: &AppHandle, v: &serde_json::Value) {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("FREEFALL_TEST_EVENTS") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", serde_json::json!({ "kind": "clone", "clone": v }));
        }
    }
    let _ = app.emit_to("main", "clone", v);
}

/// Stop the clone being built (also when Freefall quits).
#[tauri::command]
pub fn clone_stop(app: AppHandle) {
    if let Some((_, child)) = app.state::<Building>().0.lock().unwrap().as_mut() {
        let _ = child.kill();
    }
}

/// Open a finished clone in its own window, or its folder.
#[tauri::command]
pub fn clone_open(id: String, in_folder: bool) -> Result<(), String> {
    let dir = folder(&id)?;
    let page = dir.join("index.html");
    if !page.is_file() {
        return Err("that clone is gone".into());
    }
    if in_folder {
        return Command::new("explorer.exe").arg(&dir).spawn().map(drop).map_err(|e| e.to_string());
    }
    let edge = ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|b| PathBuf::from(b).join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|p| p.is_file());
    let url = format!("file:///{}", page.to_string_lossy().replace('\\', "/").replace(' ', "%20").replace('#', "%23"));
    match edge {
        Some(e) => Command::new(e).arg(format!("--app={url}")).spawn(),
        None => Command::new("explorer.exe").arg(&page).spawn(),
    }
    .map(drop)
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_never_leave_the_clones_folder() {
        for bad in ["", "..", "a/b", "a\\b", "C:", "a b"] {
            assert!(folder(bad).is_err(), "{bad}");
        }
        assert!(folder("todo-1a").unwrap().ends_with("clones/todo-1a"));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b""), "");
    }
}
