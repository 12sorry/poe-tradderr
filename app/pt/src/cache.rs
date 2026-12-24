//! In-memory and on-disk caches for game data, active trade leagues, currency rates,
//! `poe.ninja` overviews, and recent trade searches.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use pt_data::{Data, Game};
use pt_item::Item;
use pt_trade::{NinjaQuote, Poe2Overview, Poe2Rates, SearchOutcome};

use crate::lang::Lang;

/// Short in-memory cache for identical trade search bodies so toggling a filter back and forth
/// does not spend another GGG search slot.
pub(crate) const SEARCH_CACHE_TTL: Duration = Duration::from_secs(60);
pub(crate) const SEARCH_CACHE_MAX: usize = 64;

type DataCache = HashMap<(Game, String), Arc<Data>>;

/// The game data is loaded once per `(game, client language)`.
static GAME_DATA: OnceLock<Mutex<DataCache>> = OnceLock::new();

/// Parses item text for `game` in the client language it was copied in.
pub(crate) fn parse_item(game: Game, text: &str, lang: &str) -> Result<Item, String> {
    let data = game_data(game, lang)?;
    pt_item::parse(text, &data).map_err(|error| error.to_string())
}

pub(crate) fn unsupported_language_error(lang_tag: &str, ui_lang: Option<&Lang>) -> String {
    let supported = pt_data::SUPPORTED_LANGUAGES.join(", ");
    match ui_lang {
        Some(lang) => lang.f2("pt.unsupported_language", lang_tag, supported),
        None => {
            format!("client language {lang_tag:?} is not supported yet (supported: {supported})")
        }
    }
}

pub(crate) fn game_data(game: Game, lang: &str) -> Result<Arc<Data>, String> {
    if !pt_data::is_supported_language(lang) {
        return Err(unsupported_language_error(lang, None));
    }
    let cache = GAME_DATA.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (game, lang.to_owned());
    if let Some(data) = cache.get(&key) {
        return Ok(Arc::clone(data));
    }

    let root = data_root();
    let data = Arc::new(Data::load_for(&root, game, lang).map_err(|error| {
        format!(
            "cannot load {} data from {}: {error}",
            game.label(),
            root.display()
        )
    })?);
    cache.insert(key, Arc::clone(&data));
    Ok(data)
}

/// Where `cargo data-sync` put the snapshots, in the order a launch from a desktop entry needs it:
///
/// 1. `PT_DATA_DIR`, for anything unusual;
/// 2. `./data`, when started from the repository;
/// 3. `data` next to the executable;
/// 4. `<prefix>/share/poe-tradderr/data`, i.e. `/usr/local/bin/poetradderr` →
///    `/usr/local/share/poe-tradderr/data`;
/// 5. `$XDG_DATA_HOME/poe-tradderr/data`, i.e. a user install with the binary in `~/.local/bin`.
///
/// A desktop entry has no working directory to speak of, so the last two are what make a launcher
/// click work at all; the first two keep `cargo run` and the repository as they were.
pub(crate) fn data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("PT_DATA_DIR") {
        return PathBuf::from(dir);
    }

    let local = PathBuf::from("data");
    if has_snapshot(&local) {
        return local;
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));

    if let Some(dir) = &exe_dir {
        let next_to_exe = dir.join("data");
        if has_snapshot(&next_to_exe) {
            return next_to_exe;
        }

        // `<prefix>/bin/poetradderr` next to `<prefix>/share/poe-tradderr/data`.
        let shared = dir.join("../share/poe-tradderr/data");
        if has_snapshot(&shared) {
            return shared;
        }
    }

    if let Some(dir) = xdg_data_home() {
        let user = dir.join("poe-tradderr/data");
        if has_snapshot(&user) {
            return user;
        }
    }

    local
}

/// `$XDG_DATA_HOME`, or `~/.local/share` when it is not set.
fn xdg_data_home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".local/share"))
}

fn has_snapshot(dir: &Path) -> bool {
    dir.join("poe1/en/items.ndjson").exists()
        || dir.join("poe2/en/items.ndjson").exists()
        || dir.join("en/items.ndjson").exists()
}

/// How long a cached league name stays fresh before re-checking the API (P1-7).
const LEAGUE_TTL: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Debug, Clone)]
struct CachedLeague {
    name: String,
    at: Instant,
}

impl CachedLeague {
    fn fresh(&self) -> bool {
        self.at.elapsed() < LEAGUE_TTL
    }
}

