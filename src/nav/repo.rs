use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use super::NavError;
use crate::model::RepoRef;

fn git(dir: &Path, args: &[&str]) -> Result<String, NavError> {
    let bytes = git_bytes(dir, args)?;
    String::from_utf8(bytes)
        .map(|s| s.trim().to_string())
        .map_err(|_| NavError::Other("Git returned a non-UTF-8 path.".into()))
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, NavError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| NavError::Other(format!("Cannot run git: {e}")))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(NavError::Other(format!(
            "git {} failed; the requested objects must be available locally",
            args.first().copied().unwrap_or(""),
        )))
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse an Azure Repos remote URL into (org, project, repo).
fn parse_remote(url: &str) -> Option<(String, String, String)> {
    let url = url.trim();
    let (host, path) = if let Some((_, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        (host.split(':').next()?.to_string(), path.to_string())
    } else {
        let (authority, path) = url.split_once(':')?;
        (authority.rsplit('@').next()?.to_string(), path.to_string())
    };
    let host = host.to_ascii_lowercase();
    let path = path.split(['?', '#']).next()?;
    let segs: Vec<String> = path
        .trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(percent_decode)
        .collect();

    if host == "ssh.dev.azure.com" || host == "vs-ssh.visualstudio.com" {
        return match segs.as_slice() {
            [v, org, project, repo] if v == "v3" => Some((org.clone(), project.clone(), repo.clone())),
            _ => None,
        };
    }
    let git_idx = segs.iter().position(|s| s == "_git")?;
    let repo = segs.get(git_idx + 1)?.trim_end_matches(".git").to_string();
    let mut before = &segs[..git_idx];
    let org = if host == "dev.azure.com" {
        let (org, rest) = before.split_first()?;
        before = rest;
        org.clone()
    } else {
        let org = host.strip_suffix(".visualstudio.com")?;
        if before.first().is_some_and(|s| s.eq_ignore_ascii_case("DefaultCollection")) {
            before = &before[1..];
        }
        org.to_string()
    };
    let project = before.first().cloned().unwrap_or_else(|| repo.clone());
    Some((org, project, repo))
}

fn matches(url: &str, repo: &RepoRef) -> bool {
    parse_remote(url).is_some_and(|(o, p, r)| {
        o.eq_ignore_ascii_case(&repo.org)
            && p.eq_ignore_ascii_case(&repo.project)
            && r.eq_ignore_ascii_case(&repo.repo)
    })
}

fn remote_urls(dir: &Path) -> Vec<String> {
    git(dir, &["config", "--get-regexp", r"^remote\..*\.url$"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(_, u)| u.to_string()))
        .collect()
}

/// Find a clone whose Azure Repos remote matches `repo`: `explicit` if given, else the
/// repository containing the current directory.
pub fn find_checkout(repo: &RepoRef, explicit: Option<&Path>) -> Result<PathBuf, NavError> {
    let no_checkout = || NavError::NoCheckout(format!("{}/{}/{}", repo.org, repo.project, repo.repo));
    if let Some(p) = explicit {
        let top = git(p, &["rev-parse", "--show-toplevel"]).map_err(|_| no_checkout())?;
        let top = PathBuf::from(top);
        return if remote_urls(&top).iter().any(|u| matches(u, repo)) {
            Ok(top)
        } else {
            Err(no_checkout())
        };
    }
    let cwd = std::env::current_dir().map_err(|e| NavError::Other(e.to_string()))?;
    let top = git(&cwd, &["rev-parse", "--show-toplevel"]).map_err(|_| no_checkout())?;
    let top = PathBuf::from(top);
    if remote_urls(&top).iter().any(|u| matches(u, repo)) {
        Ok(top)
    } else {
        Err(no_checkout())
    }
}

fn cache_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = env("XDG_CACHE_HOME")
        .or_else(|| env("LOCALAPPDATA"))
        .or_else(|| {
            env("HOME").map(|h| {
                if cfg!(target_os = "macos") { h.join("Library/Caches") } else { h.join(".cache") }
            })
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("lazyado").join("worktrees")
}

/// The full id of `commit`, which must already be in the clone (the app never fetches).
pub fn resolve(checkout: &Path, commit: &str) -> Result<String, NavError> {
    if !(7..=64).contains(&commit.len()) || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(NavError::Other(format!("Invalid commit id: {commit}")));
    }
    let spec = format!("{commit}^{{commit}}");
    git(checkout, &["rev-parse", "--verify", &spec]).map_err(|_| {
        let short = &commit[..commit.len().min(8)];
        NavError::Other(format!("Commit {short} is not in your clone. Run `git fetch` in it and retry."))
    })
}

/// (blob id, path) of every regular file at `commit`; symlinks and submodules are excluded.
pub fn tree(checkout: &Path, commit: &str) -> Result<Vec<(String, String)>, NavError> {
    let resolved = resolve(checkout, commit)?;
    let tree = git_bytes(checkout, &["ls-tree", "-r", "-z", "--full-tree", &resolved])?;
    let mut out = Vec::new();
    for record in tree.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let record = std::str::from_utf8(record)
            .map_err(|_| NavError::Other("Navigation requires UTF-8 repository paths.".into()))?;
        let (meta, path) = record.split_once('\t')
            .ok_or_else(|| NavError::Other("Invalid Git tree entry.".into()))?;
        let mut fields = meta.split_whitespace();
        let mode = fields.next().unwrap_or("");
        let kind = fields.next().unwrap_or("");
        let oid = fields.next().unwrap_or("");
        if matches!(mode, "100644" | "100755") && kind == "blob" {
            out.push((oid.to_string(), path.to_string()));
        }
    }
    Ok(out)
}

