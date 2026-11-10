//! The tools Ultira offers agents. Read-only tools are marked so clients can auto-approve them;
//! writes go through the agent's own permission prompt.

use serde_json::{Value, json};

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// `(name, JSON type, description)` per argument.
    pub args: &'static [(&'static str, &'static str, &'static str)],
    pub required: &'static [&'static str],
    pub read_only: bool,
}

impl Tool {
    pub fn describe(&self) -> Value {
        let properties: serde_json::Map<String, Value> =
            self.args.iter().map(|(name, ty, description)| (name.to_string(), json!({ "type": ty, "description": description }))).collect();
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": { "type": "object", "properties": properties, "required": self.required },
            "annotations": { "readOnlyHint": self.read_only, "openWorldHint": !self.read_only },
        })
    }
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "current_context",
        description: "The ticket the developer has pinned as what they're working on right now (and the one open in Ultira), with status and linked pull requests.",
        args: &[],
        required: &[],
        read_only: true,
    },
    Tool {
        name: "get_ticket",
        description: "A Jira ticket as Markdown: summary, status, priority, parent, description (with checklists), linked pull requests with approvals/tasks/builds, and the latest comments.",
        args: &[("key", "string", "Issue key, e.g. FFMTF-2070")],
        required: &["key"],
        read_only: true,
    },
    Tool {
        name: "search_tickets",
        description: "Tickets from one of the developer's views (assigned, recent, reported, watching), optionally filtered by text, or by a JQL query.",
        args: &[
            ("view", "string", "assigned (default), recent, reported or watching"),
            ("text", "string", "Only tickets whose key or summary contains this"),
            ("jql", "string", "A JQL query instead of a view"),
        ],
        required: &[],
        read_only: true,
    },
    Tool {
        name: "ticket_prs",
        description: "Pull requests linked to a ticket (any state), with reviewers' verdicts, open tasks and build status.",
        args: &[("key", "string", "Issue key")],
        required: &["key"],
        read_only: true,
    },
    Tool {
        name: "my_prs",
        description: "Open pull requests the developer authored, with approvals, requested changes, tasks and builds.",
        args: &[],
        required: &[],
        read_only: true,
    },
    Tool {
        name: "review_queue",
        description: "Open pull requests waiting for the developer's review.",
        args: &[],
        required: &[],
        read_only: true,
    },
    Tool {
        name: "list_projects",
        description: "Local git projects Ultira knows (path, current branch, uncommitted files, worktrees), optionally filtered by name.",
        args: &[("text", "string", "Only projects whose name or path contains this")],
        required: &[],
        read_only: true,
    },
    Tool {
        name: "list_agents",
        description: "AI agent sessions running on this machine (and ones ended today): where they work, their state and what they left uncommitted.",
        args: &[],
        required: &[],
        read_only: true,
    },
    Tool {
        name: "comment_on_ticket",
        description: "Adds a comment to a Jira ticket as the developer. Only when the developer asked for it.",
        args: &[("key", "string", "Issue key"), ("text", "string", "Comment text (plain text, newlines kept)")],
        required: &["key", "text"],
        read_only: false,
    },
    Tool {
        name: "transition_ticket",
        description: "Moves a Jira ticket to another status (e.g. 'In Code Review'). Call without `to` to list the available transitions.",
        args: &[("key", "string", "Issue key"), ("to", "string", "Target status or transition name")],
        required: &["key"],
        read_only: false,
    },
    Tool {
        name: "create_pull_request",
        description: "Pushes a branch and opens a pull request on Bitbucket or GitHub for a local project. Only when the developer asked for it.",
        args: &[
            ("project", "string", "Project path (or name) as listed by list_projects"),
            ("branch", "string", "Source branch (default: the project's current branch)"),
            ("target", "string", "Target branch (default: the repository's default branch)"),
            ("title", "string", "Pull request title"),
            ("description", "string", "Pull request description"),
            ("draft", "boolean", "Open as draft"),
        ],
        required: &["project", "title"],
        read_only: false,
    },
];
