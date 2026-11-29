//! The real trade site, on demand.
//!
//! Everything here is skipped unless `PT_LIVE` is set, because these tests need the network and
//! the player's own rate limit:
//!
//! ```shell
//! PT_LIVE=1 cargo test -p pt-trade --test live
//! ```
//!
//! They check the part a fixture cannot: that the site accepts the request this crate builds, and
//! that the fetch call reads the listings back.

use std::path::{Path, PathBuf};

use pt_data::Data;
use pt_trade::{Client, build_query};

fn live() -> bool {
    std::env::var_os("PT_LIVE").is_some()
}

fn data_root() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data")).to_owned()
}

fn parsed_fixture() -> Option<(Data, pt_item::Item)> {
    if !data_root().join("en/items.ndjson").exists() {
        return None;
    }
    let data = Data::load(data_root(), "en").expect("the snapshot loads");
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pt-item/tests/items/en/rare_ring.txt"
    ));
    let text = std::fs::read_to_string(path).expect("the fixture is committed");
    let item = pt_item::parse(&text, &data).expect("the fixture parses");
    Some((data, item))
}

#[test]
fn the_site_accepts_the_query_we_build() {
    if !live() {
        return;
    }
    let Some((data, item)) = parsed_fixture() else {
        return;
    };
    let client = Client::new();
    let league = client.default_league().expect("a league is available");
    let request = build_query(&item, &league, &data).expect("the ring can be searched");

    let found = client
        .search(&league, &request)
        .expect("the trade site accepts the query");
    assert!(!found.id.is_empty());

    let ids: Vec<String> = found.result.iter().take(2).cloned().collect();
    if !ids.is_empty() {
        let listings = client.fetch(&found.id, &ids).expect("the listings load");
        assert!(!listings.is_empty());
        assert!(listings[0].price().is_some());
    }
}

#[test]
fn a_league_is_picked_from_the_live_list() {
    if !live() {
        return;
    }
    let client = Client::new();
    let league = client.default_league().expect("a league is available");
    assert!(!league.is_empty());
    assert!(!league.contains("Ruthless"));
    assert!(!league.contains("SSF"));
}