/// Raw contents of the blobs (no filters), in order, through a single `git cat-file`.
pub fn read_blobs(checkout: &Path, oids: &[&str]) -> Result<Vec<Vec<u8>>, NavError> {
    let io = |e: std::io::Error| NavError::Other(format!("Cannot read from git: {e}"));
    let mut child = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(["cat-file", "--batch"])
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(io)?;
    let mut stdin = child.stdin.take().expect("piped");
    let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
    let result = std::thread::scope(|s| {
        // written from another thread: git blocks on a full output pipe
        s.spawn(move || {
            for oid in oids {
                if writeln!(stdin, "{oid}").is_err() {
                    break;
                }
            }
        });
        let mut out = Vec::with_capacity(oids.len());
        let mut header = String::new();
        for _ in oids {
            header.clear();
            stdout.read_line(&mut header).map_err(io)?;
            let size: usize = header
                .split_whitespace()
                .nth(2)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| NavError::Other("A file is missing from the clone; run `git fetch`.".into()))?;
            let mut bytes = vec![0; size + 1];
            stdout.read_exact(&mut bytes).map_err(io)?;
            bytes.pop();
            out.push(bytes);
        }
        Ok(out)
    });
    drop(stdout);
    let _ = child.wait();
    result
}

/// A text file as of `commit`.
pub fn read_file(checkout: &Path, commit: &str, path: &str) -> Option<String> {
    let spec = format!("{commit}:{path}");
    String::from_utf8(git_bytes(checkout, &["cat-file", "blob", &spec]).ok()?).ok()
}

/// Export Git blobs into an isolated snapshot without checkout hooks, filters,
/// symlinks, fetching, or changes to the original repository. One per commit, reused.
pub fn worktree_at(checkout: &Path, commit: &str) -> Result<PathBuf, NavError> {
    worktree_in(&cache_dir(), checkout, commit)
}

fn worktree_in(cache: &Path, checkout: &Path, commit: &str) -> Result<PathBuf, NavError> {
    const KEEP: usize = 3;
    let checkout = checkout.canonicalize().map_err(|e| NavError::Other(e.to_string()))?;
    let resolved = resolve(&checkout, commit)?;
    let done = cache.join(format!("commit-{resolved}"));
    if done.is_dir() {
        return Ok(done);
    }
    let entries = tree(&checkout, &resolved)?;
    std::fs::create_dir_all(cache).map_err(|e| NavError::Other(e.to_string()))?;
    let dest = tempfile::Builder::new().prefix("partial-").tempdir_in(cache)
        .map_err(|e| NavError::Other(e.to_string()))?;
    let oids: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    for ((_, path), bytes) in entries.iter().zip(read_blobs(&checkout, &oids)?) {
        let rel = Path::new(path);
        if rel.components().any(|c| !matches!(c, Component::Normal(_)))
            || rel.components().any(|c| c.as_os_str().as_encoded_bytes().eq_ignore_ascii_case(b".git"))
        {
            return Err(NavError::Other("Unsafe repository path.".into()));
        }
        let target = dest.path().join(rel);
        std::fs::create_dir_all(target.parent().unwrap())
            .and_then(|_| std::fs::OpenOptions::new().write(true).create_new(true).open(target))
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| NavError::Other(e.to_string()))?;
    }
    prune(cache, KEEP - 1);
    let partial = dest.keep();
    std::fs::rename(&partial, &done).map_err(|e| NavError::Other(e.to_string()))?;
    Ok(done)
}

