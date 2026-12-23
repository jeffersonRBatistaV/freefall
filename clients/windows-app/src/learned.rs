//! What the brain has learned (`src/freefall/learned.py` writes it), for the
//! Memory page of Settings: `%APPDATA%\Freefall\learned`, with one
//! `skills\<slug>\SKILL.md` per skill, and `learned.json`. This side lists,
//! edits, undoes and deletes; it never sends any of it anywhere.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

pub fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Freefall").join("learned"))
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Skill {
    id: String,
    name: String,
    when: String,
    app: String,
    body: String,
    uses: u64,
    /// Failed twice in a row: kept, no longer offered to the model.
    resting: bool,
}

#[derive(Serialize)]
pub struct Learned {
    skills: Vec<Skill>,
    preferences: Value,
    allow: Value,
}

/// A name the brain gave: never a path out of the folder.
fn safe(id: &str) -> Result<&str, String> {
    let ok = !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok { Ok(id) } else { Err("not a learned item".into()) }
}

fn state(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("learned.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// Whole or not at all: the brain may be reading it.
fn write(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let dir = path.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&tmp, text))
        .and_then(|_| std::fs::rename(&tmp, path))
        .map_err(|e| format!("cannot save it: {e}"))
}

fn split(text: &str) -> Option<(String, String)> {
    let text = text.replace("\r\n", "\n");
    let (head, body) = text.strip_prefix("---\n")?.split_once("\n---\n")?;
    Some((head.to_string(), body.trim().to_string()))
}

pub fn list(dir: &Path) -> Learned {
    let state = state(dir);
    let mut skills = Vec::new();
    for e in std::fs::read_dir(dir.join("skills")).into_iter().flatten().flatten() {
        let id = e.file_name().to_string_lossy().to_string();
        let Some((head, body)) = std::fs::read_to_string(e.path().join("SKILL.md")).ok().and_then(|t| split(&t)) else {
            continue;
        };
        let get = |key: &str| {
            head.lines()
                .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':').map(|v| v.trim().to_string()))
                .unwrap_or_default()
        };
        let stat = |key: &str| state["skills"][&id][key].as_u64().unwrap_or(0);
        skills.push(Skill {
            name: Some(get("title")).filter(|t| !t.is_empty()).unwrap_or_else(|| id.clone()),
            when: get("description"),
            app: get("app"),
            body,
            uses: stat("uses"),
            resting: stat("fails") >= 2,
            id,
        });
    }
    skills.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let part = |key: &str| Some(state[key].clone()).filter(Value::is_array).unwrap_or_else(|| json!([]));
    Learned { skills, preferences: part("preferences"), allow: part("allow") }
}

fn list_of(kind: &str) -> Result<&'static str, String> {
    match kind {
        "preference" => Ok("preferences"),
        "allow" => Ok("allow"),
        _ => Err("not a learned item".into()),
    }
}

/// Delete one item for good.
pub fn forget(dir: &Path, kind: &str, id: &str) -> Result<(), String> {
    let id = safe(id)?;
    if kind == "skill" {
        let folder = dir.join("skills").join(id);
        return match std::fs::remove_dir_all(&folder) {
            Err(e) if folder.exists() => Err(format!("cannot delete it: {e}")),
            _ => Ok(()),
        };
    }
    let mut s = state(dir);
    if let Some(items) = s[list_of(kind)?].as_array_mut() {
        items.retain(|i| i["id"] != id);
    }
    write(&dir.join("learned.json"), &format!("{s:#}"))
}

/// Take back what was just learned: a corrected skill returns to how it was.
pub fn undo(dir: &Path, kind: &str, id: &str) -> Result<(), String> {
    if kind != "better" {
        return forget(dir, kind, id);
    }
    let folder = dir.join("skills").join(safe(id)?);
    std::fs::rename(folder.join("SKILL.prev.md"), folder.join("SKILL.md")).map_err(|e| format!("cannot undo it: {e}"))
}

