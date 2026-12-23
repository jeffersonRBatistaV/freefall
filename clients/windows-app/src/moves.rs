//! Undo for the files a task moved or renamed. The brain
//! (`src/freefall/folders.py`) writes each task's moves to
//! `%USERPROFILE%\Freefall\.moves\<id>.json`, oldest first.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Clone)]
struct Move {
    from: PathBuf,
    to: PathBuf,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Undone {
    back: usize,
    /// Moved again since, open in an app, or their old name is taken.
    left: usize,
}

pub fn folder() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let files = set("FREEFALL_FILES_DIR").or_else(|| Some(set("USERPROFILE")?.join("Freefall")))?;
    Some(files.join(".moves"))
}

pub fn undo(dir: &Path, id: &str) -> Result<Undone, String> {
    if id.is_empty() || id.len() > 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("not a list of moves".into());
    }
    let log = dir.join(format!("{id}.json"));
    let text = std::fs::read_to_string(&log).map_err(|e| format!("cannot read the moves: {e}"))?;
    let moves: Vec<Move> = serde_json::from_str(&text).map_err(|e| format!("cannot read the moves: {e}"))?;
    let mut left = Vec::new();
    for m in moves.iter().rev() {
        // A rename replaces what is there: only onto a free name, or the
        // same file when only its capitals changed.
        let same = m.from.to_string_lossy().to_lowercase() == m.to.to_string_lossy().to_lowercase();
        let ok = m.to.is_file()
            && (same || !m.from.exists())
            && m.from.parent().is_some_and(|p| std::fs::create_dir_all(p).is_ok())
            && std::fs::rename(&m.to, &m.from).is_ok();
        if !ok {
            left.push(m.clone());
        }
    }
    left.reverse();
    let done = Undone { back: moves.len() - left.len(), left: left.len() };
    if left.is_empty() {
        let _ = std::fs::remove_file(&log);
    } else if let Ok(text) = serde_json::to_string_pretty(&left) {
        let _ = std::fs::write(&log, text);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_go_back_and_nothing_is_replaced() {
        let dir = std::env::temp_dir().join(format!("freefall-moves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("PDF")).unwrap();
        let at = |name: &str| dir.join(name);
        // a went to PDF and was then renamed; b's old name is taken again.
        std::fs::write(at("PDF/a2.pdf"), "a").unwrap();
        std::fs::write(at("PDF/b.pdf"), "b").unwrap();
        std::fs::write(at("b.pdf"), "another b").unwrap();
        let list: Vec<_> = [("a.pdf", "PDF/a.pdf"), ("b.pdf", "PDF/b.pdf"), ("PDF/a.pdf", "PDF/a2.pdf")]
            .map(|(f, t)| Move { from: at(f), to: at(t) })
            .into();
        std::fs::write(at("1f.json"), serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(undo(&dir, "1f"), Ok(Undone { back: 2, left: 1 }));
        assert_eq!(std::fs::read_to_string(at("a.pdf")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(at("b.pdf")).unwrap(), "another b");
        std::fs::remove_file(at("b.pdf")).unwrap();
        assert_eq!(undo(&dir, "1f"), Ok(Undone { back: 1, left: 0 }));
        assert!(undo(&dir, "1f").is_err() && undo(&dir, "../1f").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
