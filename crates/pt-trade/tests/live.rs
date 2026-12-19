//! The real trade site, on demand.
//!
//! Everything here is `#[ignore]`d by default because these tests need the network and the
//! player's own rate limit:
//!
//! ```shell
//! cargo test -p pt-trade --test live -- --ignored
//! ```
//!
//! They check the part a fixture cannot: that the site accepts the request this crate builds, and
//! that the fetch call reads the listings back.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pt_data::{Data, Game, snapshot_dir};
use pt_trade::{Client, build_exchange_request, build_query, build_query_full};

/// The tests run in parallel, and the site's limit is per IP, not per client: a fresh [`Client`]
/// per test would give every test a fresh budget and walk straight into a `429`. One shared client
/// keeps them on one queue, and one shared league lookup saves an unpaced request per test.
fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(Client::new)
}

fn league() -> &'static str {
    static LEAGUE: OnceLock<String> = OnceLock::new();
    LEAGUE.get_or_init(|| client().default_league().expect("a league is available"))
}

fn data_root() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data")).to_owned()
}

fn parsed_fixture(name: &str) -> Option<(Data, pt_item::Item)> {
    let root = data_root();
    if !snapshot_dir(&root, Game::Poe1, "en")
        .join("items.ndjson")
        .exists()
    {
        return None;
    }
    let data = Data::load(root, "en").expect("the snapshot loads");
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pt-item/tests/items/en"
    ))
    .join(name);
    let text = std::fs::read_to_string(path).expect("the fixture is committed");
    let item = pt_item::parse(&text, &data).expect("the fixture parses");
    Some((data, item))
}

fn parsed_poe2_fixture(name: &str) -> Option<(Data, pt_item::Item)> {
    let root = data_root();
    if !snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        return None;
    }
    let data = Data::load_for(root, Game::Poe2, "en").expect("the poe2 snapshot loads");
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pt-item/tests/items/poe2/en"
    ))
    .join(name);
    let text = std::fs::read_to_string(path).expect("the fixture is committed");
    let item = pt_item::parse(&text, &data).expect("the fixture parses");
    Some((data, item))
}

#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn the_site_accepts_the_query_we_build() {
    let Some((data, item)) = parsed_fixture("rare_ring.txt") else {
        return;
    };
    let client = client();
    let league = league();
    let request = build_query(&item, league, &data);

    let found = client
        .search(league, &request)
        .expect("the trade site accepts the query");
    assert!(!found.id.is_empty());

    let ids: Vec<String> = found.result.iter().take(2).cloned().collect();
    if !ids.is_empty() {
        let listings = client.fetch(&found.id, &ids).expect("the listings load");
        assert!(!listings.is_empty());
        assert!(listings[0].price().is_some());
    }
}

/// Crafted and fractured ids are a different family from explicit ones; only an advanced copy
/// produces them, so this is the test that the site knows what to do with them.
#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn the_site_accepts_crafted_and_fractured_ids() {
    let Some((_data, item)) = parsed_fixture("rare_ring_advanced.txt") else {
        return;
    };
    let client = client();
    let league = league();
    let request = build_query_full(
        &item,
        league,
        &pt_trade::stat_choices(&item),
        &pt_trade::property_choices(&item),
        &[],
    );
    assert!(
        request
            .query
            .stats
            .iter()
            .flat_map(|group| &group.filters)
            .any(|filter| filter.id.starts_with("crafted.")),
        "the crafted line is in the query"
    );

    let found = client
        .search(league, &request)
        .expect("the trade site accepts crafted and fractured ids");
    assert!(!found.id.is_empty());
}

/// A divination card is searched by its name as the `type`, with the price filter every stackable
/// gets. This is the query the panel will send, not a hand-written one.
#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn the_site_accepts_a_divination_card_search() {
    let Some((data, item)) = parsed_fixture("divination_card.txt") else {
        return;
    };
    let client = client();
    let league = league();
    let request = build_query(&item, league, &data);

    let found = client
        .search(league, &request)
        .expect("the trade site accepts a card query");
    assert!(!found.id.is_empty());
}

/// The exchange endpoint speaks the same budget machinery as search and fetch, and the answer has
/// to split into the buckets the panel draws.
#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn the_site_answers_a_bulk_exchange() {
    let Some((_data, item)) = parsed_fixture("currency.txt") else {
        return;
    };
    let client = client();
    let league = league();
    let request = build_exchange_request(&item).expect("a chaos orb is exchangeable");
    assert_eq!(request.query.want, ["chaos"]);

    let outcome = client
        .exchange(league, &request)
        .expect("the exchange accepts the request");
    assert_eq!(outcome.league, league);
    assert!(outcome.url.contains("/trade/exchange/"));
    for offer in &outcome.offers {
        assert_eq!(offer.have, "divine", "chaos is only paid for in divine");
        for listing in &offer.listings {
            assert!(listing.rate().is_finite() && listing.rate() > 0.0);
            assert!(listing.receive > 0.0);
        }
        // The client sorts every bucket by rate even though the site already sorts by it.
        assert!(
            offer
                .listings
                .windows(2)
                .all(|pair| pair[0].rate() <= pair[1].rate())
        );
    }
}

/// The rate the panel converts medians with: chaos paid for one divine, from the exchange.
#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn the_exchange_quotes_a_divine_in_chaos() {
    let client = client();
    let league = league();
    let rate = client
        .chaos_per_divine(league)
        .expect("the exchange names a divine price");
    assert!(
        rate.is_finite() && rate > 1.0,
        "a divine is worth more than a chaos: {rate}"
    );
}

#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn a_league_is_picked_from_the_live_list() {
    let client = Client::new();
    let league = client.default_league().expect("a league is available");
    assert!(!league.is_empty());
    assert!(!league.contains("Ruthless"));
    assert!(!league.contains("SSF"));
}

#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn poe2_trade2_accepts_league_lookup_and_search() {
    let Some((data, item)) = parsed_poe2_fixture("unique_belt.txt") else {
        return;
    };
    let client = client();
    let league = client
        .default_league_for(Game::Poe2)
        .expect("a poe2 league is available");
    assert!(!league.is_empty());
    assert!(!league.starts_with("HC "));

    let request = build_query(&item, &league, &data);
    let outcome = client
        .price_check_for(Game::Poe2, &league, &request)
        .expect("trade2 accepts the poe2 query");
    assert!(!outcome.query_id.is_empty());
    assert!(outcome.url.contains("/trade2/search/poe2/"));
}

#[test]
#[ignore = "hits live pathofexile.com / poe.ninja; run with cargo test -p pt-trade --test live -- --ignored"]
fn poe2_ninja_returns_currency_rates_and_quotes() {
    let client = client();
    let league = client
        .default_league_for(Game::Poe2)
        .expect("a poe2 league is available");
    let overview = client
        .poe2_overview(&league, "Currency")
        .expect("poe.ninja answers for PoE 2 Currency");
    assert!(
        overview.rates.is_valid(),
        "invalid PoE 2 rates: {:?}",
        overview.rates
    );
    assert!(overview.rates.chaos_per_divine > 0.0);
    let divine = overview
        .lookup(Some("divine"), "Divine Orb")
        .expect("Divine Orb quote synthesized");
    assert_eq!(divine.divine, 1.0);
    assert!(
        overview.lookup(Some("alch"), "Orb of Alchemy").is_some(),
        "Orb of Alchemy quote present"
    );
}