/// The league every price check searches per game: `PT_LEAGUE` if the player set it, otherwise the
/// current challenge league, refreshed every few hours. If a refresh fails, the last known league
/// for that game stays in use.
static TRADE_LEAGUE: OnceLock<Mutex<HashMap<Game, CachedLeague>>> = OnceLock::new();

pub(crate) fn clear_league_cache() {
    if let Some(cache) = TRADE_LEAGUE.get() {
        cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

pub(crate) fn search_league(
    client: &pt_trade::Client,
    game: Game,
    configured: Option<&str>,
) -> Result<String, String> {
    if let Some(league) = std::env::var_os("PT_LEAGUE") {
        let league = league.to_string_lossy().trim().to_owned();
        if !league.is_empty() {
            return Ok(league);
        }
    }
    if let Some(league) = configured
        && !league.trim().is_empty()
    {
        return Ok(league.trim().to_owned());
    }

    let cache = TRADE_LEAGUE.get_or_init(|| Mutex::new(HashMap::new()));
    let last = {
        let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.get(&game).cloned()
    };
    if let Some(entry) = &last
        && entry.fresh()
    {
        return Ok(entry.name.clone());
    }

    match client.default_league_for(game) {
        Ok(league) => {
            tracing::info!(game = %game.label(), %league, "price checks search this league");
            let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                game,
                CachedLeague {
                    name: league.clone(),
                    at: Instant::now(),
                },
            );
            Ok(league)
        }
        Err(error) => {
            if let Some(entry) = last {
                tracing::warn!(%error, game = %game.label(), league = %entry.name, "league refresh failed; keeping cached league");
                Ok(entry.name)
            } else {
                Err(error.to_string())
            }
        }
    }
}

/// How long a divine rate stays usable. The exchange moves by a few percent a day, so a quarter of
/// an hour old rate is still today's rate; asking again for every price check would spend the
/// exchange budget on numbers that did not change.
const RATE_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone)]
struct DivineRate {
    league: String,
    chaos_per_divine: f64,
    at: Instant,
}

impl DivineRate {
    /// Whether this rate may be used for a price check in `league` without asking the exchange.
    fn fresh(&self, league: &str) -> bool {
        self.league == league && self.at.elapsed() < RATE_TTL
    }
}

static DIVINE_RATE: OnceLock<Mutex<Option<DivineRate>>> = OnceLock::new();

fn rate_cache() -> &'static Mutex<Option<DivineRate>> {
    DIVINE_RATE.get_or_init(|| Mutex::new(None))
}

/// Today's divine price in chaos, fetched from the exchange when the cached one is stale.
///
/// The rate is what lets the median pool chaos and divine listings. A failed fetch keeps the last
/// rate for the same league: yesterday's number still beats refusing to show a median, and a rate
/// from another league would be a wrong number rather than an old one.
pub(crate) fn divine_rate(
    client: &pt_trade::Client,
    league: &str,
    notice: &mut dyn FnMut(pt_trade::Notice),
) -> Option<f64> {
    let last = {
        let cache = rate_cache().lock().unwrap_or_else(PoisonError::into_inner);
        cache.clone().filter(|rate| rate.league == league)
    };
    if let Some(rate) = &last
        && rate.fresh(league)
    {
        return Some(rate.chaos_per_divine);
    }

    let fetched = client
        .exchange_notified(league, &pt_trade::build_rate_request(), notice)
        .map_err(|error| error.to_string())
        .and_then(|outcome| {
            outcome
                .median_rate()
                .ok_or_else(|| String::from("too few offers to name a divine price"))
        });

    match fetched {
        Ok(chaos_per_divine) => {
            let mut cache = rate_cache().lock().unwrap_or_else(PoisonError::into_inner);
            *cache = Some(DivineRate {
                league: league.to_owned(),
                chaos_per_divine,
                at: Instant::now(),
            });
            drop(cache);
            store_disk_poe1_rate(league, chaos_per_divine);
            Some(chaos_per_divine)
        }
        Err(error) => {
            tracing::warn!(%error, "no divine rate; the median stays in its listed currency");
            last.map(|rate| rate.chaos_per_divine)
        }
    }
}

/// How long persisted exchange rates on disk stay usable across restarts.
const DISK_RATE_MAX_AGE_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DiskPoe1Rate {
    league: String,
    chaos_per_divine: f64,
    saved_unix: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DiskPoe2Rate {
    league: String,
    rates: Poe2Rates,
    saved_unix: u64,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
struct DiskRates {
    #[serde(default)]
    poe1: HashMap<String, DiskPoe1Rate>,
    #[serde(default)]
    poe2: HashMap<String, DiskPoe2Rate>,
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn rates_cache_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir).join("poe-tradderr/rates.json"));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".cache/poe-tradderr/rates.json"))
}

