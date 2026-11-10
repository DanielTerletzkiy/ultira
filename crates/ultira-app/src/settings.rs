//! Settings, Discord style: sections listed in the sidebar, one form at a time in the content area.
//! Logins and URLs live in the config file, every token in the OS keychain.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{Config, JiraConfig, delete_secret, load_secret, secret, store_secret};
use ultira_forge::Provider;

use crate::hub::Hub;
use crate::pulls::status_line;
use crate::theme::{BORDER, GREEN, RED, TEXT, TEXT_FAINT, YELLOW, c};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Jira,
    BitbucketCloud,
    BitbucketServer,
    GitHub,
    Projects,
}

impl SettingsSection {
    const ALL: [SettingsSection; 5] = [
        SettingsSection::Jira,
        SettingsSection::BitbucketCloud,
        SettingsSection::BitbucketServer,
        SettingsSection::GitHub,
        SettingsSection::Projects,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsSection::Jira => "Jira Cloud",
            SettingsSection::BitbucketCloud => "Bitbucket Cloud",
            SettingsSection::BitbucketServer => "Bitbucket Server",
            SettingsSection::GitHub => "GitHub",
            SettingsSection::Projects => "Projects",
        }
    }

    fn icon(self) -> IconName {
        match self {
            SettingsSection::Jira => IconName::Ticket,
            SettingsSection::BitbucketCloud => IconName::Cloud,
            SettingsSection::BitbucketServer => IconName::Server,
            SettingsSection::GitHub => IconName::Github,
            SettingsSection::Projects => IconName::FolderGit2,
        }
    }
}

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


    /// Presence colour per section: green connected, red failing, grey not set up.
    fn section_hex(&self, section: SettingsSection) -> u32 {
        let forge = |p: Provider| match self.forge_status.iter().find(|s| s.provider == p) {
            Some(s) if s.ok => GREEN,
            Some(_) => RED,
            None => TEXT_FAINT,
        };
        match section {
            SettingsSection::Jira => match (&self.jira, &self.me, &self.jira_error) {
                (Some(_), Some(_), _) => GREEN,
                (Some(_), None, Some(_)) => RED,
                (Some(_), None, None) => YELLOW,
                (None, ..) => TEXT_FAINT,
            },
            SettingsSection::BitbucketCloud => forge(Provider::BitbucketCloud),
            SettingsSection::BitbucketServer => forge(Provider::BitbucketServer),
            SettingsSection::GitHub => forge(Provider::GitHub),
            SettingsSection::Projects => GREEN,
        }
    }

    pub(crate) fn render_settings_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .child(ui::header().child(div().font_semibold().child("Settings")))
            .child(
                v_flex().px_2().child(ui::category("Connections")).children(SettingsSection::ALL.map(|section| {
                    ui::channel(SharedString::from(section.label()), self.settings_section == section)
                        .child(Icon::new(section.icon()).small())
                        .child(div().flex_1().child(section.label()))
                        .child(ui::dot(self.section_hex(section), 8.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings_section = section;
                            cx.notify();
                        }))
                })),
            )
            .into_any_element()
    }

    pub(crate) fn render_settings_main(&self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let section = self.settings_section;
        let field = |label: &'static str, input: &Entity<InputState>| v_flex().gap_2().child(ui::label(label)).child(Input::new(input));
        let save_row = |provider: Option<Provider>, connected: bool, status: AnyElement| {
            h_flex()
                .gap_3()
                .pt_2()
                .child(
                    Button::new("save-section")
                        .primary()
                        .label("Save & connect")
                        .on_click(cx.listener(move |this, _, window, cx| match provider {
                            Some(p) => this.save_forge(p, window, cx),
                            None => this.save_jira(window, cx),
                        })),
                )
                .when(connected, |el| {
                    el.child(Button::new("disconnect-section").ghost().label("Disconnect").on_click(cx.listener(move |this, _, _, cx| {
                        match provider {
                            Some(p) => this.disconnect_forge(p, cx),
                            None => this.disconnect_jira(cx),
                        }
                    })))
                })
                .child(div().flex_1())
                .child(status)
        };

        let form = match section {
            SettingsSection::Jira => {
                let (hex, text) = match (&self.jira, &self.me, &self.jira_error) {
                    (Some(_), Some(me), _) => (GREEN, format!("Connected as {}", me.name)),
                    (Some(_), None, Some(err)) => (RED, err.to_string()),
                    (Some(_), None, None) => (YELLOW, "Connecting…".to_string()),
                    (None, ..) => (TEXT_FAINT, "Not connected".to_string()),
                };
                v_flex()
                    .gap_5()
                    .child(ui::muted("Tickets, transitions, comments, and the branches, commits and pull requests Jira links to a ticket."))
                    .child(field("Site", &self.settings.site))
                    .child(field("Email", &self.settings.email))
                    .child(field("API token", &self.settings.token))
                    .child(
                        h_flex()
                            .gap_1()
                            .when(self.config.jira.is_some(), |el| el.child(ui::faint("Leave empty to keep the saved token ·")))
                            .child(ui::link("jira-token", "Create a token", ATLASSIAN_TOKENS.into())),
                    )
                    .child(save_row(
                        None,
                        self.config.jira.is_some(),
                        h_flex().gap_2().text_size(px(14.)).text_color(c(hex)).child(ui::dot(hex, 8.)).child(text).into_any_element(),
                    ))
            }
            SettingsSection::BitbucketCloud => v_flex()
                .gap_5()
                .child(ui::muted("Use an Atlassian API token with scopes: choose Bitbucket and grant read:pullrequest, write:pullrequest, read:repository and read:user. App passwords no longer work."))
                .child(field("Login", &self.settings.cloud_login))
                .child(field("API token", &self.settings.cloud_token))
                .child(ui::link("cloud-token", "Create a token with scopes", ATLASSIAN_TOKENS.into()))
                .child(save_row(
                    Some(Provider::BitbucketCloud),
                    self.config.bitbucket_cloud_login.is_some(),
                    status_line(self.forge_status.iter().find(|s| s.provider == Provider::BitbucketCloud)).into_any_element(),
                )),
            SettingsSection::BitbucketServer => {
                let detected = self.detected_server().filter(|d| Some(d) != self.config.bitbucket_server_url.as_ref());
                let token_page = self.config.bitbucket_server_url.clone().or_else(|| self.detected_server());
                v_flex()
                    .gap_5()
                    .child(ui::muted("Use an HTTP access token with project and repository write permission (write lets Ultira open pull requests)."))
                    .child(field("Server URL", &self.settings.server_url))
                    .when_some(detected, |el, host| {
                        let fill = host.clone();
                        el.child(
                            h_flex().gap_1().child(ui::faint("Found in your remotes:")).child(
                                div()
                                    .id("use-detected-server")
                                    .text_size(px(14.))
                                    .text_color(c(crate::theme::LINK))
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
                    .when_some(token_page, |el, url| el.child(ui::link("server-token", "Create a token", format!("{url}/plugins/servlet/access-tokens/manage"))))
                    .child(save_row(
                        Some(Provider::BitbucketServer),
                        self.config.bitbucket_server_url.is_some(),
                        status_line(self.forge_status.iter().find(|s| s.provider == Provider::BitbucketServer)).into_any_element(),
                    ))
            }
            SettingsSection::GitHub => v_flex()
                .gap_5()
                .child(
                    h_flex()
                        .id("toggle-gh")
                        .gap_3()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_gh(cx)))
                        .child(
                            div()
                                .w(px(40.))
                                .h(px(24.))
                                .rounded_full()
                                .p(px(3.))
                                .bg(if self.config.github_use_gh { c(GREEN) } else { c(0x4e5058) })
                                .flex()
                                .when(self.config.github_use_gh, |el| el.justify_end())
                                .child(div().size(px(18.)).rounded_full().bg(c(TEXT))),
                        )
                        .child(
                            v_flex()
                                .child(div().text_size(px(15.)).font_medium().child("Use the GitHub CLI login"))
                                .child(ui::faint("Reuses `gh auth token` when no token is saved below.")),
                        ),
                )
                .child(field("Personal access token", &self.settings.github_token))
                .child(ui::link("github-token", "Create a token", GITHUB_TOKENS.into()))
                .child(save_row(
                    Some(Provider::GitHub),
                    load_secret(secret::GITHUB).is_some() || self.config.github_use_gh,
                    status_line(self.forge_status.iter().find(|s| s.provider == Provider::GitHub)).into_any_element(),
                )),
            SettingsSection::Projects => v_flex()
                .gap_3()
                .child(ui::muted("Ultira scans these folders for git repositories (three levels deep)."))
                .child(ui::label("Scanned folders"))
                .children(self.roots.iter().map(|r| {
                    h_flex()
                        .h(px(36.))
                        .px_3()
                        .gap_2()
                        .rounded(px(6.))
                        .bg(c(crate::theme::SURFACE))
                        .child(Icon::new(IconName::Folder).small().text_color(c(TEXT_FAINT)))
                        .child(div().text_size(px(14.)).child(r.display().to_string()))
                }))
                .child(ui::faint(format!("{} projects · {} IDEs installed", self.projects.len(), self.catalog.installed.len()))),
        };

        v_flex()
            .size_full()
            .child(ui::header().child(Icon::new(section.icon()).small().text_color(c(TEXT_FAINT))).child(div().font_semibold().child(section.label())))
            .child(
                ui::main_column("settings-page").child(
                    v_flex()
                        .flex_shrink_0()
                        .max_w(px(660.))
                        .px_10()
                        .py_8()
                        .gap_6()
                        .child(div().text_size(px(22.)).font_bold().child(section.label()))
                        .child(div().h(px(1.)).bg(c(BORDER)))
                        .child(form),
                ),
            )
            .into_any_element()
    }
}
