//! Settings view: Jira Cloud, Bitbucket Cloud, Bitbucket Data Center and GitHub connections.
//! Logins and URLs live in the config file, every token in the OS keychain.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{Config, JiraConfig, delete_secret, load_secret, secret, store_secret};
use ultira_forge::Provider;

use crate::hub::{Hub, section};
use crate::pulls::status_line;
use crate::theme::{self, PRIMARY, TEXT_MUTED, c};
use crate::ui;

const ATLASSIAN_TOKENS: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
const GITHUB_TOKENS: &str = "https://github.com/settings/tokens";

pub struct SettingsForm {
    site: Entity<InputState>,
    email: Entity<InputState>,
    token: Entity<InputState>,
    cloud_login: Entity<InputState>,
    cloud_token: Entity<InputState>,
    server_url: Entity<InputState>,
    server_token: Entity<InputState>,
    github_token: Entity<InputState>,
}

fn input(window: &mut Window, cx: &mut App, placeholder: &str, value: Option<String>, masked: bool) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| {
        let state = InputState::new(window, cx).placeholder(placeholder).masked(masked);
        match value {
            Some(v) => state.default_value(v),
            None => state,
        }
    })
}

impl SettingsForm {
    pub fn new(config: &Config, window: &mut Window, cx: &mut App) -> Self {
        let jira = config.jira.clone();
        let site = jira.as_ref().map(|j| j.site.trim_start_matches("https://").to_string());
        let email = jira.as_ref().map(|j| j.email.clone());
        SettingsForm {
            site: input(window, cx, "your-site.atlassian.net", site, false),
            token: input(window, cx, "API token", None, true),
            cloud_login: input(window, cx, "Atlassian account email", config.bitbucket_cloud_login.clone().or(email.clone()), false),
            email: input(window, cx, "you@company.com", email, false),
            cloud_token: input(window, cx, "API token with Bitbucket scopes", None, true),
            server_url: input(window, cx, "https://bitbucket.company.com", config.bitbucket_server_url.clone(), false),
            server_token: input(window, cx, "HTTP access token", None, true),
            github_token: input(window, cx, "Personal access token (optional with gh CLI)", None, true),
        }
    }
}

fn value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_string()
}

impl Hub {
    fn save_jira(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let site = value(&self.settings.site, cx);
        let email = value(&self.settings.email, cx);
        let typed = value(&self.settings.token, cx);
        if site.is_empty() || email.is_empty() {
            self.set_message("Enter your Jira site and email");
            cx.notify();
            return;
        }
        let config = JiraConfig::new(&site, &email);
        // An empty token field keeps the token already in the keychain.
        let token = if typed.is_empty() { ultira_atlassian::load_token(&config) } else { Some(typed) };
        let Some(token) = token else {
            self.set_message("Paste an API token");
            cx.notify();
            return;
        };
        if let Err(err) = ultira_atlassian::store_token(&config, &token) {
            self.set_message(format!("{err:#}"));
            cx.notify();
            return;
        }
        self.settings.token.update(cx, |input, cx| input.set_value("", window, cx));
        self.config.jira = Some(config.clone());
        self.save_config();
        self.issues.clear();
        self.connect(&config, &token, cx);
    }

    fn disconnect_jira(&mut self, cx: &mut Context<Self>) {
        if let Some(config) = self.config.jira.take() {
            ultira_atlassian::delete_token(&config).ok();
        }
        self.config.context_issue = None;
        self.save_config();
        self.jira = None;
        self.me = None;
        self.issues.clear();
        self.issue = None;
        self.context = None;
        self.set_message("Jira disconnected, token removed from the keychain");
        self.apply_filter(cx);
    }

    fn save_config(&mut self) {
        if let Err(err) = self.config.save() {
            self.set_message(format!("Could not save config: {err:#}"));
        }
    }

    /// Stores `typed` under `account` unless it's empty (which keeps the saved token).
    fn store_typed(&mut self, account: &str, typed: &str) -> bool {
        if typed.is_empty() {
            return load_secret(account).is_some();
        }
        match store_secret(account, typed) {
            Ok(()) => true,
            Err(err) => {
                self.set_message(format!("{err:#}"));
                false
            }
        }
    }

