//! The copies an earlier version made in `%APPDATA%\Freefall\clones\<id>\`:
//! chats kept from then still open them. A copy is now a task like any other
//! ("clone the calculator"), written with the `file` line.

use std::path::PathBuf;
use std::process::Command;

use crate::settings;

fn folder(id: &str) -> Result<PathBuf, String> {
    let ok = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !ok {
        return Err("unknown clone".into());
    }
    Ok(settings::dir().ok_or("no APPDATA folder")?.join("clones").join(id))
}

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
