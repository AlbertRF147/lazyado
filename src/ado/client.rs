use anyhow::{Context, Result, anyhow, bail};
use reqwest::Method;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use url::Url;
use std::collections::HashSet;
use std::time::Duration;
use std::io::Read;

use super::auth::Auth;
use crate::backend::Backend;
use crate::model::*;

const API: &str = "7.1";
const PAGE: usize = 100;

#[derive(Debug)]
pub struct AdoBackend {
    http: Client,
    base: Url,
    vssps: Url,
    auth: Auth,
}

enum Paging {
    /// `$top` + `$skip`.
    Skip,
    /// `$top` + `x-ms-continuationtoken` header.
    Token,
    CommitChanges,
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn rel(path: &str) -> String {
    path.trim_start_matches('/').to_string()
}

fn short_ref(r: &str) -> String {
    r.strip_prefix("refs/heads/").unwrap_or(r).to_string()
}

impl AdoBackend {
    pub fn new(base: &str, vssps: &str, auth: Auth) -> Result<Self> {
        let parse = |s: &str| -> Result<Url> {
            let u = Url::parse(s).context("invalid Azure DevOps URL")?;
            let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
            if u.cannot_be_a_base() || u.host_str().is_none()
                || !(u.scheme() == "https" || u.scheme() == "http" && local)
                || !u.username().is_empty() || u.password().is_some()
                || u.query().is_some() || u.fragment().is_some()
            {
                bail!("Azure DevOps URLs require HTTPS and no credentials, query or fragment");
            }
            Ok(u)
        };
        Ok(AdoBackend {
            http: Client::builder().user_agent("lazyado")
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(60)).build()?,
            base: parse(base)?,
            vssps: parse(vssps)?,
            auth,
        })
    }

    fn build(root: &Url, segs: &[&str], q: &[(&str, &str)], version: &str) -> Url {
        let mut u = root.clone();
        u.path_segments_mut()
            .expect("base URL can have a path")
            .pop_if_empty()
            .extend(segs);
        {
            let mut qp = u.query_pairs_mut();
            qp.extend_pairs(q);
            qp.append_pair("api-version", version);
        }
        u
    }

    fn url(&self, segs: &[&str], q: &[(&str, &str)]) -> Url {
        Self::build(&self.base, segs, q, API)
    }

    fn repo_url(&self, r: &RepoRef, tail: &[&str], q: &[(&str, &str)]) -> Url {
        let mut segs = vec![
            r.org.as_str(),
            r.project.as_str(),
            "_apis",
            "git",
            "repositories",
            r.repo.as_str(),
        ];
        segs.extend(tail);
        self.url(&segs, q)
    }

    fn pr_url(&self, r: &RepoRef, pr: u64, tail: &[&str], q: &[(&str, &str)]) -> Url {
        let id = pr.to_string();
        let mut segs = vec!["pullrequests", id.as_str()];
        segs.extend(tail);
        self.repo_url(r, &segs, q)
    }

    fn send(&self, method: Method, url: Url, body: Option<&Value>) -> Result<Response> {
        let mut rb: RequestBuilder = self.http.request(method, url);
        if let Some(b) = body {
            rb = rb.json(b);
        }
        let resp = self
            .auth
            .apply(rb)?
            .send()
            .map_err(|_| anyhow!("could not reach Azure DevOps (connection failed or timed out)"))?;
        let status = resp.status().as_u16();
        let html = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/html"));
        if status == 203 || (html && resp.status().is_success()) {
            bail!(
                "Azure DevOps returned a sign-in page instead of data: the credentials are \
                 missing, invalid or expired, or the organization's policy blocks personal access \
                 tokens. Check AZURE_DEVOPS_PAT or run `az login`"
            );
        }
        match status {
            401 => bail!(
                "Azure DevOps rejected the credentials (401). The token may be invalid or \
                 expired; check AZURE_DEVOPS_PAT or run `az login`"
            ),
            403 => bail!(
                "Azure DevOps denied access (403). The token lacks the required scopes \
                 (Code: read & write), you lack permissions, or the organization's policy \
                 blocks personal access tokens"
            ),
            _ => Ok(resp),
        }
    }

