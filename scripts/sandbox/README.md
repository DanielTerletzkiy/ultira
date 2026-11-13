# Ultira sandboxes

A sandbox is a complete fake world for one Ultira instance: a fake Jira Cloud, Bitbucket Cloud and
GitHub (`mock.py`), real git repositories with history, branches and worktrees, JetBrains and
VS Code history, running Claude Code sessions, and a timeline of things that happen while someone
uses the app. The app runs with `HOME` pointing into the sandbox and drives nothing outside it:
IDE windows, browser tabs, notifications, terminals, the clipboard and `claude mcp add` are
written to `SBX/actions.log` instead. You (or an agent) operate the app through a socket:
screenshots, clicks, keys, typing.

Built for blind UX tests: a tester gets a persona and a running sandbox, and nothing else.

Python 3.9+ standard library, bash and `/usr/bin/git` only. Nothing talks to the network except
`127.0.0.1`.

## Quick start

```sh
S=scripts/sandbox/sbx
$S new alice                        # build the world (~40 s), profile "configured"
$S start alice                      # fake services + agent sessions + the app; waits for the window
$S shot alice                       # → …/target/sbx/alice/shots/0001.png
$S drive alice click 120 64
$S drive alice key cmd-k
$S drive alice type "SHOP-142"
$S log alice                        # what would have happened outside the app
$S stop alice                       # or: $S rm alice
```

`sbx new bob --profile fresh` is a new user: repositories, IDEs and agents are there, but Jira,
Bitbucket and GitHub aren't connected yet.

The app binary is `target/sbx/bin/ultira` of the main checkout (`SBX_BIN` overrides it). Build it
with the sandbox hooks (the `screenshot` feature turns on `ultira-atlassian/sandbox`,
`ultira-forge/sandbox` and `ultira-agents/sandbox`):

```sh
cargo build --release -p ultira-app --features screenshot
mkdir -p target/sbx/bin && cp target/release/ultira target/sbx/bin/ultira
```

Sandboxes live in `target/sbx/<name>/` of the main checkout (also when `sbx` runs from a linked
worktree; `SBX_ROOT` overrides). Names: `a-z0-9_-`, up to 32 characters, not `bin`.

## sbx

