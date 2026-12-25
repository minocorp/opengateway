use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::{Env, Filter, draw, empty, heading, panes, render_divider};
use crate::account::{Account, State as AccountState};
use crate::display::{
    Health, PROVIDERS, health, kind_label, provider_title, rank, tightest, window_label,
};
use crate::format;
use crate::id::AccountId;
use crate::provider::{Billing, Provider, Scope, can_query_usage};
use crate::select;
use crate::tui::action::{Command, Effect, Reply, Tone};
use crate::tui::flow::add_account::AddAccount;
use crate::tui::keymap::{Context, shortcut};
use crate::tui::modal::{Modal, Rename};
use crate::tui::theme::Theme;
use crate::tui::widget::confirm::Confirm;
use crate::tui::widget::gauge;
use crate::tui::widget::list::{ListState, Row};
use crate::tui::widget::menu::{Item, Menu};

const BAR_CELLS: usize = 10;
const STATUS_CELLS: usize = BAR_CELLS + 2 + 4 + 2 + 6;
const STALE_SECS: i64 = 3600;
const SESSION_WINDOW_SECS: i64 = 1800;
const PAGE: isize = 10;

#[derive(Debug, Clone, Copy)]
enum Entry<'a> {
    Header(Provider),
    Spacer,
    Account(&'a Account),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    list: ListState,
    filter: Filter,
    detail: bool,
}

fn entries<'a>(env: &Env<'a>, filter: &Filter) -> Vec<Entry<'a>> {
    let mut out = Vec::new();
    for provider in PROVIDERS {
        let mut group: Vec<&Account> = env
            .snapshot
            .accounts
            .iter()
            .filter(|a| a.kind.provider() == provider)
            .filter(|a| {
                filter.text().is_empty()
                    || filter.matches(&format!(
                        "{} {} {}",
                        a.name,
                        provider_title(provider),
                        kind_label(a.kind)
                    ))
            })
            .collect();
        if group.is_empty() {
            continue;
        }
        group.sort_by(|a, b| {
            rank(a, env.clock.now)
                .cmp(&rank(b, env.clock.now))
                .then_with(|| select::order(a, b))
        });
        if !out.is_empty() {
            out.push(Entry::Spacer);
        }
        out.push(Entry::Header(provider));
        out.extend(group.into_iter().map(Entry::Account));
    }
    out
}

