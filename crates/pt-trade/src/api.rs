//! Minimal client for the official trade site.
//!
//! Only the calls a price check needs are implemented: search (`POST /api/trade/search/…`), fetch
//! the first page of listings (`GET /api/trade/fetch/…`) and the bulk exchange
//! (`POST /api/trade/exchange/…`). All of them are public: no login, no cookies.
//!
//! The site punishes bursts with a `429`, so the client keeps its own budget and takes the numbers
//! from the site: every response carries `X-Rate-Limit-Ip` (`5:10:60,…` for search, `12:4:10,…`
//! for fetch), and a sliding window per endpoint stops a request that would break a rule. A `429`
//! that names a wait parks every request for that long and the offending call is retried once; the
//! wait is reported through [`Notice`] first, because a search that silently stalls is worse than
//! one that says why.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pt_data::Game;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::bulk::{BulkOutcome, ExchangeRequest, ExchangeResponse};
use crate::query::SearchRequest;

/// The international trade site. Every realm shares it; the localized domains (ru, tw, kr) serve the
/// same listings with translated item names.
pub const BASE: &str = "https://www.pathofexile.com";

/// The trade site asks for a contact address in the user agent, so a misbehaving client can be
/// blocked without blocking everyone behind the same IP.
pub const USER_AGENT: &str = concat!(
    "poe-tradderr/",
    env!("CARGO_PKG_VERSION"),
    " (Linux overlay; +https://github.com/12sorry/poe-tradderr)"
);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Network(#[from] ureq::Error),
    #[error("the trade site answered {code}: {message}")]
    Api { code: u16, message: String },
    /// The site answered `429`; `retry_after` is what its `Retry-After` header asked for.
    #[error("rate limited; the trade site wants a pause before the next search")]
    RateLimited { retry_after: Option<u64> },
    #[error("cannot read the trade site response: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("no trade league is available")]
    NoLeague,
    /// The exchange answered, but with too few offers to name a divine price.
    #[error("the exchange did not quote a divine price in chaos")]
    NoRate,
    /// A newer search replaced this one before the rate-limit window allowed sending it.
    #[error("search cancelled")]
    Cancelled,
}

/// Cooperative cancellation handle shared between the UI and an in-flight trade worker.
///
/// Checking this before reserving a rate-limit slot stops rapid filter toggles from draining the
/// site's IP quota on queries whose results would be discarded anyway.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// The site's budget for the search endpoint, for a response that does not carry its own numbers.
///
/// Measured from `X-Rate-Limit-Ip`: `5:10:60,15:60:300,30:300:1800,600:21600:3600`. A steady one
/// search per second — the interval upstream documents — would break both the ten-second and the
/// minute rule, so the header wins whenever it is there and this is only the fallback for an error
/// page. The six-hour rules are left out: they never bind for a human, and honouring one would mean
/// a worker thread asleep for the afternoon.
const SEARCH_RULES: [Rule; 2] = [
    Rule {
        scope: RateScope::Ip,
        max: 5,
        period: Duration::from_secs(10),
    },
    Rule {
        scope: RateScope::Ip,
        max: 15,
        period: Duration::from_secs(60),
    },
];

/// The same for the fetch endpoint: `12:4:10,16:12:300,…`, twelve fetches per four seconds and
/// sixteen per five minutes.
const FETCH_RULES: [Rule; 2] = [
    Rule {
        scope: RateScope::Ip,
        max: 12,
        period: Duration::from_secs(4),
    },
    Rule {
        scope: RateScope::Ip,
        max: 16,
        period: Duration::from_secs(12),
    },
];

/// The exchange endpoint has a budget of its own: `5:15:60,10:90:300,30:300:1800`, five requests
/// per fifteen seconds.
const EXCHANGE_RULES: [Rule; 2] = [
    Rule {
        scope: RateScope::Ip,
        max: 5,
        period: Duration::from_secs(15),
    },
    Rule {
        scope: RateScope::Ip,
        max: 10,
        period: Duration::from_secs(90),
    },
];

/// The longest wait a `429` may ask for and still get an automatic retry.
///
/// Waiting longer would hold the price check open for minutes; past this the panel shows the wait
/// and lets the player press `Refresh` when it has passed.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

/// Extra margin added when rolling a rate-limit window so minor client/server clock skew and RTT
/// jitter never fire a request a few hundred milliseconds too early and trigger a 60 s penalty.
const WINDOW_PAD: Duration = Duration::from_millis(500);

/// Something the client had to wait for, reported while the price check is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Local sliding-window budget is waiting for a slot before contacting the site.
    Pacing { wait_seconds: u64 },
    /// The site answered `429`; the client waits as long as it asked and retries once.
    RateLimited { wait_seconds: u64 },
}

/// Which quota bucket a published rate-limit rule belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RateScope {
    Ip,
    Account,
}

/// One published usage counter from `X-Rate-Limit-*-State` (`hits:period:penalty`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RuleState {
    scope: RateScope,
    hits: usize,
    period: Duration,
    penalty: Duration,
}

impl RuleState {
    #[cfg(test)]
    fn parse_list(header: &str) -> Vec<Self> {
        Self::parse_scoped(RateScope::Ip, header)
    }

    fn parse_scoped(scope: RateScope, header: &str) -> Vec<Self> {
        header
            .split(',')
            .filter_map(|entry| {
                let mut parts = entry.trim().split(':');
                let hits = parts.next()?.trim().parse().ok()?;
                let seconds: u64 = parts.next()?.trim().parse().ok()?;
                let penalty: u64 = parts.next()?.trim().parse().unwrap_or(0);
                (seconds > 0).then(|| Self {
                    scope,
                    hits,
                    period: Duration::from_secs(seconds),
                    penalty: Duration::from_secs(penalty),
                })
            })
            .collect()
    }
}

/// One rate limit as the site publishes it: at most `max` requests in `period`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    scope: RateScope,
    max: usize,
    period: Duration,
}

impl Rule {
    /// Parses `X-Rate-Limit-Ip`: `5:10:60,15:60:300`, where the third number is the penalty for
    /// breaking the rule and is not needed here.
    #[cfg(test)]
    fn parse_list(header: &str) -> Vec<Self> {
        Self::parse_scoped(RateScope::Ip, header)
    }

    fn parse_scoped(scope: RateScope, header: &str) -> Vec<Self> {
        header
            .split(',')
            .filter_map(|entry| {
                let mut parts = entry.trim().split(':');
                let max = parts.next()?.trim().parse().ok()?;
                let seconds: u64 = parts.next()?.trim().parse().ok()?;
                (max > 0 && seconds > 0).then(|| Self {
                    scope,
                    max,
                    period: Duration::from_secs(seconds),
                })
            })
            .collect()
    }
}

/// The endpoint a request spends from the budget. The search, fetch and exchange endpoints have
/// separate limits, so a fetch never delays the search that asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Search,
    Fetch,
    Exchange,
}

impl Kind {
    fn index(self) -> usize {
        match self {
            Self::Search => 0,
            Self::Fetch => 1,
            Self::Exchange => 2,
        }
    }

    fn default_rules(self) -> Vec<Rule> {
        match self {
            Self::Search => SEARCH_RULES.to_vec(),
            Self::Fetch => FETCH_RULES.to_vec(),
            Self::Exchange => EXCHANGE_RULES.to_vec(),
        }
    }
}

/// Per-rule sliding window for one `(max, period)` entry from `X-Rate-Limit-Ip`.
///
/// Tracking each rule separately stops a long-window counter (e.g. `40:21600:0` from GGG's 6-hour
/// rule) from polluting short windows like `5:10` or `30:300`.
#[derive(Debug, Clone)]
struct RuleBucket {
    scope: RateScope,
    max: usize,
    period: Duration,
    local_sent: std::collections::VecDeque<Instant>,
    /// Hits from outside this process (or before launch) reported by `X-Rate-Limit-*-State`
    /// for this exact `(scope, period)`, paired with when that header was observed.
    external: Option<(usize, Instant)>,
}

impl RuleBucket {
    fn new(rule: Rule) -> Self {
        Self {
            scope: rule.scope,
            max: rule.max,
            period: rule.period,
            local_sent: std::collections::VecDeque::new(),
            external: None,
        }
    }

    fn prune(&mut self, now: Instant) {
        self.local_sent
            .retain(|at| now.saturating_duration_since(*at) < self.period || *at > now);
        if self
            .external
            .is_some_and(|(_, obs)| now.saturating_duration_since(obs) >= self.period)
        {
            self.external = None;
        }
    }

    fn wait_time(&mut self, now: Instant, pad: Duration) -> Duration {
        self.prune(now);
        let ext = self.external.map_or(0, |(count, _)| count);
        let total = self.local_sent.len() + ext;
        if total < self.max {
            return Duration::ZERO;
        }
        let need = total - self.max + 1;
        let freed_at = if self.local_sent.len() >= need {
            self.local_sent[need - 1] + self.period + pad
        } else if let Some((_, obs)) = self.external {
            obs + self.period + pad
        } else {
            return Duration::ZERO;
        };
        freed_at.saturating_duration_since(now)
    }
}

