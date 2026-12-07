// No console window behind the app in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod absence;
mod adf_view;
mod agent_dialog;
mod agents;
mod answer;
mod avatars;
mod branches;
mod branch_dialog;
mod brief;
mod bulk;
mod cleanup;
mod commands;
mod closed;
mod confirm;
mod details;
mod dialog;
mod doc_links;
mod gitwatch;
mod hook_setup;
mod mcp;
mod modal;
mod home;
mod hub;
mod insight;
mod jira_status;
mod matcher;
mod nav;
mod notify;
mod palette;
mod people_picker;
mod progress;
mod projects;
mod pr_page;
mod pr_tickets;
mod pulls;
mod review;
mod sandbox;
mod scan;
mod settings;
mod shell;
mod shortcuts;
mod start_work;
mod status_select;
mod theme;
mod ticket_search;
mod tickets;
mod toast;
mod tooltip;
mod ui;
mod update;
mod watch;
mod worktrees;
mod worktime;
mod work_page;
mod wrap_up;
#[cfg(feature = "screenshot")]
mod drive;
#[cfg(feature = "screenshot")]
mod screenshot;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

/// Screenshot runs can pick the window size with `ULTIRA_SIZE=WxH`.
fn window_size() -> Size<Pixels> {
    let (w, h) = std::env::var("ULTIRA_SIZE")
        .ok()
        .filter(|_| cfg!(feature = "screenshot"))
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1280., 820.));
    size(px(w), px(h))
}

fn main() {
    // `ultira mcp`: the MCP server agents start (stdio), bridging to the running app.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        let backend = ultira_mcp::SocketBackend { path: ultira_mcp::socket_path() };
        if let Err(err) = ultira_mcp::serve_stdio(&backend) {
            eprintln!("ultira mcp: {err}");
            std::process::exit(1);
        }
        return;
    }
    // `ultira hook`: Claude Code's PermissionRequest hook, asking the running app.
    if std::env::args().nth(1).as_deref() == Some("hook") {
        ultira_mcp::hook::run(ultira_mcp::socket_path());
        return;
    }
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        let config = ultira_atlassian::Config::load();
        let accent = config.accent.as_deref().and_then(theme::parse_hex).unwrap_or(theme::DEFAULT_ACCENT);
        theme::init(cx, accent, config.zoom);
        shortcuts::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        // Sandboxed test runs (several at once, unattended) don't grab focus.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(window_size(), cx)),
            window_min_size: Some(size(px(760.), px(480.))),
            focus: !sandbox::active(),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            window.set_window_title("Ultira");
            cx.new(|cx| hub::Hub::new(window, cx))
        })
        .expect("failed to open window");
        if !sandbox::active() {
            cx.activate(true);
        }
    });
}