fn load_disk_rates(path: &Path, now_unix: u64) -> DiskRates {
    let Ok(text) = std::fs::read_to_string(path) else {
        return DiskRates::default();
    };
    let mut rates: DiskRates = serde_json::from_str(&text).unwrap_or_default();
    rates.poe1.retain(|_, entry| {
        entry.chaos_per_divine.is_finite()
            && entry.chaos_per_divine > 0.0
            && now_unix.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS
    });
    rates.poe2.retain(|_, entry| {
        entry.rates.is_valid() && now_unix.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS
    });
    rates
}

fn save_disk_rates(path: &Path, rates: &DiskRates) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_string_pretty(rates) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn disk_rates() -> &'static Mutex<DiskRates> {
    static DISK_RATES: OnceLock<Mutex<DiskRates>> = OnceLock::new();
    DISK_RATES.get_or_init(|| {
        let loaded = rates_cache_path()
            .map(|path| load_disk_rates(&path, now_unix_secs()))
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn store_disk_poe1_rate(league: &str, chaos_per_divine: f64) {
    let mut rates = disk_rates().lock().unwrap_or_else(PoisonError::into_inner);
    rates.poe1.insert(
        league.to_owned(),
        DiskPoe1Rate {
            league: league.to_owned(),
            chaos_per_divine,
            saved_unix: now_unix_secs(),
        },
    );
    if let Some(path) = rates_cache_path() {
        save_disk_rates(&path, &rates);
    }
}

fn store_disk_poe2_rate(league: &str, value: Poe2Rates) {
    if !value.is_valid() {
        return;
    }
    let mut rates = disk_rates().lock().unwrap_or_else(PoisonError::into_inner);
    rates.poe2.insert(
        league.to_owned(),
        DiskPoe2Rate {
            league: league.to_owned(),
            rates: value,
            saved_unix: now_unix_secs(),
        },
    );
    if let Some(path) = rates_cache_path() {
        save_disk_rates(&path, &rates);
    }
}

/// The last divine rate for `league`, read without touching the network: the panel asks for this
/// while it draws, falling back to the persisted disk cache right after startup.
pub(crate) fn cached_divine_rate(league: &str) -> Option<f64> {
    let in_memory = {
        let cache = rate_cache().lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .as_ref()
            .filter(|rate| rate.league == league)
            .map(|rate| rate.chaos_per_divine)
    };
    if in_memory.is_some() {
        return in_memory;
    }
    let now = now_unix_secs();
    disk_rates()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .poe1
        .get(league)
        .filter(|entry| now.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS)
        .map(|entry| entry.chaos_per_divine)
}

#[derive(Debug, Clone)]
struct CachedOverview {
    overview: Arc<Poe2Overview>,
    at: Instant,
}

impl CachedOverview {
    fn fresh(&self) -> bool {
        self.at.elapsed() < RATE_TTL
    }
}

type NinjaCache = HashMap<(String, String), CachedOverview>;

fn ninja_cache() -> &'static Mutex<NinjaCache> {
    static POE2_NINJA: OnceLock<Mutex<NinjaCache>> = OnceLock::new();
    POE2_NINJA.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loads a `poe.ninja` PoE 2 exchange overview with a 15-minute cache, keeping the last snapshot
/// if a refresh fails.
pub(crate) fn poe2_overview_cached(
    client: &pt_trade::Client,
    league: &str,
    overview_type: &str,
) -> Result<Arc<Poe2Overview>, String> {
    let key = (league.to_owned(), overview_type.to_owned());
    let last = {
        let cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
        cache.get(&key).cloned()
    };
    if let Some(entry) = &last
        && entry.fresh()
    {
        return Ok(Arc::clone(&entry.overview));
    }

    match client.poe2_overview(league, overview_type) {
        Ok(overview) => {
            let overview = Arc::new(overview);
            let mut cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                key,
                CachedOverview {
                    overview: Arc::clone(&overview),
                    at: Instant::now(),
                },
            );
            drop(cache);
            if overview_type == "Currency" {
                store_disk_poe2_rate(league, overview.rates);
            }
            Ok(overview)
        }
        Err(error) => {
            tracing::warn!(%error, league, overview_type, "poe.ninja refresh failed");
            last.map(|entry| entry.overview)
                .ok_or_else(|| error.to_string())
        }
    }
}

/// Cached PoE 2 exalted/chaos per divine rates for `league`, without touching the network.
pub(crate) fn cached_poe2_rates(league: &str) -> Option<Poe2Rates> {
    let in_memory = {
        let cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
        let key = (league.to_owned(), String::from("Currency"));
        cache
            .get(&key)
            .map(|entry| entry.overview.rates)
            .filter(Poe2Rates::is_valid)
    };
    if in_memory.is_some() {
        return in_memory;
    }
    let now = now_unix_secs();
    disk_rates()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .poe2
        .get(league)
        .filter(|entry| {
            entry.rates.is_valid() && now.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS
        })
        .map(|entry| entry.rates)
}

/// Looks up a PoE 2 stackable quote in `poe.ninja`, falling back to `Currency` if a more specific
/// overview type did not list it.
pub(crate) fn ninja_quote_for(
    client: &pt_trade::Client,
    league: &str,
    overview_type: &str,
    item: &Item,
) -> Result<NinjaQuote, String> {
    let overview = poe2_overview_cached(client, league, overview_type)?;
    if let Some(quote) = overview.lookup(item.info.trade_tag.as_deref(), &item.info.ref_name) {
        return Ok(quote.clone());
    }
    if overview_type != "Currency" {
        let currency = poe2_overview_cached(client, league, "Currency")?;
        if let Some(quote) = currency.lookup(item.info.trade_tag.as_deref(), &item.info.ref_name) {
            return Ok(quote.clone());
        }
    }
    Err(format!("{} is not listed on poe.ninja", item.info.ref_name))
}

#[derive(Debug, Clone)]
struct CachedSearch {
    outcome: SearchOutcome,
    at: Instant,
}

type SearchCacheKey = (Game, String, String);

#[derive(Debug, Default)]
pub(crate) struct SearchCache {
    entries: HashMap<SearchCacheKey, CachedSearch>,
}

impl SearchCache {
    pub(crate) fn get(&mut self, key: &SearchCacheKey, now: Instant) -> Option<SearchOutcome> {
        let entry = self.entries.get(key)?;
        if now.saturating_duration_since(entry.at) < SEARCH_CACHE_TTL {
            Some(entry.outcome.clone())
        } else {
            self.entries.remove(key);
            None
        }
    }

    pub(crate) fn insert(&mut self, key: SearchCacheKey, outcome: SearchOutcome, now: Instant) {
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.at) < SEARCH_CACHE_TTL);
        if self.entries.len() >= SEARCH_CACHE_MAX
            && !self.entries.contains_key(&key)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, CachedSearch { outcome, at: now });
    }
}

