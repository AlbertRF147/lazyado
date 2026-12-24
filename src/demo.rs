//! In-memory `Backend` with sample data for `--demo` and tests. Owned by the diff agent.

//! In-memory `Backend` with sample data for `--demo` and tests. Owned by the diff agent.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Result, anyhow, bail};

use crate::backend::Backend;
use crate::model::*;

const ORG: &str = "contoso";
const PROJECT: &str = "Platform";
const REPO: &str = "web-app";
/// Merge base shared by every sample PR.
const BASE: &str = "5d1f0a9";
/// Head of the target branch.
const TARGET: &str = "b8e3c21";
const NOW: &str = "2026-12-23T13:00:00Z";
/// `(old, new)` pairs that git would report as renames.
const RENAMES: &[(&str, &str)] = &[("src/util/format.ts", "src/util/formatting.ts")];

type Tree = BTreeMap<String, Blob>;
type Edit = (&'static str, Option<Blob>);

struct CommitState {
    commit: Commit,
    parent: Option<String>,
    tree: Tree,
}

struct PrState {
    pr: PullRequest,
    revision: Revision,
    /// Commit ids, oldest first.
    commits: Vec<String>,
    threads: Vec<Thread>,
    checks: Vec<Check>,
}

struct State {
    prs: Vec<PrState>,
    commits: HashMap<String, CommitState>,
    next_id: u64,
}

pub struct DemoBackend {
    state: Mutex<State>,
}

impl DemoBackend {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State::sample()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Default for DemoBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend for DemoBackend {
    fn list_organizations(&self) -> Result<Vec<String>> {
        Ok(vec![ORG.into()])
    }

    fn list_projects(&self, org: &str) -> Result<Vec<String>> {
        if org != ORG {
            bail!("Organization '{org}' not found");
        }
        Ok(vec![PROJECT.into()])
    }

    fn list_repositories(&self, org: &str, project: &str) -> Result<Vec<String>> {
        if org != ORG || project != PROJECT {
            bail!("Project '{org}/{project}' not found");
        }
        Ok(vec![REPO.into()])
    }

    fn list_pull_requests(&self, repo: &RepoRef, status: PrStatus) -> Result<Vec<PullRequest>> {
        check_repo(repo)?;
        let s = self.lock();
        Ok(s.prs
            .iter()
            .map(|p| &p.pr)
            .filter(|pr| status == PrStatus::All || pr.status == status)
            .cloned()
            .collect())
    }

    fn get_pull_request(&self, repo: &RepoRef, pr: u64) -> Result<PullRequest> {
        check_repo(repo)?;
        Ok(self.lock().pr(pr)?.pr.clone())
    }

    fn latest_revision(&self, repo: &RepoRef, pr: u64) -> Result<Revision> {
        check_repo(repo)?;
        Ok(self.lock().pr(pr)?.revision.clone())
    }

    fn changed_files(&self, repo: &RepoRef, _pr: u64, rev: &Revision) -> Result<Vec<ChangedFile>> {
        check_repo(repo)?;
        let s = self.lock();
        Ok(changes(
            s.tree(&rev.base_commit)?,
            s.tree(&rev.source_commit)?,
        ))
    }

    fn commits(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Commit>> {
        check_repo(repo)?;
        let s = self.lock();
        Ok(s.pr(pr)?
            .commits
            .iter()
            .map(|id| s.commits[id].commit.clone())
            .collect())
    }

    fn commit_changes(&self, repo: &RepoRef, commit: &str) -> Result<CommitChanges> {
        check_repo(repo)?;
        let s = self.lock();
        let c = s.commit_state(commit)?;
        let empty = Tree::new();
        let before = match &c.parent {
            Some(p) => s.tree(p)?,
            None => &empty,
        };
        Ok(CommitChanges {
            parent: c.parent.clone(),
            files: changes(before, &c.tree),
        })
    }

    fn file_content(&self, repo: &RepoRef, path: &str, commit: &str) -> Result<Blob> {
        check_repo(repo)?;
        let s = self.lock();
        Ok(s.tree(commit)?.get(path).cloned().unwrap_or(Blob::Missing))
    }

    fn threads(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Thread>> {
        check_repo(repo)?;
        Ok(self.lock().pr(pr)?.threads.clone())
    }

    fn checks(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Check>> {
        check_repo(repo)?;
        Ok(self.lock().pr(pr)?.checks.clone())
    }

    fn reply(&self, repo: &RepoRef, pr: u64, thread: u64, text: &str) -> Result<()> {
        check_repo(repo)?;
        let mut s = self.lock();
        let id = s.next();
        let t = s.thread_mut(pr, thread)?;
        t.comments.push(comment(id, &me().name, text, NOW));
        Ok(())
    }

    fn create_thread(
        &self,
        repo: &RepoRef,
        pr: u64,
        text: &str,
        anchor: Option<(&Anchor, &ChangedFile)>,
        _rev: &Revision,
    ) -> Result<()> {
        check_repo(repo)?;
        let mut s = self.lock();
        let (id, comment_id) = (s.next(), s.next());
        s.pr_mut(pr)?.threads.push(Thread {
            id,
            status: ThreadStatus::Active,
            comments: vec![comment(comment_id, &me().name, text, NOW)],
            anchor: anchor.map(|(a, _)| a.clone()),
        });
        Ok(())
    }

    fn set_thread_status(
        &self,
        repo: &RepoRef,
        pr: u64,
        thread: u64,
        status: ThreadStatus,
    ) -> Result<()> {
        check_repo(repo)?;
        self.lock().thread_mut(pr, thread)?.status = status;
        Ok(())
    }

    fn vote(&self, repo: &RepoRef, pr: u64, vote: Vote) -> Result<()> {
        check_repo(repo)?;
        let me = me();
        let mut s = self.lock();
        let p = &mut s.pr_mut(pr)?.pr;
        match p.reviewers.iter_mut().find(|r| r.identity.id == me.id) {
            Some(r) => r.vote = vote,
            None => p.reviewers.push(Reviewer {
                identity: me,
                vote,
                required: false,
            }),
        }
        Ok(())
    }
}

impl State {
    fn sample() -> State {
        let mut s = State {
            prs: Vec::new(),
            commits: HashMap::new(),
            next_id: 100,
        };
        s.commit(
            BASE,
            None,
            "Initial import",
            "Priya Shah",
            "2026-10-01T10:00:00Z",
            base_files(),
        );
        s.commit(
            TARGET,
            Some(BASE),
            "Merge pull request 1188: tighten CORS",
            "Marcus Lund",
            "2026-12-20T16:30:00Z",
            vec![],
        );

        s.commit(
            "a41c7e2",
            Some(BASE),
            "Add per-user rate limiting middleware",
            "Dana Lee",
            "2026-12-18T09:02:00Z",
            vec![
                ("src/middleware/rate_limit.ts", txt(RATE_LIMIT_TS)),
                ("src/server.ts", txt(SERVER_TS_RATE_LIMIT)),
            ],
        );
        s.commit(
            "e07b9d4",
            Some("a41c7e2"),
            "Make the rate limit configurable; drop legacy client",
            "Dana Lee",
            "2026-12-18T15:40:00Z",
            vec![
                ("src/config.ts", txt(CONFIG_TS_RPM)),
                ("src/middleware/auth.ts", txt(AUTH_TS_MESSAGE)),
                ("src/legacy/old_client.ts", None),
            ],
        );
        s.commit(
            "3c9f1ab",
            Some("e07b9d4"),
            "Rename format helper; update README and deploy script",
            "Dana Lee",
            "2026-12-19T11:20:00Z",
            vec![
                ("src/util/format.ts", None),
                ("src/util/formatting.ts", txt(FORMATTING_TS)),
                ("README.md", txt(README_TS_NEW)),
                ("docs/logo.png", Some(Blob::Binary)),
                ("scripts/deploy.ps1", txt(DEPLOY_PS1_NEW)),
            ],
        );
        s.commit(
            "7b2d0e5",
            Some(BASE),
            "Guard against missing avatar in profile route",
            "Sam Patel",
            "2026-12-17T14:05:00Z",
            vec![("src/routes/profile.ts", txt(PROFILE_TS_FIX))],
        );
        s.commit(
            "f19a6c3",
            Some(BASE),
            "Bump TypeScript to 5.6",
            "Priya Shah",
            "2026-12-21T08:45:00Z",
            vec![
                ("package.json", txt(PACKAGE_JSON_TS)),
                ("tsconfig.json", txt(TSCONFIG_JSON)),
            ],
        );
        s.commit(
            "c52ad70",
            Some(BASE),
            "Remove dark mode flag",
            "Marcus Lund",
            "2026-12-15T12:00:00Z",
            vec![("src/config.ts", txt(CONFIG_TS_NO_DARK_MODE))],
        );
        s.commit(
            "9ab44e0",
            Some(BASE),
            "Fix install steps in README",
            "Sam Patel",
            "2026-12-10T10:30:00Z",
            vec![("README.md", txt(README_TS_INSTALL))],
        );

        let rev = |iteration, head: &str| Revision {
            iteration,
            source_commit: head.into(),
            target_commit: TARGET.into(),
            base_commit: BASE.into(),
        };

        s.prs.push(PrState {
            pr: PullRequest {
                id: 1201,
                title: "Add per-user rate limiting".into(),
                description: "Adds a rate limiter keyed by the caller's token, makes the limit configurable, removes the legacy client and renames the format helper.".into(),
                status: PrStatus::Active,
                is_draft: false,
                author: person("Dana Lee"),
                source_branch: "feature/rate-limit".into(),
                target_branch: "main".into(),
                created: "2026-12-18T09:10:00Z".into(),
                reviewers: vec![
                    reviewer("Priya Shah", Vote::Approved, true),
                    reviewer("Marcus Lund", Vote::NoVote, false),
                    reviewer("Albert Rovira", Vote::NoVote, false),
                ],
                source_commit: "3c9f1ab".into(),
                target_commit: TARGET.into(),
                web_url: url(1201),
            },
            revision: rev(3, "3c9f1ab"),
            commits: vec!["a41c7e2".into(), "e07b9d4".into(), "3c9f1ab".into()],
            threads: vec![
                thread(1, ThreadStatus::Active, anchor("src/middleware/rate_limit.ts", Side::Right, 15), vec![
                    comment(1, "Priya Shah", "Keying by the raw Authorization header means a token rotation resets the limit. Could we key by the decoded subject?", "2026-12-18T10:05:00Z"),
                    comment(2, "Dana Lee", "Good catch, I'll switch to the token subject in a follow-up.", "2026-12-18T11:30:00Z"),
                ]),
                thread(2, ThreadStatus::Fixed, anchor("src/server.ts", Side::Right, 11), vec![
                    comment(3, "Marcus Lund", "Rate limiting before auth would let anonymous traffic burn the quota.", "2026-12-18T10:20:00Z"),
                    comment(4, "Dana Lee", "Moved it after auth in the latest push.", "2026-12-19T09:00:00Z"),
                ]),
                thread(3, ThreadStatus::Active, anchor("src/legacy/old_client.ts", Side::Left, 5), vec![
                    comment(5, "Marcus Lund", "Any callers outside this repo? The grep here is clean, but worth a second look.", "2026-12-18T10:40:00Z"),
                ]),
                thread(4, ThreadStatus::ByDesign, anchor("src/util/formatting.ts", Side::Right, 1), vec![
                    comment(6, "Marcus Lund", "Keep format.ts as a re-export for the old import path?", "2026-12-19T12:00:00Z"),
                    comment(7, "Dana Lee", "No importers outside this repo, so no re-export.", "2026-12-19T12:30:00Z"),
                ]),
                thread(5, ThreadStatus::Pending, anchor("src/config.ts", Side::Right, 5), vec![
                    comment(8, "Albert Rovira", "Should the default stay at 60 requests per minute?", "2026-12-20T09:15:00Z"),
                ]),
                thread(6, ThreadStatus::Unknown, None, vec![
                    comment(9, "Priya Shah", "Overall looks good once the rate limit key question is settled.", "2026-12-20T09:30:00Z"),
                ]),
            ],
            checks: vec![
                check("Build", CheckState::Succeeded, true),
                check("Unit tests", CheckState::Failed, true),
                check("Lint", CheckState::Succeeded, false),
                check("Security scan", CheckState::Pending, false),
            ],
        });

        s.prs.push(PrState {
            pr: PullRequest {
                id: 1202,
                title: "Guard against missing avatar in profile route".into(),
                description: "Profile crashes for users without an avatar.".into(),
                status: PrStatus::Active,
                is_draft: false,
                author: person("Sam Patel"),
                source_branch: "fix/avatar-null".into(),
                target_branch: "main".into(),
                created: "2026-12-17T14:20:00Z".into(),
                reviewers: vec![
                    reviewer("Marcus Lund", Vote::ApprovedWithSuggestions, false),
                    reviewer("Albert Rovira", Vote::NoVote, true),
                    reviewer("Dana Lee", Vote::NoVote, false),
                ],
                source_commit: "7b2d0e5".into(),
                target_commit: TARGET.into(),
                web_url: url(1202),
            },
            revision: rev(1, "7b2d0e5"),
            commits: vec!["7b2d0e5".into()],
            threads: vec![thread(
                10,
                ThreadStatus::Active,
                anchor("src/routes/profile.ts", Side::Right, 7),
                vec![
                    comment(
                        10,
                        "Dana Lee",
                        "Should this return 404 instead of null when the user has no avatar?",
                        "2026-12-17T16:00:00Z",
                    ),
                    comment(
                        11,
                        "Sam Patel",
                        "The web client expects null today; I'll call it out in the description.",
                        "2026-12-17T16:45:00Z",
                    ),
                ],
            )],
            checks: vec![
                check("Build", CheckState::Succeeded, true),
                check("Unit tests", CheckState::Succeeded, true),
            ],
        });

        s.prs.push(PrState {
            pr: PullRequest {
                id: 1203,
                title: "Bump TypeScript to 5.6".into(),
                description: "Work in progress: needs the new lint rules enabled first.".into(),
                status: PrStatus::Active,
                is_draft: true,
                author: person("Priya Shah"),
                source_branch: "chore/ts-5.6".into(),
                target_branch: "main".into(),
                created: "2026-12-21T09:00:00Z".into(),
                reviewers: vec![reviewer("Sam Patel", Vote::NoVote, false)],
                source_commit: "f19a6c3".into(),
                target_commit: TARGET.into(),
                web_url: url(1203),
            },
            revision: rev(1, "f19a6c3"),
            commits: vec!["f19a6c3".into()],
            threads: vec![],
            checks: vec![check("Build", CheckState::Pending, true)],
        });

        s.prs.push(PrState {
            pr: PullRequest {
                id: 1204,
                title: "Remove dark mode flag".into(),
                description: "Dark mode is now always on, so the flag goes.".into(),
                status: PrStatus::Abandoned,
                is_draft: false,
                author: person("Marcus Lund"),
                source_branch: "chore/remove-dark-mode".into(),
                target_branch: "main".into(),
                created: "2026-12-15T12:10:00Z".into(),
                reviewers: vec![],
                source_commit: "c52ad70".into(),
                target_commit: TARGET.into(),
                web_url: url(1204),
            },
            revision: rev(1, "c52ad70"),
            commits: vec!["c52ad70".into()],
            threads: vec![],
            checks: vec![check("Build", CheckState::NotApplicable, false)],
        });

        s.prs.push(PrState {
            pr: PullRequest {
                id: 1190,
                title: "Fix install steps in README".into(),
                description: String::new(),
                status: PrStatus::Completed,
                is_draft: false,
                author: person("Sam Patel"),
                source_branch: "docs/install-steps".into(),
                target_branch: "main".into(),
                created: "2026-12-10T10:40:00Z".into(),
                reviewers: vec![reviewer("Priya Shah", Vote::Approved, true)],
                source_commit: "9ab44e0".into(),
                target_commit: TARGET.into(),
                web_url: url(1190),
            },
            revision: rev(1, "9ab44e0"),
            commits: vec!["9ab44e0".into()],
            threads: vec![],
            checks: vec![check("Build", CheckState::Succeeded, true)],
        });

        s
    }

    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn commit(
        &mut self,
        id: &str,
        parent: Option<&str>,
        message: &str,
        author: &str,
        date: &str,
        edits: Vec<Edit>,
    ) {
        let mut tree = parent
            .map(|p| self.commits[p].tree.clone())
            .unwrap_or_default();
        for (path, blob) in edits {
            match blob {
                Some(b) => {
                    tree.insert(path.into(), b);
                }
                None => {
                    tree.remove(path);
                }
            }
        }
        let commit = Commit {
            id: id.into(),
            message: message.into(),
            author: author.into(),
            date: date.into(),
        };
        self.commits.insert(
            id.into(),
            CommitState {
                commit,
                parent: parent.map(Into::into),
                tree,
            },
        );
    }

    fn pr(&self, pr: u64) -> Result<&PrState> {
        self.prs
            .iter()
            .find(|p| p.pr.id == pr)
            .ok_or_else(|| anyhow!("PR {pr} not found"))
    }

    fn pr_mut(&mut self, pr: u64) -> Result<&mut PrState> {
        self.prs
            .iter_mut()
            .find(|p| p.pr.id == pr)
            .ok_or_else(|| anyhow!("PR {pr} not found"))
    }

    fn thread_mut(&mut self, pr: u64, thread: u64) -> Result<&mut Thread> {
        self.pr_mut(pr)?
            .threads
            .iter_mut()
            .find(|t| t.id == thread)
            .ok_or_else(|| anyhow!("Thread {thread} not found"))
    }

    fn commit_state(&self, id: &str) -> Result<&CommitState> {
        self.commits
            .get(id)
            .ok_or_else(|| anyhow!("Commit {id} not found"))
    }

    fn tree(&self, id: &str) -> Result<&Tree> {
        self.commit_state(id).map(|c| &c.tree)
    }
}

fn check_repo(repo: &RepoRef) -> Result<()> {
    if repo.org == ORG && repo.project == PROJECT && repo.repo == REPO {
        Ok(())
    } else {
        bail!(
            "Repository {}/{}/{} not found",
            repo.org,
            repo.project,
            repo.repo
        )
    }
}

/// The file-level changes from `from` to `to`, with git-style rename detection for `RENAMES`.
fn changes(from: &Tree, to: &Tree) -> Vec<ChangedFile> {
    let mut gone: Vec<&str> = from
        .keys()
        .filter(|p| !to.contains_key(*p))
        .map(String::as_str)
        .collect();
    let mut files = Vec::new();
    for (path, blob) in to {
        let renamed_from = RENAMES
            .iter()
            .find(|(old, new)| {
                *new == path.as_str() && from.contains_key(*old) && !to.contains_key(*old)
            })
            .map(|(old, _)| old.to_string());
        if let Some(old) = renamed_from {
            gone.retain(|p| *p != old.as_str());
            files.push(ChangedFile {
                path: path.clone(),
                old_path: Some(old),
                kind: ChangeKind::Rename,
                change_tracking_id: None,
            });
        } else {
            match from.get(path) {
                None => files.push(file(path, ChangeKind::Add)),
                Some(prev) if prev != blob => files.push(file(path, ChangeKind::Edit)),
                Some(_) => {}
            }
        }
    }
    files.extend(gone.into_iter().map(|p| file(p, ChangeKind::Delete)));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    for (i, f) in files.iter_mut().enumerate() {
        f.change_tracking_id = Some(i as u64 + 1);
    }
    files
}

fn file(path: &str, kind: ChangeKind) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        old_path: None,
        kind,
        change_tracking_id: None,
    }
}

fn me() -> Identity {
    person("Albert Rovira")
}

fn person(name: &str) -> Identity {
    Identity {
        id: name.to_lowercase().replace(' ', "."),
        name: name.into(),
    }
}

fn reviewer(name: &str, vote: Vote, required: bool) -> Reviewer {
    Reviewer {
        identity: person(name),
        vote,
        required,
    }
}

fn url(pr: u64) -> String {
    format!("https://dev.azure.com/{ORG}/{PROJECT}/_git/{REPO}/pullrequest/{pr}")
}

fn check(name: &str, state: CheckState, blocking: bool) -> Check {
    Check {
        name: name.into(),
        state,
        blocking,
    }
}

fn anchor(path: &str, side: Side, line: u32) -> Option<Anchor> {
    Some(Anchor {
        path: path.into(),
        side,
        line,
    })
}

fn thread(id: u64, status: ThreadStatus, anchor: Option<Anchor>, comments: Vec<Comment>) -> Thread {
    Thread {
        id,
        status,
        comments,
        anchor,
    }
}

fn comment(id: u64, author: &str, content: &str, date: &str) -> Comment {
    Comment {
        id,
        author: author.into(),
        content: content.into(),
        date: date.into(),
    }
}

fn txt(s: &str) -> Option<Blob> {
    Some(Blob::Text(s.into()))
}

fn base_files() -> Vec<Edit> {
    vec![
        ("src/server.ts", txt(SERVER_TS)),
        ("src/config.ts", txt(CONFIG_TS)),
        ("src/middleware/auth.ts", txt(AUTH_TS)),
        ("src/routes/users.ts", txt(USERS_TS)),
        ("src/routes/profile.ts", txt(PROFILE_TS)),
        ("src/legacy/old_client.ts", txt(OLD_CLIENT_TS)),
        ("src/util/format.ts", txt(FORMAT_TS)),
        ("README.md", txt(README_TS_OLD)),
        ("docs/logo.png", Some(Blob::Binary)),
        ("scripts/deploy.ps1", txt(DEPLOY_PS1)),
        ("package.json", txt(PACKAGE_JSON)),
    ]
}

const SERVER_TS: &str = r#"import express from "express";
import { config } from "./config";
import { usersRouter } from "./routes/users";
import { profileRouter } from "./routes/profile";
import { authMiddleware } from "./middleware/auth";

const app = express();
app.use(express.json());
app.use(authMiddleware);
app.use("/users", usersRouter);
app.use("/profile", profileRouter);

app.listen(config.port, () => {
  console.log(`listening on ${config.port}`);
});
"#;

const SERVER_TS_RATE_LIMIT: &str = r#"import express from "express";
import { config } from "./config";
import { usersRouter } from "./routes/users";
import { profileRouter } from "./routes/profile";
import { authMiddleware } from "./middleware/auth";
import { rateLimit } from "./middleware/rate_limit";

const app = express();
app.use(express.json());
app.use(authMiddleware);
app.use(rateLimit);
app.use("/users", usersRouter);
app.use("/profile", profileRouter);

app.listen(config.port, () => {
  console.log(`listening on ${config.port}`);
});
"#;

const CONFIG_TS: &str = r#"export const config = {
  port: Number(process.env.PORT ?? 3000),
  dbUrl: process.env.DATABASE_URL ?? "",
  darkMode: true,
  requestsPerMinute: 60,
};
"#;

const CONFIG_TS_RPM: &str = r#"export const config = {
  port: Number(process.env.PORT ?? 3000),
  dbUrl: process.env.DATABASE_URL ?? "",
  darkMode: true,
  requestsPerMinute: Number(process.env.RPM ?? 60),
};
"#;

const CONFIG_TS_NO_DARK_MODE: &str = r#"export const config = {
  port: Number(process.env.PORT ?? 3000),
  dbUrl: process.env.DATABASE_URL ?? "",
  requestsPerMinute: 60,
};
"#;

