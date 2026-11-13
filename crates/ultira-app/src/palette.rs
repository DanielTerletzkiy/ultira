//! Cmd-K: one launcher over everything Ultira knows (tickets, pull requests, projects, branches,
//! agents) and what can be done with it: first the commands for the page's subject (see
//! `commands`), then those that work anywhere; `>` lists only commands. It never filters a list
//! behind it: picking a result goes there or runs it, Esc leaves the page as it was.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::{Icon, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::{IssueSummary, JiraError};

use crate::commands::{Command, Run};
use crate::hub::{Hub, View};
use crate::jira_status::Trouble;
use crate::matcher::{Score, score};
use crate::modal::{ModalElement, ModalFocus};
use crate::theme::{self, BLUE, BORDER, CARD, SELECTED, SIDEBAR, TEXT, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::ui;

/// Key context of the open palette.
pub(crate) const CONTEXT: &str = "Palette";
/// Results shown per group; the header says how many more match.
const GROUP_ROWS: usize = 5;
/// Commands shown for the page's subject: more of them are the point of opening the palette there.
const SUBJECT_ROWS: usize = 10;
/// Typed first, lists only commands.
const COMMANDS_ONLY: char = '>';
/// Typing pauses this long before an unknown ticket key is asked of Jira.
const LOOKUP_DELAY: Duration = Duration::from_millis(300);

pub struct Palette {
    input: Entity<InputState>,
    /// Position of the highlighted result among all shown ones.
    cursor: usize,
    /// Tickets asked of Jira by exact key, because no loaded list has them.
    lookups: HashMap<String, Lookup>,
    /// Jira's full-text search for the query.
    pub(crate) text: crate::ticket_search::TextSearch,
    /// Where focus was before the palette opened; Esc gives it back.
    pub(crate) return_focus: Option<FocusHandle>,
    pub(crate) modal: ModalFocus,
    scroll: ScrollHandle,
    _input_events: Subscription,
}

enum Lookup {
    Running,
    Found(Box<IssueSummary>),
    Missing,
    /// Jira didn't answer (a rejected login, an outage), so the ticket may well exist: why.
    Unanswered(&'static str),
}

impl Lookup {
    /// What Jira's answer says: only a 404 means there's no such ticket (or none you may see).
    fn of(answer: anyhow::Result<IssueSummary>) -> Self {
        match answer {
            Ok(issue) => Lookup::Found(Box::new(issue)),
            Err(err) if err.downcast_ref::<JiraError>().is_some_and(|e| e.code == 404) => Lookup::Missing,
            Err(err) => Lookup::Unanswered(Trouble::of(&err).said()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    /// The page subject's commands, headed by its name.
    Subject,
    Tickets,
    PullRequests,
    Projects,
    Branches,
    Agents,
    Actions,
}

impl Group {
    fn label(self) -> &'static str {
        match self {
            Group::Subject => "",
            Group::Tickets => "Tickets",
            Group::PullRequests => "Pull requests",
            Group::Projects => "Projects",
            Group::Branches => "Branches",
            Group::Agents => "Agents",
            Group::Actions => "Commands",
        }
    }

    fn rows(self) -> usize {
        if self == Group::Subject { SUBJECT_ROWS } else { GROUP_ROWS }
    }
}

enum Target {
    Ticket(String),
    /// A PR's identity.
    Pr(String),
    Project(usize),
    Branch(usize, String),
    /// An agent's session id.
    Agent(String),
    Command(Run),
}

struct Hit {
    rank: Rank,
    icon: IconName,
    hex: u32,
    title: String,
    detail: String,
    /// Shortcut keys, for commands.
    keys: Option<String>,
    target: Target,
}

struct Section {
    group: Group,
    label: String,
    /// How many match in all (only the first [`GROUP_ROWS`] are shown).
    total: usize,
    hits: Vec<Hit>,
}

/// How well a hit fits: one that matched only through a branch name ("feature/PAY-311-retry-
/// webhooks", shorter than any title) after every one that matched its own text, then by score.
type Rank = (bool, Score);

fn own(score: Score) -> Rank {
    (false, score)
}

/// The rank of `q` over an item's own text, else over its branch names.
fn own_or_branch(q: &str, text: &[&str], branches: &[&str]) -> Option<Rank> {
    score(q, text).map(own).or_else(|| Some((true, score(q, branches)?)))
}

/// The ticket key `query` names exactly ("shop-155" → "SHOP-155").
fn exact_key(query: &str) -> Option<String> {
    let upper = query.trim().to_uppercase();
    ultira_git::issue_key(&upper).filter(|k| *k == upper)
}

/// The query without a leading `>`, and whether it had one.
fn commands_only(query: &str) -> (&str, bool) {
    let query = query.trim_start();
    match query.strip_prefix(COMMANDS_ONLY) {
        Some(rest) => (rest, true),
        None => (query, false),
    }
}

impl Palette {
    /// What is typed, trimmed and lowercase.
    pub(crate) fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_lowercase()
    }
}

impl Hub {
    /// Cmd-K: opens the palette, or selects its query when it is open already.
    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = &self.palette {
            crate::shortcuts::focus_all(&palette.input.clone(), window, cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search tickets, pull requests, projects, branches, agents · > for commands"));
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.palette_typed(cx),
            InputEvent::PressEnter { secondary, .. } => this.pick(*secondary, window, cx),
            _ => {}
        });
        let return_focus = window.focused(cx);
        input.update(cx, |s, cx| s.focus(window, cx));
        let modal = ModalFocus::new(cx).first(input.read(cx).focus_handle(cx));
        self.palette = Some(Palette { input, cursor: 0, lookups: HashMap::new(), text: Default::default(), return_focus, modal, scroll: ScrollHandle::new(), _input_events: events });
        self.modal_open = true;
        cx.notify();
    }

    /// Esc or a click beside it: closes without doing anything, focus goes back where it was.
    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = self.palette.take() else { return };
        // Nothing else is open under the palette (it opens only without one).
        self.modal_open = false;
        window.focus(palette.return_focus.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }

    fn palette_typed(&mut self, cx: &mut Context<Self>) {
        let Some(palette) = self.palette.as_mut() else { return };
        palette.cursor = 0;
        palette.scroll.scroll_to_item(0);
        let query = palette.query(cx);
        if commands_only(&query).1 {
            cx.notify();
            return;
        }
        let typed_key = exact_key(&query);
        let key = typed_key.clone().filter(|k| !palette.lookups.contains_key(k));
        // A key no list has is asked by key; anything else that isn't a key, by its words.
        let lookup = key.filter(|k| !self.ticket_known(k));
        let words = typed_key.is_none().then_some(query);
        if lookup.is_some() || words.is_some() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LOOKUP_DELAY).await;
                this.update(cx, |this, cx| match (lookup, words) {
                    (Some(key), _) => this.look_up_ticket(key, cx),
                    (None, Some(words)) => this.search_ticket_text(words, cx),
                    (None, None) => {}
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Asks Jira for a ticket typed by key, if the palette still asks for it. Not while Jira rests:
    /// one more failed login (see `jira_resting`); the result says why instead.
    fn look_up_ticket(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone().filter(|_| !self.jira_resting()) else { return };
        let Some(palette) = self.palette.as_mut() else { return };
        if exact_key(&palette.input.read(cx).value()).as_ref() != Some(&key) || palette.lookups.contains_key(&key) {
            return;
        }
        palette.lookups.insert(key.clone(), Lookup::Running);
        let k = key.clone();
        self.background(cx, move || jira.issue(&k).map(|issue| issue.summary), move |this, result, _| {
            if let Err(err) = &result {
                this.jira_refused(err);
            }
            if let Some(palette) = this.palette.as_mut() {
                palette.lookups.insert(key, Lookup::of(result));
            }
        });
    }

    /// A ticket some loaded list has (no need to ask Jira for it).
    fn ticket_known(&self, key: &str) -> bool {
        self.context.iter().chain(&self.assigned).chain(&self.issues).any(|i| i.key == key) || self.current_issue().is_some_and(|i| i.summary.key == key)
    }

    fn palette_move(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(palette) = &self.palette else { return };
        let sections = self.palette_sections(&palette.input.read(cx).value(), cx);
        let len: usize = sections.iter().map(|s| s.hits.len()).sum();
        if len == 0 {
            return;
        }
        let cursor = (palette.cursor as isize + by).rem_euclid(len as isize) as usize;
        // Rows and group headers are the list's children: the cursor's row is behind the
        // headers of its group and every group before it.
        let mut row = cursor;
        let mut child = 0;
        for section in &sections {
            child += 1;
            if row < section.hits.len() {
                child += row;
                break;
            }
            row -= section.hits.len();
            child += section.hits.len();
        }
        if let Some(palette) = self.palette.as_mut() {
            palette.cursor = cursor;
            palette.scroll.scroll_to_item(child);
        }
        cx.notify();
    }

    /// The highlighted result's title, to find it again once the list changed (an answer from
    /// Jira, an agent's new state or request).
    pub(crate) fn palette_highlight(&self, cx: &App) -> Option<String> {
        let palette = self.palette.as_ref()?;
        self.palette_sections(&palette.input.read(cx).value(), cx).into_iter().flat_map(|s| s.hits).nth(palette.cursor).map(|h| h.title)
    }

    /// Puts the highlight back on the result titled `title`: results arriving while you pick must
    /// not slide another one under the highlight, and Enter. One that's gone leaves it in its
    /// place, not on the first row, where the page subject's first command is (Allow once).
    pub(crate) fn keep_palette_highlight(&mut self, title: Option<String>, cx: &mut Context<Self>) {
        let Some(palette) = &self.palette else { return };
        let titles: Vec<String> = self.palette_sections(&palette.input.read(cx).value(), cx).into_iter().flat_map(|s| s.hits).map(|h| h.title).collect();
        let at = title.and_then(|title| titles.iter().position(|t| *t == title)).unwrap_or_else(|| palette.cursor.min(titles.len().saturating_sub(1)));
        // Where it was: the list keeps where you scrolled it.
        if palette.cursor == at {
            cx.notify();
            return;
        }
        if let Some(palette) = self.palette.as_mut() {
            palette.cursor = at;
        }
        self.palette_move(0, cx);
    }

    /// Enter (or a click) on the highlighted result: go there, or run it. `secondary` (Cmd) opens
    /// it in the IDE where that means something, else does the same as Enter.
    fn pick(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(palette) = &self.palette else { return };
        let cursor = palette.cursor;
        let Some(hit) = self.palette_sections(&palette.input.read(cx).value(), cx).into_iter().flat_map(|s| s.hits).nth(cursor) else { return };
        let ide = if secondary { self.ide_open(&hit.target) } else { None };
        self.palette = None;
        self.modal_open = false;
        // The page takes focus (a command may move it on, to a field it opens).
        window.focus(&self.focus, cx);
        match (hit.target, ide) {
            (target, Some(_)) => self.open_target_in_ide(target, cx),
            (Target::Ticket(key), None) => self.open_ticket(key, cx),
            (Target::Pr(id), None) => self.open_pr(&id, Some(window), cx),
            (Target::Project(index), None) => {
                self.go_to(View::Projects, cx);
                self.open_project(index, cx);
            }
            (Target::Branch(index, branch), None) => {
                self.go_to(View::Projects, cx);
                self.open_project(index, cx);
                // On its row, so Enter switches to it.
                self.branch_cursor = Some(branch);
            }
            (Target::Agent(id), None) => {
                if let Some(agent) = self.agents.iter().find(|a| a.session_id == id).cloned() {
                    self.open_agent(&agent, cx);
                }
            }
            (Target::Command(run), None) => run(self, window, cx),
        }
        cx.notify();
    }

    /// What Cmd-Enter does with `target` ("Open in IntelliJ IDEA"), when it has a place on disk
    /// and an IDE to open it in.
    fn ide_open(&self, target: &Target) -> Option<String> {
        let (project, what, branch) = match target {
            Target::Project(index) => (*index, "", None),
            Target::Agent(id) => (self.agent_project(self.agents.iter().find(|a| &a.session_id == id)?)?, "folder ", None),
            Target::Command(_) => return None,
            _ => {
                let (index, branch) = self.target_branch(target)?;
                (index, "branch ", Some(branch))
            }
        };
        let ide = self.catalog.ide(&self.projects.get(project)?.preferred.as_ref()?.0)?;
        // Opening a branch may switch the checkout: said up front, like a branch row does.
        let place = branch.map(|b| format!(" · {}", self.branch_place(project, &b, true).0)).unwrap_or_default();
        Some(format!("Open {what}in {}{place}", ide.name))
    }

    /// The branch Cmd-Enter opens for a branch, ticket or PR result.
    fn target_branch(&self, target: &Target) -> Option<(usize, String)> {
        match target {
            Target::Branch(index, branch) => Some((*index, branch.clone())),
            Target::Ticket(key) => self.ticket_branch(key),
            Target::Pr(id) => self.pr_branch(id),
            Target::Project(_) | Target::Agent(_) | Target::Command(_) => None,
        }
    }

    fn open_target_in_ide(&mut self, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Project(index) => {
                let project = &self.projects[index];
                let (ide, path) = (project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default(), project.path.clone());
                self.open_in(&ide, path, cx);
            }
            Target::Agent(id) => {
                let Some(agent) = self.agents.iter().find(|a| a.session_id == id) else { return };
                let ide = self.agent_project(agent).and_then(|i| self.projects[i].preferred.as_ref()).map(|p| p.0.clone()).unwrap_or_default();
                self.open_in(&ide, agent.cwd.clone(), cx);
            }
            // Like a branch row's Open: an existing checkout, a switch or a new worktree.
            target => {
                if let Some((index, branch)) = self.target_branch(&target) {
                    self.open_branch(index, branch, cx);
                }
            }
        }
    }

    /// The ticket's branch to open: one checked out somewhere already, else its newest, in the
    /// most recently used project that has one.
    fn ticket_branch(&self, key: &str) -> Option<(usize, String)> {
        let mut projects: Vec<usize> = (0..self.projects.len()).filter(|&i| self.projects[i].has_branch_for(key)).collect();
        projects.sort_by_key(|&i| std::cmp::Reverse(self.projects[i].last_used));
        let index = *projects.first()?;
        let status = self.projects[index].status.as_ref()?;
        let branches: Vec<&String> = status.branches.iter().filter(|b| ultira_git::branch_mentions(b, key)).collect();
        let branch = branches.iter().find(|b| status.worktree_for(b).is_some()).or(branches.first())?;
        Some((index, (*branch).clone()))
    }

    /// The PR's source branch, where a local project has it.
    fn pr_branch(&self, id: &str) -> Option<(usize, String)> {
        let pr = self.known_prs().find(|p| p.identity() == id)?;
        let branch = pr.source_branch.clone()?;
        let index = (0..self.projects.len()).find(|&i| self.pr_in_project(pr, i) && self.projects[i].status.as_ref().is_some_and(|s| s.branches.contains(&branch)))?;
        Some((index, branch))
    }

    /// The results for `query`, grouped; the group with the best match comes first, the page
    /// subject's commands when nothing matches better.
    fn palette_sections(&self, query: &str, cx: &App) -> Vec<Section> {
        let (query, only_commands) = commands_only(query);
        let q = query.trim().to_lowercase();
        let subject = self.subject(cx);
        let subject_name = subject.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let mut groups: Vec<(Group, Vec<Hit>)> = vec![(Group::Subject, command_hits(&q, subject.map(|s| s.commands).unwrap_or_default()))];
        if !only_commands {
            groups.extend([
                (Group::Tickets, self.ticket_hits(&q)),
                (Group::PullRequests, self.pr_hits(&q)),
                (Group::Projects, self.project_hits(&q)),
                (Group::Branches, if q.is_empty() { Vec::new() } else { self.branch_hits(&q) }),
                (Group::Agents, self.agent_hits(&q)),
            ]);
        }
        groups.push((Group::Actions, command_hits(&q, self.global_commands())));
        let mut sections: Vec<Section> = groups
            .drain(..)
            .filter(|(_, hits)| !hits.is_empty())
            .map(|(group, mut hits)| {
                // Stable: equal scores keep each source's own order (recent, pinned, likeliest first…).
                hits.sort_by_key(|h| h.rank);
                let total = hits.len();
                hits.truncate(group.rows());
                let label = if group == Group::Subject { subject_name.clone() } else { group.label().to_string() };
                Section { group, label, total, hits }
            })
            .collect();
        sections.sort_by_key(|s| (s.hits[0].rank, s.group));
        sections
    }

    fn ticket_hits(&self, q: &str) -> Vec<Hit> {
        let lookups = self.palette.as_ref().map(|p| &p.lookups);
        let found = lookups.into_iter().flat_map(|l| l.values()).filter_map(|l| match l {
            Lookup::Found(issue) => Some(&**issue),
            _ => None,
        });
        let mut seen = HashSet::new();
        let mut hits: Vec<Hit> = self
            .context
            .iter()
            .chain(self.current_issue().map(|i| &i.summary))
            .chain(self.assigned_by_status())
            .chain(&self.issues)
            .chain(found)
            .chain(self.palette.iter().flat_map(|p| p.text.found()))
            .filter(|i| seen.insert(i.key.clone()))
            .filter_map(|i| {
                let pinned = self.context.as_ref().is_some_and(|c| c.key == i.key);
                // Title hits first; then what matched in a description or comment, saying where.
                let (score, place) = match score(q, &[&i.key, &i.summary]) {
                    Some(score) => (score, None),
                    None => self.body_match(&i.key, q).map(|m| (m.score, Some(m.place)))?,
                };
                Some(Hit {
                    rank: own(score),
                    icon: crate::tickets::type_icon(&i.issue_type),
                    hex: crate::tickets::type_hex(&i.issue_type),
                    title: format!("{} {}", i.key, i.summary),
                    detail: [Some(i.status.name.as_str()), pinned.then_some("working on"), place].into_iter().flatten().collect::<Vec<_>>().join(" · "),
                    keys: None,
                    target: Target::Ticket(i.key.clone()),
                })
            })
            .collect();
        // A key no list has: open it anyway, Jira says what it is.
        if let Some(key) = exact_key(q).filter(|k| !seen.contains(k)) {
            let detail = match lookups.and_then(|l| l.get(&key)) {
                Some(Lookup::Missing) => return hits,
                _ if self.jira.is_none() => "Jira isn't connected".to_string(),
                Some(Lookup::Unanswered(why)) => why.to_string(),
                // Not asked while Jira rests: why, never "nothing matches".
                None if self.jira_resting() => self.jira_note().unwrap_or_default(),
                _ => "Looking it up in Jira…".to_string(),
            };
            hits.push(Hit { rank: own((0, 0)), icon: IconName::Ticket, hex: TEXT_MUTED, title: format!("Open {key}"), detail, keys: None, target: Target::Ticket(key) });
        }
        hits
    }

    fn pr_hits(&self, q: &str) -> Vec<Hit> {
        let number = q.trim_start_matches('#');
        let mut seen = HashSet::new();
        // Yours and your reviews first: those lists are the freshest.
        self.mine
            .pull_requests
            .iter()
            .chain(&self.reviewing.pull_requests)
            .chain(self.known_prs())
            .filter(|pr| seen.insert(pr.identity()))
            .filter_map(|pr| {
                let rank = if !number.is_empty() && number == pr.number.to_string() {
                    own((0, 0))
                } else {
                    own_or_branch(q, &[&pr.title, &pr.repo, &pr.author], &[pr.source_branch.as_deref().unwrap_or_default()])?
                };
                Some(Hit {
                    rank,
                    icon: crate::details::pr_icon(pr.state),
                    hex: crate::details::pr_hex(pr.state),
                    title: format!("#{} {}", pr.number, pr.title),
                    detail: format!("{} · {} · {}", pr.repo, pr.state.label().to_lowercase(), pr.author),
                    keys: None,
                    target: Target::Pr(pr.identity()),
                })
            })
            .collect()
    }

    fn project_hits(&self, q: &str) -> Vec<Hit> {
        let mut order: Vec<usize> = (0..self.projects.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.projects[i].last_used));
        order
            .into_iter()
            .filter_map(|i| {
                let p = &self.projects[i];
                Some(Hit {
                    rank: own(score(q, &[&p.name])?),
                    icon: IconName::FolderGit2,
                    hex: BLUE,
                    title: p.name.clone(),
                    detail: [Some(crate::projects::short_home(&p.path)), p.branch().map(str::to_string)].into_iter().flatten().collect::<Vec<_>>().join(" · "),
                    keys: None,
                    target: Target::Project(i),
                })
            })
            .collect()
    }

    fn branch_hits(&self, q: &str) -> Vec<Hit> {
        let mut order: Vec<usize> = (0..self.projects.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.projects[i].last_used));
        order
            .into_iter()
            .flat_map(|i| {
                let p = &self.projects[i];
                p.status.iter().flat_map(|s| &s.branches).filter_map(move |b| {
                    Some(Hit {
                        rank: (true, score(q, &[b])?),
                        icon: IconName::GitBranch,
                        hex: VIOLET,
                        title: b.clone(),
                        // Where it is, or what opening it does ("switches from main"), as on its row.
                        detail: format!("{} · {}", p.name, self.branch_place(i, b, true).0),
                        keys: None,
                        target: Target::Branch(i, b.clone()),
                    })
                })
            })
            .collect()
    }

    fn agent_hits(&self, q: &str) -> Vec<Hit> {
        self.shown_agents()
            .filter_map(|a| {
                let key = a.issue_key().unwrap_or_default();
                Some(Hit {
                    rank: own_or_branch(q, &[&a.title(), &key], &[a.branch.as_deref().unwrap_or_default()])?,
                    icon: IconName::Bot,
                    hex: crate::agents::state_hex(a.state),
                    title: a.title(),
                    detail: format!("{} · {} · {}", a.tool.name(), a.state.label(), self.agent_place(a)),
                    keys: None,
                    target: Target::Agent(a.session_id.clone()),
                })
            })
            .collect()
    }

    pub(crate) fn render_palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = self.palette.as_ref()?;
        let query = palette.input.read(cx).value().to_string();
        let sections = self.palette_sections(&query, cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut at = 0;
        let mut chosen = None;
        for section in sections {
            let more = if section.total > section.hits.len() { format!("{} of {}", section.hits.len(), section.total) } else { String::new() };
            rows.push(
                h_flex()
                    .flex_shrink_0()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .text_size(px(12.))
                    .text_color(c(TEXT_FAINT))
                    .child(div().flex_1().min_w_0().truncate().child(section.label))
                    .child(more)
                    .into_any_element(),
            );
            for hit in section.hits {
                let index = at;
                at += 1;
                let selected = index == palette.cursor;
                rows.push(self.render_hit(index, &hit, selected, cx).into_any_element());
                if selected {
                    chosen = Some(hit);
                }
            }
        }
        let open = chosen.as_ref().map(|hit| match &hit.target {
            Target::Ticket(_) => "Open ticket".to_string(),
            Target::Pr(id) if self.pr_tab_of(id).is_some() => "Show in Pull requests".into(),
            Target::Pr(_) => "Open in browser".into(),
            Target::Project(_) => "Open project".into(),
            Target::Branch(..) => "Open project at branch".into(),
            // Where the session is, as its row's button says: Enter may leave Ultira.
            Target::Agent(id) => match self.agents.iter().find(|a| a.session_id == *id) {
                Some(agent) => self.jump(agent).map_or_else(|| "Show what it left".into(), |jump| self.jump_words(agent, &jump).2),
                None => "Go to agent".into(),
            },
            Target::Command(_) => "Run".into(),
        });
        let in_ide = chosen.as_ref().and_then(|hit| self.ide_open(&hit.target));
        let hint = |keys: &'static str, text: String| h_flex().gap_1p5().child(ui::kbd(keys).flex_shrink_0()).child(div().min_w_0().truncate().child(text));

        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui_kit::black().opacity(0.5))
                .flex()
                .flex_col()
                .items_center()
                .pt(px(88.))
                // A click beside the palette only closes it, never reaches the page under it.
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .child(
                    v_flex()
                        .id("palette")
                        .key_context(CONTEXT)
                        .w(px(640.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        // Under its top offset (176 px at 200 %) it still ends inside the window.
                        .max_h(relative(0.75))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        // A one-line field ignores ↑/↓; here they move through the results.
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            cx.stop_propagation();
                            this.palette_move(-1, cx);
                        }))
                        .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            cx.stop_propagation();
                            this.palette_move(1, cx);
                        }))
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .h(px(52.))
                                .px_4()
                                .gap_3()
                                .border_b_1()
                                .border_color(c(BORDER))
                                .child(Icon::new(IconName::Search).text_color(c(TEXT_MUTED)))
                                .child(div().flex_1().child(Input::new(&palette.input).appearance(false).text_size(px(16.))))
                                .child(ui::kbd("Esc")),
                        )
                        .child(
                            v_flex()
                                .id("palette-results")
                                .flex_1()
                                .min_h_0()
                                .max_h(px(420.))
                                .overflow_y_scroll()
                                .track_scroll(&palette.scroll)
                                .px_2()
                                .pb_2()
                                .children(rows)
                                .when(at == 0, |el| {
                                    el.child(
                                        v_flex()
                                            .items_center()
                                            .gap_1()
                                            .py_8()
                                            .child(div().text_size(px(15.)).text_color(c(TEXT_MUTED)).child(format!("Nothing matches “{}”", query.trim())))
                                            .child(ui::faint("Search by ticket key, title or text, PR number, project, branch, agent or command; > lists only commands.")),
                                    )
                                }),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .h(px(36.))
                                .px_4()
                                .gap_4()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .text_size(px(12.))
                                .text_color(c(TEXT_FAINT))
                                .child(hint("↑↓", "Move".into()))
                                .when_some(open, |el, open| el.child(hint("⏎", open)))
                                // The longest hint: it gives way, so Esc stays in view.
                                .when_some(in_ide, |el, text| el.child(hint("⌘⏎", text).min_w_0()))
                                .child(div().flex_1())
                                .child(hint("Esc", "Close".into())),
                        )
                        .trap("palette", &palette.modal.panel),
                )
                .into_any_element(),
        )
    }

    fn render_hit(&self, index: usize, hit: &Hit, selected: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        h_flex()
            .id(("palette-hit", index))
            .flex_shrink_0()
            .h(px(40.))
            .px_3()
            .gap_3()
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |el| el.bg(c(SELECTED)))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if let Some(palette) = this.palette.as_mut().filter(|p| p.cursor != index) {
                    palette.cursor = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if let Some(palette) = this.palette.as_mut() {
                    palette.cursor = index;
                }
                this.pick(event.modifiers().platform, window, cx);
            }))
            .child(ui::icon_tile(hit.icon, hit.hex, 26.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(ui::truncated(hit.title.clone()).text_size(px(15.)).text_color(c(TEXT)).font_medium())
                    .when(!hit.detail.is_empty(), |el| el.child(ui::truncated(hit.detail.clone()).flex_shrink_0().max_w(px(260.)).text_size(px(13.)).text_color(c(TEXT_FAINT)))),
            )
            .when_some(hit.keys.clone(), |el, keys| el.child(h_flex().gap_1().children(keys.split(' ').map(ui::kbd))))
    }
}

