//! Minimal client for the official trade site.
//!
//! Only the two calls a price check needs are implemented: search (`POST /api/trade/search/…`) and
//! fetch the first page of listings (`GET /api/trade/fetch/…`). Both are public: no login, no
//! cookies. Rate limiting is handled by the site with a `429`; the message is passed through to the
//! panel instead of retrying behind the player's back.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde::de::DeserializeOwned;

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
}

/// Cloning shares the connection pool, so a price check can hand its own client to a worker thread.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: String,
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
        }
    }

    /// Picks the league to search: the current challenge league, or Standard between leagues.
    pub fn default_league(&self) -> Result<String, Error> {
        pick_league(&self.leagues()?).ok_or(Error::NoLeague)
    }

    fn leagues(&self) -> Result<Vec<League>, Error> {
        let url = format!("{}/api/leagues?type=main&realm=pc", self.base);
        let response = self.agent.get(&url).call()?;
        read_json(response)
    }

    /// Runs a search and returns the first page of listing ids.
    pub fn search(&self, league: &str, request: &SearchRequest) -> Result<SearchResult, Error> {
        let url = format!("{}/api/trade/search/{}", self.base, encode_segment(league));
        let body = serde_json::to_vec(request)?;
        let response = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(&body)?;
        read_json(response)
    }

    /// Fetches up to ten listings at once, which is what the site allows per request.
    pub fn fetch(&self, query_id: &str, ids: &[String]) -> Result<Vec<Pricing>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let joined = ids
            .iter()
            .map(|id| encode_segment(id))
            .collect::<Vec<_>>()
            .join(",");
        let url = format!(
            "{}/api/trade/fetch/{}?query={}",
            self.base,
            joined,
            encode_segment(query_id)
        );
        let response = self.agent.get(&url).call()?;
        let fetched: FetchResponse = read_json(response)?;
        Ok(fetched
            .result
            .into_iter()
            .flatten()
            .map(Pricing::from_listing)
            .collect())
    }

    /// Convenience for the MVP: fetch the first page of a search.
    pub fn price_check(
        &self,
        league: &str,
        request: &SearchRequest,
    ) -> Result<SearchOutcome, Error> {
        let found = self.search(league, request)?;
        let ids: Vec<String> = found.result.iter().take(10).cloned().collect();
        let listings = self.fetch(&found.id, &ids)?;
        Ok(SearchOutcome {
            url: self.search_url(league, &found.id),
            league: league.to_owned(),
            query_id: found.id,
            total: found.total,
            listings,
        })
    }

    pub fn search_url(&self, league: &str, query_id: &str) -> String {
        format!(
            "{}/trade/search/{}/{}",
            self.base,
            encode_segment(league),
            encode_segment(query_id)
        )
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

fn read_json<T: DeserializeOwned>(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<T, Error> {
    let status = response.status().as_u16();
    // The rate-limit answer is the one error whose wait matters to the player, so it is read
    // before the body consumes the response.
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok());
    let text = response.body_mut().read_to_string()?;
    if status == 429 {
        return Err(Error::RateLimited { retry_after });
    }
    if !(200..300).contains(&status) {
        return Err(Error::Api {
            code: status,
            message: api_message(&text),
        });
    }
    serde_json::from_str(&text).map_err(Error::Decode)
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
fn encode_segment(text: &str) -> String {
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
    pub item_level: Option<u32>,
    pub stack_size: Option<u32>,
    pub corrupted: bool,
    pub indexed: String,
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
    /// (a divine among chaos listings) are left out instead of being converted: the panel does not
    /// know today's rate, and inventing one would make the number worse than no number.
    pub fn median_price(&self) -> Option<(f64, &str)> {
        let currency = self.listings.first()?.currency.as_deref()?;
        let mut amounts: Vec<f64> = self
            .listings
            .iter()
            .filter(|listing| listing.currency.as_deref() == Some(currency))
            .filter_map(|listing| listing.amount)
            .collect();
        if amounts.len() < 3 {
            return None;
        }
        amounts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let middle = amounts.len() / 2;
        let median = if amounts.len().is_multiple_of(2) {
            (amounts[middle - 1] + amounts[middle]) / 2.0
        } else {
            amounts[middle]
        };
        Some((median, currency))
    }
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
        let status = if listing.listing.fee.is_some() {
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
            // Gems and currency answer `ilvl: 0`, which says nothing; the panel leaves it out.
            item_level: listing.item.ilvl.filter(|level| *level > 0),
            stack_size: listing.item.stack_size,
            corrupted: listing.item.corrupted,
            indexed: listing.listing.indexed,
        }
    }
}

/// Turns a number of seconds into "7 min ago".
fn age_text(elapsed: i64) -> String {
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
fn unix_seconds(stamp: &str) -> Option<i64> {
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
}

#[derive(Debug, Deserialize)]
struct ListingInfo {
    #[serde(default)]
    indexed: String,
    #[serde(default)]
    price: Option<Price>,
    #[serde(default)]
    fee: Option<f64>,
    account: Account,
}

#[derive(Debug, Deserialize)]
struct Price {
    amount: f64,
    currency: String,
}

#[derive(Debug, Deserialize)]
struct Account {
    name: String,
    #[serde(rename = "lastCharacterName", default)]
    last_character_name: Option<String>,
    #[serde(default)]
    online: Option<Online>,
}

#[derive(Debug, Deserialize)]
struct Online {
    #[serde(default)]
    status: Option<String>,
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

    #[test]
    fn prices_keep_their_currency() {
        let pricing = Pricing {
            amount: Some(3.5),
            currency: Some(String::from("divine")),
            account: String::from("someone"),
            character: None,
            status: AccountStatus::Online,
            item_level: None,
            stack_size: None,
            corrupted: false,
            indexed: String::new(),
        };
        assert_eq!(pricing.price().as_deref(), Some("3.50 divine"));
    }
}