/// How many requests have left recently, per endpoint and per published rule, plus any `429` pause.
#[derive(Debug)]
struct Budget {
    buckets: [Vec<RuleBucket>; 3],
    paused_until: [Option<Instant>; 3],
    pad: Duration,
}

impl Default for Budget {
    fn default() -> Self {
        Self::with_pad(Duration::ZERO)
    }
}

impl Budget {
    fn with_pad(pad: Duration) -> Self {
        Self {
            buckets: [
                Kind::Search
                    .default_rules()
                    .into_iter()
                    .map(RuleBucket::new)
                    .collect(),
                Kind::Fetch
                    .default_rules()
                    .into_iter()
                    .map(RuleBucket::new)
                    .collect(),
                Kind::Exchange
                    .default_rules()
                    .into_iter()
                    .map(RuleBucket::new)
                    .collect(),
            ],
            paused_until: [None, None, None],
            pad,
        }
    }

    /// How long a request of `kind` has to wait, and records when it will leave.
    #[cfg(test)]
    fn reserve(&mut self, kind: Kind, now: Instant) -> Duration {
        let wait = self.peek_wait(kind, now);
        let at = now + wait;
        for bucket in &mut self.buckets[kind.index()] {
            bucket.local_sent.push_back(at);
        }
        wait
    }

    /// How long a request of `kind` would wait right now, without reserving a slot.
    fn peek_wait(&mut self, kind: Kind, now: Instant) -> Duration {
        let index = kind.index();
        let mut wait = Duration::ZERO;
        for bucket in &mut self.buckets[index] {
            wait = wait.max(bucket.wait_time(now, self.pad));
        }
        if let Some(paused) = self.paused_until[index] {
            wait = wait.max(paused.saturating_duration_since(now));
        }
        wait
    }

    /// Reserves a slot immediately if ready (`None`), or reports how long to wait without charging.
    fn try_reserve(&mut self, kind: Kind, now: Instant) -> Option<Duration> {
        let wait = self.peek_wait(kind, now);
        if wait == Duration::ZERO {
            for bucket in &mut self.buckets[kind.index()] {
                bucket.local_sent.push_back(now);
            }
            None
        } else {
            Some(wait)
        }
    }

    /// Reconciles each matching rule bucket with the server's `X-Rate-Limit-Ip-State` header
    /// without injecting long-window hits into short-window buckets.
    fn sync_state(&mut self, kind: Kind, states: &[RuleState], now: Instant) {
        let index = kind.index();
        for state in states {
            if state.penalty > Duration::ZERO {
                self.pause_kind(kind, state.penalty, now);
            }
            if let Some(bucket) = self.buckets[index]
                .iter_mut()
                .find(|bucket| bucket.scope == state.scope && bucket.period == state.period)
            {
                bucket.prune(now);
                let external = state.hits.saturating_sub(bucket.local_sent.len());
                bucket.external = (external > 0).then_some((external, now));
            }
        }
    }

    /// Replaces the rule list for `kind` with the limits the site just published, keeping local
    /// send history and external counters for matching `(scope, period)`.
    fn learn(&mut self, kind: Kind, rules: Vec<Rule>, now: Instant) {
        if rules.is_empty() {
            return;
        }
        let index = kind.index();
        let old = std::mem::take(&mut self.buckets[index]);
        let seed_sent: std::collections::VecDeque<Instant> = old
            .iter()
            .max_by_key(|bucket| bucket.period)
            .map(|bucket| bucket.local_sent.clone())
            .unwrap_or_default();

        self.buckets[index] = rules
            .into_iter()
            .map(|rule| {
                let mut bucket = if let Some(prev) = old
                    .iter()
                    .find(|b| b.scope == rule.scope && b.period == rule.period)
                {
                    RuleBucket {
                        scope: rule.scope,
                        max: rule.max,
                        period: rule.period,
                        local_sent: prev.local_sent.clone(),
                        external: prev.external,
                    }
                } else {
                    RuleBucket {
                        scope: rule.scope,
                        max: rule.max,
                        period: rule.period,
                        local_sent: seed_sent.clone(),
                        external: None,
                    }
                };
                bucket.prune(now);
                bucket
            })
            .collect();
    }

    /// Blocks requests of `kind` for `wait`, because the site said so.
    fn pause_kind(&mut self, kind: Kind, wait: Duration, now: Instant) {
        let index = kind.index();
        let until = now + wait;
        self.paused_until[index] = Some(self.paused_until[index].map_or(until, |p| p.max(until)));
    }

    /// How much of a `429` pause is left for `kind`.
    #[cfg(test)]
    fn pause_remaining(&self, kind: Kind, now: Instant) -> Duration {
        self.paused_until[kind.index()]
            .map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
    }
}

/// Cloning shares the connection pool and the per-game rate-limit budgets, so a price check can
/// hand its own client to a worker thread and still be paced against every other check.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: String,
    budgets: [Arc<Mutex<Budget>>; 2],
    /// Optional `POESESSID` cookie sent only to `self.base` (never `poe.ninja`, never logged).
    poesessid: Arc<Mutex<Option<String>>>,
}

fn game_index(game: Game) -> usize {
    match game {
        Game::Poe1 => 0,
        Game::Poe2 => 1,
    }
}

impl Client {
    pub fn new() -> Self {
        Self::with_base(BASE)
    }

