"""The fake world of the Ultira sandbox: Acme's people, Jira spaces and tickets, Bitbucket and
GitHub pull requests, Claude Code sessions and the timeline of things that happen while a tester
uses the app. world.py turns this into SBX/world.json (served by mock.py) and repos.py builds the
matching git repositories.

Times are relative to the moment the world is generated: t(3, "14:20") is three working days
(Mon–Fri) ago at 14:20 local time, t(hours=2) is two hours ago. Counting working days keeps every
story in order whatever weekday the world is built on (t(3, …) is always before t(2, …)); a
working day is ~1.4 calendar days, so t(174, …) is about eight months ago.

Descriptions and comments use a small Markdown-like markup that world.py converts to Atlassian
Document Format (ADF):
  ## heading · **bold** · _em_ · `code` · ~~strike~~ · [label](url) · @[Full Name] (mention)
  {status:green:DONE} (lozenge) · {date:+5d} / {date:-3d} (date, working days) · :warning: (emoji)
  <https://…> (inline card) · {color:#de350b}red text{color}
  - bullets (indent two spaces to nest) · 1. ordered · [ ] / [x] tasks · <> decisions
  ```lang code ``` · :::info|note|warning|error|success … ::: panels · :::expand Title … :::
  > quote · --- rule · | tables | (|---| after the first row makes it a header) · !media file.png
  <card https://…> (block card, on its own line)
"""

ME = "sam"

PEOPLE = {
    "sam": {"name": "Sam Rivera", "email": "sam.rivera@acme.dev", "github": "sam-rivera", "tz": "Europe/Berlin"},
    "alex": {"name": "Alex Kim", "email": "alex.kim@acme.dev", "github": "alexkim-acme", "tz": "Europe/Berlin"},
    "priya": {"name": "Priya Natarajan", "email": "priya.natarajan@acme.dev", "github": "priyan", "tz": "Europe/London"},
    "jonas": {"name": "Jonas Weber", "email": "jonas.weber@acme.dev", "github": "jweber", "tz": "Europe/Berlin"},
    "maria": {"name": "Maria Lopez", "email": "maria.lopez@acme.dev", "github": "marialopez-dev", "tz": "Europe/Madrid"},
    "chen": {"name": "Chen Wei", "email": "chen.wei@acme.dev", "github": "chenwei", "tz": "Asia/Singapore"},
    "bot": {"name": "Acme Pipelines", "email": "pipelines@acme.dev", "bot": True, "tz": "UTC"},
}

SITE = "https://acme.atlassian.net"
WORKSPACE = "acme"

SPACES = [
    {"key": "SHOP", "id": "10000", "name": "Web Shop", "lead": "alex"},
    {"key": "PAY", "id": "10001", "name": "Payments", "lead": "priya"},
    {"key": "OPS", "id": "10002", "name": "Platform Ops", "lead": "jonas"},
    {"key": "MOB", "id": "10003", "name": "Mobile", "lead": "chen"},
    # Nothing changed here for ~8 months: hidden as dormant (dormant_days 90).
    {"key": "LEG", "id": "10004", "name": "Legacy CMS", "lead": "jonas"},
    # Archived: hidden whatever the dormant setting.
    {"key": "OLD", "id": "10005", "name": "Old Intranet", "lead": "alex", "archived": True, "archived_days": 143},
]

# Bitbucket Cloud repositories (workspace "acme"). default_reviewers are added to new PRs;
# merge_strategy is the main branch's default (else merge_commit). merge_checks: the branch
# restrictions Bitbucket checks before a merge (mock.py `bb_merge_checks`), enforced unless
# "enforce": False; mobile-app, design-system and data-pipeline have none.
REPOS = {
    "web-shop": {"default": "main", "language": "typescript", "description": "Customer-facing web shop (React + Vite)", "default_reviewers": ["alex", "maria"],
                 "merge_strategy": "squash", "merge_checks": {"minimum_approvals": 1, "minimum_successful_builds": 1, "resolved_tasks": True}},
    "payments-api": {"default": "main", "language": "go", "description": "Payments, refunds, payouts and merchant webhooks", "default_reviewers": ["priya", "jonas"],
                     "merge_checks": {"minimum_approvals": 1, "no_changes_requested": True}},
    # Like a real infrastructure repository (check24/thv-infrastructure): two approvals, enforced.
    "infra-ansible": {"default": "master", "language": "python", "description": "Ansible for staging and production", "default_reviewers": ["jonas"],
                      "merge_checks": {"minimum_approvals": 2, "maximum_commits_behind": 49, "minimum_default_reviewer_approvals": 1,
                                       "no_changes_requested": True, "resolved_comments": True, "resolved_tasks": True}},
    "mobile-app": {"default": "develop", "language": "kotlin", "description": "Acme Shop for Android", "default_reviewers": ["chen"]},
    "design-system": {"default": "main", "language": "typescript", "description": "Shared React components and design tokens", "default_reviewers": ["alex", "maria"]},
    "data-pipeline": {"default": "main", "language": "python", "description": "Nightly exports and event ingestion (Airflow)", "default_reviewers": ["jonas", "priya"]},
}

# allow_*: the merge methods the repository allows (GitHub's flags; all when left out).
GITHUB_REPOS = {"sam-rivera/dotfiles": {"default": "main", "description": "My dotfiles: zsh, tmux, neovim", "allow_merge_commit": False, "allow_rebase_merge": False}}


