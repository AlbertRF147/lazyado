use lazyado::ado::{AdoBackend, Auth};
use lazyado::backend::Backend;
use lazyado::model::*;
use mockito::{Matcher, Server, ServerGuard};

struct Srv(ServerGuard);

impl Srv {
    fn mock(&mut self, method: &str, p: Matcher) -> mockito::Mock {
        self.0.mock(method, p).match_query(Matcher::Any)
    }
    fn url(&self) -> String {
        self.0.url()
    }
}

fn setup() -> (Srv, AdoBackend, RepoRef) {
    let server = Server::new();
    let be = AdoBackend::new(&server.url(), &server.url(), Auth::Pat("secret-pat".into())).unwrap();
    let repo = RepoRef {
        org: "org".into(),
        project: "My Proj".into(),
        repo: "repo".into(),
    };
    (Srv(server), be, repo)
}

fn path(p: &str) -> Matcher {
    Matcher::Regex(format!(r"^{}(\?.*)?$", regex_escape(p)))
}

fn regex_escape(p: &str) -> String {
    p.replace('.', r"\.")
}

const R: &str = "/org/My%20Proj/_apis/git/repositories/repo";

#[test]
fn projects_are_paginated() {
    let (mut s, be, _) = setup();
    let page1: Vec<_> = (0..100).map(|i| format!(r#"{{"name":"p{i}"}}"#)).collect();
    s.mock("GET", path("/org/_apis/projects"))
        .match_query(Matcher::Regex(r"%24top=100".into()))
        .with_header("x-ms-continuationtoken", "next-page")
        .with_body(format!(r#"{{"value":[{}]}}"#, page1.join(",")))
        .create();
    s.mock("GET", path("/org/_apis/projects"))
        .match_query(Matcher::Regex(r"continuationToken=next-page".into()))
        .with_body(r#"{"value":[{"name":"last"}]}"#)
        .create();
    let p = be.list_projects("org").unwrap();
    assert_eq!(p.len(), 101);
    assert_eq!(p[100], "last");
}

#[test]
fn pat_sent_as_basic_and_errors_are_clear() {
    let (mut s, be, repo) = setup();
    // base64(":secret-pat")
    s.mock("GET", path(&format!("{R}/pullrequests/1")))
        .match_header("authorization", "Basic OnNlY3JldC1wYXQ=")
        .with_body(
            r#"{"pullRequestId":1,"title":"T","status":"active","sourceRefName":"refs/heads/f",
                "targetRefName":"refs/heads/main","createdBy":{"id":"u","displayName":"Ann"},
                "reviewers":[{"id":"r","displayName":"Bob","vote":-5,"isRequired":true}]}"#,
        )
        .create();
    let pr = be.get_pull_request(&repo, 1).unwrap();
    assert_eq!(pr.source_branch, "f");
    assert_eq!(pr.reviewers[0].vote, Vote::WaitingForAuthor);
    assert_eq!(
        pr.web_url,
        format!("{}/org/My%20Proj/_git/repo/pullrequest/1", s.url())
    );

    s.mock("GET", path(&format!("{R}/pullrequests/2"))).with_status(401).create();
    s.mock("GET", path(&format!("{R}/pullrequests/3"))).with_status(403).create();
    s.mock("GET", path(&format!("{R}/pullrequests/4")))
        .with_status(203)
        .with_header("content-type", "text/html")
        .with_body("<html>Sign in</html>")
        .create();
    for (id, needle) in [(2, "401"), (3, "403"), (4, "sign-in")] {
        let e = be.get_pull_request(&repo, id).unwrap_err().to_string();
        assert!(e.contains(needle), "{e}");
        assert!(!e.contains("secret-pat"));
    }
}

#[test]
fn revision_and_changes() {
    let (mut s, be, repo) = setup();
    s.mock("GET", path(&format!("{R}/pullrequests/1/iterations")))
        .with_body(
            r#"{"value":[{"id":1},{"id":2,"sourceRefCommit":{"commitId":"s"},
                "targetRefCommit":{"commitId":"t"},"commonRefCommit":{"commitId":"b"}}]}"#,
        )
        .create();
    s.mock("GET", path(&format!("{R}/pullrequests/1/iterations/2/changes")))
        .with_body(
            r#"{"changeEntries":[
              {"changeTrackingId":1,"changeType":"add","item":{"path":"/a.rs"}},
              {"changeTrackingId":2,"changeType":"edit, rename","item":{"path":"/n.rs"},"originalPath":"/o.rs"},
              {"changeTrackingId":3,"changeType":"delete","item":{"path":"/d.rs"}},
              {"changeType":"edit","item":{"path":"/dir","isFolder":true}}]}"#,
        )
        .create();
    let rev = be.latest_revision(&repo, 1).unwrap();
    assert_eq!(
        rev,
        Revision { iteration: 2, source_commit: "s".into(), target_commit: "t".into(), base_commit: "b".into() }
    );
    let f = be.changed_files(&repo, 1, &rev).unwrap();
    assert_eq!(f.len(), 3);
    assert_eq!(f[0].kind, ChangeKind::Add);
    assert_eq!((f[1].kind, f[1].old_path.as_deref()), (ChangeKind::Rename, Some("o.rs")));
    assert_eq!(f[1].change_tracking_id, Some(2));
    assert_eq!(f[2].kind, ChangeKind::Delete);
}

