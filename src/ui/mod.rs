//! Terminal UI. Owned by the UI agent.

mod app;
mod code;
mod codekeys;
mod codeview;
mod comments;
mod remote;
mod state;
mod style;
mod text;
mod tree;
mod view;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};

pub use app::{App, Opts};

use crate::backend::Backend;
use crate::nav;

/// Run the TUI until the user quits. The terminal is restored on exit and on panic.
pub fn run(backend: Arc<dyn Backend>, opts: Opts) -> Result<()> {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) { ratatui::restore(); }
    }
    let _restore = Restore;
    let mut terminal = ratatui::try_init()?;
    // Worker panics are reported as messages; only the main thread restores the terminal.
    let prev = std::panic::take_hook();
    let ui_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == ui_thread {
            prev(info);
        }
    }));
    event_loop(&mut terminal, App::new(backend, opts))
}

fn event_loop(terminal: &mut DefaultTerminal, mut app: App) -> Result<()> {
    while !app.quit {
        app.pump();
        app.tick();
        terminal.draw(|f| view::draw(f, &mut app))?;
        if let Some((path, line)) = app.editor.take() {
            suspend_for_editor(terminal, &mut app, &path, line)?;
            continue;
        }
        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(k) => app.on_key(k),
                Event::Resize(..) => terminal.clear()?,
                _ => {}
            }
        }
    }
    Ok(())
}

fn suspend_for_editor(terminal: &mut DefaultTerminal, app: &mut App, path: &std::path::Path, line: u32) -> Result<()> {
    ratatui::restore();
    let res = nav::open_in_editor(path, line);
    enable_raw_mode()?;
    execute!(std::io::stdout(), EnterAlternateScreen)?;
    terminal.clear()?;
    if let Err(e) = res {
        app.show_error(e.to_string());
    }
    Ok(())
}
