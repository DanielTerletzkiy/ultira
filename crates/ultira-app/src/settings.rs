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
use crate::shell::{page_body, page_header};
use crate::pulls::status_line;
use crate::theme::{AMBER, BORDER, GREEN, RED, TEXT, TEXT_FAINT, c};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Jira,
    BitbucketCloud,
    BitbucketServer,
    GitHub,
    Projects,
    Updates,
    Agents,
    Appearance,
}

impl SettingsSection {
    pub(crate) const ALL: [SettingsSection; 8] = [
        SettingsSection::Jira,
        SettingsSection::BitbucketCloud,
        SettingsSection::BitbucketServer,
        SettingsSection::GitHub,
        SettingsSection::Projects,
        SettingsSection::Updates,
        SettingsSection::Agents,
        SettingsSection::Appearance,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            SettingsSection::Jira => "Jira Cloud",
            SettingsSection::BitbucketCloud => "Bitbucket Cloud",
            SettingsSection::BitbucketServer => "Bitbucket Server",
            SettingsSection::GitHub => "GitHub",
            SettingsSection::Projects => "Projects",
            SettingsSection::Updates => "Refresh & notifications",
            SettingsSection::Agents => "AI agents",
            SettingsSection::Appearance => "Appearance",
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            SettingsSection::Jira => IconName::Ticket,
            SettingsSection::BitbucketCloud => IconName::Cloud,
            SettingsSection::BitbucketServer => IconName::Server,
            SettingsSection::GitHub => IconName::Github,
            SettingsSection::Projects => IconName::FolderGit2,
            SettingsSection::Updates => IconName::Bell,
            SettingsSection::Agents => IconName::Bot,
            SettingsSection::Appearance => IconName::Palette,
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
    accent: Entity<InputState>,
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
            accent: input(window, cx, "#dcfa00", config.accent.clone(), false),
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
        self.assigned.clear();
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
        self.assigned.clear();
        self.issue = None;
        self.context = None;
        self.set_message("Jira disconnected, token removed from the keychain");
        self.apply_filter(cx);
    }

