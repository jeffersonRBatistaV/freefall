//! Which installed app an `open "name"` line means, and which links may be
//! opened. No OS calls: tested on any OS.

/// One entry of the Start menu's app list.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// The name Windows shows, in the user's language ("Calculadora").
    pub name: String,
    /// Its AppUserModelID or path ("Microsoft.WindowsCalculator_8wek...!App").
    pub id: String,
}

fn plain(s: &str) -> String {
    let s = s.trim().to_lowercase();
    s.strip_suffix(".exe").or_else(|| s.strip_suffix(".lnk")).unwrap_or(&s).to_string()
}

fn letters(s: &str) -> String {
    plain(s).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The part of an id that names the program: a package's own name, or the
/// file name of a path. English even when the display name is translated.
pub fn program(id: &str) -> String {
    let id = id.split('!').next().unwrap_or(id);
    let id = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let id = id.split('_').next().unwrap_or(id);
    let id = plain(id);
    letters(id.rsplit('.').next().unwrap_or(&id))
}

/// Other names of the app a user asks for, in the order to try them. VSCodium
/// is VS Code's own build without Microsoft's name.
pub fn names_for(name: &str) -> Vec<&str> {
    match letters(name).as_str() {
        "vscode" | "code" | "visualstudiocode" => vec![name, "Visual Studio Code", "VSCodium"],
        _ => vec![name],
    }
}

/// The app a name means: its exact display name, then its program name
/// ("Calculator" for "Calculadora"), then the only name that starts with it
/// or holds it as whole words. Several equal candidates open nothing.
pub fn pick<'a>(apps: &'a [App], name: &str) -> Result<&'a App, String> {
    let want = plain(name);
    let bare = letters(name);
    if bare.is_empty() {
        return Err("open_not_found".into());
    }
    let one = |hits: Vec<&'a App>| -> Option<Result<&'a App, String>> {
        let first = *hits.first()?;
        if hits.iter().all(|a| a.name == first.name) {
            return Some(Ok(first));
        }
        let mut names: Vec<&str> = hits.iter().map(|a| a.name.as_str()).collect();
        names.dedup();
        names.truncate(5);
        Some(Err(format!("open_not_found: several apps match: {}", names.join(", "))))
    };
    let tests: [&dyn Fn(&App) -> bool; 5] = [
        &|a| plain(&a.name) == want,
        &|a| letters(&a.name) == bare,
        &|a| {
            let p = program(&a.id);
            p == bare || p.strip_prefix("windows").is_some_and(|p| p == bare)
        },
        &|a| plain(&a.name).starts_with(&format!("{want} ")),
        &|a| format!(" {} ", plain(&a.name)).contains(&format!(" {want} ")),
    ];
    for t in tests {
        if let Some(r) = one(apps.iter().filter(|a| t(a)).collect()) {
            return r;
        }
    }
    Err("open_not_found".into())
}

/// `Some(kind)` for a link this client opens, `None` for a plain name, and an
/// error for any other scheme. The brain checks links too (open_links.py).
pub fn link(name: &str) -> Result<Option<&'static str>, String> {
    let name = name.trim();
    let Some((scheme, rest)) = name.split_once(':') else {
        return Ok(None);
    };
    let is_scheme = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
    if !is_scheme {
        return Ok(None);
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control() || "\\\"<>".contains(c)) {
        return Err("open_invalid_url".into());
    }
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => {
            let host = rest.strip_prefix("//").unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
            if host.is_empty() || host.contains('@') {
                return Err("open_invalid_url".into());
            }
            Ok(Some("url"))
        }
        "mailto" if !rest.starts_with("//") && rest.contains('@') => Ok(Some("draft")),
        "mailto" => Err("open_invalid_url".into()),
        _ => Err("open_scheme_refused".into()),
    }
}

/// The switches that name a browser's profile, out of its command line.
pub fn profile_switches(command_line: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted) = (Vec::new(), String::new(), false);
    for c in command_line.chars().chain([' ']) {
        match c {
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => {
                let word = std::mem::take(&mut word);
                if word.starts_with("--user-data-dir=") || word.starts_with("--profile-directory=") {
                    out.push(word);
                }
            }
            c => word.push(c),
        }
    }
    out
}

