//! Turns git remote URLs into provider + repository coordinates.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Provider {
    BitbucketCloud,
    BitbucketServer,
    GitHub,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::BitbucketCloud => "Bitbucket",
            Provider::BitbucketServer => "Bitbucket Server",
            Provider::GitHub => "GitHub",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoRef {
    pub provider: Provider,
    /// `bitbucket.org`, `github.com` or the Data Center host.
    pub host: String,
    /// Workspace, organisation/user, or Data Center project key (`~user` for personal repos).
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// Web page that opens the provider's "create pull request" form for `source` → `target`.
    pub fn compare_url(&self, source: &str, target: &str) -> String {
        match self.provider {
            Provider::BitbucketCloud => format!(
                "https://bitbucket.org/{}/{}/pull-requests/new?source={source}&dest={target}",
                self.owner, self.name
            ),
            Provider::GitHub => format!("https://github.com/{}/{}/compare/{target}...{source}?expand=1", self.owner, self.name),
            Provider::BitbucketServer => {
                let base = match self.owner.strip_prefix('~') {
                    Some(user) => format!("https://{}/users/{user}/repos/{}", self.host, self.name),
                    None => format!("https://{}/projects/{}/repos/{}", self.host, self.owner, self.name),
                };
                format!("{base}/pull-requests?create&sourceBranch=refs/heads/{source}&targetBranch=refs/heads/{target}")
            }
        }
    }

    /// Web page of pull request `number`.
    pub fn pr_url(&self, number: u64) -> String {
        match self.provider {
            Provider::BitbucketCloud => format!("https://bitbucket.org/{}/{}/pull-requests/{number}", self.owner, self.name),
            Provider::GitHub => format!("https://github.com/{}/{}/pull/{number}", self.owner, self.name),
            Provider::BitbucketServer => match self.owner.strip_prefix('~') {
                Some(user) => format!("https://{}/users/{user}/repos/{}/pull-requests/{number}", self.host, self.name),
                None => format!("https://{}/projects/{}/repos/{}/pull-requests/{number}", self.host, self.owner, self.name),
            },
        }
    }

    /// Parses `git@host:owner/repo.git`, `https://[user@]host/owner/repo(.git)`,
    /// `ssh://git@host:7999/project/repo.git` and Data Center's `https://host/scm/project/repo.git`.
    /// `server_host` is the configured Bitbucket Data Center host, if any.
    pub fn parse(url: &str, server_host: Option<&str>) -> Option<RepoRef> {
        let url = url.trim();
        let (host, path) = if let Some(rest) = url.split_once("://").map(|(_, r)| r) {
            // scheme://[user@]host[:port]/path
            let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
            let (authority, path) = rest.split_once('/')?;
            (authority.split(':').next()?, path)
        } else {
            // scp-like: [user@]host:path
            let rest = url.rsplit_once('@').map_or(url, |(_, r)| r);
            let (host, path) = rest.split_once(':')?;
            (host, path)
        };
        let host = host.to_lowercase();
        let path = path.trim_matches('/').trim_end_matches(".git");
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();

        let provider = match host.as_str() {
            "bitbucket.org" | "ssh.bitbucket.org" | "altssh.bitbucket.org" => Provider::BitbucketCloud,
            "github.com" | "ssh.github.com" => Provider::GitHub,
            h if Some(h) == server_host.map(str::to_lowercase).as_deref() || h.starts_with("bitbucket.") => {
                if parts.first() == Some(&"scm") {
                    parts.remove(0);
                }
                Provider::BitbucketServer
            }
            _ => return None,
        };
        let [owner, name] = parts[..] else { return None };
        let host = match provider {
            Provider::BitbucketCloud => "bitbucket.org".to_string(),
            Provider::GitHub => "github.com".to_string(),
            Provider::BitbucketServer => host,
        };
        Some(RepoRef { provider, host, owner: owner.to_string(), name: name.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Option<(Provider, String, String)> {
        RepoRef::parse(url, Some("bitbucket.check24.de")).map(|r| (r.provider, r.host.clone(), r.full_name()))
    }

    #[test]
    fn parses_every_remote_shape_in_use() {
        let cloud = Some((Provider::BitbucketCloud, "bitbucket.org".into(), "check24/registry".into()));
        assert_eq!(parse("git@bitbucket.org:check24/registry.git"), cloud);
        assert_eq!(parse("git@ssh.bitbucket.org:check24/registry.git"), cloud);
        assert_eq!(parse("https://me@bitbucket.org/check24/registry.git"), cloud);
        assert_eq!(parse("https://bitbucket.org/check24/registry"), cloud);

        let server = |p: &str| Some((Provider::BitbucketServer, "bitbucket.check24.de".into(), p.to_string()));
        assert_eq!(parse("ssh://git@bitbucket.check24.de:7999/vvthv/hhv-core.git"), server("vvthv/hhv-core"));
        assert_eq!(parse("git+ssh://git@bitbucket.check24.de:7999/vg/x.git"), server("vg/x"));
        assert_eq!(parse("ssh://git@bitbucket.check24.de:7999/~daniel.terletzkiy/dots.git"), server("~daniel.terletzkiy/dots"));
        assert_eq!(parse("https://me@bitbucket.check24.de/scm/vecms/site.git"), server("vecms/site"));

        let gh = Some((Provider::GitHub, "github.com".into(), "DanielTerletzkiy/ultira".into()));
        assert_eq!(parse("https://github.com/DanielTerletzkiy/ultira.git"), gh);
        assert_eq!(parse("git@github.com:DanielTerletzkiy/ultira.git"), gh);

        assert_eq!(parse("ssh://git@10.113.41.39/shared-admin/x.git"), None);
    }

    #[test]
    fn compare_urls() {
        let r = RepoRef::parse("git@github.com:o/r.git", None).unwrap();
        assert_eq!(r.compare_url("ABC-1-x", "main"), "https://github.com/o/r/compare/main...ABC-1-x?expand=1");
        let r = RepoRef::parse("ssh://git@bitbucket.check24.de:7999/~me/dots.git", None).unwrap();
        assert!(r.compare_url("b", "main").starts_with("https://bitbucket.check24.de/users/me/repos/dots/pull-requests?create"));
    }

    #[test]
    fn pr_urls() {
        let r = RepoRef::parse("git@bitbucket.org:acme/web-shop.git", None).unwrap();
        assert_eq!(r.pr_url(90), "https://bitbucket.org/acme/web-shop/pull-requests/90");
        let r = RepoRef::parse("git@github.com:o/r.git", None).unwrap();
        assert_eq!(r.pr_url(7), "https://github.com/o/r/pull/7");
        let r = RepoRef::parse("ssh://git@bitbucket.check24.de:7999/~me/dots.git", None).unwrap();
        assert_eq!(r.pr_url(3), "https://bitbucket.check24.de/users/me/repos/dots/pull-requests/3");
    }
}
