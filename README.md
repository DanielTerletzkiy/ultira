# Ultira

A native, Electron-free rewrite of [Ultira](https://github.com/DanielTerletzkiy/ultira): a JetBrains-Toolbox-style
hub for all your local projects, wired into Jira and Bitbucket. Rust + [GPUI](https://www.gpui.rs) via
[gpui-kit](https://gpui-kit.com). See [docs/framework-evaluation.md](docs/framework-evaluation.md) for why.

## Status — milestone 1: project hub

- Finds every git repo under `~/Projects`, `~/*Projects` (JetBrains defaults) and `~/code`-style folders.
- Shows branch, ticket key from the branch name, uncommitted changes and worktrees per project.
- Reads which IDE opened which project (JetBrains `recentProjects.xml`, VS Code / Cursor `state.vscdb`) and
  which IDEs are installed (Toolbox `state.json` + standard locations).
- Opens a project in the last-used IDE, or suggests the best installed one with a reason.
- Opens any branch in one click: reuses its worktree, switches a clean checkout, or creates a sibling
  worktree (`<repo>.worktrees/<branch>`) when you have local changes. Nothing is ever stashed or discarded.

## Milestone 2 (part 1): Jira

- **Settings → Jira Cloud**: site, email and an [API token](https://id.atlassian.com/manage-profile/security/api-tokens).
  The token lives in the OS keychain (service `ultira`); site/email in `~/Library/Application Support/ultira/config.json`.
- **Tickets**: Assigned / Recent / Reported / Watching, search, or type a key (`ABC-123`) to open any ticket.
- **Native ticket view**: descriptions and comments are Jira's ADF rendered natively (headings, marks, links, mentions,
  status lozenges, panels, lists, task lists, code, tables, expands, dates, attachments), status transitions, comments.
- **Ticket context** ("Work on this"): pinned in the title bar and remembered across restarts. Projects that already
  have a branch for the ticket move to the top; every project offers "Create branch" (`ABC-123-summary-slug` from the
  default branch, in a worktree when you have local changes) or "Open branch". The ticket view lists its local branches.

## Milestone 2 (part 2): pull requests

- **Pull Requests card** with three views: **Ticket** (PRs for the selected ticket), **Mine** (open PRs you authored)
  and **Reviewing** (open PRs waiting on you), with open / merged / declined counters, reviewers and approval state.
- **Ticket PRs** come from Jira's development panel (every PR Jira links, even in repos you haven't cloned) plus a
  search of your local repos that have a branch for the ticket. Works with just Jira connected.
- **Providers** (Settings): Bitbucket Cloud (Atlassian API token with Bitbucket scopes `read:pullrequest`,
  `read:repository`, `read:user`), Bitbucket Server / Data Center (HTTP access token; the host is detected from your
  remotes) and GitHub (reuses `gh auth token`, or a personal access token). All tokens live in the keychain.
- Repositories are taken from the scanned projects' `origin` remotes (scp, ssh, https and `/scm/` forms).

## Milestone 3: Discord look, Server tab, creating PRs

- **Discord-style UI**: server rail (Tickets, Projects, Pull Requests, Settings), channel-style sidebars, the ticket as
  a channel page (description and comments as messages, comment box at the bottom), a member-list-style details panel,
  and the user panel with your Jira presence.
- **Branches: Local / Server** in the ticket panel. Server lists the branches and commits Jira links to the ticket.
- **Create pull request** from any ticket branch (ticket panel, Projects → branches): pushes the branch if needed, then
  opens the PR on Bitbucket Cloud, Bitbucket Server or GitHub. "Open in browser" uses the provider's own form instead.
  Creating PRs needs write scope: `write:pullrequest` for Bitbucket Cloud, write permission on the HTTP access token.
- **Pull Requests view**: Opened by me / Waiting for my review / the ticket's PRs, with provider status.

## Run

```bash
cargo run -p ultira-app --release
```

Rust 1.99 is pinned in `rust-toolchain.toml`.

Render the window to a PNG without a display permission (dev aid). `ULTIRA_VIEW=tickets|settings` picks the view,
`ULTIRA_DEMO_ISSUE` fills Tickets from a raw Jira issue JSON instead of the network, `ULTIRA_CONTEXT=1` pins it:

```bash
ULTIRA_SCREENSHOT=/tmp/ultira.png ULTIRA_SIZE=1500x920 ULTIRA_VIEW=tickets \
  ULTIRA_SERVER=1 ULTIRA_DIALOG=1 \
  ULTIRA_DEMO_ISSUE=crates/ultira-atlassian/tests/fixtures/issue.json \
  cargo run -p ultira-app --features screenshot
```

## Layout

| Crate | Purpose |
|---|---|
| `ultira-git` | repo discovery, status, branches, worktrees, safe branch checkout (git CLI) |
| `ultira-ide` | installed IDEs, recent-project history, IDE suggestion, launching |
| `ultira-adf` | Atlassian Document Format → typed tree (renderer-neutral) |
| `ultira-atlassian` | Jira Cloud REST v3 client, config file, keychain tokens |
| `ultira-forge` | Bitbucket Cloud, Bitbucket Data Center and GitHub pull requests; remote URL parsing |
| `ultira-app` | GPUI desktop app |
