//! The trade query for real captured items.
//!
//! These tests read the committed fixtures and the downloaded game data; they skip when `data/` is
//! missing, like the parser fixtures do.

use std::path::{Path, PathBuf};

use pt_data::{Data, Game, snapshot_dir};
use pt_item::{Item, ModifierType};
use pt_trade::SearchRequest;
use pt_trade::query::{
    build_query, build_query_full, build_query_with, category_trade_id, category_trade_id_for,
};

fn data_root() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data")).to_owned()
}

/// Whether a missing snapshot has to fail the run instead of skipping the test.
///
/// CI sets `PT_REQUIRE_DATA`: without the data these tests finish in 0,00 s and prove nothing.
/// Locally a missing `data/` is a skip; `cargo test -- --nocapture` shows the `SKIPPED` line.
fn data_is_required() -> bool {
    std::env::var_os("PT_REQUIRE_DATA").is_some() || std::env::var_os("CI").is_some()
}

fn data_for(game: Game, lang: &str) -> Option<Data> {
    let root = data_root();
    let dir = snapshot_dir(&root, game, lang);
    if !dir.join("items.ndjson").exists() {
        if data_is_required() {
            panic!(
                "the {game} game data for {lang} is missing under {}; run `cargo data-sync` \
                 (PT_REQUIRE_DATA is set, so a skip is a failure)",
                root.display()
            );
        }
        eprintln!("SKIPPED: no {game} game data for {lang}, run `cargo data-sync`");
        return None;
    }
    Some(Data::load_for(root, game, lang).expect("the snapshot loads"))
}

fn data(lang: &str) -> Option<Data> {
    data_for(Game::Poe1, lang)
}

fn item_poe2(lang: &str, name: &str) -> Option<(Data, Item)> {
    let data = data_for(Game::Poe2, lang)?;
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pt-item/tests/items/poe2"
    ))
    .join(lang)
    .join(name);
    let text = std::fs::read_to_string(path).expect("the fixture is committed");
    let item = pt_item::parse(&text, &data).expect("the fixture parses");
    Some((data, item))
}

