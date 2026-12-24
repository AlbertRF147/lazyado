//! Local code navigation. The public signatures are a fixed contract; fill in the bodies.
//! Nothing here may switch branches or modify the user's working tree.

#[derive(Debug, thiserror::Error)]
pub enum NavError {
    #[error("No local checkout of {0} found. Run from inside a clone or pass --repo-path.")]
    NoCheckout(String),
    #[error("{0}")]
    Other(String),
}

/// A match of a repository-wide text search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Relative to the searched root, with `/` separators.
    pub path: String,
    /// 1-based.
    pub line: u32,
    pub text: String,
}

mod editor;
mod index;
mod pane;
mod repo;

pub use editor::open_in_editor;
pub use index::{Definition, Index, Usage, for_commit, related_files, word_at};
pub use pane::{Mux, multiplexer, open_in_pane};
pub use repo::{find_checkout, identifiers, read_file, search, worktree_at};