    pub(crate) fn save_config(&mut self) {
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
    pub(crate) fn section_hex(&self, section: SettingsSection) -> u32 {
        let forge = |p: Provider| match self.forge_status.iter().find(|s| s.provider == p) {
            Some(s) if s.ok => GREEN,
            Some(_) => RED,
            None => TEXT_FAINT,
        };
        match section {
            SettingsSection::Jira => match (&self.jira, &self.me, &self.jira_error) {
                (Some(_), Some(_), _) => GREEN,
                (Some(_), None, Some(_)) => RED,
                (Some(_), None, None) => AMBER,
                (None, ..) => TEXT_FAINT,
            },
            SettingsSection::BitbucketCloud => forge(Provider::BitbucketCloud),
            SettingsSection::BitbucketServer => forge(Provider::BitbucketServer),
            SettingsSection::GitHub => forge(Provider::GitHub),
            SettingsSection::Projects | SettingsSection::Appearance => GREEN,
            SettingsSection::Updates if self.config.notifications => GREEN,
            SettingsSection::Updates => TEXT_FAINT,
            SettingsSection::Agents if !self.agent_sources.is_empty() => GREEN,
            SettingsSection::Agents => TEXT_FAINT,
        }
    }

    /// Applies and saves an accent colour.
    fn apply_accent(&mut self, hex: u32, window: &mut Window, cx: &mut Context<Self>) {
        crate::theme::set_accent(cx, hex);
        self.config.accent = Some(crate::theme::hex_string(hex));
        self.save_config();
        let text = crate::theme::hex_string(hex);
        self.settings.accent.update(cx, |i, cx| i.set_value(text, window, cx));
        cx.notify();
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> Div {
        let current = self.config.refresh_secs;
        v_flex()
            .gap_5()
            .child(ui::muted("How often Ultira checks Jira and your pull requests in the background. Project folders are watched live, so git changes appear within seconds regardless."))
            .child(ui::label("Check every"))
            .child(h_flex().child(ui::segmented().children(crate::notify::INTERVALS.iter().map(|(secs, label)| {
                let secs = *secs;
                ui::segment(SharedString::from(format!("interval-{secs}")), *label, current == secs).on_click(cx.listener(move |this, _, _, cx| {
                    this.config.refresh_secs = secs;
                    this.save_config();
                    this.set_message(format!("Checking every {}", crate::notify::INTERVALS.iter().find(|(s, _)| *s == secs).map(|(_, l)| *l).unwrap_or("")));
                    cx.notify();
                }))
            }))))
            .child(ui::faint(
                "Each check reads your tickets, your open pull requests, reviews waiting for you and the ticket you have open. PR details are only re-fetched when a PR changed. Bitbucket Cloud's \"waiting for my review\" has to be searched repo by repo, so that scan runs at most every 5 minutes — Bitbucket allows about 1,000 API calls per hour.",
            ))
            .child(ui::label("Notifications"))
            .child(
                h_flex()
                    .id("toggle-notifications")
                    .gap_3()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.notifications = !this.config.notifications;
                        this.save_config();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(40.))
                            .h(px(24.))
                            .flex_shrink_0()
                            .rounded_full()
                            .p(px(3.))
                            .bg(if self.config.notifications { c(GREEN) } else { c(0x4e5058) })
                            .flex()
                            .when(self.config.notifications, |el| el.justify_end())
                            .child(div().size(px(18.)).rounded_full().bg(c(TEXT))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(15.)).font_medium().child("System notifications"))
                            .child(ui::faint("New tickets assigned to you, review requests, approvals, requested changes, builds, merges and comments. Clicking one opens it. Needs Ultira.app (scripts/bundle-macos.sh).")),
                    ),
            )
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Div {
        let current = crate::theme::accent();
        v_flex()
            .gap_5()
            .child(ui::muted("The accent colours the logo, the active navigation item, the working-on progress and the main call to action."))
            .child(ui::label("Accent"))
            .child(h_flex().flex_wrap().gap_3().children(crate::theme::ACCENTS.iter().map(|(name, hex)| {
                let hex = *hex;
                let active = hex == current;
                v_flex()
                    .id(SharedString::from(format!("accent-{name}")))
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| this.apply_accent(hex, window, cx)))
                    .child(
                        div()
                            .size(px(44.))
                            .rounded(px(12.))
                            .bg(c(hex))
                            .border_2()
                            .border_color(if active { c(TEXT) } else { c(BORDER) })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(active, |el| el.child(Icon::new(IconName::Check).small().text_color(c(crate::theme::on(hex))))),
                    )
                    .child(div().text_size(px(13.)).text_color(if active { c(TEXT) } else { c(TEXT_FAINT) }).child(name.to_string()))
            })))
            .child(ui::label("Custom colour"))
            .child(
                h_flex()
                    .gap_3()
                    .child(div().size(px(36.)).rounded(px(8.)).bg(c(current)).border_1().border_color(c(BORDER)))
                    .child(div().w(px(160.)).child(Input::new(&self.settings.accent)))
                    .child(ui::outline_button("apply-accent", None, "Apply").on_click(cx.listener(|this, _, window, cx| {
                        let text = value(&this.settings.accent, cx);
                        match crate::theme::parse_hex(&text) {
                            Some(hex) => this.apply_accent(hex, window, cx),
                            None => {
                                this.set_message("Use a colour like #dcfa00");
                                cx.notify();
                            }
                        }
                    })))
                    .child(ui::outline_button("reset-accent", None, "Reset").on_click(cx.listener(|this, _, window, cx| {
                        this.apply_accent(crate::theme::DEFAULT_ACCENT, window, cx)
                    }))),
            )
            .child(ui::label("Preview"))
            .child(
                h_flex()
                    .gap_3()
                    .child(ui::accent_button("preview-accent", Some(IconName::Crosshair), "Work on this"))
                    .child(ui::pill("FFMTF-1523", current))
                    .child(div().w(px(160.)).child(ui::progress(2, 4, current))),
            )
    }

    pub(crate) fn render_settings_page(&self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
                    (Some(_), None, None) => (AMBER, "Connecting…".to_string()),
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
                    .child(ui::label("Hide spaces without activity for"))
                    .child(h_flex().child(ui::segmented().children(DORMANT_CHOICES.iter().map(|&(days, label)| {
                        ui::segment(SharedString::from(format!("dormant-{days}")), label, self.config.dormant_days == days)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_dormant_days(days, cx)))
                    }))))
                    .child(ui::faint(hidden_spaces_note(&self.hidden_spaces)))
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
                                    .text_color(c(crate::theme::accent()))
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
                .child(ui::faint(format!("{} · {} installed", ui::count(self.projects.len(), "project"), ui::count(self.catalog.installed.len(), "IDE")))),
            SettingsSection::Updates => self.render_updates(cx),
            SettingsSection::Agents => self.render_agent_settings(cx),
            SettingsSection::Appearance => self.render_appearance(cx),
        };

        v_flex()
            .size_full()
            .child(page_header("Settings", "Connections are stored in your config file, tokens in the system keychain"))
            .child(
                page_body("settings-page").child(
                    h_flex()
                        .items_start()
                        .gap_5()
                        .child(
                            ui::card()
                                .flex_1()
                                .max_w(px(720.))
                                .child(ui::card_header(section.label(), ""))
                                .child(div().px_5().pb_6().child(form)),
                        ),
                ),
            )
            .into_any_element()
    }
}

/// Choices for hiding quiet Jira spaces, in days (0: only archived spaces).
const DORMANT_CHOICES: &[(u32, &str)] = &[(0, "Never"), (30, "1 month"), (90, "3 months"), (180, "6 months"), (365, "1 year")];

/// "Hidden: FFM Academy (quiet since 2026-06-11), FFM Office IT (archived)."
fn hidden_spaces_note(hidden: &[ultira_atlassian::HiddenSpace]) -> String {
    let what = "Their tickets stay out of every list; archived spaces are always hidden.";
    if hidden.is_empty() {
        return format!("{what} Nothing hidden right now.");
    }
    let spaces: Vec<String> = hidden
        .iter()
        .map(|h| match &h.last_activity {
            Some(date) => format!("{} (quiet since {date})", h.name),
            None => format!("{} (archived)", h.name),
        })
        .collect();
    format!("{what} Hidden now: {}.", spaces.join(", "))
}
