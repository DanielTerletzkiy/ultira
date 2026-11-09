# Ultira 2 — UI framework evaluation

Date: 2026-11-09. Goal: rebuild [Ultira](https://github.com/DanielTerletzkiy/ultira) (Electron + Vue) as a lean desktop app
for macOS, Linux and Windows, written in Go or Rust. Claude is the implementer, so "easy for humans" carries no weight.

## What the app has to do

Carried over from Ultira v1:

- Dashboard of panels: current issue (description, status transitions, sidebar with assignee/dates/worklog),
  branches & commits (server + local tabs), issue list with sort (updated / priority / type / project),
  comments with composer, pull requests with state badges.
- Local project discovery (scan for `.git`), current branch / default branch / dirty state on an interval.
- "Switch project to issue": stash → checkout default → fetch → pull → create/checkout `ABC-123-…` branch → open in bound IDE.
- Per-project file change explorer, attachments dialog, history dialog, search dialog, multiple Jira configs.

New:

- **Toolbox-style project hub.** Knows every project, which IDE(s) opened it and when, suggests the best installed IDE
  when none has. Open a project directly onto a branch or worktree.
- **Atlassian context.** Jira + Bitbucket (Cloud *and* Data Center: both appear in `~/Projects` remotes, plus GitHub).
  A ticket can be pinned as the current context; every action (branch, worktree, PR lookup) is scoped to it.
  Without a context: generic views (PRs I authored, PRs where I'm reviewer, my open tickets).
- **Faithful ticket rendering.** Jira Cloud stores descriptions/comments as ADF (Atlassian Document Format):
  panels, tables, code blocks, mentions, status lozenges, emoji, media, expand blocks. Data Center uses wiki markup.

## The hard parts (they decide the framework)

1. **Rich ticket rendering.** Everything else is lists, cards, buttons and forms. ADF needs a real rich-text/layout
   engine: tables, nested lists, inline code, colored panels, images. Two routes:
   - Ask Jira for `expand=renderedFields` (server-rendered HTML) and show it in a web view → pixel-perfect, zero effort.
   - Walk the ADF JSON tree and emit native elements → full control and native feel, but a renderer to write and
     maintain (~1.5–3k LOC). The ADF spec is published and stable, so this is tractable.
2. **Big virtualized lists** (hundreds of tickets, PRs, projects) with smooth scrolling.
3. **Native platform glue**: global hotkey, tray/menu-bar item, notifications, keychain for tokens, launching IDEs,
   native window chrome / vibrancy on macOS.

Everything below the UI (git via `gix`/`git2` or the git CLI, IDE detection, Jira/Bitbucket REST clients, SQLite cache,
background refresh) is UI-independent and identical for every Rust option.

## IDE detection is feasible

Verified on this machine:

- JetBrains: `~/Library/Application Support/JetBrains/<Product><Version>/options/recentProjects.xml` lists every
  project with `productionCode` (GO, IU, RR, WS, …), open/activation timestamps and build. Toolbox's `state.json`
  lists installed IDEs and launcher paths. Same files exist under `%APPDATA%\JetBrains` and `~/.config/JetBrains`.
- VS Code / Cursor: `User/globalStorage/storage.json` + `state.vscdb` (SQLite) hold recent workspaces.
- Zed, Xcode, Fleet: own recent-project stores.
- "Best IDE" when unknown: detect languages by marker files (`Cargo.toml` → RustRover, `go.mod` → GoLand,
  `composer.json` → PhpStorm, `pyproject.toml` → PyCharm, `package.json` → WebStorm, …) intersected with installed IDEs,
  weighted by what you actually use for that language elsewhere.

## Options

Ratings: ★ = poor … ★★★★★ = excellent. "Native look" means "looks like it belongs on the OS", not literally OS widgets.

| Option | Lang | Rendering | Native look | Rich text / ADF | Maturity & API stability | Footprint | Fit |
|---|---|---|---|---|---|---|---|
| **GPUI + gpui-component** | Rust | Own GPU renderer (Metal / Vulkan / DX) | ★★★★ modern-macOS / Zed / Toolbox feel, native menus & chrome | ★★★ markdown + rich text views, ADF renderer needed | ★★ pre-1.0, mostly git deps, upstream churn | ★★★★★ | ★★★★ |
| **iced 0.14** | Rust | wgpu / tiny-skia | ★★★ clean but custom; COSMIC desktop is built on it | ★★★ `rich_text`, markdown widget; ADF renderer needed | ★★★ last pre-1.0, Elm architecture, headless testing | ★★★★★ | ★★★★ |
| **Slint 1.18** | Rust (+.slint DSL) | Own renderer | ★★ Fluent is the default on every OS since 1.16; Cupertino being deprecated | ★★ `StyledText` is basic; tables/panels by hand | ★★★★ stable 1.x | ★★★★★ | ★★★ |
| **Qt 6 via cxx-qt (Rust) / miqt (Go)** | Rust/Go + QML | Native-styled Qt widgets | ★★★★★ truest native on all 3 | ★★★ QTextDocument HTML subset; full HTML only via QtWebEngine (= Chromium) | ★★★★★ Qt, ★★★ bindings | ★★★ ~40–80 MB Qt runtime | ★★★ heavy build & deploy |
| **Per-OS native UI** (SwiftUI + GTK4/libadwaita + WinUI 3) over a Rust core via UniFFI | Rust + Swift/C#/Rust | Real OS toolkits | ★★★★★ | ★★★★ (each platform's text engine) | ★★★★ | ★★★★★ | ★★ 3× UI to build and test; Windows/Linux can't be verified from this Mac |
| **Tauri v2** | Rust + web | System webview | ★★★ whatever CSS says; WebKitGTK on Linux is the weak spot | ★★★★★ `renderedFields` HTML as-is | ★★★★★ | ★★★★ ~10 MB, no bundled Chromium | ★★★★ |
| **Wails v3** | Go + web | System webview | ★★★ same as Tauri | ★★★★★ | ★★★ still beta (beta.2, Aug 2026) | ★★★★ | ★★★ |
| **egui** | Rust | Immediate mode | ★★ looks like a dev tool | ★★ | ★★★★ | ★★★★★ | ★★ |
| **Dioxus Native (Blitz)** | Rust | HTML/CSS without webview | ★★★ | ★★★★ real CSS layout | ★ alpha | ★★★★ | ★★ too early |
| **Fyne / Gio / Cogent Core** | Go | Own renderer | ★★ Material-ish (Fyne), low-level (Gio) | ★★ | ★★★ | ★★★★ | ★★ Go's GUI ecosystem is the weakest here |

Notes:

- **Go vs Rust.** Go would be lovely for the backend (git, HTTP, concurrency), but its only strong GUI paths are a
  webview (Wails) or Qt bindings. Every renderer-native option worth having is Rust.
- **Tauri is not Electron bloat.** It uses the OS webview, ships ~10 MB and idles at a fraction of Electron's RAM.
  It is still a web UI, which you explicitly don't want as the default, so it is kept as a fallback, not the pick.
- **Hybrid** (native UI + small embedded webview only for ticket bodies via `wry`) is possible with GPUI/iced but
  fights both frameworks (z-order, focus, theming, scroll sync). Not worth it if the ADF renderer is written.

## Recommendation

**Rust, GPUI + gpui-component for the shell, all logic in a UI-agnostic `ultira-core` crate, and a native ADF renderer.**

Why:

- It gives exactly the JetBrains Toolbox / Zed look: dense, fast, keyboard-first, themeable, native macOS chrome.
  gpui-component already has virtual lists/tables, dock panels, tabs, command palette patterns, inputs, markdown.
- 120 fps GPU rendering with tiny RAM is the opposite of the Electron v1.
- The Jira rendering problem becomes a well-scoped module: ADF JSON → GPUI elements (and wiki markup → ADF for
  Data Center). That is mechanical, spec-driven work, which suits me as the implementer.
- The risk (pre-1.0, git dependencies, upstream churn) is contained by pinning exact revisions and keeping the UI a
  thin layer over `ultira-core`. If GPUI ever becomes untenable, **iced** is the swap-in: the core, API clients,
  ADF tree and state model carry over, only views are rewritten.

Runner-up: **iced**, if API stability and a calmer upstream matter more than the Toolbox polish.
Pick **Qt (cxx-qt)** only if "looks like Finder / Explorer / GNOME" is non-negotiable.

## Proposed layout

```
ultira/
  crates/
    ultira-core/        # domain model, settings, SQLite cache, background sync
    ultira-git/         # repo discovery, status, branches, worktrees, stash/switch flow
    ultira-ide/         # installed-IDE + recent-project detection, IDE suggestion, launching
    ultira-atlassian/   # Jira Cloud/DC + Bitbucket Cloud/DC clients, auth via OS keychain
    ultira-adf/         # ADF + wiki-markup parsing into a renderer-neutral document tree
    ultira-app/         # GPUI shell: panels, ticket view, project hub, command palette
```

## Milestones

1. Core + project hub: scan projects, IDE detection & suggestion, open in IDE on branch/worktree.
2. Jira: auth, issue list, issue view with ADF renderer, transitions, comments.
3. Bitbucket/GitHub: PRs (mine / reviewing / for ticket), commits, branches.
4. Ticket context: pin a ticket, scoped actions (create branch/worktree, switch with stash, open PR).
5. Platform polish: tray/menu-bar, global hotkey, notifications, auto-update, signed builds for 3 OSes in CI.
