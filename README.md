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

Next: Jira + Bitbucket, ticket context, ADF rendering (see the milestones in the evaluation doc).

## Run

```bash
cargo run -p ultira-app --release
```

Rust 1.99 is pinned in `rust-toolchain.toml`.

Render the window to a PNG without a display permission (dev aid):

```bash
ULTIRA_SCREENSHOT=/tmp/ultira.png ULTIRA_SELECT=<project-name> cargo run -p ultira-app --features screenshot
```

## Layout

| Crate | Purpose |
|---|---|
| `ultira-git` | repo discovery, status, branches, worktrees, safe branch checkout (git CLI) |
| `ultira-ide` | installed IDEs, recent-project history, IDE suggestion, launching |
| `ultira-app` | GPUI desktop app |