const AUTH_TS: &str = r#"import type { NextFunction, Request, Response } from "express";

export function authMiddleware(req: Request, res: Response, next: NextFunction) {
  const token = req.header("authorization")?.replace("Bearer ", "");
  if (!token) {
    res.status(401).json({ error: "missing token" });
    return;
  }
  next();
}
"#;

const AUTH_TS_MESSAGE: &str = r#"import type { NextFunction, Request, Response } from "express";

export function authMiddleware(req: Request, res: Response, next: NextFunction) {
  const token = req.header("authorization")?.replace("Bearer ", "");
  if (!token) {
    res.status(401).json({ error: "authentication required" });
    return;
  }
  next();
}
"#;

const USERS_TS: &str = r#"import { Router } from "express";
import { getUser, listUsers } from "../services/users";

export const usersRouter = Router();

usersRouter.get("/", async (_req, res) => {
  res.json(await listUsers());
});

usersRouter.get("/:id", async (req, res) => {
  const user = await getUser(req.params.id);
  if (!user) return res.status(404).end();
  res.json(user);
});
"#;

const PROFILE_TS: &str = r#"import { Router } from "express";

export const profileRouter = Router();

profileRouter.get("/", (req, res) => {
  const user = req.user;
  const avatar = user.avatar.url;
  res.json({ name: user.name, avatar });
});
"#;

