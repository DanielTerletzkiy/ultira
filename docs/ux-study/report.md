# Ultira blind usability study: report

Branch `ux-study` · November 2026 · raw data in [`findings.json`](findings.json)

## In one paragraph

Six blind testers, each playing a different kind of user, worked in sandboxed copies of Ultira. They liked the idea a lot: tickets, branches, worktrees, PRs and Claude agents in one window, a very good Start agent dialog, honest git tooltips and useful notifications. They gave it **5.3 out of 10 on average**. The score is held down by trust problems rather than missing features. The worst ones: the app carries the last ticket you *looked at* into places where it doesn't belong (Create-PR prefill, the ticket's PR panel, the project chip). The sidebar search quietly filters every page. Branches are cut from a stale local `main`. Removing a worktree sometimes deletes its branch without saying so. Home says "Inbox zero" when Bitbucket failed to load. All of these trace back to a few specific places in the code (named below), and most are small fixes. **60 of 61 findings were approved.**

---

## 1. Method

**Personas.** Each tester got one persona, a running sandbox and nothing else (no source code, no docs):

| Id | Persona | What they focused on |
|---|---|---|
| t-onboard | Newcomer | First run, setup, learning the concepts |
| t-dev | Ticket-driven developer | Ticket to branch to PR |
| t-review | Tech lead / reviewer | Review queue, PR status, notifications |
| t-keys | Keyboard power user | Shortcuts, search, focus |
| t-agents | AI agent orchestrator | Starting, watching and cleaning up Claude Code agents |
| t-hub | Multi-repo hub user & design critic | Projects, branches, worktrees, visual consistency |

**Sandbox.** `scripts/sandbox/sbx` builds a fake Acme world: a mock Jira Cloud, Bitbucket Cloud and GitHub (`mock.py`), seven real git repositories with history, branches and worktrees, IDE history, and stand-in Claude Code sessions. A timeline fires events during the session (a new ticket, a review request, a build failure, a Bitbucket 429 burst at launch). Anything that would leave the app (IDE windows, browser tabs, notifications, terminals, the clipboard, `claude mcp add`) is written to `actions.log` instead (`crates/ultira-app/src/sandbox.rs`). Testers drove the app through a socket: screenshots, clicks, keys and typing.

**Merging and voting.** Findings from all testers were merged into 61 items. Then every tester voted on every item (agree or disagree, plus importance from 1 to 5), whether or not they had found it themselves.

**Quorum rule.** A finding is **approved** when at least two thirds of the voters agree, *or* when three or more testers reported it independently and a majority agrees.

**Ranking.** `score = agree + 1.5 × mean importance + number of reporters + severity weight` (major 3, minor 2, polish 1).

**Limits of this run.**
- The host machine was badly overloaded (load average 80 to 110 with all sandboxes running at once). Single drive commands took 15 to 90 minutes.
- **t-dev** managed only 6 interactions and **t-keys** only 14, so their scores are low-confidence. Their findings are still useful, and most were confirmed by others.
- t-dev saw a `drive t-dev shot` command return a screenshot path from *t-hub's* sandbox. That points to cross-talk in the sbx driver under load, which is a harness bug. t-dev stopped testing to avoid disturbing the other session. **Fix this before the next study** (see section 9).
- I checked each finding against the source on `ux-study`. Where the code shows a finding is a sandbox artefact or only partly accurate, I say so.

---

## 2. Scores and verdicts

| Persona | Score | Interactions | One-line verdict |
|---|---:|---:|---|
| Newcomer (t-onboard) | **6** | 150 | Value is clear once connected, but there is no guidance, and two wrong-ticket bugs hurt trust. "In the dock on probation." |
| Ticket-driven dev (t-dev) | **5** *(low confidence)* | 6 | Good first impression of Home, but it doesn't say what to work on next, and ticket titles truncate badly. |
| Tech lead / reviewer (t-review) | **5** | 115 | A fast triage list, not yet a place to run a review day. Every click leaves for Bitbucket, and screens disagree with each other. |
| Keyboard power user (t-keys) | **5** *(low confidence)* | 14 | Global shortcuts are good and easy to find. Search is broken as a concept: a hidden filter follows you everywhere. |
| AI agent orchestrator (t-agents) | **6** | 125 | The first hub that puts agents next to tickets, and starting one is excellent. Controlling them afterwards is weak. |
| Multi-repo hub & design (t-hub) | **5** | 105 | Polished at first glance, but as a git dashboard it hides sync state, can't delete branches, and had trust slips. |

**Mean: 5.3 / 10.**

---

## 3. What testers liked

These came up again and again, so keep them:

- **One place for the day.** Home's one-line summary ("8 pull requests waiting for your review · changes requested on 1 of yours · 8 tickets in progress") and four clear stat cards (t-dev, t-keys).
- **Zero-setup Projects.** It found all 7 repos, the right IDE for each, worktrees and the ticket key on each branch (t-onboard, t-hub).
- **Git actions that explain themselves.** Tooltips such as "Switch payments-api from main to PAY-330-… and open it in GoLand". The ticket page notices a dirty checkout and offers a new worktree instead (t-onboard, t-hub).
- **The Start agent dialog** was praised by everyone who used it. It suggests a project, plans the branch and worktree, writes a git-ignored `.ultira/ticket.md`, lets you edit the first message, and offers the Claude app or iTerm2 (t-onboard, t-agents).
- **Agents next to tickets.** State chips, "2 uncommitted", worktree tags such as "Claude needs you", and the cleanup hint. "Tools like Linear and Jira have nothing like this" (t-dev).
- **The ticket page** renders Jira content well and gathers local and server branches, commits, PRs and agents in one view. The status menu uses verbs, and comments post instantly.
- **The PR list row**: approvers by name, build x/y, tasks and comments on one line. Filter chips with live counts, and the filter is remembered (t-review, t-hub).
- **Honest error copy** in places: the 429 banner and "Couldn't load all providers" on the Your open PRs card (t-review, t-keys).
- **Keyboard basics**: Cmd-1 to Cmd-4, Cmd-R, a page-aware `?` sheet, and j/k/Enter in lists.
- **Careful with your repos.** Git only changed when the user asked. Worktree removal needs two clicks, and git's own safety checks are respected.
- **Notifications** that matter and are not spammy: approved, changes requested, build failed or fixed, Claude needs you, and session ended with uncommitted work.
- **Settings**: status dots per connection, exact token scopes listed, tokens kept in the keychain, and honest notes about polling and hidden Jira spaces.

---

## 4. Approved findings, ranked

Format: **severity** · votes agreeing / voters · mean importance (1 to 5) · reporters · score.
Each **Code** line says where the behaviour comes from on `ux-study`. Paths are relative to `crates/`.

### Top tier (score ≥ 17)

**F02 · Cmd-K is only a page-scoped list filter, not a global quick-open**
major · 6/6 · 4.2 · t-keys, t-onboard, t-hub, t-agents · **19.3**
The placeholder promises "Search projects, tickets, branches", but Cmd-K only focuses a sidebar field that behaves differently on every page. On Home, typing jumps you to Tickets. On a project page, typing switches to another project without Enter. On a ticket page nothing visible happens. Pressing Cmd-K again appends to the old text, and Enter does nothing. *Suggestion:* make it a modal palette with grouped results (tickets, PRs, projects, branches, agents, actions), arrow keys and Enter, and select the old text when it opens. Leave list filtering to each page's own field or `/`.
*Code:* `ultira-app/src/hub.rs` (search subscription switches Home/Settings to Tickets on every keystroke; `apply_filter` re-picks `selected` when the open project no longer matches, which is why the project page jumps); `shortcuts.rs` `FocusSearch` only focuses.

