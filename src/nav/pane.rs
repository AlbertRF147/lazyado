//! Neovim beside the TUI, in a Herdr or tmux pane. Later requests reuse the same instance.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::NavError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mux {
    Tmux,
    Herdr,
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// The multiplexer the app runs in, when Neovim is installed.
pub fn multiplexer() -> Option<Mux> {
    find_in_path("nvim")?;
    let set = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("TMUX") {
        Some(Mux::Tmux)
    } else if set("HC_TERMINAL_ID") && find_in_path("herdr-app").is_some() {
        Some(Mux::Herdr)
    } else {
        None
    }
}

fn quiet(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// A Vimscript single-quoted string.
fn vim_string(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub fn open_in_pane(mux: Mux, root: &Path, path: &Path, line: u32) -> Result<(), NavError> {
    let nvim = find_in_path("nvim").ok_or_else(|| NavError::Other("nvim is not installed".into()))?;
    let socket = std::env::temp_dir().join(format!("lazyado-{}.sock", std::process::id()));
    let file = path.to_string_lossy();
    let jump = format!(
        "execute('tcd ' . fnameescape({})) . execute('edit +{line} ' . fnameescape({}))",
        vim_string(&root.to_string_lossy()),
        vim_string(&file),
    );
    if socket.exists() && quiet(Command::new(&nvim).arg("--server").arg(&socket).args(["--remote-expr", &jump])) {
        return Ok(());
    }
    let _ = std::fs::remove_file(&socket);

    // The pane does not inherit our environment: pass PATH so language servers are found,
    // and keep the Azure tokens out.
    let argv: Vec<String> = vec![
        "/usr/bin/env".into(),
        "-u".into(),
        "AZURE_DEVOPS_PAT".into(),
        "-u".into(),
        "AZURE_DEVOPS_EXT_PAT".into(),
        format!("PATH={}", std::env::var("PATH").unwrap_or_default()),
        nvim.to_string_lossy().into_owned(),
        "--listen".into(),
        socket.to_string_lossy().into_owned(),
        format!("+{line}"),
        file.into_owned(),
    ];
    let opened = match mux {
        Mux::Tmux => quiet(Command::new("tmux").args(["split-window", "-h", "-c"]).arg(root).arg("--").args(&argv)),
        Mux::Herdr => {
            let request = serde_json::json!({
                "argv": argv,
                "folder": root.to_string_lossy(),
                "place": "right",
                "name": "nvim-review",
            });
            quiet(Command::new("herdr-app").args(["do", "terminal.open"]).arg(request.to_string()))
        }
    };
    if opened { Ok(()) } else { Err(NavError::Other("Could not open a pane for Neovim.".into())) }
}
