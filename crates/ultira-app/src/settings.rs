//! Settings, Discord style: sections listed in the sidebar, one form at a time in the content area.
//! Logins and URLs live in the config file, every token in the OS keychain.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::{Config, JiraConfig, delete_secret, load_secret, secret, store_secret};
use ultira_forge::Provider;

use std::path::{Path, PathBuf};

use crate::hub::Hub;
use crate::jira_status::Trouble;
use crate::projects::short_home;
use crate::scan;
use crate::shell::{page_body, page_header};
use crate::theme::{AMBER, BORDER, GREEN, RED, TEXT, TEXT_FAINT, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};
use crate::update::UpdateState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Jira,
    BitbucketCloud,
    BitbucketServer,
    GitHub,
    Projects,
    Updates,
    Agents,
    WorkTime,
    Appearance,
    Version,
}

impl SettingsSection {
    pub(crate) const ALL: [SettingsSection; 10] = [
        SettingsSection::Jira,
        SettingsSection::BitbucketCloud,
        SettingsSection::BitbucketServer,
        SettingsSection::GitHub,
        SettingsSection::Projects,
        SettingsSection::Updates,
        SettingsSection::Agents,
        SettingsSection::WorkTime,
        SettingsSection::Appearance,
        SettingsSection::Version,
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
            SettingsSection::WorkTime => "Work time",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Version => "Version & updates",
        }
    }

    /// What the section is for, under the page title.
    fn subtitle(self) -> &'static str {
        match self {
            SettingsSection::Jira => "Your Jira site and login; the API token is kept in the system keychain",
            SettingsSection::BitbucketCloud | SettingsSection::BitbucketServer => "Pull requests, reviews and builds; the token is kept in the system keychain",
            SettingsSection::GitHub => "Pull requests on GitHub, with a token from the keychain or the GitHub CLI's login",
            SettingsSection::Projects => "Where Ultira looks for repositories, and what it leaves out",
            SettingsSection::Updates => "How often Ultira checks for changes, and which ones notify you",
            SettingsSection::Agents => "How agents start, when they count as stalled, and what they can do through Ultira",
            SettingsSection::WorkTime => "Which networks count as work, and your days off from absence.io",
            SettingsSection::Appearance => "The zoom and the accent colour",
            SettingsSection::Version => "The version you run, and new releases from GitHub",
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
            SettingsSection::WorkTime => IconName::CalendarClock,
            SettingsSection::Appearance => IconName::Palette,
            SettingsSection::Version => IconName::CloudDownload,
        }
    }
}

const ATLASSIAN_TOKENS: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
const GITHUB_TOKENS: &str = "https://github.com/settings/tokens";

/// A form field; its error shows right under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Site,
    Email,
    Token,
    Login,
    ServerUrl,
    ForgeToken(Provider),
    Accent,
    Root,
    Hidden,
    UpdateRepo,
}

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
    pub(crate) root: Entity<InputState>,
    pub(crate) hide: Entity<InputState>,
    update_repo: Entity<InputState>,
    /// What the last Save or Apply refused, and at which field.
    pub(crate) error: Option<(Field, SharedString)>,
    /// A provider whose typed login is being checked before it is saved.
    checking: Option<Provider>,
    /// The typed Jira login is being checked before it replaces the saved one.
    checking_jira: bool,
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
            root: input(window, cx, "Another folder, like ~/work", None, false),
            hide: input(window, cx, "A folder to leave out, like ~/Projects/archive", None, false),
            update_repo: input(window, cx, crate::update::REPO, config.update_repo.clone(), false),
            error: None,
            checking: None,
            checking_jira: false,
        }
    }

    /// The red line under `field`, while the last Save or Apply refused it.
    fn error_at(&self, field: Field) -> Option<Div> {
        self.error.as_ref().filter(|(f, _)| *f == field).map(|(_, text)| field_error(text.clone()))
    }
}

fn value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_string()
}

impl Hub {
    /// Shows why a Save or Apply was refused, under the field to fix.
    fn field_error(&mut self, field: Field, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.settings.error = Some((field, text.into()));
        cx.notify();
    }

