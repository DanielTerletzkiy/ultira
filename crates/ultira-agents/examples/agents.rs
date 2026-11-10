//! Lists running agents: `cargo run -p ultira-agents --example agents`.
fn main() {
    let agents = ultira_agents::Agents::detect();
    for a in agents.list(std::time::Duration::from_secs(600)) {
        println!("{:<10} {:<9} {:<14} {:<45} {}", a.tool.name(), a.state.label(), a.issue_key().unwrap_or_default(), a.title(), a.cwd.display());
    }
}