#[test]
fn file_content_variants() {
    let (mut s, be, repo) = setup();
    let items = path(&format!("{R}/items"));
    s.mock("GET", items.clone())
        .match_query(Matcher::Regex("path=%2Fsrc%2Fa\\+b\\.rs".into()))
        .with_body("hello")
        .create();
    s.mock("GET", items.clone())
        .match_query(Matcher::Regex("bin".into()))
        .with_body(&[0u8, 1, 2][..])
        .create();
    s.mock("GET", items).with_status(404).with_body("{}").create();
    assert_eq!(be.file_content(&repo, "src/a b.rs", "c").unwrap(), Blob::Text("hello".into()));
    assert_eq!(be.file_content(&repo, "bin", "c").unwrap(), Blob::Binary);
    assert_eq!(be.file_content(&repo, "nope", "c").unwrap(), Blob::Missing);
}

#[test]
fn threads_skip_deleted_and_system() {
    let (mut s, be, repo) = setup();
    s.mock("GET", path(&format!("{R}/pullrequests/1/iterations")))
        .with_body(r#"{"value":[{"id":2,"sourceRefCommit":{"commitId":"s"},"targetRefCommit":{"commitId":"t"},"commonRefCommit":{"commitId":"b"}}]}"#)
        .create();
    s.mock("GET", path(&format!("{R}/pullrequests/1/threads")))
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("$baseIteration".into(), "0".into()),
            Matcher::UrlEncoded("$iteration".into(), "2".into()),
        ]))
        .with_body(
            r#"{"value":[
            {"id":1,"status":"active","threadContext":{"filePath":"/a.rs","rightFileStart":{"line":3,"offset":1}},
             "comments":[{"id":1,"commentType":"text","content":"hi","author":{"displayName":"A"}}]},
            {"id":2,"status":"fixed","threadContext":{"filePath":"/b.rs","leftFileStart":{"line":7,"offset":1}},
             "comments":[{"id":1,"commentType":"text","content":"old"}]},
            {"id":3,"isDeleted":true,"comments":[{"id":1,"content":"x"}]},
            {"id":4,"comments":[{"id":1,"commentType":"system","content":"voted"}]},
            {"id":5,"comments":[{"id":1,"commentType":"text","content":"general"}]}]}"#,
        )
        .create();
    let t = be.threads(&repo, 1).unwrap();
    assert_eq!(t.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2, 5]);
    assert_eq!(t[0].anchor, Some(Anchor { path: "a.rs".into(), side: Side::Right, line: 3 }));
    assert_eq!(t[1].anchor, Some(Anchor { path: "b.rs".into(), side: Side::Left, line: 7 }));
    assert!(t[1].status.is_resolved());
    assert!(t[2].anchor.is_none());
    assert_eq!(t[2].status, ThreadStatus::Unknown);
}

#[test]
fn create_thread_sets_merge_base_comparison_and_tracked_path() {
    let (mut s, be, repo) = setup();
    let m = s
        .mock("POST", path(&format!("{R}/pullrequests/1/threads")))
        .match_body(Matcher::PartialJson(serde_json::json!({
            "threadContext": {"filePath": "/new.rs", "leftFileStart": {"line": 4}},
            "pullRequestThreadContext": {
                "changeTrackingId": 9,
                "iterationContext": {"firstComparingIteration": 2, "secondComparingIteration": 2}
            }
        })))
        .with_body("{}")
        .create();
    let file = ChangedFile {
        path: "new.rs".into(),
        old_path: Some("old.rs".into()),
        kind: ChangeKind::Rename,
        change_tracking_id: Some(9),
    };
    let anchor = Anchor { path: "old.rs".into(), side: Side::Left, line: 4 };
    let rev = Revision { iteration: 2, ..Default::default() };
    be.create_thread(&repo, 1, "text", Some((&anchor, &file)), &rev).unwrap();
    m.assert();
}

