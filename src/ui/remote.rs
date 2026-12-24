use std::path::Path;
use std::process::Command;

use crate::model::RepoRef;

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%' && i + 2 < b.len())
            .then(|| std::str::from_utf8(&b[i + 1..i + 3]).ok())
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn repo_ref(org: &str, project: &str, repo: &str) -> RepoRef {
    RepoRef {
        org: decode(org),
        project: decode(project),
        repo: decode(repo.trim_end_matches(".git")),
    }
}

/// Parse an Azure Repos clone URL (https, ssh, or legacy visualstudio.com).
pub fn parse_remote(url: &str) -> Option<RepoRef> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("git@ssh.dev.azure.com:v3/") {
        let p: Vec<&str> = rest.split('/').collect();
        return (p.len() >= 3).then(|| repo_ref(p[0], p[1], p[2]));
    }
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    let segs: Vec<&str> = u.path_segments()?.collect();
    if host == "ssh.dev.azure.com" {
        return (segs.len() >= 4 && segs[0] == "v3").then(|| repo_ref(segs[1], segs[2], segs[3]));
    }
    let git = segs.iter().position(|s| *s == "_git")?;
    let repo = segs.get(git + 1)?;
    if host == "dev.azure.com" {
        let org = segs.first().filter(|_| git >= 1)?;
        let project = if git >= 2 { segs[git - 1] } else { repo };
        Some(repo_ref(org, project, repo))
    } else {
        let org = host.strip_suffix(".visualstudio.com")?;
        let project = if git >= 1 { segs[git - 1] } else { repo };
        Some(repo_ref(org, project, repo))
    }
}

/// Azure repository of the clone containing `dir`, from its remotes.
pub fn infer_repo(dir: &Path) -> Option<RepoRef> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "-v"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .find_map(parse_remote)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_azure_remotes() {
        let want = RepoRef {
            org: "org".into(),
            project: "My Proj".into(),
            repo: "repo".into(),
        };
        for u in [
            "https://org@dev.azure.com/org/My%20Proj/_git/repo",
            "git@ssh.dev.azure.com:v3/org/My%20Proj/repo",
            "https://org.visualstudio.com/My%20Proj/_git/repo.git",
        ] {
            assert_eq!(parse_remote(u).as_ref(), Some(&want), "{u}");
        }
        assert_eq!(parse_remote("https://github.com/a/b.git"), None);
    }
}
