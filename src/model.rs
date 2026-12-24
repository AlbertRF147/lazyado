//! Provider-neutral data shared by every module.

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepoRef {
    pub org: String,
    pub project: String,
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrStatus {
    #[default]
    Active,
    Completed,
    Abandoned,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Vote {
    Approved,
    ApprovedWithSuggestions,
    #[default]
    NoVote,
    WaitingForAuthor,
    Rejected,
}

impl Vote {
    pub const ALL: [Vote; 5] = [
        Vote::Approved,
        Vote::ApprovedWithSuggestions,
        Vote::NoVote,
        Vote::WaitingForAuthor,
        Vote::Rejected,
    ];

    pub fn value(self) -> i32 {
        match self {
            Vote::Approved => 10,
            Vote::ApprovedWithSuggestions => 5,
            Vote::NoVote => 0,
            Vote::WaitingForAuthor => -5,
            Vote::Rejected => -10,
        }
    }

    pub fn from_value(v: i32) -> Vote {
        Vote::ALL
            .into_iter()
            .find(|x| x.value() == v)
            .unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Vote::Approved => "Approved",
            Vote::ApprovedWithSuggestions => "Approved with suggestions",
            Vote::NoVote => "No vote",
            Vote::WaitingForAuthor => "Waiting for author",
            Vote::Rejected => "Rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reviewer {
    pub identity: Identity,
    pub vote: Vote,
    pub required: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PullRequest {
    pub id: u64,
    pub title: String,
    pub description: String,
    pub status: PrStatus,
    pub is_draft: bool,
    pub author: Identity,
    /// Short branch names (without `refs/heads/`).
    pub source_branch: String,
    pub target_branch: String,
    pub created: String,
    pub reviewers: Vec<Reviewer>,
    /// Head of the source branch as last reported by the server.
    pub source_commit: String,
    pub target_commit: String,
    pub web_url: String,
}

/// The reviewed snapshot of a PR (an Azure DevOps iteration).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Revision {
    pub iteration: u64,
    pub source_commit: String,
    pub target_commit: String,
    /// Diff base: the merge base of source and target.
    pub base_commit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChangeKind {
    Add,
    #[default]
    Edit,
    Delete,
    Rename,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangedFile {
    /// Repo-relative, no leading slash. For deletes, the deleted path.
    pub path: String,
    /// Set for renames.
    pub old_path: Option<String>,
    pub kind: ChangeKind,
    /// Azure DevOps changeTrackingId, needed to anchor comments to an iteration.
    pub change_tracking_id: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct Commit {
    pub id: String,
    pub message: String,
    pub author: String,
    pub date: String,
}

#[derive(Debug, Clone, Default)]
pub struct CommitChanges {
    /// First parent; `None` for a root commit.
    pub parent: Option<String>,
    pub files: Vec<ChangedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blob {
    Text(String),
    Binary,
    Missing,
}

/// `Left` is the base (old) side, `Right` the changed (new) side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// Repo-relative, no leading slash.
    pub path: String,
    pub side: Side,
    /// 1-based.
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThreadStatus {
    #[default]
    Active,
    Fixed,
    WontFix,
    Closed,
    ByDesign,
    Pending,
    /// General comment threads have no status.
    Unknown,
}

impl ThreadStatus {
    pub fn is_resolved(self) -> bool {
        matches!(
            self,
            ThreadStatus::Fixed
                | ThreadStatus::WontFix
                | ThreadStatus::Closed
                | ThreadStatus::ByDesign
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct Comment {
    pub id: u64,
    pub author: String,
    pub content: String,
    pub date: String,
}

#[derive(Debug, Clone, Default)]
pub struct Thread {
    pub id: u64,
    pub status: ThreadStatus,
    pub comments: Vec<Comment>,
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckState {
    Succeeded,
    Failed,
    #[default]
    Pending,
    NotApplicable,
}

#[derive(Debug, Clone, Default)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub blocking: bool,
}
