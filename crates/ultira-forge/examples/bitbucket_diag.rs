//! Read-only Bitbucket Cloud check using the saved login + keychain token and the local repos'
//! workspaces. Prints counts only: `cargo run -p ultira-forge --example bitbucket_diag -- <workspace/repo>…`
use ultira_atlassian::{Config, load_secret, secret};
use ultira_forge::{BitbucketCloud, Provider, Query, RepoRef};

fn main() -> anyhow::Result<()> {
    let config = Config::load();
    let login = config.bitbucket_cloud_login.ok_or_else(|| anyhow::anyhow!("no Bitbucket Cloud login"))?;
    let token = load_secret(&secret::bitbucket_cloud(&login)).ok_or_else(|| anyhow::anyhow!("no token in keychain"))?;
    let cloud = BitbucketCloud::new(&login, &token);
    println!("me: {}", cloud.me()?.1);
    let repos: Vec<RepoRef> = std::env::args()
        .skip(1)
        .map(|arg| {
            let (owner, name) = arg.split_once('/').map(|(o, n)| (o.to_string(), n.to_string())).unwrap_or((arg.clone(), String::new()));
            RepoRef { provider: Provider::BitbucketCloud, host: "bitbucket.org".into(), owner, name }
        })
        .collect();
    for query in [Query::Mine, Query::Reviewing] {
        match cloud.find(&query, &repos) {
            Ok(mut prs) => {
                println!("{query:?}: {} open", prs.len());
                for pr in prs.iter_mut().take(4) {
                    match cloud.enrich(pr) {
                        Ok(()) => println!(
                            "  #{} approvals={} changes={} pending={} tasks={:?} build={:?}",
                            pr.number,
                            pr.approvers().len(),
                            pr.changes_requested_by().len(),
                            pr.reviewers.len() - pr.approvers().len() - pr.changes_requested_by().len(),
                            pr.tasks.map(|t| (t.open, t.total)),
                            pr.build.map(|b| (b.state, b.passed, b.total)),
                        ),
                        Err(err) => println!("  #{} enrich error: {err:#}", pr.number),
                    }
                }
            }
            Err(err) => println!("{query:?} error: {err:#}"),
        }
    }
    Ok(())
}
