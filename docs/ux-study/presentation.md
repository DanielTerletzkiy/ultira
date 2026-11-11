# Presentation outline: Ultira UX study

The script for the deck, built from report.md, implementation.json and validation.md. Screenshots are in `shots/`.

1. **Title.** Ultira, blind UX study: 6 testers, 60 findings fixed, 5.3 → 6.8.
2. **How we tested.**
   - Each tester got a sandboxed copy of the app with a fake Acme world: Jira, Bitbucket, 7 repos and 4 Claude agents.
   - Six personas worked blind. They drove the app by screenshot, click and key, and never saw the code.
   - Every tester voted on every finding. A finding was approved when two thirds of the voters agreed.
3. **What the first round said (5.3/10).** The four trust problems:
   - The wrong ticket's PR and description showed up in other tickets' panels and the Create PR dialog.
   - A search filter stayed on after leaving the page.
   - New branches were cut from a stale `main`, and removing a worktree silently deleted its branch.
   - Home said "Inbox zero" when Bitbucket had actually failed to load.
4. **The plan.** 11 work packages. Each was built, checked in a sandbox, committed, then reviewed by an adversarial reviewer.
5–9. **Before → after, by theme** (one shot each):
   - One ticket context: `wp1-pr-dialog-from-branch.png`, `wp1-working-on-next-up.png`
   - Honest Home and setup: `wp3-setup-card.png`, `wp3-reviews-unavailable.png`
   - Safe git: `wp4-branch-from-origin.png`, `wp4-untracked-asks-first.png`, `wp8-projects-sync.png`, `wp8-cleanup-sheet.png`
   - Cmd-K palette and keys: `wp6-palette-open.png`, `wp2-home-keys-and-hints.png`
   - Agents and review queue: `wp7-agents-page.png`, `wp7-review-asks-question.png`, `wp10-review-queue-preview.png`, `wp10-ready-or-blocked.png`
10. **Results.** Every persona scored higher; scores per persona and the caveats are in validation.md §1.
    - Fix check: 57 of the 60 approved findings are fixed, 3 are partly fixed, none is unfixed.
11. **What testers praised now.** See validation.md §3.
12. **The branch review.** It found 23 issues and confirmed 22, all fixed in `ab9c1ab`: merge checks the head commit, pull no longer overwrites `.env`, results are written back by path.
13. **What broke (honesty slide).**
    - The re-test found 16 regressions.
    - N01 is a blocker: Merge is confirmed in a toast that lets clicks fall through.
    - N02: "Delete merged branches" also offers a fresh working branch.
    - N03–N05: the PR preview misses the newest comments, a switch with modified files silently creates a new worktree, and focus escapes the cleanup sheet.
14. **What next.**
    - Fix N01 and N02.
    - Stop showing stale states.
    - One keyboard and focus pass.
    - Then "act where you look": approve or answer agents, review verdicts, post-merge cleanup, palette actions.
15. **Numbers.**
    - 13 implementation commits plus review fixes.
    - Tests: 124 passing, clippy clean.
    - The branch is `ux-study`, not merged to master.