const PROFILE_TS_FIX: &str = r#"import { Router } from "express";

export const profileRouter = Router();

profileRouter.get("/", (req, res) => {
  const user = req.user;
  const avatar = user.avatar?.url ?? null;
  res.json({ name: user.name, avatar });
});
"#;

const OLD_CLIENT_TS: &str = r#"export class OldClient {
  constructor(private readonly host: string) {}

  fetchUser(id: string) {
    return fetch(`${this.host}/v1/users/${id}`).then((r) => r.json());
  }
}
"#;

const RATE_LIMIT_TS: &str = r#"import type { NextFunction, Request, Response } from "express";
import { config } from "../config";

const hits = new Map<string, { count: number; resetAt: number }>();

export function rateLimit(req: Request, res: Response, next: NextFunction) {
  const key = req.header("authorization") ?? req.ip ?? "anonymous";
  const now = Date.now();
  const entry = hits.get(key);
  if (!entry || entry.resetAt < now) {
    hits.set(key, { count: 1, resetAt: now + 60_000 });
    return next();
  }
  entry.count += 1;
  if (entry.count > config.requestsPerMinute) {
    res.status(429).json({ error: "too many requests" });
    return;
  }
  next();
}
"#;

const FORMAT_TS: &str = r#"export function formatDate(iso: string): string {
  return new Date(iso).toISOString().slice(0, 10);
}