    fn check(resp: Response) -> Result<Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        // Server/proxy error bodies may echo authorization data.
        Err(anyhow!("Azure DevOps request failed ({status})"))
    }

    fn request(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
    ) -> Result<(Value, Option<String>)> {
        let resp = Self::check(self.send(method, url, body)?)?;
        let token = resp
            .headers()
            .get("x-ms-continuationtoken")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let text = resp.text()?;
        let v = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).context("unexpected response from Azure DevOps")?
        };
        Ok((v, token))
    }

    fn get(&self, url: Url) -> Result<Value> {
        Ok(self.request(Method::GET, url, None)?.0)
    }

    fn write(&self, method: Method, url: Url, body: &Value) -> Result<Value> {
        Ok(self.request(method, url, Some(body))?.0)
    }

    /// Collects the `key` arrays across pages.
    fn paged(&self, url: Url, key: &str, mode: Paging) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        let mut seen = HashSet::new();
        for page in 0.. {
            let mut u = url.clone();
            {
                let mut qp = u.query_pairs_mut();
                let top = if matches!(mode, Paging::CommitChanges) { "top" } else { "$top" };
                qp.append_pair(top, &PAGE.to_string());
                match (&mode, &token) {
                    (Paging::Skip | Paging::CommitChanges, _) => {
                        let skip = if matches!(mode, Paging::CommitChanges) { "skip" } else { "$skip" };
                        qp.append_pair(skip, &(page * PAGE).to_string());
                    }
                    (Paging::Token, Some(t)) => {
                        qp.append_pair("continuationToken", t);
                    }
                    _ => {}
                }
            }
            let (v, next) = self.request(Method::GET, u, None)?;
            let items = v[key].as_array().cloned().unwrap_or_default();
            let n = items.len();
            out.extend(items);
            match mode {
                Paging::Skip | Paging::CommitChanges if n < PAGE => break,
                Paging::Token => match next {
                    Some(t) if !t.is_empty() => {
                        if !seen.insert(t.clone()) {
                            bail!("Azure DevOps repeated a pagination token");
                        }
                        token = Some(t);
                    }
                    _ => break,
                },
                Paging::Skip | Paging::CommitChanges => {}
            }
        }
        Ok(out)
    }

    fn names(items: Vec<Value>) -> Vec<String> {
        items.iter().map(|v| s(v, "name").to_string()).collect()
    }

    fn pull_request(&self, repo: &RepoRef, v: &Value) -> PullRequest {
        let id = v["pullRequestId"].as_u64().unwrap_or_default();
        let ids = id.to_string();
        let mut web = self.base.clone();
        web.path_segments_mut()
            .expect("base URL can have a path")
            .pop_if_empty()
            .extend([
                repo.org.as_str(),
                repo.project.as_str(),
                "_git",
                repo.repo.as_str(),
                "pullrequest",
                ids.as_str(),
            ]);
        PullRequest {
            id,
            title: s(v, "title").into(),
            description: s(v, "description").into(),
            status: match s(v, "status") {
                "completed" => PrStatus::Completed,
                "abandoned" => PrStatus::Abandoned,
                _ => PrStatus::Active,
            },
            is_draft: v["isDraft"].as_bool().unwrap_or(false),
            author: identity(&v["createdBy"]),
            source_branch: short_ref(s(v, "sourceRefName")),
            target_branch: short_ref(s(v, "targetRefName")),
            created: s(v, "creationDate").into(),
            reviewers: v["reviewers"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|r| Reviewer {
                            identity: identity(r),
                            vote: Vote::from_value(r["vote"].as_i64().unwrap_or(0) as i32),
                            required: r["isRequired"].as_bool().unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            source_commit: s(&v["lastMergeSourceCommit"], "commitId").into(),
            target_commit: s(&v["lastMergeTargetCommit"], "commitId").into(),
            web_url: web.to_string(),
        }
    }

    fn changes(&self, url: Url, key: &str) -> Result<Vec<ChangedFile>> {
        Ok(self
            .paged(url, key, Paging::CommitChanges)?
            .iter()
            .filter_map(parse_change)
            .collect())
    }
}

fn identity(v: &Value) -> Identity {
    Identity {
        id: s(v, "id").into(),
        name: s(v, "displayName").into(),
    }
}

fn parse_change(c: &Value) -> Option<ChangedFile> {
    let item = &c["item"];
    if item["isFolder"].as_bool().unwrap_or(false) {
        return None;
    }
    let ty = s(c, "changeType").to_lowercase();
    if ty == "sourcerename" {
        return None;
    }
    let path = rel(item["path"].as_str().or(c["originalPath"].as_str())?);
    let kind = if ty.contains("rename") {
        ChangeKind::Rename
    } else if ty.contains("delete") {
        ChangeKind::Delete
    } else if ty.contains("add") {
        ChangeKind::Add
    } else {
        ChangeKind::Edit
    };
    Some(ChangedFile {
        path,
        old_path: (kind == ChangeKind::Rename)
            .then(|| c["originalPath"].as_str().map(rel))
            .flatten(),
        kind,
        change_tracking_id: c["changeTrackingId"].as_u64(),
    })
}

fn thread_status(v: &Value) -> ThreadStatus {
    match v.as_str().unwrap_or_default() {
        "active" => ThreadStatus::Active,
        "fixed" => ThreadStatus::Fixed,
        "wontFix" => ThreadStatus::WontFix,
        "closed" => ThreadStatus::Closed,
        "byDesign" => ThreadStatus::ByDesign,
        "pending" => ThreadStatus::Pending,
        _ => ThreadStatus::Unknown,
    }
}

fn status_str(st: ThreadStatus) -> &'static str {
    match st {
        ThreadStatus::Active => "active",
        ThreadStatus::Fixed => "fixed",
        ThreadStatus::WontFix => "wontFix",
        ThreadStatus::Closed => "closed",
        ThreadStatus::ByDesign => "byDesign",
        ThreadStatus::Pending => "pending",
        ThreadStatus::Unknown => "unknown",
    }
}

