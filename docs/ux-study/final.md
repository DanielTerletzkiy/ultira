# Ultira UX study: final round

Branch `ux-study` · November 2026 · raw data in [`final.json`](final.json) · earlier rounds in [`report.md`](report.md) (baseline) and [`validation.md`](validation.md)

## In one paragraph

The same six personas ran their missions a third time, blind, on build `01afe62`. That build has everything from rounds 2 and 3, the palette commands (F4) and the whole-branch review fixes. **The average went from 5.33 (baseline) to 6.83 (validation) to 7.08 now.** Every persona scored 7 or higher, and the developer gave 7.5. Fix checkers ran 47 checks: **40 work, 6 are partial and 1 is broken.** The broken one: switching branch makes a worktree without asking when Ultira hasn't noticed the changes yet. The whole-branch review found 16 issues and confirmed 15, and all 15 are fixed in `01afe62`. A last commit, `b88fa11`, then fixed **13 of the 14 problems** the testers and checkers raised, including the broken switch. **No tester has seen `b88fa11` yet.** The scores are no longer held down by trust bugs. They stop at 7 because some work still can't be done in Ultira: there is no diff for PRs or for agents, the loop stops at "commit" and "ready for review", and the keyboard layer covers a lot but isn't consistent.

---

## 1. Scores across the three blind rounds

| Persona | Baseline (t-\*) | Validation (v-\*) | Final (w-\*) | Interactions t → v → w |
|---|---:|---:|---:|---|
| Newcomer (onboard) | 6 | 7 | **7** | 150 → 155 → 95 |
| Ticket-driven developer (dev) | 5 † | 7 | **7.5** | 6 → 150 → 116 |
| Tech lead / reviewer (review) | 5 | 6.5 | **7** | 115 → 140 → 110 |
| Keyboard power user (keys) | 5 † | 6.5 | **7** | 14 → 300 → 140 |
| AI agent orchestrator (agents) | 6 | 7 ‡ | **7** | 125 → 66 → 122 |
| Multi-repo hub & design (hub) | 5 | 7 ‡ | **7** | 105 → 72 → 105 |
| **Average** | **5.33** | **6.83** | **7.08** | |
| Average without dev and keys | 5.50 | 6.88 | 7.00 | |

**Caveats**
- † In the baseline, t-dev (6 interactions) and t-keys (14) were crippled by an overloaded machine, so their baseline scores mean little.
- ‡ In validation, v-agents and v-hub had short sessions (66 and 72 interactions).
- Final testers and fix checkers ran `01afe62`. The final fixes (`b88fa11`) were checked only by their implementer in a sandbox.
- Sandbox quirks this round: the fake clock jumped about 6 hours mid-session, so "6h ago" labels look odd. Three testers also found that `~/Projects/*.worktrees` in the sandbox resolved to the host Ultira repository. The app didn't show them, but the harness leaks.

**How the gains changed.** Baseline to validation was +1.5. Validation to final is +0.25: dev, review and keys each went up half a point, while onboard, agents and hub stayed at 7. The reasons for "not an 8" have changed too. In the baseline they were trust bugs: the wrong ticket, stale data, a silent branch delete. Now they are missing depth: reading code, committing, finishing a PR.

---

## 2. Each persona

### Ticket-driven developer (w-dev): 7.5
**Why 7.5.** The loop from ticket to branch or worktree, IDE, agent, merge and wrap-up is faster and safer than Jira plus Bitbucket plus a terminal. Dialogs say exactly what will happen to the repo, git agreed every time, every action has Undo, and the merge wrap-up is "excellent". It isn't an 8 because:
- real review still needs Bitbucket (no diff, no PR description)
- a PR went out from a worktree with 2 uncommitted files and no warning
- the Jira step is offered at merge but not when a PR is opened
- a comment was posted with its first characters missing

**What would make it a 9**
- PR description and a file list or diff in the PR panel.
- A warning in Create PR about uncommitted files, with "open worktree" or "ask the agent to commit".
- Offer "Move to In Code Review" when a PR opens or leaves draft, like the merge wrap-up does.
- No dropped characters in comments, and a way to edit your own comments.
- A real "Commit your work" step: changed files and a commit message prefixed with the ticket key. If that's not possible, label it honestly as "Open in WebStorm to commit".
- Tickable acceptance-criteria checkboxes.
- A branch picker for the PR target.

