//! Lists the spaces Ultira hides (archived, or quiet for the configured days) and what's left of
//! your watched tickets: `cargo run -p ultira-atlassian --example archived`.

fn main() {
    let config = ultira_atlassian::Config::load();
    let jira_config = config.jira.as_ref().expect("Jira isn't configured");
    let token = ultira_atlassian::load_token(jira_config).expect("no Jira token");
    let jira = ultira_atlassian::Jira::new(jira_config, &token);
    jira.set_dormant_days(config.dormant_days);
    for space in jira.hidden_spaces() {
        println!("hidden: {} {} ({})", space.key, space.name, space.last_activity.as_deref().unwrap_or("archived"));
    }
    for query in ultira_atlassian::IssueQuery::ALL {
        let shown = jira.search(query.jql(), 100).expect("search");
        let mut spaces: Vec<&str> = shown.iter().map(|i| i.key.split('-').next().unwrap_or_default()).collect();
        spaces.sort();
        spaces.dedup();
        println!("{}: {} tickets in {spaces:?}", query.label(), shown.len());
    }
}
