//! Budgets and alerts. Every model call a session makes is recorded by local day, environment,
//! and model spec in `<data>/usage.json`, so windows survive restarts. Budgets from the user
//! config (`[budgets]`) count those records over daily, weekly, or monthly windows in local
//! time, alert once per threshold per window (`budgets.alert`), and, once used up, can make new
//! turns in their scope ask first or stop, and the same check runs before every model call and
//! subagent spawn ([`CallGate`], [`check`]), so a budget used up mid-turn stops the next call.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{Datelike, Days, Local, Months, NaiveDate, Weekday};
use imperium_config::{
    Budget, BudgetAction, BudgetScope, BudgetSettings, BudgetWindow, DEFAULT_THRESHOLDS, WeekStart,
};
use imperium_protocol::budgets as wire;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::state::DaemonState;

/// The source of calls that come through the OpenAI-compatible API server.
pub(crate) const SOURCE_API: &str = "api";
/// The source of the model calls of auto-fix wakes: a woken turn of a session, and the sessions
/// auto-fix starts. `github.autofix.budget_usd_per_day` counts them.
pub(crate) const SOURCE_AUTOFIX: &str = "autofix";

/// How many days of usage are kept.
const KEEP_DAYS: u64 = 400;
const DATE: &str = "%Y-%m-%d";

/// The id of the built-in limit on unattended agent work.
pub(crate) const UNATTENDED_DEFAULT: &str = "unattended-default";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One model call, as a budget counts it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallUsage {
    pub environment_id: Option<String>,
    /// The entry point the call came through when it was not a session's (`api`).
    pub source: Option<String>,
    /// `<endpoint>:<model>`.
    pub spec: String,
    /// The persistent agent whose session made the call, if any.
    pub agent_id: Option<String>,
    /// Whether nobody started the turn: an agent's own work.
    pub unattended: bool,
    /// Prompt plus completion tokens.
    pub tokens: u64,
    /// `None` when the model has no prices.
    pub cost_usd: Option<f64>,
    /// The currency of `cost_usd` when the Imperium Cloud gateway charged it (`AUD` or `USD`);
    /// `None` for a cost priced locally, which is in US dollars.
    pub currency: Option<String>,
}

/// Usage in one day for one environment and model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Row {
    /// Empty for sessions outside an environment.
    #[serde(default)]
    environment: String,
    /// Empty for a session's calls.
    #[serde(default)]
    source: String,
    spec: String,
    /// Empty for calls of no persistent agent (and for rows written by older releases).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    agent: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unattended: bool,
    tokens: u64,
    cost_usd: f64,
    /// The currency `cost_usd` is in: empty for US dollars priced locally, else the gateway's
    /// charge currency (`AUD` or `USD`). A budget aimed at the `imperium` endpoint counts in the
    /// account's currency.
    #[serde(default)]
    currency: String,
    calls: u64,
}

/// The thresholds a budget has alerted in its current window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Alerted {
    window_start: String,
    thresholds: Vec<u32>,
}

/// What `usage.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Ledger {
    /// Rows by local day (`YYYY-MM-DD`).
    #[serde(default)]
    days: BTreeMap<String, Vec<Row>>,
    /// By budget id.
    #[serde(default)]
    alerted: BTreeMap<String, Alerted>,
}

/// An alert to send: a budget crossed `threshold`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fired {
    pub budget: Budget,
    pub threshold: u32,
    pub share: f64,
    pub window_end: NaiveDate,
}

/// A used-up budget that stops or questions a new turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    pub budget: Budget,
    pub window_end: NaiveDate,
}

/// Where a budget stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    pub budget: Budget,
    pub window_start: NaiveDate,
    pub window_end: NaiveDate,
    pub tokens: u64,
    pub cost_usd: f64,
    pub share: f64,
    pub alerted: Vec<u32>,
}

/// The budgets, the usage ledger, and where the ledger is saved.
#[derive(Debug)]
pub struct BudgetBook {
    path: Option<PathBuf>,
    inner: Mutex<(BudgetSettings, Ledger)>,
    /// Calls that were admitted but have not been recorded yet, with what they are expected to
    /// use, so calls that arrive together cannot all pass a budget that has room for one.
    reserved: Mutex<Vec<Reserved>>,
    /// Sessions agents started on their own that the user has not written to.
    self_started: Mutex<std::collections::HashSet<String>>,
    /// Budgets from environments' own configuration files, by environment id: counted beside
    /// the user's, but not part of their settings (they are never saved).
    environment_limits: Mutex<BTreeMap<String, Vec<Budget>>>,
    next_reservation: std::sync::atomic::AtomicU64,
    /// Sessions whose calls count under a source (an entry point) for now, with how many
    /// holders tagged them: an auto-fix wake's turn, or a session auto-fix started.
    sources: Mutex<HashMap<String, (String, u32)>>,
}

/// What an admitted call is expected to use until it is recorded.
#[derive(Debug)]
struct Reserved {
    id: u64,
    environment: Option<String>,
    spec: String,
    source: Option<String>,
    agent: Option<String>,
    unattended: bool,
    tokens: u64,
    cost_usd: f64,
}

impl Reserved {
    fn origin(&self) -> Origin<'_> {
        Origin {
            environment: self.environment.as_deref(),
            spec: Some(&self.spec),
            source: self.source.as_deref(),
            agent: self.agent.as_deref(),
            unattended: self.unattended,
        }
    }
}

