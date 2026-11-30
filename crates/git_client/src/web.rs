//! Web pages of a repository on the forge that hosts its remote (GitHub,
//! GitLab, Bitbucket, Azure DevOps; other hosts are read like GitHub).

use anyhow::Result;
use git2::{BranchType, Repository};

use crate::{repo::default_remote, status, GitRepo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Forge {
    /// GitHub, and hosts with GitHub-like paths (Gitea, Forgejo…).
    GitHub,
    GitLab,
    Bitbucket,
    AzureDevOps,
}

/// A repository's home page on its forge.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WebRepo {
    /// `https://host/owner/repo`, no trailing slash.
    home: String,
    forge: Forge,
}

impl WebRepo {
    /// The forge page of remote `url` (`git@host:owner/repo.git`,
    /// `ssh://git@host:22/owner/repo`, `https://user@host/owner/repo.git`).
    /// `None` for local paths.
    fn parse(url: &str) -> Option<Self> {
        let url = url.trim().trim_end_matches('/');
        let url = url.strip_suffix(".git").unwrap_or(url);
        let (host, path) = if let Some(rest) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) {
            let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
            rest.split_once('/')?
        } else if let Some(rest) = url.strip_prefix("ssh://").or_else(|| url.strip_prefix("git://")) {
            let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
            let (host, path) = rest.split_once('/')?;
            (host.split(':').next()?, path)
        } else if let Some((user_host, path)) = url.split_once(':').filter(|(h, _)| !h.contains('/')) {
            // scp-like: git@github.com:owner/repo
            (user_host.rsplit_once('@').map_or(user_host, |(_, h)| h), path)
        } else {
            return None;
        };
        if host.is_empty() || path.is_empty() {
            return None;
        }
        // Azure DevOps over ssh: ssh.dev.azure.com:v3/org/project/repo.
        if host == "ssh.dev.azure.com" {
            let mut parts = path.trim_start_matches("v3/").splitn(3, '/');
            let (org, project, repo) = (parts.next()?, parts.next()?, parts.next()?);
            return Some(Self {
                home: format!("https://dev.azure.com/{org}/{project}/_git/{repo}"),
                forge: Forge::AzureDevOps,
            });
        }
        let forge = if host.contains("gitlab") {
            Forge::GitLab
        } else if host.contains("bitbucket") {
            Forge::Bitbucket
        } else if host == "dev.azure.com" || host.ends_with(".visualstudio.com") {
            Forge::AzureDevOps
        } else {
            Forge::GitHub
        };
        Some(Self {
            home: format!("https://{host}/{path}"),
            forge,
        })
    }

    fn commit(&self, sha: &str) -> String {
        let home = &self.home;
        match self.forge {
            Forge::GitHub | Forge::AzureDevOps => format!("{home}/commit/{sha}"),
            Forge::GitLab => format!("{home}/-/commit/{sha}"),
            Forge::Bitbucket => format!("{home}/commits/{sha}"),
        }
    }

    fn branch(&self, branch: &str) -> String {
        let home = &self.home;
        let branch = escape_branch(branch);
        match self.forge {
            Forge::GitHub => format!("{home}/tree/{branch}"),
            Forge::GitLab => format!("{home}/-/tree/{branch}"),
            Forge::Bitbucket => format!("{home}/src/{branch}"),
            Forge::AzureDevOps => format!("{home}?version=GB{branch}"),
        }
    }
}

/// A branch name as a URL path: the characters a ref may hold that a URL
/// would read otherwise are percent-encoded (`/` stays, forges expect it).
fn escape_branch(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    for ch in branch.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            '&' => out.push_str("%26"),
            '+' => out.push_str("%2B"),
            ' ' => out.push_str("%20"),
            _ => out.push(ch),
        }
    }
    out
}

/// Web page of commit `sha` for remote `url`. `None` for local paths.
pub fn commit_web_url(url: &str, sha: &str) -> Option<String> {
    WebRepo::parse(url).map(|w| w.commit(sha))
}

/// Web page of `branch` for remote `url`, or of the repository with no
/// branch. `None` for local paths.
pub fn branch_web_url(url: &str, branch: Option<&str>) -> Option<String> {
    let web = WebRepo::parse(url)?;
    Some(match branch {
        Some(b) => web.branch(b),
        None => web.home,
    })
}