fn parse_thread(t: &Value) -> Option<Thread> {
    if t["isDeleted"].as_bool().unwrap_or(false) {
        return None;
    }
    let comments: Vec<Comment> = t["comments"]
        .as_array()?
        .iter()
        .filter(|c| !c["isDeleted"].as_bool().unwrap_or(false) && s(c, "commentType") != "system")
        .map(|c| Comment {
            id: c["id"].as_u64().unwrap_or_default(),
            author: s(&c["author"], "displayName").into(),
            content: s(c, "content").into(),
            date: s(c, "publishedDate").into(),
        })
        .collect();
    if comments.is_empty() {
        return None;
    }
    let ctx = &t["threadContext"];
    let anchor = ctx["filePath"].as_str().and_then(|p| {
        let (side, pos) = if ctx["rightFileStart"].is_object() {
            (Side::Right, &ctx["rightFileStart"])
        } else if ctx["leftFileStart"].is_object() {
            (Side::Left, &ctx["leftFileStart"])
        } else {
            return None;
        };
        Some(Anchor {
            path: rel(p),
            side,
            line: pos["line"].as_u64()? as u32,
        })
    });
    Some(Thread {
        id: t["id"].as_u64()?,
        status: thread_status(&t["status"]),
        comments,
        anchor,
    })
}

fn check_state(st: &str) -> CheckState {
    match st {
        "succeeded" | "approved" => CheckState::Succeeded,
        "failed" | "error" | "rejected" | "broken" => CheckState::Failed,
        "notApplicable" => CheckState::NotApplicable,
        _ => CheckState::Pending,
    }
}

impl Backend for AdoBackend {
    fn list_organizations(&self) -> Result<Vec<String>> {
        let profile = self.get(Self::build(
            &self.vssps,
            &["_apis", "profile", "profiles", "me"],
            &[],
            API,
        ))?;
        let member = s(&profile, "id");
        let accounts = self.get(Self::build(
            &self.vssps,
            &["_apis", "accounts"],
            &[("memberId", member)],
            API,
        ))?;
        Ok(accounts["value"]
            .as_array()
            .map(|a| a.iter().map(|v| s(v, "accountName").to_string()).collect())
            .unwrap_or_default())
    }

    fn list_projects(&self, org: &str) -> Result<Vec<String>> {
        let url = self.url(&[org, "_apis", "projects"], &[]);
        Ok(Self::names(self.paged(url, "value", Paging::Token)?))
    }

    fn list_repositories(&self, org: &str, project: &str) -> Result<Vec<String>> {
        let v = self.get(self.url(&[org, project, "_apis", "git", "repositories"], &[]))?;
        let repos = v["value"].as_array().cloned().unwrap_or_default();
        Ok(Self::names(
            repos
                .into_iter()
                .filter(|r| !r["isDisabled"].as_bool().unwrap_or(false))
                .collect(),
        ))
    }

    fn list_pull_requests(&self, repo: &RepoRef, status: PrStatus) -> Result<Vec<PullRequest>> {
        let st = match status {
            PrStatus::Active => "active",
            PrStatus::Completed => "completed",
            PrStatus::Abandoned => "abandoned",
            PrStatus::All => "all",
        };
        let url = self.repo_url(repo, &["pullrequests"], &[("searchCriteria.status", st)]);
        Ok(self
            .paged(url, "value", Paging::Skip)?
            .iter()
            .map(|v| self.pull_request(repo, v))
            .collect())
    }

    fn get_pull_request(&self, repo: &RepoRef, pr: u64) -> Result<PullRequest> {
        let v = self.get(self.pr_url(repo, pr, &[], &[]))?;
        Ok(self.pull_request(repo, &v))
    }