    fn save_jira(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.error = None;
        let site = value(&self.settings.site, cx);
        let email = value(&self.settings.email, cx);
        let typed = value(&self.settings.token, cx);
        if site.is_empty() {
            return self.field_error(Field::Site, "Enter your Jira site, like acme.atlassian.net", cx);
        }
        if email.is_empty() {
            return self.field_error(Field::Email, "Enter the email you log in to Jira with", cx);
        }
        let config = JiraConfig::new(&site, &email);
        // An empty token field keeps the token already in the keychain, which is kept per site
        // and email: another site or email has none yet.
        let token = if typed.is_empty() { ultira_atlassian::load_token(&config) } else { Some(typed) };
        let Some(token) = token else {
            let missing = match &self.config.jira {
                Some(saved) if saved.site != config.site => "A new site needs its API token",
                Some(saved) if saved.email != config.email => "A new email needs its API token",
                _ => "Paste an API token",
            };
            return self.field_error(Field::Token, missing, cx);
        };
        // Checked before anything is replaced: a login Jira turns down (or that can't be checked)
        // leaves the working one in place, and the typed token in its field to correct.
        self.settings.checking_jira = true;
        let busy = "Connecting Jira…";
        self.set_message(busy);
        let probe = {
            let (config, token) = (config.clone(), token.clone());
            move || ultira_atlassian::Jira::new(&config, &token).myself()
        };
        self.background_in(window, cx, probe, move |this, result, window, cx| {
            this.settings.checking_jira = false;
            this.settle_message(busy);
            if let Err(err) = result {
                // Like Bitbucket's: only a saved login that works is worth pointing to.
                let works = this.me.is_some() && !this.jira_trouble.as_ref().is_some_and(|t| t.trouble.needs_you());
                let kept = if works { " The saved login stays in use." } else { "" };
                let why = format!("{err:#}");
                let text = match Trouble::of(&err) {
                    Trouble::Rejected => format!("Jira didn't accept this email and API token (401).{kept}"),
                    _ => format!("Couldn't check this login: {}.{kept}", why.trim_end_matches('.')),
                };
                return this.field_error(Field::Token, text, cx);
            }
            if let Err(err) = ultira_atlassian::store_token(&config, &token) {
                return this.field_error(Field::Token, format!("Couldn't keep the token in the keychain: {err:#}"), cx);
            }
            this.settings.token.update(cx, |input, cx| input.set_value("", window, cx));
            // Another account's tickets aren't yours: only a new token for the same login keeps them.
            if this.config.jira.as_ref() != Some(&config) {
                this.issues.clear();
                this.assigned.clear();
                this.ticket_lists.clear();
                this.tickets_synced = None;
            }
            this.config.jira = Some(config.clone());
            this.save_config();
            this.connect(&config, &token, true, cx);
        });
    }

    fn disconnect_jira(&mut self, cx: &mut Context<Self>) {
        if let Some(config) = self.config.jira.take() {
            ultira_atlassian::delete_token(&config).ok();
        }
        self.config.context_issue = None;
        self.save_config();
        self.jira = None;
        self.me = None;
        // A failure or a ticket age left behind would still show next to "Jira not connected".
        self.jira_trouble = None;
        self.tickets_synced = None;
        self.issues.clear();
        self.assigned.clear();
        self.ticket_lists.clear();
        self.issue = None;
        self.context = None;
        self.toast(ToastKind::Done, "Jira disconnected, its token removed from the keychain", None);
        self.apply_filter(cx);
    }

    pub(crate) fn save_config(&mut self) {
        if let Err(err) = self.config.save() {
            self.toast(ToastKind::Failed, format!("Couldn't save your settings: {err:#}"), None);
        }
    }