impl GitRepo {
    /// Web page of the current branch on the remote it tracks; of the
    /// repository on the default remote (`origin`, else the first) when the
    /// branch tracks nothing or HEAD is detached. `None` without a remote
    /// hosted on the web.
    ///
    /// # Errors
    /// The repository or its configuration cannot be read.
    pub fn remote_web_url(&self) -> Result<Option<String>> {
        let repo = self.repo()?;
        let tracked = status::current_branch(&repo)?.and_then(|name| upstream_of(&repo, &name));
        let (remote, branch) = match tracked {
            Some((remote, branch)) => (remote, Some(branch)),
            None => match default_remote(&repo)? {
                Some(remote) => (remote, None),
                None => return Ok(None),
            },
        };
        let remote = repo.find_remote(&remote)?;
        Ok(remote.url().ok().and_then(|url| branch_web_url(url, branch.as_deref())))
    }
}

/// Remote and branch name on it that local branch `name` tracks.
fn upstream_of(repo: &Repository, name: &str) -> Option<(String, String)> {
    let upstream = repo.find_branch(name, BranchType::Local).ok()?.upstream().ok()?;
    let refname = upstream.get().name().ok()?.to_owned();
    let remote = repo.branch_remote_name(&refname).ok()?;
    let remote = remote.as_str().ok()?.to_owned();
    let branch = refname.strip_prefix(&format!("refs/remotes/{remote}/"))?.to_owned();
    Some((remote, branch))
}

#[cfg(test)]
mod tests {
    use super::{branch_web_url, commit_web_url};

    #[test]
    fn web_urls_of_common_remotes() {
        let sha = "abc123";
        assert_eq!(
            commit_web_url("git@github.com:me/proj.git", sha).as_deref(),
            Some("https://github.com/me/proj/commit/abc123")
        );
        assert_eq!(
            commit_web_url("https://github.com/me/proj", sha).as_deref(),
            Some("https://github.com/me/proj/commit/abc123")
        );
        assert_eq!(
            commit_web_url("https://user:tok@gitlab.example.com/grp/sub/proj.git", sha).as_deref(),
            Some("https://gitlab.example.com/grp/sub/proj/-/commit/abc123")
        );
        assert_eq!(
            commit_web_url("ssh://git@bitbucket.org:22/team/proj.git", sha).as_deref(),
            Some("https://bitbucket.org/team/proj/commits/abc123")
        );
        assert_eq!(
            commit_web_url("git@ssh.dev.azure.com:v3/org/proj/repo", sha).as_deref(),
            Some("https://dev.azure.com/org/proj/_git/repo/commit/abc123")
        );
        assert_eq!(commit_web_url("/srv/git/proj.git", sha), None);
        assert_eq!(commit_web_url("../remote.git", sha), None);
    }

    #[test]
    fn branch_pages_of_common_remotes() {
        let b = Some("feature/x#1");
        assert_eq!(
            branch_web_url("git@github.com:me/proj.git", b).as_deref(),
            Some("https://github.com/me/proj/tree/feature/x%231")
        );
        assert_eq!(
            branch_web_url("https://gitlab.com/grp/proj.git", b).as_deref(),
            Some("https://gitlab.com/grp/proj/-/tree/feature/x%231")
        );
        assert_eq!(
            branch_web_url("git@bitbucket.org:team/proj.git", b).as_deref(),
            Some("https://bitbucket.org/team/proj/src/feature/x%231")
        );
        assert_eq!(
            branch_web_url("git@ssh.dev.azure.com:v3/org/proj/repo", b).as_deref(),
            Some("https://dev.azure.com/org/proj/_git/repo?version=GBfeature/x%231")
        );
        assert_eq!(
            branch_web_url("https://org@dev.azure.com/org/proj/_git/repo", Some("main")).as_deref(),
            Some("https://dev.azure.com/org/proj/_git/repo?version=GBmain")
        );
        // No branch: the repository's home page.
        assert_eq!(
            branch_web_url("git@github.com:me/proj.git", None).as_deref(),
            Some("https://github.com/me/proj")
        );
        assert_eq!(branch_web_url("/srv/git/proj.git", None), None);
    }
}