pub(crate) fn search_cache() -> &'static Mutex<SearchCache> {
    static SEARCH_CACHE: OnceLock<Mutex<SearchCache>> = OnceLock::new();
    SEARCH_CACHE.get_or_init(|| Mutex::new(SearchCache::default()))
}

/// Cached PoE 2 market rate, preferring the full `poe.ninja` `Currency` overview so secondary
/// currencies (`annul`, `regal`, `alch`, `greater-*`) convert automatically.
pub(crate) fn cached_poe2_market_rate(league: &str) -> Option<MarketRate> {
    let in_memory = {
        let cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
        let key = (league.to_owned(), String::from("Currency"));
        cache
            .get(&key)
            .map(|entry| Arc::clone(&entry.overview))
            .filter(|ov| ov.rates.is_valid())
    };
    if let Some(overview) = in_memory {
        return Some(MarketRate::Poe2Overview(overview));
    }
    cached_poe2_rates(league).map(MarketRate::Poe2)
}

/// Market conversion rate for pooling mixed listing currencies into one median.
#[derive(Debug, Clone)]
pub(crate) enum MarketRate {
    Poe1(f64),
    Poe2(Poe2Rates),
    Poe2Overview(Arc<Poe2Overview>),
}

impl MarketRate {
    pub(crate) fn is_valid(&self) -> bool {
        match self {
            MarketRate::Poe1(rate) => rate.is_finite() && *rate > 0.0,
            MarketRate::Poe2(rates) => rates.is_valid(),
            MarketRate::Poe2Overview(overview) => overview.rates.is_valid(),
        }
    }