**Versus current tools.**
- **Jira web:** Ultira is faster for finding the next ticket, reading rich descriptions, changing status with S and @mentions. It is worse because checklists and comments can't be edited and it has no due date or sprint.
- **Bitbucket web:** the PR list with "why blocked" is better, and so are merge pinned to a commit and the wrap-up. Bitbucket is still needed for review (diff, inline comments, description).
- **Terminal, Fork, Tower:** a worktree from a ticket, with a preview, beats `git worktree add`, and cleanup with reasons beats Fork. Ultira can't stage or commit.
- The tester's estimate: "about 40-60% fewer context switches".

**After `b88fa11`.** Create PR now warns about uncommitted files (in the dialog only). The dropped-characters cause was found by reading the code but not reproduced. Long comments now wrap. Still open: diff, the Jira step at PR time, commit, checkboxes, the target picker, and the counts and wording issues in §7.

### Keyboard power user (w-keys): 7
**Why 7.** Every task in the mission worked without the mouse except scrolling, "and that is rare". The palette with commands for the selected item and the per-page `?` sheet are excellent. It isn't an 8 because:
- letters change meaning per page
- nothing scrolls from the keyboard (the mouse was needed 5 times)
- focus lands on controls that are off-screen
- Undo on a toast can't be reached from the keyboard

**What would make it a 9**
- One letter vocabulary: c comment, b branch or check out, o browser, e IDE, w work on, a approve. Ask before any key that writes to disk.
- Space / PageUp / PageDown / Home / End on every scrolling area, and the focused element always scrolled into view.
- Cmd-Z, or a key shown on the toast, for the latest Undo.
- A palette you can scroll past 5 rows, with aliases ("ready", "watching").
- Cmd-Enter sends every comment, and Enter adds a new line.
- Jump between sections on Home.
- Arrow keys in segmented controls (Start agent) and in the Settings sidebar.

**Versus current tools.** Much faster than Jira and Bitbucket on the web: approve, request changes and merge are one key plus Cmd-Enter. Linear is still ahead on consistency (one meaning per letter, Cmd-Z, a full palette). Raycast feels similar, but Ultira's palette stops at 5 rows. Checking out a PR into a worktree with one key beats GitHub Desktop and Fork. Ultira is worse than all of them at keyboard scrolling and at keeping focus where you can see it.

**After `b88fa11`.** The selected row in every list now has a visible accent bar. Focus moving off-screen was **deliberately left unfixed**: GPUI has no general scroll-into-view. Everything else is open.

### Tech lead / reviewer (w-review): 7
**Why 7.** For triage it beats the Bitbucket web UI, and the tester "would keep it open all day". Triage here means: what needs me, what is blocked and why, approve, request changes, reply, and merge plus ticket wrap-up. It isn't an 8 because the core of reviewing (reading the diff, inline comments) isn't there. On top of that, long comments were cut off, and a draft was lost through Esc followed by an Undo that didn't work.

**What would make it a 9**
- A diff with inline threads in the PR panel. Read-only would already cover most of a review day.
- Comments shown in full, including in the reply quote.
- Safe drafts: Esc keeps the text, drafts are kept per PR, and Undo always restores.
- An @mention picker in PR comments that creates a real Bitbucket mention.
- One notification per PR per check, and a click that lands on the new comment.
- Review-queue counts that agree everywhere.
- The failing build step and the last log lines shown inline, with Re-run.

**Versus current tools.** Better triage than Bitbucket web, with far less noise than Bitbucket's email. Check out goes to a worktree plus the IDE in one step. Worse than Bitbucket for reading code and for build failures (Ultira only links out), and you can't reassign a ticket.

**After `b88fa11`.** Full comments and safe drafts are fixed. Still open: diff, PR mentions, grouping notifications, counts, the build summary and reassigning.

### Newcomer (w-onboard): 7
**Why 7.** It "earns the dock spot for triage". What earns it: Needs you, agent controls, a Create branch dialog that names the git commands it will run, and Cmd-K. It isn't an 8 for two reasons. Reviewing code and finishing a PR (reviewers, ready for review) still mean going to Bitbucket. And some status displays disagreed with git: Push was ticked before anything was pushed, and an agent row said "it's all on the server" for a branch that was never pushed.

