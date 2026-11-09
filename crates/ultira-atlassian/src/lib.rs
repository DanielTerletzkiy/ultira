//! Atlassian Cloud clients. Credentials: site + email in Ultira's config file, API token in the OS keychain.

mod config;
mod jira;

pub use config::{Config, JiraConfig, delete_token, load_token, store_token};
pub use jira::{
    Comment, Issue, IssueQuery, IssueSummary, Jira, Status, StatusCategory, Transition, User, issue_from_json,
};
