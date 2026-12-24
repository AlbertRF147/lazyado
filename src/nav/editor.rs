use std::path::Path;
use std::process::Command;

use super::NavError;

fn split_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Build (program, args) for opening `path` at `line` with the editor command line `editor`.
fn editor_command(editor: &str, path: &Path, line: u32) -> Option<(String, Vec<String>)> {
    let mut words = split_words(editor);
    if words.is_empty() {
        return None;
    }
    let prog = words.remove(0);
    let mut args = words;
    let p = path.to_string_lossy().into_owned();
    let base = Path::new(&prog)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match base.as_str() {
        "code" | "code-insiders" | "codium" | "cursor" | "windsurf" => {
            if !args.iter().any(|a| a == "--wait" || a == "-w") {
                args.push("--wait".into());
            }
            args.push("-g".into());
            args.push(format!("{p}:{line}"));
        }
        "vim" | "vi" | "nvim" | "view" | "gvim" | "mvim" | "nano" | "pico" | "emacs" | "emacsclient" | "micro"
        | "kak" | "joe" | "ne" => {
            args.push(format!("+{line}"));
            args.push(p);
        }
        "hx" | "helix" | "subl" | "zed" | "mate" | "idea" => {
            args.push(if base == "mate" { format!("--line={line}") } else { format!("{p}:{line}") });
            if base == "mate" {
                args.push(p);
            }
        }
        _ => args.push(p),
    }
    Some((prog, args))
}

/// Run `$VISUAL`/`$EDITOR` (fallback `vi`) on `path` at `line`, inheriting the terminal.
/// The caller suspends the TUI first.
pub fn open_in_editor(path: &Path, line: u32) -> Result<(), NavError> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "vi".into());
    let (prog, args) = editor_command(&editor, path, line.max(1))
        .ok_or_else(|| NavError::Other("Empty editor command.".into()))?;
    let status = Command::new(&prog)
        .args(&args)
        .env_remove("AZURE_DEVOPS_PAT")
        .env_remove("AZURE_DEVOPS_EXT_PAT")
        .status()
        .map_err(|e| NavError::Other(format!("Cannot run editor '{prog}': {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(NavError::Other(format!("Editor '{prog}' exited with {status}.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        let p = Path::new("/a b/f.rs");
        let c = |e| editor_command(e, p, 7).unwrap();
        assert_eq!(c("nvim -u NONE"), ("nvim".into(), vec!["-u".into(), "NONE".into(), "+7".into(), "/a b/f.rs".into()]));
        assert_eq!(c("code"), ("code".into(), vec!["--wait".into(), "-g".into(), "/a b/f.rs:7".into()]));
        assert_eq!(c("/usr/bin/code --wait"), ("/usr/bin/code".into(), vec!["--wait".into(), "-g".into(), "/a b/f.rs:7".into()]));
        assert_eq!(c("hx"), ("hx".into(), vec!["/a b/f.rs:7".into()]));
        assert_eq!(c("\"/My Apps/ed\" -x"), ("/My Apps/ed".into(), vec!["-x".into(), "/a b/f.rs".into()]));
        assert!(editor_command("  ", p, 1).is_none());
    }
}
