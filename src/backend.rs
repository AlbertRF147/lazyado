//! The only way the UI talks to a Git provider. All calls block; the UI runs them on worker threads.

use anyhow::Result;

use crate::model::*;

pub trait Backend: Send + Sync {
    /// Organizations visible to the signed-in user. May fail (PATs scoped to one org);
    /// the UI then asks for the organization name.
    fn list_organizations(&self) -> Result<Vec<String>>;
    fn list_projects(&self, org: &str) -> Result<Vec<String>>;
    fn list_repositories(&self, org: &str, project: &str) -> Result<Vec<String>>;

    /// Filtering by author/reviewer/title is done client-side by the UI.
    fn list_pull_requests(&self, repo: &RepoRef, status: PrStatus) -> Result<Vec<PullRequest>>;
    fn get_pull_request(&self, repo: &RepoRef, pr: u64) -> Result<PullRequest>;

    fn latest_revision(&self, repo: &RepoRef, pr: u64) -> Result<Revision>;
    fn changed_files(&self, repo: &RepoRef, pr: u64, rev: &Revision) -> Result<Vec<ChangedFile>>;
    fn commits(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Commit>>;
    fn commit_changes(&self, repo: &RepoRef, commit: &str) -> Result<CommitChanges>;
    fn file_content(&self, repo: &RepoRef, path: &str, commit: &str) -> Result<Blob>;
    fn threads(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Thread>>;
    fn checks(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Check>>;

    fn reply(&self, repo: &RepoRef, pr: u64, thread: u64, text: &str) -> Result<()>;
    /// `anchor == None` creates a PR-level comment. `file` is the changed file the anchor is on.
    fn create_thread(
        &self,
        repo: &RepoRef,
        pr: u64,
        text: &str,
        anchor: Option<(&Anchor, &ChangedFile)>,
        rev: &Revision,
    ) -> Result<()>;
    fn set_thread_status(
        &self,
        repo: &RepoRef,
        pr: u64,
        thread: u64,
        status: ThreadStatus,
    ) -> Result<()>;
    /// Votes as the signed-in user.
    fn vote(&self, repo: &RepoRef, pr: u64, vote: Vote) -> Result<()>;
}
