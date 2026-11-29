//! The trade query for real captured items.
//!
//! These tests read the committed fixtures and the downloaded game data; they skip when `data/` is
//! missing, like the parser fixtures do.

use std::path::{Path, PathBuf};

use pt_data::Data;
use pt_item::Item;
use pt_trade::query::{build_query, build_query_full, build_query_with, category_trade_id};
use pt_trade::{BuildError, SearchRequest};

fn data_root() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data")).to_owned()
}

fn data(lang: &str) -> Option<Data> {
    let root = data_root();
    if !root.join(lang).join("items.ndjson").exists() {
        return None;
    }
    Some(Data::load(root, lang).expect("the snapshot loads"))
}

fn item(lang: &str, name: &str) -> Option<Item> {
    let data = data(lang)?;
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pt-item/tests/items"
    ))
    .join(lang)
    .join(name);
    let text = std::fs::read_to_string(path).expect("the fixture is committed");
    Some(pt_item::parse(&text, &data).expect("the fixture parses"))
}

/// Every stat filter of the request, in group order.
fn stat_filters(request: &SearchRequest) -> Vec<(&str, Option<f64>, Option<f64>)> {
    request
        .query
        .stats
        .iter()
        .flat_map(|group| &group.filters)
        .map(|filter| {
            (
                filter.id.as_str(),
                filter.value.as_ref().and_then(|value| value.min),
                filter.value.as_ref().and_then(|value| value.max),
            )
        })
        .collect()
}

#[test]
fn a_rare_ring_searches_its_base_and_its_mods() {
    let Some(item) = item("en", "rare_ring.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the ring can be searched");
    let query = &request.query;

    assert_eq!(query.base_type.as_deref(), Some("Gold Ring"));
    assert!(query.name.is_none());
    assert_eq!(query.status.option, "available");

    let type_filters = &query.filters.groups["type_filters"].filters;
    assert_eq!(type_filters["rarity"].option.as_deref(), Some("nonunique"));
    assert_eq!(
        type_filters["category"].option.as_deref(),
        Some("accessory.ring")
    );

    let misc = &query.filters.groups["misc_filters"].filters;
    // The fixture is corrupted, so the mirrored/fractured/split filters are left off: a corrupted
    // item has to be compared with corrupted copies, whatever else they are.
    assert_eq!(misc["twice_corrupted"].option.as_deref(), Some("false"));
    assert!(!misc.contains_key("corrupted"));
    assert!(!misc.contains_key("mirrored"));
    // A craftable rare is priced in whatever the seller wants, so no currency filter is sent.
    assert!(!query.filters.groups.contains_key("trade_filters"));

    let stats = stat_filters(&request);
    // The fixture prints no roll ranges, so `min` and `max` of the roll are the roll itself and the
    // 10% relaxation is clamped away: each stat is searched at its printed value.
    assert!(
        stats.contains(&("explicit.stat_3299347043", Some(72.0), None)),
        "{stats:?}"
    );
    // Implicits are searched like any other modifier.
    assert!(
        stats.contains(&("implicit.stat_2901986750", Some(18.0), None)),
        "{stats:?}"
    );
    assert!(
        stats.contains(&("explicit.stat_4220027924", Some(38.0), None)),
        "{stats:?}"
    );
    // `#% increased Rarity of Items found` only exists as a pseudo stat, so it is not searched:
    // the item cannot be filtered by a stat the trade site computes from all the mods.
    assert!(
        !stats
            .iter()
            .any(|(id, _, _)| id.contains("pseudo_increased_rarity")),
        "{stats:?}"
    );

    // Everything matched fits in the default `and` group.
    assert_eq!(query.stats.len(), 1);
    assert_eq!(query.stats[0].kind, "and");
    assert!(query.stats[0].value.is_none());
}

