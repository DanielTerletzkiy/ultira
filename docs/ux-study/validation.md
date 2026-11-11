# Ultira UX study: validation round

Branch `ux-study` · November 2026 · raw data in [`validation.json`](validation.json) · baseline in [`report.md`](report.md) and [`findings.json`](findings.json)

## In one paragraph

The same six personas ran the same missions again on the build with all eleven work packages. None of them knew what had changed. The average score went from **5.3 to 6.8 out of 10 (+1.5)**, and every persona scored higher. Separate checkers re-tested each of the 60 approved findings: **57 are fixed and 3 are partly fixed (F03, F16, F21). None is unfixed.** The re-testers reopened four of the "fixed" ones at the edges (F22, F41, F45, F60). They also found **16 regressions**, 5 of them serious. The worst is that **Merge confirms in a toast that clicks fall through**, and the keyboard can't confirm it. They also reported 43 new issues, mostly requests for the next layer of features: act on agents in place, review inside the app, close the loop after a merge, and run actions from the palette. Separately, the branch review found 23 issues and confirmed 22. All 22 were fixed in `ab9c1ab`, but no tester has seen that commit yet.

---

## 1. Scores before → after

| Persona | Before | After | Change | Interactions before → after |
|---|---:|---:|---:|---|
| Newcomer (onboard) | 6 | **7** | +1 | 150 → 155 |
| Ticket-driven developer (dev) | 5 † | **7** | +2 † | 6 → 150 |
| Tech lead / reviewer (review) | 5 | **6.5** | +1.5 | 115 → 140 |
| Keyboard power user (keys) | 5 † | **6.5** | +1.5 † | 14 → 300 |
| AI agent orchestrator (agents) | 6 | **7** | +1 | 125 → 66 ‡ |
| Multi-repo hub & design (hub) | 5 | **7** | +2 | 105 → 72 ‡ |
| **Average** | **5.33** | **6.83** | **+1.5** | |

**Caveats**
- † In the baseline, t-dev (6 interactions) and t-keys (14) were crippled by an overloaded machine, so their "before" scores are low-confidence. Without those two, the other four personas go from **5.5 to 6.9 (+1.4)**. The trend is the same.
- ‡ v-agents and v-hub had much shorter sessions this time (about 60 to 70 interactions). They saw less of the app, so their lists are shorter, not cleaner.
- All re-tests and fix checks ran a binary built at 17:51, which includes WP1 to WP11 and their review fixes. They did **not** include the branch-review fixes in `ab9c1ab` (22:45).
- Several testers lost early screenshots from their context ("media removed"), so some early findings rest on notes and the sandbox log. Three testers saw `cmd-comma` come back `handled:false`. That looks like a key-name problem in the sandbox driver (`cmd-,` worked), not an app bug.

What the verdicts say: the newcomer would now "keep it in the dock." The developer said it "makes the ticket → branch → PR loop much faster." The hub user called the git dashboard "trustworthy," with every action checked against git. The reviewer and the orchestrator both said the same thing: it is a very good overview, but they still can't **act** from it (review verdicts, agent approvals).

---

## 2. Approved findings: fixed, partial, not fixed, regressed

Status comes from the fix checks. "Reopened" means a re-tester found a gap the checker didn't hit. "Regressions" lists the new problems the package plausibly caused (details in section 5).

| Package | Findings | Fixed | Partial | Not fixed | Reopened by re-test | Regressions |
|---|---:|---:|---:|---:|---|---|
| WP1 One ticket context | 6 | 6 | 0 | 0 | | none |
| WP2 Search & navigation | 7 | 6 | 1 (F16) | 0 | F45 | N21 ¹, N22 ² |
| WP3 Honest Home & sidebar | 9 | 7 | 2 (F03, F21) | 0 | F22 | none |
| WP4 Safe branch & worktree ops | 5 | 5 | 0 | 0 | F26 → N04 | N04 |
| WP5 Visible feedback | 5 | 5 | 0 | 0 | F41 | N27 |
| WP6 Cmd-K palette | 1 | 1 | 0 | 0 | | none |
| WP7 Agents you can act on | 4 | 4 | 0 | 0 | | N25, N56, N57, N58 |
| WP8 Git sync & cleanup | 7 | 7 | 0 | 0 | F29 → N02 | N02, N05, N28, N21 ¹ |
| WP9 Start-of-work flow | 2 | 2 | 0 | 0 | | none |
| WP10 Review queue & PR detail | 7 | 7 | 0 ³ | 0 | F14 → N03, F39 → N23, F40 → N01 | N01, N03, N23, N24, N22 ² |
| WP11 Polish & settings | 7 | 7 | 0 | 0 | F60, F27 → N26 | N26, N21 ¹ |
| **Total** | **60** | **57** | **3** | **0** | **4 reopened, 6 with a regression** | **16** |