**What would make it a 9**
- An exact stepper and exact agent rows, plus an uncommitted-files warning before Push or Create PR.
- A reviewer picker in Create PR, filled with Bitbucket's default reviewers.
- A "Mark ready for review" that un-drafts the PR. If not, rename it "Open in Bitbucket".
- Changed files and a diff in the PR panel.
- A first-run checklist that names the five areas.
- Answering agent prompts without a restart. If that can't work, the row should say so.

**Versus current tools.** Much better than Jira plus Bitbucket plus Fork plus iTerm tabs for cross-tool triage. Create branch switches the branch, opens the IDE and moves the Jira status in one confirmed step. Worse than Bitbucket for review, and worse than Jira or Linear for planning (no sprint, board or status filters). Worse than Fork for git detail (no graph or staging). It matches or beats JetBrains Toolbox at opening a project in its IDE.

**After `b88fa11`.** The Push step is ticked only when nothing is left to push, and Create PR warns about uncommitted files. Still open: "Mark ready" only opens the browser, plus no reviewers, no diff, no onboarding, and the "all on the server" wording.

### AI agent orchestrator (w-agents): 7
**Why 7.** It beats tmux tabs plus the Claude app sidebar plus memory. You can see who needs you, reply to and approve terminal agents without switching windows, and cleanup is safe. It isn't an 8 because a dead agent showed as Idle after its worktree was removed. Real decisions also often mean leaving Ultira: to read the plan, to read the diff, and for any desktop-app session.

**What would make it a 9**
- An agent's full last message (its plan) and the diff of its uncommitted changes, inline.
- A lifecycle that is always true: ended or removed sessions leave Idle at once.
- A "Finished, review me" state, with Commit, Push and Create PR on the row.
- Agent actions from PRs ("Fix failing build", "Address review comments"), and a visible link between an agent and its PR.
- Single keys (R, A, D, N, I, S) and palette commands like "Start agent on <ticket>".
- Some way to answer Claude app sessions, or at least show their full prompt.
- Rows that stay in place right after you act on one.

**Versus current tools.** One list of every agent across repos, covering both CLI and desktop sessions. Replying, nudging, interrupting and allowing prompts from Home are things "nothing else gives me". Cleanup is safer than Fork or Tower. Worse than the terminal or the Claude app, which show the whole conversation and the diff. Worse than Fork or Tower, which have a diff and a commit UI. Ultira also doesn't link agents to PRs.

**After `b88fa11`.** An agent whose folder is gone now turns Done and loses its Terminal button. The exact case wasn't reproduced; the code path that could cause it was fixed. Note: F4 already gives the *selected* agent palette commands (Allow, Deny, Reply, Interrupt, Nudge, Stop). The tester was looking for them by name (">agent"), which doesn't find them. Everything else is open.

### Multi-repo hub user & design critic (w-hub): 7
**Why 7.** For launching projects and a quick "what's dirty, unpushed or behind" check, it beats five terminals, and its safety "earned my trust". It isn't an 8 for three reasons. Branch hygiene is "half-blind" without commit dates. The IDE buttons reorder themselves and quietly change the default IDE. And j/k selection was invisible.

**What would make it a 9**
- Last-commit date and author on branch and project rows, plus a "stale" filter.
- IDE buttons in a fixed order. A click opens the IDE once; changing the default is a separate, explicit step.
- A visible j/k selection.
- Push in the Unpushed filter (per row and in bulk), and ahead/behind for every branch.
- Better use of the table's width: drop the repeated `~/Projects/<name>` path and stop cutting branch names short.
- A Repositories card on Home.

**Versus current tools.** Better than Toolbox, because it knows the git state of every repo. Search across everything works like Raycast. Bulk fast-forward pull explains each skipped repo. Cleanup with Undo works across repos. Branches link to their ticket and PR, and agent worktrees are visible. Worse than Fork or Tower: no dates, no graph, no ahead/behind per branch, and push is hard to find. Worse than Toolbox, whose IDE list stays stable.

**After `b88fa11`.** The j/k selection is now clearly marked. Everything else is open.