    /// Checks the typed login with the provider first and saves it only if the provider didn't
    /// turn it down, so a wrong token never looks connected. One that couldn't be checked (rate
    /// limit, outage) is saved: it may well be right, and the status line says what happened.
    fn save_forge(&mut self, provider: Provider, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.error = None;
        let (field, account, login) = match provider {
            Provider::BitbucketCloud => {
                let login = value(&self.settings.cloud_login, cx);
                if login.is_empty() {
                    return self.field_error(Field::Login, "Enter the Atlassian account email you use for Bitbucket", cx);
                }
                (&self.settings.cloud_token, secret::bitbucket_cloud(&login), login)
            }
            Provider::BitbucketServer => {
                let url = value(&self.settings.server_url, cx).trim_end_matches('/').to_string();
                if url.is_empty() {
                    return self.field_error(Field::ServerUrl, "Enter the Bitbucket server URL", cx);
                }
                (&self.settings.server_token, secret::bitbucket_server(&url), url)
            }
            Provider::GitHub => (&self.settings.github_token, secret::GITHUB.to_string(), String::new()),
        };
        let field = field.clone();
        let typed = value(&field, cx);
        // An empty field keeps the saved token; GitHub can do without one (the gh CLI login).
        let token = if typed.is_empty() { load_secret(&account) } else { Some(typed.clone()) };
        let Some(token) = token else {
            if provider == Provider::GitHub {
                self.save_config();
                self.connect_forges(cx);
                return;
            }
            let missing = if provider == Provider::BitbucketCloud { "Paste a Bitbucket API token" } else { "Paste an HTTP access token" };
            return self.field_error(Field::ForgeToken(provider), missing, cx);
        };
        self.settings.checking = Some(provider);
        let busy = format!("Connecting {}…", provider.label());
        self.set_message(busy.clone());
        let work = move || {
            let result = crate::pulls::try_login(provider, &login, &token);
            (login, result)
        };
        self.background_in(window, cx, work, move |this, (login, result), window, cx| {
            this.settings.checking = None;
            this.settle_message(&busy);
            let name = match result {
                Ok(name) => Some(name),
                Err(err) if err.downcast_ref::<ultira_forge::Rejected>().is_some() => {
                    let connected = this.forge_status.iter().any(|s| s.provider == provider && s.ok);
                    let text = format!("{}{}", rejected(provider), if connected { " The saved one stays in use." } else { "" });
                    return this.field_error(Field::ForgeToken(provider), text, cx);
                }
                Err(_) => None,
            };
            if !typed.is_empty() {
                if let Err(err) = store_secret(&account, &typed) {
                    return this.field_error(Field::ForgeToken(provider), format!("Couldn't keep the token in the keychain: {err:#}"), cx);
                }
                field.update(cx, |i, cx| i.set_value("", window, cx));
            }
            match provider {
                Provider::BitbucketCloud => this.config.bitbucket_cloud_login = Some(login),
                Provider::BitbucketServer => this.config.bitbucket_server_url = Some(login),
                Provider::GitHub => {}
            }
            this.save_config();
            if let Some(name) = name {
                // Bitbucket Server answers with its host, not a user.
                let how = if provider == Provider::BitbucketServer { "at" } else { "as" };
                this.toast(ToastKind::Done, format!("Connected to {} {how} {name}", provider.label()), None);
            }
            this.connect_forges(cx);
        });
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
        self.toast(ToastKind::Done, format!("{} disconnected", provider.label()), None);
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


    /// A typed folder to scan, or why it can't be.
    pub(crate) fn add_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.error = None;
        let typed = value(&self.settings.root, cx);
        if typed.is_empty() {
            return self.field_error(Field::Root, "Type a folder, like ~/work", cx);
        }
        let path = scan::expand(typed.trim_end_matches('/'));
        if !path.is_dir() {
            return self.field_error(Field::Root, format!("{} isn't a folder on this Mac", short_home(&path)), cx);
        }
        if self.roots.contains(&path) {
            return self.field_error(Field::Root, format!("Ultira scans {} already", short_home(&path)), cx);
        }
        self.settings.root.update(cx, |i, cx| i.set_value("", window, cx));
        self.scan_root(path, cx);
    }

    /// Picks a folder to scan in the system's folder dialog.
    fn choose_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Scan".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.scan_root(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Scans `path` from now on: a default folder removed earlier comes back, any other is added.
    fn scan_root(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let prefs = &mut self.config.projects;
        prefs.skipped_roots.retain(|r| scan::expand(r) != path);
        if !scan::default_roots().contains(&path) && !prefs.roots.iter().any(|r| scan::expand(r) == path) {
            prefs.roots.push(short_home(&path));
        }
        self.toast(ToastKind::Info, format!("Looking for repositories in {}", short_home(&path)), None);
        self.scope_changed(cx);
    }

    fn remove_root(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let prefs = &mut self.config.projects;
        let added = prefs.roots.len();
        prefs.roots.retain(|r| scan::expand(r) != path);
        if prefs.roots.len() == added {
            prefs.skipped_roots.push(short_home(&path));
        }
        let undo = path.clone();
        self.toast(
            ToastKind::Done,
            format!("Stopped scanning {}", short_home(&path)),
            Some(ToastAction::new("Undo", move |this, cx| this.scan_root(undo.clone(), cx))),
        );
        self.scope_changed(cx);
    }

