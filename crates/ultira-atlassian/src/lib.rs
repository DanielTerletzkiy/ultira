//! Atlassian Cloud clients. Credentials: site + email in Ultira's config file, API token in the OS keychain.

mod config;
mod jira;

pub use config::{AgentPrefs, Config, JiraConfig, NotifyKinds, Opened, ProjectPrefs, StartPrefs, delete_secret, delete_token, load_secret, load_token, secret, store_secret, store_token};
pub use jira::{
    Comment, HiddenSpace, Issue, IssueQuery, IssueSummary, Jira, JiraError, Mention, Status, StatusCategory, TextHit, Transition, User, issue_from_json,
};