#[test]
fn vote_resolves_identity() {
    let (mut s, be, repo) = setup();
    s.mock("GET", path("/org/_apis/connectionData"))
        .with_body(r#"{"authenticatedUser":{"id":"me-id"}}"#)
        .create();
    let m = s
        .mock("PUT", path(&format!("{R}/pullrequests/1/reviewers/me-id")))
        .match_body(Matcher::Json(serde_json::json!({"vote": 10})))
        .with_body("{}")
        .create();
    be.vote(&repo, 1, Vote::Approved).unwrap();
    m.assert();
}

#[test]
fn checks_combine_statuses_and_policies() {
    let (mut s, be, repo) = setup();
    s.mock("GET", path(&format!("{R}/pullrequests/1/statuses")))
        .with_body(r#"{"value":[{"state":"failed","context":{"genre":"ci","name":"build"}}]}"#)
        .create();
    s.mock("GET", path(&format!("{R}/pullrequests/1")))
        .with_body(r#"{"repository":{"project":{"id":"pid"}}}"#)
        .create();
    s.mock("GET", path("/org/My%20Proj/_apis/policy/evaluations"))
        .match_query(Matcher::Regex("artifactId=vstfs".into()))
        .with_body(
            r#"{"value":[{"status":"approved","configuration":{"isBlocking":true,
                "type":{"displayName":"Minimum reviewers"}}}]}"#,
        )
        .create();
    let c = be.checks(&repo, 1).unwrap();
    assert_eq!((c[0].name.as_str(), c[0].state), ("ci/build", CheckState::Failed));
    assert_eq!((c[1].name.as_str(), c[1].state, c[1].blocking), ("Minimum reviewers", CheckState::Succeeded, true));
}