    pub(crate) fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        if !amount.is_finite() {
            return None;
        }
        match self {
            MarketRate::Poe1(chaos_per_divine) => {
                if !chaos_per_divine.is_finite() || *chaos_per_divine <= 0.0 {
                    return None;
                }
                if from == to {
                    return Some(amount);
                }
                match (from, to) {
                    ("divine", "chaos") => Some(amount * chaos_per_divine),
                    ("chaos", "divine") => Some(amount / chaos_per_divine),
                    _ => None,
                }
            }
            MarketRate::Poe2(rates) => rates.convert(amount, from, to),
            MarketRate::Poe2Overview(overview) => overview.convert(amount, from, to),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn market(listings: Vec<pt_trade::Pricing>) -> SearchOutcome {
        SearchOutcome {
            league: String::from("Covens"),
            query_id: String::new(),
            total: listings.len() as u32,
            listings,
            url: String::new(),
        }
    }

    fn priced(amount: f64, currency: &str) -> pt_trade::Pricing {
        pt_trade::Pricing {
            amount: Some(amount),
            currency: Some(currency.to_owned()),
            account: String::from("seller"),
            character: None,
            status: pt_trade::AccountStatus::Online,
            is_instant_buyout: false,
            gone: false,
            in_demand: false,
            item_level: None,
            stack_size: None,
            corrupted: false,
            indexed: String::new(),
        }
    }

    #[test]
    fn a_rate_is_fresh_for_one_league_and_a_quarter_of_an_hour() {
        let now = Instant::now();
        let rate = DivineRate {
            league: String::from("Covens"),
            chaos_per_divine: 180.0,
            at: now,
        };
        assert!(rate.fresh("Covens"));
        assert!(!rate.fresh("Standard"), "another league has another price");

        let old = DivineRate {
            at: now - RATE_TTL - Duration::from_secs(1),
            ..rate
        };
        assert!(!old.fresh("Covens"));
    }

    #[test]
    fn unsupported_client_language_returns_explicit_error() {
        let Err(err) = game_data(Game::Poe2, "de") else {
            panic!("expected unsupported language error");
        };
        assert!(err.contains("de"), "unexpected error: {err}");
        assert!(
            err.contains("en, ru, ko, cmn-Hant"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn search_cache_hits_expires_and_evicts_oldest() {
        let now = Instant::now();
        let mut cache = SearchCache::default();
        let key = (Game::Poe2, String::from("Test"), String::from("q1"));
        let outcome = market(vec![priced(10.0, "exalted")]);

        cache.insert(key.clone(), outcome, now);
        assert!(cache.get(&key, now + Duration::from_secs(30)).is_some());
        assert!(cache.get(&key, now + SEARCH_CACHE_TTL).is_none());

        for i in 0..=SEARCH_CACHE_MAX {
            let k = (Game::Poe2, String::from("Test"), format!("k{i}"));
            cache.insert(k, market(Vec::new()), now + Duration::from_millis(i as u64));
        }
        assert_eq!(cache.entries.len(), SEARCH_CACHE_MAX);
        assert!(
            cache
                .get(
                    &(Game::Poe2, String::from("Test"), String::from("k0")),
                    now + Duration::from_secs(1)
                )
                .is_none()
        );
        assert!(
            cache
                .get(
                    &(
                        Game::Poe2,
                        String::from("Test"),
                        format!("k{SEARCH_CACHE_MAX}")
                    ),
                    now + Duration::from_secs(1)
                )
                .is_some()
        );
    }

    #[test]
    fn disk_rate_cache_round_trips_and_expires_old_entries() {
        let path = std::env::temp_dir().join(format!(
            "poe-tradderr-rates-test-{}-{}.json",
            std::process::id(),
            now_unix_secs()
        ));
        let now = 1_800_000_000;
        let mut rates = DiskRates::default();
        rates.poe1.insert(
            String::from("Fresh"),
            DiskPoe1Rate {
                league: String::from("Fresh"),
                chaos_per_divine: 180.0,
                saved_unix: now - 60,
            },
        );
        rates.poe1.insert(
            String::from("Old"),
            DiskPoe1Rate {
                league: String::from("Old"),
                chaos_per_divine: 150.0,
                saved_unix: now - DISK_RATE_MAX_AGE_SECS - 1,
            },
        );
        rates.poe2.insert(
            String::from("Poe2"),
            DiskPoe2Rate {
                league: String::from("Poe2"),
                rates: Poe2Rates {
                    exalted_per_divine: 210.0,
                    chaos_per_divine: 21.0,
                },
                saved_unix: now - 120,
            },
        );

        save_disk_rates(&path, &rates);
        let loaded = load_disk_rates(&path, now);
        let _ = std::fs::remove_file(&path);

        assert_eq!(
            loaded.poe1.get("Fresh").map(|r| r.chaos_per_divine),
            Some(180.0)
        );
        assert!(!loaded.poe1.contains_key("Old"));
        assert_eq!(
            loaded.poe2.get("Poe2").map(|r| r.rates.exalted_per_divine),
            Some(210.0)
        );
    }
}