¹ N21 (lingering tooltips) is shared: this round added many tooltips in WP2, WP8 and WP11. ² N22 (clipped shortcut sheet) is shared by WP2 and WP10 and is already fixed in `ab9c1ab`. ³ The WP10 half of F03 (the inclusion rule) is partial and is counted on the WP3 row.

Small notes from the checkers that aren't separate findings:
- F05: push and PR creation have no Undo, by design.
- F17: Back to the detail page wasn't tested.
- F20 and F04: Cmd-, from a real keyboard and real iTerm/Terminal focus can't be checked in the sandbox and still need a check by hand.
- F40: Approve isn't available on Bitbucket Data Center.
- F44: an event fired 25 s after start produced no Activity entry.

---

## 3. What testers praised

- **The ticket → branch → PR → merge loop.** Create branch names the branch from the ticket, bases it on a fresh `origin/main` and says when local main is behind. It opens the IDE, moves Jira to In Progress with Undo, and the Working-on tracker shows the next step (dev, onboard, keys, agents).
- **Git actions you can trust.** The hub user checked every action against git: pull, push, worktree removal that deletes the branch only when merged, and branch delete whose Undo even restored the upstream. Removing a worktree warns when an agent is inside (hub, agents, dev).
- **The review queue.** Groups (Needs you / Waiting on author / You approved), a plain-English reason on each row ("Blocked: changes requested by Maria · 1 task open"), filter chips, sorts, and stat cards that filter. Check out makes a clean worktree (review, onboard, dev).
- **Keyboard.** Cmd-1..5, a page-aware `?` sheet, j/k/Enter, Cmd-[ and Cmd-], and single-key PR verbs (a, c, y, o, m). The keys tester rated it "better keyboard support than most hubs of this kind."
- **Cmd-K finds everything:** tickets, PRs, projects, branches and agents, with Cmd-Enter to open in the right IDE.
- **The agents overview.** Rows are sorted by urgency and show the ask in plain words. Show changes lists the uncommitted and unpushed work. Copy resume command, the guard against two agents in one checkout, and Start agent from a ticket all work.
- **Honest states.** The setup checklist on first run, the Bitbucket 429 handled as "unavailable · retrying" instead of zeros, and specific credential errors.
- **Toasts with Undo** for status changes, pins, dismissals and branch deletes. Notifications were "never spammy."

---

## 4. Regressions (plausibly caused by this round)

| Id | Sev | Package | What |
|---|---|---|---|
| N01 | **blocker** | WP10 | **Merge confirmation is a toast.** On v-onboard's machine, three clicks on it fell through to the build row underneath and opened the build log instead of merging. Pressing M again stacks a second toast, and neither Enter nor M confirms. Only a mouse click merges. (v-onboard, v-keys) |
| N02 | major | WP8 | **"merged" also means "no commits of its own".** The new "Delete N merged branches" button therefore targets the fresh, pinned working branch, and it doesn't name what it deletes. (v-dev, v-hub) |
| N03 | major | WP10 | **The PR preview misses the newest comments**, including the one that came with "changes requested", even after Cmd-R. (v-onboard, v-review) |
| N04 | major | WP4 | **Switch with modified files silently creates a new worktree** and doesn't open it, even though the tooltip says it "opens". The "Take N untracked files?" choice only appears for untracked files. (v-hub) |
| N05 | major | WP8 | **Focus escapes the "Clean up worktrees" sheet**, and Enter acts on the page behind it. (v-keys) |
| N21 | minor | WP2/8/11 | **Tooltips linger** over the dialog or menu they opened, after scrolling, and with stale text after a re-render. Reported by 5 of 6 testers and 3 checkers. |
| N22 | minor | WP2/10 | The `?` sheet on the PR page is clipped. **Already fixed in `ab9c1ab`.** |
| N23 | minor | WP10 | Hide drafts and filter chips carry over between Review and Mine, which hid the user's own failing draft. `ab9c1ab` fixes part of this. |
| N24 | minor | WP10 | PRs that need your review show a red "Blocked" badge, so reviewers skip them. |
| N25 | minor | WP7 | One click on an agent row can open the Claude app, focus iTerm, or expand in place, with no visible cue which. |
| N26 | minor | WP11 | Hiding and unhiding a project updates Last used. |
| N27 | minor | WP5 | Toasts cover row actions and don't say which repo they are about. |
| N28 | minor | WP8 | Branch-row icons look alike, delete doesn't look like delete, and rows shift under the cursor after a delete. |
| N56–N58 | polish | WP7 | Agent counts disagree between the header, sidebar and rail. "Show changes" expanded on Agents also expands on Home. Raw backticks show in agent asks. |