**F01 · Home "My tickets" PR chips crush titles to about 10 characters; Home PR chips cut off**
minor · 6/6 · 3.0 · all six testers · **18.5**
With a PR chip on the row, titles shrink to "Retry faile…" and "Idempote…", the chip sits between the two text lines, and in the PR panel "Build failed" is pushed out of view. Every tester reported this one. *Suggestion:* move the PR chip onto the metadata line (`PAY-311 · Highest · 6h ago · #217 draft`), give the title the width, add tooltips, and in the PR panel show the most severe status first.
*Code:* `ultira-app/src/home.rs` `render_home_tickets`: the pill is a row sibling between the `flex_1` title column and a fixed 140 px status column, inside a left column squeezed by the fixed 460 px right column. At the default 1280 px window, the title gets about 120 px.

**F08 · Create-PR dialog prefilled with another (last-viewed) ticket's description and Jira link**
major · 6/6 · **5.0** (the highest importance in the study) · t-onboard, t-hub · **18.5**
On branch `OPS-91-…`, the description was PAY-311's summary and Jira link. On a personal GitHub repo (`dotfiles`), it carried an internal SHOP-151 Jira link. One click on "Push & create" publishes it. t-dev reproduced it again during voting. *Suggestion:* derive both fields only from the ticket key in the branch name, leave them empty otherwise, and show the linked ticket as a removable chip.
*Code:* `ultira-app/src/dialog.rs` `open_pr_dialog`. The **title** is checked with `branch_mentions(&branch, &i.key)`, but the **description** uses `issue` (the current issue, else the pinned context) without that check. This is a one-line bug.

**F04 · A terminal agent that needs you can't be reached**
major · 6/6 · 4.2 · t-agents, t-onboard, t-review · **18.3**
Desktop-app agents open via `claude://`. Terminal agents (iTerm2) only open their ticket page, and on the ticket page clicking them does nothing at all. There is no way to see the changes of a stalled agent, resume it or stop it. *Suggestion:* record the terminal session at launch and focus it. Otherwise open a terminal with `claude --resume <id>`, or offer "Copy resume command". Add an agent menu (Focus, Review changes, Stop/Resume), and make clicks behave the same everywhere.
*Code:* `ultira-agents/src/lib.rs` `Agent::open_url` returns a link only for `Surface::Desktop`. `ultira-app/src/agents.rs` `open_agent` then falls back to `open_ticket`, which does nothing when you are already on that ticket. `ultira-agents/src/launch.rs` `iterm_script` creates the window but doesn't keep its session id. *Sandbox note:* terminals are intercepted in the sandbox, so focusing could not have been tested there anyway. The gap is real: no focus code exists.

**F03 · Sidebar "Needs you" mixes unlabeled item types, duplicates, misses real items, gives no reason**
major · 6/6 · 3.8 · t-onboard, t-dev, t-review · **17.8**
Robots, eyes, blue and yellow squares with no headings or reasons. Ticket rows have no key, and OPS-91 appeared three times. It shows only 3 of 7 review PRs, and never your own blocked PRs or @mentions. *Suggestion:* group by reason with counts, add a one-line reason per row, one row per ticket, keys everywhere, and a documented inclusion rule.
*Code:* `ultira-app/src/shell.rs` `render_view_list`. The mystery "yellow square" is the **pinned Working-on ticket** (accent swatch). Then come agents needing you, `reviewing.take(3)`, and in-progress tickets `take(3)` rendered with `summary` only (no key). Your own PRs are never considered.

**F12 · The sidebar search query persists across areas and silently stacks with other filters**
major · 6/6 · 4.2 · t-keys, t-review · **17.3**
Type "PAY-311" on Home, press Esc, then go to Projects: "1 shown" while the page's own filter box is empty. Typing in the page's own search then gives "0 of 7". Nothing shows that two filters are active. *Suggestion:* scope the query to where it was typed, or show a removable "Filtered by PAY-311 ×" chip on every list it affects. Only one search per list.
*Code:* `hub.rs` `apply_filter` ANDs `search` and `project_search`. `pulls.rs` `texted_prs` ANDs `pr_search` and `search`. `tickets.rs` `filtered_issues` uses `search`.

**F09 · The ticket page PR panel shows another ticket's PR, or "None linked yet" plus "Create pull request" while a PR is open**
major · 6/6 · 4.0 · t-onboard, t-review · **17.0**
After PAY-311, OPS-91 showed PAY-311's #217. Later, PAY-311 itself showed "None linked yet" while Home showed #217. PAY-318 offered "Create pull request" although #216 was open. The risk is duplicate PRs and wrong linkage. *Suggestion:* keep PRs per ticket key, clear the panel on ticket change, show a loading state, use one source of truth with Home, and never offer Create when an open or draft PR exists.
*Code:* three concrete causes. (1) `tickets.rs` `select_issue` only calls `load_prs` **when `pr_tab == PrTab::Ticket`**, so opening a ticket from elsewhere leaves `self.prs` holding the previous ticket's list. (2) `details.rs:72` filters with `p.mentions(&s.key) || self.pr_tab == PrTab::Ticket`, which shows *every* PR in `self.prs` while the Ticket tab is selected. (3) The panel reads only `self.prs`, while Home uses `prs_mentioning` (prs + mine + reviewing), so the two disagree.

**F10 · Create branch and Start agent cut new branches from a stale local main**
major · 6/6 · 4.0 · t-onboard, t-agents · **17.0**
payments-api `main` was 2 behind `origin/main`. Both flows branched from the old local commit and missed "Refunds: reject negative amounts", which matters for a refunds bug. No fetch, no base shown, no warning. *Suggestion:* fetch first, branch from `origin/<default>`, show a "Base: origin/main ▾" picker, and warn when main is behind.
*Code:* `ultira-git/src/lib.rs` `checkout_branch`: `base = status.default_branch` (the *local* branch name), with no fetch. The project page card even says "… from main". *Sandbox note:* the stale main was planted on purpose (`repos.py`, "main behind"), and it is a realistic state. This is a real issue.

**F11 · Removing a worktree sometimes also deletes its branch, without saying so**
major · 6/6 · 4.0 · t-agents, t-hub · **17.0**
PAY-290's branch was deleted. SHOP-151, SHOP-149 and spike/vault-agent kept theirs. The visible UI said only "Remove?". *Suggestion:* never delete a branch implicitly. Offer two explicit choices, or an "also delete branch" checkbox, and confirm what happened in a toast with Undo.
*Code:* `ultira-app/src/cleanup.rs` `worktree_verdict` sets `delete_branch` when the branch is finished or its upstream is gone, and `git branch -d` keeps it safe. The rule is sound, but it is only stated in the *armed* button's tooltip (`projects.rs`, "Removes the worktree folder and deletes the merged branch"). The result message ("Removed … and its merged branch") is cut off in the footer (see F05).

**F22 · Home shows "Inbox zero / nothing waiting" when Bitbucket failed to load**
major · 6/6 · **4.7** · t-review · **17.0**
During the 429 burst, Home said "Needs your review 0 – nothing waiting" and "Inbox zero" right under the rate-limit banner, while 7 PRs were waiting. *Suggestion:* treat error and loading as states separate from empty. Show "—" and "Bitbucket unavailable, retrying at hh:mm", and never show Inbox zero after a failure.
*Code:* `home.rs`. The "Your open PRs" card already checks `self.mine.errors` ("Never show a silent 0…"), but the "Needs your review" card ignores `self.reviewing.errors`, and `render_home_prs` shows the empty state below the warning. *Sandbox note:* the 429 was injected, but the behaviour is real.

