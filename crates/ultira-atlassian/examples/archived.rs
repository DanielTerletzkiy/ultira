//! Lists the archived spaces the configured Jira account can see, and which of your open
//! tickets they would hide: `cargo run -p ultira-atlassian --example archived`.

fn main() {
    let config = ultira_atlassian::Config::load();
    let jira_config = config.jira.as_ref().expect("Jira isn't configured");
    let token = ultira_atlassian::load_token(jira_config).expect("no Jira token");
    let jira = ultira_atlassian::Jira::new(jira_config, &token);
    let archived = jira.archived_projects();
    println!("archived spaces: {archived:?}");
    let shown = jira.search(ultira_atlassian::IssueQuery::Watching.jql(), 100).expect("search");
    let mut spaces: Vec<&str> = shown.iter().map(|i| i.key.split('-').next().unwrap_or_default()).collect();
    spaces.dedup();
    println!("watched tickets after filtering: {} in {spaces:?}", shown.len());
}
