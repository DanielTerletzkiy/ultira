//! Settings view: Jira Cloud connection (site, email, API token in the OS keychain).

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{Config, JiraConfig};

use crate::hub::{Hub, section};

const TOKEN_URL: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";

pub struct SettingsForm {
    site: Entity<InputState>,
    email: Entity<InputState>,
    token: Entity<InputState>,
}

impl SettingsForm {
    pub fn new(config: &Config, window: &mut Window, cx: &mut App) -> Self {
        let jira = config.jira.clone();
        let site = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder("your-site.atlassian.net");
            match &jira {
                Some(j) => state.default_value(j.site.trim_start_matches("https://").to_string()),
                None => state,
            }
        });
        let email = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder("you@company.com");
            match &jira {
                Some(j) => state.default_value(j.email.clone()),
                None => state,
            }
        });
        let token = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("API token"));
        SettingsForm { site, email, token }
    }
}

impl Hub {
    fn save_jira(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let site = self.settings.site.read(cx).value().to_string();
        let email = self.settings.email.read(cx).value().to_string();
        let typed = self.settings.token.read(cx).value().to_string();
        if site.trim().is_empty() || email.trim().is_empty() {
            self.set_message("Enter your Jira site and email");
            cx.notify();
            return;
        }
        let config = JiraConfig::new(&site, &email);
        // An empty token field keeps the token already in the keychain.
        let token = if typed.trim().is_empty() { ultira_atlassian::load_token(&config) } else { Some(typed) };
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
        if let Err(err) = self.config.save() {
            self.set_message(format!("Could not save config: {err:#}"));
        }
        self.issues.clear();
        self.connect(&config, &token, cx);
    }

    fn disconnect_jira(&mut self, cx: &mut Context<Self>) {
        if let Some(config) = self.config.jira.take() {
            ultira_atlassian::delete_token(&config).ok();
        }
        self.config.context_issue = None;
        self.config.save().ok();
        self.jira = None;
        self.me = None;
        self.issues.clear();
        self.issue = None;
        self.context = None;
        self.set_message("Jira disconnected, token removed from the keychain");
        self.apply_filter(cx);
    }

    pub(crate) fn render_settings(&self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex().gap_1().child(div().text_xs().font_medium().child(label)).child(Input::new(input))
        };
        let status = match (&self.jira, &self.me, &self.jira_error) {
            (Some(_), Some(me), _) => h_flex()
                .gap_2()
                .text_color(theme.success)
                .child(Icon::new(IconName::CircleCheck).small())
                .child(format!("Connected as {}", me.name)),
            (Some(_), None, Some(err)) => h_flex()
                .gap_2()
                .text_color(theme.danger)
                .child(Icon::new(IconName::CircleX).small())
                .child(err.clone()),
            (Some(_), None, None) => h_flex().gap_2().text_color(theme.muted_foreground).child("Connecting…"),
            (None, ..) => h_flex().gap_2().text_color(theme.muted_foreground).child("Not connected"),
        };

        crate::ui::card().size_full().child(crate::ui::card_header(IconName::Settings, "Settings", div())).child(
            v_flex()
                .id("settings")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .items_center()
                .p_6()
                .child(v_flex()
                .w(px(560.))
                .gap_4()
                .child(section("Jira Cloud", IconName::Ticket, cx))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Ultira talks to Jira with your own API token. The token is stored in the system keychain, never in a file."),
                )
                .child(field("Site", &self.settings.site))
                .child(field("Email", &self.settings.email))
                .child(
                    v_flex()
                        .gap_1()
                        .child(field("API token", &self.settings.token))
                        .child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .when(self.config.jira.is_some(), |el| el.child("Leave empty to keep the saved token. "))
                                .child(
                                    div()
                                        .id("token-link")
                                        .text_color(theme.link)
                                        .cursor_pointer()
                                        .hover(|d| d.underline())
                                        .on_click(|_, _, cx| cx.open_url(TOKEN_URL))
                                        .child("Create a token"),
                                ),
                        ),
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
                        .child(div().text_sm().child(status)),
                )
                .child(section("Projects", IconName::FolderGit2, cx))
                .child(
                    v_flex()
                        .gap_1()
                        .text_sm()
                        .child(div().text_color(theme.muted_foreground).child("Scanned folders"))
                        .children(self.roots.iter().map(|r| div().font_family(theme.mono_font_family.clone()).text_xs().child(r.display().to_string()))),
                ),
            ),
        )
    }
}