### High tier (score 15 to 16.9)

**F15 · No ahead/behind, unpushed, local-only or gone state on projects and branches**
major · 6/6 · 3.8 · t-hub, t-agents · **16.8**
An agent's unpushed WIP commit, main behind 2, branches without an upstream: none of this is visible, and the "2 uncommitted" chip can't be opened. *Suggestion:* ↑/↓ counts, "local only" and "gone/merged" badges, an "unpushed" filter, a clickable "N uncommitted" chip, and a "What it left" section on Done agents.
*Code:* `ultira-git::status` keeps ahead/behind only for HEAD. Its `for-each-ref` already asks for `%(upstream:track)` but only looks for "gone". Parsing `[ahead N, behind M]` from the same output is nearly free.

**F24 · "Needs you" agents never say what they need; tooltips show raw statuses**
major · 6/6 · 4.0 · t-agents · **16.0**
Hovering shows `status "requires_action"`. There is no prompt text and no last message. *Suggestion:* show the pending question or permission and the last message, and use plain words ("Waiting for permission").
*Code:* `agents.rs` `agent_row` puts `agent.status` straight into the tooltip. `ultira_agents::Agent` has no pending or last-message field, although `claude.rs` already locates each session's transcript (`~/.claude/projects/<slug>/<id>.jsonl`), whose tail holds the pending tool call or question. *Sandbox note:* the stand-in sessions only contain the first prompt, so the sandbox can show the last message but not a real permission prompt.

**F26 · Switching branch on the project page silently carries uncommitted work along**
major · 6/6 · 4.0 · t-hub · **16.0**
The agent's 2 untracked files on OPS-91 followed the switch to `master`. *Suggestion:* warn, offer a worktree or stash, and mention pending files in the tooltip.
*Code:* `RepoStatus::checkout_plan` only diverts to a new worktree for `tracked_changes > 0`. Untracked files "come along" by design (documented on `Plan::Switch`). The ticket page looked smarter only because that checkout had tracked changes. Proposed change: treat untracked files as a reason to ask, at least when an agent's worktree or a non-ignored file is involved.

**F13 · "Needs your review" counts PRs you already approved or requested changes on**
major · 6/6 · 3.2 · t-onboard, t-review · **15.8**
The 7 includes PRs "Approved by Sam R." and "Changes requested by Sam R." with no new commits. The chip meanings are mixed: "Approved" means anyone, while "Not approved by me" means you. *Suggestion:* track the last-reviewed commit, split the list into needs you / waiting on author / you approved, and add a "new commits since your review" badge.
*Code:* `reviewing` is the provider's raw "review requested" query (`pulls.rs` `load_pr_overview`), counted as-is in `home.rs`, `shell.rs` (rail badge) and `pulls.rs`.

**F05 · Action results only appear in a tiny, truncated, stale footer line**
minor · 6/6 · 3.0 · t-onboard, t-agents, t-hub · **15.5**
"Opened #90 in ac…", "Removed ~/Proje…", and a colour validation error still showing on another page. *Suggestion:* toasts with full text, a link and Undo for side effects; inline validation; the footer only for sync status.
*Code:* `hub.rs` `set_message` → `shell.rs` `render_account` renders `self.message` with `.truncate()` and never clears it. There are about 40 `set_message` call sites.

**F14 · No in-app PR detail: every click jumps to Bitbucket**
major · 6/6 · 3.0 · t-onboard, t-review · **15.5**
Ultira can't answer "why is it blocked?" (which build failed, what the reviewer asked, open tasks). *Suggestion:* a right-hand preview on selection with reviewers, failed builds, tasks, latest comments and a diff summary, with Open in Bitbucket as a secondary action.
*Code:* PR rows and Enter call `sandbox::open_url` (`pulls.rs`, `shortcuts.rs` `open_cursor`). `forges.enrich` already fetches approvals, tasks and builds per PR, so the preview's first version needs no new API calls.

**F25 · Start agent defaults to reusing a worktree where another agent is waiting**
major · 6/6 · 3.7 · t-agents · **15.5**
"checked out, reused" pointed at the worktree where the PAY-311 agent sat at "Needs you" with uncommitted changes. *Suggestion:* detect agents per worktree, warn, and default to a new worktree or "Go to existing agent".
*Code:* `agent_dialog.rs` computes `reused` from `checkout_plan(&branch, true)` and never consults `self.agents`. `ultira_git::agent_worktree` reuses wherever the branch is checked out.