| Command | What it does |
|---|---|
| `sbx new NAME [--profile fresh\|configured] [--force]` | Builds the world (`world.py`). `--force` stops and deletes an existing one first. |
| `sbx start NAME [--no-app] [--time-scale X] [--no-timeline] [--timeout S]` | Starts `mock.py` on a free port, one sleeping process per Claude Code session (registered in `~/.claude/sessions/<pid>.json` with fresh times), then the app with the environment below. Waits until the drive socket answers `{"cmd":"size"}` (90 s); on failure prints this run's `app.log` and cleans up. `--no-app` runs only the fake world. `--time-scale 0.05` makes the 3-minute event fire after 9 s. |
| `sbx stop NAME` / `sbx stop-all` / `sbx rm NAME` | Asks the app to quit (`{"cmd":"quit"}`), then stops it, the mock and every agent process (also those the app started for "Start agent", listed in `SBX/agent-pids`). `rm` deletes the sandbox. |
| `sbx status` | Sandboxes, their profile, what runs, how many side effects were logged. |
| `sbx drive NAME shot [PATH]` | Screenshot (PNG, 1 px = 1 point). Default `SBX/shots/NNNN.png`; prints the path. `sbx shot NAME [PATH]` is the same. |
| `sbx drive NAME click X Y [--mods cmd-shift]`, `dblclick X Y`, `rclick X Y`, `move X Y` | Mouse, in window points (the window is 1280×820). |
| `sbx drive NAME scroll X Y DY [DX]` | `DY > 0` scrolls the content down. |
| `sbx drive NAME key COMBO` | One keystroke: `cmd-k`, `enter`, `escape`, `shift-tab`, `down`, … Punctuation as is or by name (`cmd-,` or `cmd-comma`). The reply says whether something handled it. |
| `sbx drive NAME type TEXT…` | Types text (the words are joined with spaces). |
| `sbx drive NAME wait MS` / `size` / `quit` | |
| `sbx log NAME [-n N] [-f] [--mock\|--app]` | `actions.log` (default), the mock's request log, or the app's stdout/stderr. |
| `sbx ctl NAME state\|events\|log` | The fake world's state, the timeline (with what fired when), the mock's log. |
| `sbx ctl NAME event EVENT` | Fires a timeline event now (once). |
| `sbx ctl NAME ratelimit on\|off\|auto` | Bitbucket answers 429 to everything (`on`), never (`off`), or as the timeline says (`auto`). |
| `sbx ctl NAME mergeability 403\|404\|500\|off` | Bitbucket's `mergeability/checks` answers like a token without the scope (403), a server without the endpoint (404) or unavailable custom checks (500), until `off`: Ultira can't read the merge checks ("Approved · checks unknown"), and a merge still meets Bitbucket's enforcement. |
| `sbx ctl NAME jira 401\|403\|429\|503\|slow\|off` | Jira answers every request like a revoked token (401), a captcha lock (403), a rate limit (429, `Retry-After: 120`) or an outage (503), or answers it 2 s late (`slow`), until `off`. |
| `sbx ctl NAME ask AGENT [COMMAND…]` | A running session (world agent id like `a-pay311`, or a session id) shows a permission prompt to run COMMAND (default `npm test`), running the PermissionRequest hooks like Claude Code. |
| `sbx ctl NAME notification ACTION\|click [TAG]` | Chooses ACTION (`allow`, `deny`, `reply`, `open`, `jira`, `ticket`…) on the latest logged notification that offers it, or clicks its body (`click`), as macOS hands it to the app; TAG picks the notification tagged so instead. Goes to the app's drive socket. |
| `sbx env NAME` / `sbx path NAME` | The app's environment as `export` lines (to run it under a debugger), the sandbox folder. |

Drive commands print the app's JSON reply; errors exit non-zero with a message (1: usage, 2: the
app/socket). The whole command may also be quoted as one argument: `sbx drive NAME "click 120 64"`.

## What the app gets

`sbx start` runs the app with exactly this environment (nothing inherited from your shell):

| Variable | Value |
|---|---|
| `HOME` | `SBX/home` (config `SBX/home/Library/Application Support/ultira/config.json`, projects in `SBX/home/Projects`, agents in `SBX/home/.claude`) |
| `ULTIRA_SANDBOX` | `SBX`: secrets in `SBX/vault.json` (flat `{account: secret}`), side effects to `SBX/actions.log` |
| `ULTIRA_SANDBOX_JIRA` | `http://127.0.0.1:PORT` (all Jira calls, whatever site was typed) |
| `ULTIRA_SANDBOX_BITBUCKET` | `http://127.0.0.1:PORT/bitbucket/2.0` |
| `ULTIRA_SANDBOX_GITHUB` | `http://127.0.0.1:PORT/github` |
| `ULTIRA_SANDBOX_BITBUCKET_SERVER` | `http://127.0.0.1:PORT/bitbucket-server` (always 404: Acme has none) |
| `ULTIRA_DRIVE` | `SBX/drive.sock` (one JSON line in, one out) |
| `ULTIRA_MCP_SOCKET` | `SBX/mcp.sock` |
| `ULTIRA_SIZE` | `1280x820` |
| `CLAUDE_CONFIG_DIR` | `SBX/home/.claude` |
| `PATH` | `SBX/bin:/usr/bin:/bin:/usr/sbin:/sbin` (like an app started from Finder, plus the stand-ins below) |
| also | `USER`, `LOGNAME`, `SHELL=/bin/zsh`, `LANG`/`LC_ALL=en_US.UTF-8`, `TMPDIR=SBX/tmp/`, `TERM`, `GIT_CONFIG_NOSYSTEM=1`, `RUST_BACKTRACE=1` (`RUST_LOG` passes through) |