    fn save_forge(&mut self, provider: Provider, window: &mut Window, cx: &mut Context<Self>) {
        let ok = match provider {
            Provider::BitbucketCloud => {
                let login = value(&self.settings.cloud_login, cx);
                let typed = value(&self.settings.cloud_token, cx);
                if login.is_empty() {
                    self.set_message("Enter the Atlassian account email for Bitbucket");
                    false
                } else if self.store_typed(&secret::bitbucket_cloud(&login), &typed) {
                    self.config.bitbucket_cloud_login = Some(login);
                    self.settings.cloud_token.update(cx, |i, cx| i.set_value("", window, cx));
                    true
                } else {
                    self.set_message("Paste a Bitbucket API token");
                    false
                }
            }
            Provider::BitbucketServer => {
                let url = value(&self.settings.server_url, cx).trim_end_matches('/').to_string();
                let typed = value(&self.settings.server_token, cx);
                if url.is_empty() {
                    self.set_message("Enter the Bitbucket server URL");
                    false
                } else if self.store_typed(&secret::bitbucket_server(&url), &typed) {
                    self.config.bitbucket_server_url = Some(url);
                    self.settings.server_token.update(cx, |i, cx| i.set_value("", window, cx));
                    true
                } else {
                    self.set_message("Paste an HTTP access token");
                    false
                }
            }
            Provider::GitHub => {
                let typed = value(&self.settings.github_token, cx);
                if !typed.is_empty() {
                    self.store_typed(secret::GITHUB, &typed);
                    self.settings.github_token.update(cx, |i, cx| i.set_value("", window, cx));
                }
                true
            }
        };
        if ok {
            self.save_config();
            self.set_message(format!("Connecting {}…", provider.label()));
            self.connect_forges(cx);
        }
        cx.notify();
    }

    fn disconnect_forge(&mut self, provider: Provider, cx: &mut Context<Self>) {
        match provider {
            Provider::BitbucketCloud => {
                if let Some(login) = self.config.bitbucket_cloud_login.take() {
                    delete_secret(&secret::bitbucket_cloud(&login)).ok();
                }
            }
            Provider::BitbucketServer => {
                if let Some(url) = self.config.bitbucket_server_url.take() {
                    delete_secret(&secret::bitbucket_server(&url)).ok();
                }
            }
            Provider::GitHub => {
                delete_secret(secret::GITHUB).ok();
                self.config.github_use_gh = false;
            }
        }
        self.save_config();
        self.set_message(format!("{} disconnected", provider.label()));
        self.connect_forges(cx);
    }

    fn toggle_gh(&mut self, cx: &mut Context<Self>) {
        self.config.github_use_gh = !self.config.github_use_gh;
        self.save_config();
        self.connect_forges(cx);
    }

    /// A Bitbucket Data Center host found in the local remotes, offered as a one-click fill.
    fn detected_server(&self) -> Option<String> {
        self.projects
            .iter()
            .filter_map(|p| p.status.as_ref()?.remote_url.as_deref())
            .filter_map(|url| ultira_forge::RepoRef::parse(url, None))
            .find(|r| r.provider == Provider::BitbucketServer)
            .map(|r| format!("https://{}", r.host))
    }