def issues(t):
    """Every Jira ticket. Watchers also get reporter, assignee and commenters (Jira's autowatch)."""
    out = []

    def add(key, type, summary, status, priority, assignee, reporter, created, updated, description=None, comments=(), labels=(), parent=None, watchers=()):
        out.append({
            "key": key, "type": type, "summary": summary, "status": status, "priority": priority,
            "assignee": assignee, "reporter": reporter, "created": created, "updated": updated,
            "description": description, "labels": list(labels), "parent": parent, "watchers": list(watchers),
            "comments": [{"author": a, "created": c, "body": b} for a, c, b in comments],
        })

    # ---------------------------------------------------------------- SHOP: Web Shop
    add("SHOP-120", "Epic", "Checkout 2.0", "In Progress", "High", "alex", "alex", t(62, "09:40"), t(1, "16:05"),
        labels=["checkout", "q4-2026"], watchers=["sam", "maria"],
        description="""
## Goal
Rebuild checkout as a step-based flow that converts better on mobile and supports coupons, saved addresses and express payments.

## Milestones
| Milestone | Owner | Target | State |
|---|---|---|---|
| Step-based checkout | @[Alex Kim] | {date:-30d} | {status:green:DONE} |
| Coupon codes | @[Sam Rivera] | {date:+5d} | {status:blue:IN REVIEW} |
| Saved addresses | @[Maria Lopez] | {date:+18d} | {status:neutral:PLANNED} |
| Apple Pay / Google Pay | @[Chen Wei] | {date:+25d} | {status:neutral:PLANNED} |

:::info
Checkout 2.0 ships behind the `checkout_v2` feature flag. Rollout: 5% → 25% → 100% after the Black Friday code freeze.
:::

### Success metrics
- Mobile checkout conversion ~~+2 pp~~ **+3 pp** (raised after the Q3 review)
- Coupon errors below _0.5%_ of attempts
- No increase in payment declines

Full rationale in the [Checkout 2.0 one-pager](https://acme.atlassian.net/wiki/spaces/SHOP/pages/2342913/Checkout+2.0):
<card https://acme.atlassian.net/wiki/spaces/SHOP/pages/2342913/Checkout+2.0>
""",
        comments=[
            ("alex", t(21, "10:12"), "Kick-off notes are in the one-pager. Coupons are the next big chunk. @[Sam Rivera] can you own that one? :rocket:"),
            ("sam", t(21, "11:30"), "Sure, I'll take it as SHOP-142 and split the server-side validation into a sub-task."),
            ("chen", t(9, "08:15"), "Mobile will reuse the coupon endpoint, please keep the error codes stable: `COUPON_EXPIRED`, `COUPON_USED`, `COUPON_UNKNOWN`."),
        ])

    add("SHOP-142", "Story", "Coupon codes at checkout", "In Code Review", "High", "sam", "alex", t(19, "14:02"), t(1, "17:48"),
        labels=["checkout", "frontend"], parent="SHOP-120", watchers=["maria"],
        description="""
## Context
Marketing wants to run the **Black Friday** campaign with single-use coupon codes. Today the checkout has no way to enter a code, so support applies discounts by hand.

## Acceptance criteria
[x] Customer can enter a coupon code in the order summary step
[x] Code is validated server-side (SHOP-143)
[ ] Discount line is shown in the order summary (SHOP-144)
[ ] Expired or already used codes show a clear error message
[ ] Works with the `checkout_v2` flag on and off

## API
The shop backend validates codes with `POST /api/coupons/validate`:
```json
{
  "code": "BLACKFRIDAY26",
  "cartId": "c_9f2a71",
  "currency": "EUR"
}
```

:::warning
Codes are **case-insensitive** but must be stored upper-case: the legacy CMS (LEG) still sends lower-case codes.
:::

Designs: [Figma, coupon field](https://www.figma.com/file/acme-checkout?node-id=142)
""",
        comments=[
            ("maria", t(11, "09:20"), "Copy for the error states is in the Figma file. Please use the same tone as the address form errors."),
            ("sam", t(3, "18:10"), "PR is up: [web-shop#87](https://bitbucket.org/acme/web-shop/pull-requests/87). The discount line (SHOP-144) is still in progress."),
            ("alex", t(2, "10:41"), "Approved. One thing for a follow-up: the validate call fires on every keystroke, we should debounce it (300 ms is fine)."),
            ("maria", t(1, "17:48"), "@[Sam Rivera] found an edge case on staging: apply a code, then remove the last item from the cart. The discount line stays. Can you look at it before we merge?"),
        ])

    add("SHOP-143", "Sub-task", "Coupon code: server-side validation", "Done", "Medium", "sam", "sam", t(18, "10:00"), t(6, "16:20"),
        parent="SHOP-142", labels=["checkout"],
        description="""
Validate codes against the promotions service before they reach the order. Cache the answer for 60 s per cart so typing doesn't hammer the service.

```ts
// src/server/coupons.ts
export async function validateCoupon(code: string, cartId: string): Promise<CouponResult>
```

[x] Normalise to upper case
[x] Map promotion errors to `COUPON_EXPIRED`, `COUPON_USED`, `COUPON_UNKNOWN`
[x] Unit tests
""")

    add("SHOP-144", "Sub-task", "Coupon code: show discount line in order summary", "In Progress", "Medium", "sam", "sam", t(18, "10:05"), t(2, "15:30"),
        parent="SHOP-142", labels=["checkout"],
        description="""
Show the discount as its own line under the subtotal: negative amount in green, the code in brackets.

| Subtotal | Discount | Total |
|---|---|---|
| €84.90 | −€12.74 (BLACKFRIDAY26) | €72.16 |

:::note
The total must be recalculated whenever the cart changes. See the edge case Maria found in SHOP-142.
:::
""",
        comments=[("sam", t(2, "15:30"), "Started on this in the SHOP-142 branch; the summary needs the discount from the cart context first.")])

    add("SHOP-151", "Bug", "Cart badge shows stale item count after removing the last item", "In Progress", "Medium", "sam", "maria", t(5, "11:47"), t(2, "09:35"),
        labels=["cart", "bug-bash-nov"],
        description="""
## Steps to reproduce
1. Add one product to the cart
2. Open the mini cart and remove it
3. Look at the cart icon in the header

**Expected:** the badge disappears.
**Actual:** the badge still shows `1` until the page is reloaded.

| Browser | Affected |
|---|---|
| Chrome 131 | {status:red:YES} |
| Safari 18.1 | {status:red:YES} |
| Firefox 132 | {status:green:NO} |

!media cart-badge-stale.png
""",
        comments=[
            ("maria", t(5, "11:52"), "Happens on Chrome and Safari, Firefox looks fine."),
            ("sam", t(2, "09:35"), "Root cause: the badge reads `items.length` from a memoized selector that isn't invalidated when the cart becomes empty. Fix is on a local branch, PR after the coupon work."),
        ])

    add("SHOP-155", "Bug", "Safari 17: payment iframe height collapses on window resize", "Selected for Development", "High", "sam", "maria", t(3, "16:22"), t(3, "16:22"),
        labels=["safari", "checkout"],
        description="""
On Safari 17 (macOS and iOS) the card iframe collapses to 0 px height after the window is resized or the device rotates. Customers can't enter their card details any more.

:::error
`ResizeObserver loop completed with undelivered notifications.` is logged right before the iframe collapses.
:::

Probably our wrapper sets `height: auto` on the container while the iframe still reports its old size:

```css
.payment-frame { height: auto; min-height: 0; }
```

Reproduces on BrowserStack: iPhone 14, iOS 17.6, rotate twice.
""")

    add("SHOP-158", "Task", "Remove the legacy jQuery tooltip plugin", "Backlog", "Lowest", None, "alex", t(41, "13:00"), t(41, "13:00"),
        labels=["tech-debt"],
        description="The tooltip plugin is the last reason we load jQuery (38 kB gzip). Replace the 6 remaining usages with the design-system `Tooltip` and drop the dependency.")

    add("SHOP-160", "Story", "Lazy-load product images below the fold", "In Progress", "Medium", "maria", "alex", t(9, "10:30"), t(hours=3),
        labels=["performance"],
        description="""
Category pages load all product images eagerly. On a category with 48 products that's ~3.2 MB before the first interaction.

## Plan
- Native `loading="lazy"` for images below the first two rows
- `fetchpriority="high"` for the first image (the LCP candidate)
- IntersectionObserver fallback for the carousel

| Page | LCP before | Target |
|---|---|---|
| /c/shoes | 3.9 s | < 2.5 s |
| /c/outdoor | 4.4 s | < 2.5 s |
""",
        comments=[("alex", t(8, "09:12"), "Let's measure LCP before and after on the shoes category, it has 48 products.")])

    add("SHOP-137", "Story", "Share a wishlist via link", "In Code Review", "Medium", "alex", "maria", t(22, "15:10"), t(1, "11:05"),
        labels=["wishlist"],
        description="""
Customers want to share their wishlist (birthdays, weddings). The shared view is **read-only** and the link expires after 30 days.

[x] Share button on the wishlist page
[x] Public read-only route `/wishlist/shared/:token`
[ ] Expiry banner when the link is older than 30 days
""",
        comments=[
            ("maria", t(20, "10:00"), "Should the shared list be read-only? I'd say yes."),
            ("alex", t(20, "10:30"), "Read-only, and the link expires after 30 days."),
            ("alex", t(1, "11:05"), "@[Sam Rivera] could you review [web-shop#84](https://bitbucket.org/acme/web-shop/pull-requests/84) today? I'd like to get it into Thursday's release."),
        ])

    add("SHOP-139", "Story", "Infinite scroll on category pages", "Rejected", "Low", None, "sam", t(27, "11:40"), t(24, "16:10"),
        labels=["catalog", "ux"],
        description="""
Replace the pagination on category pages with infinite scroll: the next 24 products load when the customer reaches the last row.

- Keep the URL in sync (`?page=3`) so the back button works
- Show a _Back to top_ button after two pages
""",
        comments=[
            ("maria", t(26, "09:30"), "We tried this on the outlet pages last year: the footer (shipping and returns links) became unreachable and support calls went up."),
            ("alex", t(24, "16:10"), "Closing this. Infinite scroll hurt SEO in the outlet test too. We keep pagination plus a _Load more_ button; SHOP-160 makes the extra images cheap enough."),
        ])

    add("SHOP-133", "Bug", "Prices in CHF are rounded to cents instead of 0.05", "Done", "High", "sam", "priya", t(16, "09:05"), t(8, "14:30"),
        labels=["pricing", "chf"],
        description="""
Swiss customers see prices like `CHF 12.37`. Cash rounding in Switzerland is to 0.05 (Rappen), so it must read `CHF 12.35`.

> Prices on the invoice are already correct, only the shop UI is off. (support ticket #48213)

---

:::success
Fixed in release 2026.11.1 and checked on production with a Swiss test account: `CHF 12.37` now reads `CHF 12.35`.
:::
""",
        comments=[
            ("sam", t(13, "16:00"), "Fix is in [web-shop#79](https://bitbucket.org/acme/web-shop/pull-requests/79)."),
            ("bot", t(8, "14:30"), "Deployed to production with release 2026.11.1 :white_check_mark:"),
        ])

    add("SHOP-146", "Task", "Playwright smoke test for guest checkout", "QA", "Medium", "maria", "sam", t(12, "13:15"), t(1, "15:00"),
        labels=["testing"],
        description="Add a Playwright smoke test that buys one product as a guest with the test card `4111 1111 1111 1111` and checks the confirmation page. It runs on every pull request.",
        comments=[("maria", t(1, "15:00"), "Merged, the smoke test runs on every PR now. Moving to QA so someone else double-checks the pipeline config.")])

    add("SHOP-149", "Story", "Show a delivery estimate on the product page", "QA", "Medium", "sam", "alex", t(14, "10:20"), t(2, "17:05"),
        labels=["pdp"],
        description="""
Show "Delivered by Thu, 13 Nov" on the product page, using the carrier SLA table from the logistics API.

[x] Fetch the SLA per warehouse
[x] Respect cut-off times (orders after 15:00 ship the next working day)
[x] Hide the estimate for made-to-order products
""",
        comments=[("bot", t(2, "17:05"), "Deployed to staging with release 2026.11.2-rc1")])

    add("SHOP-162", "Bug", "Search suggestions flicker when typing fast", "Backlog", "Medium", None, "sam", t(2, "20:40"), t(2, "20:40"),
        labels=["search"],
        description="""
Typing quickly in the search box makes the suggestion list flicker: every keystroke clears the list before the new results arrive.

Probably the request for `ab` resolves after the one for `abc`. We should cancel stale requests (`AbortController`) and keep the old list until new results are in.
""")

    # ---------------------------------------------------------------- PAY: Payments
    add("PAY-300", "Epic", "Webhook reliability", "In Progress", "High", "priya", "priya", t(52, "10:00"), t(2, "12:00"),
        labels=["webhooks"], watchers=["sam", "jonas"],
        description="""
## Problem
In October **2.4%** of merchant webhooks failed on the first attempt and were never retried. Partners reconcile by polling, which costs them and us.

## Decisions
<> Retries use exponential backoff with full jitter, capped at 24 hours
<> Events are delivered at least once; merchants dedupe by `event_id`
<> Failed deliveries are visible in the merchant dashboard

## Work
| Ticket | Scope |
|---|---|
| PAY-311 | Retry queue with backoff |
| OPS-99 | Alerting on queue depth |
| PAY-305 | Payout CSV timezone (found during the analysis) |
""",
        comments=[("priya", t(30, "11:00"), "The decision record from the architecture review is linked in the one-pager.")])

    add("PAY-311", "Story", "Retry failed webhooks with exponential backoff", "In Progress", "Highest", "sam", "priya", t(12, "09:30"), t(hours=2),
        labels=["webhooks", "reliability"], parent="PAY-300",
        description="""
## Context
When a merchant endpoint answers with a 5xx or times out, we drop the event. Retry it with exponential backoff instead, so short outages on the merchant side don't lose payment events.

## Algorithm
```go
// next attempt after n failures: base * 2^n, capped, with full jitter
delay := min(maxDelay, base*time.Duration(1<<n))
delay = time.Duration(rand.Int63n(int64(delay)))
```

## Acceptance criteria
[x] Failed deliveries are persisted with attempt count and next attempt time
[x] Backoff doubles per attempt (30 s base)
[ ] Full jitter, so a big outage doesn't produce retry waves
[ ] Give up after 24 hours and mark the event `failed_permanently`
[ ] Expose `webhook_retry_queue_depth` for OPS-99

:::note
Merchants dedupe by `event_id`, so delivering twice is fine. Losing an event is not.
:::

:::expand Retry schedule (without jitter)
| Attempt | Delay | Elapsed |
|---|---|---|
| 1 | 30 s | 30 s |
| 2 | 1 min | 1.5 min |
| 3 | 2 min | 3.5 min |
| 8 | 64 min | ~2 h |
| 12+ | 6 h (cap) | up to 24 h |
:::
""",
        comments=[
            ("priya", t(11, "10:05"), "Merchants with flaky endpoints currently lose events after the first 5xx. This is the top ask from the partner team."),
            ("jonas", t(5, "14:22"), "Please expose the retry queue depth as a metric, I'll add the alert in OPS-99."),
            ("sam", t(2, "18:40"), "Draft PR: [payments-api#217](https://bitbucket.org/acme/payments-api/pull-requests/217). Next: jitter, so retries after a big outage don't arrive in waves."),
        ])

    add("PAY-318", "Bug", "Idempotency key ignored on partial refunds", "In Code Review", "High", "sam", "priya", t(8, "11:11"), t(2, "16:45"),
        labels=["refunds"],
        description="""
Partial refunds ignore the `Idempotency-Key` header, so a retried request refunds twice.

```bash
curl -X POST https://api.acme.dev/v1/payments/pay_8Kd2/refunds \\
  -H 'Idempotency-Key: 7c1e0b5a-refund-1' \\
  -d '{"amount": 1250, "currency": "EUR"}'
```

Sending this twice creates **two** refunds of €12.50. Full refunds are fine because the second one fails on the remaining amount.

:::error
Seen in production on {date:-9d} and {date:-8d} for merchant `m_4471` (Fjord Outdoor). Finance reversed both by hand.
:::
""",
        comments=[
            ("priya", t(8, "11:15"), "Seen twice this week: the partner retried a partial refund with the same key and we refunded twice."),
            ("priya", t(2, "16:45"), "Approved, thanks! Let's get @[Jonas Weber] to look at the migration too."),
        ])

    add("PAY-322", "Task", "Rotate Adyen API credentials before they expire", "Selected for Development", "High", "sam", "jonas", t(6, "09:00"), t(6, "09:00"),
        labels=["security", "compliance"],
        description="""
:::warning
The current Adyen API credentials expire on {date:+21d}. Payments stop working when they do.
:::

1. Create new credentials in the Adyen customer area (live and test)
2. Store them in Vault under `secret/payments/adyen`
3. Roll out with `make deploy ENV=staging`, then production
4. Revoke the old credentials after 48 hours

Owner of the Adyen account: @[Jonas Weber]
""")

    add("PAY-305", "Bug", "Payout report CSV uses UTC instead of the merchant's timezone", "In Progress", "Medium", "priya", "sam", t(15, "10:10"), t(2, "11:20"),
        labels=["payouts"],
        description="""
The daily payout CSV uses UTC for `payout_date`. Merchants in Europe see payouts made after 23:00 local time on the next day, and their bookkeeping doesn't match the bank statement.

Use the merchant's timezone from the merchant profile. Keep a `payout_date_utc` column for existing integrations.
""",
        comments=[("sam", t(2, "11:20"), "Left a review on #214: the DST switch on the last Sunday of October moves a payout into the next day for Berlin merchants.")])

    add("PAY-290", "Story", "Support SEPA Instant payouts", "Done", "High", "priya", "sam", t(45, "09:00"), t(19, "10:00"),
        labels=["payouts", "sepa"],
        description="""
Offer SEPA Instant Credit Transfer for payouts in the eurozone. Funds arrive within 10 seconds, 24/7.

[x] Bank partner integration
[x] Fall back to regular SEPA when the receiving bank doesn't support Instant
[x] Fee in the merchant contract
""",
        comments=[("bot", t(19, "10:00"), "Deployed to production with release 2026.10.3")])

    add("PAY-327", "Task", "Upgrade payments-api to Go 1.25", "Backlog", "Low", "sam", "sam", t(4, "17:30"), t(4, "17:30"),
        labels=["tech-debt"],
        description="Go 1.25 is out. Bump `go.mod`, the Docker base image and the pipeline image. Make sure the `encoding/json/v2` experiment isn't picked up by accident.")

    # ---------------------------------------------------------------- OPS: Platform Ops
    add("OPS-88", "Task", "Migrate staging Postgres to 16", "In Progress", "High", "jonas", "jonas", t(20, "10:00"), t(2, "16:00"),
        labels=["postgres"], watchers=["sam"],
        description="""
Move the staging cluster from PostgreSQL 13 to 16, before production in December.

[x] Test a restore of last night's backup on a PG16 instance
[x] Check extensions (`pg_stat_statements`, `pgcrypto`)
[ ] Cut over with logical replication
[ ] Update connection strings in Vault

```bash
ansible-playbook playbooks/site.yml -i inventories/staging --tags postgres --check
```
""",
        comments=[("jonas", t(2, "16:00"), "Staging cut-over is scheduled for Thursday 07:00, PR is [infra-ansible#59](https://bitbucket.org/acme/infra-ansible/pull-requests/59).")])

    add("OPS-91", "Bug", "Nightly backup job silently skips the orders schema", "In Progress", "Highest", "sam", "jonas", t(3, "08:12"), t(minutes=50),
        labels=["backup", "incident"],
        description="""
:::error
The backup from {date:-4d} is missing the schema `orders`. The job still reports success.
:::

{color:#de350b}**Don't** run anything against the production database until the restore test is done.{color}

## What we know
- `pg_backup.sh` builds the schema list from `pg_namespace`
- since the October migration `orders` is owned by `orders_app`, not `app`
- the job only logs the schemas it _dumped_, so nobody noticed

```
02:00:04 backup: dumping schemas: public, catalog, customers, payments
02:14:51 backup: done (4 schemas, 18.2 GB)
```

## To do
[x] Find the root cause
[ ] Dump every schema except an explicit deny list
[ ] Log skipped schemas as a warning
[ ] Alert when a schema disappears from the dump
[ ] Restore test with the auditors on Friday
""",
        comments=[
            ("jonas", t(3, "08:14"), "@[Sam Rivera] this one is urgent: the auditors want a restore test on Friday and `orders` is missing from the last 3 backups."),
            ("sam", t(2, "14:05"), "Found it: the schema list comes from `pg_namespace` filtered by owner, and `orders` belongs to `orders_app` since the migration in October. Testing a fix on staging."),
        ])

    add("OPS-94", "Task", "Rotate TLS certificates for the internal registry", "Done", "Medium", "sam", "jonas", t(12, "09:00"), t(6, "11:00"),
        labels=["tls"],
        description="The registry certificate expires at the end of the month. Rotate it with the new internal CA and roll it out to every build agent.")

    add("OPS-97", "Story", "Self-service preview environments per pull request", "Backlog", "Medium", None, "sam", t(25, "15:00"), t(10, "10:00"),
        labels=["dx"],
        description="""
Every web-shop pull request gets its own preview environment (`pr-87.preview.acme.dev`), torn down on merge.

:::expand Rough design
- A namespace per PR in the staging cluster
- Seeded from an anonymised database snapshot
- Bitbucket Pipelines posts the URL as a build status
:::

It would save QA a lot of waiting for the shared staging.
""",
        comments=[("jonas", t(10, "10:00"), "Love it. Parking it until the Postgres upgrade is done.")])

    add("OPS-99", "Task", "Alert on webhook retry queue depth", "Selected for Development", "Medium", "sam", "jonas", t(4, "10:30"), t(4, "10:30"),
        labels=["monitoring"],
        description="""
Alert when the webhook retry queue (<https://acme.atlassian.net/browse/PAY-311>) grows faster than it drains.

```promql
sum(webhook_retry_queue_depth) > 5000
  and deriv(sum(webhook_retry_queue_depth)[15m:1m]) > 0
```

Page the payments on-call, not platform.
""")

    # ---------------------------------------------------------------- MOB: Mobile
    add("MOB-190", "Story", "Dark mode for order history", "Done", "Low", "chen", "maria", t(45, "10:00"), t(32, "15:00"),
        labels=["android", "dark-mode"],
        description="Use the dark theme tokens in the order history screen.")

    add("MOB-198", "Task", "Bump Kotlin to 2.1 and AGP to 8.7", "In Code Review", "Low", "sam", "chen", t(9, "10:00"), t(3, "09:40"),
        labels=["android", "tech-debt"],
        description="Kotlin 2.1 and AGP 8.7 are required for the new Compose compiler. Update `gradle/libs.versions.toml`, fix the deprecations and check build times on CI.",
        comments=[("chen", t(3, "09:40"), "Pipeline is red on the emulator tests. I think it's the flaky `CheckoutFlowTest` again, can you re-run it?")])

    add("MOB-204", "Bug", "Android: crash on cold start when offline", "In Progress", "Highest", "chen", "maria", t(4, "07:55"), t(1, "18:20"),
        labels=["android", "crash"], watchers=["sam"],
        description="""
The app crashes on a cold start without network.

```kotlin
java.lang.IllegalStateException: Cannot access database on the main thread
    at dev.acme.shop.data.OfflineCache.load(OfflineCache.kt:42)
    at dev.acme.shop.MainActivity.onCreate(MainActivity.kt:31)
```

| Version | Crash-free users |
|---|---|
| 3.14.0 | 97.1% |
| 3.13.2 | 99.6% |

:::warning
Release 3.14.1 is blocked on this.
:::
""",
        comments=[
            ("maria", t(4, "08:00"), "Repro: airplane mode, force-stop the app, open it. 100% on a Pixel 7 with Android 15."),
            ("chen", t(1, "18:20"), "Draft PR [mobile-app#129](https://bitbucket.org/acme/mobile-app/pull-requests/129): the offline cache was read before Room finished migrating."),
        ])

    add("MOB-210", "Story", "Apple Pay and Google Pay buttons in app checkout", "Selected for Development", "High", "chen", "sam", t(10, "14:00"), t(5, "10:00"),
        labels=["checkout"],
        description="Show Apple Pay (iOS) and Google Pay (Android) as express checkout options above the card form. It uses the same payment session as the web checkout (SHOP-120).")

    add("MOB-215", "Sub-task", "Google Pay button: handle unsupported devices", "Backlog", "Medium", "chen", "chen", t(5, "10:05"), t(5, "10:05"),
        parent="MOB-210", labels=["android"],
        description="Hide the Google Pay button when `isReadyToPay` returns false, and log the reason.")

    # ---------------------------------------------------------------- LEG: Legacy CMS (dormant)
    add("LEG-35", "Story", "Editors want draft previews", "Backlog", "Low", "jonas", "maria", t(214, "10:00"), t(187, "11:00"),
        description="Editors want to preview a draft article as it will look on the site before publishing it.")
    add("LEG-38", "Task", "Disable the legacy XML-RPC endpoint", "In Progress", "Medium", "sam", "jonas", t(200, "09:00"), t(179, "16:00"),
        description="The XML-RPC endpoint was only used by the old newsroom app, which is gone. Disable it and remove the code.")
    add("LEG-41", "Bug", "Image uploads over 10 MB time out", "Selected for Development", "Medium", "sam", "maria", t(185, "14:00"), t(174, "10:30"),
        description="Uploading an image larger than 10 MB in the editor times out after 30 s. Increase the proxy timeout or upload straight to S3.")

    # ---------------------------------------------------------------- OLD: Old Intranet (archived)
    add("OLD-9", "Bug", "Login form accepts an empty password", "Done", "High", "sam", "jonas", t(372, "10:00"), t(357, "12:00"),
        description="The intranet login form accepts an empty password for LDAP users when the bind DN is anonymous.")
    add("OLD-12", "Task", "Move the intranet wiki to Confluence", "In Progress", "Low", "sam", "alex", t(336, "10:00"), t(307, "15:00"),
        description="Move the remaining 140 pages of the old intranet wiki to Confluence before the intranet is switched off.")
    return out


