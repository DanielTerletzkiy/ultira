# Ultira Changelog

All notable changes are listed here. Versions follow [Semantic Versioning](https://semver.org).

## Unreleased

## 0.1.3 - 2026-12-07

### Added

- **Work time › Days**: each day's bar is a timeline from when you came, with the untracked gaps between stretches marked in amber. Hover a gap for when and how long; click it to count it as worked, or the clock at the end of the row to fill all of that day's gaps.
- Click a day's came/left time to correct it: `08:00` sets when you came and keeps the end (today keeps running), `08:00-17:30` sets both.
- New pull requests on Bitbucket get the repository's default reviewers, as the web UI adds them.

### Fixed

- Work time: a short sleep on the work network (lid closed for a meeting) or a moment without any network no longer splits the day.

## 0.1.2 - 2026-12-07

### Changed

- The macOS disk image shows an Applications shortcut next to Ultira: drag it there to install.

### Fixed

- Ultira started from the disk image, or from a download macOS runs in a temporary read-only place, says to move it to Applications first instead of failing to install an update.

## 0.1.1 - 2026-12-07

### Added

- **Settings › Version & updates**: shows the version you run and checks GitHub for a newer release, at launch and every 6 hours (switch off with "Check automatically"), or with Check now.
  - A new version shows a toast with Show; nothing is downloaded until you click **Download & install**.
  - The download is checked against the release's SHA-256 checksums, then replaces this copy: the `.app` bundle on macOS, the AppImage on Linux, `ultira.exe` on Windows. Restart now starts the new version.
  - Copies built from source don't replace themselves; they link to the release page instead.
  - **Release source**: take updates from your own fork (`owner/repo` or its GitHub URL) instead of the official repository; Official switches back. A fork offers any version other than yours, older ones too, so you can move to its builds and back on purpose. The fork's releases need the same file names and `SHA256SUMS.txt`, which its copy of the release workflow produces.

## 0.1.0 - 2026-12-07

The first release of the native rewrite (Rust + GPUI): no Electron, one small binary.

### Added

- **Project hub**: finds every git repository under `~/Projects`, `~/*Projects` and `~/code`-style folders, live.
  - Each project shows its branch, the ticket key from the branch name, uncommitted changes, worktrees and its JetBrains project icon.
  - Opens a project in the IDE that last opened it (JetBrains, VS Code, Cursor), or suggests the best installed one and says why.
  - Opens any branch in one click: reuses its worktree, switches a clean checkout, or creates a sibling worktree when you have local changes. Nothing is ever stashed or discarded.
  - Projects overview with bulk Fetch, Pull and Clean up across every repository.
- **Jira Cloud tickets**: Assigned, Recent, Reported and Watching, search, or type a key (`ABC-123`) to open any ticket.
  - Descriptions and comments are Jira's ADF rendered natively: headings, marks, links, mentions, status lozenges, panels, lists, task lists, code, tables, expands, dates and attachments.
  - Status transitions from a dropdown with category colours, comments with real @mentions, priority markers and sort by priority.
  - Linked ticket and PR references are clickable. Tickets in dormant or archived Jira spaces stay hidden.
- **Ticket context** ("Work on this"): the ticket you work on is pinned in the title bar and remembered across restarts.
  - Projects with a branch for it move to the top; every project offers Create branch (`ABC-123-summary-slug`) or Open branch.
  - Home shows its branch → push → PR → merge progress.
- **Pull requests** from Bitbucket Cloud, Bitbucket Server / Data Center and GitHub.
  - Ticket, Mine and Reviewing views with open, merged and declined counts, reviewers, approvals and builds.
  - Ticket PRs come from Jira's development panel plus your local branches, so merged PRs are found after their branch is gone.
  - A PR page with changed files, diffs, the timeline, the provider's merge checks (never "Ready to merge" while one fails) and the panel's actions.
  - Create a pull request from any ticket branch: pushes the branch first if needed.
  - Safe merge and branch clean-up; your own merges stay quiet.
  - An honest review queue: says when a PR leaves it and keeps recently closed ones findable.
- **Home**: tickets with their PR state inline, reviews waiting on you, your own PRs, and today's work time first.
- **AI agents**: see which agent (Claude Code and others) works in which project and worktree.
  - Start an agent on a ticket, answer it from Ultira or from its notification, see run time, tokens and recent activity.
  - Done sessions, forgotten work and worktree clean-up.
  - An MCP server, so agents can read Ultira's live state: the pinned ticket, its PRs, the review queue.
- **Work time**: weekly hours from presence on the work network, with absence.io, a night bonus and split-tunnel VPN support.
- **Cmd-K palette** that runs commands as well as navigating, with fuzzy search; tickets first.
- **Native notifications** for new tickets, review requests, approvals, requested changes, failing and fixed builds, merges, declines and comments, with deep links. Only for things that are really new, never twice.
- **Keyboard first**: page-aware shortcuts, back and forward with the mouse side buttons and Cmd-[ / Cmd-], UI zoom 80–200 % with IDE shortcuts.
- **Settings**: Jira, Bitbucket and GitHub accounts (tokens in the OS keychain), refresh interval (30 s – 15 min), accent colour presets or any hex colour.
- **Releases**: tagged builds for macOS (`.dmg`, Apple Silicon), Linux (`.AppImage`, x86_64) and Windows (`.zip`, x86_64), with this changelog as the release notes.

### Known limitations

- macOS is the main platform. The Linux and Windows builds are new and less tested; tokens live in the Secret Service (Linux) or Credential Manager (Windows). Running AI agents are not detected on Windows yet.
- The macOS app is ad-hoc signed, not notarized: the first time, macOS says it "could not verify" Ultira. Click Done, then System Settings › Privacy & Security › Open Anyway.