impl BudgetBook {
    /// Reads the ledger at `path` (an unreadable one starts empty, with a warning).
    pub fn load(path: PathBuf, settings: BudgetSettings) -> Self {
        let ledger = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(path = %path.display(), %error, "the usage ledger is unreadable; starting a new one");
                Ledger::default()
            }),
            Err(_) => Ledger::default(),
        };
        BudgetBook {
            path: Some(path),
            inner: Mutex::new((settings, ledger)),
            self_started: Mutex::default(),
            reserved: Mutex::new(Vec::new()),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
        }
    }

    /// Sets the budgets environment `id`'s own configuration file asks for (none removes
    /// them). They are counted with the user's: shown among the standings, alerting, and
    /// stopping the environment's sessions.
    pub fn set_environment_limits(&self, id: &str, limits: Vec<Budget>) {
        let mut all = lock(&self.environment_limits);
        if limits.is_empty() {
            all.remove(id);
        } else {
            all.insert(id.to_string(), limits);
        }
    }

    fn environment_budgets(&self) -> Vec<Budget> {
        lock(&self.environment_limits)
            .values()
            .flatten()
            .cloned()
            .collect()
    }

    /// Admits a call of `origin` expected to use `tokens` and `cost_usd`, unless a used-up
    /// budget that asks or blocks covers it. The check counts the calls admitted before and not
    /// yet recorded, and the call is entered among them atomically, so calls that arrive
    /// together cannot all pass a budget with room for one. Drop the reservation with
    /// [`BudgetBook::release`] once the call is recorded or abandoned.
    pub fn reserve(
        &self,
        today: NaiveDate,
        origin: Origin<'_>,
        tokens: u64,
        cost_usd: f64,
    ) -> Result<u64, Box<Stop>> {
        let mut reserved = lock(&self.reserved);
        let mut stop: Option<Stop> = None;
        for standing in self.standings(today) {
            let budget = &standing.budget;
            if budget.action == BudgetAction::Warn || !applies(budget, origin) {
                continue;
            }
            let (held_tokens, held_cost) = reserved
                .iter()
                .filter(|held| applies(budget, held.origin()))
                .fold((0u64, 0.0), |(t, c), held| {
                    (t.saturating_add(held.tokens), c + held.cost_usd)
                });
            let share = share(
                budget,
                standing.tokens.saturating_add(held_tokens),
                standing.cost_usd + held_cost,
            );
            if share < 1.0 {
                continue;
            }
            let stronger = match &stop {
                None => true,
                Some(current) => {
                    current.budget.action == BudgetAction::Ask
                        && budget.action == BudgetAction::Block
                }
            };
            if stronger {
                stop = Some(Stop {
                    budget: budget.clone(),
                    window_end: standing.window_end,
                });
            }
        }
        if let Some(stop) = stop {
            return Err(Box::new(stop));
        }
        let id = self
            .next_reservation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        reserved.push(Reserved {
            id,
            environment: origin.environment.map(str::to_string),
            spec: origin.spec.unwrap_or_default().to_string(),
            source: origin.source.map(str::to_string),
            agent: origin.agent.map(str::to_string),
            unattended: origin.unattended,
            tokens,
            cost_usd,
        });
        Ok(id)
    }

    /// Forgets a reservation made by [`BudgetBook::reserve`].
    pub fn release(&self, id: u64) {
        lock(&self.reserved).retain(|held| held.id != id);
    }

    /// Counts `session_id`'s model calls under `source` from now on, until as many
    /// [`BudgetBook::untag_session`] calls as tags were made.
    pub fn tag_session(&self, session_id: &str, source: &str) {
        let mut sources = lock(&self.sources);
        let entry = sources
            .entry(session_id.to_string())
            .or_insert_with(|| (source.to_string(), 0));
        entry.0 = source.to_string();
        entry.1 += 1;
    }

    /// Drops one tag of [`BudgetBook::tag_session`].
    pub fn untag_session(&self, session_id: &str) {
        let mut sources = lock(&self.sources);
        if let Some(entry) = sources.get_mut(session_id) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                sources.remove(session_id);
            }
        }
    }

    /// Drops every tag of [`BudgetBook::tag_session`]: the run that made them is over, and
    /// another run of the session starts.
    pub fn clear_source(&self, session_id: &str) {
        lock(&self.sources).remove(session_id);
    }

    /// The source `session_id`'s calls count under now, if any.
    pub fn source_of(&self, session_id: &str) -> Option<String> {
        lock(&self.sources)
            .get(session_id)
            .map(|(source, _)| source.clone())
    }

    /// What calls from `source` cost today (local time), in US dollars.
    pub fn spent_today(&self, today: NaiveDate, source: &str) -> f64 {
        let scope = Budget {
            scope: BudgetScope::Source,
            target: source.to_string(),
            window: BudgetWindow::Daily,
            ..Budget::default()
        };
        let (days, ..) = self.usage(today, 1, Some(&scope));
        days.iter().map(|day| day.cost_usd).sum()
    }

    pub fn settings(&self) -> BudgetSettings {
        lock(&self.inner).0.clone()
    }

    pub fn set_settings(&self, settings: BudgetSettings) {
        let extra = self.environment_budgets();
        let mut inner = lock(&self.inner);
        // Forget alerts of budgets that are gone.
        let ids: Vec<&str> = settings
            .limits
            .iter()
            .chain(extra.iter())
            .map(|b| b.id.as_str())
            .collect();
        inner.1.alerted.retain(|id, _| ids.contains(&id.as_str()));
        inner.0 = settings;
        self.save(&inner.1);
    }

    /// Adds a call on `today` and returns the alerts it sets off.
    pub fn record(&self, today: NaiveDate, call: &CallUsage) -> Vec<Fired> {
        let extra = self.environment_budgets();
        let mut inner = lock(&self.inner);
        let (settings, ledger) = &mut *inner;
        let environment = call.environment_id.clone().unwrap_or_default();
        let source = call.source.clone().unwrap_or_default();
        let agent = call.agent_id.clone().unwrap_or_default();
        let rows = ledger.days.entry(day(today)).or_default();
        let index = match rows.iter().position(|row| {
            row.environment == environment
                && row.source == source
                && row.spec == call.spec
                && row.agent == agent
                && row.unattended == call.unattended
        }) {
            Some(index) => index,
            None => {
                rows.push(Row {
                    environment,
                    source,
                    spec: call.spec.clone(),
                    agent,
                    unattended: call.unattended,
                    ..Row::default()
                });
                rows.len() - 1
            }
        };
        let row = &mut rows[index];
        row.tokens = row.tokens.saturating_add(call.tokens);
        row.cost_usd += call.cost_usd.unwrap_or(0.0).max(0.0);
        if let Some(currency) = &call.currency {
            row.currency.clone_from(currency);
        }
        row.calls += 1;
        if let Some(oldest) = today.checked_sub_days(Days::new(KEEP_DAYS)) {
            let oldest = day(oldest);
            ledger.days.retain(|date, _| *date >= oldest);
        }

        let mut fired = Vec::new();
        for budget in settings.limits.iter().chain(extra.iter()) {
            let origin = Origin {
                environment: call.environment_id.as_deref(),
                spec: Some(&call.spec),
                source: call.source.as_deref(),
                agent: call.agent_id.as_deref(),
                unattended: call.unattended,
            };
            if !applies(budget, origin) {
                continue;
            }
            let (start, end) = window(budget.window, today, settings);
            let (tokens, cost) = used(ledger, budget, start, end);
            let share = share(budget, tokens, cost);
            let alerted = ledger.alerted.entry(budget.id.clone()).or_default();
            if alerted.window_start != day(start) {
                *alerted = Alerted {
                    window_start: day(start),
                    thresholds: Vec::new(),
                };
            }
            let crossed: Vec<u32> = thresholds(budget, settings)
                .into_iter()
                .filter(|t| share * 100.0 >= f64::from(*t) && !alerted.thresholds.contains(t))
                .collect();
            // One alert per call, for the highest threshold crossed; the others count as sent.
            if let Some(highest) = crossed.iter().max().copied() {
                alerted.thresholds.extend(crossed);
                alerted.thresholds.sort_unstable();
                fired.push(Fired {
                    budget: budget.clone(),
                    threshold: highest,
                    share,
                    window_end: end,
                });
            }
        }
        self.save(ledger);
        fired
    }

    /// Every budget's standing on `today`.
    pub fn standings(&self, today: NaiveDate) -> Vec<Standing> {
        let extra = self.environment_budgets();
        let inner = lock(&self.inner);
        let (settings, ledger) = &*inner;
        settings
            .limits
            .iter()
            .chain(extra.iter())
            .map(|budget| {
                let (start, end) = window(budget.window, today, settings);
                let (tokens, cost) = used(ledger, budget, start, end);
                let alerted = ledger
                    .alerted
                    .get(&budget.id)
                    .filter(|alerted| alerted.window_start == day(start))
                    .map(|alerted| alerted.thresholds.clone())
                    .unwrap_or_default();
                Standing {
                    budget: budget.clone(),
                    window_start: start,
                    window_end: end,
                    tokens,
                    cost_usd: cost,
                    share: share(budget, tokens, cost),
                    alerted,
                }
            })
            .collect()
    }

    /// Every used-up budget over a call from `origin` whose action is not `warn`, in
    /// configuration order.
    pub fn stops(&self, today: NaiveDate, origin: Origin<'_>) -> Vec<Stop> {
        self.standings(today)
            .into_iter()
            .filter(|standing| {
                standing.budget.action != BudgetAction::Warn
                    && standing.share >= 1.0
                    && applies(&standing.budget, origin)
            })
            .map(|standing| Stop {
                budget: standing.budget,
                window_end: standing.window_end,
            })
            .collect()
    }

    /// The room left in the cost limits of the budgets over a call from `origin` that block,
    /// the smallest of them; `None` when none has a cost limit. A budget that asks or warns is
    /// left out: the person can approve going past an ask budget (and may already have), so it
    /// is no ceiling, and calls in flight are not counted.
    pub fn remaining_cost_usd(&self, today: NaiveDate, origin: Origin<'_>) -> Option<f64> {
        self.standings(today)
            .into_iter()
            .filter(|standing| {
                standing.budget.action == BudgetAction::Block && applies(&standing.budget, origin)
            })
            .filter_map(|standing| {
                let limit = standing.budget.cost_usd.filter(|limit| *limit > 0.0)?;
                Some((limit - standing.cost_usd).max(0.0))
            })
            .reduce(f64::min)
    }

    /// The default daily limit on an agent's unattended work on hosted models, when it is used
    /// up; `None` for any other call, and for an agent the user gave a budget of its own.
    pub fn unattended_stop(&self, today: NaiveDate, origin: Origin<'_>) -> Option<Stop> {
        let agent = origin.agent.filter(|_| origin.unattended)?;
        let hosted = |spec: &str| !imperium_config::is_local_endpoint(endpoint(spec));
        if !origin.spec.is_some_and(hosted) {
            return None;
        }
        let own =
            |budget: &Budget| budget.scope == BudgetScope::Agent && budget.target.trim() == agent;
        if self.environment_budgets().iter().any(own) {
            return None;
        }
        let inner = lock(&self.inner);
        let (settings, ledger) = &*inner;
        if settings.limits.iter().any(own) {
            return None;
        }
        let (mut tokens, mut cost) = (0u64, 0.0);
        for row in ledger.days.get(&day(today)).into_iter().flatten() {
            if row.agent == agent && row.unattended && hosted(&row.spec) {
                tokens = tokens.saturating_add(row.tokens);
                cost += row.cost_usd;
            }
        }
        // 0 turns a limit off.
        let token_limit = Some(settings.unattended_daily_tokens).filter(|limit| *limit > 0);
        let cost_limit = Some(settings.unattended_daily_cost_usd).filter(|limit| *limit > 0.0);
        let reached = token_limit.is_some_and(|limit| tokens >= limit)
            || cost_limit.is_some_and(|limit| cost >= limit);
        reached.then(|| Stop {
            budget: Budget {
                id: UNATTENDED_DEFAULT.to_string(),
                name: "The daily limit for an agent's unattended work".to_string(),
                scope: BudgetScope::Agent,
                target: agent.to_string(),
                window: BudgetWindow::Daily,
                tokens: token_limit,
                cost_usd: cost_limit,
                action: BudgetAction::Block,
                ..Budget::default()
            },
            window_end: today.succ_opt().unwrap_or(today),
        })
    }

    /// Marks a session an agent started on its own: its turns are unattended until the user
    /// writes to it.
    pub fn mark_self_started(&self, session_id: &str) {
        lock(&self.self_started).insert(session_id.to_string());
    }

    /// The user wrote to the session.
    pub fn user_took(&self, session_id: &str) {
        lock(&self.self_started).remove(session_id);
    }

    pub fn is_self_started(&self, session_id: &str) -> bool {
        lock(&self.self_started).contains(session_id)
    }

    /// The used-up budget, among those over a call from `origin`, that has the strongest action
    /// (block over ask); `None` when new turns may start.
    pub fn gate(&self, today: NaiveDate, origin: Origin<'_>) -> Option<Stop> {
        let mut stops = self.stops(today, origin);
        let at = stops
            .iter()
            .position(|stop| stop.budget.action == BudgetAction::Block)
            .unwrap_or(0);
        (!stops.is_empty()).then(|| stops.swap_remove(at))
    }

    /// Usage over the `days` days up to `today`, limited to `budget`'s scope when given:
    /// `(by day, by environment, by endpoint, by model)` as `(key, tokens, cost, calls)`.
    #[allow(clippy::type_complexity)]
    pub fn usage(
        &self,
        today: NaiveDate,
        days: u32,
        budget: Option<&Budget>,
    ) -> (Vec<Total>, Vec<Total>, Vec<Total>, Vec<Total>) {
        let inner = lock(&self.inner);
        let ledger = &inner.1;
        let first = today
            .checked_sub_days(Days::new(u64::from(days.max(1) - 1)))
            .unwrap_or(today);
        let mut by_day = Vec::new();
        let mut environments: HashMap<String, Total> = HashMap::new();
        let mut endpoints: HashMap<String, Total> = HashMap::new();
        let mut models: HashMap<String, Total> = HashMap::new();
        let mut date = first;
        while date <= today {
            let mut total = Total::new(day(date));
            for row in ledger.days.get(&day(date)).into_iter().flatten() {
                if let Some(budget) = budget
                    && !applies(budget, row.origin())
                {
                    continue;
                }
                total.add(row);
                if !row.environment.is_empty() {
                    environments
                        .entry(row.environment.clone())
                        .or_insert_with(|| Total::new(row.environment.clone()))
                        .add(row);
                }
                let endpoint = endpoint(&row.spec).to_string();
                endpoints
                    .entry(endpoint.clone())
                    .or_insert_with(|| Total::new(endpoint))
                    .add(row);
                models
                    .entry(row.spec.clone())
                    .or_insert_with(|| Total::new(row.spec.clone()))
                    .add(row);
            }
            by_day.push(total);
            date = date.succ_opt().unwrap_or(today + Days::new(1));
        }
        (
            by_day,
            ranked(environments),
            ranked(endpoints),
            ranked(models),
        )
    }

    /// The usage of each persistent agent over the `days` days up to `today`, limited to
    /// `budget`'s scope when given; `key` is the agent's id.
    pub fn usage_by_agent(
        &self,
        today: NaiveDate,
        days: u32,
        budget: Option<&Budget>,
    ) -> Vec<Total> {
        let inner = lock(&self.inner);
        let first = today
            .checked_sub_days(Days::new(u64::from(days.max(1) - 1)))
            .unwrap_or(today);
        let mut agents: HashMap<String, Total> = HashMap::new();
        for (_, rows) in inner.1.days.range(day(first)..=day(today)) {
            for row in rows {
                if row.agent.is_empty() || budget.is_some_and(|b| !applies(b, row.origin())) {
                    continue;
                }
                agents
                    .entry(row.agent.clone())
                    .or_insert_with(|| Total::new(row.agent.clone()))
                    .add(row);
            }
        }
        ranked(agents)
    }

    fn save(&self, ledger: &Ledger) {
        let Some(path) = &self.path else { return };
        let text = match serde_json::to_string(ledger) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, "could not serialise the usage ledger");
                return;
            }
        };
        let temporary = path.with_extension("json.tmp");
        let written = imperium_api::fs::replace_file(path, &temporary, text);
        if let Err(error) = written {
            tracing::warn!(path = %path.display(), %error, "could not save the usage ledger");
        }
    }
}