def history(t):
    """Jira's "recently viewed" list (issueHistory()), newest first."""
    return [
        ("SHOP-142", t(minutes=40)), ("PAY-311", t(hours=2)), ("OPS-91", t(hours=3)), ("SHOP-151", t(1, "16:40")),
        ("PAY-318", t(1, "11:02")), ("MOB-204", t(2, "09:10")), ("SHOP-137", t(2, "08:55")), ("PAY-305", t(3, "14:30")),
        ("SHOP-120", t(5, "10:00")), ("LEG-41", t(30, "15:00")),
    ]


def pull_requests(t):
    """Bitbucket Cloud pull requests. reviewers: (who, None | "approved" | "changes_requested", when)."""
    P = []

    def pr(repo, id, title, author, state, source, created, updated, reviewers=(), description="", draft=False, comments=0, tasks=(), statuses=(),
           destination=None, closed_by=None, reason="", participants=(), said=(), close_source_branch=True, inline=()):
        """said: (who, text) of the first comments, oldest first; the mock makes up the rest of `comments`.
        close_source_branch: Bitbucket deletes the source branch when the PR merges.
        inline: comments on diff lines, (who, file, text, nth added line of the file, [(who, reply)])."""
        P.append({
            "repo": repo, "id": id, "title": title, "author": author, "state": state, "draft": draft, "close_source_branch": close_source_branch,
            "source": source, "destination": destination or REPOS[repo]["default"], "created": created, "updated": updated,
            "reviewers": [{"user": u, "state": s, "at": a} for u, s, a in reviewers],
            "participants": list(participants), "description": description, "comment_count": comments,
            "tasks": [{"state": s, "content": c} for s, c in tasks],
            "statuses": [{"key": k, "name": n, "state": s} for k, n, s in statuses],
            "closed_by": closed_by, "reason": reason, "said": [list(c) for c in said],
            "inline": [[who, path, text, nth, [list(r) for r in replies]] for who, path, text, nth, replies in inline],
        })

    # web-shop
    pr("web-shop", 79, "SHOP-133 Round CHF prices to 0.05", "sam", "MERGED", "SHOP-133-chf-rounding", t(13, "15:40"), t(9, "10:15"),
       reviewers=[("alex", "approved", t(10, "09:30")), ("maria", "approved", t(9, "09:50"))], comments=2, closed_by="alex",
       statuses=[("build", "Pipeline #2198 · build", "SUCCESSFUL"), ("lint", "Pipeline #2198 · lint", "SUCCESSFUL")],
       description="Cash rounding for CHF (0.05 steps). Fixes SHOP-133.")
    pr("web-shop", 83, "Experiment: React Server Components for the product page", "alex", "DECLINED", "experiment/rsc-pdp", t(15, "11:00"), t(12, "17:30"),
       reviewers=[("sam", None, None), ("maria", None, None)], comments=5, closed_by="alex", reason="Not pursuing this quarter, see the notes in SHOP-120.",
       statuses=[("build", "Pipeline #2170 · build", "FAILED")],
       description="Spike: render the PDP with React Server Components. Not meant to be merged as is.")
    pr("web-shop", 84, "SHOP-137 Share a wishlist via link", "alex", "OPEN", "feature/SHOP-137-share-wishlist", t(3, "14:20"), t(1, "11:05"),
       reviewers=[("sam", None, None), ("maria", "approved", t(2, "10:15"))], comments=4,
       tasks=[("RESOLVED", "Use the design-system Toast for the copied-link message"), ("UNRESOLVED", "Add the expiry banner")],
       statuses=[("build", "Pipeline #2283 · build", "SUCCESSFUL"), ("e2e", "Pipeline #2283 · e2e", "SUCCESSFUL")],
       description="Share button on the wishlist page and a public read-only route `/wishlist/shared/:token`. Links expire after 30 days.")
    pr("web-shop", 85, "SHOP-146 Playwright smoke test for guest checkout", "maria", "MERGED", "SHOP-146-playwright-guest", t(4, "16:00"), t(1, "14:40"),
       reviewers=[("sam", "approved", t(1, "13:55")), ("alex", "approved", t(2, "09:20"))], comments=3, closed_by="maria",
       statuses=[("build", "Pipeline #2276 · build", "SUCCESSFUL"), ("e2e", "Pipeline #2276 · e2e", "SUCCESSFUL")],
       description="Buys one product as a guest with the test card and checks the confirmation page. Runs in the PR pipeline.")
    pr("web-shop", 86, "SHOP-149 Delivery estimate on the product page", "sam", "MERGED", "SHOP-149-delivery-estimate", t(5, "13:10"), t(2, "16:30"),
       reviewers=[("alex", "approved", t(3, "10:05")), ("maria", "approved", t(2, "15:50"))], comments=4, closed_by="alex",
       statuses=[("build", "Pipeline #2266 · build", "SUCCESSFUL"), ("e2e", "Pipeline #2266 · e2e", "SUCCESSFUL")],
       description="Shows \"Delivered by …\" using the carrier SLA table. Fixes SHOP-149.")
    pr("web-shop", 87, "SHOP-142 Coupon codes at checkout", "sam", "OPEN", "SHOP-142-coupon-codes", t(3, "18:05"), t(1, "17:50"),
       reviewers=[("alex", "approved", t(2, "10:40")), ("maria", None, None)], comments=6,
       tasks=[("RESOLVED", "Rename useCoupon to useCouponCode"), ("UNRESOLVED", "Add a test for expired coupons")],
       statuses=[("build", "Pipeline #2271 · build", "SUCCESSFUL"), ("lint", "Pipeline #2271 · lint", "SUCCESSFUL"), ("e2e", "Pipeline #2271 · e2e", "SUCCESSFUL")],
       said=[("alex", "Nice and small. Can we call it `useCouponCode`? `useCoupon` reads like it applies one."),
             ("sam", "Renamed."),
             ("maria", "What happens with an expired code? I only see the happy path in the tests."),
             ("sam", "Good point, adding a test for expired coupons."),
             ("alex", "Approved, the rest is fine for a first version behind the flag."),
             ("maria", "I'll do a pass on staging this afternoon.")],
       inline=[("alex", "src/checkout/useCoupon.ts", "`useCouponCode` here too, so it matches the field?", 1, [("sam", "Done in the rename commit.")]),
               ("maria", "src/checkout/CouponField.tsx", "Should an expired code keep the text in the field, so people can fix a typo?", 4, []),
               ("alex", "src/server/coupons.ts", "Nit: `toUpperCase()` before the lookup, codes are printed in caps on the flyers.", 2, [("sam", "Good catch, will do."), ("alex", "👍")])],
       description="## What\n\nCoupon field in the order summary step, server-side validation (SHOP-143) and the discount line (SHOP-144, in progress).\n\n- Behind `checkout_v2`\n- Codes are case-insensitive\n\n## Test\n\n1. Add anything to the cart\n2. Enter `WELCOME10` in the summary step")
    pr("web-shop", 88, "chore(deps): bump axios from 1.7.2 to 1.7.9", "bot", "OPEN", "deps/axios-1.7.9", t(2, "06:00"), t(2, "06:12"),
       reviewers=[("sam", None, None), ("alex", None, None)],
       statuses=[("build", "Pipeline #2280 · build", "SUCCESSFUL"), ("lint", "Pipeline #2280 · lint", "SUCCESSFUL")],
       description="Bumps axios from 1.7.2 to 1.7.9.\n\nRelease notes: https://github.com/axios/axios/releases/tag/v1.7.9")

    # payments-api
    pr("payments-api", 210, "PAY-290 SEPA Instant payouts", "priya", "MERGED", "PAY-290-sepa-instant", t(26, "15:30"), t(20, "11:45"),
       reviewers=[("sam", "approved", t(21, "10:00")), ("jonas", "approved", t(20, "09:40"))], comments=7, closed_by="priya",
       statuses=[("unit", "Pipeline #981 · unit tests", "SUCCESSFUL"), ("integration", "Pipeline #981 · integration tests", "SUCCESSFUL")],
       description="SEPA Instant Credit Transfer for payouts, with fallback to regular SEPA.")
    pr("payments-api", 212, "Add OpenTelemetry tracing to the refund flow", "jonas", "OPEN", "otel/refund-tracing", t(4, "10:30"), t(4, "15:10"),
       reviewers=[("sam", None, None), ("priya", "approved", t(4, "15:10"))], comments=2,
       tasks=[("UNRESOLVED", "Drop the debug exporter before merging"), ("UNRESOLVED", "Sample at 10% in production"), ("RESOLVED", "Name spans after the handler")],
       statuses=[("unit", "Pipeline #1012 · unit tests", "SUCCESSFUL"), ("integration", "Pipeline #1012 · integration tests", "SUCCESSFUL")],
       # The ticket only in the description, next to look-alikes that aren't tickets.
       description="Spans for create/capture/refund, exported via OTLP to the collector. The retry queue spans are what OPS-99 alerts on.\n\n"
                   "Span attributes are UTF-8; idempotency keys go in as SHA-256 hashes, never raw.")
    pr("payments-api", 214, "PAY-305 Use the merchant's timezone in payout CSVs", "priya", "OPEN", "PAY-305-payout-csv-timezone", t(6, "09:45"), t(2, "11:20"),
       reviewers=[("sam", "changes_requested", t(2, "11:20")), ("jonas", None, None)], comments=5,
       statuses=[("unit", "Pipeline #1019 · unit tests", "SUCCESSFUL"), ("integration", "Pipeline #1019 · integration tests", "FAILED")],
       said=[("priya", "Merchants in Berlin saw payouts on the wrong day around midnight. This keeps `payout_date` local and adds `payout_date_utc`."),
             ("jonas", "Do the finance exports read `payout_date`? They expect UTC today."),
             ("priya", "They do. I'll point them at the new column in the same release."),
             ("sam", "The DST switch on the last Sunday of October moves a payout into the next day for Berlin merchants. Please add a test for it."),
             ("priya", "The integration tests fail on the DST case now, looking into it.")],
       inline=[("sam", "internal/payouts/report.go", "This uses the server's zone when the merchant has none. Fall back to UTC instead?", 3, [("priya", "Yes, changing it.")])],
       description="`payout_date` in the merchant's timezone, plus a new `payout_date_utc` column.")
    pr("payments-api", 216, "PAY-318 Honour idempotency keys on partial refunds", "sam", "OPEN", "PAY-318-idempotent-partial-refunds", t(3, "11:30"), t(2, "16:45"),
       reviewers=[("priya", "approved", t(2, "16:45")), ("jonas", None, None)], comments=3, close_source_branch=False,
       tasks=[("RESOLVED", "Add a migration for the unique index")],
       statuses=[("unit", "Pipeline #1022 · unit tests", "SUCCESSFUL"), ("integration", "Pipeline #1022 · integration tests", "SUCCESSFUL")],
       inline=[("jonas", "migrations/0042_refund_idempotency.sql", "Create the index `CONCURRENTLY`, the refunds table is big in prod.", 1, [("sam", "It's in its own migration, so it can. Changed.")])],
       said=[("priya", "The unique index needs a migration, otherwise prod keeps the duplicates."),
             ("sam", "Added the migration."),
             ("priya", "Approved, thanks! Let's get Jonas to look at the migration too.")],
       description="Stores the idempotency key per refund (unique index on payment_id + key) and returns the existing refund on a retry.\n\nFixes PAY-318.")
    pr("payments-api", 217, "PAY-311 Retry failed webhooks with exponential backoff", "sam", "OPEN", "feature/PAY-311-retry-webhooks", t(2, "18:35"), t(2, "18:40"),
       draft=True, reviewers=[("priya", None, None), ("jonas", None, None)], comments=1,
       statuses=[("unit", "Pipeline #1025 · unit tests", "SUCCESSFUL"), ("integration", "Pipeline #1025 · integration tests", "INPROGRESS")],
       description="Draft: persisted retry queue with exponential backoff. Jitter and the 24 h cap are still missing.\n\nPAY-311")

    # infra-ansible
    pr("infra-ansible", 55, "Pin community.general to 9.x", "jonas", "DECLINED", "pin-community-general", t(20, "10:00"), t(18, "14:00"),
       reviewers=[("sam", None, None)], comments=2, closed_by="jonas", reason="Superseded by the requirements.yml cleanup.",
       statuses=[("lint", "Pipeline #412 · ansible-lint", "SUCCESSFUL")])
    pr("infra-ansible", 57, "OPS-94 Rotate registry TLS certificates", "sam", "MERGED", "OPS-94-registry-tls", t(8, "15:00"), t(6, "10:40"),
       reviewers=[("jonas", "approved", t(6, "10:30"))], comments=1, closed_by="jonas",
       statuses=[("lint", "Pipeline #420 · ansible-lint", "SUCCESSFUL")])
    pr("infra-ansible", 59, "OPS-88 Postgres 16 for staging", "jonas", "OPEN", "OPS-88-postgres-16", t(3, "11:00"), t(2, "16:00"),
       reviewers=[("sam", None, None)], comments=1,
       statuses=[("lint", "Pipeline #431 · ansible-lint", "SUCCESSFUL"), ("molecule", "Pipeline #431 · molecule", "SUCCESSFUL")],
       description="Postgres 16 role defaults for staging, plus the logical replication setup for the cut-over.")
    # Sam's, like check24/thv-infrastructure #192: the build passed and Jonas approved, but the
    # branch asks for two approvals, so Bitbucket refuses the merge ("1 failed merge check").
    pr("infra-ansible", 60, "OPS-99 Alert on webhook retry queue depth", "sam", "OPEN", "OPS-99-retry-queue-alert", t(1, "11:20"), t(minutes=95),
       reviewers=[("jonas", "approved", t(minutes=95)), ("priya", None, None), ("alex", None, None), ("maria", None, None)], comments=2,
       statuses=[("molecule", "Pipeline #436 · molecule", "SUCCESSFUL")],
       said=[("jonas", "Threshold of 500 looks right for staging. Approved."),
             ("sam", "Thanks! Priya, can you check the runbook link?")],
       description="Prometheus alert when `webhook_retry_queue_depth` stays above 500 for 10 minutes, with the runbook link.\n\nOPS-99")

    # mobile-app
    pr("mobile-app", 126, "MOB-190 Dark mode for order history", "chen", "MERGED", "MOB-190-dark-order-history", t(38, "10:00"), t(33, "12:00"),
       reviewers=[("sam", "approved", t(34, "09:00")), ("maria", "approved", t(33, "11:00"))], comments=2, closed_by="chen",
       statuses=[("build", "Pipeline #640 · assembleDebug", "SUCCESSFUL")])
    pr("mobile-app", 129, "MOB-204 Guard cold start when offline", "chen", "OPEN", "MOB-204-offline-cold-start", t(1, "18:15"), t(1, "18:20"),
       draft=True, reviewers=[("sam", None, None)],
       statuses=[("build", "Pipeline #702 · assembleDebug", "SUCCESSFUL"), ("lint", "Pipeline #702 · lint", "SUCCESSFUL")],
       description="Load the offline cache after the Room migration finished, off the main thread.")
    pr("mobile-app", 131, "MOB-198 Kotlin 2.1 and AGP 8.7", "sam", "OPEN", "MOB-198-kotlin-2.1", t(5, "16:00"), t(3, "09:40"),
       reviewers=[("chen", None, None)], comments=2,
       statuses=[("build", "Pipeline #688 · assembleDebug", "SUCCESSFUL"), ("lint", "Pipeline #688 · lint", "SUCCESSFUL"), ("emulator", "Pipeline #688 · emulator tests", "FAILED")],
       description="Kotlin 2.1.0, AGP 8.7.2, Compose compiler plugin. Fixes the two deprecations in CheckoutBridge.")

    # design-system
    pr("design-system", 40, "Spacing scale tokens", "maria", "MERGED", "tokens-spacing", t(28, "14:00"), t(25, "10:00"),
       reviewers=[("alex", "approved", t(26, "09:00")), ("sam", "approved", t(25, "09:30"))], comments=3, closed_by="maria",
       statuses=[("storybook", "Pipeline #301 · storybook", "SUCCESSFUL")])
    # The ticket only in the title, behind a prefix like `Alignment/FFMTF-2065`.
    pr("design-system", 42, "Checkout/SHOP-144 Button: loading state", "alex", "OPEN", "button-loading-state", t(4, "13:00"), t(3, "11:30"),
       reviewers=[("sam", "approved", t(3, "11:30")), ("maria", None, None)], comments=2,
       statuses=[("storybook", "Pipeline #318 · storybook", "SUCCESSFUL"), ("visual", "Pipeline #318 · visual regression", "SUCCESSFUL")],
       description="`<Button loading>` shows a spinner, keeps the width and sets `aria-busy`.")

    # data-pipeline
    pr("data-pipeline", 15, "Fix dedupe for late-arriving events", "sam", "DECLINED", "fix/dedupe-late-events", t(44, "11:00"), t(40, "15:00"),
       reviewers=[("jonas", None, None)], comments=3, closed_by="jonas", reason="Superseded by the windowed dedupe in main.",
       statuses=[("tests", "Pipeline #150 · pytest", "SUCCESSFUL")])
    pr("data-pipeline", 18, "Nightly orders export: write Parquet instead of CSV", "jonas", "OPEN", "orders-export-parquet", t(3, "10:00"), t(3, "10:20"),
       reviewers=[("priya", None, None), ("sam", None, None)],
       statuses=[("tests", "Pipeline #171 · pytest", "SUCCESSFUL")],
       # A key of a real project that Jira doesn't know (an "unknown" chip), and one of no project.
       description="Parquet is 6× smaller and keeps the types. The DAG writes both formats for two weeks.\n\n"
                   "Replaces the CSV job from PAY-299; finance asked for it in DATA-7.")
    return P