N01 and N02 matter most. Both put an irreversible or destructive git action one stray click away, which undercuts the trust that most of this round was meant to build.

---

## 5. Top remaining and new issues, ranked

Ranked by severity, then class (regression, then still open, then new), then number of reporters. Regressions are in section 4. Here are the rest of the top 20, then the long tail.

| Id | Sev | Class | Issue | Reporters |
|---|---|---|---|---|
| N06 | major | still open **F16** | The keyboard still can't submit Start agent or Create branch, scroll the PR preview or Home, reach Home's Agents, PRs or Activity cards, or open row menus. Right-clicking a ticket row does nothing. | keys, agents |
| N07 | major | still open **F45** | You can't see where focus is. The ring disappears after a few Tabs, and the j/k row in Projects is nearly invisible. | keys, hub |
| N08 | major | still open **F22** | With a rejected **Jira** token, Home says "Nothing open is assigned to you" and every ticket count reads 0. The Bitbucket half of F22 is fixed. | onboard |
| N09 | major | new | PRs can only be approved: no request changes, comment, reply, decline, unapprove, mark ready or re-run. | review, onboard, dev |
| N10 | major | new | Ultira shows what an agent is asking for, but you can't approve, deny or answer it from Ultira. | agents, onboard |
| N11 | major | new | Merging or opening a PR doesn't offer to move the ticket or clean up the branch, worktree and pin. | dev, onboard |
| N12 | major | new | @mentions in comments are plain text, so nobody is notified. | dev, onboard |
| N13 | major | new | The palette promises "actions" but has none (push, status, create branch, start agent, views, settings). | keys, onboard |
| N14 | major | new | Agents that end their turn with a question show as Idle, and the notification says "Claude finished". | agents |
| N15 | major | new | Create PR on a branch with no commits pushes it, then fails with a raw HTTP 400, and Push still gets its tick. Same root cause as N02. | dev |
| N16 | major | new | "Stalled" gives no reason and no remedy. | agents |
| N17 | major | new | Ticket comments are single-line, and `c` focuses a comment box that is off-screen. | keys |
| N18 | major | new | A PR leaves your review queue without any notice. | review |
| N19 | major | new | The Projects list doesn't show branch counts, stale branches, leftover worktrees or "behind". | hub |
| N20 | major | new | Search matches literal title words only, so "webhooks retrying" doesn't find the ticket. | dev |