fn rows(entries: &[Entry<'_>]) -> Vec<Row> {
    entries
        .iter()
        .map(|entry| match entry {
            Entry::Account(account) => Some(account.id.as_str().to_owned()),
            Entry::Header(_) | Entry::Spacer => None,
        })
        .collect()
}

impl State {
    pub(crate) fn detail_open(&self) -> bool {
        self.detail
    }

    pub(crate) fn filter_mut(&mut self) -> &mut Filter {
        &mut self.filter
    }

    pub(crate) fn selected<'a>(&self, env: &Env<'a>) -> Option<&'a Account> {
        let id = AccountId::from_stored(self.list.selected()?.to_owned());
        env.snapshot.account(&id)
    }

    pub(crate) fn sync(&mut self, env: &Env<'_>) {
        let rows = rows(&entries(env, &self.filter));
        self.list.sync(&rows);
        if rows.iter().all(Option::is_none) {
            self.detail = false;
        }
    }

    pub(crate) fn handle(&mut self, command: Command, env: &Env<'_>) -> Reply {
        let rows = rows(&entries(env, &self.filter));
        match command {
            Command::Up => self.list.step(&rows, -1),
            Command::Down => self.list.step(&rows, 1),
            Command::PageUp => self.list.step(&rows, -PAGE),
            Command::PageDown => self.list.step(&rows, PAGE),
            Command::Top => self.list.top(&rows),
            Command::Bottom => self.list.bottom(&rows),
            Command::Right => self.detail = !env.wide && self.list.selected().is_some(),
            Command::Left => self.detail = false,
            Command::Back => {
                if self.detail {
                    self.detail = false;
                } else {
                    self.filter.clear();
                }
            }
            Command::Filter => self.filter.open(),
            Command::Add => {
                return Reply::Push(Modal::AddAccount(Box::new(AddAccount::new())));
            }
            Command::Select => return self.menu(env),
            Command::Relogin => return self.with_selected(env, relogin),
            Command::Rename => return self.with_selected(env, rename(env)),
            Command::Unblock => return self.with_selected(env, unblock(env)),
            Command::ToggleEnabled => return self.with_selected(env, toggle_enabled),
            Command::Remove => return self.with_selected(env, remove),
            Command::RefreshUsage => return self.with_selected(env, refresh_usage),
            Command::Quit
            | Command::NextView
            | Command::PrevView
            | Command::Goto(_)
            | Command::Help
            | Command::Copy
            | Command::CopySettings
            | Command::RefreshModels
            | Command::FilterAccount
            | Command::FilterSession => {}
        }
        Reply::None
    }

    fn with_selected(&self, env: &Env<'_>, act: impl FnOnce(&Account) -> Reply) -> Reply {
        self.selected(env).map_or(Reply::None, act)
    }

    fn menu(&self, env: &Env<'_>) -> Reply {
        let Some(account) = self.selected(env) else {
            return Reply::None;
        };
        let item = |label: &str, command| Item {
            label: label.to_owned(),
            command,
            shortcut: shortcut(Context::Accounts, command),
            unavailable: None,
        };
        let refresh = if can_query_usage(account.kind) {
            item(
                &format!(
                    "Refresh usage (asks {})",
                    provider_title(account.kind.provider())
                ),
                Command::RefreshUsage,
            )
        } else {
            Item {
                unavailable: Some("no usage API".to_owned()),
                ..item("Refresh usage", Command::RefreshUsage)
            }
        };
        let clear_limits = item("Clear limits", Command::Unblock);
        let toggle = item(
            if matches!(account.state, AccountState::Disabled) {
                "Enable"
            } else {
                "Disable"
            },
            Command::ToggleEnabled,
        );
        let items = match health(account, env.clock.now) {
            Health::Disabled => vec![
                toggle,
                refresh,
                item("Rename", Command::Rename),
                item("Sign in again", Command::Relogin),
                item("Remove", Command::Remove),
            ],
            Health::SignedOut(_) => vec![
                item("Sign in again", Command::Relogin),
                refresh,
                item("Rename", Command::Rename),
                item("Remove", Command::Remove),
            ],
            Health::Limited { .. } => vec![
                clear_limits,
                refresh,
                item("Rename", Command::Rename),
                item("Sign in again", Command::Relogin),
                toggle,
                item("Remove", Command::Remove),
            ],
            Health::Ready if refresh.unavailable.is_none() => vec![
                refresh,
                item("Rename", Command::Rename),
                item("Sign in again", Command::Relogin),
                toggle,
                item("Remove", Command::Remove),
            ],
            Health::Ready => vec![
                item("Rename", Command::Rename),
                item("Sign in again", Command::Relogin),
                refresh,
                toggle,
                item("Remove", Command::Remove),
            ],
        };
        Reply::Push(Modal::Menu(Menu::new(account.name.clone(), items)))
    }

    pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, env: &Env<'_>) {
        let theme = env.theme;
        let entries = entries(env, &self.filter);
        if env.snapshot.accounts.is_empty() {
            empty(
                frame,
                area,
                "No accounts yet.",
                "Press a to add your first account.",
            );
            return;
        }
        let panes = panes(area, env.wide, self.detail);
        if let Some(list) = panes.list {
            let list = self.filter.render(frame, list, theme);
            if entries.is_empty() {
                empty(
                    frame,
                    list,
                    &format!("No account matches “{}”.", self.filter.text()),
                    "Press esc to clear the filter.",
                );
            } else {
                self.render_list(frame, list, &entries, env);
            }
        }
        if let Some(detail) = panes.detail
            && let Some(account) = self.selected(env)
        {
            render_divider(frame, panes.divider);
            draw(
                frame,
                detail,
                detail_lines(account, env, usize::from(detail.width)),
            );
        }
    }

    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, entries: &[Entry<'_>], env: &Env<'_>) {
        let rows = rows(entries);
        let range = self.list.visible(&rows, usize::from(area.height));
        let widest = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Account(a) => Some(format::width(&a.name)),
                Entry::Header(_) | Entry::Spacer => None,
            })
            .max()
            .unwrap_or(8);
        let room = usize::from(area.width).saturating_sub(3 + 2 + STATUS_CELLS);
        let name_cells = widest.clamp(8, room.max(8));
        let lines: Vec<Line<'_>> = entries
            .iter()
            .enumerate()
            .skip(range.start)
            .take(range.len())
            .map(|(index, entry)| match entry {
                Entry::Header(provider) => provider_header(*provider, env),
                Entry::Spacer => Line::raw(""),
                Entry::Account(account) => {
                    let chosen = index == self.list.index();
                    account_line(account, env, name_cells, chosen)
                }
            })
            .collect();
        draw(frame, area, lines);
    }
}