    pub(crate) fn render_settings(&self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex().gap_1().child(div().text_size(px(13.)).font_semibold().child(label)).child(Input::new(input))
        };
        let link = |id: &'static str, label: &'static str, url: String| {
            div()
                .id(id)
                .text_size(px(13.))
                .text_color(c(PRIMARY))
                .cursor_pointer()
                .hover(|d| d.underline())
                .on_click(move |_, _, cx| cx.open_url(&url))
                .child(label)
        };
        let note = |text: &'static str| div().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(text);
        let status_of = |p: Provider| self.forge_status.iter().find(|s| s.provider == p);
        let actions = |provider: Provider, connected: bool| {
            h_flex()
                .gap_2()
                .child(
                    Button::new(SharedString::from(format!("save-{provider:?}")))
                        .primary()
                        .label("Save & connect")
                        .on_click(cx.listener(move |this, _, window, cx| this.save_forge(provider, window, cx))),
                )
                .when(connected, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("disconnect-{provider:?}")))
                            .ghost()
                            .label("Disconnect")
                            .on_click(cx.listener(move |this, _, _, cx| this.disconnect_forge(provider, cx))),
                    )
                })
                .child(div().flex_1())
                .child(status_line(status_of(provider)))
        };

        let jira_status = match (&self.jira, &self.me, &self.jira_error) {
            (Some(_), Some(me), _) => (theme::SUCCESS, format!("Connected as {}", me.name)),
            (Some(_), None, Some(err)) => (theme::ERROR, err.to_string()),
            (Some(_), None, None) => (TEXT_MUTED, "Connecting…".to_string()),
            (None, ..) => (TEXT_MUTED, "Not connected".to_string()),
        };

        let jira = v_flex()
            .gap_3()
            .child(section("Jira Cloud", IconName::Ticket, cx))
            .child(note("Tickets, transitions, comments and the PRs Jira links to a ticket. Tokens are stored in the system keychain, never in a file."))
            .child(field("Site", &self.settings.site))
            .child(field("Email", &self.settings.email))
            .child(field("API token", &self.settings.token))
            .child(
                h_flex()
                    .gap_1()
                    .text_size(px(13.))
                    .text_color(c(TEXT_MUTED))
                    .when(self.config.jira.is_some(), |el| el.child("Leave empty to keep the saved token ·"))
                    .child(link("jira-token", "Create a token", ATLASSIAN_TOKENS.into())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-jira")
                            .primary()
                            .label("Save & connect")
                            .on_click(cx.listener(|this, _, window, cx| this.save_jira(window, cx))),
                    )
                    .when(self.config.jira.is_some(), |el| {
                        el.child(
                            Button::new("disconnect-jira")
                                .ghost()
                                .label("Disconnect")
                                .on_click(cx.listener(|this, _, _, cx| this.disconnect_jira(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .gap_2()
                            .text_size(px(14.))
                            .text_color(c(jira_status.0))
                            .child(div().size(px(8.)).rounded_full().bg(c(jira_status.0)))
                            .child(jira_status.1),
                    ),
            );

        let cloud = v_flex()
            .gap_3()
            .child(section("Bitbucket Cloud", IconName::GitPullRequest, cx))
            .child(note("Use an Atlassian API token with scopes: choose Bitbucket and grant read:pullrequest, read:repository and read:user. App passwords no longer work."))
            .child(field("Login", &self.settings.cloud_login))
            .child(field("API token", &self.settings.cloud_token))
            .child(link("cloud-token", "Create a token with scopes", ATLASSIAN_TOKENS.into()))
            .child(actions(Provider::BitbucketCloud, self.config.bitbucket_cloud_login.is_some()));

        let detected = self.detected_server().filter(|d| Some(d) != self.config.bitbucket_server_url.as_ref());
        let server_url = self.config.bitbucket_server_url.clone().or_else(|| self.detected_server());
        let server = v_flex()
            .gap_3()
            .child(section("Bitbucket Server / Data Center", IconName::Server, cx))
            .child(note("Use an HTTP access token with project and repository read permission."))
            .child(field("Server URL", &self.settings.server_url))
            .when_some(detected, |el, host| {
                let fill = host.clone();
                el.child(
                    h_flex().gap_1().text_size(px(13.)).text_color(c(TEXT_MUTED)).child("Found in your remotes:").child(
                        div()
                            .id("use-detected-server")
                            .text_color(c(PRIMARY))
                            .cursor_pointer()
                            .hover(|d| d.underline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let fill = fill.clone();
                                this.settings.server_url.update(cx, |i, cx| i.set_value(fill, window, cx));
                            }))
                            .child(host),
                    ),
                )
            })
            .child(field("HTTP access token", &self.settings.server_token))
            .when_some(server_url, |el, url| {
                el.child(link("server-token", "Create a token", format!("{url}/plugins/servlet/access-tokens/manage")))
            })
            .child(actions(Provider::BitbucketServer, self.config.bitbucket_server_url.is_some()));

        let github = v_flex()
            .gap_3()
            .child(section("GitHub", IconName::Github, cx))
            .child(
                h_flex()
                    .id("toggle-gh")
                    .gap_2()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_gh(cx)))
                    .child(
                        div()
                            .size(px(16.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c(PRIMARY))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(self.config.github_use_gh, |el| {
                                el.bg(c(PRIMARY)).child(Icon::new(IconName::Check).xsmall().text_color(c(theme::CARD)))
                            }),
                    )
                    .child("Use the GitHub CLI login (gh auth token) when no token is saved"),
            )
            .child(field("Personal access token", &self.settings.github_token))
            .child(link("github-token", "Create a token", GITHUB_TOKENS.into()))
            .child(actions(Provider::GitHub, load_secret(secret::GITHUB).is_some() || self.config.github_use_gh));

        let projects = v_flex()
            .gap_2()
            .child(section("Projects", IconName::FolderGit2, cx))
            .child(note("Scanned folders"))
            .children(self.roots.iter().map(|r| ui::faint(r.display().to_string())));

        ui::card().size_full().child(ui::card_header(IconName::Settings, "Settings", div())).child(
            v_flex().id("settings").flex_1().min_h_0().overflow_y_scroll().items_center().p_6().child(
                v_flex()
                    .w(px(600.))
                    .gap_8()
                    .child(jira.flex_shrink_0())
                    .child(cloud.flex_shrink_0())
                    .child(server.flex_shrink_0())
                    .child(github.flex_shrink_0())
                    .child(projects.flex_shrink_0()),
            ),
        )
    }
}