---

## 3. What was built after the validation round

| Package | Round | What it does | Findings | Commit |
|---|---|---|---|---|
| R1 Safe merge and cleanup | 2 | Merge asks in a real modal pinned to the reviewed commit. A branch with no commits is "empty", not "merged". Create PR counts commits ahead before pushing. Switching branch over local changes asks: stash or worktree. | N01, N02, N04, N15 | `f1b2b24` |
| R2 Fresh PR preview | 2 | Shows the newest comments. Filters belong to each tab. Reviewers see "Needs your review", not red "Blocked". | N03, N23, N24 | `4552602` |
| R3 Dialogs hold the keyboard | 2 | One focus trap for every dialog and the palette, and one tooltip layer that never lingers. | N05, N21, N22 | `02f7a95` |
| R4 Agents, toasts, polish | 2 | Clicking a row unfolds it, and a named button jumps out. One "needs you" count. Toasts name the repo and sit bottom left. Aligned branch-row actions. | N25–N28, N56–N58 | `a2099ba` |
| F1 Answer agents | 2 | An opt-in hook gives Allow once / Deny / Deny with a reason, a "Your turn" state, reply/nudge/interrupt typed into iTerm2 or WezTerm, and reasons for Stalled. | N10, N14, N16 | `f25314b` |
| F2 Review from Ultira | 2 | Request changes, comment, reply, unapprove, decline, mark ready and open the build, on Bitbucket Cloud and Server and on GitHub. | N09 | `c61f2e4` |
| F3 Wrap up after merge | 2 | One sheet moves the ticket, deletes local and remote branches and unpins, each step with Undo. | N11 | `67261a6` |
| G1 Honest Jira states | 3 | 401, 403, 429 and 503 are named with retry times. The last tickets stay up "as of" their time. A wrong token doesn't drop a working login. | N08, N31, N32 | `6cbe651` |
| G2 Mentions, links, search | 3 | A real @mention picker, ticket keys and repo#PR as links, and fuzzy search. | N12, N20, N38 | `04b8692` |
| G3 Review-queue continuity | 3 | Says when a PR leaves your queue. A "Recently closed" group, and closed PRs in Cmd-K. | N18 | `65ddb5f` |
| G4 Projects overview, bulk git | 3 | Branch, merged, gone and worktree counts. Behind and Needs-cleanup filters. Fetch all, Pull all (fast-forward only) and Clean up everywhere with Undo. "Open in… once". | N19, N30, N51 (part) | `73aeb9b` |
| G5 Agent insight | 3 | Run time, tokens and an activity peek on agent rows. One Worktrees view. Ending sessions in removed worktrees. | N43, N45, N46 | `1e32e65` |
| F4 Palette commands | after merge | Cmd-K runs commands for the page's ticket, PR, project, branch or agent, plus global ones. `>` lists commands only. | N13 | `34b0916` |
| Notification actions | after merge | Agent notifications offer Allow once / Deny, or Reply…. | N10 leftover | `ba17e8e` |

**Merging and audits.** Round 3 and round 2 were merged into `ux-study` one branch at a time, and each merge was audited.
- **Audit of the round 2 merges:** 10 problems found, 7 fixed in `2f881dd` and `17e6d2d`:
  - the hook is now added and removed byte-for-byte
  - Stop and End go through one identity check
  - one "busy" rule for cleanup
  - no double notification after you end a session
  - no raw backticks
- **Review of F4:** 6 problems found, all fixed in `c438e63`. The worst: permission ids restarted at 1 on each launch, so an old notification could Allow a different command.

---

## 4. Fix checks (build `01afe62`)

**40 work, 6 partial, 1 broken.** The last column shows what `b88fa11` did with the ones that weren't working.