fn provider_header(provider: Provider, env: &Env<'_>) -> Line<'static> {
    let accounts: Vec<&Account> = env
        .snapshot
        .accounts
        .iter()
        .filter(|a| a.kind.provider() == provider)
        .collect();
    let total = accounts.len();
    let ready = accounts
        .iter()
        .filter(|a| matches!(health(a, env.clock.now), Health::Ready))
        .count();
    let mut left_sum = 0.0_f64;
    let mut known_subs = 0_usize;
    for account in &accounts {
        if account.kind.billing() != Billing::Sub {
            continue;
        }
        if matches!(health(account, env.clock.now), Health::SignedOut(_)) {
            continue;
        }
        if let Some(window) = account.usage.as_ref().and_then(tightest) {
            left_sum += (1.0 - window.used).clamp(0.0, 1.0);
            known_subs += 1;
        }
    }
    let summary = if known_subs > 0 {
        format!("  {ready}/{total} ready  {left_sum:.1}× left")
    } else {
        format!("  {ready}/{total} ready")
    };
    Line::from(vec![
        Span::styled(format!(" {}", provider_title(provider)), Theme::bold()),
        Span::styled(summary, Theme::dim()),
    ])
}

fn relogin(account: &Account) -> Reply {
    Reply::Push(Modal::AddAccount(Box::new(AddAccount::again(account))))
}

fn rename(env: &Env<'_>) -> impl FnOnce(&Account) -> Reply {
    let taken = env.snapshot.account_names();
    move |account| {
        Reply::Push(Modal::Rename(Rename::new(
            "Rename account",
            account.id.clone(),
            &account.name,
            taken,
            |id, old, new| Effect::Rename { id, old, new },
        )))
    }
}

fn unblock(env: &Env<'_>) -> impl FnOnce(&Account) -> Reply {
    let now = env.clock.now;
    move |account| {
        if matches!(health(account, now), Health::Limited { .. }) {
            Reply::Do(Effect::Unblock {
                id: account.id.clone(),
                name: account.name.clone(),
            })
        } else {
            Reply::Toast(Tone::Info, format!("{} has no active limits", account.name))
        }
    }
}

fn toggle_enabled(account: &Account) -> Reply {
    match account.state {
        AccountState::Inactive { .. } => Reply::Toast(
            Tone::Info,
            format!("{} is signed out; sign in again first", account.name),
        ),
        AccountState::Active => Reply::Do(Effect::SetEnabled {
            id: account.id.clone(),
            name: account.name.clone(),
            enabled: false,
        }),
        AccountState::Disabled => Reply::Do(Effect::SetEnabled {
            id: account.id.clone(),
            name: account.name.clone(),
            enabled: true,
        }),
    }
}

fn remove(account: &Account) -> Reply {
    Reply::Push(Modal::Confirm(Confirm::new(
        format!("Remove {}?", account.name),
        "OpenGateway forgets its login. You can add it again later.",
        "Remove",
        Effect::Remove {
            id: account.id.clone(),
            name: account.name.clone(),
        },
    )))
}

fn refresh_usage(account: &Account) -> Reply {
    if can_query_usage(account.kind) {
        Reply::Do(Effect::RefreshUsage {
            id: account.id.clone(),
            name: account.name.clone(),
        })
    } else {
        Reply::Toast(
            Tone::Error,
            "Refresh usage: no usage API for this account".to_owned(),
        )
    }
}

fn account_line<'a>(
    account: &'a Account,
    env: &Env<'_>,
    name_cells: usize,
    chosen: bool,
) -> Line<'a> {
    let theme = env.theme;
    let marker = " ";
    let mut spans = vec![
        Span::raw(format!(" {marker} ")),
        Span::raw(format::fit(&account.name, name_cells)),
        Span::raw("  "),
    ];
    spans.extend(status_spans(account, env, theme));
    let line = Line::from(spans);
    if chosen { Theme::select(line) } else { line }
}