/// Tokens, cost, and calls for one key.
#[derive(Debug, Clone, PartialEq)]
pub struct Total {
    pub key: String,
    pub tokens: u64,
    pub cost_usd: f64,
    pub calls: u64,
}

impl Total {
    fn new(key: String) -> Self {
        Total {
            key,
            tokens: 0,
            cost_usd: 0.0,
            calls: 0,
        }
    }

    fn add(&mut self, row: &Row) {
        self.tokens = self.tokens.saturating_add(row.tokens);
        self.cost_usd += row.cost_usd;
        self.calls += row.calls;
    }
}

fn ranked(totals: HashMap<String, Total>) -> Vec<Total> {
    let mut totals: Vec<Total> = totals.into_values().collect();
    totals.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then(b.tokens.cmp(&a.tokens))
            .then(a.key.cmp(&b.key))
    });
    totals
}

fn day(date: NaiveDate) -> String {
    date.format(DATE).to_string()
}

fn endpoint(spec: &str) -> &str {
    spec.split_once(':').map_or(spec, |(endpoint, _)| endpoint)
}

/// Where a model call, or a session about to make them, comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Origin<'a> {
    /// The environment of the session.
    pub environment: Option<&'a str>,
    /// The model it calls, `<endpoint>:<model>`.
    pub spec: Option<&'a str>,
    /// The entry point, for calls that are not a session's (`api`).
    pub source: Option<&'a str>,
    /// The persistent agent the session belongs to.
    pub agent: Option<&'a str>,
    /// Whether nobody started the turn.
    pub unattended: bool,
}

impl Row {
    fn origin(&self) -> Origin<'_> {
        Origin {
            environment: Some(self.environment.as_str()).filter(|e| !e.is_empty()),
            spec: Some(&self.spec),
            source: Some(self.source.as_str()).filter(|s| !s.is_empty()),
            agent: Some(self.agent.as_str()).filter(|a| !a.is_empty()),
            unattended: self.unattended,
        }
    }
}

/// Whether a budget counts a call (or covers a session) from `origin`.
fn applies(budget: &Budget, origin: Origin<'_>) -> bool {
    let target = budget.target.trim();
    match budget.scope {
        BudgetScope::Global => true,
        BudgetScope::Environment => origin.environment == Some(target),
        BudgetScope::Endpoint => origin.spec.is_some_and(|spec| endpoint(spec) == target),
        BudgetScope::Model => origin.spec == Some(target),
        BudgetScope::Source => origin.source == Some(target),
        BudgetScope::Agent => origin.agent == Some(target),
    }
}

fn thresholds(budget: &Budget, settings: &BudgetSettings) -> Vec<u32> {
    let mut list = budget
        .thresholds
        .clone()
        .unwrap_or_else(|| settings.thresholds.clone());
    if list.is_empty() {
        list = DEFAULT_THRESHOLDS.to_vec();
    }
    list.sort_unstable();
    list.dedup();
    list
}

/// Tokens and cost a budget counts in `[start, end)`.
fn used(ledger: &Ledger, budget: &Budget, start: NaiveDate, end: NaiveDate) -> (u64, f64) {
    let (start, end) = (day(start), day(end));
    let mut tokens = 0u64;
    let mut cost = 0.0;
    for (_, rows) in ledger.days.range(start..end) {
        for row in rows {
            if applies(budget, row.origin()) {
                tokens = tokens.saturating_add(row.tokens);
                cost += row.cost_usd;
            }
        }
    }
    (tokens, cost)
}

/// How far along a budget is: the larger of its token and cost shares.
fn share(budget: &Budget, tokens: u64, cost: f64) -> f64 {
    let by_tokens = budget
        .tokens
        .filter(|limit| *limit > 0)
        .map_or(0.0, |limit| tokens as f64 / limit as f64);
    let by_cost = budget
        .cost_usd
        .filter(|limit| *limit > 0.0)
        .map_or(0.0, |limit| cost / limit);
    by_tokens.max(by_cost)
}

fn weekday(start: WeekStart) -> Weekday {
    match start {
        WeekStart::Monday => Weekday::Mon,
        WeekStart::Tuesday => Weekday::Tue,
        WeekStart::Wednesday => Weekday::Wed,
        WeekStart::Thursday => Weekday::Thu,
        WeekStart::Friday => Weekday::Fri,
        WeekStart::Saturday => Weekday::Sat,
        WeekStart::Sunday => Weekday::Sun,
    }
}

/// The window holding `today`: its first day and the day after its last.
pub(crate) fn window(
    kind: BudgetWindow,
    today: NaiveDate,
    settings: &BudgetSettings,
) -> (NaiveDate, NaiveDate) {
    match kind {
        BudgetWindow::Daily => (today, today + Days::new(1)),
        BudgetWindow::Weekly => {
            let back = (today.weekday().num_days_from_monday() + 7
                - weekday(settings.week_start).num_days_from_monday())
                % 7;
            let start = today - Days::new(u64::from(back));
            (start, start + Days::new(7))
        }
        BudgetWindow::Monthly => {
            let reset = settings.month_start_day.clamp(1, 28);
            let this_month = today.with_day(reset).unwrap_or(today);
            let start = if today.day() >= reset {
                this_month
            } else {
                this_month - Months::new(1)
            };
            (start, start + Months::new(1))
        }
    }
}

// ---- the daemon side ----