/// The parsed fixture and the game data it was parsed with, which the query builder needs too.
fn item(lang: &str, name: &str) -> Option<(Data, Item)> {
    let data = data(lang)?;
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pt-item/tests/items"
    ))
    .join(lang)
    .join(name);
    let text = std::fs::read_to_string(path).expect("the fixture is committed");
    let item = pt_item::parse(&text, &data).expect("the fixture parses");
    Some((data, item))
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
    let Some((data, item)) = item("en", "rare_ring.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let query = &request.query;

    // Craftable rares default to category-relaxed search (matching EE2); `exact_base: true`
    // restores the base type filter.
    assert!(query.base_type.is_none());
    assert!(query.name.is_none());
    assert_eq!(query.status.option, "available");

    let type_filters = &query.filters.groups["type_filters"].filters;
    assert_eq!(
        type_filters["rarity"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("nonunique")
    );
    assert_eq!(
        type_filters["category"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("accessory.ring")
    );

    let misc = &query.filters.groups["misc_filters"].filters;
    // The fixture is corrupted, so the mirrored/fractured/split filters are left off: a corrupted
    // item has to be compared with corrupted copies, whatever else they are.
    assert_eq!(
        misc["twice_corrupted"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("false")
    );
    assert!(!misc.contains_key("corrupted"));
    assert!(!misc.contains_key("mirrored"));
    // A craftable rare is priced in whatever the seller wants, so no currency filter is sent.
    // A rare leaves the price currency open while still collapsing duplicate sellers.
    assert!(
        !query.filters.groups["trade_filters"]
            .filters
            .contains_key("price")
    );
    assert_eq!(
        query.filters.groups["trade_filters"].filters["collapse"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("true")
    );

    let stats = stat_filters(&request);
    // The resistance and life lines are summed into the two totals the site searches, so the query
    // asks for those instead of the individual rolls. The fixture prints no roll ranges, so `min`
    // and `max` of each roll are the roll itself and the 10% relaxation is clamped away.
    assert_eq!(
        stats,
        vec![
            (
                "pseudo.pseudo_total_elemental_resistance",
                Some(137.0),
                None
            ),
            ("pseudo.pseudo_total_life", Some(72.0), None),
        ],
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
    let Some((data, item)) = item("en", "unique_belt.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let query = &request.query;

    assert_eq!(query.name.as_deref(), Some("Headhunter"));
    assert_eq!(query.base_type.as_deref(), Some("Leather Belt"));
    // A unique is identified by its name, and cheap/expensive copies are all worth comparing.
    assert!(!query.filters.groups.contains_key("type_filters"));
    // A rare leaves the price currency open while still collapsing duplicate sellers.
    assert!(
        !query.filters.groups["trade_filters"]
            .filters
            .contains_key("price")
    );
    assert_eq!(
        query.filters.groups["trade_filters"].filters["collapse"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("true")
    );
    assert_eq!(
        query.filters.groups["misc_filters"].filters["corrupted"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("false")
    );
}

#[test]
fn a_gem_searches_its_level_and_quality() {
    let Some((data, item)) = item("en", "gem.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let query = &request.query;

    assert_eq!(query.base_type.as_deref(), Some("Fireball"));
    assert!(query.name.is_none());
    let misc = &query.filters.groups["misc_filters"].filters;
    assert_eq!(misc["gem_level"].min, Some(20.0));
    assert_eq!(misc["quality"].min, Some(20.0));
}

/// A divination card is an ordinary item search: its name is the `type`, and there is no rarity
/// filter because the trade site has no rarity for cards.
#[test]
fn a_divination_card_is_searched_by_name() {
    let Some((data, item)) = item("en", "divination_card.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let query = &request.query;

    assert_eq!(query.base_type.as_deref(), Some("The Doctor"));
    assert!(query.name.is_none());
    assert!(
        !query
            .filters
            .groups
            .get("type_filters")
            .is_some_and(|group| group.filters.contains_key("rarity")),
        "cards have no rarity on the trade site"
    );
    assert_eq!(
        query.filters.groups["trade_filters"].filters["price"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("chaos_divine")
    );
}

/// An untagged stackable (one the site sells but does not list in the bulk section) is still a
/// normal item search by its type, rather than an error.
#[test]
fn an_untagged_stackable_is_searched_by_type() {
    let Some((data, _)) = item("en", "currency.txt") else {
        return;
    };
    let text = "\
Item Class: Stackable Currency
Rarity: Currency
Albino Rhoa Feather
--------
Stack Size: 1/10
";
    let item = pt_item::parse(text, &data).expect("the feather parses");
    assert_eq!(item.info.trade_tag, None);

    let request = build_query(&item, "Covens", &data);
    assert_eq!(
        request.query.base_type.as_deref(),
        Some("Albino Rhoa Feather")
    );
}

#[test]
fn a_short_link_group_is_not_filtered() {
    let Some((data, item)) = item("en", "six_link.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    // "B-B-W-W G" is a four-link, and white sockets are only filtered on request.
    assert!(!request.query.filters.groups.contains_key("socket_filters"));
}

#[test]
fn a_six_link_becomes_a_link_filter() {
    let Some((data, item)) = item("en", "linked_armour.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let sockets = &request.query.filters.groups["socket_filters"].filters;
    assert_eq!(sockets["links"].min, Some(6.0));
}

#[test]
fn the_body_serialises_the_way_the_trade_site_expects() {
    let Some((data, item)) = item("en", "rare_ring.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let json = serde_json::to_value(&request).expect("serialises");

    assert_eq!(json["sort"]["price"], "asc");
    assert_eq!(json["query"]["status"]["option"], "available");
    assert!(json["query"]["type"].is_null());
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
    let Some((data, item)) = item("en", "rare_ring.txt") else {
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

    let request = build_query_with(&item, "Covens", &choices);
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

    // A fresh capture asks for the totals instead of the lines they sum, so the same item searched
    // with the defaults carries the two pseudo filters and none of the four printed lines.
    let request = build_query(&item, "Covens", &data);
    assert_eq!(
        stat_filters(&request),
        vec![
            (
                "pseudo.pseudo_total_elemental_resistance",
                Some(137.0),
                None
            ),
            ("pseudo.pseudo_total_life", Some(72.0), None),
        ]
    );
}

/// A total is built from the lines it sums, and those lines are switched off: asking for both would
/// only find an item that rolled all of them again.
/// An influence is a yes/no pseudo stat, not a sum. Upstream leaves it off in the default preset,
/// so the row exists but the query only carries it once the player ticks it.
#[test]
fn influences_are_optional_pseudo_stats() {
    let Some((data, _)) = item("en", "rare_ring.txt") else {
        return;
    };
    let text = "\
Item Class: Helmets
Rarity: Rare
Corpse Crown
Hubris Circlet
--------
Item Level: 84
--------
+50 to maximum Life
--------
Shaper Item
Crusader Item
--------
Mirrored
";
    let helm = pt_item::parse(text, &data).expect("the helmet parses");
    let (_, mut pseudo) = pt_trade::default_choices(&helm, &data);

    let influences: Vec<(&str, bool)> = pseudo
        .iter()
        .filter(|choice| choice.id.contains("_influence"))
        .map(|choice| (choice.id.as_str(), choice.include))
        .collect();
    assert_eq!(
        influences,
        [
            ("pseudo.pseudo_has_shaper_influence", false),
            ("pseudo.pseudo_has_crusader_influence", false),
        ]
    );

    for choice in &mut pseudo {
        choice.include = choice.id == "pseudo.pseudo_has_shaper_influence";
    }
    let request = build_query_full(
        &helm,
        "Covens",
        &pt_trade::stat_choices(&helm),
        &pt_trade::property_choices(&helm),
        &pseudo,
    );
    let stats = stat_filters(&request);

    assert!(
        stats
            .iter()
            .any(|(id, _, _)| *id == "pseudo.pseudo_has_shaper_influence"),
        "{stats:?}"
    );
    assert!(
        !stats
            .iter()
            .any(|(id, _, _)| *id == "pseudo.pseudo_has_crusader_influence"),
        "the unticked influence is in the query: {stats:?}"
    );
}

#[test]
fn a_total_takes_the_place_of_the_lines_it_sums() {
    let Some((data, ring)) = item("en", "rare_ring.txt") else {
        return;
    };

    let (stats, pseudo) = pt_trade::default_choices(&ring, &data);

    assert!(
        stats.iter().all(|choice| !choice.include),
        "a summed line is still searched on its own: {stats:#?}"
    );
    let included: Vec<&str> = pseudo
        .iter()
        .filter(|choice| choice.include)
        .map(|choice| choice.id.as_str())
        .collect();
    assert_eq!(
        included,
        [
            "pseudo.pseudo_total_elemental_resistance",
            "pseudo.pseudo_total_life"
        ]
    );
    // `+18% to all Elemental Resistances` is a resistance line like any other: the implicit adds
    // three times its roll to the elemental total.
    let label = |id: &str| {
        pseudo
            .iter()
            .find(|choice| choice.id == id)
            .map(|choice| choice.label.as_str())
    };
    assert_eq!(
        label("pseudo.pseudo_total_elemental_resistance"),
        Some("+137% total Elemental Resistance")
    );
    assert_eq!(
        label("pseudo.pseudo_total_life"),
        Some("+72 total maximum Life")
    );

    // An item with neither resistances nor life gets no totals at all.
    let Some((_, gem)) = item("en", "gem.txt") else {
        return;
    };
    let (_, pseudo) = pt_trade::default_choices(&gem, &data);
    assert!(pseudo.is_empty(), "{pseudo:#?}");
}

/// A price check of a rare starts as a question about the base, not about the exact rolls: `Ctrl+C`
/// says nothing about tiers, so asking for every explicit line at the item's own roll finds only
/// the listing that rolled all of them — usually none. Explicit lines are listed with their bounds
/// filled in, switched off; implicits and crafts stay on.
#[test]
fn explicit_rolls_start_switched_off_but_keep_their_bounds() {
    let Some((data, ring)) = item("en", "rare_ring_kinds.txt") else {
        return;
    };

    let (stats, _) = pt_trade::default_choices(&ring, &data);
    let kinds: Vec<(ModifierType, bool)> = stats
        .iter()
        .map(|choice| (ring.mods[choice.modifier].kind, choice.include))
        .collect();
    assert_eq!(
        kinds,
        [
            (ModifierType::Implicit, true),
            (ModifierType::Explicit, false)
        ],
        "the implicit is part of the base; the explicit roll is not a default"
    );
    let explicit = stats
        .iter()
        .find(|choice| ring.mods[choice.modifier].kind == ModifierType::Explicit)
        .expect("the ring prints a dexterity roll");
    assert_eq!(
        explicit.min,
        Some(20.0),
        "switching it on is one click away"
    );

    let request = build_query(&ring, "Covens", &data);
    let ids: Vec<&str> = stat_filters(&request)
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    assert!(
        ids.contains(&"implicit.stat_1379411836"),
        "the implicit all-attributes roll is searched: {ids:?}"
    );
    assert!(
        !ids.contains(&"explicit.stat_3261801346"),
        "the explicit dexterity roll is not: {ids:?}"
    );
}

/// The label comes from the snapshot's printed matcher, not from the English trade reference: a
/// Russian client reads its own words on the total and on the influence rows.
#[test]
fn pseudo_labels_speak_the_client_language() {
    let Some((data, ring)) = item("ru", "rare_ring.txt") else {
        return;
    };
    let (_, pseudo) = pt_trade::default_choices(&ring, &data);
    let label = |id: &str| {
        pseudo
            .iter()
            .find(|choice| choice.id == id)
            .map(|choice| choice.label.as_str())
            .unwrap_or_default()
    };

    let elemental = label("pseudo.pseudo_total_elemental_resistance");
    assert_eq!(elemental, "Всего +137% сопротивления стихиям");
    assert_eq!(
        label("pseudo.pseudo_total_life"),
        "Всего +72 к максимуму здоровья"
    );
    // Influences use the same printed matcher, but the Russian fixture keeps the English
    // "Shaper Item" line and therefore parses no influence at all; the total above covers the
    // code path both kinds of row share.
}

/// A bound of `None` means "do not filter on this end", not "the printed value".
/// A crafted or fractured line prints the same text as an explicit one; only the advanced header
/// says which id family it belongs to, and the query has to follow it.
#[test]
fn advanced_mod_types_keep_their_id_family() {
    let Some((_data, item)) = item("en", "rare_ring_advanced.txt") else {
        return;
    };

    let request = build_query_full(
        &item,
        "Covens",
        &pt_trade::stat_choices(&item),
        &pt_trade::property_choices(&item),
        &[],
    );

    let stats = stat_filters(&request);
    for family in ["implicit.", "crafted.", "fractured."] {
        assert!(
            stats.iter().any(|(id, _, _)| id.starts_with(family)),
            "no {family} filter: {stats:?}"
        );
    }
}

#[test]
fn a_cleared_range_searches_the_stat_alone() {
    let Some((_data, item)) = item("en", "rare_ring.txt") else {
        return;
    };

    let mut choices = pt_trade::stat_choices(&item);
    for choice in &mut choices {
        choice.min = None;
        choice.max = None;
    }

    let request = build_query_with(&item, "Covens", &choices);
    for (id, min, max) in stat_filters(&request) {
        assert_eq!((min, max), (None, None), "{id} still filters a roll");
    }
}

/// The numbers above the modifiers become defence/weapon filters with a search margin, and they are
/// not left to the stat filters: a body armour is compared by its armour, not only by its mods.
#[test]
fn the_property_block_becomes_defence_filters() {
    let Some((data, item)) = item("ru", "magic_body_armour.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let armour = &request.query.filters.groups["armour_filters"].filters;

    // 0% quality body armour is normalized to 20% quality (420 * 1.2 * 0.9 = 453, 528 * 1.2 * 0.9 = 570).
    assert_eq!(armour["ar"].min, Some(453.0));
    assert_eq!(armour["ev"].min, Some(570.0));
    assert!(armour["ar"].max.is_none());
    assert!(!armour.contains_key("es"));
}

/// A weapon is filtered by its dps, and the elemental share stays out of the query when it is not
/// what the weapon is for.
#[test]
fn a_weapon_searches_its_dps() {
    let Some((data, item)) = item("en", "rare_axe.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
    let weapon = &request.query.filters.groups["weapon_filters"].filters;

    // (250 + 50) * 1.5 = 450, and 250 * 1.5 = 375, both relaxed by 10%.
    // eDPS = 75 (16.7% >= 15%), so EE2 includes it too (75 * 0.9 = 67).
    assert_eq!(weapon["dps"].min, Some(405.0));
    assert_eq!(weapon["pdps"].min, Some(337.0));
    assert_eq!(weapon["edps"].min, Some(67.0));
    assert!(!weapon.contains_key("aps"));
    assert!(!weapon.contains_key("crit"));
}

/// The site rejects `6.0` as a link count, so whole numbers are written without a fraction.
#[test]
fn whole_numbers_are_written_as_integers() {
    let Some((data, item)) = item("en", "linked_armour.txt") else {
        return;
    };
    let request = build_query(&item, "Covens", &data);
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
    let Some((_data, item)) = item("en", "rare_ring.txt") else {
        return;
    };

    let mut properties = pt_trade::property_choices(&item);
    let level = properties
        .iter()
        .position(|choice| choice.kind == pt_trade::PropertyKind::ItemLevel)
        .expect("the ring prints its item level");
    assert!(!properties[level].include);
    assert_eq!(properties[level].min, Some(82.0));

    let request = build_query_full(
        &item,
        "Covens",
        &pt_trade::stat_choices(&item),
        &properties,
        &[],
    );
    assert!(
        !request.query.filters.groups.contains_key("misc_filters") || {
            let misc = &request.query.filters.groups["misc_filters"].filters;
            !misc.contains_key("ilvl")
        }
    );

    properties[level].include = true;
    let request = build_query_full(
        &item,
        "Covens",
        &pt_trade::stat_choices(&item),
        &properties,
        &[],
    );
    let misc = &request.query.filters.groups["misc_filters"].filters;
    assert_eq!(misc["ilvl"].min, Some(82.0));
}

#[test]
fn poe2_queries_use_equipment_filters_type_ilvl_and_charm_mapping() {
    assert_eq!(
        category_trade_id_for("Charm", Game::Poe1),
        Some("azmeri.charm")
    );
    assert_eq!(
        category_trade_id_for("Charm", Game::Poe2),
        Some("flask.charm")
    );
    assert_eq!(
        category_trade_id_for("Crossbow", Game::Poe2),
        Some("weapon.crossbow")
    );
    assert_eq!(
        category_trade_id_for("Active Skill Gem", Game::Poe2),
        Some("gem.activegem")
    );

    let Some((data, armour)) = item_poe2("en", "rare_armour.txt") else {
        return;
    };
    let request = build_query(&armour, "Standard", &data);
    let equip = &request.query.filters.groups["equipment_filters"].filters;
    assert!(equip.contains_key("ar"), "armour under equipment_filters");
    assert!(equip.contains_key("es"), "es under equipment_filters");
    assert!(
        equip.contains_key("spirit"),
        "spirit under equipment_filters"
    );
    assert!(!request.query.filters.groups.contains_key("armour_filters"));
    assert_eq!(request.query.status.option, "available");

    // Default query folds the fractured life and desecrated/explicit resistances into pseudo
    // totals, while keeping the rune modifier off.
    let ids: Vec<&str> = request
        .query
        .stats
        .iter()
        .flat_map(|g| &g.filters)
        .map(|f| f.id.as_str())
        .collect();
    assert!(
        !ids.iter().any(|id| id.starts_with("rune.")),
        "rune starts disabled: {ids:?}"
    );
    assert!(
        ids.contains(&"pseudo.pseudo_total_elemental_resistance")
            && ids.contains(&"pseudo.pseudo_total_life"),
        "poe2 pseudo totals are enabled: {ids:?}"
    );

    // In default_choices, the rune modifier starts disabled.
    let (defaults, _) = pt_trade::default_choices(&armour, &data);
    assert!(
        defaults
            .iter()
            .all(|c| { armour.mods[c.modifier].kind != ModifierType::Rune || !c.include }),
        "rune choice must start disabled"
    );

    // Without pseudo totals, fractured & desecrated keep their own id families.
    let raw = build_query_full(
        &armour,
        "Standard",
        &pt_trade::stat_choices(&armour),
        &pt_trade::property_choices(&armour),
        &[],
    );
    let raw_ids: Vec<&str> = raw
        .query
        .stats
        .iter()
        .flat_map(|g| &g.filters)
        .map(|f| f.id.as_str())
        .collect();
    assert!(
        raw_ids.iter().any(|id| id.starts_with("fractured.")),
        "fractured id kept: {raw_ids:?}"
    );
    assert!(
        raw_ids.iter().any(|id| id.starts_with("desecrated.")),
        "desecrated id kept: {raw_ids:?}"
    );
    assert!(
        raw_ids.iter().any(|id| id.starts_with("rune.")),
        "rune id kept when toggled on: {raw_ids:?}"
    );

    // Waystone uses map_filters.map_tier.
    let Some((data, waystone)) = item_poe2("en", "waystone.txt") else {
        return;
    };
    let req = build_query(&waystone, "Standard", &data);
    let map = &req.query.filters.groups["map_filters"].filters;
    assert_eq!(map["map_tier"].min, Some(15.0));
    assert_eq!(map["map_tier"].max, Some(15.0));

    // Skill gem filters gem_level, gem_sockets, and type_filters.quality.
    let Some((data, gem)) = item_poe2("en", "skill_gem.txt") else {
        return;
    };
    let req = build_query(&gem, "Standard", &data);
    assert_eq!(
        req.query.filters.groups["misc_filters"].filters["gem_level"].min,
        Some(20.0)
    );
    assert_eq!(
        req.query.filters.groups["misc_filters"].filters["gem_sockets"].min,
        Some(5.0)
    );
    assert_eq!(
        req.query.filters.groups["type_filters"].filters["quality"].min,
        Some(20.0)
    );
}

#[test]
fn collapse_is_enabled_and_securable_status_is_emitted() {
    let Some((data, armour)) = item_poe2("en", "rare_armour.txt") else {
        return;
    };
    let (stats, pseudo) = pt_trade::default_choices(&armour, &data);
    let props = pt_trade::property_choices(&armour);
    let request = pt_trade::build_query_with_status(
        &armour,
        "Standard",
        &stats,
        &props,
        &pseudo,
        pt_trade::ListingStatus::Securable,
    );
    assert_eq!(request.query.status.option, "securable");
    assert_eq!(
        request.query.filters.groups["trade_filters"].filters["collapse"].option,
        Some(pt_trade::FilterOption::Text(String::from("true")))
    );
}

#[test]
fn anointments_and_instilled_mods_emit_option_ids() {
    // PoE 1: pipe-encoded option id (`enchant.stat_2954116742|22535`).
    if let Some(data) = data("en") {
        let text = "\
Item Class: Amulets
Rarity: Rare
Test Charm
Gold Amulet
--------
Item Level: 82
--------
Allocates Whispers of Doom (enchant)
";
        let item = pt_item::parse(text, &data).expect("poe1 amulet parses");
        let req = build_query(&item, "Standard", &data);
        let filter = req
            .query
            .stats
            .iter()
            .flat_map(|g| &g.filters)
            .find(|f| f.id == "enchant.stat_2954116742")
            .expect("poe1 anointment filter emitted");
        assert_eq!(
            filter.value.as_ref().and_then(|v| v.option.clone()),
            Some(pt_trade::FilterOption::Number(22535))
        );
    }

    // PoE 2: `trade.option = true` with numeric `matcher.value`.
    if let Some(data) = data_for(Game::Poe2, "en") {
        let text = "\
Item Class: Amulets
Rarity: Rare
Test Charm
Gold Amulet
--------
Item Level: 82
--------
Allocates Void (enchant)
";
        let item = pt_item::parse(text, &data).expect("poe2 amulet parses");
        let req = build_query(&item, "Standard", &data);
        let filter = req
            .query
            .stats
            .iter()
            .flat_map(|g| &g.filters)
            .find(|f| f.id == "enchant.stat_2954116742")
            .expect("poe2 instilled filter emitted");
        assert_eq!(
            filter.value.as_ref().and_then(|v| v.option.clone()),
            Some(pt_trade::FilterOption::Number(3492))
        );
    }
}

#[test]
fn attribute_mana_and_energy_shield_pseudo_totals_work_in_both_games() {
    for game in [Game::Poe1, Game::Poe2] {
        let Some(data) = data_for(game, "en") else {
            continue;
        };
        let text = "\
Item Class: Rings
Rarity: Rare
Test Band
Gold Ring
--------
Item Level: 82
--------
+30 to Strength
+20 to all Attributes
+40 to maximum Mana
+35 to maximum Energy Shield
";
        let item = pt_item::parse(text, &data).expect("ring parses");
        let pseudos = pt_trade::pseudo_choices(&item, &data);
        let ids: Vec<&str> = pseudos.iter().map(|p| p.id.as_str()).collect();
        assert!(
            ids.contains(&"pseudo.pseudo_total_strength"),
            "{game}: {ids:?}"
        );
        assert!(
            ids.contains(&"pseudo.pseudo_total_all_attributes"),
            "{game}: {ids:?}"
        );
        assert!(ids.contains(&"pseudo.pseudo_total_mana"), "{game}: {ids:?}");
        assert!(
            ids.contains(&"pseudo.pseudo_total_energy_shield"),
            "{game}: {ids:?}"
        );
        let str_total = pseudos
            .iter()
            .find(|p| p.id == "pseudo.pseudo_total_strength")
            .unwrap();
        assert!(!str_total.include, "new pseudo totals start off");
        assert_eq!(str_total.min, Some(50.0));
        let mana_total = pseudos
            .iter()
            .find(|p| p.id == "pseudo.pseudo_total_mana")
            .unwrap();
        // PoE 1: 40 mana + 0.5 * 20 int = 50 mana; PoE 2: 40 mana + 2.0 * 20 int = 80 mana.
        let expected_mana = if game == Game::Poe2 { 80.0 } else { 50.0 };
        assert_eq!(mana_total.min, Some(expected_mana), "game={game}");
    }
}

#[test]
fn poe2_tablet_charm_jewel_flask_rune_and_unique_ring_queries() {
    let Some((data, tablet)) = item_poe2("en", "tablet.txt") else {
        return;
    };
    let req = build_query(&tablet, "Standard", &data);
    // Tablets and charms search by exact base type rather than relaxed category (matching EE2).
    assert_eq!(req.query.base_type.as_deref(), Some("Breach Tablet"));
    assert!(
        !req.query.filters.groups["type_filters"]
            .filters
            .contains_key("category")
    );

    let Some((data, charm)) = item_poe2("en", "charm.txt") else {
        return;
    };
    let req = build_query(&charm, "Standard", &data);
    assert_eq!(req.query.base_type.as_deref(), Some("Amethyst Charm"));
    assert!(
        !req.query.filters.groups["type_filters"]
            .filters
            .contains_key("category")
    );

    let Some((data, jewel)) = item_poe2("en", "jewel.txt") else {
        return;
    };
    let req = build_query(&jewel, "Standard", &data);
    assert_eq!(
        req.query.filters.groups["type_filters"].filters["category"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("jewel")
    );

    let Some((data, flask)) = item_poe2("en", "flask.txt") else {
        return;
    };
    let req = build_query(&flask, "Standard", &data);
    assert_eq!(
        req.query.filters.groups["type_filters"].filters["category"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("flask")
    );

    let Some((_, rune)) = item_poe2("en", "rune.txt") else {
        return;
    };
    assert_eq!(pt_trade::ninja::overview_type_for(&rune), Some("Ultimatum"));

    let Some((data, unique)) = item_poe2("en", "unique_ring.txt") else {
        return;
    };
    let req = build_query(&unique, "Standard", &data);
    assert_eq!(req.query.name.as_deref(), Some("Andvarius"));
    assert_eq!(req.query.base_type.as_deref(), Some("Gold Ring"));
}

#[test]
fn advanced_copy_keeps_plain_explicits_off_and_enables_pseudos() {
    let Some((data, ring)) = item_poe2("en", "rare_ring_advanced.txt") else {
        return;
    };
    let (choices, pseudo) = pt_trade::default_choices(&ring, &data);
    let choice_for = |needle: &str| {
        choices
            .iter()
            .find(|c| ring.mods[c.modifier].stats[c.stat].stat.contains(needle))
            .expect("stat choice present")
    };

    // Matching EE2's `initUiModFilters`, plain explicit rolls stay off on a regular price check
    // even when Ctrl+Alt+C labels them T1 or T2.
    assert!(
        !choice_for("maximum Mana").include,
        "T1 explicit Mana should start disabled (EE2 parity)"
    );
    assert!(
        !choice_for("Cold Resistance").include,
        "T5 explicit Cold Resistance should start disabled"
    );
    assert!(
        !choice_for("maximum Life").include,
        "T1 Life absorbed into pseudo total should be disabled"
    );
    assert!(
        !choice_for("Fire Resistance").include,
        "T2 Fire Res absorbed into pseudo total should be disabled"
    );
    assert!(
        pseudo
            .iter()
            .any(|p| p.id == "pseudo.pseudo_total_life" && p.include),
        "total life pseudo active"
    );
    assert!(
        pseudo
            .iter()
            .any(|p| p.id == "pseudo.pseudo_total_elemental_resistance" && p.include),
        "total elemental resistance pseudo active"
    );
}

#[test]
fn listing_age_option_sets_or_omits_indexed_filter() {
    let Some((data, tablet)) = item_poe2("en", "tablet.txt") else {
        return;
    };
    let (stats, pseudo) = pt_trade::default_choices(&tablet, &data);
    let props = pt_trade::property_choices(&tablet);

    let any = pt_trade::build_query_with_options(
        &tablet,
        "Standard",
        &stats,
        &props,
        &pseudo,
        pt_trade::QueryOptions {
            status: pt_trade::ListingStatus::Available,
            max_age: pt_trade::ListingAge::Any,
            price_currency: None,
            exact_base: false,
            corrupted: pt_trade::CorruptedFilter::Auto,
            sanctified: pt_trade::SanctifiedFilter::Auto,
        },
    );
    assert!(
        !any.query.filters.groups["trade_filters"]
            .filters
            .contains_key("indexed")
    );

    let three_days = pt_trade::build_query_with_options(
        &tablet,
        "Standard",
        &stats,
        &props,
        &pseudo,
        pt_trade::QueryOptions {
            status: pt_trade::ListingStatus::Securable,
            max_age: pt_trade::ListingAge::Days3,
            price_currency: None,
            exact_base: false,
            corrupted: pt_trade::CorruptedFilter::Auto,
            sanctified: pt_trade::SanctifiedFilter::Auto,
        },
    );
    assert_eq!(three_days.query.status.option, "securable");
    assert_eq!(
        three_days.query.filters.groups["trade_filters"].filters["indexed"].option,
        Some(pt_trade::FilterOption::Text(String::from("3days")))
    );
}

#[test]
fn price_currency_option_applies_per_game_filter() {
    let Some((data_poe1, rare_poe1)) = item("en", "rare_ring.txt") else {
        return;
    };
    let (stats1, pseudo1) = pt_trade::default_choices(&rare_poe1, &data_poe1);
    let props1 = pt_trade::property_choices(&rare_poe1);

    let price_opt = |req: &pt_trade::SearchRequest| {
        req.query
            .filters
            .groups
            .get("trade_filters")
            .and_then(|g| g.filters.get("price"))
            .and_then(|v| v.option.as_ref())
            .and_then(pt_trade::FilterOption::as_str)
            .map(str::to_owned)
    };

    let poe1_cases = [
        (pt_trade::PriceCurrency::ChaosDivine, Some("chaos_divine")),
        (pt_trade::PriceCurrency::Chaos, Some("chaos")),
        (pt_trade::PriceCurrency::Divine, Some("divine")),
        (pt_trade::PriceCurrency::Any, None),
    ];
    for (currency, expected) in poe1_cases {
        let req = pt_trade::build_query_with_options(
            &rare_poe1,
            "Covens",
            &stats1,
            &props1,
            &pseudo1,
            pt_trade::QueryOptions {
                status: pt_trade::ListingStatus::Available,
                max_age: pt_trade::ListingAge::Any,
                price_currency: Some(currency),
                exact_base: false,
                corrupted: pt_trade::CorruptedFilter::Auto,
                sanctified: pt_trade::SanctifiedFilter::Auto,
            },
        );
        assert_eq!(price_opt(&req).as_deref(), expected, "poe1 {currency:?}");
    }

    let Some((data_poe2, tablet)) = item_poe2("en", "tablet.txt") else {
        return;
    };
    let (stats2, pseudo2) = pt_trade::default_choices(&tablet, &data_poe2);
    let props2 = pt_trade::property_choices(&tablet);

    let poe2_cases = [
        (
            pt_trade::PriceCurrency::ExaltedDivine,
            Some("exalted_divine"),
        ),
        (pt_trade::PriceCurrency::Exalted, Some("exalted")),
        (pt_trade::PriceCurrency::Chaos, Some("chaos")),
        (pt_trade::PriceCurrency::Divine, Some("divine")),
        (pt_trade::PriceCurrency::Any, None),
    ];
    for (currency, expected) in poe2_cases {
        let req = pt_trade::build_query_with_options(
            &tablet,
            "Standard",
            &stats2,
            &props2,
            &pseudo2,
            pt_trade::QueryOptions {
                status: pt_trade::ListingStatus::Available,
                max_age: pt_trade::ListingAge::Any,
                price_currency: Some(currency),
                exact_base: false,
                corrupted: pt_trade::CorruptedFilter::Auto,
                sanctified: pt_trade::SanctifiedFilter::Auto,
            },
        );
        assert_eq!(price_opt(&req).as_deref(), expected, "poe2 {currency:?}");
    }
}

#[test]
fn single_tier_jewel_does_not_auto_enable_explicit_mods() {
    let root = data_root();
    if !snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        return;
    }
    let data = Data::load_for(root, Game::Poe2, "en").expect("poe2 en loads");
    let text = "\
Item Class: Jewels
Rarity: Rare
Grim Shard
Emerald
--------
Item Level: 78
--------
{ Prefix Modifier \"Sharpening\" (Tier: 1) }
12% increased Critical Hit Chance for Attacks
{ Prefix Modifier \"Honed\" (Tier: 1) }
10% increased Attack Speed with Bows
{ Suffix Modifier \"of Recovery\" (Tier: 1) }
18% increased Life Recovery from Flasks
{ Suffix Modifier \"of the Archer\" (Tier: 1) }
8% increased Projectile Damage";
    let jewel = pt_item::parse(text, &data).expect("jewel parses");
    assert_eq!(jewel.category.as_deref(), Some("Jewel"));
    let (choices, _) = pt_trade::default_choices(&jewel, &data);
    assert!(
        choices
            .iter()
            .filter(|c| jewel.mods[c.modifier].kind == pt_item::ModifierType::Explicit)
            .all(|c| !c.include),
        "single-tier jewel explicits must start disabled: {choices:?}"
    );
}

#[test]
fn multi_tier_equipment_leaves_plain_explicits_off_including_t1_regen() {
    let root = data_root();
    if !snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        return;
    }
    let data = Data::load_for(root, Game::Poe2, "en").expect("poe2 en loads");
    let text = "\
Item Class: Rings
Rarity: Rare
Rapture Coil
Gold Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"P1\" (Tier: 2) }
+65 to maximum Mana
{ Prefix Modifier \"P2\" (Tier: 1) }
15% increased Rarity of Items found
{ Prefix Modifier \"P3\" (Tier: 1) }
+120 to Accuracy Rating
{ Suffix Modifier \"S1\" (Tier: 1) }
Regenerate 13.9 Life per second
{ Suffix Modifier \"S2\" (Tier: 1) }
10% increased Cast Speed";
    let ring = pt_item::parse(text, &data).expect("ring parses");
    let (choices, _) = pt_trade::default_choices(&ring, &data);
    let enabled: Vec<(Option<u8>, &str)> = choices
        .iter()
        .filter(|c| ring.mods[c.modifier].kind == pt_item::ModifierType::Explicit && c.include)
        .map(|c| {
            let m = &ring.mods[c.modifier];
            (m.tier, m.stats[c.stat].stat.as_str())
        })
        .collect();
    assert!(
        enabled.is_empty(),
        "expected plain T1/T2 explicits (including Life Regen) disabled by default, got: {enabled:?}"
    );
}

#[test]
fn ee2_parity_ring_boots_and_sanctified_misc_filter() {
    let root = data_root();
    if !snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        return;
    }
    let data = Data::load_for(root, Game::Poe2, "en").expect("poe2 en loads");

    // 1. PoE 2 Ring: Str -> 2.0x Life (70 + 60 = 130), Chaos Res ON by default, category search,
    // sanctified = false, fractured_item omitted unless exact_base = true.
    let ring_text = "\
Item Class: Rings
Rarity: Rare
Storm Band
Gold Ring
--------
Item Level: 82
--------
+70 to maximum Life
+30 to Strength
+30% to Fire Resistance
+30% to Cold Resistance
+20% to Chaos Resistance";
    let ring = pt_item::parse(ring_text, &data).expect("ring parses");
    let (stats, pseudo) = pt_trade::default_choices(&ring, &data);
    let props = pt_trade::property_choices(&ring);
    let life = pseudo
        .iter()
        .find(|p| p.id == "pseudo.pseudo_total_life")
        .expect("life pseudo");
    assert_eq!(life.min, Some(130.0));
    assert!(life.include);
    let chaos = pseudo
        .iter()
        .find(|p| p.id == "pseudo.pseudo_total_chaos_resistance")
        .expect("chaos pseudo");
    assert_eq!(chaos.min, Some(20.0));
    assert!(chaos.include);

    let relaxed = pt_trade::build_query_with_options(
        &ring,
        "Standard",
        &stats,
        &props,
        &pseudo,
        pt_trade::QueryOptions {
            status: pt_trade::ListingStatus::Securable,
            max_age: pt_trade::ListingAge::Any,
            price_currency: Some(pt_trade::PriceCurrency::ExaltedDivine),
            exact_base: false,
            corrupted: pt_trade::CorruptedFilter::Auto,
            sanctified: pt_trade::SanctifiedFilter::Auto,
        },
    );
    assert!(relaxed.query.base_type.is_none());
    let misc = &relaxed.query.filters.groups["misc_filters"].filters;
    assert_eq!(
        misc["sanctified"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("false")
    );
    assert!(!misc.contains_key("fractured_item"));

    let exact = pt_trade::build_query_with_options(
        &ring,
        "Standard",
        &stats,
        &props,
        &pseudo,
        pt_trade::QueryOptions {
            status: pt_trade::ListingStatus::Securable,
            max_age: pt_trade::ListingAge::Any,
            price_currency: Some(pt_trade::PriceCurrency::ExaltedDivine),
            exact_base: true,
            corrupted: pt_trade::CorruptedFilter::Auto,
            sanctified: pt_trade::SanctifiedFilter::Auto,
        },
    );
    assert_eq!(exact.query.base_type.as_deref(), Some("Gold Ring"));
    assert_eq!(
        exact.query.filters.groups["misc_filters"].filters["fractured_item"]
            .option
            .as_ref()
            .and_then(pt_trade::FilterOption::as_str),
        Some("false")
    );

    // 2. PoE 2 Boots: 0% Q ES normalized to Q20% (200 * 1.2 * 0.9 = 216), Movement Speed ON,
    // local ES explicit mod deduplicated.
    let boots_text = "\
Item Class: Boots
Rarity: Rare
Wind Striders
Bangled Sandals
--------
Energy Shield: 200 (augmented)
--------
Item Level: 82
--------
{ Prefix Modifier \"Runner\" (Tier: 1) }
30% increased Movement Speed
{ Prefix Modifier \"Resplendent\" (Tier: 1) }
+50 to maximum Energy Shield
{ Suffix Modifier \"of the Drake\" (Tier: 2) }
+30% to Fire Resistance
{ Suffix Modifier \"of the Seal\" (Tier: 2) }
+30% to Cold Resistance";
    let boots = pt_item::parse(boots_text, &data).expect("boots parse");
    let (b_stats, b_pseudo) = pt_trade::default_choices(&boots, &data);
    let b_props = pt_trade::property_choices(&boots);
    let es = b_props
        .iter()
        .find(|p| p.kind == pt_trade::PropertyKind::EnergyShield)
        .expect("ES prop");
    assert_eq!(es.min, Some(216.0));
    let ms = b_pseudo
        .iter()
        .find(|p| p.id == "pseudo.pseudo_increased_movement_speed")
        .expect("MS pseudo");
    assert!(ms.include);
    assert_eq!(ms.min, Some(30.0));
    let local_es_enabled = b_stats.iter().any(|c| {
        boots.mods[c.modifier].stats[c.stat]
            .stat
            .contains("maximum Energy Shield")
            && c.include
    });
    assert!(!local_es_enabled, "local ES mod must not double-count");
}

#[test]
fn corrupted_filter_overrides_default_for_poe1_and_poe2() {
    let corrupted_opt = |req: &pt_trade::SearchRequest| {
        req.query
            .filters
            .groups
            .get("misc_filters")
            .and_then(|g| g.filters.get("corrupted"))
            .and_then(|v| v.option.as_ref())
            .and_then(pt_trade::FilterOption::as_str)
            .map(str::to_owned)
    };

    if let Some((data_poe2, armour)) = item_poe2("en", "rare_armour.txt") {
        assert!(pt_trade::supports_corrupted_filter(&armour));
        assert_eq!(
            pt_trade::CorruptedFilter::initial_for(&armour),
            pt_trade::CorruptedFilter::Uncorrupted
        );
        let (stats, pseudo) = pt_trade::default_choices(&armour, &data_poe2);
        let props = pt_trade::property_choices(&armour);

        for (filter, expected) in [
            (pt_trade::CorruptedFilter::Auto, Some("false")),
            (pt_trade::CorruptedFilter::Any, None),
            (pt_trade::CorruptedFilter::Uncorrupted, Some("false")),
            (pt_trade::CorruptedFilter::Corrupted, Some("true")),
        ] {
            let req = pt_trade::build_query_with_options(
                &armour,
                "Standard",
                &stats,
                &props,
                &pseudo,
                pt_trade::QueryOptions {
                    corrupted: filter,
                    ..pt_trade::QueryOptions::default()
                },
            );
            assert_eq!(
                corrupted_opt(&req).as_deref(),
                expected,
                "poe2 rare_armour {filter:?}"
            );
            if filter == pt_trade::CorruptedFilter::Corrupted {
                let misc = &req.query.filters.groups["misc_filters"].filters;
                assert!(!misc.contains_key("mirrored"));
            }
        }
    }

    if let Some((data_poe1, ring)) = item("en", "rare_ring.txt") {
        assert!(pt_trade::supports_corrupted_filter(&ring));
        assert_eq!(
            pt_trade::CorruptedFilter::initial_for(&ring),
            pt_trade::CorruptedFilter::Any
        );
        let (stats, pseudo) = pt_trade::default_choices(&ring, &data_poe1);
        let props = pt_trade::property_choices(&ring);

        for (filter, expected) in [
            (pt_trade::CorruptedFilter::Auto, None),
            (pt_trade::CorruptedFilter::Any, None),
            (pt_trade::CorruptedFilter::Uncorrupted, Some("false")),
            (pt_trade::CorruptedFilter::Corrupted, Some("true")),
        ] {
            let req = pt_trade::build_query_with_options(
                &ring,
                "Covens",
                &stats,
                &props,
                &pseudo,
                pt_trade::QueryOptions {
                    corrupted: filter,
                    ..pt_trade::QueryOptions::default()
                },
            );
            assert_eq!(
                corrupted_opt(&req).as_deref(),
                expected,
                "poe1 corrupted rare_ring {filter:?}"
            );
        }
    }

    if let Some((_, unique)) = item("en", "unique_belt.txt") {
        assert!(pt_trade::supports_corrupted_filter(&unique));
        assert_eq!(
            pt_trade::CorruptedFilter::initial_for(&unique),
            pt_trade::CorruptedFilter::Uncorrupted
        );
    }
    if let Some((_, gem)) = item("en", "gem.txt") {
        assert!(pt_trade::supports_corrupted_filter(&gem));
        assert_eq!(
            pt_trade::CorruptedFilter::initial_for(&gem),
            pt_trade::CorruptedFilter::Any
        );
    }
    if let Some((_, currency)) = item("en", "currency.txt") {
        assert!(!pt_trade::supports_corrupted_filter(&currency));
        assert_eq!(
            pt_trade::CorruptedFilter::initial_for(&currency),
            pt_trade::CorruptedFilter::Any
        );
    }
}

#[test]
fn property_display_value_reports_q20_scaling() {
    let root = data_root();
    if !snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        return;
    }
    let data = Data::load_for(root, Game::Poe2, "en").expect("poe2 en loads");

    let unqual_armour_text = "\
Item Class: Boots
Rarity: Rare
Wind Striders
Bangled Sandals
--------
Energy Shield: 200 (augmented)
--------
Item Level: 82";
    let unqual_armour = pt_item::parse(unqual_armour_text, &data).expect("armour parses");
    let (es, q20) =
        pt_trade::property_display_value(&unqual_armour, pt_trade::PropertyKind::EnergyShield)
            .expect("es value");
    assert!((es - 240.0).abs() < 1e-6);
    assert!(q20);

    let corrupted_armour_text = "\
Item Class: Boots
Rarity: Rare
Wind Striders
Bangled Sandals
--------
Energy Shield: 200 (augmented)
--------
Item Level: 82
--------
Corrupted";
    let corrupted_armour =
        pt_item::parse(corrupted_armour_text, &data).expect("corrupted armour parses");
    let (es_c, q20_c) =
        pt_trade::property_display_value(&corrupted_armour, pt_trade::PropertyKind::EnergyShield)
            .expect("es value");
    assert!((es_c - 200.0).abs() < 1e-6);
    assert!(!q20_c);

    if let Some((_, crossbow)) = item_poe2("en", "rare_crossbow.txt") {
        let (total, q20_w) =
            pt_trade::property_display_value(&crossbow, pt_trade::PropertyKind::TotalDps)
                .expect("dps value");
        // 20% quality already: (60 + 20 + 15) * 1.6 = 152
        assert!((total - 152.0).abs() < 1e-6);
        assert!(!q20_w);
    }

    let unqual_weapon_text = "\
Item Class: Crossbows
Rarity: Rare
Test Volley
Makeshift Crossbow
--------
Physical Damage: 50-50
Fire Damage: 10-10
Attacks per Second: 2.00
--------
Item Level: 75";
    let unqual_weapon = pt_item::parse(unqual_weapon_text, &data).expect("weapon parses");
    let (pdps, pdps_q20) =
        pt_trade::property_display_value(&unqual_weapon, pt_trade::PropertyKind::PhysicalDps)
            .expect("pdps value");
    assert!((pdps - 120.0).abs() < 1e-6);
    assert!(pdps_q20);
    let (edps, edps_q20) =
        pt_trade::property_display_value(&unqual_weapon, pt_trade::PropertyKind::ElementalDps)
            .expect("edps value");
    assert!((edps - 20.0).abs() < 1e-6);
    assert!(!edps_q20);
    let (tdps, tdps_q20) =
        pt_trade::property_display_value(&unqual_weapon, pt_trade::PropertyKind::TotalDps)
            .expect("tdps value");
    assert!((tdps - 140.0).abs() < 1e-6);
    assert!(tdps_q20);
}

#[test]
fn sanctified_filter_applies_only_to_poe2() {
    let sanctified_opt = |req: &pt_trade::SearchRequest| {
        req.query
            .filters
            .groups
            .get("misc_filters")
            .and_then(|g| g.filters.get("sanctified"))
            .and_then(|v| v.option.as_ref())
            .and_then(pt_trade::FilterOption::as_str)
            .map(str::to_owned)
    };

    let root = data_root();
    if snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        let data = Data::load_for(root, Game::Poe2, "en").expect("poe2 en loads");
        let text = "\
Item Class: Rings
Rarity: Rare
Sacred Coil
Gold Ring
--------
Item Level: 82
--------
+70 to maximum Life
--------
Sanctified";
        let item = pt_item::parse(text, &data).expect("sanctified ring parses");
        assert!(item.is_sanctified);
        assert_eq!(
            pt_trade::SanctifiedFilter::initial_for(&item),
            pt_trade::SanctifiedFilter::Sanctified
        );
        let (stats, pseudo) = pt_trade::default_choices(&item, &data);
        let props = pt_trade::property_choices(&item);
        for (filter, expected) in [
            (pt_trade::SanctifiedFilter::Auto, Some("true")),
            (pt_trade::SanctifiedFilter::Any, None),
            (pt_trade::SanctifiedFilter::Unsanctified, Some("false")),
            (pt_trade::SanctifiedFilter::Sanctified, Some("true")),
        ] {
            let req = pt_trade::build_query_with_options(
                &item,
                "Standard",
                &stats,
                &props,
                &pseudo,
                pt_trade::QueryOptions {
                    sanctified: filter,
                    ..pt_trade::QueryOptions::default()
                },
            );
            assert_eq!(
                sanctified_opt(&req).as_deref(),
                expected,
                "poe2 sanctified {filter:?}"
            );
        }

        if let Some((data_armour, armour)) = item_poe2("en", "rare_armour.txt") {
            assert_eq!(
                pt_trade::SanctifiedFilter::initial_for(&armour),
                pt_trade::SanctifiedFilter::Auto
            );
            let (s, p) = pt_trade::default_choices(&armour, &data_armour);
            let pr = pt_trade::property_choices(&armour);
            for (filter, expected) in [
                (pt_trade::SanctifiedFilter::Auto, Some("false")),
                (pt_trade::SanctifiedFilter::Any, None),
                (pt_trade::SanctifiedFilter::Unsanctified, Some("false")),
                (pt_trade::SanctifiedFilter::Sanctified, Some("true")),
            ] {
                let req = pt_trade::build_query_with_options(
                    &armour,
                    "Standard",
                    &s,
                    &pr,
                    &p,
                    pt_trade::QueryOptions {
                        sanctified: filter,
                        ..pt_trade::QueryOptions::default()
                    },
                );
                assert_eq!(
                    sanctified_opt(&req).as_deref(),
                    expected,
                    "poe2 normal armour {filter:?}"
                );
            }
        }
    }

    if let Some((data_poe1, ring)) = item("en", "rare_ring.txt") {
        assert_eq!(
            pt_trade::SanctifiedFilter::initial_for(&ring),
            pt_trade::SanctifiedFilter::Auto
        );
        let (s, p) = pt_trade::default_choices(&ring, &data_poe1);
        let pr = pt_trade::property_choices(&ring);
        let req = pt_trade::build_query_with_options(
            &ring,
            "Covens",
            &s,
            &pr,
            &p,
            pt_trade::QueryOptions {
                sanctified: pt_trade::SanctifiedFilter::Sanctified,
                ..pt_trade::QueryOptions::default()
            },
        );
        assert_eq!(sanctified_opt(&req), None);
    }
}
