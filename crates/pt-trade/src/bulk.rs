//! The bulk exchange: `POST /api/trade/exchange/<league>`.
//!
//! Currency, fossils, essences and the other stackables are not sold item by item; they are traded
//! by the currency exchange, where a listing says what the seller pays and what they want in
//! return. The request therefore names what the player gives (`have`) and what they want (`want`),
//! and every listing has two amounts instead of a price.
//!
//! The panel prices a stackable by converting the best offers into one rate: how much of the paid
//! currency buys one unit. A chaos orb is quoted in divine orbs, a divine orb in chaos, and
//! everything else in both, which is the same choice upstream makes.

use std::collections::BTreeMap;

use pt_item::Item;
use serde::{Deserialize, Serialize};

use crate::api::{Account, AccountStatus, age_text, unix_seconds};
use crate::query::Status;

/// The wish list for one exchange search.
///
/// `engine: "new"` is the current API version and `sort.have: "asc"` is the cheapest offer first;
/// both are copied from upstream's `pathofexile-bulk.ts`, which is the only documentation of this
/// endpoint besides the site itself.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExchangeRequest {
    pub engine: &'static str,
    pub query: ExchangeQuery,
    pub sort: ExchangeSort,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExchangeQuery {
    pub status: Status,
    /// The currencies the seller is paid in, e.g. `["divine", "chaos"]`.
    pub have: Vec<String>,
    /// The trade tags the player wants, in practice always the captured item's own tag.
    pub want: Vec<String>,
    /// The least amount of the item one offer has to carry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExchangeSort {
    pub have: &'static str,
}

/// Builds the exchange request for a stackable, or `None` for an item the item search prices.
///
/// The trade tag is what the site keys the exchange by, so its presence is also the test for whether
/// the item belongs here at all. Chaos and divine are quoted against each other in one direction
/// only: offering chaos orbs for chaos orbs is not a trade.
pub fn build_exchange_request(item: &Item) -> Option<ExchangeRequest> {
    // PoE 2 currency moved to the in-game exchange, so `/api/trade2/exchange` is empty.
    // A follow-up step will read PoE 2 currency rates from poe.ninja instead.
    if item.game == pt_data::Game::Poe2 {
        return None;
    }
    let tag = item.info.trade_tag.as_deref()?;
    let have = match tag {
        "chaos" => vec![String::from("divine")],
        "divine" => vec![String::from("chaos")],
        _ => vec![String::from("divine"), String::from("chaos")],
    };
    Some(ExchangeRequest {
        engine: "new",
        query: ExchangeQuery {
            status: Status {
                option: String::from("online"),
            },
            have,
            want: vec![tag.to_owned()],
            minimum: None,
        },
        sort: ExchangeSort { have: "asc" },
    })
}

/// The query whose offers quote one divine orb in chaos.
///
/// This is how the panel learns today's rate: the same endpoint that prices a divine orb, asked
/// from the other side. The median of its offers is steadier than the first seller's number.
pub fn build_rate_request() -> ExchangeRequest {
    ExchangeRequest {
        engine: "new",
        query: ExchangeQuery {
            status: Status {
                option: String::from("online"),
            },
            have: vec![String::from("chaos")],
            want: vec![String::from("divine")],
            minimum: None,
        },
        sort: ExchangeSort { have: "asc" },
    }
}

impl ExchangeRequest {
    /// The request body as pretty JSON, which is what `--price` prints.
    pub fn to_pretty_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// The `q=` parameter of the exchange page, which is the request's query wrapped the way the
    /// site's own share links wrap it.
    pub fn site_query(&self) -> String {
        serde_json::json!({ "exchange": self.query }).to_string()
    }
}

/// The offers the site answered with, split by the currency the seller pays.
#[derive(Debug, Clone)]
pub struct BulkOutcome {
    pub league: String,
    /// How many offers the site matched, across every currency.
    pub total: u32,
    /// One entry per `have` currency that has offers, in request order (divine before chaos).
    pub offers: Vec<BulkOffer>,
    /// The exchange page for this search, for "Open in browser".
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct BulkOffer {
    /// The currency the listing pays, e.g. `divine`.
    pub have: String,
    /// The offers, cheapest rate first.
    pub listings: Vec<BulkListing>,
}

#[derive(Debug, Clone)]
pub struct BulkListing {
    /// The amount of the paid currency.
    pub pay: f64,
    /// The amount of the wanted item.
    pub receive: f64,
    pub stock: u32,
    pub account: String,
    pub status: AccountStatus,
    pub indexed: String,
}

impl BulkListing {
    /// How much of the paid currency one unit of the item costs.
    pub fn rate(&self) -> f64 {
        if self.receive > 0.0 {
            self.pay / self.receive
        } else {
            f64::INFINITY
        }
    }