def github_pull_requests(t):
    """GitHub PRs in sam-rivera/dotfiles (GitHub is not connected by default). said: like Bitbucket's;
    review_said: (who, file, text) of comments on the diff."""
    return [
        {"repo": "sam-rivera/dotfiles", "number": 2, "title": "Add tmux config", "author": "sam-rivera", "state": "closed", "merged": True,
         "head": "tmux-config", "base": "main", "created": t(32, "20:00"), "updated": t(30, "21:10"), "draft": False, "comments": 0,
         "requested_reviewers": [], "reviews": [], "checks": [("shellcheck", "completed", "success")], "body": "tmux with vi keys and a quieter status line."},
        {"repo": "sam-rivera/dotfiles", "number": 3, "title": "Switch prompt to starship", "author": "sam-rivera", "state": "open", "merged": False,
         "head": "starship-prompt", "base": "main", "created": t(6, "21:30"), "updated": t(6, "21:35"), "draft": True, "comments": 1,
         "said": [("sam-rivera", "Still missing: the git status segment and the kubectl context.")],
         "review_said": [("alexkim-acme", "starship.toml", "Is `command_timeout = 500` enough? The git module stalls on big monorepos for me.")],
         "requested_reviewers": [], "reviews": [], "checks": [("shellcheck", "completed", "success")], "body": "Replaces the hand-written zsh prompt with starship."},
        {"repo": "sam-rivera/dotfiles", "number": 4, "title": "Bump actions/checkout from 4 to 5", "author": "dependabot[bot]", "state": "open", "merged": False,
         "head": "dependabot/github_actions/actions/checkout-5", "base": "main", "created": t(3, "05:12"), "updated": t(3, "05:12"), "draft": False,
         "comments": 0, "requested_reviewers": ["sam-rivera"], "reviews": [], "checks": [("shellcheck", "completed", "success")],
         "body": "Bumps [actions/checkout](https://github.com/actions/checkout) from 4 to 5."},
    ]


