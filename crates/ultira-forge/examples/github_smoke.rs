//! Read-only check of the GitHub client with the gh CLI login: `cargo run -p ultira-forge --example github_smoke`.
use ultira_forge::{GitHub, Query};

fn main() -> anyhow::Result<()> {
    let gh = GitHub::from_gh_cli().ok_or_else(|| anyhow::anyhow!("gh CLI not logged in"))?;
    println!("login: {}", gh.me()?);
    for query in [Query::Mine, Query::Reviewing] {
        let prs = gh.find(&query, &[])?;
        println!("{query:?}: {} open PRs", prs.len());
        if let Some(pr) = prs.first() {
            println!("  e.g. {} #{} {:?}", pr.repo, pr.number, pr.state);
        }
    }
    Ok(())
}
