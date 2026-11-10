# AI agents in Ultira — feasibility and plan

Goal: see which AI agent is working where (project, worktree, ticket), which are stalled, waiting
or done, start an agent on a ticket with its full context in one click, and let agents use
Ultira's Jira/Bitbucket knowledge themselves.

**Verdict: very doable for Claude Code (CLI and desktop), doable but coarser for Codex and Cursor.**
Everything below was checked on this machine (Claude Code 2.1.309, Nov 2026).

## What the machine already tells us

| Source | What's there | Quality |
|---|---|---|
| `~/.claude/sessions/<pid>.json` | One file per Claude Code process: `pid`, `cwd`, `sessionId`, `name` (incl. user-given names), `status` (`idle`, `busy`; the binary also knows `waiting`, `requires_action`, `blocked`, `done`, …), `statusUpdatedAt`, `entrypoint` (`cli` / `claude-desktop`), `hostSessionId` (desktop session id), `version` | Live, precise, cheap. Undocumented. Dead processes leave files behind (10 of 20 were stale) → check the pid. |
| `~/.claude/projects/<slug>/<session>.jsonl` | Full transcripts | Fallback for activity (mtime, last entry), never needed for content. |
| `.claude/worktrees/<name>` inside repos | Worktrees the Claude desktop app creates per session | Maps sessions → worktrees → branches → tickets. |
| `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` | Codex transcripts with a `session_meta` (cwd) | Activity from mtime + process list; no explicit status. |
| `~/.cursor/acp-sessions/<id>`, `~/.cursor/chats` | Cursor agent sessions | Format still to explore. |
| `claude://code/new?q=…&folder=…&file=…` | Claude desktop deep link: prompt (`q` or `prompt`, length-capped), one or more folders and files | Confirmed in the app bundle's URL handler. Undocumented. |
| `claude://code/continue?session=local_…` | Reopen a desktop session by its `hostSessionId` | Confirmed (`last` or `local_<id>`). |
| `claude` CLI | `-n/--name`, `--append-system-prompt[-file]`, `--add-dir`, `--session-id`, `--resume` | Documented, stable. |

## Pieces

### 1. Agent discovery (`crates/ultira-agents`)
- `Agent { tool: Claude/Codex/Cursor, pid, cwd, name, state, since, entrypoint, open_link }`.
- Claude: read the session registry, drop entries whose pid is gone, tolerate unknown fields
  and states (fixture tests per Claude Code version so a format change fails loudly in tests,
  softly in the app).
- Watch `~/.claude/sessions` with `notify` (already used for git) → instant updates, no polling.
- Codex/Cursor later: process list (`ps` → cwd via `lsof -p`) + newest transcript mtime.

### 2. Mapping
`cwd` → project (longest `starts_with`, like IDE usage) → worktree (ours `<repo>.worktrees/<branch>`
and Claude's `.claude/worktrees/<name>`) → branch → issue key → ticket. So a ticket knows its
agents, and a project lists agents per worktree.

### 3. States
| State | Rule |
|---|---|
| Working | registry `busy`/`working`/`running` |
| Needs you | `waiting`, `requires_action`, `blocked` (permission prompt, question) |
| Idle | `idle`: finished its turn, process alive |
| Stalled | working with no registry/transcript update for N minutes (default 10), or idle with uncommitted changes for more than a day |
| Done | process gone; worktree is clean and pushed, or has an open/merged PR |
| Orphaned worktree | no agent, branch merged or untouched for N days → offer cleanup (remove worktree, delete merged branch) |

Notifications (reuse `notify.rs`): agent needs you, agent finished, agent stalled. They deep-link
to the session.

### 4. UI
- Rail: an "Agents" icon with a badge for agents that need you.
- Home: an "Agents" card (working / needs you / stalled), next to tickets and PRs, since awareness
  across everything is the point.
- Ticket page: an "Agents" panel next to Branches and Pull requests.
- Project page: agents per worktree, plus worktree cleanup.
- Sidebar "Needs you": waiting agents join reviews and tickets.
- Row action "Open": the desktop session via deep link, a CLI session by focusing its terminal
  (best effort) or `claude --resume <id>` in a new one.

### 5. "Start an agent on this ticket"
1. Create or reuse the ticket's worktree (`ultira_git::checkout_branch` already does this), so
   parallel agents never share a checkout.
2. Build a context brief: key, summary, status, description (ADF → Markdown), checklist and open
   items, parent epic, linked PRs with build and task status, branch/worktree and base branch,
   Jira URL.
3. Launch either:
   - **Claude desktop**: `claude://code/new?folder=<worktree>&q=<brief>`. Long briefs go into a
     file (`.ultira/ticket.md` in the worktree, git-ignored) and the prompt says "read it".
   - **Claude CLI**: a new terminal tab (Terminal, iTerm or Ghostty) running
     `claude -n "<KEY> <summary>" --append-system-prompt-file <brief>` in the worktree.
4. Button on the ticket page and the working-on card; also "Continue" when an agent already exists.

### 6. Agents using Ultira (MCP)
`ultira mcp` (stdio MCP server, same binary), registered once with
`claude mcp add ultira -- ~/Applications/Ultira.app/Contents/MacOS/ultira mcp`.
- Read tools: `current_context`, `get_ticket`, `search_tickets`, `ticket_prs` (approvals, tasks,
  builds), `my_prs`, `review_queue`, `branches_for_ticket`.
- Write tools (the agent's own permission prompts apply): `comment_on_ticket`,
  `transition_ticket`, `create_pr`, `set_context`.
- **Broker through the running app** over a Unix socket instead of reading the keychain itself:
  no extra keychain prompts (the ad-hoc signature problem), shared caches and Bitbucket rate
  limit, and the app sees what agents do. Falls back to direct access when Ultira isn't running.

## Risks
- The session registry and the desktop deep link are internal formats. Mitigation: one adapter,
  fixture tests, degrade to transcript mtimes and the CLI.
- Privacy: read metadata and timestamps only, never transcript contents.
- Prompt via URL: length cap, and it may only prefill rather than send. Test this; the brief
  file covers both.
- Windows/Linux: same files under the home directory; the desktop deep link is macOS/Windows.

## Milestones
| # | Scope | Size |
|---|---|---|
| M1 | Claude discovery + mapping + Agents card/page + ticket/project panels | 1–2 sessions |
| M2 | States incl. stalled/done, notifications, worktree cleanup | 1 session |
| M3 | Start/continue an agent with ticket context (desktop link + CLI) | 1 session |
| M4 | MCP server brokered through the app | 1–2 sessions |
| M5 | Codex and Cursor adapters | ~1 session each, after exploring the formats |

## Decisions
- Everything is configurable in Settings → Agents; defaults: start agents in the **Claude desktop
  app**, CLI launches in **iTerm2** (also Terminal, Ghostty, Warp, WezTerm), **stalled after 10
  minutes**.
- Several agent tools side by side (Claude, Codex, …): each is a `Source` in `ultira-agents`
  (discover + folders to watch) and later a launcher; the UI only knows `Agent`, never a tool.
- Desktop sessions reopen with `claude://code/continue?session=<hostSessionId>` (the handler
  accepts `last` or `local_…` ids, which is exactly what the registry stores).