**F23 · Removing a worktree with an agent in it gives no warning and leaves a ghost "Idle" agent**
major · 6/6 · 3.3 · t-agents · **15.0**
The worktree tagged "Claude idle" could be removed. The agent then showed "Idle · master" (a branch that doesn't exist) and could not be dismissed. *Suggestion:* warn or block when an agent's cwd is inside, mark agents whose cwd vanished as "Ended – worktree removed", and allow dismissing any non-working agent.
*Code:* `projects.rs` offers the trash button for every non-main worktree, even when `worktree_verdict` returned the agent label. `agents.rs` `dismiss_agent` only removes `State::Done` agents. Nothing checks whether `agent.cwd` still exists.

### Middle tier (score 13 to 14.9)

**F30 · No first-run guidance; Home says "All caught up" before anything is connected**
major · 6/6 · 3.2 · t-onboard · **14.8**
*Suggestion:* a 3 to 4 step setup card (Jira, Bitbucket/GitHub, projects folder, agents), honest empty states, and a short explanation of Working on and Needs you.
*Code:* `home.rs`: `"All caught up."` whenever the summary parts are empty, whatever the connection state.

**F18 · Starting work never moves the ticket to In Progress; "Work on this" silently replaces the pinned ticket**
minor · 6/6 · 3.0 · t-onboard, t-agents · **14.5**
*Suggestion:* a small "Start PAY-330" popover with remembered checkboxes (move to In Progress, assign to me, create branch from origin/main), the same option in Start agent, and Undo when the pin is replaced.
*Code:* `set_context` (`hub.rs`), `start_agent` (`agent_dialog.rs`) and `open_branch` never call `run_transition`. The transitions are already loaded per ticket (`self.transitions`).

**F16 · No keyboard navigation inside lists and detail pages** *(contested, see section 5)*
major · 5/6 · 2.8 · t-keys, t-hub · **14.3**
*Partly inaccurate.* `shortcuts.rs` already binds j/k/↑/↓/Enter and `/` on Tickets, PRs and Projects, O/W/A/C/S on a ticket, and the `?` sheet shows them "On this page", as the dissenting voter says. Two things explain the report. (a) Home has no page shortcuts, so on Home the sheet shows only "Everywhere". (b) `refocus_on_page_change` deliberately keeps focus in the sidebar search when you change page, so after Cmd-K every single-key shortcut is suppressed by `!Input`. What is really missing: per-item actions in lists (status, assign, copy link, reveal), and key hints in tooltips.

**F17 · Cmd-2/Cmd-4 and the rail icons reopen an old detail page instead of the list**
minor · 6/6 · 2.8 · t-onboard, t-hub · **14.3**
This caused an accidental "Work on this" click (the button sits where the list's Watching tab is). Cmd-4 opened a never-visited project because of a stale "design" query. *Suggestion:* section shortcuts always open the list; Back returns to the detail page.
*Code:* `shortcuts.rs` `go_to` and `shell.rs` `render_rail` reset `ticket_open`/`project_open` only when you press the *current* view. The stray project comes from `apply_filter` changing `selected` (F02).

**F28 · Projects list shows the pinned ticket's chip next to a different checked-out branch**
major · 6/6 · 2.8 · t-hub · **14.3**
*Code:* `projects.rs` `render_project_row`: `ticket = context key if project.has_branch_for(context) else issue_key(HEAD branch)`. The chip should come from HEAD only, with a separate "working on" marker.

**F29 · Merged or gone branches can't be cleaned up and still offer "Create pull request"**
major · 6/6 · 2.8 · t-hub · **14.3**
*Code:* there is no branch delete outside `remove_worktree`. The Create-PR icon is hidden only when `self.prs` (the last ticket's list, see F09) has a PR for the branch. `BranchInfo` already knows `merged` and `upstream_gone`, so badges and a guarded `git branch -d` are cheap.

**F06 · The Tickets page is headed by Home's greeting and tiles; views switch in two places**
minor · 6/6 · 2.0 · t-onboard, t-keys, t-hub · **14.0**
*Code:* `tickets.rs` `render_tickets_page` uses `page_header(self.greeting(), …)` and repeats the Needs your review and Working on tiles. The views are both in the sidebar (`shell.rs`) and in a segmented control.

**F07 · Developer text in the UI; notifications are all-or-nothing**
minor · 6/6 · 2.0 · t-review, t-agents, t-hub · **14.0**
*Code:* `settings.rs:353` "Needs Ultira.app (scripts/bundle-macos.sh)". `projects.rs:82` "{n} folders" with no singular. The raw agent status comes from `agents.rs` `agent_row`. The `watch.rs` notification kinds already exist and only need per-kind toggles in `Config`.

**F36 · "Create a branch" from a ticket dumps you on the generic Projects list**
minor · 6/6 · 3.0 · t-onboard · **13.5**
*Code:* `details.rs` `go-projects` button → `set_view(View::Projects)`. The project page only shows a Create branch card when the ticket is pinned (`render_context_embed`). The agent dialog's project picker (`agent_candidates`, `agent_branch`) already does exactly what is needed.

**F20 · Cmd-, is listed in the sheet but does nothing**
minor · 6/6 · 2.2 · t-review, t-agents · **13.3**
*Unverified in code:* `shortcuts.rs` binds `cmd-,` → `GoSettings` in the same table as the working Cmd-1 to Cmd-4. Both reports came through the sandbox driver (`drive.rs`, `Keystroke::parse_with_os`). **Check on a real keyboard before fixing.** If it really fails, the likely cause is layout mapping of `,`. Either way, add a "Settings…" app-menu item with Cmd-, (the macOS convention).

**F27 · "Rescan folders" overwrites Last used for every project** *(contested)*
major · 5/6 · 2.8 · t-hub · **13.3**
**Most likely a sandbox artefact.** `scan.rs` computes `last_used = max(IDE history, mtime of .git/index)`. The sandbox fakes each repo's history by setting the index mtime with `os.utime` (`world.py` `last_used`). Ultira's own git reads run with `GIT_OPTIONAL_LOCKS=0`, so they never rewrite the index. But the tester's own `git status` / `git branch -vv` checks across all repos would rewrite it, and "12m ago" fits that timing. The dissenter could not reproduce it. **Product follow-up:** the index mtime is a fragile "last used" signal, since any git tool touches it. Record Ultira's own opens and weight IDE history above index mtime.

**F34 · A branch with a draft PR and an unpushed commit offers "Create pull request" instead of Push**
minor · 6/6 · 2.8 · t-review · **13.3**
*Code:* same root cause as F09: `projects.rs` `has_pr` searches only `self.prs`. PAY-318 looked right only because it was the last ticket loaded.

**F19 · The cleanup hint opens the project page at the top; "finished" is unclear**
minor · 6/6 · 2.0 · t-onboard, t-hub · **13.0**
*Code:* `agents.rs` `cleanup_hint` opens the first project with no scroll target. *Partly by design:* SHOP-149 was excluded because an **Idle agent** was in it (`cleanup.rs` returns `cleanable: false` for any non-Done agent), which is correct. It just needs to say so.

**F31 · Home doesn't suggest what to work on next; the Working on card doesn't explain itself**
major · 6/6 · 2.0 · t-dev · **13.0**
*Partly inaccurate:* `home.rs` already sorts My tickets by status, then priority. The OPS-91/PAY-311 swap was a tie between two Highest tickets, which falls back to Jira's updated order. Still valid: the sort isn't shown, and the "—" Working on card is not clickable and doesn't explain pinning.

**F46 · Esc leaves the search field but keeps the query**
minor · 6/6 · 2.7 · t-keys · **13.0**
*Code:* `shortcuts.rs` `dismiss` only moves focus.

**F50 · Switching branches hides behind a folder icon and always opens the IDE**
minor · 6/6 · 2.7 · t-hub · **13.0**
*Code:* `projects.rs` branch row uses `IconName::FolderOpen` → `open_branch`, which always ends in `open_in(ide)`.

### Lower tier (score 12 to 12.9)

| Id | Finding | Sev · votes · imp · reporters · score | Code note |
|---|---|---|---|
| F33 | Choosing "Watching" on Tickets changes Home's My tickets and the Tickets badge | minor · 6/6 · 2.5 · t-onboard · 12.8 | Home and the rail badge read the shared `self.issues`/`self.query` (`home.rs`, `shell.rs`). Home needs its own Assigned list. |
| F38 | "Approved" counts PRs that are also blocked; no "ready to merge" | minor · 6/6 · 2.5 · t-review · 12.8 | `home.rs`/`pulls.rs`: `approved = any reviewer Approved`, which is not exclusive with changes requested, failing builds or open tasks. |
| F32 | Changing the Jira site with an empty token silently doesn't apply, yet shows Connected | minor · 6/6 · 2.3 · t-onboard · 12.5 | `settings.rs` `save_jira`: the token is looked up per site+email, so a new site finds none. The only signal is the footer "Paste an API token", while the old client still shows "Connected". *Sandbox note:* the mock answers any site, so the typo site "worked" at first. The silent failure is real. |
| F37 | Working-on progress says "PR done, next up: merge" for a draft with a failing build | minor · 6/6 · 2.3 · t-onboard · 12.5 | The step logic is duplicated in `shell.rs` `context_steps` and `home.rs` `render_working_on`. Both ignore draft and build state, and both compute "pushed" from `self.remote_branches`, which belongs to the **currently open ticket**, not the pinned one. That is another wrong-ticket leak. |
| F40 | No quick actions on PR rows (context menu, check out, copy branch, approve, merge) | minor · 6/6 · 2.3 · t-review · 12.5 | `checkout_branch` plus `worktree_path` already do "check out in a worktree". It only needs wiring to the PR's `source_branch`. |
| F47 | No Agents view; the fleet lives only in a Home card | minor · 6/6 · 2.3 · t-agents · 12.5 | New `View::Agents` reusing `agent_row`. |
| F56 | Missing Reveal in Finder, Open in Terminal, Copy path, Fetch/Pull | minor · 6/6 · 2.3 · t-hub · 12.5 | New project menu. `sandbox.rs` needs intercepts for the new side effects. |
| F41 | Manual refresh gives no feedback; no "last updated" | minor · 6/6 · 2.2 · t-review · 12.3 | Cmd-R sets "Refreshing…", but the PR page's refresh button doesn't. No per-provider sync time is stored. |
| F44 | No in-app activity history; new items have no "new" marker | minor · 6/6 · 2.2 · t-onboard · 12.3 | The `watch.rs` `Ledger` already persists what was notified, which is a natural source for an Activity list. |
| F45 | No visible focus after Cmd-K or Tab | minor · 6/6 · 2.2 · t-keys · 12.3 | `shell.rs`: the sidebar `Input` uses `.appearance(false)`, which drops its focus styling. |
| F48 | Dismissing a Done agent with uncommitted work is instant and can't be undone | minor · 6/6 · 2.2 · t-agents · 12.3 | `agents.rs` `dismiss_agent`. |

### Tail (score below 12)

| Id | Finding | Sev · votes · imp · reporters · score | Code note |
|---|---|---|---|
| F35 | Wrong Bitbucket token: terse error; footer stuck on "Connecting…"; Disconnect shown too early | minor · 6/6 · 2.0 · t-onboard · 12.0 | `settings.rs` `save_forge` sets "Connecting …" and nothing settles it. |
| F42 | PR stat cards and avatars look clickable but don't filter or inform | minor · 6/6 · 2.0 · t-review · 12.0 | |
| F43 | Red nav badges look like alerts but are plain totals | minor · 6/6 · 2.0 · t-onboard · 12.0 | `shell.rs` `render_rail`: Tickets badge = in-progress count *of the current query* (hence 7 to 13), drawn in `theme::RED`. |
| F49 | MCP setup shows no "registered" state; copy points to a list that doesn't exist | minor · 6/6 · 2.0 · t-agents · 12.0 | `agents.rs:517` "agents registered below…". |
| F55 | Projects settings are read-only | minor · 6/6 · 2.0 · t-hub · 12.0 | `scan::default_roots`; no config for roots or exclusions yet. |
| F39 | Review queue can't be sorted; drafts mixed in | minor · 6/6 · 1.8 · t-review · 11.8 | |
| F51 | "Open with" order and default ignore what you use | minor · 6/6 · 1.8 · t-hub · 11.8 | **Largely a sandbox artefact:** IDE launches are intercepted, so the IDE never writes its recent-projects history, and that history is what `used_by`/`last_used` read (`scan.rs`). Real part: Ultira doesn't remember its own picks (only `open_counts`), and the chips list *every* installed IDE (`scan::project` appends score-0 IDEs), which is also t-review's missed item. |
| F52 | Truncated branch names and paths have no tooltips | minor · 6/6 · 1.8 · t-hub · 11.8 | |
| F53 | Confusing worktree labels ("." and "main", "detached"); missing folders can be opened | minor · 6/6 · 1.8 · t-hub · 11.8 | `projects.rs`: `pill("main")` for `is_main`, and the open button is offered even when `wt.missing`. |
| F54 | Projects filter: stat cards don't filter, blank empty state, Esc doesn't clear | minor · 6/6 · 1.7 · t-hub · 11.5 | |
| F21 | Wrong plurals, mismatched counts, "Sam R." instead of "you", scroll jump | polish · 6/6 · 1.0 · t-keys, t-review · 10.5 | |
| F58 | The PR page's third tab silently follows the last viewed ticket | polish · 6/6 · 1.2 · t-agents · 9.8 | `pulls.rs` `render_prs_page` uses `current_issue()`. Another wrong-ticket leak. |
| F57 | Sidebar search placeholder cut off mid-word | polish · 6/6 · 1.0 · t-dev · 9.5 | `hub.rs` placeholder vs the 256 px sidebar plus the ⌘K hint. |
| F59 | Branch order looks arbitrary; Name sort pins a project silently | polish · 6/6 · 1.0 · t-hub · 9.5 | Not arbitrary: `for-each-ref --sort=-committerdate`, which is recency. The current branch isn't first, and `apply_filter` floats the pinned ticket's project to the top under any sort. |
| F60 | Settings shows Needs you, a dot on every section, and a repeated subtitle | polish · 6/6 · 1.0 · t-hub · 9.5 | `shell.rs` adds `ui::dot(section_hex)` to every settings section. |

---

## 5. Rejected and contested findings

| Id | Finding | Result | Why |
|---|---|---|---|
| F61 | Appearance has only an accent colour (it can clash with status colours); Home stat cards misaligned | **Rejected**: 3/6 agree, importance 1.0, 1 reporter | Below the two-thirds quorum. Voters called themes nice-to-have and the clash limited to users who pick "Sky". Worth a 5-minute fix: drop status hues from the accent palette. |
| F16 | No keyboard navigation in lists or detail pages | Approved, **contested** (5/6) | One voter showed J/K/Enter and the page-aware `?` sheet do work. The code agrees (section 4). The real gaps are per-item actions, discoverability, and the focus left in the search field. |
| F27 | Rescan overwrites Last used | Approved, **contested** (5/6) | Not reproduced by the dissenter. Probably a sandbox artefact (section 4). |

---

## 6. "Missed" additions from voters

Voters added these while voting. They were not voted on, but each is backed by evidence, and I checked them against the code.

| From | Addition | Sev | Code check |
|---|---|---|---|
| t-dev | **Wrong-ticket state is one shared root cause** behind F08, F09, F17, F28 and F58. Fix the context model once. | major | **Confirmed, and it is the most important insight in the study.** The "current ticket" is the *last viewed* one (`current_issue()` / `selected_issue`), and it leaks into the PR dialog (`dialog.rs`), the PR panel and its single global `self.prs` (`details.rs`, `pulls.rs`), the PR tab (`render_prs_page`), the project chip (`render_project_row`) and Working-on progress (`remote_branches`). This drives work package 1. |
| t-keys | Sidebar search has no ×, no "filter active" indicator, and empty lists blame "your search and filter" when the page's own search is empty | major | Confirmed (`texted_prs`). Covered by WP2. |
| t-keys | Shortcuts exist but can't be discovered and differ between lists | minor | Confirmed. The Projects sheet shows only "O" next to the generic list keys. Covered by WP2. |
| t-onboard | "Next up: push" (sidebar) disagrees with Home's primary button "Create pull request"; there is no Push action | minor | Confirmed: `home.rs` `next_action` jumps from branch straight to PR. Covered by WP1. |
| t-onboard | "Working on it" / pinning is never explained | minor | Confirmed: no tooltip on the pin or unpin controls. Covered by WP3. |
| t-review | "Open with" lists every installed IDE regardless of language; the preferred IDE isn't a chip | minor | Confirmed: `scan::project` appends all installed IDEs with score 0 and removes `preferred` from the chips. Covered by WP11. |
| t-hub | The Working on ticket appears in three places (sidebar card, Needs you row, footer) with no hierarchy | minor | Confirmed: `render_context_card`, the `pinned-context` row in `render_view_list`, and the footer message. Covered by WP3. |

---

## 7. Sandbox artefacts and accuracy notes

| Finding | Verdict | Reason |
|---|---|---|
| F27 Rescan resets Last used | **Likely artefact** | The sandbox fakes "last used" via `.git/index` mtime. Testers' own git commands rewrite the index, and Ultira's reads don't (`GIT_OPTIONAL_LOCKS=0`). The underlying signal is still fragile. |
| F51 IDE order ignores your picks | **Mostly artefact** | IDE launches are intercepted, so IDE history never updates. The real issues are no own memory and too many chips. |
| F20 Cmd-, does nothing | **Unverified** | The binding exists. Reports came only via the sandbox key driver. Test by hand. |
| F32 Jira site change | Partly | The mock accepts any site. The silent "not applied" is real. |
| F04 / F24 Agents | Partly limited | The sandbox can't focus real terminals and has no real permission prompts. The product gaps are real. |
| F22 Inbox zero on 429 | Real | The 429 was injected, but the app's handling is the bug. |
| F10 Stale main | Real | Planted on purpose, and a common real-world state. |
| F16 No list keyboard nav | Partly inaccurate | Keys exist. Focus stays in search, and Home has none. |
| F31 Home sort | Partly inaccurate | Already sorted by status and priority; the swap was a tie. |
| F19 SHOP-149 not counted | Partly by design | An Idle agent was in that worktree. |
| F59 Branch order | Partly inaccurate | It is by recency, just not explained. |
| t-dev cross-sandbox screenshot | **Harness bug** | `sbx drive t-dev shot` returned `target/sbx/t-hub/shots/0005.png`. Check how `sbx` resolves the socket and shots folder under load (`scripts/sandbox/sbxlib.py`). |

---

## 8. Implementation plan

The work packages are ordered by value per unit of effort. Effort: **S** ≤ 1 day, **M** 2 to 4 days, **L** 1 to 2 weeks. Every approved finding is covered exactly once. File paths are under `crates/`.

### WP1 · One ticket context: right ticket, right PR · **M** · risk low-medium
**Goal.** No screen ever shows data from a ticket other than the one it is about. This rebuilds the trust lost to the top bugs.
**Findings.** F08, F09, F34, F28, F58, F37 (plus t-dev's root-cause note and t-onboard's Next-up note).
**Changes.**
1. `ultira-app/src/dialog.rs` `open_pr_dialog`: resolve the ticket **from the branch** (`ultira_git::issue_key(&branch)`), and look up its summary in `issues`, `context` or `current_issue` only when the key matches. Description and title are empty or the branch name when there is no match. Skip the Jira link when the repo's provider is GitHub and the remote isn't in the Jira workspace (or at least show it as a removable chip). *This alone fixes F08 and is about 10 lines; ship it first.*
2. Replace the single `prs: Found` + `prs_key` with `prs_by_ticket: HashMap<String, Found>` (or keep `prs` but always check `prs_key == key` before rendering). `tickets.rs` `select_issue` always calls `load_prs` (remove the `pr_tab == Ticket` condition). `details.rs:72` drops the `|| self.pr_tab == PrTab::Ticket` clause and renders "Looking for pull requests…" until `prs_key == key`.
3. Add one helper, `Hub::prs_for_ticket(key)` = union of the ticket list, `mine` and `reviewing` (as `prs_mentioning` does), and use it on Home, the ticket panel, server branch rows and the PR tab, so they all agree.
4. Add `Hub::pr_for_branch(project, branch)` searching the same union by `source_branch` + `pr_in_project`. Use it in `projects.rs` (branch rows) and `details.rs` (local/server branch rows): show `#217 draft` and offer **Push** when `unpushed > 0`, **Create PR** only when no open or draft PR exists.
5. `projects.rs` `render_project_row`: chip = `issue_key(HEAD)` only, plus a small "working on" dot when the pinned ticket's branch exists in the repo.
6. `pulls.rs` `render_prs_page` and `shell.rs`: label the third tab "Ticket: KEY" and bind it to the pinned ticket (fall back to the open ticket only while you are on its page).
7. Make one `fn work_progress(&self, key) -> Progress` used by both `shell.rs` `context_steps` and `home.rs` `render_working_on`. Compute "pushed" from the branch's upstream (`ultira_git::upstream`), not `self.remote_branches`. Give the PR step sub-states (draft, reviews x/y, build failing), and make the primary button follow "Next up" (Push → Create PR → …).
**Acceptance (sandbox).**
- Open PAY-311, then Projects › infra-ansible › OPS-91 branch › Create pull request: the title is "OPS-91 …", the description mentions OPS-91 only, and there is no PAY-311 text.
- dotfiles › starship-prompt › Create PR: empty description, no Jira link.
- Open PAY-311, then OPS-91 from Home: OPS-91's panel never lists #217 (not even briefly), and shows "Looking…" and then the right list.
- PAY-318 and PAY-311 pages show #216 and #217 without a visit to the PR page, and no Create PR icon on their branches.
- payments-api › feature/PAY-311-retry-webhooks shows "#217 draft · 1 to push" and a Push action.
- Pin SHOP-151 while web-shop is on SHOP-142: the Branch column chip says SHOP-142.
- PAY-311 Working-on says "Next up: fix build" (draft and failing build).

### WP2 · Predictable search and navigation (phase 1) · **S** · risk low
**Goal.** Searching never leaves a hidden filter behind, and section keys always land on the list.
**Findings.** F12, F46, F17, F45, F57, F16, F20 (plus t-keys' two missed items).
**Changes.**
1. `hub.rs`: stop combining the sidebar query with page filters. The sidebar `search` no longer feeds `apply_filter`, `texted_prs` or `filtered_issues` (until WP6 makes it a palette, it filters only the page it was typed on, and is cleared by `set_view`). Remove the auto-jump to Tickets on typing. `apply_filter` must not change `selected` while `project_open` (no project jump).
2. `shortcuts.rs` `FocusSearch`: select all existing text. `dismiss`: if the focused search has text, clear it first; a second Esc leaves the field. Add a × button to the sidebar field and a "Clear search" action to every "No matches" empty state.
3. `refocus_on_page_change`: on a page change, move focus to the page (not the search) unless the change came from typing, so j/k work right after navigating.
4. `go_to` and `render_rail`: always reset `ticket_open`/`project_open` (the list first). Back (⌘[) returns to the detail page.
5. `shell.rs`: give the sidebar input a visible focus ring (drop `.appearance(false)` or add an accent border when focused). Shorten the placeholder to "Search…".
6. Home: add page shortcuts (j/k over My tickets, Enter). Show key hints in tooltips ("Open in IDE (O)").
7. F20: test Cmd-, by hand. Add a "Settings…" app-menu item bound to Cmd-,.
**Acceptance.**
- Home › Cmd-K › "PAY-311" › Esc: the field is empty. Cmd-4: all 7 projects show, and the Projects filter box is empty.
- Cmd-K twice then typing replaces the text.
- On a project page, typing in search never changes the project.
- From a ticket page, Cmd-2 shows the Tickets list.
- After Cmd-K the field shows a focus ring.
- After navigating with the mouse, j/k move the cursor on Projects.
- Cmd-, opens Settings from the PR page.

### WP3 · Honest Home and sidebar · **S/M** · risk low
**Goal.** Home never claims "nothing to do" when it doesn't know, and every count means one thing.
**Findings.** F22, F30, F01, F33, F31, F06, F43, F21, F03 (labels, keys, grouping, dedupe; the inclusion rule moves to WP10). Plus t-onboard's "Working on unexplained" and t-hub's "three places".
**Changes.**
1. `home.rs`: the Needs your review card shows "—" plus "Bitbucket unavailable · retrying" when `reviewing.errors` is non-empty or nothing has loaded yet. `render_home_prs` hides "Inbox zero" while there are errors or loading. Same for the PR page and the rail badge.
2. `home.rs`: replace "All caught up." with a setup card while Jira or a PR provider isn't connected (steps: Jira, Bitbucket/GitHub, projects folder found, agents detected). It disappears once everything is done.
3. `home.rs` `render_home_tickets`: move the PR pill into the metadata `h_flex`, give the title `flex_1` with a tooltip, and narrow the status column. In `pr_row`, order chips by severity and collapse the rest into icon counts.
4. Give Home its own ticket list (`home_issues`, always `IssueQuery::Assigned`), independent of the Tickets view. The rail badge uses that list and a neutral colour, with a tooltip "7 in progress".
5. Show the Home sort ("In progress · priority"). The Working on card is clickable when empty, with a picker of in-progress tickets and a one-line explanation of pinning. Add tooltips on the pin/unpin controls. Drop the pinned row from Needs you (it already has its card) and the footer repeat.
6. `tickets.rs`: header "Tickets · Assigned", no greeting, no review tile. Keep the views in the sidebar only, and hide the Assignee column in Assigned.
7. `shell.rs` `render_view_list`: group headers (Agents waiting · Reviews · In progress), the key on every row, a reason tooltip, one row per ticket.
8. Copy: pluralise ("1 ticket", "1 folder", "1 task"), and say "You approved" for the current user (match against `my_names`).
**Acceptance.**
- `sbx ctl NAME ratelimit on`, then restart: Home never shows 0 or "Inbox zero" for reviews, but "—" and the retry note.
- `--profile fresh`: Home shows the setup card, not "All caught up".
- PAY-311's title shows at least 30 characters next to "#217 draft".
- Switching Tickets to Watching leaves Home and the badge at Assigned numbers.
- Needs you shows headed groups and keys, and OPS-91 at most once.

### WP4 · Safe branch and worktree operations · **M** · risk medium (touches git writes)
**Goal.** No git action surprises the user: right base, nothing carried along or deleted silently, agents protected.
**Findings.** F10, F11, F26, F23, F25.
**Changes.**
1. `ultira-git/src/lib.rs` `checkout_branch`: for a *new* branch, run `git fetch origin <default>` (short timeout, `GIT_TERMINAL_PROMPT=0`) and branch from `origin/<default>`. If the fetch fails, branch from the local default but return a warning. Return `{ base, behind }` so the UI can say "from origin/main (local main is 2 behind)". Add an optional `base` parameter for a future picker.
2. Show the base in the tooltip and context card (`projects.rs` `render_context_embed`, `details.rs` `branch_place`) and in the agent dialog note ("new branch PAY-330-… from origin/main · new worktree").
3. `RepoStatus::checkout_plan`: when the main checkout has untracked files, the plan returns `Plan::AskFirst(n)` (or the UI shows a confirm "2 untracked files will come along to master: Switch anyway / New worktree"), and the tooltip mentions them.
4. Worktree removal (`projects.rs`, `cleanup.rs`): the armed state shows the outcome in the button text, "Remove worktree + delete merged branch PAY-290" vs "Remove worktree (keep branch)", and the user can untick branch deletion. The result toast (WP5) names both.
5. Block removal when a non-Done agent's cwd is inside the worktree ("Claude session SHOP-149 is in this worktree; stop it first"), or ask twice. `agents.rs`: when `!agent.cwd.exists()`, mark the agent Done with outcome "worktree removed", and allow `dismiss_agent` for Idle/Stalled agents too.
6. `agent_dialog.rs`: in the project list, flag rows whose planned worktree hosts an active agent. Default to "Go to existing agent" or a new worktree with a `-2` suffix.
**Acceptance.**
- payments-api › Create branch for PAY-330: `git -C … log -1` equals `origin/main` (898361f in the seeded world), and the tooltip says "from origin/main".
- infra-ansible with untracked files › switch to master asks first.
- Removing PAY-290's worktree says beforehand that the branch will be deleted, and offers keeping it.
- SHOP-149's worktree (Claude idle) can't be removed without a warning, and after removal no "Idle · master" ghost remains.
- On PAY-311, A warns that an agent is waiting in `claude/PAY-311-backoff-jitter`.

### WP5 · Visible feedback · **M** · risk low
**Goal.** Every action tells you clearly what happened, and errors sit next to their cause.
**Findings.** F05, F41, F32, F35, F49.
**Changes.**
1. Add a toast stack to `shell.rs` (bottom-right, 4 to 6 s, an action link, Undo where possible). Add `Hub::toast(kind, text, action)` and move side-effect call sites from `set_message` to it (PR opened, comment added, agent started, worktree removed, switched, MCP added). Keep the footer for sync state only, and clear it on page change.
2. Refresh buttons on every page show a spinner while the relevant `*_loading` flag is set. Store `last_sync` per provider in `forge_status` and show "Updated 12 s ago" next to review counts.
3. `settings.rs` `save_jira`: when the site or email changed and the token field is empty, show an inline error under the token field ("A new site needs its API token") and don't show "Connected" for a config that wasn't applied. The status line names the site.
4. `save_forge`: map 401 to a plain sentence tied to the token field. Settle the footer on success or failure, and hide Disconnect until a connection exists.
5. MCP card (`agents.rs` `render_agent_settings`, `mcp.rs`): detect registration (`claude mcp list` or reading `~/.claude.json`) and show "Registered for Claude Code (user scope) · Remove". Fix the "registered below" copy.
**Acceptance.**
- Create PR from the Working-on card shows a toast "PR #90 opened · View" with full text.
- Wrong Bitbucket token gives an inline red message under the token field, and the footer doesn't stay on "Connecting…".
- Jira site changed with an empty token gives an inline error, and the header and status agree.
- After "Add to Claude Code", reopening Settings shows "Registered".

### WP6 · A real Cmd-K palette · **L** · risk medium (new component)
**Goal.** One launcher that works the same everywhere.
**Findings.** F02.
**Changes.** A new `palette.rs` modal (reuses the `Modal` key context). One query, results grouped as Tickets (loaded `issues` plus a direct key lookup via `jira.issue` for exact keys, as `tickets.rs` already does with `direct_key`), PRs (`mine` + `reviewing` + by number), Projects, Branches (`status.branches` across projects), Agents, and Actions (the `shortcuts.rs` table). ↑/↓, Enter opens, Cmd-Enter opens in the IDE, Esc closes and restores focus. The sidebar field becomes a button that opens the palette. Page lists keep their own `/` filter.
**Acceptance.** From any page: Cmd-K › "SHOP-155" › Enter opens the ticket. "217" › Enter shows PR #217. "mobile" › Cmd-Enter opens mobile-app in its IDE. "design" lists the design-system project. Esc returns to the page unchanged, and no list is left filtered.

### WP7 · Agents you can act on · **L** · risk medium (AppleScript, many terminals)
**Goal.** Every agent row leads somewhere useful and says why it needs you.
**Findings.** F04, F24, F47, F48.
**Changes.**
1. `ultira-agents/src/launch.rs`: have `iterm_script` return `id of current session of w` and persist `{session_id → terminal, tab id}`. For agents Ultira didn't start, find the TTY via `ps -o tty= -p <pid>` and select the iTerm2 or Terminal.app session with that TTY through AppleScript. WezTerm: `wezterm cli list` / `activate-pane`. Fallback: "Copy resume command" (`cd <cwd> && claude --resume <session_id>`) and "Open new terminal here with resume".
2. `ultira-agents`: add `pending: Option<String>` and `last_message: Option<String>` read from the transcript tail (the last assistant text, a pending `tool_use` name and input summary). Map `status` to plain labels in one place, and use them in tooltips.
3. `agent_row`: one consistent click (focus or open), plus a ⋯ menu: Focus · Copy resume command · Show changes (list `git status` files of `cwd`) · Dismiss. Show the second line "Asks to run `go test ./...`" for NeedsInput.
4. `View::Agents` (Cmd-5): all agents with state and repo chips, last message, leftovers (dirty, ahead) and bulk dismiss of Done. An agent dot on ticket rows.
5. `dismiss_agent`: toast with Undo; when work is left over, keep it visible on the project page ("Left behind by OPS-91 agent: 2 files").
**Acceptance (sandbox; terminal focus needs a manual check outside the sandbox).**
- Clicking the PAY-311 terminal agent logs a focus or resume action in `actions.log` (new intercept kind `terminal-focus`) instead of reopening the ticket.
- Its row shows its last message, and the tooltip says "Waiting for your input", not `requires_action`.
- Cmd-5 lists all agents with filters.
- Dismissing OPS-91 Done shows Undo.

### WP8 · Git sync visibility and branch cleanup · **M** · risk low-medium
**Goal.** Ultira works as a real multi-repo git dashboard.
**Findings.** F15, F29, F19, F53, F50, F59, F56.
**Changes.**
1. `ultira-git` `status`: parse `%(upstream:track)` into `BranchInfo { ahead, behind }` and keep `has_upstream`. Project rows show ↑n ↓m on HEAD. Branch rows show ↑/↓, "local only", "merged" and "gone" chips. Add an "Unpushed" stat card and filter.
2. A new `ultira_git::delete_branch(repo, name)` using `git branch -d` (refuses unmerged). Per-row delete on merged or gone branches, plus "Delete N merged branches" in the Branches header. Hide Create PR for merged branches (uses WP1's `pr_for_branch`).
3. Branch rows: separate **Switch** (checkout icon, double-click, Enter) from **Open in IDE**. Sort current first, then default, then by recency, and label the sort.
4. Worktrees: label the main checkout "primary · ~/Projects/web-shop", show the short SHA for detached worktrees, and disable Open when `missing`.
5. Cleanup hint opens a sheet listing each cleanable worktree, its reason and leftovers, with Remove/Keep (or scrolls to and highlights Worktrees). Say "skipped: agent inside" for SHOP-149.
6. Project ⋯ menu: Reveal in Finder, Open in Terminal, Copy path, Fetch, Pull (fast-forward only). Add intercepts in `sandbox.rs`.
**Acceptance.**
- infra-ansible OPS-91 shows ↑1. payments-api main shows ↓2. SHOP-151 shows "local only". OPS-94-registry-tls shows "gone" with a delete action that works, and refuses an unmerged branch.
- Double-clicking a branch switches without opening an IDE (no `ide` line in `actions.log`).
- The cleanup hint lands on the worktrees.

### WP9 · A smooth start-of-work flow · **M** · risk low
**Goal.** "I'm starting PAY-330" takes one step, not four, and teammates can see it.
**Findings.** F18, F36.
**Changes.** Extract the agent dialog's project picker (`agent_candidates`, `agent_branch`, the plan note) into a shared component. "Create a branch" (`details.rs`) and the Working-on card open a **Create branch** dialog with that picker, the base (WP4) and the branch name. Both dialogs get remembered checkboxes: "Move to In Progress" (picks the matching `Transition` from `self.transitions`) and "Assign to me". "Work on this" gets a tooltip, and replacing a pinned ticket shows a toast with Undo.
**Acceptance.** On PAY-330, "Create a branch" opens a dialog with payments-api preselected. Confirming creates the branch from origin/main, and Jira (`sbx ctl NAME state`) shows PAY-330 In Progress. Pinning SHOP-151 over PAY-311 shows "Undo".

### WP10 · An honest review queue and PR detail · **L** · risk medium (provider API)
**Goal.** Ultira can run a review day: what needs me, why things are blocked, and act without leaving.
**Findings.** F13, F38, F14, F40, F42, F39, F44, plus F03's inclusion rule.
**Changes.**
1. `ultira-forge`: record the user's latest review state and its commit per PR, and the PR's head commit. Split `reviewing` into Needs you / Updated since your review / You approved / Waiting on author / Drafts. Counts everywhere (Home, rail, sidebar) use "Needs you".
2. One exclusive `PrOverall` (Ready to merge · Blocked (why) · Waiting for review · Draft) as the primary badge and in the summaries ("1 ready · 2 blocked · 1 waiting").
3. A PR preview pane (Space/Enter) with data already fetched by `forges.enrich` (reviewers and states, builds with names and links, tasks), plus latest comments. Open in Bitbucket becomes secondary.
4. Row context menu and keys: Check out in worktree + open IDE (`checkout_branch` on `source_branch`), Copy branch, Approve, Merge when ready.
5. A sort control (Updated / Waiting longest / Priority) and a Hide drafts chip. Stat cards apply their filter, and avatars get "Name – state" tooltips.
6. Needs you inclusion rule: agents waiting · reviews that need you · your PRs blocked (changes requested, build failed) · @mentions · new assignments. Activity panel from the `watch.rs` ledger, with unread dots.
**Acceptance.**
- PRs Sam approved without new commits don't count in "Needs your review".
- SHOP-142 shows "Blocked: changes requested by Maria · 1 task open". PAY-318 shows "Ready to merge".
- Space on PAY-305 shows its failed build name and its 5 comments.
- "Check out" on PAY-305 creates a worktree and logs an IDE open.
- Needs you lists MOB-198 (build failed).

### WP11 · Polish and settings backlog · **S each** · risk low
**Findings.** F07, F27, F51, F52, F54, F55, F60.
**Changes.**
- F07: replace the bundle-script hint with "Requires the installed Ultira.app", shown only when delivery fails, and add per-kind notification toggles in `Config`.
- F27: store Ultira's own last-open time per project, and rank by it and IDE history before `.git/index` mtime.
- F51: remember the IDE picked per project ("Set as default"), list only language-relevant IDEs, put the rest under "More…", and include the preferred IDE as a chip.
- F52: tooltips on every `.truncate()` element showing branch, path or title (a `ui::truncated(text)` helper).
- F54: Projects stat cards toggle filters, "No projects match" with Clear, and Esc clears.
- F55: Settings › Projects can add or remove roots, exclusions and hidden projects, and shows paths with `~`.
- F60: hide Needs you in Settings and dots on non-integration sections, and give each section its own subtitle.
**Acceptance.** Each item can be checked visually in a fresh sandbox (plurals, tooltips, Settings without Needs you, a custom root added and scanned).

### Order and rough size

| # | Package | Effort | Approved findings |
|---|---|---|---|
| 1 | One ticket context | M | F08 F09 F34 F28 F58 F37 |
| 2 | Predictable search and navigation | S | F12 F46 F17 F45 F57 F16 F20 |
| 3 | Honest Home and sidebar | S/M | F22 F30 F01 F33 F31 F06 F43 F21 F03 |
| 4 | Safe branch and worktree operations | M | F10 F11 F26 F23 F25 |
| 5 | Visible feedback | M | F05 F41 F32 F35 F49 |
| 6 | Cmd-K palette | L | F02 |
| 7 | Agents you can act on | L | F04 F24 F47 F48 |
| 8 | Git sync visibility and cleanup | M | F15 F29 F19 F53 F50 F59 F56 |
| 9 | Start-of-work flow | M | F18 F36 |
| 10 | Review queue and PR detail | L | F13 F38 F14 F40 F42 F39 F44 |
| 11 | Polish and settings | S each | F07 F27 F51 F52 F54 F55 F60 |

**Quick wins to ship this week** (each under an hour, all inside WP1 to WP4):
- F08 description guard (`dialog.rs`)
- F22 `reviewing.errors` check (`home.rs`)
- F09 always `load_prs` in `select_issue` and drop the `|| pr_tab == Ticket` clause
- F28 chip from HEAD
- F46 Esc clears the search, and Cmd-K selects all
- F17 section keys reset to the list
- F11 armed-button text names the branch
- F07 and F21 plurals and copy

---

## 9. Before the next study

- **Fix the sbx cross-talk:** a `drive` call for one sandbox returned another sandbox's screenshot path. Run at most two or three sandboxes per machine, or queue drive commands.
- Re-run t-dev and t-keys. Together they had 20 interactions, so their scores mean little.
- Add a sandbox intercept for terminal focus (WP7) and stop faking "last used" via the index mtime, or document it (F27).
- Check by hand: Cmd-, (F20), and real terminal focus (F04).