`actions.log` lines are `<rfc3339>\t<kind>\t<detail>`. The app writes kinds like `browser`,
`notification` (`title — body · tag TAG · actions ID “Label”, …`), `notification-dismiss` (TAG: taken
back, nothing can be done from it any more), `ide`, `agent`, `agent-end` (a session ended), `clipboard`, `terminal-focus` (a
terminal agent's tab brought to the front), `terminal` (a terminal window opened in a folder),
`finder` (Reveal in Finder), `terminal-input` (what Ultira would type into an agent's tab:
`iTerm2 (ttys123) · session <id> · types “…”, then Return` or `· presses Esc`), `agent-stop` (a
terminal session Ultira would end) and `claude-settings` (Claude Code's user settings changed,
e.g. Ultira's PermissionRequest hook added; the sandbox's own `SBX/home/.claude/settings.json`
really is written).
Two more come from the sandbox's safety nets:

- `exec`: `SBX/bin` holds stand-ins for `open`, `osascript`, `pbcopy`, `gh` (always "not logged
  in"), `claude` (also as `SBX/home/.local/bin/claude`, where Ultira looks for the CLI), `code`,
  `cursor`, `zed`, JetBrains launchers, `say`, `afplay`, `terminal-notifier`. They only log. An
  `exec` line means something reached a command the app's own sandbox hooks should have caught.
- `git-ssh`: git's ssh (`core.sshCommand`, also `SBX/bin/ssh`) serves `git@bitbucket.org:acme/…`
  and `git@github.com:sam-rivera/…` from the local bare repos in `SBX/remotes/`, so `git fetch`
  works offline; any other host is refused. Pushes go straight to the bare repos through
  `url.<SBX/remotes/…>.pushInsteadOf` (in every repo's `.git/config` and in `SBX/home/.gitconfig`),
  so `git remote get-url origin` still shows the Bitbucket/GitHub URL the app parses.

`SBX/home/Applications` is a symlink to your real `~/Applications`, so Toolbox-installed JetBrains
IDEs are detected (read-only; launching them is intercepted). `/Applications` is read directly.

## Files in a sandbox

```
SBX/world.json      the generated world (read by mock.py and sbx)
SBX/state.json      the mock's live state (tickets, PRs, fired events…); survives stop/start
SBX/pids.json       what sbx started: mock (+port), app, agent sleepers
SBX/mock.json       the mock's port and pid; mock.log: every request; mock.out: its stdout
SBX/app.log         the app's stdout/stderr (one "===== sbx start" section per run)
SBX/actions.log     side effects that didn't happen
SBX/shots/          screenshots
SBX/home/           the fake $HOME;  SBX/remotes/: bare repos;  SBX/bin/: stand-ins;  SBX/tmp/
SBX/vault.json      the app's secrets (profile "configured", or after connecting)
SBX/.sbx-sandbox    marker: `sbx rm` / `sbx new --force` only ever delete folders that have it
```

## The world

### Persona (for testers)

You are **Sam Rivera** (`sam.rivera@acme.dev`), senior engineer at Acme: web shop, payments,
some infrastructure. Jira Cloud is **acme.atlassian.net**; Bitbucket Cloud logs in with the same
email. Any API token works (an Atlassian-looking one is most natural, e.g.
`ATATT3xFfGF0aB1cD2eF3gH4iJ5kL6mN7oP8qR9sT0`), except the literal token `wrong`, which is rejected
(401) to test error handling. GitHub (personal: `sam-rivera`) takes any token. The "configured"
profile is already connected to Jira and Bitbucket, refreshes every 60 s and has notifications on.

### People

Sam Rivera (me) · Alex Kim (frontend lead) · Priya Natarajan (payments lead) · Jonas Weber
(platform) · Maria Lopez (frontend/QA) · Chen Wei (mobile) · Acme Pipelines (CI bot). No avatar
images anywhere: Ultira shows initials.

### Jira spaces and tickets

SHOP (Web Shop), PAY (Payments), OPS (Platform Ops), MOB (Mobile), **LEG** (Legacy CMS, last
change ~8 months ago: hidden as dormant with the default 90 days), **OLD** (Old Intranet,
archived: always hidden). 36 tickets of every type (Epic, Story, Task, Bug, Sub-task with
parents), priorities Highest…Lowest, statuses Backlog → Selected for Development → In Progress →
In Code Review → QA → Done / Rejected (only the workflow's transitions are offered), labels,
weeks of history, rich descriptions (headings, marks incl. strike and colour, links, code blocks,
panels of every kind, tables, tasks, decisions, mentions, status lozenges, dates, expands,
quotes, rules, cards, media) and 0–4 comments, several mentioning Sam. SHOP-139 (reported by Sam)
was Rejected.

Assigned to Sam and open (12 visible): SHOP-142 Coupon codes (In Code Review, PR #87), SHOP-144
(sub-task), SHOP-149 (QA), SHOP-151 Cart badge bug (local branch only), SHOP-155 Safari iframe bug,
PAY-311 Webhook retries (Highest, draft PR #217, agent working on it), PAY-318 (PR #216), PAY-322,
PAY-327, OPS-91 Backup skips orders schema (Highest), OPS-99, MOB-198 (PR #131, red build). Plus
LEG-38, LEG-41 (dormant) and OLD-12 (archived), which Ultira hides. Reported by Sam: 10; watched: ~20;
recently viewed: 10 (SHOP-142 first). `issueHistory()` grows with every ticket the app opens.

### Repositories (`SBX/home/Projects`)

| Repo | Stack, IDE | State |
|---|---|---|
| web-shop (Bitbucket `acme/web-shop`, main) | React/TS; WebStorm history; `.idea/icon.svg` | On `SHOP-142-coupon-codes` with 2 modified + 1 untracked file (the waiting agent's fix). `SHOP-133-chf-rounding`: merged, remote branch deleted. Worktree `web-shop.worktrees/SHOP-149-delivery-estimate` (merged, remote deleted, idle agent in it). Worktree `web-shop.worktrees/SHOP-151-cart-badge-count`: local-only branch, 2 commits, never pushed. Remote also has Maria's `SHOP-160-lazy-images`, Alex's `feature/SHOP-137-share-wishlist`, the bot's `deps/axios-1.7.9`, declined `experiment/rsc-pdp`. |
| payments-api (main) | Go; GoLand history | On `main`, clean, **2 behind**. `feature/PAY-311-retry-webhooks` 1 commit ahead of its upstream. Claude Code worktree `payments-api/.claude/worktrees/pay-311-backoff-jitter` (branch `claude/PAY-311-backoff-jitter`, 1 commit + 2 uncommitted; `.claude/` in `.git/info/exclude`). `payments-api.worktrees/PAY-290-sepa-instant`: folder deleted by hand (prunable), branch merged + remote gone. `PAY-318-…` tracking, `PAY-322-rotate-adyen-creds` new without commits. |
| infra-ansible (**master**) | Ansible + Python; VS Code history | On `OPS-91-backup-orders-schema`, 1 ahead, **only untracked files**. `OPS-94-registry-tls` merged + gone. Remote also has Sam's `OPS-99-retry-queue-alert` (PR #60, not checked out). Worktree `infra-ansible.worktrees/spike-vault-agent`: local branch untouched for about two months. |
| mobile-app (**develop**) | Kotlin/Android (Gradle KTS); no IDE history → IntelliJ suggested | On `develop`. `MOB-198-kotlin-2.1` tracking (PR #131). Worktree `mobile-app.worktrees/release-3.14.0`: **detached HEAD** at tag `v3.14.0`. |
| design-system (main) | TS; WebStorm history | `chore/storybook-8`: local-only commit, never pushed. |
| data-pipeline (main) | Python; no history → PyCharm suggested | `fix/dedupe-late-events` tracks a declined PR's branch. |
| dotfiles (GitHub `sam-rivera/dotfiles`) | shell/lua; VS Code history | `starship-prompt` tracking (draft PR #3). |

Histories are real: months of commits by the right people at working hours on working days,
Bitbucket-style merge commits ("Merged in … (pull request #N)", "Approved-by: …").
Remote URLs are `git@bitbucket.org:acme/<repo>.git` / `git@github.com:sam-rivera/dotfiles.git`.

### Pull requests

Bitbucket, 23: Sam's open ones — web-shop#87 (Alex approved, Maria pending, 1 of 2 tasks open,
build 3/3), payments-api#216 (Priya approved, Jonas pending), payments-api#217 (draft, build
running), mobile-app#131 (build failed 2/3), infra-ansible#60 (OPS-99: build 1/1, Jonas approved,
3 pending, but the branch asks for 2 approvals: "5 of 6" merge checks, Bitbucket refuses the merge
with "1 failed merge check", like check24/thv-infrastructure #192). Waiting for Sam — web-shop#84 (Alex), web-shop#88
(bot), payments-api#212 (2 of 3 tasks open), infra-ansible#59, mobile-app#129 (draft); already
reviewed by Sam — payments-api#214 (changes requested, build failed), design-system#42
(approved). Plus merged and declined ones. GitHub (dotfiles): #3 draft by Sam, #4 dependabot
asking Sam to review, #2 merged. New PRs from Ultira work when the branch was pushed (the mock
checks the bare repo: "Branch not found" otherwise, "There are no changes to be pulled" for no
commits, a duplicate is refused); they get the repo's default reviewers and a pipeline that
finishes after 2 minutes.

Merge checks are each repository's `merge_checks` (content.py), evaluated live by
`GET …/pullrequests/{id}/mergeability/checks` like Bitbucket's: the state, permission and Git checks,
then one `standard_merge_check` per rule — infra-ansible has #192's six (2+ approvals, up to 49
commits behind, 1+ approval from default reviewers, no changes requested, comments resolved, tasks
resolved), web-shop 1 approval + 1 successful build + tasks resolved, payments-api 1 approval + no
changes requested; the others none. They are enforced: `POST …/merge` answers 400 "N failed merge
check(s)" with `fields.merge_checks` naming them.

Merging works like the real thing: Bitbucket takes `merge_strategy` (`merge_commit`, `squash`,
`fast_forward`, `squash_fast_forward`; web-shop defaults to `squash`, the others to merge commits,
as each PR's `destination.branch.default_merge_strategy` says) and deletes the source branch when
the PR's `close_source_branch` (or the merge's) says so: PRs opened from Ultira ask for it,
payments-api#216 doesn't, so its branch stays on origin after the merge; GitHub keeps the head
branch too. GitHub's `PUT /pulls/N/merge` answers 409 when `sha` isn't the head any more and 405 for a
`merge_method` the repository doesn't allow (dotfiles allows squash only, see the `allow_*` flags
of `GET /repos/…`).

The Jira development panel (dev-status) is computed live from the bare repos and the PRs:
branches whose name mentions the key, commits whose message does, PRs by title or branch.

Some PRs name their Jira ticket only in the title or the description, as people write them (Ultira
shows them as ticket chips): design-system#42 is `Checkout/SHOP-144 Button: loading state` on branch
`button-loading-state`; payments-api#212's description names OPS-99 next to `UTF-8` and `SHA-256`
(not tickets); data-pipeline#18 (Jonas, waiting for Sam's review too) names PAY-299, which Jira
doesn't have, and DATA-7, of no Jira space.

### Claude Code sessions

| Session | Where | State at start |
|---|---|---|
| "PAY-311 Add jitter to webhook retry backoff" (CLI) | payments-api Claude worktree | busy; its transcript keeps moving (Working) |
| "SHOP-142 Address review feedback on coupon validation" (desktop) | web-shop main checkout | waiting on a permission prompt to run `npm test -- CouponField` (Needs you; the Claude app's prompt, so Ultira can only open it) |
| "OPS-91 Why does the nightly backup skip orders?" (CLI) | infra-ansible | busy, silent for 25 min (Stalled) |
| "SHOP-149 Delivery estimate polish" (desktop) | merged SHOP-149 worktree | idle |

Agents a tester starts from Ultira are stand-ins (the app registers an `sbx-…` session and a
sleeping process instead of launching Claude Code). The mock plays them like a real session:
transcript lines after 20 s, 45 s, 90 s and 150 s, then the turn ends (`idle`) after ~3.5 minutes
with a question ("Shall I go ahead?"), so they read Working → Your turn instead of going Stalled.

The mock is the sessions' Claude Code (2.1.x) in other ways too:

- A permission prompt (the `agent-needs-input` event) sets the session to `waiting` with
  `waitingFor: "permission prompt"`, writes the call to the transcript and runs every
  `PermissionRequest` command hook in `SBX/home/.claude/settings.json` with the request on stdin,
  as Claude Code does while the prompt is up. With answering from Ultira on (Settings › AI agents),
  that is `ultira hook`, which asks the app over `SBX/mcp.sock`; Allow or Deny there answers the
  prompt, and the agent carries on. The hooks are read each time a session asks, so turning
  answering on applies to the sandbox's running sessions too (real ones started earlier may need a
  restart). `sbx log NAME --mock` shows `HOOK` and `AGENT` lines.
- What the app types into a session's tab (`terminal-input`) reaches it: a line and Return is the
  next message (queued until the turn ends while it works, the first option of an open prompt),
  Esc interrupts a working session (rejects an open prompt). World agents answer with their
  `on_reply` script (PAY-311 adds a test), stand-ins go ahead with their plan. `agent-stop` ends
  the session like the `agent-ended` event.

Transcripts are written like Claude Code's (`sbxlib.transcript_lines`): a reply is one line per
part (text, each tool call) sharing its message id and `usage` (input, cache write, cache read,
output; the output count grows to the final one on the last part), tool results follow as user
lines, and a transcript that ends on tool calls is waiting on them. Token counts grow with the
conversation, so the busy agent's total climbs with every heartbeat.

Ending a session from Ultira (its worktree removed, or one left without a folder) is logged as
`agent-end`; for a session the sandbox started it really ends: the sleeping process stops and its
session file goes, as Claude Code's own does when it quits.

Ultira only counts a session file whose process still runs that session: started no later than
the session's `startedAt`, and a `claude` (or node) command. The sandbox's stand-ins are plain
`sleep`s started with the sandbox for sessions it registers as older, so Ultira takes the ones in
`pids.json` and `agent-pids` as theirs; a session file naming any other process is a stale one, as
a crashed session leaves behind once its pid runs something else.

## Timeline

Relative to the mock's first start with the timeline on (`--time-scale` multiplies; earlier
`--no-timeline` runs don't count). `sbx ctl NAME events` shows what fired; `sbx ctl NAME event
NAME` fires one now.

| At | Event | What Ultira should notice |
|---|---|---|
| +3 min | `review-request` — Maria opens a web-shop PR for SHOP-160 (Sam, Alex reviewers); SHOP-160 → In Code Review | Review requested (on the next full check, ≤5 min) |
| +5 min | `agent-needs-input` — the PAY-311 CLI agent asks permission to run `go test -race`; once answered (Ultira or nothing: the sandbox has no terminal) it ends its turn asking about a test | "Claude asks for your permission", then "Claude is waiting for your reply" |
| +6 min | `reviews` — Maria requests changes on #87 and says why in a comment; Jonas approves #216 | Changes requested, approved, 1 new comment |
| +7 min | `ticket-comment` — Priya comments on PAY-311, mentions Sam | ticket updated |
| +8 min | `pr-comments` — Priya leaves 2 new comments on #216 | 2 new comments, the newest in the preview |
| +9 min | `assign` — new incident PAY-330 (Highest) assigned to Sam | New ticket for you |
| +11 min | `qa-passed` — Maria comments on SHOP-149 and moves it to Done | leaves Assigned |
| +12 min | `ratelimit-on` — Bitbucket answers 429 to everything | warning banner, last PRs kept |
| +14 min | `ratelimit-off` | recovers |
| +16 min | `build-failed` — integration tests on #217 fail | Build failed |
| +20 min | `agent-ended` — the stalled OPS-91 agent exits (process gone, 2 untracked files left) | "Claude session ended · 2 uncommitted" |
| +25 min | `pr-merged` — Alex merges #84 (real merge in the bare repo); SHOP-137 → QA | leaves the review queue |
| +28 min | `build-fixed` — #217 integration tests pass | Build fixed (next full check) |
| +30 min | `review-removed` — Jonas asks Priya instead of Sam to review infra-ansible#59 | "Your review is no longer requested" (next full check) |
| +32 min | `pr-declined` — Alex declines the bot's web-shop#88 before Sam reviewed it | "Declined before your review" (next full check) |

## The fake services (`mock.py`)

- **Jira Cloud v3**: `myself`, `search/jql` (POST and GET, `fields`, `maxResults`, `nextPageToken`;
  the old `/search` answers 410 like Jira Cloud), `issue/{key}` (`fields=`, records issueHistory),
  `transitions` (GET/POST, workflow-aware, 400 for a transition that isn't available), `comment`
  (GET/POST ADF, Sam autowatches, mention nodes logged as `JIRA … mentions Name`), `assignee` (PUT, `accountId` or `null`), `project/search` (`status=archived&status=deleted`,
  `expand=insight` with `lastIssueUpdateTime`, paged `isLast`), `project/{key}`, `user`,
  `user/search` and `user/viewissue/search` (`query` at the start of any name word or the email),
  `serverInfo`, and the development panel `rest/dev-status/latest/issue/detail` (`bitbucket` has
  data, `stash` and `GitHub` are empty). JQL: `AND`/`OR`/`NOT`/parentheses, `= != ~ !~ < > <= >=
  IN, NOT IN, IS [NOT] EMPTY` on project, key, summary, description, comment, text, status,
  statusCategory, assignee, reporter, watcher, priority, type, labels, created, updated, resolved,
  resolution, parent, lastViewed (text fields match words in any order, by word start or by stem,
  so `retrying` finds `retry`); functions `currentUser()`, `issueHistory()`, `now()`,
  `startOf…/endOf…(Day|Week|Month)`; relative dates (`-7d`); `ORDER BY` with `lastViewed`. Errors
  use Jira's wording (`Field 'x' does not exist…`, `The value 'X' does not exist for the field
  'project'.`, unbounded queries refused).
- **Bitbucket Cloud 2.0**: `user`, `workspaces/{ws}/pullrequests/{user}`, `repositories/{ws}`,
  `…/{repo}`, `…/pullrequests` (GET with BBQL `q`, repeated `state`, `sort`, `pagelen`/`page`, `next`
  links back to the mock; POST to create), `…/pullrequests/{id}`, `/tasks`, `/statuses`, `/comments`
  (a PR's `said` lines, then made-up ones up to its comment count, at fixed times before the world
  was made; the timeline's own comments come at the time they're made; `sort=-created_on`; POST
  as Sam, `parent.id` for a reply in a thread), POST/DELETE `/approve` and `/request-changes` (as
  Sam, not on his own PRs, one verdict at a time), POST `/decline`, PUT `…/pullrequests/{id}`
  (title, description, draft, reviewers), GET `/mergeability/checks` and POST `/merge` (a real
  merge, like the timeline's, refused while an enforced merge check fails).
  `fields=` partial responses (`a.b`, `+x`, `-y`) like the real API.
- **GitHub**: `user`, `search/issues` (`is:`, `author:`, `review-requested:`, `reviewed-by:`,
  `user:`/`org:`/`repo:`, `-qualifier`, quoted text), `repos/{o}/{r}`, `pulls` (GET/POST),
  `pulls/{n}` (GET, PATCH to close or reopen), `pulls/{n}/reviews` (GET, `per_page` up to 100 and
  `page` with a `Link` header; POST with an event as Sam: no verdict on his own PRs, a body for
  REQUEST_CHANGES and COMMENT), `pulls/{n}/reviews/{id}/dismissals`, `pulls/{n}/comments`
  (comments on the diff, `sort` and `direction`; from a PR's `review_said`) and
  `…/comments/{id}/replies`, `issues/{n}`, `issues/{n}/comments` (oldest first, `per_page` up to
  100 and `page`, with a `Link` header; made like Bitbucket's), `commits/{sha}/check-runs`,
  `rate_limit`, `rules/branches/{branch}` (always `[]`; PRs report `mergeable_state` `clean` or
  `draft`), and `graphql` with the `markPullRequestReadyForReview` mutation (errors in a 200,
  like GitHub).
- **Auth**: any Basic or Bearer credentials, except the token `wrong` (401 with each service's real
  error body). **Rate limit**: Bitbucket only, 429 with `Retry-After: 60`.
- `/__control/state`, `/events`, `/event?name=`, `/ratelimit?on=1|0|auto`, `/jira?fail=401|403|429|503|slow|off`,
  `/mergeability?fail=403|404|500|off`, `/log?n=` (no auth).
  Unknown paths answer 404 JSON; a crash in a handler answers 500 JSON and is logged, the server
  keeps going.
- **What a PR changes** (the PR page): Bitbucket's `…/pullrequests/{id}/diff` (text, answered
  directly instead of Bitbucket's redirect), `/diffstat` and `/commits`, and GitHub's
  `pulls/{n}/files` (each file with its patch), all from the bare repo: an open or declined PR's
  head against its merge base with the target, a merged one's merge commit against its first
  parent. Bitbucket's `/activity` lists opened, verdicts at their times, comments, merged or
  declined (newest first); GitHub's `issues/{n}/timeline` commits, comments, reviews, merged and
  closed. A PR's `inline` comments (`content.py`) sit on the nth added line of their file and come
  with `/comments` and `/activity` (web-shop#87, payments-api#214 and #216 have some); GitHub's
  comments on the diff sit on the first added line of their file. web-shop#88 adds a long
  `package-lock.json` (folded on the PR page) and a binary file.

## Changing the world

- `content.py`: people, spaces, tickets (in a small Markdown-like markup, documented at the top,
  converted to ADF by `world.py`), PRs, agent sessions, timeline events.
- `repos.py`: each repository's files and history, written in chronological order with a "team"
  actor (pushes to the bare remote, merges PRs like Bitbucket) and Sam's clone (local branches,
  unpushed commits, worktrees, uncommitted changes).
- Timeline operations (`Mock.apply_op`): `pr_create`, `pr_review`, `pr_reviewers`, `pr_comments`
  (`said`: who writes what, now), `pr_status`, `pr_merge`, `pr_decline`, `jira_transition`,
  `jira_comment`, `jira_create`, `ratelimit`, `agent_status`, `agent_permission` (a prompt: `tool`,
  `input`, `output`, then the `allowed` or `denied` script), `agent_end`.
- `sbxlib.py`: paths, time formats, Claude Code session files and transcripts.

Then `sbx new NAME --force`. Times are relative to generation: create the world right before
using it (`sbx start` warns when it is more than 6 hours old).

## Notes and limits

- Notifications never show on screen: read them with `sbx log NAME` (kind `notification`), and
  choose one of their actions with `sbx ctl NAME notification ACTION` (an agent's permission
  request offers `allow` and `deny`, its turn `reply`, or `open` for a Claude app session).
- The mock remembers everything in `SBX/state.json`; `sbx stop` + `sbx start` resumes (fired
  events stay fired, the stalled agent stays gone). `sbx new --force` starts over.
- Ticket edits other than status and comments (assignee, fields), Bitbucket Data Center and Jira's
  own UI (`/browse/…`) aren't modeled.
- Don't move a sandbox folder: worktrees and configs contain absolute paths.
- To look at a sandbox's repos by hand, use `HOME=SBX/home GIT_OPTIONAL_LOCKS=0 git …` (as Ultira
  does): a plain `git status` rewrites `.git/index`. Ultira's "Last used" never comes from git:
  only from the IDE histories and Ultira's own opens (IDE, terminal, Finder), so data-pipeline and
  mobile-app, which no IDE opened, show "—" until you open them.
- Several sandboxes can run at once (own port, sockets, processes).