#[test]
fn a_unique_searches_by_name_and_base() {
    let Some(item) = item("en", "unique_belt.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the belt can be searched");
    let query = &request.query;

    assert_eq!(query.name.as_deref(), Some("Headhunter"));
    assert_eq!(query.base_type.as_deref(), Some("Leather Belt"));
    // A unique is identified by its name, and cheap/expensive copies are all worth comparing.
    assert!(!query.filters.groups.contains_key("type_filters"));
    assert!(!query.filters.groups.contains_key("trade_filters"));
    assert_eq!(
        query.filters.groups["misc_filters"].filters["corrupted"]
            .option
            .as_deref(),
        Some("false")
    );
}

#[test]
fn a_gem_searches_its_level_and_quality() {
    let Some(item) = item("en", "gem.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the gem can be searched");
    let query = &request.query;

    assert_eq!(query.base_type.as_deref(), Some("Fireball"));
    assert!(query.name.is_none());
    let misc = &query.filters.groups["misc_filters"].filters;
    assert_eq!(misc["gem_level"].min, Some(20.0));
    assert_eq!(misc["quality"].min, Some(20.0));
}

#[test]
fn currency_is_reported_as_unsupported() {
    let Some(item) = item("en", "currency.txt") else {
        return;
    };
    let error = build_query(&item, "Covens").expect_err("currency is not searched as an item");
    assert!(matches!(error, BuildError::Unsupported(_)));
    assert!(error.to_string().contains("bulk exchange"));
}

#[test]
fn a_short_link_group_is_not_filtered() {
    let Some(item) = item("en", "six_link.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the body armour can be searched");
    // "B-B-W-W G" is a four-link, and white sockets are only filtered on request.
    assert!(!request.query.filters.groups.contains_key("socket_filters"));
}

#[test]
fn a_six_link_becomes_a_link_filter() {
    let Some(item) = item("en", "linked_armour.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the body armour can be searched");
    let sockets = &request.query.filters.groups["socket_filters"].filters;
    assert_eq!(sockets["links"].min, Some(6.0));
}