/// The user's own version of a skill's steps or of a preference.
pub fn edit(dir: &Path, kind: &str, id: &str, text: &str) -> Result<(), String> {
    let (id, text) = (safe(id)?, text.trim());
    if text.is_empty() {
        return forget(dir, kind, id);
    }
    let text: String = text.replace("<<<", "").replace(">>>", "").chars().take(1800).collect();
    let mut s = state(dir);
    if kind == "skill" {
        let path = dir.join("skills").join(id).join("SKILL.md");
        let old = std::fs::read_to_string(&path).map_err(|e| format!("cannot read it: {e}"))?;
        let (head, _) = split(&old).ok_or("the skill's file is not readable")?;
        write(&path, &format!("---\n{head}\n---\n{text}\n"))?;
        // The user put it right: it counts again.
        if s["skills"][id].is_object() {
            s["skills"][id]["fails"] = json!(0);
            write(&dir.join("learned.json"), &format!("{s:#}"))?;
        }
        return Ok(());
    }
    for i in s[list_of(kind)?].as_array_mut().into_iter().flatten().filter(|i| i["id"] == id) {
        i["text"] = json!(text.chars().take(200).collect::<String>());
    }
    write(&dir.join("learned.json"), &format!("{s:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-learned-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let skill = dir.join("skills").join("exportar");
        std::fs::create_dir_all(&skill).unwrap();
        // As learned.py writes it.
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: exportar\ntitle: Exportar el informe\ndescription: Exportar a PDF\nmetadata:\n  app: soffice.bin\n---\n1. Abre la hoja.\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("learned.json"),
            r#"{"preferences":[{"id":"p1","text":"Siempre en PDF"}],"allow":[{"id":"a1","key":"k","name":"Enviar","app":"x"}],
               "denied":{"z":1},"skills":{"exportar":{"uses":3,"fails":2}}}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn lists_what_the_brain_wrote() {
        let dir = filled("list");
        let l = list(&dir);
        assert_eq!((l.skills[0].name.as_str(), l.skills[0].app.as_str()), ("Exportar el informe", "soffice.bin"));
        assert_eq!((l.skills[0].uses, l.skills[0].resting), (3, true));
        assert_eq!(l.preferences[0]["text"], "Siempre en PDF");
        assert!(list(&dir.join("nothing here")).skills.is_empty());
    }

    #[test]
    fn edits_and_deletes_leave_the_rest() {
        let dir = filled("edit");
        edit(&dir, "skill", "exportar", "1. Otra cosa.").unwrap();
        let l = list(&dir);
        assert_eq!((l.skills[0].body.as_str(), l.skills[0].resting), ("1. Otra cosa.", false));
        edit(&dir, "preference", "p1", "Siempre en Word").unwrap();
        assert_eq!(list(&dir).preferences[0]["text"], "Siempre en Word");
        forget(&dir, "allow", "a1").unwrap();
        assert_eq!(list(&dir).allow, json!([]));
        assert_eq!(state(&dir)["denied"]["z"], 1);
        forget(&dir, "skill", "exportar").unwrap();
        forget(&dir, "skill", "exportar").unwrap();
        assert!(list(&dir).skills.is_empty());
    }

    #[test]
    fn undo_returns_a_corrected_skill_to_how_it_was() {
        let dir = filled("undo");
        std::fs::write(dir.join("skills/exportar/SKILL.prev.md"), "---\nname: exportar\n---\n1. Antes.\n").unwrap();
        undo(&dir, "better", "exportar").unwrap();
        assert_eq!(list(&dir).skills[0].body, "1. Antes.");
    }

    #[test]
    fn an_id_is_never_a_path() {
        let dir = filled("path");
        for id in ["..", "../..", "a/b", "a\\b", "", "C:"] {
            assert!(forget(&dir, "skill", id).is_err() && edit(&dir, "skill", id, "x").is_err(), "{id}");
        }
        assert!(forget(&dir, "nope", "a1").is_err());
        assert_eq!(list(&dir).skills.len(), 1);
    }
}