/// Delete all but the `keep` newest snapshots.
fn prune(cache: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(cache) else { return };
    let mut old: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("commit-"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    old.sort();
    for (_, path) in old.iter().take(old.len().saturating_sub(keep)) {
        let _ = std::fs::remove_dir_all(path);
    }
}

const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "break", "case", "catch", "char", "class", "const", "continue",
    "def", "default", "defer", "do", "double", "else", "enum", "except", "export", "extends", "extern",
    "false", "final", "finally", "float", "fn", "for", "from", "func", "go", "if", "impl", "import",
    "in", "int", "interface", "is", "let", "long", "match", "mod", "mut", "namespace", "new", "nil",
    "null", "package", "private", "protected", "pub", "public", "return", "self", "Self", "static",
    "string", "struct", "super", "switch", "this", "throw", "throws", "true", "try", "type", "typeof",
    "union", "unsafe", "use", "using", "var", "virtual", "void", "while", "with", "yield", "None",
    "True", "False", "and", "or", "not", "pass", "lambda", "raise", "elif", "bool", "dyn", "ref",
    "where", "loop", "crate", "trait", "undefined", "delete", "readonly", "override",
];

/// Literal text search of the files at `commit`: smart-case, or exact whole words.
/// `pathspecs` limits the files searched.
pub fn search(checkout: &Path, commit: &str, query: &str, word: bool, pathspecs: &[String]) -> Result<Vec<super::SearchHit>, NavError> {
    const MAX_HITS: usize = 500;
    const MAX_LINE_CHARS: usize = 300;
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = resolve(checkout, commit)?;
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(checkout).args(["--no-pager", "grep", "--no-textconv", "-I", "-n", "-z", "-F"]);
    if word {
        cmd.arg("-w");
    } else if !query.chars().any(char::is_uppercase) {
        cmd.arg("-i");
    }
    let prefix = format!("{resolved}:");
    let out = cmd
        .arg("-e")
        .arg(query)
        .arg(&resolved)
        .arg("--")
        .args(pathspecs)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| NavError::Other(format!("Cannot run git: {e}")))?;
    match out.status.code() {
        Some(0) => {}
        Some(1) => return Ok(Vec::new()),
        _ => return Err(NavError::Other("git grep failed.".into())),
    }
    let mut hits = Vec::new();
    for record in out.stdout.split(|&b| b == b'\n') {
        let mut fields = record.splitn(3, |&b| b == 0);
        let (Some(path), Some(line), Some(text)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let Ok(line) = std::str::from_utf8(line).unwrap_or("").parse::<u32>() else { continue };
        let text = String::from_utf8_lossy(text);
        let path = String::from_utf8_lossy(path);
        hits.push(super::SearchHit {
            path: path.strip_prefix(&prefix).unwrap_or(&path).to_string(),
            line,
            text: text.trim_end_matches('\r').chars().take(MAX_LINE_CHARS).collect(),
        });
        if hits.len() >= MAX_HITS {
            break;
        }
    }
    Ok(hits)
}