    /// A client against another host, which is what tests use.
    pub fn with_base(base: impl Into<String>) -> Self {
        let config = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .timeout_global(Some(Duration::from_secs(20)))
            // Error bodies carry the reason in JSON (`{"error":{"code":…}}`), so they are read here.
            .http_status_as_error(false)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            base: base.into(),
            budgets: [
                Arc::new(Mutex::new(Budget::with_pad(WINDOW_PAD))),
                Arc::new(Mutex::new(Budget::with_pad(WINDOW_PAD))),
            ],
            poesessid: Arc::new(Mutex::new(None)),
        }
    }

    /// Sets or clears an optional `POESESSID` session cookie used only for GGG trade endpoints.
    /// The value is trimmed and never logged.
    pub fn set_poesessid(&self, sessid: Option<String>) {
        let cleaned = sessid
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        *self
            .poesessid
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = cleaned;
    }

    fn cookie_header(&self) -> Option<String> {
        self.poesessid
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            .map(|value| format!("POESESSID={value}"))
    }

    fn attach_session<B>(&self, builder: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        match self.cookie_header() {
            Some(cookie) => builder.header("Cookie", cookie),
            None => builder,
        }
    }

    /// Waits until the budget for `game` allows a request of `kind`, then charges it.
    ///
    /// Cancelling while waiting exits without reserving a slot, so stale searches never consume the
    /// IP quota.
    fn spend(
        &self,
        game: Game,
        kind: Kind,
        cancel: &CancelToken,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<(), Error> {
        let budget = &self.budgets[game_index(game)];
        let mut last_reported: Option<u64> = None;
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let wait = {
                let mut budget = budget.lock().unwrap_or_else(PoisonError::into_inner);
                budget.try_reserve(kind, Instant::now())
            };
            let Some(wait) = wait else {
                return Ok(());
            };
            if wait > MAX_RETRY_WAIT {
                return Err(Error::RateLimited {
                    retry_after: Some(wait.as_millis().div_ceil(1000).max(1) as u64),
                });
            }
            if wait >= Duration::from_millis(500) {
                let secs = wait.as_millis().div_ceil(1000).max(1) as u64;
                if last_reported != Some(secs) {
                    notice(Notice::Pacing { wait_seconds: secs });
                    last_reported = Some(secs);
                }
            }
            std::thread::sleep(wait.min(Duration::from_millis(50)));
        }
    }

    /// Sleeps up to `wait`, waking early if `cancel` is tripped.
    fn sleep_cancellable(wait: Duration, cancel: &CancelToken) -> Result<(), Error> {
        let deadline = Instant::now() + wait;
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left == Duration::ZERO {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }

    /// Stops requests of `kind` for `game` for `wait`.
    fn pause_kind(&self, game: Game, kind: Kind, wait: Duration) {
        let mut budget = self.budgets[game_index(game)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        budget.pause_kind(kind, wait, Instant::now());
    }

    /// Takes the limits and live hit counters a response published.
    fn learn(&self, game: Game, kind: Kind, rules: Vec<Rule>, states: &[RuleState]) {
        if rules.is_empty() && states.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut budget = self.budgets[game_index(game)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !rules.is_empty() {
            budget.learn(kind, rules, now);
        }
        if !states.is_empty() {
            budget.sync_state(kind, states, now);
        }
    }

    /// Runs one request against the budget, learning headers on both `2xx` and `429` responses and
    /// retrying once after a `429` whose wait fits inside [`MAX_RETRY_WAIT`].
    fn call<T>(
        &self,
        game: Game,
        kind: Kind,
        cancel: &CancelToken,
        notice: &mut dyn FnMut(Notice),
        mut request: impl FnMut() -> Result<HttpOutcome<T>, Error>,
    ) -> Result<T, Error> {
        let mut retried = false;
        loop {
            self.spend(game, kind, cancel, notice)?;
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let retry_after = match request()? {
                HttpOutcome::Ok {
                    value,
                    rules,
                    states,
                } => {
                    self.learn(game, kind, rules, &states);
                    return Ok(value);
                }
                HttpOutcome::RateLimited {
                    retry_after,
                    rules,
                    states,
                } => {
                    self.learn(game, kind, rules, &states);
                    if let Some(secs) = retry_after {
                        self.pause_kind(game, kind, Duration::from_secs(secs));
                    }
                    retry_after
                }
            };
            let wait = retry_after
                .map(Duration::from_secs)
                .filter(|wait| *wait <= MAX_RETRY_WAIT);
            match wait {
                Some(wait) if !retried => {
                    notice(Notice::RateLimited {
                        wait_seconds: wait.as_secs(),
                    });
                    Self::sleep_cancellable(wait, cancel)?;
                    retried = true;
                }
                // The site asked for longer than a price check may wait, or this is the second
                // answer in a row: the panel gets the wait instead of another silent attempt.
                _ => return Err(Error::RateLimited { retry_after }),
            }
        }
    }

    /// Picks the PoE 1 league to search: the current challenge league, or Standard between leagues.
    pub fn default_league(&self) -> Result<String, Error> {
        self.default_league_for(Game::Poe1)
    }

    /// Picks the league to search for `game`.
    pub fn default_league_for(&self, game: Game) -> Result<String, Error> {
        match game {
            Game::Poe1 => pick_league(&self.leagues()?).ok_or(Error::NoLeague),
            Game::Poe2 => pick_poe2_league(&self.poe2_leagues()?).ok_or(Error::NoLeague),
        }
    }

    fn leagues(&self) -> Result<Vec<League>, Error> {
        let url = format!("{}/api/leagues?type=main&realm=pc", self.base);
        let response = self.attach_session(self.agent.get(&url)).call()?;
        // The league list is fetched once and cached, and its own limits are generous, so it is not
        // paced: only the search and fetch budgets are kept.
        match read_json(response)? {
            HttpOutcome::Ok { value, .. } => Ok(value),
            HttpOutcome::RateLimited { retry_after, .. } => Err(Error::RateLimited { retry_after }),
        }
    }

    fn poe2_leagues(&self) -> Result<Vec<Trade2League>, Error> {
        #[derive(Deserialize)]
        struct Wrapper {
            result: Vec<Trade2League>,
        }
        let url = format!("{}/api/trade2/data/leagues", self.base);
        let response = self.attach_session(self.agent.get(&url)).call()?;
        match read_json::<Wrapper>(response)? {
            HttpOutcome::Ok { value, .. } => Ok(value.result),
            HttpOutcome::RateLimited { retry_after, .. } => Err(Error::RateLimited { retry_after }),
        }
    }

    /// Runs a PoE 1 search and returns the first page of listing ids.
    pub fn search(&self, league: &str, request: &SearchRequest) -> Result<SearchResult, Error> {
        self.search_notified_for(
            Game::Poe1,
            league,
            request,
            &CancelToken::new(),
            &mut |_| {},
        )
    }

    /// Runs a search for `game` and returns the first page of listing ids.
    pub fn search_for(
        &self,
        game: Game,
        league: &str,
        request: &SearchRequest,
    ) -> Result<SearchResult, Error> {
        self.search_notified_for(game, league, request, &CancelToken::new(), &mut |_| {})
    }

    #[cfg(test)]
    fn search_notified(
        &self,
        league: &str,
        request: &SearchRequest,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<SearchResult, Error> {
        self.search_notified_for(Game::Poe1, league, request, &CancelToken::new(), notice)
    }

    fn search_notified_for(
        &self,
        game: Game,
        league: &str,
        request: &SearchRequest,
        cancel: &CancelToken,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<SearchResult, Error> {
        let url = match game {
            Game::Poe1 => format!("{}/api/trade/search/{}", self.base, encode_segment(league)),
            Game::Poe2 => format!(
                "{}/api/trade2/search/poe2/{}",
                self.base,
                encode_segment(league)
            ),
        };
        let body = serde_json::to_vec(request)?;
        self.call(game, Kind::Search, cancel, notice, || {
            let response = self
                .attach_session(self.agent.post(&url))
                .header("Content-Type", "application/json")
                .send(&body)?;
            read_json(response)
        })
    }

    /// Fetches up to ten PoE 1 listings at once, which is what the site allows per request.
    pub fn fetch(&self, query_id: &str, ids: &[String]) -> Result<Vec<Pricing>, Error> {
        self.fetch_notified_for(Game::Poe1, query_id, ids, &CancelToken::new(), &mut |_| {})
    }

    /// Fetches up to ten listings for `game` at once.
    pub fn fetch_for(
        &self,
        game: Game,
        query_id: &str,
        ids: &[String],
    ) -> Result<Vec<Pricing>, Error> {
        self.fetch_notified_for(game, query_id, ids, &CancelToken::new(), &mut |_| {})
    }

    fn fetch_notified_for(
        &self,
        game: Game,
        query_id: &str,
        ids: &[String],
        cancel: &CancelToken,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<Vec<Pricing>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let joined = ids
            .iter()
            .map(|id| encode_segment(id))
            .collect::<Vec<_>>()
            .join(",");
        let api_prefix = match game {
            Game::Poe1 => "trade",
            Game::Poe2 => "trade2",
        };
        let url = format!(
            "{}/api/{api_prefix}/fetch/{}?query={}",
            self.base,
            joined,
            encode_segment(query_id)
        );
        self.call(game, Kind::Fetch, cancel, notice, || {
            let response = self.attach_session(self.agent.get(&url)).call()?;
            Ok(match read_json::<FetchResponse>(response)? {
                HttpOutcome::Ok {
                    value: fetched,
                    rules,
                    states,
                } => {
                    let listings = fetched
                        .result
                        .into_iter()
                        .flatten()
                        .map(Pricing::from_listing)
                        .collect();
                    HttpOutcome::Ok {
                        value: listings,
                        rules,
                        states,
                    }
                }
                HttpOutcome::RateLimited {
                    retry_after,
                    rules,
                    states,
                } => HttpOutcome::RateLimited {
                    retry_after,
                    rules,
                    states,
                },
            })
        })
    }

    /// Convenience for the MVP: fetch the first page of a PoE 1 search.
    pub fn price_check(
        &self,
        league: &str,
        request: &SearchRequest,
    ) -> Result<SearchOutcome, Error> {
        self.price_check_cancellable(
            Game::Poe1,
            league,
            request,
            &CancelToken::new(),
            &mut |_| {},
        )
    }

    /// Fetch the first page of a search for `game`.
    pub fn price_check_for(
        &self,
        game: Game,
        league: &str,
        request: &SearchRequest,
    ) -> Result<SearchOutcome, Error> {
        self.price_check_cancellable(game, league, request, &CancelToken::new(), &mut |_| {})
    }

    /// The whole PoE 1 price check, reporting any wait through `notice` while it is still running.
    pub fn price_check_notified(
        &self,
        league: &str,
        request: &SearchRequest,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<SearchOutcome, Error> {
        self.price_check_cancellable(Game::Poe1, league, request, &CancelToken::new(), notice)
    }

    /// The whole price check for `game`, reporting any wait through `notice`.
    pub fn price_check_notified_for(
        &self,
        game: Game,
        league: &str,
        request: &SearchRequest,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<SearchOutcome, Error> {
        self.price_check_cancellable(game, league, request, &CancelToken::new(), notice)
    }

    /// Like [`Client::price_check_notified_for`], cancelling before spending budget slots.
    pub fn price_check_cancellable(
        &self,
        game: Game,
        league: &str,
        request: &SearchRequest,
        cancel: &CancelToken,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<SearchOutcome, Error> {
        self.price_check_progressive(game, league, request, cancel, &mut |_| {}, notice)
    }

    /// Runs search and fetch, invoking `on_search` as soon as `POST /search` returns so the UI can
    /// show the match count and enable "Open in browser" while `GET /fetch` is still in flight.
    #[allow(clippy::too_many_arguments)]
    pub fn price_check_progressive(
        &self,
        game: Game,
        league: &str,
        request: &SearchRequest,
        cancel: &CancelToken,
        on_search: &mut dyn FnMut(SearchProgress),
        notice: &mut dyn FnMut(Notice),
    ) -> Result<SearchOutcome, Error> {
        let search_started = Instant::now();
        let found = self.search_notified_for(game, league, request, cancel, notice)?;
        let search_ms = search_started.elapsed().as_millis() as u64;
        let url = self.search_url_for(game, league, &found.id);
        on_search(SearchProgress {
            league: league.to_owned(),
            total: found.total,
            url: url.clone(),
        });
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let ids: Vec<String> = found.result.iter().take(10).cloned().collect();
        let fetch_started = Instant::now();
        let listings = self.fetch_notified_for(game, &found.id, &ids, cancel, notice)?;
        let fetch_ms = fetch_started.elapsed().as_millis() as u64;
        tracing::info!(
            game = %game.label(),
            total = found.total,
            listings = listings.len(),
            search_ms,
            fetch_ms,
            "trade price check finished"
        );
        Ok(SearchOutcome {
            url,
            league: league.to_owned(),
            query_id: found.id,
            total: found.total,
            listings,
        })
    }

    /// Runs one bulk exchange search and splits the offers by the currency the seller pays.
    pub fn exchange(&self, league: &str, request: &ExchangeRequest) -> Result<BulkOutcome, Error> {
        self.exchange_cancellable(league, request, &CancelToken::new(), &mut |_| {})
    }

    /// The exchange with the same wait reporting as [`Client::price_check_notified`].
    pub fn exchange_notified(
        &self,
        league: &str,
        request: &ExchangeRequest,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<BulkOutcome, Error> {
        self.exchange_cancellable(league, request, &CancelToken::new(), notice)
    }

    /// Like [`Client::exchange_notified`], cancelling before spending a budget slot.
    pub fn exchange_cancellable(
        &self,
        league: &str,
        request: &ExchangeRequest,
        cancel: &CancelToken,
        notice: &mut dyn FnMut(Notice),
    ) -> Result<BulkOutcome, Error> {
        let url = format!(
            "{}/api/trade/exchange/{}",
            self.base,
            encode_segment(league)
        );
        let body = serde_json::to_vec(request)?;
        let response = self.call(Game::Poe1, Kind::Exchange, cancel, notice, || {
            let response = self
                .attach_session(self.agent.post(&url))
                .header("Content-Type", "application/json")
                .send(&body)?;
            read_json::<ExchangeResponse>(response)
        })?;
        let site_url = self.exchange_url(league, request);
        Ok(BulkOutcome::from_response(
            response,
            league,
            site_url,
            &request.query.have,
        ))
    }

    /// Today's divine price in chaos: the median of the exchange's offers for a divine orb.
    ///
    /// One request on the exchange budget. The panel refreshes it every few minutes rather than per
    /// price check, because a rate that is a quarter of an hour old is still today's rate.
    pub fn chaos_per_divine(&self, league: &str) -> Result<f64, Error> {
        let outcome = self.exchange(league, &crate::bulk::build_rate_request())?;
        outcome.median_rate().ok_or(Error::NoRate)
    }

    /// Fetches a `poe.ninja` PoE 2 exchange overview (`Currency`, `Runes`, `Essences`, …).
    ///
    /// This hits `poe.ninja` rather than GGG, so it does not consume the trade site's rate-limit
    /// budget.
    pub fn poe2_overview(
        &self,
        league: &str,
        overview_type: &str,
    ) -> Result<crate::ninja::Poe2Overview, Error> {
        self.poe2_overview_from(crate::ninja::NINJA_BASE, league, overview_type)
    }

    /// Like [`Client::poe2_overview`], against a custom base URL (used by tests).
    pub fn poe2_overview_from(
        &self,
        base: &str,
        league: &str,
        overview_type: &str,
    ) -> Result<crate::ninja::Poe2Overview, Error> {
        let url = format!(
            "{base}/poe2/api/economy/exchange/current/overview?league={}&type={}",
            encode_segment(league),
            encode_segment(overview_type)
        );
        let mut response = self.agent.get(&url).call()?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string()?;
        if !(200..300).contains(&status) {
            return Err(Error::Api {
                code: status,
                message: api_message(&text),
            });
        }
        crate::ninja::Poe2Overview::parse_json(league, overview_type, &text).map_err(Error::Decode)
    }

    /// Today's PoE 2 exalted/chaos per divine rates from `poe.ninja`.
    pub fn poe2_rates(&self, league: &str) -> Result<crate::ninja::Poe2Rates, Error> {
        let overview = self.poe2_overview(league, "Currency")?;
        if overview.rates.is_valid() {
            Ok(overview.rates)
        } else {
            Err(Error::NoRate)
        }
    }

    /// The exchange page that asks the same question, for "Open in browser".
    pub fn exchange_url(&self, league: &str, request: &ExchangeRequest) -> String {
        format!(
            "{}/trade/exchange/{}?q={}",
            self.base,
            encode_segment(league),
            encode_segment(&request.site_query())
        )
    }

    pub fn search_url(&self, league: &str, query_id: &str) -> String {
        self.search_url_for(Game::Poe1, league, query_id)
    }

    pub fn search_url_for(&self, game: Game, league: &str, query_id: &str) -> String {
        match game {
            Game::Poe1 => format!(
                "{}/trade/search/{}/{}",
                self.base,
                encode_segment(league),
                encode_segment(query_id)
            ),
            Game::Poe2 => format!(
                "{}/trade2/search/poe2/{}/{}",
                self.base,
                encode_segment(league),
                encode_segment(query_id)
            ),
        }
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

enum HttpOutcome<T> {
    Ok {
        value: T,
        rules: Vec<Rule>,
        states: Vec<RuleState>,
    },
    RateLimited {
        retry_after: Option<u64>,
        rules: Vec<Rule>,
        states: Vec<RuleState>,
    },
}

/// Reads a response body, together with the rate limits the site published with it.
///
/// The limits come from `X-Rate-Limit-Ip`; they are the site's own numbers for this endpoint, which
/// is more trustworthy than any interval this client could guess.
fn read_json<T: DeserializeOwned>(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<HttpOutcome<T>, Error> {
    let status = response.status().as_u16();
    // The rate-limit answer is the one error whose wait matters to the player, so the headers are
    // read before the body consumes the response.
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok());
    let rules_header = response
        .headers()
        .get("x-rate-limit-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let state_header = response
        .headers()
        .get("x-rate-limit-ip-state")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let account_rules_header = response
        .headers()
        .get("x-rate-limit-account")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let account_state_header = response
        .headers()
        .get("x-rate-limit-account-state")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if rules_header.is_some()
        || state_header.is_some()
        || account_rules_header.is_some()
        || account_state_header.is_some()
    {
        tracing::debug!(
            status,
            ip_rules = rules_header.as_deref().unwrap_or(""),
            ip_state = state_header.as_deref().unwrap_or(""),
            account_rules = account_rules_header.as_deref().unwrap_or(""),
            account_state = account_state_header.as_deref().unwrap_or(""),
            retry_after,
            "trade rate-limit headers"
        );
    }
    let mut rules = rules_header
        .as_deref()
        .map(|header| Rule::parse_scoped(RateScope::Ip, header))
        .unwrap_or_default();
    if let Some(header) = account_rules_header.as_deref() {
        rules.extend(Rule::parse_scoped(RateScope::Account, header));
    }
    let mut states = state_header
        .as_deref()
        .map(|header| RuleState::parse_scoped(RateScope::Ip, header))
        .unwrap_or_default();
    if let Some(header) = account_state_header.as_deref() {
        states.extend(RuleState::parse_scoped(RateScope::Account, header));
    }
    let text = response.body_mut().read_to_string()?;
    if status == 429 {
        return Ok(HttpOutcome::RateLimited {
            retry_after,
            rules,
            states,
        });
    }
    if !(200..300).contains(&status) {
        return Err(Error::Api {
            code: status,
            message: api_message(&text),
        });
    }
    serde_json::from_str(&text)
        .map(|value| HttpOutcome::Ok {
            value,
            rules,
            states,
        })
        .map_err(Error::Decode)
}

/// Picks the softcore challenge league out of the list `/api/leagues` returns.
///
/// Hardcore, SSF and Ruthless are separate economies with their own listings, and a private league
/// has nobody to trade with, so they are dropped. What is left starts with `Standard`; any other
/// league is the current challenge league. Upstream takes the second entry of that filtered list,
/// which amounts to the same thing while the API keeps returning the challenge league second.
fn pick_league(leagues: &[League]) -> Option<String> {
    let searchable: Vec<&League> = leagues
        .iter()
        .filter(|league| is_searchable(league))
        .collect();
    searchable
        .iter()
        .find(|league| league.id != "Standard")
        .or_else(|| searchable.first())
        .map(|league| league.id.clone())
}

/// Whether a league is a softcore trade league that anyone can join.
fn is_searchable(league: &League) -> bool {
    let id = league.id.as_str();
    !id.contains("Hardcore")
        && !id.contains("SSF")
        && !id.contains("Ruthless")
        && !league.rules.iter().any(|rule| {
            // `NoParties` is SSF; `HardMode` alone is a hard-mode realm, unless the whole league is
            // an event, in which case hard mode is the point of it.
            rule.id == "NoParties" || (rule.id == "HardMode" && !league.event)
        })
}

/// Pulls `error.message` out of a trade site error body, falling back to the raw text.
fn api_message(body: &str) -> String {
    #[derive(Deserialize)]
    struct Wrapper {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        message: String,
    }

    match serde_json::from_str::<Wrapper>(body) {
        Ok(wrapper) => wrapper.error.message,
        Err(_) => {
            let body = body.trim();
            if body.is_empty() {
                String::from("empty response")
            } else {
                body.chars().take(300).collect()
            }
        }
    }
}

/// Percent-encodes a URL path segment. League names contain spaces (`HC SSF Covens`) and query ids
/// are base64, so everything outside the unreserved set is escaped.
pub(crate) fn encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn pick_poe2_league(leagues: &[Trade2League]) -> Option<String> {
    let searchable: Vec<&Trade2League> = leagues
        .iter()
        .filter(|league| {
            let id = league.id.as_str();
            !id.starts_with("HC ") && !id.contains("Hardcore") && !id.contains("SSF")
        })
        .collect();
    searchable
        .iter()
        .find(|league| league.id != "Standard")
        .or_else(|| searchable.first())
        .map(|league| league.id.clone())
}

#[derive(Debug, Clone, Deserialize)]
struct Trade2League {
    id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct League {
    pub id: String,
    #[serde(default)]
    pub event: bool,
    #[serde(default)]
    pub rules: Vec<LeagueRule>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LeagueRule {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SearchResult {
    pub id: String,
    #[serde(default)]
    pub complexity: Option<u32>,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub result: Vec<String>,
}

/// Summary emitted after `POST /search` succeeds, before `GET /fetch` returns listing details.
#[derive(Debug, Clone)]
pub struct SearchProgress {
    pub league: String,
    pub total: u32,
    pub url: String,
}

/// One price check: the search, its first page and the URL a browser should open.
#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub league: String,
    pub query_id: String,
    pub total: u32,
    pub listings: Vec<Pricing>,
    pub url: String,
}

/// A listing, reduced to what the panel shows.
#[derive(Debug, Clone)]
pub struct Pricing {
    pub amount: Option<f64>,
    pub currency: Option<String>,
    pub account: String,
    pub character: Option<String>,
    pub status: AccountStatus,
    pub is_instant_buyout: bool,
    pub gone: bool,
    pub in_demand: bool,
    pub item_level: Option<u32>,
    pub stack_size: Option<u32>,
    pub corrupted: bool,
    pub indexed: String,
}

/// One deduplicated row of listings with its duplicate count (`listedTimes` in EE2).
#[derive(Debug, Clone, Copy)]
pub struct GroupedListing<'a> {
    pub listing: &'a Pricing,
    pub count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    Online,
    Afk,
    Offline,
}

impl AccountStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Afk => "afk",
            Self::Offline => "offline",
        }
    }
}

impl SearchOutcome {
    /// The median price, when the page has enough listings in one currency to mean anything.
    ///
    /// The site sorts by price, so the first listing is the cheapest. Prices in another currency
    /// (a divine among chaos listings) are left out: this is the fallback for when the panel has no
    /// divine rate, so converting one here would mean inventing a number. With a rate,
    /// [`SearchOutcome::median_chaos`] pools the two currencies instead.
    pub fn median_price(&self) -> Option<(f64, &str)> {
        let active = self.active_listings();
        let currency = active.first()?.currency.as_deref()?;
        let amounts: Vec<f64> = active
            .iter()
            .filter(|listing| listing.currency.as_deref() == Some(currency))
            .filter_map(|listing| listing.amount)
            .collect();
        median(amounts).map(|median| (median, currency))
    }

    /// The median of active (`!gone`) listings converted by `convert` into a common currency.
    pub fn median_converted(&self, convert: impl Fn(f64, &str) -> Option<f64>) -> Option<f64> {
        let amounts: Vec<f64> = self
            .active_listings()
            .into_iter()
            .filter_map(|listing| {
                let amount = listing.amount?;
                let currency = listing.currency.as_deref()?;
                convert(amount, currency)
            })
            .collect();
        median(amounts)
    }

    /// The median of every chaos or divine listing, in chaos, at today's rate.
    ///
    /// This is what makes a median useful on a thin market: a rare with four chaos listings and two
    /// divine ones has six comparable prices instead of four. Any other currency is left out rather
    /// than converted with an invented rate.
    pub fn median_chaos(&self, chaos_per_divine: f64) -> Option<f64> {
        self.median_converted(|amount, currency| match currency {
            "chaos" => Some(amount),
            "divine" => Some(amount * chaos_per_divine),
            _ => None,
        })
    }

    /// Number of distinct non-empty seller accounts represented on active listings.
    pub fn unique_sellers(&self) -> usize {
        self.active_listings()
            .into_iter()
            .map(|listing| listing.account.trim())
            .filter(|account| !account.is_empty())
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    /// Active listings, falling back to all listings only if every fetched item is marked `gone`.
    pub fn active_listings(&self) -> Vec<&Pricing> {
        let live: Vec<&Pricing> = self.listings.iter().filter(|l| !l.gone).collect();
        if live.is_empty() {
            self.listings.iter().collect()
        } else {
            live
        }
    }

    /// Groups repeated identical listings from the same seller (`×N`), skipping `gone` entries.
    pub fn grouped_listings(&self) -> Vec<GroupedListing<'_>> {
        let mut out: Vec<GroupedListing<'_>> = Vec::new();
        for listing in self.active_listings() {
            let duplicate_pos = out.iter().enumerate().position(|(idx, added)| {
                let same_seller =
                    !listing.account.is_empty() && added.listing.account == listing.account;
                let same_price = added.listing.currency == listing.currency
                    && added.listing.amount == listing.amount;
                (same_seller && same_price) || (same_seller && out.len() - idx <= 2)
            });
            if let Some(pos) = duplicate_pos {
                out[pos].count += 1;
            } else {
                out.push(GroupedListing { listing, count: 1 });
            }
        }
        out
    }

    /// Heuristic detector for bait/price-fixing listings (mirroring EE2 plus outlier ratio check).
    pub fn is_likely_price_fixed(&self, convert: impl Fn(f64, &str) -> Option<f64>) -> bool {
        let active = self.active_listings();
        if active.len() >= 8 {
            let common = active
                .iter()
                .filter(|l| matches!(l.currency.as_deref(), Some("exalted" | "chaos" | "divine")))
                .count();
            if common * 5 < active.len() * 2 {
                return true;
            }
        }
        let converted: Vec<f64> = active
            .iter()
            .filter_map(|l| convert(l.amount?, l.currency.as_deref()?))
            .filter(|v| v.is_finite() && *v > 0.0)
            .collect();
        if converted.len() >= 4
            && let Some(med) = median(converted.clone())
            && med > 0.0
            && converted[0] < med * 0.5
        {
            return true;
        }
        false
    }

    /// The median of PoE 2 `exalted`, `chaos`, and `divine` listings converted into exalted orbs.
    pub fn median_exalted(&self, rates: &crate::ninja::Poe2Rates) -> Option<f64> {
        self.median_converted(|amount, currency| rates.to_exalted(amount, currency))
    }
}

/// The median of `amounts`, when there are enough of them to mean anything.
fn median(mut amounts: Vec<f64>) -> Option<f64> {
    if amounts.len() < 3 {
        return None;
    }
    amounts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let middle = amounts.len() / 2;
    Some(if amounts.len().is_multiple_of(2) {
        (amounts[middle - 1] + amounts[middle]) / 2.0
    } else {
        amounts[middle]
    })
}

impl Pricing {
    /// How long ago the listing went up, coarsely: the trade site answers the moment it was indexed
    /// as an ISO timestamp, and a price check only cares whether a listing is fresh or has been
    /// sitting there for a week.
    pub fn listed(&self) -> Option<String> {
        self.age_seconds().map(age_text)
    }

    /// The age in seconds, for the panel's freshness colour.
    pub fn age_seconds(&self) -> Option<i64> {
        let at = unix_seconds(&self.indexed)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        Some(now.saturating_sub(at))
    }

    pub fn price(&self) -> Option<String> {
        let amount = self.amount?;
        let currency = self.currency.as_deref()?;
        Some(if amount.fract() == 0.0 {
            format!("{amount:.0} {currency}")
        } else {
            format!("{amount:.2} {currency}")
        })
    }

    fn from_listing(listing: Listing) -> Self {
        let is_instant_buyout = listing.listing.fee.is_some();
        let status = if is_instant_buyout {
            // Instantly buyable listings are always online.
            AccountStatus::Online
        } else {
            match listing.listing.account.online.as_ref() {
                Some(online) if online.status.as_deref() == Some("afk") => AccountStatus::Afk,
                Some(_) => AccountStatus::Online,
                None => AccountStatus::Offline,
            }
        };

        Self {
            amount: listing.listing.price.as_ref().map(|price| price.amount),
            currency: listing
                .listing
                .price
                .as_ref()
                .map(|price| price.currency.clone()),
            account: listing.listing.account.name,
            character: listing.listing.account.last_character_name,
            status,
            is_instant_buyout,
            gone: listing.gone,
            in_demand: listing.listing.in_demand,
            // Gems and currency answer `ilvl: 0`, which says nothing; the panel leaves it out.
            item_level: listing.item.ilvl.filter(|level| *level > 0),
            stack_size: listing.item.stack_size,
            corrupted: listing.item.corrupted,
            indexed: listing.listing.indexed,
        }
    }
}

/// Turns a number of seconds into "7 min ago".
pub(crate) fn age_text(elapsed: i64) -> String {
    match elapsed {
        0..=59 => String::from("just now"),
        60..=3599 => format!("{} min ago", elapsed / 60),
        3600..=86_399 => format!("{} h ago", elapsed / 3600),
        _ => format!("{} d ago", elapsed / 86_400),
    }
}

/// The seconds since the epoch for the trade site's `YYYY-MM-DDTHH:MM:SSZ` timestamps.
///
/// Written out instead of pulling in a date crate: the format is fixed, it is always UTC, and it is
/// the only date this build ever reads.
pub(crate) fn unix_seconds(stamp: &str) -> Option<i64> {
    let stamp = stamp.trim_end_matches('Z');
    let (date, time) = stamp.split_once('T')?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;

    let mut time = time.split(':');
    let hour: i64 = time.next()?.parse().ok()?;
    let minute: i64 = time.next()?.parse().ok()?;
    let second: i64 = time.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// Howard Hinnant's `days_from_civil`: the day number of a calendar date, 1970-01-01 being zero.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[derive(Debug, Deserialize)]
struct FetchResponse {
    #[serde(default)]
    result: Vec<Option<Listing>>,
}

#[derive(Debug, Deserialize)]
struct Listing {
    listing: ListingInfo,
    item: ListedItem,
    #[serde(default)]
    gone: bool,
}

#[derive(Debug, Deserialize)]
struct ListingInfo {
    #[serde(default)]
    indexed: String,
    #[serde(default)]
    price: Option<Price>,
    #[serde(default)]
    fee: Option<f64>,
    #[serde(default)]
    in_demand: bool,
    account: Account,
}

#[derive(Debug, Deserialize)]
struct Price {
    amount: f64,
    currency: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Account {
    pub(crate) name: String,
    #[serde(rename = "lastCharacterName", default)]
    last_character_name: Option<String>,
    #[serde(default)]
    pub(crate) online: Option<Online>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Online {
    #[serde(default)]
    pub(crate) status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListedItem {
    #[serde(default)]
    ilvl: Option<u32>,
    #[serde(rename = "stackSize", default)]
    stack_size: Option<u32>,
    #[serde(default)]
    corrupted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{Filters, Query, Status};

    fn priced(amount: f64, currency: &str) -> Pricing {
        Pricing {
            amount: Some(amount),
            currency: Some(currency.to_owned()),
            account: String::from("seller"),
            character: None,
            status: AccountStatus::Online,
            is_instant_buyout: false,
            gone: false,
            in_demand: false,
            item_level: None,
            stack_size: None,
            corrupted: false,
            indexed: String::new(),
        }
    }

    fn page(listings: Vec<Pricing>) -> SearchOutcome {
        SearchOutcome {
            league: String::from("Covens"),
            query_id: String::new(),
            total: listings.len() as u32,
            listings,
            url: String::new(),
        }
    }

    /// The whole point of the rate: one divine listing and two chaos ones are three comparable
    /// prices once the divine is converted, and the median then describes the market instead of a
    /// corner of it.
    #[test]
    fn a_median_pools_chaos_and_divine_at_todays_rate() {
        let page = page(vec![
            priced(1.0, "divine"),
            priced(2.0, "divine"),
            priced(100.0, "chaos"),
        ]);

        // 180, 360 and 100 chaos: the middle one, not the mean.
        assert_eq!(page.median_chaos(180.0), Some(180.0));
        // In one currency there are only two divine prices, so the fallback has nothing to say.
        assert_eq!(page.median_price(), None);
    }

    #[test]
    fn a_median_needs_three_prices_and_leaves_other_currencies_out() {
        let thin = page(vec![priced(1.0, "divine"), priced(100.0, "chaos")]);
        assert_eq!(thin.median_chaos(180.0), None);

        let alchemy = page(vec![
            priced(10.0, "chaos"),
            priced(12.0, "chaos"),
            priced(14.0, "chaos"),
            priced(3.0, "alchemy"),
        ]);
        assert_eq!(alchemy.median_chaos(1.0), Some(12.0));
        // The fallback takes the first listing's currency and needs three of those.
        assert_eq!(alchemy.median_price(), Some((12.0, "chaos")));
    }

    #[test]
    fn listing_timestamps_become_a_coarse_age() {
        // 2026-11-29T01:23:45Z is 1_795_915_425 seconds after the epoch.
        assert_eq!(unix_seconds("2026-11-29T01:23:45Z"), Some(1_795_915_425));

        assert_eq!(age_text(3 * 3600 + 120), "3 h ago");
        assert_eq!(age_text(30), "just now");
        assert_eq!(age_text(7 * 86_400), "7 d ago");

        // Anything unexpected is left out rather than shown as 1970.
        assert_eq!(unix_seconds(""), None);
        assert_eq!(unix_seconds("yesterday"), None);
    }

    fn league(id: &str) -> League {
        League {
            id: id.to_owned(),
            event: false,
            rules: Vec::new(),
        }
    }

    fn with_rules(id: &str, rules: &[&str], event: bool) -> League {
        League {
            id: id.to_owned(),
            event,
            rules: rules
                .iter()
                .map(|id| LeagueRule {
                    id: (*id).to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_softcore_challenge_league_wins() {
        let leagues = [
            league("Standard"),
            league("Hardcore"),
            league("Covens"),
            league("Hardcore Covens"),
            league("Ruthless Covens"),
            league("Hardcore Ruthless Covens"),
        ];
        assert_eq!(pick_league(&leagues).as_deref(), Some("Covens"));
    }

    #[test]
    fn ssf_and_hard_mode_realms_are_skipped() {
        let leagues = [
            league("Standard"),
            with_rules("SSF Covens", &["NoParties"], false),
            with_rules("HardMode Covens", &["HardMode"], false),
            league("Covens"),
        ];
        assert_eq!(pick_league(&leagues).as_deref(), Some("Covens"));
    }

    #[test]
    fn a_hard_mode_event_is_still_searchable() {
        // Hard mode is what an event realm is about, so it is not a reason to skip it.
        let leagues = [
            league("Standard"),
            with_rules("HardMode Event", &["HardMode"], true),
        ];
        assert_eq!(pick_league(&leagues).as_deref(), Some("HardMode Event"));
    }

    #[test]
    fn standard_is_the_fallback_between_leagues() {
        let leagues = [league("Standard"), league("Hardcore")];
        assert_eq!(pick_league(&leagues).as_deref(), Some("Standard"));
        assert_eq!(pick_league(&[]), None);
        assert_eq!(pick_league(&[league("Hardcore")]), None);
    }

    #[test]
    fn league_names_are_path_encoded() {
        assert_eq!(encode_segment("HC SSF Covens"), "HC%20SSF%20Covens");
        assert_eq!(encode_segment("Covens"), "Covens");
    }

    #[test]
    fn error_bodies_are_unwrapped() {
        let body = r#"{"error":{"code":2,"message":"Invalid query"}}"#;
        assert_eq!(api_message(body), "Invalid query");
        assert_eq!(
            api_message("<html>cloudflare</html>"),
            "<html>cloudflare</html>"
        );
    }

    /// The moments, in milliseconds after `now`, at which `count` requests would leave.
    fn schedule(budget: &mut Budget, kind: Kind, count: usize, now: Instant) -> Vec<u128> {
        let mut at = now;
        (0..count)
            .map(|_| {
                at += budget.reserve(kind, at);
                at.duration_since(now).as_millis()
            })
            .collect()
    }

    #[test]
    fn the_published_rules_are_parsed() {
        assert_eq!(
            Rule::parse_list("5:10:60,15:60:300"),
            [
                Rule {
                    scope: RateScope::Ip,
                    max: 5,
                    period: Duration::from_secs(10)
                },
                Rule {
                    scope: RateScope::Ip,
                    max: 15,
                    period: Duration::from_secs(60)
                },
            ]
        );
        // Unreadable entries are dropped instead of becoming a rule of zero requests, which would
        // block the client forever.
        assert!(Rule::parse_list("").is_empty());
        assert!(Rule::parse_list("nonsense").is_empty());
        assert!(Rule::parse_list("0:10:0").is_empty());
        assert!(Rule::parse_list("5:0:0").is_empty());
    }

    #[test]
    fn a_burst_waits_for_the_sites_window_to_roll() {
        let now = Instant::now();

        // Five searches fit in ten seconds; the sixth waits for the first to leave the window.
        let mut budget = Budget::default();
        assert_eq!(
            schedule(&mut budget, Kind::Search, 6, now),
            [0, 0, 0, 0, 0, 10_000]
        );

        // The fetch budget is a different one, so the fetch that belongs to a search does not
        // queue behind it: twelve fit in four seconds.
        let mut budget = Budget::default();
        assert_eq!(budget.reserve(Kind::Search, now), Duration::ZERO);
        assert_eq!(budget.reserve(Kind::Fetch, now), Duration::ZERO);
        assert_eq!(
            schedule(&mut budget, Kind::Fetch, 12, now),
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4_000]
        );
    }

    #[test]
    fn a_sustained_burst_waits_for_the_longer_window() {
        let now = Instant::now();
        let mut budget = Budget::default();
        // Five per ten seconds allows fifteen in half a minute, but the site also allows only
        // fifteen per minute: the sixteenth search waits for the first five to age out.
        let mut expected = vec![0u128; 5];
        expected.extend([10_000u128; 5]);
        expected.extend([20_000u128; 5]);
        expected.extend([60_000u128; 5]);
        assert_eq!(schedule(&mut budget, Kind::Search, 20, now), expected);
    }

    #[test]
    fn a_published_budget_replaces_the_fallback() {
        let now = Instant::now();
        let mut budget = Budget::default();
        budget.learn(Kind::Search, Rule::parse_list("2:10:60"), now);
        assert_eq!(schedule(&mut budget, Kind::Search, 3, now), [0, 0, 10_000]);
    }

    #[test]
    fn window_pad_adds_cushion_to_live_budget() {
        let now = Instant::now();
        let mut budget = Budget::with_pad(WINDOW_PAD);
        assert_eq!(
            schedule(&mut budget, Kind::Search, 6, now),
            [0, 0, 0, 0, 0, 10_500]
        );
    }

    #[test]
    fn a_pause_holds_only_its_own_endpoint() {
        let now = Instant::now();
        let mut budget = Budget::default();
        budget.pause_kind(Kind::Search, Duration::from_secs(5), now);
        assert_eq!(budget.reserve(Kind::Search, now).as_secs(), 5);
        assert_eq!(budget.reserve(Kind::Fetch, now), Duration::ZERO);
        // A second, shorter pause does not shorten the first one.
        budget.pause_kind(Kind::Search, Duration::from_secs(1), now);
        assert_eq!(budget.reserve(Kind::Search, now).as_secs(), 5);

        // Once it has passed, nothing is held back and the rest of it is nothing.
        assert_eq!(
            budget.pause_remaining(Kind::Search, now + Duration::from_secs(5)),
            Duration::ZERO
        );
        assert_eq!(
            budget.pause_remaining(Kind::Search, now),
            Duration::from_secs(5)
        );
    }

    /// A client that will not be contacted: every test drives the budget with a closure instead.
    fn offline_client() -> Client {
        Client::with_base("http://127.0.0.1:9")
    }

    #[test]
    fn a_rate_limit_answer_is_waited_out_and_retried_once() {
        let client = offline_client();
        let mut attempts = 0;
        let mut notices = Vec::new();
        let result = client.call(
            Game::Poe1,
            Kind::Search,
            &CancelToken::new(),
            &mut |notice| notices.push(notice),
            || {
                attempts += 1;
                if attempts == 1 {
                    // A zero wait keeps the test instant; the header path itself is the point.
                    Ok(HttpOutcome::RateLimited {
                        retry_after: Some(0),
                        rules: Vec::new(),
                        states: Vec::new(),
                    })
                } else {
                    Ok(HttpOutcome::Ok {
                        value: 7,
                        rules: Vec::new(),
                        states: Vec::new(),
                    })
                }
            },
        );
        assert_eq!(result.unwrap(), 7);
        assert_eq!(attempts, 2);
        assert_eq!(notices, [Notice::RateLimited { wait_seconds: 0 }]);
    }

    #[test]
    fn a_second_rate_limit_answer_is_reported_instead_of_retried_again() {
        let client = offline_client();
        let mut attempts = 0;
        let mut notices = Vec::new();
        let result = client.call(
            Game::Poe1,
            Kind::Search,
            &CancelToken::new(),
            &mut |notice| notices.push(notice),
            || -> Result<HttpOutcome<u32>, Error> {
                attempts += 1;
                Ok(HttpOutcome::RateLimited {
                    retry_after: Some(0),
                    rules: Vec::new(),
                    states: Vec::new(),
                })
            },
        );
        assert!(matches!(
            result,
            Err(Error::RateLimited {
                retry_after: Some(0)
            })
        ));
        assert_eq!(attempts, 2);
        assert_eq!(notices, [Notice::RateLimited { wait_seconds: 0 }]);
    }

    #[test]
    fn a_wait_longer_than_a_price_check_is_not_waited_out() {
        let client = offline_client();
        let mut attempts = 0;
        let mut notices = Vec::new();
        let result = client.call(
            Game::Poe1,
            Kind::Search,
            &CancelToken::new(),
            &mut |notice| notices.push(notice),
            || {
                attempts += 1;
                Ok(HttpOutcome::<u32>::RateLimited {
                    retry_after: Some(600),
                    rules: Vec::new(),
                    states: Vec::new(),
                })
            },
        );
        // The panel shows "try again in 600 s" instead of holding the worker for ten minutes.
        assert!(matches!(
            result,
            Err(Error::RateLimited {
                retry_after: Some(600)
            })
        ));
        assert_eq!(attempts, 1);
        assert!(notices.is_empty());
    }

    #[test]
    fn rate_limit_429_learns_rules_and_pauses_long_ban() {
        let client = offline_client();
        let mut notices = Vec::new();
        let result = client.call(
            Game::Poe2,
            Kind::Search,
            &CancelToken::new(),
            &mut |notice| notices.push(notice),
            || {
                Ok(HttpOutcome::<u32>::RateLimited {
                    retry_after: Some(120),
                    rules: Rule::parse_list("5:10:60,15:60:300,30:300:1800,600:21600:3600"),
                    states: RuleState::parse_list("5:10:120,10:60:0,12:300:0,40:21600:0"),
                })
            },
        );
        assert!(matches!(
            result,
            Err(Error::RateLimited {
                retry_after: Some(120)
            })
        ));
        let budget = client.budgets[game_index(Game::Poe2)].lock().unwrap();
        let now = Instant::now();
        assert!(budget.pause_remaining(Kind::Search, now) >= Duration::from_secs(119));
        assert_eq!(budget.pause_remaining(Kind::Fetch, now), Duration::ZERO);
        assert_eq!(budget.buckets[Kind::Search.index()].len(), 4);
    }

    /// Runs a two-answer HTTP server: a `429` with `Retry-After: 0`, then a search result.
    ///
    /// It keeps the test honest about the whole path — the header parsing, the retry and the
    /// decode — instead of only the closure `call` receives.
    fn rate_limited_once() -> String {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            // The connections stay open until both answers are written: closing a socket that
            // still holds an unread request body resets the connection and the answer is lost.
            let found = r#"{"id":"abc","total":1,"result":["one"]}"#;
            let mut open = Vec::new();
            for answer in [
                String::from(
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{found}",
                    found.len()
                ),
            ] {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(answer.as_bytes());
                let _ = stream.flush();
                open.push(stream);
            }
            drop(open);
        });
        base
    }

    #[test]
    fn a_rate_limited_search_is_retried_through_the_http_client() {
        let client = Client::with_base(rate_limited_once());
        let request = SearchRequest::sorted_by_price(Query {
            status: Status {
                option: String::from("online"),
            },
            name: None,
            base_type: Some(String::from("Chaos Orb")),
            stats: Vec::new(),
            filters: Filters::default(),
        });

        let mut notices = Vec::new();
        let found = client
            .search_notified("Covens", &request, &mut |notice| notices.push(notice))
            .unwrap();
        assert_eq!(found.id, "abc");
        assert_eq!(found.result, ["one"]);
        assert_eq!(notices, [Notice::RateLimited { wait_seconds: 0 }]);
    }

    #[test]
    fn prices_keep_their_currency() {
        let pricing = Pricing {
            amount: Some(3.5),
            currency: Some(String::from("divine")),
            account: String::from("someone"),
            character: None,
            status: AccountStatus::Online,
            is_instant_buyout: false,
            gone: false,
            in_demand: false,
            item_level: None,
            stack_size: None,
            corrupted: false,
            indexed: String::new(),
        };
        assert_eq!(pricing.price().as_deref(), Some("3.50 divine"));
    }

    #[test]
    fn picks_the_softcore_poe2_league_and_builds_trade2_urls() {
        let leagues = vec![
            Trade2League {
                id: String::from("Conquerors of Wraeclast"),
            },
            Trade2League {
                id: String::from("HC Conquerors of Wraeclast"),
            },
            Trade2League {
                id: String::from("Standard"),
            },
            Trade2League {
                id: String::from("Hardcore"),
            },
        ];
        assert_eq!(
            pick_poe2_league(&leagues).as_deref(),
            Some("Conquerors of Wraeclast")
        );
        let client = Client::new();
        assert_eq!(
            client.search_url_for(Game::Poe2, "Conquerors of Wraeclast", "xyz"),
            "https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast/xyz"
        );
        assert_eq!(
            client.search_url_for(Game::Poe1, "Covens", "xyz"),
            "https://www.pathofexile.com/trade/search/Covens/xyz"
        );
    }

    #[test]
    fn a_poe2_median_pools_exalted_chaos_and_divine() {
        let outcome = SearchOutcome {
            league: String::from("Conquerors of Wraeclast"),
            query_id: String::new(),
            total: 3,
            url: String::new(),
            listings: vec![
                Pricing {
                    amount: Some(100.0),
                    currency: Some(String::from("exalted")),
                    account: String::new(),
                    character: None,
                    status: AccountStatus::Online,
                    is_instant_buyout: false,
                    gone: false,
                    in_demand: false,
                    item_level: None,
                    stack_size: None,
                    corrupted: false,
                    indexed: String::new(),
                },
                Pricing {
                    amount: Some(20.0),
                    currency: Some(String::from("chaos")),
                    account: String::new(),
                    character: None,
                    status: AccountStatus::Online,
                    is_instant_buyout: false,
                    gone: false,
                    in_demand: false,
                    item_level: None,
                    stack_size: None,
                    corrupted: false,
                    indexed: String::new(),
                },
                Pricing {
                    amount: Some(1.0),
                    currency: Some(String::from("divine")),
                    account: String::new(),
                    character: None,
                    status: AccountStatus::Online,
                    is_instant_buyout: false,
                    gone: false,
                    in_demand: false,
                    item_level: None,
                    stack_size: None,
                    corrupted: false,
                    indexed: String::new(),
                },
            ],
        };
        let rates = crate::ninja::Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 20.0,
        };
        // 100 ex, 20 c (= 200 ex), 1 div (= 200 ex) -> median 200 ex.
        assert_eq!(outcome.median_exalted(&rates), Some(200.0));
    }

    #[test]
    fn unique_sellers_counts_distinct_non_empty_accounts() {
        let mut a = priced(10.0, "chaos");
        a.account = String::from("alice");
        let mut b = priced(12.0, "chaos");
        b.account = String::from("bob");
        let mut a2 = priced(15.0, "chaos");
        a2.account = String::from("alice");
        let mut blank = priced(18.0, "chaos");
        blank.account = String::new();
        assert_eq!(page(vec![a, b, a2, blank]).unique_sellers(), 2);
    }

    #[test]
    fn rule_state_syncs_server_hits_and_penalties() {
        let states = RuleState::parse_list("5:10:0,6:60:15");
        assert_eq!(states.len(), 2);
        assert_eq!(states[0].hits, 5);
        assert_eq!(states[1].penalty, Duration::from_secs(15));

        let mut budget = Budget::default();
        let now = Instant::now();
        budget.sync_state(Kind::Search, &states, now);
        assert!(budget.pause_remaining(Kind::Search, now) >= Duration::from_secs(14));
        assert_eq!(
            budget.buckets[Kind::Search.index()][0].external,
            Some((5, now))
        );
        assert_eq!(
            budget.buckets[Kind::Search.index()][1].external,
            Some((6, now))
        );
    }

    /// Regression for the 40-300s fake pacing wait after 2-3 searches: GGG's 6-hour counter
    /// (`40:21600:0`) must stay inside its own bucket instead of being inserted into the 10s/60s/300s
    /// sliding windows.
    #[test]
    fn long_window_server_state_does_not_block_short_windows() {
        let now = Instant::now();
        let mut budget = Budget::default();
        budget.learn(
            Kind::Search,
            Rule::parse_list("5:10:60,15:60:300,30:300:1800,600:21600:3600"),
            now,
        );
        assert_eq!(budget.try_reserve(Kind::Search, now), None);
        budget.sync_state(
            Kind::Search,
            &RuleState::parse_list("1:10:0,1:60:0,2:300:0,40:21600:0"),
            now,
        );

        // Four more searches fit immediately within the 5:10 window.
        for _ in 0..4 {
            assert_eq!(budget.try_reserve(Kind::Search, now), None);
        }
        // The sixth waits only for the 10s window, never the 300s/21600s window.
        assert_eq!(
            budget.try_reserve(Kind::Search, now),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn cancelled_request_spends_no_budget_slot() {
        let client = offline_client();
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut attempts = 0;
        let result = client.call(Game::Poe1, Kind::Search, &cancel, &mut |_| {}, || {
            attempts += 1;
            Ok(HttpOutcome::Ok {
                value: 1,
                rules: Vec::new(),
                states: Vec::new(),
            })
        });
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(attempts, 0);
        let budget = client.budgets[0].lock().unwrap();
        assert!(
            budget.buckets[Kind::Search.index()]
                .iter()
                .all(|bucket| bucket.local_sent.is_empty())
        );
    }

    #[test]
    fn account_and_ip_rate_limits_are_tracked_independently() {
        let now = Instant::now();
        let mut budget = Budget::default();
        let mut rules = Rule::parse_scoped(RateScope::Ip, "5:10:60");
        rules.extend(Rule::parse_scoped(RateScope::Account, "2:10:60"));
        budget.learn(Kind::Search, rules, now);

        let mut states = RuleState::parse_scoped(RateScope::Ip, "1:10:0");
        states.extend(RuleState::parse_scoped(RateScope::Account, "2:10:0"));
        budget.sync_state(Kind::Search, &states, now);

        let buckets = &budget.buckets[Kind::Search.index()];
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].scope, RateScope::Ip);
        assert_eq!(buckets[0].external, Some((1, now)));
        assert_eq!(buckets[1].scope, RateScope::Account);
        assert_eq!(buckets[1].external, Some((2, now)));
        // Account bucket is full (2/2), so the next search must wait for the 10s window.
        assert_eq!(
            budget.try_reserve(Kind::Search, now),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn price_check_progressive_reports_search_match_before_fetch() {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let search_body = r#"{"id":"qid123","total":42,"result":["item1"]}"#;
            let fetch_body = r#"{"result":[{"listing":{"indexed":"2026-12-19T12:00:00Z","price":{"amount":5,"currency":"exalted"},"account":{"name":"seller"}},"item":{"ilvl":70,"corrupted":false}}]}"#;
            for body in [search_body, fetch_body] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = [0u8; 4096];
                let _ = stream.read(&mut req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
        });

        let client = Client::with_base(&base);
        let request = SearchRequest::sorted_by_price(Query {
            status: Status {
                option: String::from("available"),
            },
            name: None,
            base_type: Some(String::from("Gold Ring")),
            stats: Vec::new(),
            filters: Filters::default(),
        });
        let mut progress_events = Vec::new();
        let outcome = client
            .price_check_progressive(
                Game::Poe2,
                "Conquerors",
                &request,
                &CancelToken::new(),
                &mut |p| progress_events.push(p),
                &mut |_| {},
            )
            .unwrap();
        handle.join().unwrap();

        assert_eq!(progress_events.len(), 1);
        assert_eq!(progress_events[0].total, 42);
        assert_eq!(
            progress_events[0].url,
            format!("{base}/trade2/search/poe2/Conquerors/qid123")
        );
        assert_eq!(outcome.total, 42);
        assert_eq!(outcome.listings.len(), 1);
    }

    #[test]
    fn gone_listings_grouping_and_price_fix_detector() {
        let mut stale = priced(1.0, "exalted");
        stale.gone = true;
        let mut a1 = priced(10.0, "exalted");
        a1.account = String::from("alice");
        let mut a2 = priced(10.0, "exalted");
        a2.account = String::from("alice");
        let mut b = priced(12.0, "exalted");
        b.account = String::from("bob");
        let mut c = priced(12.0, "exalted");
        c.account = String::from("carol");
        let outcome = page(vec![stale, a1, a2, b, c]);

        assert_eq!(outcome.median_price(), Some((11.0, "exalted")));
        assert_eq!(outcome.unique_sellers(), 3);
        let grouped = outcome.grouped_listings();
        assert_eq!(grouped.len(), 3);
        assert_eq!(grouped[0].count, 2);

        // Classic bait listing: 1 ex vs median 10 ex.
        let baited = page(vec![
            priced(1.0, "exalted"),
            priced(9.0, "exalted"),
            priced(10.0, "exalted"),
            priced(10.0, "exalted"),
            priced(11.0, "exalted"),
        ]);
        assert!(baited.is_likely_price_fixed(|a, c| (c == "exalted").then_some(a)));
    }
}