fn status_spans(account: &Account, env: &Env<'_>, theme: Theme) -> Vec<Span<'static>> {
    let clock = env.clock;
    match health(account, clock.now) {
        Health::SignedOut(_) => vec![Span::styled("sign in needed", theme.error())],
        Health::Disabled => vec![Span::styled("disabled", Theme::dim())],
        Health::Limited { reset_at, .. } => vec![
            Span::styled(format::fit("limited", BAR_CELLS + 2 + 4), theme.warn()),
            Span::raw("  "),
            Span::raw(reset_at.map_or_else(String::new, |at| clock.until(at))),
        ],
        Health::Ready => match account.usage.as_ref().and_then(tightest) {
            Some(window) => {
                let stale = account
                    .usage_at
                    .is_some_and(|at| clock.now - at > STALE_SECS);
                let remaining = window.reset_at.map_or_default(|at| clock.until(at));
                let [filled, track] = gauge::spans(window.used, BAR_CELLS, stale, theme);
                vec![
                    filled,
                    track,
                    Span::raw(format!(
                        "  {:>4}",
                        format!("{}%", format::percent(window.used))
                    )),
                    Span::raw(format!("  {remaining}")),
                ]
            }
            None => match (
                account.kind.quota_source().is_tracked(),
                account.kind.billing(),
            ) {
                (true, _) if account.usage_error.is_some() => {
                    vec![Span::styled("quota error", theme.warn())]
                }
                (true, _) => vec![Span::styled("unread", Theme::dim())],
                (false, Billing::Api) => vec![Span::styled("pay as you go", Theme::dim())],
                (false, Billing::Sub) => vec![Span::styled("ready", Theme::dim())],
            },
        },
    }
}

pub(crate) fn detail_lines(account: &Account, env: &Env<'_>, width: usize) -> Vec<Line<'static>> {
    let theme = env.theme;
    let clock = env.clock;
    let mut lines = Vec::new();
    match health(account, clock.now) {
        Health::SignedOut(reason) => {
            lines.extend(problem(
                &format!("Signed out ({reason}). Press enter to sign in again."),
                width,
                theme.error(),
            ));
            lines.push(Line::raw(""));
        }
        Health::Limited { reset_at, scope } => {
            let what = match scope {
                Scope::Account => "Limited".to_owned(),
                Scope::Family(family) => format!("Limited for {family} models"),
            };
            let message = match reset_at {
                Some(at) => format!("{what} until {}, in {}", clock.when(at), clock.until(at)),
                None => format!("{what}. Press u to clear when ready."),
            };
            lines.extend(problem(&message, width, theme.warn()));
            lines.push(Line::raw(""));
        }
        Health::Disabled => {
            lines.extend(problem("Disabled. Press t to enable.", width, theme.warn()));
            lines.push(Line::raw(""));
        }
        Health::Ready => {}
    }
    lines.push(Line::styled(
        format!(
            " {}",
            format::truncate(&account.name, width.saturating_sub(1))
        ),
        theme.accent(),
    ));
    lines.push(Line::styled(
        format!(" {}", kind_label(account.kind)),
        Theme::dim(),
    ));
    if let Some(usage) = account.usage.as_ref().filter(|u| !u.windows.is_empty()) {
        lines.push(Line::raw(""));
        lines.push(heading("Usage"));
        let stale = account.usage_at.filter(|at| clock.now - at > STALE_SECS);
        let label_cells = usage
            .windows
            .iter()
            .map(|window| format::width(&window_label(&window.label)))
            .max()
            .unwrap_or(0)
            + 2;
        for window in &usage.windows {
            let [filled, track] = gauge::spans(window.used, BAR_CELLS, stale.is_some(), theme);
            let resets = window
                .reset_at
                .map_or_default(|at| format!("   resets {}", clock.when(at)));
            lines.push(Line::from(vec![
                Span::raw(format!(
                    "  {}",
                    format::fit(&window_label(&window.label), label_cells)
                )),
                filled,
                track,
                Span::raw(format!(
                    "  {:>4}",
                    format!("{}%", format::percent(window.used))
                )),
                Span::styled(resets, Theme::dim()),
            ]));
        }
        if let Some(at) = stale {
            lines.push(Line::styled(
                format!("  updated {}", clock.since(at)),
                Theme::dim(),
            ));
        }
        if let Some(error) = &account.usage_error {
            lines.extend(problem(
                &format!("Last quota refresh failed: {error}"),
                width,
                theme.warn(),
            ));
        }
    } else if account.kind.quota_source().is_tracked()
        && (!matches!(health(account, clock.now), Health::SignedOut(_))
            || account.usage_error.is_some())
    {
        lines.push(Line::raw(""));
        lines.push(heading("Usage"));
        if let Some(error) = &account.usage_error {
            lines.extend(problem(
                &format!("Quota refresh failed: {error}"),
                width,
                theme.warn(),
            ));
        } else if account.kind.quota_source().can_query() {
            lines.push(Line::styled(
                "  Unread. Press r to refresh quota.",
                Theme::dim(),
            ));
        } else {
            lines.push(Line::styled(
                "  Unread. Updates on the next request.",
                Theme::dim(),
            ));
        }
    }
    if let Some(used) = env
        .snapshot
        .five_hours
        .iter()
        .find(|used| used.account_id == account.id && used.requests > 0)
    {
        lines.push(Line::raw(""));
        lines.push(heading("Last 5 hours"));
        lines.push(Line::raw(format!(
            "  {}",
            format::noun(used.requests, "request", "requests")
        )));
        let cached = if used.input > 0 {
            format!(
                ", {}% cached",
                format::percent(ratio(used.cached, used.input))
            )
        } else {
            String::new()
        };
        lines.push(Line::raw(format!(
            "  {} tokens in{cached}",
            format::compact(used.input)
        )));
        lines.push(Line::raw(format!(
            "  {} tokens out",
            format::compact(used.output)
        )));
    }
    let sessions = recent_sessions(account, env);
    if !sessions.is_empty() {
        lines.push(Line::raw(""));
        lines.push(heading("Active sessions"));
        lines.extend(sessions);
    }
    let errors = recent_errors(account, env, width);
    if !errors.is_empty() {
        lines.push(Line::raw(""));
        lines.push(heading("Recent errors"));
        lines.extend(errors);
    }
    lines
}

fn problem(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    format::wrap(text, width.saturating_sub(2))
        .into_iter()
        .map(|line| Line::styled(format!(" {line}"), style))
        .collect()
}

#[expect(
    clippy::cast_precision_loss,
    reason = "token counts far below 2^52 keep their ratio"
)]
fn ratio(part: i64, whole: i64) -> f64 {
    part as f64 / whole as f64
}