#[test]
fn the_body_serialises_the_way_the_trade_site_expects() {
    let Some(item) = item("en", "rare_ring.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the ring can be searched");
    let json = serde_json::to_value(&request).expect("serialises");

    assert_eq!(json["sort"]["price"], "asc");
    assert_eq!(json["query"]["status"]["option"], "available");
    assert_eq!(json["query"]["type"], "Gold Ring");
    assert!(json["query"].get("name").is_none());
    assert_eq!(
        json["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "accessory.ring"
    );
    assert!(json["query"]["stats"].is_array());
}

#[test]
fn categories_outside_the_map_are_not_sent() {
    assert_eq!(category_trade_id("Ring"), Some("accessory.ring"));
    assert_eq!(
        category_trade_id("Two-Handed Sword"),
        Some("weapon.twosword")
    );
    assert_eq!(category_trade_id("Something New"), None);
}

/// The panel hands back the choices it was given, with one line switched off and one range widened:
/// the query has to follow both.
#[test]
fn the_panel_edits_become_filters() {
    let Some(item) = item("en", "rare_ring.txt") else {
        return;
    };

    let mut choices = pt_trade::stat_choices(&item);
    assert_eq!(choices.len(), 4, "{choices:#?}");
    // Uncheck `+72 to maximum Life` (the second printed line) and widen the fire resistance roll
    // from 38 to "anything from 30".
    let life = choices
        .iter_mut()
        .find(|choice| {
            item.mods[choice.modifier].stats[choice.stat]
                .display()
                .contains("maximum Life")
        })
        .expect("the ring prints life");
    life.include = false;

    let fire = choices
        .iter_mut()
        .find(|choice| {
            item.mods[choice.modifier].stats[choice.stat]
                .display()
                .contains("Fire Resistance")
        })
        .expect("the ring prints fire resistance");
    fire.min = Some(30.0);

    let request = build_query_with(&item, "Covens", &choices).expect("the ring can be searched");
    let stats = stat_filters(&request);

    assert!(
        !stats
            .iter()
            .any(|(id, _, _)| *id == "explicit.stat_3299347043"),
        "the unchecked life stat is still in the query: {stats:?}"
    );
    assert!(
        stats.contains(&("explicit.stat_3372524247", Some(30.0), None)),
        "{stats:?}"
    );

    // The choices are the source of truth, so the same item searched with the defaults of a fresh
    // capture still has all four lines.
    let request = build_query(&item, "Covens").expect("the ring can be searched");
    assert_eq!(stat_filters(&request).len(), 4);
}

/// A bound of `None` means "do not filter on this end", not "the printed value".
#[test]
fn a_cleared_range_searches_the_stat_alone() {
    let Some(item) = item("en", "rare_ring.txt") else {
        return;
    };

    let mut choices = pt_trade::stat_choices(&item);
    for choice in &mut choices {
        choice.min = None;
        choice.max = None;
    }

    let request = build_query_with(&item, "Covens", &choices).expect("the ring can be searched");
    for (id, min, max) in stat_filters(&request) {
        assert_eq!((min, max), (None, None), "{id} still filters a roll");
    }
}

/// The numbers above the modifiers become defence/weapon filters with a search margin, and they are
/// not left to the stat filters: a body armour is compared by its armour, not only by its mods.
#[test]
fn the_property_block_becomes_defence_filters() {
    let Some(item) = item("ru", "magic_body_armour.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the body armour can be searched");
    let armour = &request.query.filters.groups["armour_filters"].filters;

    assert_eq!(armour["ar"].min, Some(378.0));
    assert_eq!(armour["ev"].min, Some(475.0));
    assert!(armour["ar"].max.is_none());
    assert!(!armour.contains_key("es"));
}

/// A weapon is filtered by its dps, and the elemental share stays out of the query when it is not
/// what the weapon is for.
#[test]
fn a_weapon_searches_its_dps() {
    let Some(item) = item("en", "rare_axe.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the axe can be searched");
    let weapon = &request.query.filters.groups["weapon_filters"].filters;

    // (250 + 50) * 1.5 = 450, and 250 * 1.5 = 375, both relaxed by 10%.
    assert_eq!(weapon["dps"].min, Some(405.0));
    assert_eq!(weapon["pdps"].min, Some(337.0));
    assert!(!weapon.contains_key("edps"));
    assert!(!weapon.contains_key("aps"));
    assert!(!weapon.contains_key("crit"));
}

/// The site rejects `6.0` as a link count, so whole numbers are written without a fraction.
#[test]
fn whole_numbers_are_written_as_integers() {
    let Some(item) = item("en", "linked_armour.txt") else {
        return;
    };
    let request = build_query(&item, "Covens").expect("the body armour can be searched");
    let json = serde_json::to_value(&request).expect("serialises");

    assert_eq!(
        json["query"]["filters"]["socket_filters"]["filters"]["links"]["min"],
        6
    );
    assert_eq!(
        json["query"]["filters"]["armour_filters"]["filters"]["es"]["min"],
        198
    );
}

/// Item level and quality start switched off, but ticking them has to search the exact number: the
/// same ring at item level 80 is not the same market as at 82.
#[test]
fn item_level_is_an_optional_property_filter() {
    let Some(item) = item("en", "rare_ring.txt") else {
        return;
    };

    let mut properties = pt_trade::property_choices(&item);
    let level = properties
        .iter()
        .position(|choice| choice.kind == pt_trade::PropertyKind::ItemLevel)
        .expect("the ring prints its item level");
    assert!(!properties[level].include);
    assert_eq!(properties[level].min, Some(82.0));

    let request = build_query_full(&item, "Covens", &pt_trade::stat_choices(&item), &properties)
        .expect("the ring can be searched");
    assert!(
        !request.query.filters.groups.contains_key("misc_filters") || {
            let misc = &request.query.filters.groups["misc_filters"].filters;
            !misc.contains_key("ilvl")
        }
    );

    properties[level].include = true;
    let request = build_query_full(&item, "Covens", &pt_trade::stat_choices(&item), &properties)
        .expect("the ring can be searched");
    let misc = &request.query.filters.groups["misc_filters"].filters;
    assert_eq!(misc["ilvl"].min, Some(82.0));
}