    /// A typed folder to leave out of the list, or why it can't be.
    pub(crate) fn hide_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.error = None;
        let typed = value(&self.settings.hide, cx);
        if typed.is_empty() {
            return self.field_error(Field::Hidden, "Type a folder, like ~/Projects/archive", cx);
        }
        let path = scan::expand(typed.trim_end_matches('/'));
        if !path.is_dir() {
            return self.field_error(Field::Hidden, format!("{} isn't a folder on this Mac", short_home(&path)), cx);
        }
        self.settings.hide.update(cx, |i, cx| i.set_value("", window, cx));
        self.set_hidden(path, true, cx);
    }

    /// Leaves a repository (or a folder of them) out of every list, or brings it back; with Undo.
    pub(crate) fn set_hidden(&mut self, path: PathBuf, hide: bool, cx: &mut Context<Self>) {
        let hidden = &mut self.config.projects.hidden;
        hidden.retain(|h| scan::expand(h) != path);
        if hide {
            hidden.push(short_home(&path));
            if self.selected_project().is_some_and(|p| p.path.starts_with(&path)) {
                self.project_open = false;
            }
        }
        let text = if hide { format!("Hid {} from Ultira's lists", short_home(&path)) } else { format!("{} is back in Ultira's lists", short_home(&path)) };
        let undo = path.clone();
        self.toast(ToastKind::Done, text, Some(ToastAction::new("Undo", move |this, cx| this.set_hidden(undo.clone(), !hide, cx))));
        self.scope_changed(cx);
    }

    /// Folders to scan or hide changed: save them and scan again.
    fn scope_changed(&mut self, cx: &mut Context<Self>) {
        self.roots = scan::roots(&self.config.projects);
        self.save_config();
        self.rescan(cx);
    }

    fn render_projects_settings(&self, cx: &mut Context<Self>) -> Div {
        let count = |path: &Path| ui::count(self.projects.iter().filter(|p| p.path.starts_with(path)).count(), "project");
        let row = |icon: IconName, path: &Path, note: String| {
            h_flex()
                .h(px(40.))
                .pl_3()
                .pr_1()
                .gap_2()
                .rounded(px(6.))
                .bg(c(crate::theme::SURFACE))
                .child(Icon::new(icon).small().text_color(c(TEXT_FAINT)))
                .child(ui::truncated(short_home(path)).flex_1().text_size(px(14.)))
                .child(ui::faint(note))
        };
        let hidden = scan::hidden(&self.config.projects);
        v_flex()
            .gap_3()
            .child(ui::muted("Ultira looks for git repositories in these folders, three levels deep, and watches them for changes."))
            .child(ui::label("Scanned folders"))
            .when(self.roots.is_empty(), |el| el.child(ui::faint("No folder yet: add the one your repositories live in.")))
            .children(self.roots.iter().enumerate().map(|(i, root)| {
                let path = root.clone();
                row(IconName::Folder, root, if self.scanning { "scanning…".into() } else { count(root) }).child(
                    ui::ghost_icon(("remove-root", i), IconName::X)
                        .tooltip_text(format!("Stop scanning {}", short_home(root)))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_root(path.clone(), cx))),
                )
            }))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().flex_1().child(Input::new(&self.settings.root)))
                            .child(ui::outline_button("add-root", Some(IconName::FolderPlus), "Add folder").on_click(cx.listener(|this, _, window, cx| this.add_root(window, cx))))
                            .child(ui::outline_button("choose-root", None, "Choose…").on_click(cx.listener(|this, _, window, cx| this.choose_root(window, cx)))),
                    )
                    .children(self.settings.error_at(Field::Root)),
            )
            .child(div().pt_3().child(ui::label("Hidden")))
            .child(ui::faint("Repositories, or folders of them, that Ultira leaves out of every list. A project's ⋯ menu hides it too."))
            .when(hidden.is_empty(), |el| el.child(ui::faint("Nothing hidden.")))
            .children(hidden.into_iter().enumerate().map(|(i, path)| {
                let what = if path.join(".git").exists() { "project".to_string() } else { "folder".to_string() };
                let show = path.clone();
                row(IconName::EyeOff, &path, what).child(
                    ui::ghost_icon(("show-hidden", i), IconName::Eye)
                        .tooltip_text(format!("Show {} again", short_home(&path)))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_hidden(show.clone(), false, cx))),
                )
            }))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().flex_1().child(Input::new(&self.settings.hide)))
                            .child(ui::outline_button("hide-folder", Some(IconName::EyeOff), "Hide folder").on_click(cx.listener(|this, _, window, cx| this.hide_typed(window, cx)))),
                    )
                    .children(self.settings.error_at(Field::Hidden)),
            )
            .child(div().pt_2().child(ui::faint(format!("{} · {} installed", ui::count(self.projects.len(), "project"), ui::count(self.catalog.installed.len(), "IDE")))))
    }

    /// Connection colour of an integration: green connected, red failing, amber connecting, grey
    /// not set up. Other sections have no state to show.
    pub(crate) fn section_hex(&self, section: SettingsSection) -> Option<u32> {
        let forge = |p: Provider| match self.forge_status.iter().find(|s| s.provider == p) {
            Some(s) if s.ok && self.provider_trouble(p).is_some() => AMBER,
            Some(s) if s.ok => GREEN,
            Some(_) => RED,
            None => TEXT_FAINT,
        };
        Some(match section {
            SettingsSection::Jira => match (&self.jira, &self.jira_trouble) {
                (Some(_), Some(t)) if t.trouble.needs_you() => RED,
                (Some(_), Some(_)) => AMBER,
                (Some(_), None) if self.me.is_some() => GREEN,
                (Some(_), None) => AMBER,
                (None, _) => TEXT_FAINT,
            },
            SettingsSection::BitbucketCloud => forge(Provider::BitbucketCloud),
            SettingsSection::BitbucketServer => forge(Provider::BitbucketServer),
            SettingsSection::GitHub => forge(Provider::GitHub),
            SettingsSection::WorkTime if self.work.networks.is_empty() => AMBER,
            SettingsSection::WorkTime if self.absence.error.is_some() => AMBER,
            SettingsSection::WorkTime => GREEN,
            SettingsSection::Version if matches!(self.update, UpdateState::Available(_) | UpdateState::Installed(..)) => crate::theme::accent(),
            SettingsSection::Projects | SettingsSection::Updates | SettingsSection::Agents | SettingsSection::Appearance | SettingsSection::Version => return None,
        })
    }

    /// Applies and saves an accent colour.
    fn apply_accent(&mut self, hex: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.error = None;
        crate::theme::set_accent(cx, hex);
        self.config.accent = Some(crate::theme::hex_string(hex));
        self.save_config();
        let text = crate::theme::hex_string(hex);
        self.settings.accent.update(cx, |i, cx| i.set_value(text, window, cx));
        cx.notify();
    }

    /// Applies and saves a zoom (clamped to 80…200 %); everything re-lays out at once.
    fn apply_zoom(&mut self, percent: u32, cx: &mut Context<Self>) -> u32 {
        let applied = crate::theme::set_zoom(cx, percent);
        if self.config.zoom != applied {
            self.config.zoom = applied;
            self.save_config();
        }
        cx.notify();
        applied
    }

    /// ⌘+ / ⌘- (one step either way) and ⌘0 (`0`: back to 100 %), with a toast saying where it is.
    pub(crate) fn zoom_by(&mut self, delta: i32, cx: &mut Context<Self>) {
        let target = if delta == 0 { crate::theme::DEFAULT_ZOOM } else { crate::theme::zoom_percent().saturating_add_signed(delta) };
        let applied = self.apply_zoom(target, cx);
        let edge = match applied {
            crate::theme::MAX_ZOOM if delta > 0 => " (the largest)",
            crate::theme::MIN_ZOOM if delta < 0 => " (the smallest)",
            _ => "",
        };
        let text = if delta == 0 { format!("Back to {applied} %") } else { format!("{applied} %{edge} · ⌘0 resets") };
        self.toast_replacing("Zoom", ToastKind::Info, text);
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> Div {
        let current = self.config.refresh_secs;
        let on = self.config.notifications;
        v_flex()
            .gap_5()
            .child(ui::muted("How often Ultira checks Jira and your pull requests in the background. Project folders are watched live, so git changes appear within seconds regardless."))
            .child(ui::label("Check every"))
            .child(h_flex().child(ui::segmented().children(crate::notify::INTERVALS.iter().map(|(secs, label)| {
                let secs = *secs;
                ui::segment(SharedString::from(format!("interval-{secs}")), *label, current == secs).on_click(cx.listener(move |this, _, _, cx| {
                    this.config.refresh_secs = secs;
                    this.save_config();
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
                            .bg(if on { c(GREEN) } else { c(0x4e5058) })
                            .flex()
                            .when(on, |el| el.justify_end())
                            .child(div().size(px(18.)).rounded_full().bg(c(TEXT))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(15.)).font_medium().child("System notifications"))
                            .child(ui::faint("What changed since the last check, as it happens. Clicking one opens it. Everything also lands in Home's Activity.")),
                    ),
            )
            .when(on && !crate::notify::deliverable(), |el| {
                el.child(h_flex().gap_2().text_size(px(13.)).text_color(c(AMBER)).child(Icon::new(IconName::TriangleAlert).xsmall()).child("Requires the installed Ultira.app: macOS doesn't show notifications from this copy."))
            })
            .child(
                v_flex()
                    .gap_2()
                    .when(!on, |el| el.opacity(0.45))
                    .children(crate::notify::KINDS.iter().enumerate().map(|(i, (label, what, switch))| {
                        let switch = *switch;
                        let mut kinds = self.config.notify;
                        crate::start_work::option_row(("notify-kind", i), *switch(&mut kinds), label.to_string(), what.to_string()).on_click(cx.listener(move |this, _, _, cx| {
                            let flag = switch(&mut this.config.notify);
                            *flag = !*flag;
                            this.save_config();
                            cx.notify();
                        }))
                    }))
                    .child(ui::faint("Agents notify as set in AI agents.")),
            )
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Div {
        let current = crate::theme::accent();
        let zoom = crate::theme::zoom_percent();
        let step = |id: &'static str, icon: IconName, tip: &'static str, keys: &'static str, to: u32, enabled: bool| {
            ui::outline_button(id, Some(icon), "")
                .when(!enabled, |el| el.opacity(0.4).cursor_default())
                .tooltip_key(tip, keys)
                .when(enabled, |el| el.on_click(cx.listener(move |this, _, _, cx| {
                    this.apply_zoom(to, cx);
                })))
        };
        v_flex()
            .gap_5()
            .child(ui::label("Zoom"))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_3()
                            .child(step("zoom-out", IconName::Minus, "Zoom out", "⌘-", zoom.saturating_sub(crate::theme::ZOOM_STEP), zoom > crate::theme::MIN_ZOOM))
                            .child(div().min_w(px(64.)).text_center().text_size(px(16.)).font_semibold().child(format!("{zoom} %")))
                            .child(step("zoom-in", IconName::Plus, "Zoom in", "⌘+", zoom + crate::theme::ZOOM_STEP, zoom < crate::theme::MAX_ZOOM))
                            .child(
                                ui::outline_button("zoom-reset", None, "Reset to 100 %")
                                    .when(zoom == crate::theme::DEFAULT_ZOOM, |el| el.opacity(0.4).cursor_default())
                                    .when(zoom != crate::theme::DEFAULT_ZOOM, |el| el.on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_zoom(crate::theme::DEFAULT_ZOOM, cx);
                                    }))),
                            ),
                    )
                    .child(ui::faint("The size of the whole window: text, rows, icons and spacing, 80 – 200 %. ⌘+ and ⌘- zoom anywhere, ⌘0 goes back to 100 %.")),
            )
            .child(ui::label("Accent"))
            .child(ui::muted("The accent colours the logo, the active navigation item, the working-on progress and the main call to action."))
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
                v_flex().gap_2().child(
                    h_flex()
                        .gap_3()
                        .child(div().size(px(36.)).rounded(px(8.)).bg(c(current)).border_1().border_color(c(BORDER)))
                        .child(div().w(px(160.)).child(Input::new(&self.settings.accent)))
                        .child(ui::outline_button("apply-accent", None, "Apply").on_click(cx.listener(|this, _, window, cx| {
                            let text = value(&this.settings.accent, cx);
                            match crate::theme::parse_hex(&text) {
                                Some(hex) => this.apply_accent(hex, window, cx),
                                None => this.field_error(Field::Accent, "Use a colour like #dcfa00", cx),
                            }
                        })))
                        .child(ui::outline_button("reset-accent", None, "Reset").on_click(cx.listener(|this, _, window, cx| {
                            this.apply_accent(crate::theme::DEFAULT_ACCENT, window, cx)
                        }))),
                )
                .children(self.settings.error_at(Field::Accent)),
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

    fn render_version(&self, cx: &mut Context<Self>) -> Div {
        let auto = self.config.check_updates;
        let replaceable = crate::update::installed().is_some();
        let (hex, text) = match &self.update {
            UpdateState::Unchecked => (TEXT_FAINT, "Not checked yet".to_string()),
            UpdateState::Checking => (AMBER, "Checking GitHub…".to_string()),
            UpdateState::UpToDate => (GREEN, "Up to date".to_string()),
            UpdateState::Available(r) => match &self.config.update_repo {
                Some(repo) if !crate::update::is_newer(&r.version, crate::update::CURRENT) => (AMBER, format!("{repo} offers Ultira {}, not newer than yours", r.version)),
                Some(repo) => (crate::theme::accent(), format!("Ultira {} is available from {repo}", r.version)),
                None => (crate::theme::accent(), format!("Ultira {} is available", r.version)),
            },
            UpdateState::Installing(v) => (AMBER, format!("Downloading and installing {v}…")),
            UpdateState::Installed(_, v) => (GREEN, format!("{v} is installed: restart to use it")),
            UpdateState::Failed(why) => (RED, format!("Couldn't check: {why}")),
        };
        let busy = matches!(self.update, UpdateState::Checking | UpdateState::Installing(_));
        let action = match &self.update {
            UpdateState::Available(r) if replaceable && r.file.is_some() => Some(
                ui::accent_button("install-update", Some(IconName::CloudDownload), format!("Download & install {}", r.version))
                    .when(!crate::update::is_newer(&r.version, crate::update::CURRENT), |el| el.tooltip_text("Replaces the version you run with this one, though it isn't newer"))
                    .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
                    .into_any_element(),
            ),
            UpdateState::Available(r) => Some(ui::link("download-update", "Download from GitHub", r.page.clone()).into_any_element()),
            UpdateState::Installed(..) => Some(
                ui::accent_button("restart-update", Some(IconName::RefreshCw), "Restart now")
                    .on_click(cx.listener(|this, _, _, cx| this.restart_for_update(cx)))
                    .into_any_element(),
            ),
            _ => None,
        };
        let why_not = match &self.update {
            UpdateState::Available(r) if r.file.is_none() => Some("This release has no file for your system."),
            UpdateState::Available(_) if !replaceable => Some("This copy wasn't installed from a release (a build from source), so it can't replace itself."),
            _ => None,
        };
        let page = match &self.update {
            UpdateState::Available(r) => r.page.clone(),
            _ => crate::update::releases_page(&self.update_repo()),
        };
        v_flex()
            .gap_5()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_size(px(20.)).font_semibold().child(format!("Ultira {}", crate::update::CURRENT)))
                    .child(div().flex_1())
                    .child(status_dot(hex, text)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .children(action)
                    .child(
                        ui::outline_button("check-update", Some(IconName::RefreshCw), if busy { "Checking…" } else { "Check now" })
                            .when(busy, |el| el.opacity(0.4).cursor_default())
                            .when(!busy, |el| el.on_click(cx.listener(|this, _, _, cx| this.check_for_update(true, cx)))),
                    )
                    .child(ui::link("release-notes", "What's new", page)),
            )
            .children(why_not.map(ui::faint))
            .child(
                h_flex()
                    .id("toggle-update-checks")
                    .gap_3()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.check_updates = !this.config.check_updates;
                        this.save_config();
                        if this.config.check_updates {
                            this.check_for_update(false, cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(40.))
                            .h(px(24.))
                            .flex_shrink_0()
                            .rounded_full()
                            .p(px(3.))
                            .bg(if auto { c(GREEN) } else { c(0x4e5058) })
                            .flex()
                            .when(auto, |el| el.justify_end())
                            .child(div().size(px(18.)).rounded_full().bg(c(TEXT))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(15.)).font_medium().child("Check automatically"))
                            .child(ui::faint("At launch and every 6 hours. A new version shows a toast; nothing is downloaded until you click Download & install.")),
                    ),
            )
            .child(ui::label("Release source"))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(div().flex_1().child(Input::new(&self.settings.update_repo)))
                            .child(ui::outline_button("apply-update-repo", None, "Use").on_click(cx.listener(|this, _, _, cx| {
                                let typed = value(&this.settings.update_repo, cx);
                                if typed.is_empty() {
                                    return this.set_update_repo(None, cx);
                                }
                                match crate::update::parse_repo(&typed) {
                                    Some(repo) => {
                                        this.settings.error = None;
                                        this.set_update_repo(Some(repo), cx);
                                    }
                                    None => this.field_error(Field::UpdateRepo, "Use owner/repo, like you/ultira, or the repository's GitHub URL", cx),
                                }
                            })))
                            .when(self.config.update_repo.is_some(), |el| {
                                el.child(ui::outline_button("reset-update-repo", None, "Official").on_click(cx.listener(|this, _, window, cx| {
                                    this.settings.update_repo.update(cx, |i, cx| i.set_value("", window, cx));
                                    this.set_update_repo(None, cx);
                                })))
                            }),
                    )
                    .children(self.settings.error_at(Field::UpdateRepo))
                    .child(ui::faint(match &self.config.update_repo {
                        Some(repo) => format!("Updates come from your fork {repo}. Its releases need the same file names and SHA256SUMS.txt as the official ones: copy .github/workflows/release.yml."),
                        None => format!("Updates come from {}. Name a fork (owner/repo) to take its releases instead; empty goes back.", crate::update::REPO),
                    })),
            )
            .child(ui::faint(
                "Releases come from GitHub. Each download is checked against the release's SHA-256 checksums before it replaces this copy; the new version starts with the next launch.",
            ))
    }

    pub(crate) fn render_settings_page(&self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let section = self.settings_section;
        let field = |label: &'static str, input: &Entity<InputState>, which: Field| v_flex().gap_2().child(ui::label(label)).child(Input::new(input)).children(self.settings.error_at(which));
        let (checking, checking_jira) = (self.settings.checking, self.settings.checking_jira);
        let save_row = |provider: Option<Provider>, connected: bool, status: AnyElement| {
            let busy = if provider.is_some() { provider == checking } else { checking_jira };
            h_flex()
                .gap_3()
                .pt_2()
                .child(
                    Button::new("save-section")
                        .primary()
                        .label(if busy { "Connecting…" } else { "Save & connect" })
                        .loading(busy)
                        .on_click(cx.listener(move |this, _, window, cx| match provider {
                            Some(p) => this.save_forge(p, window, cx),
                            None => this.save_jira(window, cx),
                        })),
                )
                .when(connected && !busy, |el| {
                    el.child(Button::new("disconnect-section").ghost().label("Disconnect").on_click(cx.listener(move |this, _, _, cx| {
                        match provider {
                            Some(p) => this.disconnect_forge(p, cx),
                            None => this.disconnect_jira(cx),
                        }
                    })))
                })
                .child(div().flex_1())
                .child(if busy { status_dot(AMBER, "Checking the login…".into()).into_any_element() } else { status })
        };

        let form = match section {
            SettingsSection::Jira => {
                // Names the site it applies to: what the form shows may not be saved yet.
                let site = self.config.jira.as_ref().map(|j| j.site.trim_start_matches("https://").to_string()).unwrap_or_default();
                let who = self.me.as_ref().map(|me| format!(" as {}", me.name)).unwrap_or_default();
                let (hex, text) = match (&self.jira, &self.jira_trouble) {
                    (Some(_), Some(t)) if t.trouble == Trouble::Rejected => (RED, "Jira rejected the saved token (401): paste a new one".to_string()),
                    (Some(_), Some(t)) if t.trouble == Trouble::Forbidden => (RED, "Jira refused access (403): log in to Jira in a browser once".to_string()),
                    // Still the login in use: it just can't be used right now.
                    (Some(_), Some(_)) => (AMBER, format!("{} ({site}{who})", self.jira_note().unwrap_or_default())),
                    (Some(_), None) if self.me.is_some() => (GREEN, format!("Connected to {site}{who}")),
                    (Some(_), None) => (AMBER, format!("Connecting to {site}…")),
                    (None, _) => (TEXT_FAINT, "Not connected".to_string()),
                };
                v_flex()
                    .gap_5()
                    .child(ui::muted("Tickets, transitions, comments, and the branches, commits and pull requests Jira links to a ticket."))
                    .child(field("Site", &self.settings.site, Field::Site))
                    .child(field("Email", &self.settings.email, Field::Email))
                    .child(field("API token", &self.settings.token, Field::Token))
                    .child(
                        h_flex()
                            .gap_1()
                            .when(self.config.jira.is_some(), |el| el.child(ui::faint("Leave empty to keep the saved token (a new site or email needs one) ·")))
                            .child(ui::link("jira-token", "Create a token", ATLASSIAN_TOKENS.into())),
                    )
                    .child(save_row(
                        None,
                        self.config.jira.is_some(),
                        status_dot(hex, text).into_any_element(),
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
                .child(field("Login", &self.settings.cloud_login, Field::Login))
                .child(field("API token", &self.settings.cloud_token, Field::ForgeToken(Provider::BitbucketCloud)))
                .child(ui::link("cloud-token", "Create a token with scopes", ATLASSIAN_TOKENS.into()))
                .child(save_row(
                    Some(Provider::BitbucketCloud),
                    self.config.bitbucket_cloud_login.is_some(),
                    self.forge_status_line(Provider::BitbucketCloud),
                )),
            SettingsSection::BitbucketServer => {
                let detected = self.detected_server().filter(|d| Some(d) != self.config.bitbucket_server_url.as_ref());
                let token_page = self.config.bitbucket_server_url.clone().or_else(|| self.detected_server());
                v_flex()
                    .gap_5()
                    .child(ui::muted("Use an HTTP access token with project and repository write permission (write lets Ultira open pull requests)."))
                    .child(field("Server URL", &self.settings.server_url, Field::ServerUrl))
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
                    .child(field("HTTP access token", &self.settings.server_token, Field::ForgeToken(Provider::BitbucketServer)))
                    .when_some(token_page, |el, url| el.child(ui::link("server-token", "Create a token", format!("{url}/plugins/servlet/access-tokens/manage"))))
                    .child(save_row(
                        Some(Provider::BitbucketServer),
                        self.config.bitbucket_server_url.is_some(),
                        self.forge_status_line(Provider::BitbucketServer),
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
                .child(field("Personal access token", &self.settings.github_token, Field::ForgeToken(Provider::GitHub)))
                .child(ui::link("github-token", "Create a token", GITHUB_TOKENS.into()))
                .child(save_row(
                    Some(Provider::GitHub),
                    load_secret(secret::GITHUB).is_some() || self.config.github_use_gh,
                    self.forge_status_line(Provider::GitHub),
                )),
            SettingsSection::Projects => self.render_projects_settings(cx),
            SettingsSection::Updates => self.render_updates(cx),
            SettingsSection::Agents => self.render_agent_settings(cx),
            SettingsSection::WorkTime => self.render_work_settings(cx),
            SettingsSection::Appearance => self.render_appearance(cx),
            SettingsSection::Version => self.render_version(cx),
        };

        v_flex()
            .size_full()
            .child(page_header("Settings", section.subtitle()))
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

/// Why Save & connect refused a login the provider turned down, in words that say what to fix.
fn rejected(provider: Provider) -> &'static str {
    match provider {
        Provider::BitbucketCloud => "Bitbucket didn't accept this email and token. Use your Atlassian account email and an API token with the Bitbucket scopes listed above.",
        Provider::BitbucketServer => "The server didn't accept this token. Use an HTTP access token with project and repository write permission.",
        Provider::GitHub => "GitHub didn't accept this token. Paste another one, or leave it empty to use the GitHub CLI login.",
    }
}

/// A red line under a form field: what to change there.
fn field_error(text: SharedString) -> Div {
    h_flex().gap_2().items_start().text_size(px(13.)).text_color(c(RED)).child(Icon::new(IconName::CircleX).xsmall().mt(px(2.))).child(div().flex_1().min_w_0().child(text))
}

/// A connection status: coloured dot and text. Wraps: with a long site it's wider than the space
/// beside the buttons.
fn status_dot(hex: u32, text: String) -> Div {
    h_flex().min_w_0().items_start().gap_2().text_size(px(14.)).text_color(c(hex)).child(ui::dot(hex, 8.).mt(px(6.))).child(div().min_w_0().child(text))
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