def agents(projects):
    """Claude Code sessions. Times are seconds relative to `sbx start`; `projects` is SBX/home/Projects."""
    p = str(projects)
    return [
        {
            "id": "a-pay311", "cwd": f"{p}/payments-api/.claude/worktrees/pay-311-backoff-jitter", "branch": "claude/PAY-311-backoff-jitter",
            "name": "PAY-311 Add jitter to webhook retry backoff", "status": "busy", "entrypoint": "cli",
            "started": -35 * 60, "updated": -25, "transcript_age": 20, "heartbeat": True,
            "transcript": [
                ("user", "Add full jitter to the webhook retry backoff (PAY-311). Keep the 30 s base and the 6 h cap, and add a test that checks the delays stay within bounds."),
                ("assistant", "I'll start with the current backoff in internal/webhooks/retry.go."),
                ("tool", "Read", "internal/webhooks/retry.go"),
                ("assistant", "The delay is computed in `nextAttempt`. I'll add a `jitter` helper on top of `rand.Int63n` and inject the random source so the tests are deterministic."),
                ("tool", "Edit", "internal/webhooks/retry.go"),
                ("tool", "Write", "internal/webhooks/jitter_test.go"),
                ("assistant", "Running the webhook tests now."),
            ],
            # What it does with your next message (typed into its tab from Ultira).
            "on_reply": [
                (6, [("assistant", "Got it. Adding TestBackoffCapWithJitter next to the other backoff tests.")], None),
                (20, [("tool", "Edit", "internal/webhooks/jitter_test.go")], None),
                (40, [("assistant", "Added the test: 10 000 draws, every delay stays under the 6 h cap. Nothing else is open on my side.")], "idle"),
            ],
            "heartbeat_lines": [
                "Running go test ./internal/webhooks/... (attempt bounds, cap, zero base).",
                "TestBackoffCap failed: the cap was applied before the jitter. Fixing the order.",
                "Re-running the tests with -count=5 to make sure the jitter test isn't flaky.",
                "All webhook tests pass. Checking that the retry worker uses the new jitter.",
                "Updating the doc comment on nextAttempt with the new formula.",
            ],
        },
        {
            "id": "a-shop142", "cwd": f"{p}/web-shop", "branch": "SHOP-142-coupon-codes",
            "name": "SHOP-142 Address review feedback on coupon validation", "status": "waiting", "waiting_for": "permission prompt",
            "entrypoint": "claude-desktop",
            "started": -72 * 60, "updated": -4 * 60, "transcript_age": 4 * 60, "heartbeat": False,
            "transcript": [
                ("user", "Maria found an edge case in SHOP-142: removing the last item from the cart keeps the discount. Fix it and add a test."),
                ("assistant", "The discount lives in the coupon state and isn't recomputed when the cart becomes empty. I'll reset it in `useCoupon` when the cart has no lines."),
                ("tool", "Edit", "src/checkout/useCoupon.ts"),
                ("tool", "Write", "src/checkout/CouponField.test.tsx"),
                ("assistant", "I'd like to run the unit tests for the coupon field: `npm test -- CouponField`."),
                ("tool", "Bash", "npm test -- CouponField"),
            ],
        },
        {
            "id": "a-ops91", "cwd": f"{p}/infra-ansible", "branch": "OPS-91-backup-orders-schema",
            "name": "OPS-91 Why does the nightly backup skip orders?", "status": "busy", "entrypoint": "cli",
            "started": -65 * 60, "updated": -25 * 60, "transcript_age": 25 * 60, "heartbeat": False,
            "transcript": [
                ("user", "Find out why the nightly backup skips the orders schema (OPS-91). Don't run anything against production."),
                ("assistant", "Reading the backup role: roles/backup/templates/pg_backup.sh.j2 and the defaults."),
                ("tool", "Read", "roles/backup/templates/pg_backup.sh.j2"),
                ("assistant", "The schema list filters on `nspowner = 'app'::regrole`, and orders is owned by orders_app. I'll write a query that lists the schemas the job skips."),
                ("tool", "Write", "roles/backup/files/check_orders_schema.sql"),
                ("tool", "Bash", "ssh staging-db-1 'psql -d shop -f -' < roles/backup/files/check_orders_schema.sql"),
            ],
        },
        {
            "id": "a-shop149", "cwd": f"{p}/web-shop.worktrees/SHOP-149-delivery-estimate", "branch": "SHOP-149-delivery-estimate",
            "name": "SHOP-149 Delivery estimate polish", "status": "idle", "entrypoint": "claude-desktop",
            "started": -26 * 3600, "updated": -(2 * 3600 + 600), "transcript_age": 2 * 3600 + 600, "heartbeat": False,
            "transcript": [
                ("user", "Polish the delivery estimate: say 'tomorrow' instead of the date when delivery is the next day."),
                ("tool", "Read", "src/pdp/DeliveryEstimate.tsx"),
                ("tool", "Bash", "npm test -- DeliveryEstimate"),
                ("assistant", "`formatEstimate` already says \"tomorrow\" for next-day deliveries (it went in before #86 was merged) and the tests cover it. Nothing to change here."),
            ],
        },
    ]