    pub fn listed(&self) -> Option<String> {
        self.age_seconds().map(age_text)
    }

    pub fn age_seconds(&self) -> Option<i64> {
        let at = unix_seconds(&self.indexed)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs() as i64;
        Some(now.saturating_sub(at))
    }
}

impl BulkOutcome {
    /// The bucket the price block headlines: the stable currency when it has offers.
    pub fn preferred(&self) -> Option<&BulkOffer> {
        self.offers.first()
    }

    /// The middle rate of the headlined bucket, when there are enough offers for it to mean
    /// something.
    ///
    /// Used for the divine price: a single seller can be a troll or a whale, three sellers
    /// describe the market.
    pub fn median_rate(&self) -> Option<f64> {
        let rates = self.preferred()?;
        let mut rates: Vec<f64> = rates
            .listings
            .iter()
            .map(BulkListing::rate)
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .collect();
        if rates.len() < 3 {
            return None;
        }
        rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let middle = rates.len() / 2;
        Some(if rates.len().is_multiple_of(2) {
            (rates[middle - 1] + rates[middle]) / 2.0
        } else {
            rates[middle]
        })
    }

    pub(crate) fn from_response(
        response: ExchangeResponse,
        league: &str,
        url: String,
        have: &[String],
    ) -> Self {
        let mut offers = Vec::new();
        for tag in have {
            let mut listings: Vec<BulkListing> = response
                .result
                .iter()
                .filter_map(|listing| listing.listing.offer(tag))
                .collect();
            if listings.is_empty() {
                continue;
            }
            listings.sort_by(|a, b| {
                a.rate()
                    .partial_cmp(&b.rate())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            offers.push(BulkOffer {
                have: tag.clone(),
                listings,
            });
        }
        Self {
            league: league.to_owned(),
            total: response.total,
            offers,
            url,
        }
    }
}

/// The exchange answer: a map of listing id to listing, and the number of matches.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ExchangeResponse {
    #[serde(default)]
    pub total: u32,
    /// The site answers with an object keyed by listing id. An empty search has been seen as an
    /// empty array, so both shapes are accepted and reduced to a list.
    #[serde(default, deserialize_with = "listing_map")]
    pub result: Vec<ExchangeListing>,
}

fn listing_map<'de, D>(deserializer: D) -> Result<Vec<ExchangeListing>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Map(BTreeMap<String, ExchangeListing>),
        List(Vec<ExchangeListing>),
    }
    Ok(match Shape::deserialize(deserializer)? {
        Shape::Map(map) => map.into_values().collect(),
        Shape::List(list) => list,
    })
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ExchangeListing {
    #[serde(default)]
    pub listing: ExchangeListingInfo,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ExchangeListingInfo {
    #[serde(default)]
    pub indexed: String,
    #[serde(default)]
    pub fee: Option<f64>,
    #[serde(default)]
    pub account: Option<Account>,
    #[serde(default)]
    pub offers: Vec<Offer>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Offer {
    exchange: Side,
    item: Side,
}

#[derive(Debug, Deserialize)]
struct Side {
    currency: String,
    amount: f64,
    #[serde(default)]
    stock: Option<u32>,
}

impl ExchangeListingInfo {
    /// The offer that pays in `tag`, if the listing has one.
    fn offer(&self, tag: &str) -> Option<BulkListing> {
        let offer = self
            .offers
            .iter()
            .find(|offer| offer.exchange.currency == tag)?;
        if offer.item.amount <= 0.0 {
            return None;
        }
        let status = if self.fee.is_some() {
            // Instantly buyable listings are always online.
            AccountStatus::Online
        } else {
            match self
                .account
                .as_ref()
                .and_then(|account| account.online.as_ref())
            {
                Some(online) if online.status.as_deref() == Some("afk") => AccountStatus::Afk,
                Some(_) => AccountStatus::Online,
                None => AccountStatus::Offline,
            }
        };
        Some(BulkListing {
            pay: offer.exchange.amount,
            receive: offer.item.amount,
            stock: offer.item.stock.unwrap_or(0),
            account: self
                .account
                .as_ref()
                .map(|account| account.name.clone())
                .unwrap_or_default(),
            status,
            indexed: self.indexed.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pt_data::Data;
    use std::path::{Path, PathBuf};

    fn data_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")
    }

    fn item(name: &str) -> Option<Item> {
        if !data_root().join("en/items.ndjson").exists() {
            return None;
        }
        let data = Data::load(data_root(), "en").expect("the snapshot loads");
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pt-item/tests/items/en")
            .join(name);
        let text = std::fs::read_to_string(path).expect("the fixture is committed");
        Some(pt_item::parse(&text, &data).expect("the fixture parses"))
    }

    #[test]
    fn chaos_is_paid_for_in_divine_and_divine_in_chaos() {
        let Some(chaos) = item("currency.txt") else {
            return;
        };
        let request = build_exchange_request(&chaos).expect("chaos is exchangeable");
        assert_eq!(request.query.have, ["divine"]);
        assert_eq!(request.query.want, ["chaos"]);
        assert_eq!(request.query.minimum, None);

        let text = "\
Item Class: Stackable Currency
Rarity: Currency
Divine Orb
--------
Stack Size: 1/10
";
        let data = Data::load(data_root(), "en").expect("the snapshot loads");
        let divine = pt_item::parse(text, &data).expect("the divine orb parses");
        let request = build_exchange_request(&divine).expect("divine is exchangeable");
        assert_eq!(request.query.have, ["chaos"]);
        assert_eq!(request.query.want, ["divine"]);
    }

    #[test]
    fn other_stackables_are_paid_for_in_both() {
        let Some(ring) = item("rare_ring.txt") else {
            return;
        };
        assert!(build_exchange_request(&ring).is_none());

        let data = Data::load(data_root(), "en").expect("the snapshot loads");
        let text = "\
Item Class: Stackable Currency
Rarity: Currency
Orb of Alchemy
--------
Stack Size: 4/20
";
        let alchemy = pt_item::parse(text, &data).expect("the orb parses");
        let request = build_exchange_request(&alchemy).expect("alchemy is exchangeable");
        assert_eq!(request.query.have, ["divine", "chaos"]);
        assert_eq!(request.query.want, ["alch"]);
    }

    #[test]
    fn the_rate_query_asks_for_divine_in_chaos() {
        let request = build_rate_request();
        assert_eq!(request.query.have, ["chaos"]);
        assert_eq!(request.query.want, ["divine"]);
        assert_eq!(request.query.status.option, "online");
    }

    #[test]
    fn the_rate_is_the_median_of_the_offers() {
        let mut response: ExchangeResponse =
            serde_json::from_str(RESPONSE).expect("the answer parses");
        // Three chaos payers for one divine: 171, 180 and 900 chaos. One troll does not move the
        // median off the market.
        response.result[0].listing.offers[0] = serde_json::from_str(
            r#"{"exchange":{"currency":"chaos","amount":180},"item":{"currency":"divine","amount":1,"stock":10}}"#,
        )
        .expect("the offer parses");
        response.result[1].listing.offers[0] = serde_json::from_str(
            r#"{"exchange":{"currency":"chaos","amount":900},"item":{"currency":"divine","amount":1,"stock":10}}"#,
        )
        .expect("the offer parses");
        let mut outcome =
            BulkOutcome::from_response(response, "Covens", String::new(), &[String::from("chaos")]);
        assert_eq!(outcome.offers.len(), 1);
        assert_eq!(outcome.offers[0].listings.len(), 2);
        assert_eq!(outcome.median_rate(), None, "two offers are not a market");

        let mut listing = outcome.offers[0].listings[1].clone();
        listing.pay = 190.0;
        outcome.offers[0].listings.push(listing);
        let median = outcome.median_rate().expect("three offers have a median");
        assert!((median - 190.0).abs() < 1e-9);
    }

    #[test]
    fn the_site_query_wraps_the_request_the_way_the_share_links_do() {
        let Some(chaos) = item("currency.txt") else {
            return;
        };
        let request = build_exchange_request(&chaos).expect("chaos is exchangeable");
        let query: serde_json::Value =
            serde_json::from_str(&request.site_query()).expect("the query is JSON");
        let exchange = &query["exchange"];
        assert_eq!(exchange["status"]["option"], "online");
        assert_eq!(exchange["have"], serde_json::json!(["divine"]));
        assert_eq!(exchange["want"], serde_json::json!(["chaos"]));
        // `minimum` is absent when it is not set, because the site rejects `null`.
        assert!(exchange.get("minimum").is_none());
    }

    /// One real answer, trimmed to two offers: a divine payer and a chaos payer. The site sorts by
    /// the ratio, but the client sorts again so a page of mixed buckets stays ordered.
    const RESPONSE: &str = r#"{
        "id": "abc",
        "complexity": null,
        "total": 25,
        "result": {
            "1": {
                "id": "1",
                "item": null,
                "listing": {
                    "indexed": "2026-11-29T18:41:36+00:00",
                    "account": {"name": "PirivetAgain#5944", "online": {"league": "Covens"}, "lastCharacterName": "Panda_Coven"},
                    "offers": [{"exchange": {"currency": "divine", "amount": 10}, "item": {"currency": "chaos", "amount": 1101, "stock": 25587}}]
                }
            },
            "2": {
                "id": "2",
                "item": null,
                "listing": {
                    "indexed": "2026-11-29T18:40:00+00:00",
                    "account": {"name": "Someone", "online": null},
                    "offers": [{"exchange": {"currency": "chaos", "amount": 171}, "item": {"currency": "chaos", "amount": 1, "stock": 400}}]
                }
            }
        }
    }"#;

    fn outcome(json: &str) -> BulkOutcome {
        let response: ExchangeResponse = serde_json::from_str(json).expect("the answer parses");
        BulkOutcome::from_response(
            response,
            "Covens",
            String::from("https://example.test"),
            &[String::from("divine"), String::from("chaos")],
        )
    }

    #[test]
    fn offers_are_split_by_the_paid_currency() {
        let outcome = outcome(RESPONSE);
        assert_eq!(outcome.total, 25);
        assert_eq!(outcome.offers.len(), 2);

        let divine = &outcome.offers[0];
        assert_eq!(divine.have, "divine");
        assert_eq!(divine.listings.len(), 1);
        assert_eq!(divine.listings[0].pay, 10.0);
        assert_eq!(divine.listings[0].receive, 1101.0);
        assert_eq!(divine.listings[0].stock, 25_587);
        assert_eq!(divine.listings[0].account, "PirivetAgain#5944");
        assert_eq!(divine.listings[0].status, AccountStatus::Online);
        assert!((divine.listings[0].rate() - 0.009_082_652).abs() < 1e-6);

        let chaos = &outcome.offers[1];
        assert_eq!(chaos.have, "chaos");
        // The account has no `online` block, so it is offline.
        assert_eq!(chaos.listings[0].status, AccountStatus::Offline);
    }

    #[test]
    fn listings_inside_a_bucket_are_sorted_by_rate() {
        let mut response: ExchangeResponse =
            serde_json::from_str(RESPONSE).expect("the answer parses");
        // Two chaos payers and no divine payer.
        response.result[0].listing.offers[0].exchange.currency = String::from("chaos");
        let outcome = BulkOutcome::from_response(
            response,
            "Covens",
            String::new(),
            &[String::from("divine"), String::from("chaos")],
        );
        assert_eq!(outcome.offers.len(), 1);
        let chaos = &outcome.offers[0];
        assert_eq!(chaos.listings.len(), 2);
        assert!(chaos.listings[0].rate() <= chaos.listings[1].rate());
        assert!(
            chaos.listings[0].receive > 1.0,
            "the 171-for-1 offer is worse"
        );
    }

    #[test]
    fn an_empty_answer_parses_in_either_shape() {
        for result in ["{}", "[]"] {
            let outcome = outcome(&format!(r#"{{"total":0,"result":{result}}}"#));
            assert_eq!(outcome.total, 0);
            assert!(outcome.offers.is_empty());
            assert!(outcome.preferred().is_none());
        }
    }
}