/// The user's own folders by name, in English and Spanish.
pub fn folder(name: &str) -> Option<&'static str> {
    Some(match plain(name).as_str() {
        "downloads" | "descargas" => "shell:Downloads",
        "documents" | "documentos" | "my documents" | "mis documentos" => "shell:Personal",
        "desktop" | "escritorio" => "shell:Desktop",
        "pictures" | "imágenes" | "imagenes" => "shell:My Pictures",
        "music" | "música" | "musica" => "shell:My Music",
        "videos" | "vídeos" => "shell:My Video",
        "home" | "user folder" | "carpeta personal" => "shell:Profile",
        "recycle bin" | "papelera" | "papelera de reciclaje" => "shell:RecycleBinFolder",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_opens_in_the_profile_of_the_window_in_use() {
        assert_eq!(
            profile_switches(r#""C:\Program Files\B\b.exe" --flag "--user-data-dir=C:\My Data" --profile-directory="Profile 2" x"#),
            [r"--user-data-dir=C:\My Data", "--profile-directory=Profile 2"]
        );
        assert!(profile_switches(r#""C:\b.exe" --type=renderer"#).is_empty());
    }

    fn apps() -> Vec<App> {
        [
            ("Calculadora", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            ("Bloc de notas", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            ("Google Chrome", "Chrome"),
            ("Visual Studio Code", "Microsoft.VisualStudioCode"),
            ("Word", "Microsoft.Office.WINWORD.EXE.15"),
            ("Paint", "Microsoft.Paint_8wekyb3d8bbwe!App"),
            ("Python 3.12 (64-bit)", "C:\\Py312\\python.exe"),
            ("Python 3.13 (64-bit)", "C:\\Py313\\python.exe"),
        ]
        .map(|(n, i)| App { name: n.into(), id: i.into() })
        .to_vec()
    }

    #[test]
    fn names_match_in_either_language() {
        let a = apps();
        let got = |n: &str| pick(&a, n).map(|x| x.name.clone());
        assert_eq!(got("calculadora").unwrap(), "Calculadora");
        assert_eq!(got("Calculator").unwrap(), "Calculadora");
        assert_eq!(got("notepad.exe").unwrap(), "Bloc de notas");
        assert_eq!(got("Chrome").unwrap(), "Google Chrome");
        assert_eq!(got("Visual Studio").unwrap(), "Visual Studio Code");
        assert_eq!(got("Paint").unwrap(), "Paint");
    }

    #[test]
    fn vs_code_falls_back_to_vscodium() {
        assert_eq!(names_for("VSCode"), ["VSCode", "Visual Studio Code", "VSCodium"]);
        assert_eq!(names_for("Paint"), ["Paint"]);
    }

    #[test]
    fn unknown_or_ambiguous_names_open_nothing() {
        let a = apps();
        assert_eq!(pick(&a, "Photoshop").unwrap_err(), "open_not_found");
        assert_eq!(pick(&a, "  ").unwrap_err(), "open_not_found");
        assert!(pick(&a, "Python").unwrap_err().contains("several apps match"));
        // A piece of a word is not a match.
        assert_eq!(pick(&a, "Pain").unwrap_err(), "open_not_found");
    }

    #[test]
    fn only_web_links_and_mail_drafts_open() {
        assert_eq!(link("https://example.com/a?b=1"), Ok(Some("url")));
        assert_eq!(link("mailto:a@example.com?subject=Hi"), Ok(Some("draft")));
        assert_eq!(link("Calculator"), Ok(None));
        for bad in ["file:///C:/x.exe", "ms-settings:privacy", "javascript:alert(1)", "C:\\Windows\\cmd.exe"] {
            assert!(link(bad).is_err(), "{bad}");
        }
        assert!(link("https://user@evil.com").is_err());
        assert!(link("https://a b.com").is_err());
    }

    #[test]
    fn folders_by_name() {
        assert_eq!(folder("Descargas"), Some("shell:Downloads"));
        assert_eq!(folder("system32"), None);
    }
}