export function truncate(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`;
}
"#;

const FORMATTING_TS: &str = r#"// Date and text helpers.
export function formatDate(iso: string): string {
  return new Date(iso).toISOString().slice(0, 10);
}

export function truncate(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`;
}
"#;

const README_TS_OLD: &str = "# web-app\n\nInternal web service for the Platform team.\n\n## Running locally\n\nnpm install && npm run dev";

const README_TS_INSTALL: &str = "# web-app\n\nInternal web service for the Platform team.\n\n## Running locally\n\nnpm ci && npm run dev\n";

const README_TS_NEW: &str = "# web-app\n\nInternal web service for the Platform team.\n\n## Running locally\n\nRun `npm install`, then `npm run dev`.\n";

const DEPLOY_PS1: &str = "param([string]$Env = \"staging\")\r\n\r\nWrite-Host \"Deploying to $Env\"\r\naz webapp deploy --name web-app-$Env\r\n";

const DEPLOY_PS1_NEW: &str = "param([string]$Env = \"staging\")\r\n\r\nWrite-Host \"Deploying to $Env\"\r\naz webapp deploy --name web-app-$Env\r\nWrite-Host \"Done\"\r\n";

const PACKAGE_JSON: &str = "{\n  \"name\": \"web-app\",\n  \"version\": \"1.4.2\",\n  \"dependencies\": {\n    \"express\": \"^4.19.2\"\n  }\n}\n";