**Long tail (N29 to N66).**
- Still open: N29 (sidebar "blocked 1" vs Home "2", the leftover part of F03), N30 (Rescan gives no feedback and there is no Fetch all, F41), N59 (every Settings page is titled "Settings", F60) and N60 (accent-only appearance, the rejected F61).
- New, minor:
  - Settings and connections: a wrong Jira token drops the working connection (N31), the header says "Connected" while rate-limited (N32), the GitHub CLI login fails silently (N33), and MCP connect gives little feedback (N48).
  - Tickets: a new Highest-priority incident vanishes from Home once viewed (N34), ticket keys in descriptions aren't links (N38), the Branches panel keeps the Server tab across tickets (N39), "In progress" counts QA tickets (N40), acceptance-criteria checkboxes look clickable but do nothing (N41), and there's no way to create a ticket (N42).
  - Review queue: the 5-minute review scan isn't shown (N35), Activity leaves out your own actions (N36), and there's no Undo for the single-key approve or status change (N37).
  - Agents: rows show no history or run time (N43), the Start agent dialog's host copy and fold hide the first message (N44), removing a worktree leaves an orphaned session (N45), cleanup is split across two places (N46), and Dismiss is a dead end once the Undo toast is gone (N47).
  - Branches and projects: two branches per ticket with no hint which one counts (N49), Enter in the Projects filter doesn't open the only match (N50), there's no "Open with" in the project menu (N51), unmerged branches can't be deleted (N52), the Projects sidebar shows nothing about projects (N53), and Home has no Projects card (N54).
  - Palette: the Cmd-Enter hint is unclear (N55).
- New, polish: N61 to N66.

---

## 6. Branch review

The review of the whole `ux-study` branch had four lenses: git safety, state, UI and keys, and code quality.

| Found | Confirmed | Fixed | Commit |
|---:|---:|---:|---|
| 23 | 22 (2 high, 10 medium, 10 low) | **22**, with 4 small parts left | `ab9c1ab` |

The one finding that wasn't confirmed: an older PR-comment response could overwrite a newer one in the preview cache. It sounds a lot like N03, so check it again while fixing N03.

The fixes that matter most:
- **Merge now requires the PR head commit you looked at.** GitHub sends the sha. Bitbucket Cloud and Server check the head first and refuse on a mismatch.
- **Pull and the review checkout's fast-forward no longer overwrite ignored files** such as `.env`.
- **Review checkouts skip worktrees where an agent is working.**
- **Fork PRs can't be checked out** as origin's branch of the same name.
- **Push and checkout write their results back by path, not index.** Before, they could panic or overwrite another project after a rescan. Dialogs follow projects across a rescan too.
- **A later Jira connect no longer replays a week of @mention notifications.**
- **PR keys and the palette never act on a row a filter hides.**
- **"Next up" and the PR badge are derived from the same state.**
- **Start agent uses the dialog's own ticket.**

Left over (minor):
- The palette's PR action labels don't name the PR.
- There's no freshness check on Mentioned events.
- Esc doesn't clear the Agents page's per-project filter.
- A notification click doesn't clear a typed PR search.

Tests and clippy are clean, and two tests were added. **No sandbox has run `ab9c1ab` yet.**

---

## 7. What next

1. **Fix N01 first.** Confirm merges in a modal or an inline two-step button, not a toast. Make the toast layer swallow clicks, make Enter confirm, and never stack a second prompt.
2. **Define "merged" and "ahead" once (N02, N15).** A branch with no commits of its own is "empty", not "merged". Leave the current and pinned branches out of bulk delete and name what will go. Have Create PR check "commits ahead of base" before it pushes.
3. **Stop showing stale or fake states (N03, N08, N31).** Refetch PR comments when the comment count changes. Give Jira the same "unavailable" treatment as Bitbucket. Keep the last good Jira token when a new one fails.
4. **Ask before a git write the user didn't choose (N04).** Every dirty switch should offer Stash & switch / New worktree / Cancel, and open the new worktree.
5. **Do one keyboard and focus pass (N05, N06, N07, N17, N21).** Trap focus in modals, autofocus dialogs, let Enter or Cmd-Enter run the primary button, show a visible focus ring and selected row, use a multi-line comment box, and close tooltips on click, scroll, menu or re-render.
6. **Rebuild the sandbox at `ab9c1ab` and re-check.** Confirm N22 and N23 there, re-run merge with the head-sha check, and test Cmd-, and iTerm focus by hand on a real Mac. Fix the driver's `cmd-comma` key name and the mock Jira that accepts any host.
7. **Next feature package: act where you look.** These are the most-requested new items:
   - Agent Approve/Deny/Reply, a "Your turn" state and Stalled reasons (N10, N14, N16).
   - Review verdicts and comments in the PR pane (N09).
   - Post-merge "move ticket / clean up" (N11).
   - Palette actions (N13).
   - Real @mentions (N12).