#[test]
fn commits_follow_continuation_token() {
    let (mut s, be, repo) = setup();
    let p = path(&format!("{R}/pullrequests/1/commits"));
    s.mock("GET", p.clone())
        .match_query(Matcher::Regex("continuationToken=tok".into()))
        .with_body(r#"{"value":[{"commitId":"b"}]}"#)
        .create();
    s.mock("GET", p)
        .with_header("x-ms-continuationtoken", "tok")
        .with_body(r#"{"value":[{"commitId":"a","comment":"m","author":{"name":"N","date":"d"}}]}"#)
        .create();
    let c = be.commits(&repo, 1).unwrap();
    assert_eq!(c.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
}

#[test]
fn iteration_changes_follow_next_skip_even_for_a_short_page() {
    let (mut s, be, repo) = setup();
    let p = path(&format!("{R}/pullrequests/1/iterations/2/changes"));
    let first = s.mock("GET", p.clone())
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("$skip".into(), "0".into()),
            Matcher::UrlEncoded("$compareTo".into(), "0".into()),
        ]))
        .with_body(r#"{"changeEntries":[{"changeType":"add","item":{"path":"/a"}}],"nextSkip":17}"#)
        .create();
    let second = s.mock("GET", p)
        .match_query(Matcher::UrlEncoded("$skip".into(), "17".into()))
        .with_body(r#"{"changeEntries":[{"changeType":"edit","item":{"path":"/b"}}],"nextSkip":0}"#)
        .create();
    let files = be.changed_files(&repo, 1, &Revision { iteration: 2, ..Default::default() }).unwrap();
    assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    first.assert();
    second.assert();
}

#[test]
fn commit_changes_use_unprefixed_paging_parameters() {
    let (mut s, be, repo) = setup();
    s.mock("GET", path(&format!("{R}/commits/head")))
        .with_body(r#"{"parents":["base"]}"#).create();
    let p = path(&format!("{R}/commits/head/changes"));
    let entries = (0..100).map(|i| serde_json::json!({"changeType":"edit","item":{"path":format!("/f{i}")}})).collect::<Vec<_>>();
    s.mock("GET", p.clone())
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("top".into(), "100".into()),
            Matcher::UrlEncoded("skip".into(), "0".into()),
        ]))
        .with_body(serde_json::json!({"changes":entries}).to_string()).create();
    let last = s.mock("GET", p)
        .match_query(Matcher::UrlEncoded("skip".into(), "100".into()))
        .with_body(r#"{"changes":[{"changeType":"add","item":{"path":"/last"}}]}"#).create();
    let changes = be.commit_changes(&repo, "head").unwrap();
    assert_eq!(changes.parent.as_deref(), Some("base"));
    assert_eq!(changes.files.len(), 101);
    last.assert();
}

#[test]
fn credentials_are_not_reflected_in_errors_or_redirected_requests() {
    let (mut s, be, repo) = setup();
    s.mock("GET", path(&format!("{R}/pullrequests/1")))
        .with_status(500).with_body(r#"{"message":"secret-pat OnNlY3JldC1wYXQ="}"#).create();
    let error = format!("{:#}", be.get_pull_request(&repo, 1).unwrap_err());
    assert!(error.contains("500"));
    assert!(!error.contains("secret-pat"));
    assert!(!error.contains("OnNlY3JldC1wYXQ="));
    let target = s.mock("GET", path("/redirect-target")).expect(0).create();
    s.mock("GET", path(&format!("{R}/pullrequests/2")))
        .with_status(302).with_header("location", &format!("{}/redirect-target", s.url())).create();
    assert!(be.get_pull_request(&repo, 2).is_err());
    target.assert();
}

#[test]
fn rejects_unsafe_roots_and_incomplete_revisions() {
    for root in ["data:text/plain,x", "ftp://example.com", "http://example.com", "https://user:token@example.com"] {
        assert!(AdoBackend::new(root, "https://example.com", Auth::Pat("t".into())).is_err());
    }
    let (mut s, be, repo) = setup();
    s.mock("GET", path(&format!("{R}/pullrequests/1/iterations")))
        .with_body(r#"{"value":[{"id":2,"sourceRefCommit":{"commitId":"head"}}]}"#).create();
    assert!(be.latest_revision(&repo, 1).is_err());
}

#[test]
fn pagination_rejects_repeated_tokens() {
    let (mut s, be, _) = setup();
    s.mock("GET", path("/org/_apis/projects"))
        .with_header("x-ms-continuationtoken", "same")
        .with_body(r#"{"value":[{"name":"p"}]}"#)
        .expect(2).create();
    assert!(be.list_projects("org").unwrap_err().to_string().contains("repeated"));
}

#[test]
fn inline_comments_reject_invalid_anchors_before_sending() {
    let (_, be, repo) = setup();
    let file = ChangedFile { path: "a".into(), change_tracking_id: Some(1), ..Default::default() };
    let rev = Revision { iteration: 1, ..Default::default() };
    let anchor = Anchor { path: "b".into(), side: Side::Right, line: 1 };
    assert!(be.create_thread(&repo, 1, "x", Some((&anchor, &file)), &rev).is_err());
    let anchor = Anchor { path: "a".into(), side: Side::Right, line: 0 };
    assert!(be.create_thread(&repo, 1, "x", Some((&anchor, &file)), &rev).is_err());
}

#[test]
fn vote_warns_if_the_pr_changes_during_submission() {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::time::{Duration, Instant};
    use lazyado::ui::{App, Opts};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn wait(app: &mut App, predicate: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !predicate(app) {
            assert!(Instant::now() < deadline, "timed out waiting for mocked vote");
            app.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let (mut s, be, _) = setup();
    let voted = Arc::new(AtomicBool::new(false));
    let flag = voted.clone();
    s.mock("GET", path(&format!("{R}/pullrequests/1/iterations")))
        .with_body_from_request(move |_| {
            let (id, head) = if flag.load(Ordering::SeqCst) { (2, "new") } else { (1, "old") };
            serde_json::json!({"value":[{
                "id":id, "sourceRefCommit":{"commitId":head},
                "targetRefCommit":{"commitId":"target"}, "commonRefCommit":{"commitId":"base"}
            }]}).to_string().into()
        }).create();
    s.mock("GET", path(&format!("{R}/pullrequests/1")))
        .with_body(r#"{"pullRequestId":1,"title":"Review","status":"active"}"#).create();
    for suffix in ["commits", "statuses", "threads"] {
        s.mock("GET", path(&format!("{R}/pullrequests/1/{suffix}")))
            .with_body(r#"{"value":[]}"#).create();
    }
    for iteration in [1, 2] {
        s.mock("GET", path(&format!("{R}/pullrequests/1/iterations/{iteration}/changes")))
            .with_body(r#"{"changeEntries":[],"nextSkip":0}"#).create();
    }
    s.mock("GET", path("/org/_apis/connectionData"))
        .with_body(r#"{"authenticatedUser":{"id":"me"}}"#).create();
    let flag = voted.clone();
    s.mock("PUT", path(&format!("{R}/pullrequests/1/reviewers/me")))
        .with_body_from_request(move |_| {
            flag.store(true, Ordering::SeqCst);
            b"{}".to_vec()
        }).create();
    let mut app = App::new(Arc::new(be), Opts {
        org: Some("org".into()), project: Some("My Proj".into()),
        repo: Some("repo".into()), pr: Some(1), ..Default::default()
    });
    wait(&mut app, |a| a.review().is_some_and(|r| r.rev.ready().is_some()));
    for key in [KeyCode::Char('v'), KeyCode::Enter, KeyCode::Char('y')] {
        app.on_key(KeyEvent::new(key, KeyModifiers::NONE));
    }
    wait(&mut app, |a| a.msg.as_ref().is_some_and(|m| m.text.contains("Vote was recorded")));
    assert!(voted.load(Ordering::SeqCst));
    wait(&mut app, |a| a.review().is_some_and(|r|
        r.rev.ready().is_some_and(|v| v.source_commit == "new")));
    assert!(app.msg.as_ref().unwrap().text.contains("Vote was recorded"));
}