/// Records a session's model calls and sends the alerts they set off.
pub(crate) fn watch_session(
    state: &Arc<DaemonState>,
    session_id: String,
    environment_id: Option<String>,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let daemon = Arc::downgrade(state);
    // Booking writes the ledger to disk. It has a task and a queue of its own, so a slow write
    // never makes the listener fall behind the session's events and lose a call.
    let (calls, mut booked) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if matches!(event.event, SessionEvent::ModelCallCompleted { .. })
                        && calls.send(event).is_err()
                    {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    tokio::spawn(async move {
        while let Some(event) = booked.recv().await {
            let SessionEvent::ModelCallCompleted {
                model,
                usage,
                cost_usd,
                cost_currency,
                ..
            } = event.event
            else {
                continue;
            };
            let Some(state) = daemon.upgrade() else {
                return;
            };
            // A wake's turn, or a session auto-fix started, counts under its source too.
            let (agent_id, unattended) = bound(&state, &session_id);
            let call = CallUsage {
                agent_id,
                unattended,
                environment_id: environment_id.clone(),
                source: state.budgets().source_of(&session_id),
                spec: model,
                tokens: usage.prompt_tokens.saturating_add(usage.completion_tokens),
                cost_usd,
                currency: cost_currency,
            };
            record(&state, &call, Some(&session_id));
        }
    });
}

/// Refuses work done in other sessions on behalf of `session_id` when a budget of that session
/// (its agent's, the day's, its scheduled run's) would stop its own call to `spec`, or would
/// still have to ask.
pub(crate) fn may_spend(
    state: &Arc<DaemonState>,
    session_id: &str,
    spec: &str,
) -> Result<(), String> {
    let gate = CallGate::new(Arc::downgrade(state), session_id.to_string());
    match imperium_engine::BudgetGate::check(&gate, spec) {
        imperium_engine::BudgetVerdict::Go => Ok(()),
        imperium_engine::BudgetVerdict::Blocked(message)
        | imperium_engine::BudgetVerdict::Ask { message, .. } => Err(message),
    }
}

/// Books what such work used as `session_id`'s own.
pub(crate) fn record_for(
    state: &DaemonState,
    session_id: &str,
    spec: &str,
    tokens: u64,
    cost_usd: Option<f64>,
) {
    if let Some(scheduler) = state.scheduler() {
        scheduler.spend(session_id, tokens, cost_usd.unwrap_or(0.0));
    }
    let (agent_id, unattended) = bound(state, session_id);
    let environment_id = state
        .session(session_id)
        .and_then(|session| state.summary(&session).environment_id);
    let call = CallUsage {
        agent_id,
        unattended,
        environment_id,
        source: state.budgets().source_of(session_id),
        spec: spec.to_string(),
        tokens,
        cost_usd,
        currency: None,
    };
    record(state, &call, Some(session_id));
}

/// Records a call today, sends its alerts, and tells clients the new standings.
pub(crate) fn record(state: &DaemonState, call: &CallUsage, session_id: Option<&str>) {
    let today = Local::now().date_naive();
    let fired = state.budgets().record(today, call);
    for alert in fired {
        let label = label(state, &alert.budget);
        let message = alert_message(&label, &alert);
        tracing::info!(budget = %alert.budget.id, threshold = alert.threshold, "budget alert");
        state.announce(
            wire::BUDGETS_ALERT,
            wire::BudgetAlert {
                budget_id: alert.budget.id.clone(),
                label,
                threshold: alert.threshold,
                share: alert.share,
                action: action_to_wire(alert.budget.action),
                window_end: day(alert.window_end),
                message,
                session_id: session_id.map(str::to_string),
            },
        );
    }
    if !state.budgets().settings().limits.is_empty() {
        state.announce(wire::BUDGETS_CHANGED, result(state));
    }
}

fn alert_message(label: &str, alert: &Fired) -> String {
    let percent = (alert.share * 100.0).round();
    let reset = day(alert.window_end);
    if alert.share >= 1.0 {
        let then = match alert.budget.action {
            BudgetAction::Warn => "",
            BudgetAction::Ask => " New turns and model calls ask first.",
            BudgetAction::Block => " New turns and model calls are blocked.",
        };
        format!("{label} is used up ({percent}%) until {reset}.{then}")
    } else {
        format!(
            "{label} is at {percent}% (alert at {}%); it resets on {reset}.",
            alert.threshold
        )
    }
}

/// A readable name for a budget: its own, else its scope and window.
fn label(state: &DaemonState, budget: &Budget) -> String {
    if !budget.name.trim().is_empty() {
        return budget.name.trim().to_string();
    }
    let window = match budget.window {
        BudgetWindow::Daily => "daily",
        BudgetWindow::Weekly => "weekly",
        BudgetWindow::Monthly => "monthly",
    };
    let scope = match budget.scope {
        BudgetScope::Global => "All usage".to_string(),
        BudgetScope::Environment => state
            .environments()
            .find(&budget.target)
            .map_or_else(|_| budget.target.clone(), |env| env.name),
        BudgetScope::Endpoint | BudgetScope::Model | BudgetScope::Agent => budget.target.clone(),
        BudgetScope::Source if budget.target == SOURCE_API => "API calls".to_string(),
        BudgetScope::Source if budget.target == SOURCE_AUTOFIX => "Auto-fix wakes".to_string(),
        BudgetScope::Source => budget.target.clone(),
    };
    format!("{scope}, {window}")
}

fn environment_label(state: &DaemonState, id: &str) -> String {
    state
        .environments()
        .find(id)
        .map_or_else(|_| id.to_string(), |env| env.name)
}

/// The budgets and their standings, for `budgets.get` and `budgets.changed`.
pub(crate) fn result(state: &DaemonState) -> wire::BudgetsResult {
    let book = state.budgets();
    let today = Local::now().date_naive();
    wire::BudgetsResult {
        settings: settings_to_wire(&book.settings()),
        status: book
            .standings(today)
            .into_iter()
            .map(|standing| wire::BudgetStatus {
                label: label(state, &standing.budget),
                window_start: day(standing.window_start),
                window_end: day(standing.window_end),
                tokens_used: standing.tokens,
                cost_usd_used: standing.cost_usd,
                share: standing.share,
                alerted: standing.alerted,
                exceeded: standing.share >= 1.0,
                budget: budget_to_wire(&standing.budget),
            })
            .collect(),
    }
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// `budgets.get`.
pub(crate) fn get(state: &DaemonState) -> Result<wire::BudgetsResult, ErrorObject> {
    Ok(result(state))
}

/// `budgets.set`: gives new budgets ids, saves them, and applies them at once.
pub(crate) fn set(
    state: &DaemonState,
    params: wire::BudgetSettings,
) -> Result<wire::BudgetsResult, ErrorObject> {
    let mut settings = settings_from_wire(&params);
    for index in 0..settings.limits.len() {
        if settings.limits[index].id.trim().is_empty() {
            settings.limits[index].id = new_id(&settings.limits);
        }
    }
    // The draft a client sends back holds the team's limits too; those are not the user's.
    let own = imperium_config::load(state.paths(), None, std::env::vars())
        .and_then(|config| config.settings())
        .map_err(|error| invalid(error.to_string()))?;
    let mut under_team = own.clone();
    let team: Vec<Budget> =
        imperium_config::apply_team_file(state.paths().config_dir(), &mut under_team)
            .map(|(_, outcome)| {
                under_team
                    .budgets
                    .limits
                    .iter()
                    .filter(|limit| {
                        outcome
                            .applied
                            .iter()
                            .any(|(unit, id)| *unit == "budgets.limits" && *id == limit.id)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
    drop_team_limits(&mut settings.limits, &own.budgets.limits, &team);
    let saved = imperium_config::save_budgets(state.paths(), &settings, std::env::vars())
        .map_err(|error| invalid(error.to_string()))?;
    // What the files now hold, under the team layer.
    let mut live = (*state.settings()).clone();
    live.budgets = saved.clone();
    imperium_config::apply_team_file(state.paths().config_dir(), &mut live);
    state.budgets().set_settings(live.budgets);
    tracing::info!(budgets = saved.limits.len(), "a client changed the budgets");
    let result = result(state);
    state.announce(wire::BUDGETS_CHANGED, result.clone());
    Ok(result)
}

/// Takes each limit that is the team's out of `limits`: the user's own limit of that id takes
/// its place, if there is one. A limit the user changed is theirs.
fn drop_team_limits(limits: &mut Vec<Budget>, own: &[Budget], team: &[Budget]) {
    *limits = std::mem::take(limits)
        .into_iter()
        .filter_map(|limit| {
            if team.contains(&limit) {
                own.iter().find(|mine| mine.id == limit.id).cloned()
            } else {
                Some(limit)
            }
        })
        .collect();
}

fn new_id(limits: &[Budget]) -> String {
    (1..)
        .map(|n| format!("budget-{n}"))
        .find(|id| !limits.iter().any(|budget| budget.id == *id))
        .unwrap_or_default()
}

/// `budgets.usage`.
pub(crate) fn usage(
    state: &DaemonState,
    params: wire::BudgetsUsageParams,
) -> Result<wire::UsageReport, ErrorObject> {
    let days = params.days.unwrap_or(30).clamp(1, 400);
    let book = state.budgets();
    let budget = match &params.budget_id {
        Some(id) => Some(
            book.settings()
                .limits
                .into_iter()
                .find(|budget| budget.id == *id)
                .ok_or_else(|| invalid(format!("no budget {id:?}")))?,
        ),
        None => None,
    };
    let (by_day, environments, endpoints, models) =
        book.usage(Local::now().date_naive(), days, budget.as_ref());
    let amount = |total: Total, label: String| wire::UsageAmount {
        label,
        key: total.key,
        tokens: total.tokens,
        cost_usd: total.cost_usd,
        calls: total.calls,
    };
    Ok(wire::UsageReport {
        days: by_day
            .into_iter()
            .map(|t| {
                let key = t.key.clone();
                amount(t, key)
            })
            .collect(),
        environments: environments
            .into_iter()
            .map(|t| {
                let name = environment_label(state, &t.key);
                amount(t, name)
            })
            .collect(),
        endpoints: endpoints
            .into_iter()
            .map(|t| {
                let key = t.key.clone();
                amount(t, key)
            })
            .collect(),
        models: models
            .into_iter()
            .map(|t| {
                let key = t.key.clone();
                amount(t, key)
            })
            .collect(),
        agents: book
            .usage_by_agent(Local::now().date_naive(), days, budget.as_ref())
            .into_iter()
            .map(|t| {
                let name = state
                    .environments()
                    .find_agent_anywhere(&t.key)
                    .map_or_else(|| t.key.clone(), |(_, agent)| agent.name);
                amount(t, name)
            })
            .collect(),
    })
}

/// The `-32008` error for a turn a used-up budget stops, unless every budget that stops it
/// only asks and was confirmed. An approval is remembered for the session's later model calls
/// ([`CallGate`]).
pub(crate) fn check(
    state: &DaemonState,
    session_id: &str,
    confirmed: bool,
) -> Result<(), ErrorObject> {
    let Some(session) = state.session(session_id) else {
        return Ok(());
    };
    let summary = state.summary(&session);
    let stops = stops_for(
        state,
        summary.environment_id.as_deref(),
        summary.model.as_deref(),
    );
    match verdict(&stops, confirmed) {
        Some(stop) => Err(stop_error(state, stop)),
        None => {
            if confirmed {
                for stop in &stops {
                    state.confirm_budget(&confirm_key(session_id, stop));
                }
            }
            Ok(())
        }
    }
}

/// The stop that refuses a session's turn: any budget that blocks, else (unless `confirmed`,
/// which covers every budget that asks) the first that asks.
fn verdict(stops: &[Stop], confirmed: bool) -> Option<&Stop> {
    stops
        .iter()
        .find(|stop| stop.budget.action == BudgetAction::Block)
        .or_else(|| stops.first().filter(|_| !confirmed))
}

/// The persistent agent a session's calls count for, and whether nobody started its turn.
fn bound(state: &DaemonState, session_id: &str) -> (Option<String>, bool) {
    let Some(agent_id) = state.bound_agent(session_id) else {
        return (None, false);
    };
    let unattended = state
        .session(session_id)
        .is_some_and(|session| !session.turn_priority().is_user())
        || state.budgets().is_self_started(session_id)
        || (state.initiative().is_initiative_session(session_id)
            && crate::initiative::initiative_turn(state, &agent_id));
    (Some(agent_id), unattended)
}

/// Pauses an agent that used up a limit of its own and tells the user, once: a paused agent
/// is left as it is.
fn pause_over_budget(state: &Arc<DaemonState>, agent_id: Option<&str>, limit: &str) {
    let Some((env, agent)) = agent_id.and_then(|id| state.environments().find_agent_anywhere(id))
    else {
        return;
    };
    if crate::agent_store::is_paused(state.data_dir(), &agent.id) {
        return;
    }
    let reason = format!("stopped by a budget: {limit}");
    if let Err(error) = crate::project_agent::pause_agent_for(state, &env.id, &agent.id, &reason) {
        tracing::warn!(agent = %agent.id, %error, "could not pause an agent over its budget");
        return;
    }
    crate::initiative::notice(
        state,
        &env,
        &agent,
        imperium_protocol::initiative::NoticeKind::Budget,
        format!("{} is paused", agent.name),
        reason,
        agent.session_id.clone(),
    );
}

/// The used-up budgets that stop a session's call to `model` (a catalog id or a spec) in
/// `environment`. Budgets scoped to an entry point such as the API do not apply.
pub(crate) fn stops_for(
    state: &DaemonState,
    environment: Option<&str>,
    model: Option<&str>,
) -> Vec<Stop> {
    let spec = model.map(|model| resolve_spec(state, model));
    state.budgets().stops(
        state.budget_today(),
        Origin {
            environment,
            spec: spec.as_deref(),
            source: None,
            ..Default::default()
        },
    )
}

fn confirm_key(session_id: &str, stop: &Stop) -> String {
    format!("{session_id}|{}|{}", stop.budget.id, stop.window_end)
}

/// A session's gate on its model calls and subagent spawns: a budget used up mid-turn stops
/// the next call, not only the next turn.
#[derive(Debug)]
pub struct CallGate {
    state: std::sync::Weak<DaemonState>,
    session_id: String,
}

impl CallGate {
    pub fn new(state: std::sync::Weak<DaemonState>, session_id: String) -> Self {
        Self { state, session_id }
    }
}

impl imperium_engine::BudgetGate for CallGate {
    fn check(&self, spec: &str) -> imperium_engine::BudgetVerdict {
        use imperium_engine::BudgetVerdict;
        let Some(state) = self.state.upgrade() else {
            return BudgetVerdict::Go;
        };
        if state
            .scheduler()
            .is_some_and(|scheduler| scheduler.over_budget(&self.session_id))
        {
            return BudgetVerdict::Blocked("this scheduled run has spent its budget".into());
        }
        let environment = state
            .session(&self.session_id)
            .and_then(|session| state.summary(&session).environment_id);
        let spec = (!spec.is_empty()).then_some(spec);
        let (agent_id, unattended) = bound(&state, &self.session_id);
        let resolved = spec.map(|spec| resolve_spec(&state, spec));
        let origin = Origin {
            environment: environment.as_deref(),
            spec: resolved.as_deref(),
            source: None,
            agent: agent_id.as_deref(),
            unattended,
        };
        let today = state.budget_today();
        let mut stops = state.budgets().stops(today, origin);
        stops.extend(state.budgets().unattended_stop(today, origin));
        if let Some(stop) = stops.iter().find(|stop| {
            stop.budget.scope == BudgetScope::Agent && stop.budget.action == BudgetAction::Block
        }) {
            pause_over_budget(&state, agent_id.as_deref(), &label(&state, &stop.budget));
        }
        // Block wins; otherwise the first budget that asks and was not approved yet.
        if let Some(stop) = stops
            .iter()
            .find(|stop| stop.budget.action == BudgetAction::Block)
        {
            return BudgetVerdict::Blocked(stop_error(&state, stop).message);
        }
        for stop in &stops {
            let key = confirm_key(&self.session_id, stop);
            if !state.budget_confirmed(&key) {
                let message = stop_error(&state, stop).message;
                return BudgetVerdict::Ask { message, key };
            }
        }
        BudgetVerdict::Go
    }

    fn used(&self, tokens: u64, cost_usd: f64) {
        if let Some(state) = self.state.upgrade()
            && let Some(scheduler) = state.scheduler()
        {
            scheduler.spend(&self.session_id, tokens, cost_usd);
        }
    }

    fn confirm(&self, key: &str) {
        if let Some(state) = self.state.upgrade() {
            state.confirm_budget(key);
        }
    }

    fn reserve(
        &self,
        spec: &str,
        prompt_tokens: u64,
        max_tokens: Option<u32>,
    ) -> Result<imperium_engine::Reservation, String> {
        let Some(state) = self.state.upgrade() else {
            return Err("the daemon is stopping".to_string());
        };
        crate::cloud::caps::reserve(&state, &self.session_id, spec, prompt_tokens, max_tokens)
    }

    fn release(&self, hold: u64, charged_micro: Option<i64>) {
        if let Some(state) = self.state.upgrade() {
            crate::cloud::caps::release(&state, hold, charged_micro);
        }
    }

    fn record_charge(&self, spec: &str, cost: Option<f64>, currency: Option<&str>) -> bool {
        let Some(state) = self.state.upgrade() else {
            return false;
        };
        let environment_id = state
            .session(&self.session_id)
            .and_then(|session| state.summary(&session).environment_id);
        let (agent_id, unattended) = bound(&state, &self.session_id);
        let call = CallUsage {
            agent_id,
            unattended,
            environment_id,
            source: state.budgets().source_of(&self.session_id),
            spec: spec.to_string(),
            tokens: 0,
            cost_usd: cost,
            currency: currency.map(str::to_string),
        };
        record(&state, &call, Some(&self.session_id));
        true
    }

    fn remaining_usd(&self, spec: &str) -> Option<f64> {
        let state = self.state.upgrade()?;
        let environment = state
            .session(&self.session_id)
            .and_then(|session| state.summary(&session).environment_id);
        let spec = (!spec.is_empty()).then(|| resolve_spec(&state, spec));
        let (agent, unattended) = bound(&state, &self.session_id);
        state.budgets().remaining_cost_usd(
            state.budget_today(),
            Origin {
                environment: environment.as_deref(),
                spec: spec.as_deref(),
                source: None,
                agent: agent.as_deref(),
                unattended,
            },
        )
    }
}

/// An admitted API call's claim on the budgets: what it is expected to use counts against them,
/// for calls that arrive meanwhile, until it is dropped (when the call has been recorded or
/// abandoned).
#[derive(Debug)]
pub(crate) struct ApiReservation {
    state: Arc<DaemonState>,
    id: u64,
}

impl Drop for ApiReservation {
    fn drop(&mut self) {
        self.state.budgets().release(self.id);
    }
}

/// Admits an API call to `spec` expected to use `tokens` and `cost_usd`, or says why a used-up
/// budget refuses it. An API call cannot be asked, so a budget that asks refuses it as one that
/// blocks does.
pub(crate) fn reserve_api_call(
    state: &Arc<DaemonState>,
    spec: &str,
    tokens: u64,
    cost_usd: f64,
) -> Result<ApiReservation, String> {
    let today = Local::now().date_naive();
    let origin = Origin {
        environment: None,
        spec: Some(spec),
        source: Some(SOURCE_API),
        ..Default::default()
    };
    match state.budgets().reserve(today, origin, tokens, cost_usd) {
        Ok(id) => Ok(ApiReservation {
            state: Arc::clone(state),
            id,
        }),
        Err(stop) => {
            let label = label(state, &stop.budget);
            let reset = day(stop.window_end);
            Err(match stop.budget.action {
                BudgetAction::Block => {
                    format!("{label} is used up until {reset}; calls through the API are blocked.")
                }
                _ => format!(
                    "{label} is used up until {reset}; it asks before new work starts, and a call \
                     through the API cannot be asked, so it is refused."
                ),
            })
        }
    }
}

/// A model as a spec: catalog ids are looked up; specs pass through.
fn resolve_spec(state: &DaemonState, model: &str) -> String {
    if model.contains(':') {
        return model.to_string();
    }
    state
        .settings()
        .models
        .catalog
        .iter()
        .find(|entry| entry.id == model)
        .map_or_else(|| model.to_string(), |entry| entry.spec.clone())
}

fn stop_error(state: &DaemonState, stop: &Stop) -> ErrorObject {
    let label = label(state, &stop.budget);
    let reset = day(stop.window_end);
    let message = match stop.budget.action {
        BudgetAction::Block => {
            format!("{label} is used up until {reset}; new turns and model calls are blocked.")
        }
        _ => format!("{label} is used up until {reset}. Start the turn anyway?"),
    };
    let data = wire::BudgetStop {
        budget_id: stop.budget.id.clone(),
        label,
        action: action_to_wire(stop.budget.action),
        window_end: reset,
        message: message.clone(),
    };
    let mut error = ErrorObject::new(codes::BUDGET_EXCEEDED, message);
    error.data = serde_json::to_value(data).ok();
    error
}

// ---- conversions between the wire and the config's shapes (the same fields) ----

fn action_to_wire(action: BudgetAction) -> wire::BudgetAction {
    match action {
        BudgetAction::Warn => wire::BudgetAction::Warn,
        BudgetAction::Ask => wire::BudgetAction::Ask,
        BudgetAction::Block => wire::BudgetAction::Block,
    }
}

fn convert<T: Serialize, U: serde::de::DeserializeOwned>(value: &T) -> U {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .expect("the wire and config budget shapes have the same fields")
}

fn budget_to_wire(budget: &Budget) -> wire::Budget {
    convert(budget)
}

fn settings_to_wire(settings: &BudgetSettings) -> wire::BudgetSettings {
    convert(settings)
}

fn settings_from_wire(settings: &wire::BudgetSettings) -> BudgetSettings {
    let mut settings: BudgetSettings = convert(settings);
    for budget in &mut settings.limits {
        budget.id = budget.id.trim().to_string();
        budget.name = budget.name.trim().to_string();
        budget.target = budget.target.trim().to_string();
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_slow_ledger_write_loses_no_call() {
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let settings = imperium_config::load(&paths, None, Vec::new())
            .unwrap()
            .settings()
            .unwrap();
        let secrets = Arc::new(imperium_config::MemorySecrets::new());
        let state = DaemonState::with_secrets(paths, settings, None, secrets);
        let (sender, events) = broadcast::channel(8);
        watch_session(&state, "s".into(), None, events);
        let call = |tokens| AgentEvent {
            agent_id: "root".into(),
            event: SessionEvent::ModelCallCompleted {
                model: "openrouter:m".into(),
                usage: imperium_protocol::session::TokenUsage {
                    prompt_tokens: tokens,
                    ..Default::default()
                },
                duration_ms: 1,
                queue_wait_ms: None,
                time_to_first_token_ms: None,
                tokens_per_sec: None,
                cost_usd: None,
                cost_currency: None,
            },
        };
        let delta = AgentEvent {
            agent_id: "root".into(),
            event: SessionEvent::TextDelta { text: "a".into() },
        };
        // Stands for a write that stalls: nothing can be booked meanwhile.
        let stalled = state.budgets().inner.lock().unwrap();
        let events = [call(1), call(2)]
            .into_iter()
            .chain(std::iter::repeat_n(delta, 40));
        for event in events {
            sender.send(event).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(stalled);
        let booked = || {
            let inner = state.budgets().inner.lock().unwrap();
            let rows = inner.1.days.values().flatten();
            rows.map(|row| (row.tokens, row.calls))
                .fold((0, 0), |all, row| (all.0 + row.0, all.1 + row.1))
        };
        for _ in 0..200 {
            if booked() == (3, 2) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(booked(), (3, 2));
    }

    fn date(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, DATE).unwrap()
    }

    #[test]
    fn windows_follow_the_week_start_and_month_reset_day() {
        let mut settings = BudgetSettings::default();
        // 2026-11-11 is a Wednesday.
        let today = date("2026-11-11");
        assert_eq!(
            window(BudgetWindow::Daily, today, &settings),
            (today, date("2026-11-12"))
        );
        assert_eq!(
            window(BudgetWindow::Weekly, today, &settings),
            (date("2026-11-09"), date("2026-11-16"))
        );
        settings.week_start = WeekStart::Wednesday;
        assert_eq!(
            window(BudgetWindow::Weekly, today, &settings),
            (today, date("2026-11-18"))
        );
        settings.week_start = WeekStart::Sunday;
        assert_eq!(
            window(BudgetWindow::Weekly, today, &settings).0,
            date("2026-11-08")
        );
        assert_eq!(
            window(BudgetWindow::Monthly, today, &settings),
            (date("2026-11-01"), date("2026-12-01"))
        );
        settings.month_start_day = 15;
        assert_eq!(
            window(BudgetWindow::Monthly, today, &settings),
            (date("2026-10-15"), date("2026-11-15"))
        );
        assert_eq!(
            window(BudgetWindow::Monthly, date("2026-11-15"), &settings),
            (date("2026-11-15"), date("2026-12-15"))
        );
        // Across a year.
        assert_eq!(
            window(BudgetWindow::Monthly, date("2027-01-03"), &settings),
            (date("2026-12-15"), date("2027-01-15"))
        );
    }

    fn call(environment: Option<&str>, spec: &str, tokens: u64, cost: Option<f64>) -> CallUsage {
        CallUsage {
            environment_id: environment.map(str::to_string),
            source: None,
            spec: spec.into(),
            tokens,
            cost_usd: cost,
            currency: None,
            ..Default::default()
        }
    }

    fn origin<'a>(environment: Option<&'a str>, spec: Option<&'a str>) -> Origin<'a> {
        Origin {
            environment,
            spec,
            source: None,
            ..Default::default()
        }
    }

    fn settings(limits: Vec<Budget>) -> BudgetSettings {
        BudgetSettings {
            limits,
            ..BudgetSettings::default()
        }
    }

    fn weekly_env(tokens: u64, action: BudgetAction) -> Budget {
        Budget {
            id: "work".into(),
            scope: BudgetScope::Environment,
            target: "e1".into(),
            window: BudgetWindow::Weekly,
            tokens: Some(tokens),
            action,
            ..Budget::default()
        }
    }

    #[test]
    fn an_environments_own_budgets_count_beside_the_users_and_can_be_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let book = BudgetBook::load(dir.path().join("usage.json"), settings(Vec::new()));
        let today = date("2026-11-11");
        book.set_environment_limits(
            "e1",
            vec![Budget {
                id: "e1:cap".into(),
                ..weekly_env(100, BudgetAction::Block)
            }],
        );
        assert!(book.gate(today, origin(Some("e1"), Some("x:m"))).is_none());
        let fired = book.record(today, &call(Some("e1"), "x:m", 150, None));
        assert!(!fired.is_empty(), "the budget alerts like any other");
        let stop = book.gate(today, origin(Some("e1"), Some("x:m"))).unwrap();
        assert_eq!(stop.budget.id, "e1:cap");
        // Another environment is not stopped, and the user's saved budgets never held it.
        assert!(book.gate(today, origin(Some("e2"), Some("x:m"))).is_none());
        assert!(book.settings().limits.is_empty());
        assert_eq!(book.standings(today).len(), 1);
        // Taking the file away takes its budgets away.
        book.set_environment_limits("e1", Vec::new());
        assert!(book.gate(today, origin(Some("e1"), Some("x:m"))).is_none());
        assert!(book.standings(today).is_empty());
    }

    #[test]
    fn an_approval_is_for_one_window_of_one_budget_in_one_session() {
        let stop = |window_end: &str| Stop {
            budget: weekly_env(1, BudgetAction::Ask),
            window_end: date(window_end),
        };
        let this_week = confirm_key("s1", &stop("2026-11-16"));
        assert_eq!(this_week, confirm_key("s1", &stop("2026-11-16")));
        // The window rolled over, or another session: asked again.
        assert_ne!(this_week, confirm_key("s1", &stop("2026-11-23")));
        assert_ne!(this_week, confirm_key("s2", &stop("2026-11-16")));
    }

    #[test]
    fn stops_lists_every_used_up_budget_and_gate_prefers_block() {
        let dir = tempfile::tempdir().unwrap();
        let book = BudgetBook::load(
            dir.path().join("usage.json"),
            settings(vec![
                Budget {
                    id: "a".into(),
                    ..weekly_env(10, BudgetAction::Ask)
                },
                Budget {
                    id: "b".into(),
                    ..weekly_env(10, BudgetAction::Ask)
                },
                Budget {
                    id: "c".into(),
                    ..weekly_env(10, BudgetAction::Warn)
                },
            ]),
        );
        let today = date("2026-11-11");
        book.record(today, &call(Some("e1"), "x:m", 50, None));
        let ids = |stops: Vec<Stop>| -> Vec<String> {
            stops.into_iter().map(|stop| stop.budget.id).collect()
        };
        assert_eq!(
            ids(book.stops(today, origin(Some("e1"), Some("x:m")))),
            ["a", "b"]
        );
        assert!(
            book.stops(today, origin(Some("other"), Some("x:m")))
                .is_empty()
        );
        assert_eq!(
            book.gate(today, origin(Some("e1"), None))
                .unwrap()
                .budget
                .action,
            BudgetAction::Ask
        );
    }

    fn thresholds_of(fired: &[Fired]) -> Vec<u32> {
        fired.iter().map(|alert| alert.threshold).collect()
    }

    #[test]
    fn each_threshold_alerts_once_per_window_and_again_after_rollover() {
        let dir = tempfile::tempdir().unwrap();
        let book = BudgetBook::load(
            dir.path().join("usage.json"),
            settings(vec![weekly_env(1000, BudgetAction::Warn)]),
        );
        let monday = date("2026-11-09");
        assert!(
            book.record(monday, &call(Some("e1"), "a:m", 400, None))
                .is_empty()
        );
        // Another environment does not count.
        assert!(
            book.record(monday, &call(Some("e2"), "a:m", 900, None))
                .is_empty()
        );
        assert_eq!(
            thresholds_of(&book.record(monday, &call(Some("e1"), "a:m", 200, None))),
            [50]
        );
        // Still over 50, under 80: nothing new.
        assert!(
            book.record(date("2026-11-10"), &call(Some("e1"), "a:m", 50, None))
                .is_empty()
        );
        // One call past both 80 and 100 sends one alert, for 100, and 80 counts as sent.
        let fired = book.record(date("2026-11-11"), &call(Some("e1"), "a:m", 500, None));
        assert_eq!(thresholds_of(&fired), [100]);
        assert!(fired[0].share >= 1.0);
        assert_eq!(fired[0].window_end, date("2026-11-16"));
        assert!(
            book.record(date("2026-11-15"), &call(Some("e1"), "a:m", 500, None))
                .is_empty()
        );
        let standing = &book.standings(date("2026-11-15"))[0];
        assert_eq!(standing.tokens, 1650);
        assert_eq!(standing.alerted, [50, 80, 100]);

        // The next week starts empty and alerts again.
        let next = date("2026-11-16");
        let standing = &book.standings(next)[0];
        assert_eq!((standing.tokens, standing.alerted.len()), (0, 0));
        assert_eq!(
            thresholds_of(&book.record(next, &call(Some("e1"), "a:m", 600, None))),
            [50]
        );
    }

    #[test]
    fn cost_budgets_count_priced_calls_and_the_further_limit_wins() {
        let book = BudgetBook {
            path: None,
            reserved: Mutex::new(Vec::new()),
            self_started: Mutex::default(),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
            inner: Mutex::new((
                settings(vec![Budget {
                    id: "router".into(),
                    scope: BudgetScope::Endpoint,
                    target: "router".into(),
                    window: BudgetWindow::Daily,
                    tokens: Some(1_000_000),
                    cost_usd: Some(1.0),
                    thresholds: Some(vec![90]),
                    ..Budget::default()
                }]),
                Ledger::default(),
            )),
        };
        let today = date("2026-11-10");
        // A local model without prices counts tokens only, and another endpoint not at all.
        book.record(today, &call(None, "llamacpp:q", 5_000_000, None));
        assert!(
            book.record(today, &call(None, "router:big", 1000, Some(0.5)))
                .is_empty()
        );
        assert_eq!(
            thresholds_of(&book.record(today, &call(None, "router:big", 1000, Some(0.45)))),
            [90]
        );
        let standing = &book.standings(today)[0];
        assert_eq!(standing.tokens, 2000);
        assert!((standing.share - 0.95).abs() < 1e-9, "{}", standing.share);
    }

    #[test]
    fn used_up_budgets_ask_or_block_new_turns_in_their_scope() {
        let book = BudgetBook {
            path: None,
            reserved: Mutex::new(Vec::new()),
            self_started: Mutex::default(),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
            inner: Mutex::new((
                settings(vec![
                    weekly_env(100, BudgetAction::Ask),
                    Budget {
                        id: "model".into(),
                        scope: BudgetScope::Model,
                        target: "a:big".into(),
                        window: BudgetWindow::Monthly,
                        tokens: Some(100),
                        action: BudgetAction::Block,
                        ..Budget::default()
                    },
                    Budget {
                        id: "all".into(),
                        window: BudgetWindow::Daily,
                        tokens: Some(10),
                        action: BudgetAction::Warn,
                        ..Budget::default()
                    },
                ]),
                Ledger::default(),
            )),
        };
        let today = date("2026-11-10");
        assert!(
            book.gate(today, origin(Some("e1"), Some("a:small")))
                .is_none()
        );
        book.record(today, &call(Some("e1"), "a:small", 150, None));
        // The global budget is used up too, but only warns.
        let stop = book
            .gate(today, origin(Some("e1"), Some("a:small")))
            .unwrap();
        assert_eq!(
            (stop.budget.id.as_str(), stop.budget.action),
            ("work", BudgetAction::Ask)
        );
        assert!(
            book.gate(today, origin(Some("e2"), Some("a:small")))
                .is_none()
        );
        book.record(today, &call(Some("e2"), "a:big", 150, None));
        // Block wins over ask.
        let stop = book.gate(today, origin(Some("e1"), Some("a:big"))).unwrap();
        assert_eq!(stop.budget.action, BudgetAction::Block);
        assert!(
            book.gate(today, origin(Some("e2"), Some("a:small")))
                .is_none()
        );
        // After the week the environment budget lets turns start again.
        assert!(
            book.gate(date("2026-11-16"), origin(Some("e1"), Some("a:small")))
                .is_none()
        );
    }

    #[test]
    fn the_room_left_is_the_smallest_cost_limit_that_blocks() {
        let cost_budget = |id: &str, usd: f64, action: BudgetAction| Budget {
            id: id.into(),
            window: BudgetWindow::Daily,
            cost_usd: Some(usd),
            action,
            ..Budget::default()
        };
        let book = BudgetBook {
            path: None,
            reserved: Mutex::new(Vec::new()),
            self_started: Mutex::default(),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
            inner: Mutex::new((
                settings(vec![
                    cost_budget("wide", 10.0, BudgetAction::Ask),
                    cost_budget("tight", 2.0, BudgetAction::Block),
                    // Only warns, or asks (which the person may have approved): no ceiling.
                    cost_budget("warns", 0.5, BudgetAction::Warn),
                    // A token limit has no dollar room.
                    Budget {
                        id: "tokens".into(),
                        window: BudgetWindow::Daily,
                        tokens: Some(100),
                        action: BudgetAction::Block,
                        ..Budget::default()
                    },
                ]),
                Ledger::default(),
            )),
        };
        let today = date("2026-11-10");
        let here = origin(None, Some("a:small"));
        assert_eq!(book.remaining_cost_usd(today, here), Some(2.0));
        book.record(today, &call(None, "a:small", 10, Some(1.5)));
        assert_eq!(book.remaining_cost_usd(today, here), Some(0.5));
        // Spent past the limit: no room, never negative.
        book.record(today, &call(None, "a:small", 10, Some(9.0)));
        assert_eq!(book.remaining_cost_usd(today, here), Some(0.0));
        // The next day the limits are whole again.
        assert_eq!(book.remaining_cost_usd(date("2026-11-11"), here), Some(2.0));
        // An ask budget that is used up (and approved) is no ceiling for sampling; only a
        // blocking one is.
        let asks = BudgetBook {
            path: None,
            reserved: Mutex::new(Vec::new()),
            self_started: Mutex::default(),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
            inner: Mutex::new((
                settings(vec![cost_budget("asks", 1.0, BudgetAction::Ask)]),
                Ledger::default(),
            )),
        };
        asks.record(today, &call(None, "a:small", 10, Some(5.0)));
        assert_eq!(asks.remaining_cost_usd(today, here), None);
        // With no blocking cost limit there is nothing to compare against.
        let none = BudgetBook {
            path: None,
            reserved: Mutex::new(Vec::new()),
            self_started: Mutex::default(),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
            inner: Mutex::new((
                settings(vec![cost_budget("warns", 1.0, BudgetAction::Warn)]),
                Ledger::default(),
            )),
        };
        assert_eq!(none.remaining_cost_usd(today, here), None);
    }

    #[test]
    fn usage_and_alerts_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        let budgets = settings(vec![weekly_env(1000, BudgetAction::Block)]);
        let today = date("2026-11-10");
        {
            let book = BudgetBook::load(path.clone(), budgets.clone());
            assert_eq!(
                thresholds_of(&book.record(today, &call(Some("e1"), "a:m", 600, Some(0.25)))),
                [50]
            );
        }
        let book = BudgetBook::load(path, budgets);
        let standing = &book.standings(today)[0];
        assert_eq!((standing.tokens, standing.alerted.clone()), (600, vec![50]));
        // 50 does not alert again after the restart.
        assert!(
            book.record(today, &call(Some("e1"), "a:m", 10, None))
                .is_empty()
        );
        let (days, environments, endpoints, models) = book.usage(today, 7, None);
        assert_eq!(days.len(), 7);
        assert_eq!(days[6].tokens, 610);
        assert_eq!(days[0].tokens, 0);
        assert_eq!(environments[0].key, "e1");
        assert_eq!(endpoints[0].key, "a");
        assert_eq!((models[0].key.as_str(), models[0].calls), ("a:m", 2));
        assert!((models[0].cost_usd - 0.25).abs() < 1e-9);
    }

    #[test]
    fn scopes_match_environments_endpoints_and_models() {
        let budget = |scope, target: &str| Budget {
            id: "b".into(),
            scope,
            target: target.into(),
            tokens: Some(1),
            ..Budget::default()
        };
        assert!(applies(
            &budget(BudgetScope::Global, ""),
            origin(None, None)
        ));
        let env = budget(BudgetScope::Environment, "e1");
        assert!(applies(&env, origin(Some("e1"), Some("x:y"))));
        assert!(!applies(&env, origin(Some("e2"), Some("x:y"))));
        assert!(!applies(&env, origin(None, Some("x:y"))));
        let endpoint = budget(BudgetScope::Endpoint, "openrouter");
        assert!(applies(
            &endpoint,
            origin(None, Some("openrouter:qwen/qwen3"))
        ));
        assert!(!applies(&endpoint, origin(None, Some("llamacpp:qwen"))));
        assert!(!applies(&endpoint, origin(None, None)));
        let model = budget(BudgetScope::Model, "openrouter:qwen/qwen3");
        assert!(applies(&model, origin(None, Some("openrouter:qwen/qwen3"))));
        assert!(!applies(&model, origin(None, Some("openrouter:other"))));
        let api = budget(BudgetScope::Source, "api");
        let from_api = Origin {
            source: Some("api"),
            ..origin(None, Some("llamacpp:qwen"))
        };
        assert!(applies(&api, from_api));
        assert!(!applies(&api, origin(None, Some("llamacpp:qwen"))));
        // A global budget counts API calls too.
        assert!(applies(&budget(BudgetScope::Global, ""), from_api));
    }

    #[test]
    fn a_source_budget_counts_only_calls_from_that_source() {
        let today = date("2026-11-11");
        let book = BudgetBook {
            path: None,
            reserved: Mutex::new(Vec::new()),
            self_started: Mutex::default(),
            environment_limits: Mutex::default(),
            next_reservation: std::sync::atomic::AtomicU64::new(1),
            sources: Mutex::default(),
            inner: Mutex::new((
                settings(vec![Budget {
                    id: "api-cap".into(),
                    scope: BudgetScope::Source,
                    target: "api".into(),
                    window: BudgetWindow::Daily,
                    tokens: Some(1000),
                    action: BudgetAction::Block,
                    ..Budget::default()
                }]),
                Ledger::default(),
            )),
        };
        let from_api = |tokens| CallUsage {
            source: Some("api".into()),
            ..call(None, "llamacpp:m", tokens, None)
        };
        book.record(today, &call(None, "llamacpp:m", 5000, None));
        let api = Origin {
            source: Some("api"),
            ..origin(None, Some("llamacpp:m"))
        };
        assert!(book.gate(today, api).is_none(), "sessions do not count");
        book.record(today, &from_api(1200));
        let stop = book.gate(today, api).expect("the API budget is used up");
        assert_eq!(stop.budget.id, "api-cap");
        assert!(book.gate(today, origin(None, Some("llamacpp:m"))).is_none());
    }

    #[test]
    fn a_tagged_sessions_calls_count_toward_its_source_today() {
        let dir = tempfile::tempdir().unwrap();
        let book = BudgetBook::load(dir.path().join("usage.json"), settings(Vec::new()));
        let today = date("2026-11-11");
        book.record(today, &call(None, "openrouter:m", 10, Some(0.25)));
        book.tag_session("s1", SOURCE_AUTOFIX);
        book.tag_session("s1", SOURCE_AUTOFIX);
        assert_eq!(book.source_of("s1").as_deref(), Some(SOURCE_AUTOFIX));
        book.record(
            today,
            &CallUsage {
                source: book.source_of("s1"),
                ..call(None, "openrouter:m", 10, Some(0.5))
            },
        );
        assert!((book.spent_today(today, SOURCE_AUTOFIX) - 0.5).abs() < 1e-9);
        assert_eq!(book.spent_today(date("2026-11-12"), SOURCE_AUTOFIX), 0.0);
        // Two holders tagged it: it counts under the source until both let go.
        book.untag_session("s1");
        assert!(book.source_of("s1").is_some());
        book.untag_session("s1");
        assert_eq!(book.source_of("s1"), None);
        // Another run of the session starts with no tag, however many the one before it left.
        book.tag_session("s1", SOURCE_AUTOFIX);
        book.tag_session("s1", SOURCE_AUTOFIX);
        book.clear_source("s1");
        assert_eq!(book.source_of("s1"), None);
        book.untag_session("s1");
        assert_eq!(book.source_of("s1"), None);
    }

    fn agent_call(agent: &str, unattended: bool, spec: &str, tokens: u64) -> CallUsage {
        CallUsage {
            environment_id: Some("env".into()),
            spec: spec.into(),
            agent_id: Some(agent.into()),
            unattended,
            tokens,
            ..CallUsage::default()
        }
    }

    fn agent_origin<'a>(agent: &'a str, unattended: bool, spec: &'a str) -> Origin<'a> {
        Origin {
            environment: Some("env"),
            spec: Some(spec),
            agent: Some(agent),
            unattended,
            ..Origin::default()
        }
    }

    #[test]
    fn an_agent_budget_counts_and_stops_only_that_agent() {
        let limit = Budget {
            id: "a".into(),
            scope: BudgetScope::Agent,
            target: "one".into(),
            tokens: Some(30),
            action: BudgetAction::Block,
            ..Budget::default()
        };
        let settings = BudgetSettings {
            limits: vec![limit],
            ..BudgetSettings::default()
        };
        let book = BudgetBook::load(PathBuf::new().join("missing/usage.json"), settings);
        let today = date("2026-03-02");
        // A turn, a review and a started session of the same agent, and another agent.
        for unattended in [false, true, true] {
            book.record(today, &agent_call("one", unattended, "openai:m", 10));
        }
        book.record(today, &agent_call("two", false, "openai:m", 10));
        assert_eq!(book.standings(today)[0].tokens, 30);
        // A model without a price still shows its tokens.
        let agents = book.usage_by_agent(today, 1, None);
        let one = agents.iter().find(|total| total.key == "one").unwrap();
        assert_eq!((one.tokens, one.cost_usd), (30, 0.0));
        assert_eq!(
            book.stops(today, agent_origin("one", false, "openai:m"))
                .len(),
            1
        );
        assert!(
            book.stops(today, agent_origin("two", false, "openai:m"))
                .is_empty()
        );
        // Its own budget replaces the default limit.
        assert!(
            book.unattended_stop(today, agent_origin("one", true, "openai:m"))
                .is_none()
        );
    }

    #[test]
    fn the_default_limit_covers_unattended_hosted_work_only() {
        let settings = BudgetSettings {
            unattended_daily_tokens: 100,
            unattended_daily_cost_usd: 0.0,
            ..BudgetSettings::default()
        };
        let book = BudgetBook::load(PathBuf::new().join("missing/usage.json"), settings.clone());
        let today = date("2026-03-02");
        book.record(today, &agent_call("one", false, "openai:m", 500));
        book.record(today, &agent_call("one", true, "llamacpp:m", 500));
        let hosted = agent_origin("one", true, "openai:m");
        assert!(book.unattended_stop(today, hosted).is_none());
        // An unpriced hosted model is stopped by the tokens.
        book.record(today, &agent_call("one", true, "openai:m", 100));
        assert!(book.unattended_stop(today, hosted).is_some());
        assert!(
            book.unattended_stop(today, agent_origin("one", false, "openai:m"))
                .is_none()
        );
        assert!(
            book.unattended_stop(today, agent_origin("one", true, "llamacpp:m"))
                .is_none()
        );
        book.set_settings(BudgetSettings {
            unattended_daily_tokens: 0,
            ..settings
        });
        assert!(book.unattended_stop(today, hosted).is_none());
    }

    #[test]
    fn a_row_from_an_older_release_loads_without_an_agent() {
        let row: Row = serde_json::from_str(
            r#"{"environment":"env","spec":"openai:m","tokens":5,"cost_usd":0.0,"calls":1}"#,
        )
        .unwrap();
        assert!(row.origin().agent.is_none() && !row.origin().unattended);
        assert_eq!(row.origin().environment, Some("env"));
    }

    #[test]
    fn saving_the_draft_back_does_not_make_the_teams_limits_the_users() {
        let limit = |id: &str, tokens: u64| Budget {
            id: id.into(),
            tokens: Some(tokens),
            ..Budget::default()
        };
        let mut draft = vec![limit("day", 10), limit("team", 5), limit("new", 7)];
        let team = [limit("day", 10), limit("team", 5)];
        drop_team_limits(&mut draft, &[limit("day", 1000)], &team);
        assert_eq!(draft, [limit("day", 1000), limit("new", 7)]);
    }
}