    fn latest_revision(&self, repo: &RepoRef, pr: u64) -> Result<Revision> {
        let v = self.get(self.pr_url(repo, pr, &["iterations"], &[]))?;
        let it = v["value"]
            .as_array()
            .and_then(|a| a.iter().max_by_key(|i| i["id"].as_u64().unwrap_or(0)))
            .context("the pull request has no iterations yet")?;
        let rev = Revision {
            iteration: it["id"].as_u64().unwrap_or_default(),
            source_commit: s(&it["sourceRefCommit"], "commitId").into(),
            target_commit: s(&it["targetRefCommit"], "commitId").into(),
            base_commit: s(&it["commonRefCommit"], "commitId").into(),
        };
        if rev.iteration == 0 || rev.source_commit.is_empty()
            || rev.target_commit.is_empty() || rev.base_commit.is_empty()
        {
            bail!("Azure DevOps returned an incomplete PR revision; retry after merge calculation");
        }
        Ok(rev)
    }

    fn changed_files(&self, repo: &RepoRef, pr: u64, rev: &Revision) -> Result<Vec<ChangedFile>> {
        let it = rev.iteration.to_string();
        let url = self.pr_url(
            repo,
            pr,
            &["iterations", &it, "changes"],
            &[("$compareTo", "0")],
        );
        let mut out = Vec::new();
        let mut skip = 0;
        let mut seen = HashSet::new();
        loop {
            let mut u = url.clone();
            u.query_pairs_mut().append_pair("$top", &PAGE.to_string())
                .append_pair("$skip", &skip.to_string());
            let v = self.get(u)?;
            let entries = v["changeEntries"].as_array().context("missing PR changes")?;
            out.extend(entries.iter().filter_map(parse_change));
            let next = v["nextSkip"].as_u64().unwrap_or(0);
            if next == 0 { break; }
            if next <= skip || !seen.insert(next) {
                bail!("Azure DevOps repeated a changes page");
            }
            skip = next;
        }
        Ok(out)
    }

    fn commits(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Commit>> {
        let url = self.pr_url(repo, pr, &["commits"], &[]);
        Ok(self
            .paged(url, "value", Paging::Token)?
            .iter()
            .map(|c| Commit {
                id: s(c, "commitId").into(),
                message: s(c, "comment").into(),
                author: s(&c["author"], "name").into(),
                date: s(&c["author"], "date").into(),
            })
            .collect())
    }

    fn commit_changes(&self, repo: &RepoRef, commit: &str) -> Result<CommitChanges> {
        let c = self.get(self.repo_url(repo, &["commits", commit], &[]))?;
        let parent = c["parents"][0].as_str().map(String::from);
        let url = self.repo_url(repo, &["commits", commit, "changes"], &[]);
        Ok(CommitChanges {
            parent,
            files: self.changes(url, "changes")?,
        })
    }

    fn file_content(&self, repo: &RepoRef, path: &str, commit: &str) -> Result<Blob> {
        let url = self.repo_url(
            repo,
            &["items"],
            &[
                ("path", &format!("/{}", path.trim_start_matches('/'))),
                ("versionDescriptor.version", commit),
                ("versionDescriptor.versionType", "commit"),
                ("$format", "octetStream"),
                ("download", "true"),
            ],
        );
        let resp = self.send(Method::GET, url, None)?;
        if resp.status().as_u16() == 404 {
            return Ok(Blob::Missing);
        }
        let mut bytes = Vec::new();
        const LIMIT: u64 = 16 * 1024 * 1024;
        Self::check(resp)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            bail!("File exceeds the 16 MiB review limit");
        }
        if bytes.iter().take(8000).any(|&b| b == 0) {
            return Ok(Blob::Binary);
        }
        Ok(match String::from_utf8(bytes) {
            Ok(t) => Blob::Text(t),
            Err(_) => Blob::Binary,
        })
    }