| Check | Status | Note | After `b88fa11` |
|---|---|---|---|
| N01 merge confirm (R1) | works | Real modal, no stacking, the backdrop blocks clicks, Enter merges and opens Wrap up | |
| N02/N15 empty vs merged (R1) | works | "no commits yet · local only"; Create PR disabled with nothing ahead | |
| N04 dirty switch (R1) | works | Stash and switch / New worktree / Cancel; Restore on the way back | |
| N03 newest comments (R2) | works | The change-request comment is listed first | |
| N23 filters per tab (R2) | works | Hide drafts in Review doesn't hide your own draft | |
| N24 reviewer badges (R2) | works | Red Blocked only on your own PRs | |
| N05 dialog focus (R3) | works | Checked in 8 dialogs. The Worktrees cleanup view wasn't checked | |
| N21 tooltips (R3) | works | Close on modal, click, scroll and menu | |
| N22 ? sheet fits (R3) | works | Fits 1280×821 and scrolls | |
| N25 agent row click vs jump (R4) | works | Click unfolds; the named button or Enter jumps out | |
| N26 Last used (R4) | works | Only IDE opens count | |
| N27 toasts (R4) | works | Bottom left, repo as header | |
| N28 branch row actions (R4) | works | Aligned columns; delete keeps the row with Undo | |
| N56 one needs-you count (R4) | works | Header, sidebar, rail and Home agree | |
| N57 per-page unfold (R4) | works | | |
| N58 inline code (R4) | works | Shaded, no backticks | |
| F1 consent before writing the hook | works | Exact JSON shown; on and off logged | |
| F1 permission ask | works | Allow once, Deny and Deny with a reason all reach the hook | |
| F1 Your turn reply | works | Typed into the right iTerm2 tab | |
| F1 stalled reasons | works | Reason, threshold, Interrupt and Nudge | |
| F2 review actions | works | Request changes, comment, reply, unapprove, decline and ready all hit the right API | |
| F3 wrap up after merge | works | Ticket to QA and branches deleted; external merge offered within about 2 min | |
| NEW: switch over changes Ultira hasn't noticed yet | **broken** | Makes a worktree without asking (cached status) | **Fixed**: re-reads git, then asks |
| NEW: long PR comments cut off | partial | The verdict text is hidden | **Fixed**: comments wrap in full |
| G1 Jira states on Home | works | 401, 403, 429 and 503 named, never "0" | |
| G1 Tickets page during a Jira failure | partial | Throws away tickets it had; no "as of" | **Fixed**: each view keeps its last list and age |
| G1 wrong token keeps the login | works | | |
| G1 PR page while rate limited | partial | Captions have no retry time; a failed approve toast has no Retry | **Fixed**: retry time everywhere; Retry on failed actions |
| G1 "Fix in Settings" on a 503 | partial | Settings can't fix an outage | **Fixed**: hidden for outages |
| G2 @mention picker | works | Real ADF mention | |
| G2 fuzzy search | works | Typos and description and comment matches | |
| G2 keys and repo#PR as links | works | | |
| G3 departures from the review queue | works | Two notifications, three Activity entries | |
| G3 Recently closed and Cmd-K | works | Keyboard pick of a closed PR opened the ticket (unverified) | |
| G4 Projects overview | works | | |
| G4 Fetch all | works | | |
| G4 Pull all | works | Dirty or diverged skip not tested | |
| G4 Clean up everywhere with Undo | works | The stale first toast's Undo does nothing | |
| G4 Open in… once | works | | |
| G5 run time, tokens, peek | works | Not on Home's compact card | |
| G5 Worktrees view and ending sessions | works | | |
| F4 palette subject actions | works | | |
| F4 `>` lists commands | works | | |
| Notification Allow once / Deny | works | A stale Allow does nothing to the agent | |
| Notification Reply… | works | | |
| NEW: stale notification toast names the wrong place | partial | Said "in its session" | **Fixed**: says "here in Ultira" |
| NEW: Jira recovery needs a Home or Tickets refresh | partial | Nothing says which refresh retries Jira | **Partly**: the 403 notice says "refresh this page (⌘R)" |

---

## 5. Whole-branch review

**16 found, 15 confirmed, 15 fixed** in `01afe62`. Two pairs described the same problem, so there are 14 separate fixes:

- Wrap up no longer deletes origin's branch while another open PR still comes from it.
- Allow and Deny go to the newest open request with that call key, and an older one with the same key is released.
- Ultira notices when a hook goes away, so it no longer reports "Allowed" for nothing.
- Your own comment on your own GitHub PR no longer counts as a "new comment".
- Bitbucket: re-approving after new commits clears "Updated since your review" (approvals made from Ultira).
- GitHub verdicts and dismissals read every page of reviews, not just the first 100.
- A rejected Jira token gets fewer requests before Ultira stops asking (about 2 instead of 4).
- Esc no longer first closes an answer box you can't see.
- Focus taken from behind an overlay goes back to the overlay's first field.
- A PR you declined in Ultira leaves the review count at once.
- A branch picked in Cmd-K past row 30 gets a visible cursor.
- The sidebar's "Your PRs blocked" count matches Home.
- Cmd-[ and Cmd-] are in the `?` sheet and the palette.
- The palette no longer offers "Linked to the pinned ticket" when there is none.

**Known gaps.** On Bitbucket's website, un-approving and re-approving between two checks still can't be detected. A half-typed reply or nudge is dropped when you change page.

---

## 6. Final fixes (`b88fa11`)

13 of 14 problems fixed. Tests and clippy pass. Most fixes were checked in sandbox ffix, but **no tester has seen them**.

| Problem (from) | Fix | Checked |
|---|---|---|
| Switch over changes Ultira hadn't seen makes a worktree (check) | Re-reads git before checkout, then asks Stash / New worktree | Sandbox |
| Create PR from a dirty worktree, no warning (dev, onboard, agents) | Amber row listing up to 4 uncommitted files | Sandbox; push icon not covered |
| Comment loses its first characters (dev) | A reload of the ticket on screen no longer swaps in the Loading page | Code only |
| Esc plus late Undo loses a PR comment (review) | Closing keeps a per-PR draft; the toast says "Kept your comment" with Reopen | Sandbox |
| Long PR comments and reply quote cut off (dev, review, check) | Wrap in full; the quote scrolls past 120 px | Sandbox |
| Stepper ticks Push too early (onboard) | Ticked only when nothing is left to push | |
| Dead agent stays Idle with Terminal (agents) | A session whose folder is gone turns Done | Not reproduced; code path fixed |
| Invisible j/k selection (hub, keys) | Accent bar plus tint on the selected row in every list | Sandbox |
| Tickets page empties during a Jira failure (check) | Each view keeps its last list and its age | Sandbox |
| Rate-limit captions with no time; failed approve has no Retry (check) | Retry time everywhere; Retry on failed approve, withdraw, decline and ready | |
| "Fix in Settings" on an outage (check) | Hidden for outages and rate limits | |
| Which refresh retries Jira (check) | 403 notice says "refresh this page (⌘R)" | Partly |
| Stale notification says the wrong place (check) | "answered already, here in Ultira" | |
| Focus moves off-screen (keys) | **Not fixed**: GPUI has no general scroll-into-view | |

---

## 7. Remaining issues, ranked

Ranked by how many personas hit it, its severity, and whether it costs trust. Items fixed in `b88fa11` are left out.