/// Identifiers in a source line as (0-based character column, text), keywords excluded.
pub fn identifiers(line: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut start = 0u32;
    let mut flush = |cur: &mut String, start: u32| {
        let first = cur.chars().next();
        if first.is_some_and(|c| !c.is_ascii_digit()) && !KEYWORDS.contains(&cur.as_str()) {
            out.push((start, std::mem::take(cur)));
        }
        cur.clear();
    };
    for (n, c) in line.chars().enumerate() {
        if c.is_alphanumeric() || c == '_' || c == '$' {
            if cur.is_empty() {
                start = n as u32;
            }
            cur.push(c);
        } else {
            flush(&mut cur, start);
        }
    }
    flush(&mut cur, start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(o: &str, p: &str, n: &str) -> RepoRef {
        RepoRef { org: o.into(), project: p.into(), repo: n.into() }
    }

    #[test]
    fn remote_forms() {
        let want = r("Org", "My Proj", "Repo");
        for u in [
            "https://dev.azure.com/org/My%20Proj/_git/repo",
            "https://user@dev.azure.com/ORG/My%20Proj/_git/REPO",
            "git@ssh.dev.azure.com:v3/org/My%20Proj/repo",
            "ssh://git@ssh.dev.azure.com/v3/org/My Proj/repo",
            "https://org.visualstudio.com/My%20Proj/_git/repo",
            "https://org.visualstudio.com/DefaultCollection/My%20Proj/_git/repo",
            "org@vs-ssh.visualstudio.com:v3/org/My%20Proj/repo",
        ] {
            assert!(matches(u, &want), "{u}");
        }
        assert!(!matches("https://github.com/org/proj/_git/repo", &want));
        assert!(!matches("https://dev.azure.com/org/other/_git/repo", &want));
        assert!(matches("https://dev.azure.com/o/_git/p", &r("o", "p", "p")));
    }

    #[test]
    fn idents() {
        assert_eq!(
            identifiers("let é_x = foo(12, bar.baz);"),
            vec![(4, "é_x".into()), (10, "foo".into()), (18, "bar".into()), (22, "baz".into())]
        );
    }

    #[test]
    fn search_smart_case_and_binary() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/a.txt"), "Hello (x)\nhello (x)\n").unwrap();
        std::fs::write(d.path().join("bin.dat"), b"hello\0\x01").unwrap();
        run(d.path(), &["init", "-q"]);
        run(d.path(), &["add", "."]);
        run(d.path(), &["commit", "-qm", "one"]);
        let sha = git(d.path(), &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(d.path().join("sub/a.txt"), "dirty\n").unwrap();
        let find = |q, word| search(d.path(), &sha, q, word, &[]).unwrap();
        let all = find("hello (", false);
        assert_eq!(all.iter().map(|h| (h.path.as_str(), h.line)).collect::<Vec<_>>(), [("sub/a.txt", 1), ("sub/a.txt", 2)]);
        assert_eq!(all[0].text, "Hello (x)");
        assert_eq!(find("Hello", false).len(), 1);
        assert!(find("nothing", false).is_empty());
        assert!(find("hell", true).is_empty());
        assert!(search(d.path(), &sha, "hello", false, &["*.cs".into()]).unwrap().is_empty());
    }

    fn run(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    }

    #[test]
    fn explicit_checkout_and_worktree() {
        let repo = tempfile::tempdir().unwrap();
        let d = repo.path();
        run(d, &["init", "-q"]);
        run(d, &["remote", "add", "origin", "https://dev.azure.com/o/p/_git/r"]);
        std::fs::write(d.join("a.txt"), "one").unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-qm", "one"]);
        let sha = git(d, &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(d.join("a.txt"), "two").unwrap();
        run(d, &["commit", "-qam", "two"]);
        std::fs::write(d.join("dirty.txt"), "x").unwrap();

        let top = find_checkout(&r("o", "p", "r"), Some(&d.join("."))).unwrap();
        assert_eq!(top.canonicalize().unwrap(), d.canonicalize().unwrap());
        assert!(matches(&remote_urls(&top)[0], &r("O", "P", "R")));

        let cache = tempfile::tempdir().unwrap();
        let wt = worktree_in(cache.path(), d, &sha).unwrap();
        assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(worktree_in(cache.path(), d, &sha).unwrap().join("a.txt")).unwrap(), "one");
        assert!(find_checkout(&r("wrong", "p", "r"), Some(d)).is_err());
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "two");
        assert!(d.join("dirty.txt").exists());
        assert!(worktree_in(cache.path(), d, "zzzzzzz; rm").is_err());
    }

    #[test]
    fn snapshots_bypass_filters_and_do_not_register_worktrees() {
        let repo = tempfile::tempdir().unwrap();
        let d = repo.path();
        run(d, &["init", "-q"]);
        std::fs::write(d.join("a.txt"), "original\n").unwrap();
        std::fs::write(d.join(".gitattributes"), "*.txt filter=blocked\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", d.join("external")).unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-qm", "snapshot"]);
        run(d, &["config", "filter.blocked.smudge", "lazyado-nonexistent-filter"]);
        run(d, &["config", "filter.blocked.required", "true"]);
        let sha = git(d, &["rev-parse", "HEAD"]).unwrap();
        let before = git(d, &["worktree", "list", "--porcelain"]).unwrap();
        std::fs::write(d.join("a.txt"), "dirty\n").unwrap();
        let cache = tempfile::tempdir().unwrap();
        let snapshot = worktree_in(cache.path(), d, &sha).unwrap();
        assert_eq!(std::fs::read_to_string(snapshot.join("a.txt")).unwrap(), "original\n");
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "dirty\n");
        assert_eq!(git(d, &["worktree", "list", "--porcelain"]).unwrap(), before);
        assert!(!snapshot.join(".git").exists());
        assert!(!snapshot.join("external").exists());
    }
}