def timeline():
    """World events, in seconds after the mock starts. Each event is a list of operations mock.py
    knows (see Mock.apply_op). `/__control/event?name=…` fires one right away."""
    pay330 = {
        "key": "PAY-330", "type": "Bug", "summary": "Refund API returns 500 for partially captured payments", "status": "Selected for Development",
        "priority": "Highest", "assignee": "sam", "reporter": "priya", "labels": ["refunds", "incident"], "parent": None, "watchers": ["priya"],
        "description": """
Refunds on payments that were only partially captured fail with a 500.

```
POST /v1/payments/pay_Q81x/refunds  ->  500 Internal Server Error
panic: runtime error: invalid memory address or nil pointer dereference
    payments-api/internal/refunds.(*Service).Create(refund.go:88)
```

:::error
4 merchants affected since this morning, support has 7 open tickets.
:::

Probably the captured amount is `nil` when the payment was captured in several parts. Related: PAY-318.
""",
        "comments": [],
    }
    return [
        {"name": "review-request", "at": 180, "summary": "Maria opens a web-shop PR for SHOP-160 and asks Sam and Alex to review it; SHOP-160 moves to In Code Review",
         "ops": [
             {"op": "pr_create", "pr": {
                 "repo": "web-shop", "id": 89, "title": "SHOP-160 Lazy-load product images below the fold", "author": "maria",
                 "source": "SHOP-160-lazy-images", "destination": "main", "draft": False,
                 "description": "Native lazy loading below the first two rows, `fetchpriority=high` for the LCP image, IntersectionObserver fallback for the carousel.\n\nLCP on /c/shoes: 3.9 s → 2.1 s.",
                 "reviewers": [{"user": "sam", "state": None, "at": None}, {"user": "alex", "state": None, "at": None}],
                 "comment_count": 0, "tasks": [],
                 "statuses": [{"key": "build", "name": "Pipeline #2291 · build", "state": "INPROGRESS", "resolve_after": 150, "final": "SUCCESSFUL"},
                              {"key": "e2e", "name": "Pipeline #2291 · e2e", "state": "INPROGRESS", "resolve_after": 240, "final": "SUCCESSFUL"}]}},
             {"op": "jira_transition", "key": "SHOP-160", "to": "In Code Review", "by": "maria"},
         ]},
        {"name": "agent-needs-input", "at": 300, "summary": "The busy CLI agent on PAY-311 asks for permission to run the race tests (its hook asks "
                                                           "Ultira too when answering from Ultira is on); answered, it ends its turn with a question",
         "ops": [{"op": "agent_permission", "agent": "a-pay311",
                  "say": "The jitter is in. I want to run the whole webhook package with the race detector.",
                  "tool": "Bash", "input": {"command": "go test -race -count=3 ./internal/webhooks/...", "description": "Run the webhook tests with the race detector"},
                  "output": "ok  \tacme.dev/payments-api/internal/webhooks\t4.812s",
                  "allowed": [(8, [("assistant", "All webhook tests pass with -race, three runs in a row.")], None),
                              (14, [("assistant", "The jitter is done and tested. Shall I also add a test that the 6 h cap still holds with jitter?")], "idle")],
                  "denied": [(5, [("assistant", "Understood, I won't run them. The jitter itself is done: shall I add a test for the 6 h cap instead?")], "idle")]}]},
        {"name": "reviews", "at": 360, "summary": "Maria requests changes on Sam's web-shop#87 (with a comment); Jonas approves Sam's payments-api#216",
         "ops": [
             {"op": "pr_review", "repo": "web-shop", "id": 87, "user": "maria", "state": "changes_requested"},
             {"op": "pr_comments", "repo": "web-shop", "id": 87, "said": [
                 ("maria", "Tested on staging: an expired code still gets the discount when the cart comes back from the session, "
                           "`useCouponCode` only checks `expiresAt` when the code is typed. Please add the expired-coupon test before this goes in.")]},
             {"op": "pr_review", "repo": "payments-api", "id": 216, "user": "jonas", "state": "approved"},
         ]},
        {"name": "ticket-comment", "at": 420, "summary": "Priya comments on PAY-311 and mentions Sam",
         "ops": [{"op": "jira_comment", "key": "PAY-311", "author": "priya",
                  "body": "@[Sam Rivera] the partner team asks whether retries respect the 24 h window from the merchant contract. Can you confirm before Thursday's call? :thinking:"}]},
        {"name": "pr-comments", "at": 480, "summary": "Priya leaves two comments on Sam's payments-api#216",
         "ops": [{"op": "pr_comments", "repo": "payments-api", "id": 216, "said": [
             ("priya", "The migration builds the unique index with a plain `CREATE INDEX`, which locks `refunds` for the whole build. "
                       "Can we use `CREATE UNIQUE INDEX CONCURRENTLY`?"),
             ("priya", "And a retry with the same key but another amount should get a 422, not the first refund back: otherwise a client bug looks like a success.")]}]},
        {"name": "assign", "at": 540, "summary": "New incident PAY-330 (Highest) is created and assigned to Sam",
         "ops": [{"op": "jira_create", "issue": pay330}]},
        {"name": "qa-passed", "at": 660, "summary": "Maria verifies SHOP-149 on staging and moves it to Done",
         "ops": [
             {"op": "jira_comment", "key": "SHOP-149", "author": "maria", "body": "Verified on staging in Chrome, Safari and Firefox :white_check_mark: Closing."},
             {"op": "jira_transition", "key": "SHOP-149", "to": "Done", "by": "maria"},
         ]},
        {"name": "ratelimit-on", "at": 720, "summary": "Bitbucket starts answering 429 (rate limited) to every API call",
         "ops": [{"op": "ratelimit", "on": True}]},
        {"name": "ratelimit-off", "at": 840, "summary": "Bitbucket recovers from the rate limit",
         "ops": [{"op": "ratelimit", "on": False}]},
        {"name": "build-failed", "at": 960, "summary": "The integration tests on Sam's draft payments-api#217 fail",
         "ops": [{"op": "pr_status", "repo": "payments-api", "id": 217, "key": "integration", "state": "FAILED",
                  "description": "3 of 214 tests failed: TestRetryWorker_GivesUpAfter24h, TestRetryWorker_Jitter, TestDispatcher_Timeout"}]},
        {"name": "agent-ended", "at": 1200, "summary": "The stalled CLI agent on OPS-91 exits, leaving uncommitted files in infra-ansible",
         "ops": [{"op": "agent_end", "agent": "a-ops91"}]},
        {"name": "pr-merged", "at": 1500, "summary": "Alex merges web-shop#84 (SHOP-137) on Maria's approval: it leaves Sam's review queue, SHOP-137 moves to QA",
         "ops": [{"op": "pr_merge", "repo": "web-shop", "id": 84, "by": "alex"},
                 {"op": "jira_transition", "key": "SHOP-137", "to": "QA", "by": "alex"}]},
        {"name": "build-fixed", "at": 1680, "summary": "A re-run of the integration tests on Sam's payments-api#217 passes",
         "ops": [{"op": "pr_status", "repo": "payments-api", "id": 217, "key": "integration", "state": "SUCCESSFUL", "description": "214 tests passed"}]},
        {"name": "review-removed", "at": 1800, "summary": "Jonas asks Priya instead of Sam to review infra-ansible#59: it leaves Sam's review queue",
         "ops": [{"op": "pr_reviewers", "repo": "infra-ansible", "id": 59, "remove": ["sam"], "add": ["priya"]}]},
        {"name": "pr-declined", "at": 1920, "summary": "Alex declines the bot's web-shop#88 before Sam reviewed it (superseded by the axios 1.8 bump)",
         "ops": [{"op": "pr_decline", "repo": "web-shop", "id": 88, "by": "alex", "reason": "Superseded by the axios 1.8 bump."}]},
    ]