fn recent_sessions(account: &Account, env: &Env<'_>) -> Vec<Line<'static>> {
    let mut seen: Vec<&str> = Vec::new();
    let mut lines = Vec::new();
    for row in env.snapshot.log.iter().rev() {
        if lines.len() == 3 || env.clock.now - row.ts > SESSION_WINDOW_SECS {
            break;
        }
        let Some(session) = row.session.as_deref() else {
            continue;
        };
        if row.account_id.as_ref() != Some(&account.id) || seen.contains(&session) {
            continue;
        }
        seen.push(session);
        lines.push(Line::raw(format!(
            "  {}   {}   {}",
            row.key.as_deref().unwrap_or("client"),
            row.model,
            env.clock.since(row.ts)
        )));
    }
    lines
}

fn recent_errors(account: &Account, env: &Env<'_>, width: usize) -> Vec<Line<'static>> {
    env.snapshot
        .log
        .iter()
        .rev()
        .filter(|row| row.account_id.as_ref() == Some(&account.id))
        .filter(|row| {
            row.status >= 400 && row.reason != "limit" && !row.is_capability_negotiation()
        })
        .take(3)
        .map(|row| {
            let when = env.clock.when(row.ts);
            let text = row.error.as_deref().unwrap_or("request failed");
            let room = width.saturating_sub(format::width(&when) + 4);
            Line::from(vec![
                Span::raw(format!("  {when}  ")),
                Span::styled(format::truncate(text, room), Style::new()),
            ])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::window_label;

    #[test]
    fn spells_out_reported_windows() {
        assert_eq!(window_label("5h"), "5 hours");
        assert_eq!(window_label("7d"), "7 days");
        assert_eq!(window_label("7d_fable"), "7 days fable");
        assert_eq!(window_label("1mo"), "1 month");
        assert_eq!(window_label("primary"), "primary");
    }
}