/// Commands that match `q`, by their title and what they say beside it.
fn command_hits(q: &str, commands: Vec<Command>) -> Vec<Hit> {
    commands
        .into_iter()
        .filter_map(|c| Some(Hit { rank: own(score(q, &[&c.title, &c.detail])?), icon: c.icon, hex: theme::AMBER, title: c.title, detail: c.detail, keys: c.keys, target: Target::Command(c.run) }))
        .collect()
}

#[cfg(test)]
mod tests {
    use ultira_atlassian::JiraError;

    use super::{Lookup, commands_only, exact_key, own_or_branch};

    #[test]
    fn a_ticket_that_matches_its_own_text_beats_a_branch_name() {
        let q = "webhooks retrying";
        let ticket = own_or_branch(q, &["PAY-311", "Retry failed webhook deliveries with exponential backoff"], &[]).unwrap();
        let pr = own_or_branch(q, &["Webhook delivery backoff", "acme/payments-api", "sam"], &["feature/PAY-311-retry-webhooks"]).unwrap();
        assert!(pr.0 && ticket < pr, "{ticket:?} {pr:?}");
        assert!(ticket.1 > pr.1, "the branch name alone scores better: it's shorter");
        assert_eq!(own_or_branch("payments", &["Webhook delivery backoff", "acme/payments-api"], &["feature/PAY-311-retry-webhooks"]).map(|r| r.0), Some(false));
    }

    #[test]
    fn only_jira_saying_not_found_hides_a_typed_key() {
        let failed = |code| Lookup::of(Err(JiraError { code, retry_after: None, message: format!("HTTP {code}") }.into()));
        assert!(matches!(failed(404), Lookup::Missing));
        assert!(matches!(failed(401), Lookup::Unanswered("Jira rejected the saved token")));
        assert!(matches!(failed(503), Lookup::Unanswered("Jira unavailable")));
        assert!(matches!(Lookup::of(Err(anyhow::anyhow!("connection refused"))), Lookup::Unanswered("Jira unavailable")));
    }

    #[test]
    fn a_leading_angle_bracket_asks_for_commands() {
        assert_eq!(commands_only(">approve"), ("approve", true));
        assert_eq!(commands_only("  > merge"), (" merge", true));
        assert_eq!(commands_only("approve"), ("approve", false));
    }

    #[test]
    fn only_a_whole_key_is_a_key() {
        assert_eq!(exact_key(" shop-155 "), Some("SHOP-155".to_string()));
        assert_eq!(exact_key("SHOP-155 safari"), None);
        assert_eq!(exact_key("217"), None);
    }
}