const PACKAGE_JSON_TS: &str = "{\n  \"name\": \"web-app\",\n  \"version\": \"1.4.2\",\n  \"dependencies\": {\n    \"express\": \"^4.19.2\"\n  },\n  \"devDependencies\": {\n    \"typescript\": \"^5.6.2\"\n  }\n}\n";

const TSCONFIG_JSON: &str =
    "{\n  \"compilerOptions\": {\n    \"target\": \"ES2022\",\n    \"strict\": true\n  }\n}\n";

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> RepoRef {
        RepoRef {
            org: ORG.into(),
            project: PROJECT.into(),
            repo: REPO.into(),
        }
    }

    fn rev(backend: &DemoBackend, pr: u64) -> Revision {
        backend.latest_revision(&repo(), pr).unwrap()
    }

    #[test]
    fn pr_changes_cover_every_kind_and_binary() {
        let b = DemoBackend::new();
        let files = b.changed_files(&repo(), 1201, &rev(&b, 1201)).unwrap();
        let has = |k| files.iter().any(|f| f.kind == k);
        assert!(
            has(ChangeKind::Add)
                && has(ChangeKind::Edit)
                && has(ChangeKind::Delete)
                && has(ChangeKind::Rename)
        );
        let rename = files.iter().find(|f| f.kind == ChangeKind::Rename).unwrap();
        assert_eq!(rename.old_path.as_deref(), Some("src/util/format.ts"));
        assert_eq!(
            b.file_content(&repo(), "docs/logo.png", "3c9f1ab").unwrap(),
            Blob::Binary
        );
    }

    #[test]
    fn commit_changes_are_relative_to_first_parent() {
        let b = DemoBackend::new();
        let c = b.commit_changes(&repo(), "e07b9d4").unwrap();
        assert_eq!(c.parent.as_deref(), Some("a41c7e2"));
        assert!(
            c.files
                .iter()
                .any(|f| f.path == "src/legacy/old_client.ts" && f.kind == ChangeKind::Delete)
        );
    }

    #[test]
    fn writes_mutate_state() {
        let b = DemoBackend::new();
        b.reply(&repo(), 1201, 1, "Done").unwrap();
        b.set_thread_status(&repo(), 1201, 1, ThreadStatus::Fixed)
            .unwrap();
        let t = b
            .threads(&repo(), 1201)
            .unwrap()
            .into_iter()
            .find(|t| t.id == 1)
            .unwrap();
        assert_eq!(t.status, ThreadStatus::Fixed);
        assert_eq!(t.comments.last().unwrap().content, "Done");

        b.vote(&repo(), 1201, Vote::Approved).unwrap();
        let pr = b.get_pull_request(&repo(), 1201).unwrap();
        let me = pr
            .reviewers
            .iter()
            .find(|r| r.identity.name == "Albert Rovira")
            .unwrap();
        assert_eq!(me.vote, Vote::Approved);

        b.vote(&repo(), 1204, Vote::Rejected).unwrap();
        assert_eq!(
            b.get_pull_request(&repo(), 1204).unwrap().reviewers.len(),
            1
        );
    }

    #[test]
    fn unknown_repo_and_pr_fail() {
        let b = DemoBackend::new();
        let other = RepoRef {
            repo: "other".into(),
            ..repo()
        };
        assert!(b.threads(&other, 1201).is_err());
        assert!(b.get_pull_request(&repo(), 9999).is_err());
    }
}