    fn threads(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Thread>> {
        let rev = self.latest_revision(repo, pr)?;
        let iteration = rev.iteration.to_string();
        let v = self.get(self.pr_url(repo, pr, &["threads"], &[
            ("$baseIteration", "0"), ("$iteration", &iteration),
        ]))?;
        Ok(v["value"]
            .as_array()
            .map(|a| a.iter().filter_map(parse_thread).collect())
            .unwrap_or_default())
    }

    fn checks(&self, repo: &RepoRef, pr: u64) -> Result<Vec<Check>> {
        let mut out = Vec::new();
        let statuses = self.paged(self.pr_url(repo, pr, &["statuses"], &[("latestOnly", "true")]), "value", Paging::Skip)?;
        for st in &statuses {
            let ctx = &st["context"];
            let name = match (s(ctx, "genre"), s(ctx, "name")) {
                ("", n) => n.to_string(),
                (g, n) => format!("{g}/{n}"),
            };
            out.push(Check {
                name,
                state: check_state(s(st, "state")),
                blocking: false,
            });
        }

        let raw = self.get(self.pr_url(repo, pr, &[], &[]))?;
        let project_id = s(&raw["repository"]["project"], "id");
        if !project_id.is_empty() {
            let artifact = format!("vstfs:///CodeReview/CodeReviewId/{project_id}/{pr}");
            let url = Self::build(
                &self.base,
                &[&repo.org, &repo.project, "_apis", "policy", "evaluations"],
                &[("artifactId", &artifact)],
                "7.1-preview.1",
            );
            let evaluations = self.paged(url, "value", Paging::Token)?;
            for e in &evaluations {
                let cfg = &e["configuration"];
                if !cfg["isEnabled"].as_bool().unwrap_or(true) {
                    continue;
                }
                let name = [&cfg["settings"]["displayName"], &cfg["type"]["displayName"]]
                    .into_iter()
                    .find_map(|n| n.as_str().filter(|n| !n.is_empty()))
                    .unwrap_or("Policy");
                out.push(Check {
                    name: name.into(),
                    state: check_state(s(e, "status")),
                    blocking: cfg["isBlocking"].as_bool().unwrap_or(false),
                });
            }
        }
        Ok(out)
    }

    fn reply(&self, repo: &RepoRef, pr: u64, thread: u64, text: &str) -> Result<()> {
        let id = thread.to_string();
        let url = self.pr_url(repo, pr, &["threads", &id, "comments"], &[]);
        let body = json!({"content": text, "parentCommentId": 1, "commentType": "text"});
        self.write(Method::POST, url, &body)?;
        Ok(())
    }

    fn create_thread(
        &self,
        repo: &RepoRef,
        pr: u64,
        text: &str,
        anchor: Option<(&Anchor, &ChangedFile)>,
        rev: &Revision,
    ) -> Result<()> {
        let mut body = json!({
            "comments": [{"parentCommentId": 0, "content": text, "commentType": "text"}],
            "status": "active",
        });
        if let Some((a, file)) = anchor {
            if a.line == 0 || rev.iteration == 0 || file.change_tracking_id.is_none() {
                bail!("Inline comments require a valid line, iteration and change tracking ID");
            }
            if a.path != file.path && file.old_path.as_deref() != Some(&a.path) {
                bail!("Comment anchor does not match the changed file");
            }
            let path = &file.path;
            let pos = |col| json!({"line": a.line, "offset": col});
            let (start, end) = match a.side {
                Side::Left => ("leftFileStart", "leftFileEnd"),
                Side::Right => ("rightFileStart", "rightFileEnd"),
            };
            body["threadContext"] = json!({
                "filePath": format!("/{}", path.trim_start_matches('/')),
                start: pos(1),
                end: pos(1),
            });
            let mut ctx = json!({
                "iterationContext": {
                    "firstComparingIteration": rev.iteration,
                    "secondComparingIteration": rev.iteration,
                },
            });
            if let Some(id) = file.change_tracking_id {
                ctx["changeTrackingId"] = json!(id);
            }
            body["pullRequestThreadContext"] = ctx;
        }
        self.write(Method::POST, self.pr_url(repo, pr, &["threads"], &[]), &body)?;
        Ok(())
    }

    fn set_thread_status(
        &self,
        repo: &RepoRef,
        pr: u64,
        thread: u64,
        status: ThreadStatus,
    ) -> Result<()> {
        let id = thread.to_string();
        let url = self.pr_url(repo, pr, &["threads", &id], &[]);
        self.write(Method::PATCH, url, &json!({"status": status_str(status)}))?;
        Ok(())
    }

    fn vote(&self, repo: &RepoRef, pr: u64, vote: Vote) -> Result<()> {
        let me = self.get(Self::build(
            &self.base,
            &[&repo.org, "_apis", "connectionData"],
            &[],
            "7.1-preview.1",
        ))?;
        let uid = s(&me["authenticatedUser"], "id");
        if uid.is_empty() {
            bail!("could not determine the signed-in user");
        }
        let url = self.pr_url(repo, pr, &["reviewers", uid], &[]);
        self.write(Method::PUT, url, &json!({"vote": vote.value()}))?;
        Ok(())
    }
}