| # | Issue | Personas | Severity |
|---:|---|---|---|
| 1 | **No diff, file list or description in the PR panel.** Approve and Request changes are blind. This is the most-named reason for not giving an 8. | dev, review, onboard (+agents) | major |
| 2 | **You can't see what an agent asks you to approve:** no full last message or plan, and no diff of its changes. | agents | major |
| 3 | **The loop stops at commit.** "Commit your work" only opens the IDE, says nothing, and doesn't mention that an agent is working there. | dev, agents | major |
| 4 | **Finishing a PR still means Bitbucket.** "Mark ready for review" on the Working-on card only opens the browser. Opening a PR or marking it ready doesn't offer the Jira step. Create PR has no reviewers. | dev, onboard | major |
| 5 | **Single letters change meaning per page.** `c` on the PR list creates a worktree and opens WebStorm without asking. | keys | major |
| 6 | **Keyboard gaps:** no scroll keys, focus can land off-screen, and toast Undo is mouse-only. | keys | major |
| 7 | **Claude app sessions can't be answered.** Turning on the hook doesn't help a prompt that is already waiting, and the row doesn't say "restart". | agents, review, onboard | major / minor |
| 8 | **No "Finished, review me" agent state, and no agent ↔ PR link** (no "fix failing build" or "address comments" agent). | agents | major |
| 9 | **Projects:** no commit dates or stale filter, IDE buttons reorder and change the default, and the Unpushed filter has no Push. | hub | major ×3 |
| 10 | **Wording that disagrees with git:** "it's all on the server" for a branch never pushed, and "last commit 10h ago" on a branch made 2 minutes earlier. | dev, onboard, agents | minor (trust) |
| 11 | **Counts that disagree:** "Needs your review 5" above "Nothing needs your review" (or next to "2"). "Clean up 0" next to "1 finished". | dev, review, onboard / dev, agents, hub | minor |
| 12 | **Create PR details:** no target-branch picker, the title is the branch name, no "#217 already exists" hint, and the push icon gives no uncommitted warning. | dev, hub, agents | minor |
| 13 | **Notifications:** two for one PR in the same second, a click doesn't land on the new comment, and agent events are missing from Activity. | review, agents | minor |
| 14 | **No @mention picker in PR comments**, although Jira comments have one. | review | minor |
| 15 | **Palette and agent keys:** the palette shows only 5 rows and lacks aliases. There is no R or A on the Agents page, and no "Start agent on <ticket>". | keys, agents | minor |
| 16 | **Agent rows reorder under the pointer right after an action,** with Stop nearby. | agents | minor |
| 17 | **Cleanup pre-ticks a stale worktree with unpushed commits.** w-agents saw it unticked, so check which rule applies. | dev | minor |
| 18 | **Jira basics:** read-only acceptance checkboxes, no editing your own comment, no reassigning, no sprint or status filters. Also inconsistent comment send keys (Enter for Jira, Cmd-Enter for PRs). | dev, review, onboard, keys | minor |
| 19 | **No first-run guide;** the rail icons have no labels. | onboard | minor |
| 20 | **Polish:** low-contrast Cursor icon, mixed date formats, banners that linger, GitHub "Disconnect" shown when not connected, a footer that says only "Jira connected", literal backticks in GitHub settings, status names cut off in the status menu, and the Working-on card covering the sidebar's Needs you. | hub, onboard, keys, agents | polish |

**Also still open from the build notes:**
- Bitbucket Data Center "is it mine" detection is untested.
- Wrap up handles one merged PR at a time and doesn't pull the main checkout.
- The "looks like Claude Code" process check is loose (any `node` passes). That matters only for old session files that have no start time.

---

## 8. Next

1. **Cheap trust fixes (about a day).**
   - Say "local only · no commits yet" instead of "it's all on the server".
   - Use one review count everywhere.
   - Hide "Clean up 0".
   - Show branch age, not main's last commit, for fresh branches.
   - Make `c` on the PR list ask before it creates a worktree.
2. **A read-only diff.** Add the PR description, changed files with +/- counts and a unified diff with inline threads to the PR panel. Reuse it for an agent's uncommitted changes and its full last message. This is the change most likely to lift four personas to 8.
3. **Close the PR step.**
   - The Working-on "Mark ready" should use F2's un-draft call.
   - Offer "Move to In Code Review" when a PR opens or leaves draft.
   - Add a reviewer picker filled with default reviewers.
   - Add the uncommitted warning to the push icon too.
4. **Commit.** Add a small commit sheet: files, a ticket-prefixed message, and Commit / Commit & push. Failing that, rename the button "Open in <IDE> to commit" and add "Ask the agent to commit".
5. **One keyboard pass.**
   - Publish one letter vocabulary and keep to it.
   - Handle Space, Page and Home/End keys, with scroll-into-view on pages that have a ScrollHandle.
   - Cmd-Z for the latest Undo toast.
   - A palette list that scrolls.
   - Cmd-Enter sends in Jira comments too.
6. **Agents.**
   - A "Ready for review" state.
   - An agent ↔ PR link by branch.
   - Start an agent from a failing build or from review comments.
   - Single keys R / A / D / N / I / S on the selected row.
   - Tell people up front that the prompt that is already waiting won't benefit from turning on answering.
7. **Projects.**
   - A last-commit column and a stale filter.
   - IDE buttons in a fixed order, where a click opens once.
   - Push in the Unpushed filter.
8. **Harness, then re-test.** Stop the sandbox from leaking the host repo's worktrees into `~/Projects/*.worktrees`, and keep the fake clock steady. Then run the six personas again on the build after steps 1–4. No tester has seen `b88fa11` yet.
