//! Integration tests over the fixture corpus in `tests/items/<lang>/`.
//!
//! Each fixture is item text in the shape the game copies. The expectations are written out per
//! file instead of being derived from the parser, so a regression shows up as a diff rather than as
//! silently agreeing with itself.
//!
//! The two rare rings are constructed examples: `rare_ring.txt` is an implicit plus four explicit
//! mods, kept together to cover implicit matching, and `rare_ring_advanced.txt` is the same item in
//! the `Ctrl+Alt+C` shape, which is the only place crafted and fractured mods say what they are.
//! Their exact roll combinations do not exist on the trade site, so a live price check of those
//! files legitimately finds nothing. `rare_ring_kinds.txt` is a third constructed ring, one
//! implicit plus one explicit, for the query tests that need each modifier kind on its own.

use std::path::{Path, PathBuf};

use pt_data::{Data, Game, snapshot_dir};
use pt_item::{Corruption, Influence, Item, ModifierType, ParseError, Rarity, Sockets, StackSize};

fn data_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")
}

fn items_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/items")
}

/// Whether a missing snapshot has to fail the run instead of skipping the test.
///
/// CI sets `PT_REQUIRE_DATA`: without the data these tests finish in 0,00 s and prove nothing,
/// which is exactly the regression the audit found. Locally the snapshot is gitignored, so a
/// missing `data/` is a skip; `cargo test -- --nocapture` shows the `SKIPPED` line.
fn data_is_required() -> bool {
    std::env::var_os("PT_REQUIRE_DATA").is_some() || std::env::var_os("CI").is_some()
}

/// Loads the game data for `game` and `lang`, skipping the test when the gitignored snapshot is
/// absent.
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

fn parse_poe2(lang: &str, name: &str) -> Option<Item> {
    let data = data_for(Game::Poe2, lang)?;
    let path = items_root().join("poe2").join(lang).join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("cannot read {}: {error}", path.display());
    });
    Some(pt_item::parse(&text, &data).unwrap_or_else(|error| {
        panic!("{} does not parse: {error}", path.display());
    }))
}

/// Loads the game data for `lang`, skipping the test when the gitignored snapshot is absent.
fn data(lang: &str) -> Option<Data> {
    data_for(Game::Poe1, lang)
}

fn parse(lang: &str, name: &str) -> Option<Item> {
    let data = data(lang)?;
    let path = items_root().join(lang).join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("cannot read {}: {error}", path.display());
    });
    Some(pt_item::parse(&text, &data).unwrap_or_else(|error| {
        panic!("{} does not parse: {error}", path.display());
    }))
}

#[test]
fn rare_ring_english() {
    let Some(item) = parse("en", "rare_ring.txt") else {
        return;
    };

    assert_eq!(item.rarity, Some(Rarity::Rare));
    assert_eq!(item.name, "Doom Glance");
    assert_eq!(item.base_type.as_deref(), Some("Gold Ring"));
    assert_eq!(item.info.ref_name, "Gold Ring");
    assert_eq!(item.category.as_deref(), Some("Ring"));
    assert_eq!(item.item_level, Some(82));
    assert_eq!(item.corruption, Some(Corruption { twice: false }));
    assert_eq!(item.influences, []);
    let stats: Vec<(&str, f64)> = item
        .mods
        .iter()
        .flat_map(|modifier| &modifier.stats)
        .map(|stat| {
            (
                stat.stat.as_str(),
                stat.roll.map(|roll| roll.value).unwrap_or_default(),
            )
        })
        .collect();
    assert!(
        stats.contains(&("+# to maximum Life", 72.0)),
        "explicit modifiers are matched: {stats:?}"
    );
    assert!(
        stats.contains(&("+#% to all Elemental Resistances", 18.0)),
        "the implicit is matched too: {stats:?}"
    );
}

/// Advanced headers are the only marker crafted and fractured mods have; the lines under them must
/// be searched under the ids of that type, not as explicit ones.
#[test]
fn advanced_headers_name_crafted_and_fractured_mods() {
    for (lang, file) in [
        ("en", "rare_ring_advanced.txt"),
        ("ru", "rare_ring_advanced.txt"),
    ] {
        let Some(item) = parse(lang, file) else {
            return;
        };
        assert_eq!(
            item.mods
                .iter()
                .map(|modifier| modifier.kind)
                .collect::<Vec<_>>(),
            [
                ModifierType::Implicit,
                ModifierType::Crafted,
                ModifierType::Fractured
            ],
            "{lang}: the headers are read in order"
        );
        for modifier in &item.mods {
            let stat = &modifier.stats[0];
            assert!(
                stat.trade.ids.contains_key(modifier.kind.as_str()),
                "{lang}: {} has no {:?} id: {:?}",
                stat.stat,
                modifier.kind,
                stat.trade.ids
            );
        }
        assert_eq!(item.mods[1].stats[0].stat, "+# to maximum Life");
        assert_eq!(item.mods[2].stats[0].stat, "+#% to Cold Resistance");
    }
}

#[test]
fn rare_ring_russian() {
    let Some(item) = parse("ru", "rare_ring.txt") else {
        return;
    };

    assert_eq!(item.rarity, Some(Rarity::Rare));
    assert_eq!(item.base_type.as_deref(), Some("Золотое кольцо"));
    // Both languages resolve to the same database record, which is what the trade query needs.
    assert_eq!(item.info.ref_name, "Gold Ring");
    assert_eq!(item.category.as_deref(), Some("Ring"));
    assert_eq!(item.item_level, Some(82));
    assert_eq!(item.corruption, Some(Corruption { twice: false }));
}

#[test]
fn unique_belt_english_and_russian() {
    let Some(english) = parse("en", "unique_belt.txt") else {
        return;
    };
    assert_eq!(english.rarity, Some(Rarity::Unique));
    assert_eq!(english.search_name(), "Headhunter");
    assert_eq!(english.info.ref_name, "Headhunter");
    assert_eq!(english.category.as_deref(), Some("Belt"));

    let Some(russian) = parse("ru", "unique_belt.txt") else {
        return;
    };
    assert_eq!(russian.rarity, Some(Rarity::Unique));
    assert_eq!(russian.info.ref_name, "Abberath's Hooves");
    assert_eq!(russian.category.as_deref(), Some("Boots"));
    assert_eq!(russian.item_level, Some(80));
}

#[test]
fn gem_level_and_quality() {
    let Some(english) = parse("en", "gem.txt") else {
        return;
    };
    assert_eq!(english.category.as_deref(), Some("Gem"));
    assert_eq!(english.info.namespace, "GEM");
    assert_eq!(english.gem_level, Some(20));
    assert_eq!(english.quality, Some(20));

    let Some(russian) = parse("ru", "gem.txt") else {
        return;
    };
    assert_eq!(russian.info.ref_name, "Fireball");
    assert_eq!(russian.gem_level, Some(20));
    assert_eq!(russian.quality, Some(20));
}

#[test]
fn currency_stack_size() {
    let Some(english) = parse("en", "currency.txt") else {
        return;
    };
    assert_eq!(english.category.as_deref(), Some("Currency"));
    assert_eq!(english.info.ref_name, "Chaos Orb");
    assert_eq!(english.info.trade_tag.as_deref(), Some("chaos"));
    assert_eq!(
        english.stack_size,
        Some(StackSize {
            value: 123,
            max: 10
        })
    );

    let Some(russian) = parse("ru", "currency.txt") else {
        return;
    };
    assert_eq!(russian.info.ref_name, "Chaos Orb");
    assert_eq!(
        russian.stack_size,
        Some(StackSize {
            value: 123,
            max: 10
        })
    );
}

/// A divination card prints no base line: its name is the whole item, and the name is what the
/// trade site searches it by.
#[test]
fn divination_card_resolves_by_name() {
    for lang in ["en", "ru"] {
        let Some(item) = parse(lang, "divination_card.txt") else {
            return;
        };
        assert_eq!(item.category.as_deref(), Some("Divination Card"), "{lang}");
        assert_eq!(
            item.name,
            if lang == "en" {
                "The Doctor"
            } else {
                "Доктор"
            }
        );
        assert_eq!(item.info.ref_name, "The Doctor", "{lang}");
        assert_eq!(
            item.info.trade_tag, None,
            "{lang}: cards are not on the exchange"
        );
        assert_eq!(
            item.stack_size,
            Some(StackSize { value: 1, max: 8 }),
            "{lang}"
        );
    }
}

#[test]
fn quality_and_sockets() {
    let Some(item) = parse("en", "six_link.txt") else {
        return;
    };
    assert_eq!(item.quality, Some(20));
    assert_eq!(
        item.sockets,
        Some(Sockets {
            white: 2,
            linked: None
        })
    );
    assert_eq!(item.item_level, Some(86));

    // Only 5- and 6-links are recorded: a shorter link group says nothing about the item's price,
    // and the trade query must not filter on it.
    let Some(item) = parse("en", "linked_armour.txt") else {
        return;
    };
    assert_eq!(
        item.sockets,
        Some(Sockets {
            white: 2,
            linked: Some(6)
        })
    );
}

#[test]
fn influence_and_state_markers() {
    let Some(data) = data("en") else {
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
    let item = pt_item::parse(text, &data).expect("the helmet parses");
    assert_eq!(item.influences, [Influence::Shaper, Influence::Crusader]);
    assert!(item.is_mirrored);
    assert_eq!(item.item_level, Some(84));
}

#[test]
fn text_truncated_before_the_name_is_rejected() {
    let Some(data) = data("en") else {
        return;
    };
    assert_eq!(
        pt_item::parse("Item Class: Rings\nRarity: Rare\n", &data).err(),
        Some(ParseError::TruncatedNamePlate)
    );
}

/// A magic item prints one composed name and no base line, so the base type has to be found inside
/// the name. The panel searches it like any other item, by base type plus its two mods.
#[test]
fn magic_item_base_type_from_name_russian() {
    let Some(item) = parse("ru", "magic_body_armour.txt") else {
        return;
    };

    assert_eq!(item.rarity, Some(Rarity::Magic));
    assert_eq!(
        item.name,
        "Нетленный Пластинчатый доспех триумфатора Бэмита"
    );
    assert_eq!(
        item.base_type.as_deref(),
        Some("Пластинчатый доспех триумфатора")
    );
    assert_eq!(item.info.ref_name, "Triumphant Lamellar");
    assert_eq!(item.category.as_deref(), Some("Body Armour"));

    let stats: Vec<String> = item
        .mods
        .iter()
        .flat_map(|modifier| &modifier.stats)
        .map(|stat| stat.display())
        .collect();
    assert_eq!(stats, ["+173 to maximum Life", "+35% to Chaos Resistance"]);

    let localized: Vec<String> = item
        .mods
        .iter()
        .flat_map(|modifier| &modifier.stats)
        .map(|stat| stat.display_localized())
        .collect();
    assert!(
        localized[0].contains("173") && localized[0] != stats[0],
        "expected localized Russian life stat, got {:?}",
        localized[0]
    );
    assert!(
        localized[1].contains("35") && localized[1] != stats[1],
        "expected localized Russian chaos res stat, got {:?}",
        localized[1]
    );
}

/// The game separates some magic item names and some modifier words with a non-breaking space and
/// uses a thousands separator inside large property values. Both are normalised while the text is
/// split, so an item copied from the Russian client parses like the English one.
#[test]
fn non_breaking_spaces_and_thousands_separators() {
    let Some(named) = parse("ru", "magic_body_armour_nbsp.txt") else {
        return;
    };
    assert_eq!(
        named.name,
        "Нетленный Пластинчатый доспех триумфатора Бэмита"
    );
    assert_eq!(
        named.base_type.as_deref(),
        Some("Пластинчатый доспех триумфатора")
    );
    assert_eq!(named.info.ref_name, "Triumphant Lamellar");

    let Some(ring) = parse("ru", "rare_ring_nbsp.txt") else {
        return;
    };
    let stats: Vec<(&str, f64)> = ring
        .mods
        .iter()
        .flat_map(|modifier| &modifier.stats)
        .map(|stat| {
            (
                stat.stat.as_str(),
                stat.roll.map(|roll| roll.value).unwrap_or_default(),
            )
        })
        .collect();
    assert!(
        stats.contains(&("+# to maximum Life", 72.0)),
        "the NBSP inside the modifier does not stop the match: {stats:?}"
    );
    assert!(
        stats.contains(&("+#% to Fire Resistance", 45.0)),
        "the NBSP inside the modifier does not stop the match: {stats:?}"
    );

    let Some(armour) = parse("ru", "rare_body_armour_thousands.txt") else {
        return;
    };
    assert_eq!(armour.properties.armour, Some(1234.0));

    // A comma is the decimal separator in the Russian client; it must not be read as thousands.
    let Some(axe) = parse("ru", "rare_axe_comma.txt") else {
        return;
    };
    assert_eq!(axe.properties.attack_speed, Some(1.5));
    assert_eq!(axe.properties.physical_damage, Some(400.0));
}

/// The defence and weapon numbers are the ones the trade site filters by, so they are read into
/// their own block instead of being left in the ignored sections.
#[test]
fn armour_and_weapon_properties_are_parsed() {
    let Some(armour) = parse("ru", "magic_body_armour.txt") else {
        return;
    };
    assert_eq!(armour.properties.armour, Some(420.0));
    assert_eq!(armour.properties.evasion, Some(528.0));
    assert_eq!(armour.properties.energy_shield, None);

    let Some(axe) = parse("en", "rare_axe.txt") else {
        return;
    };
    // 200-300 averages to 250, and 10-20 plus 30-40 adds up to 50.
    assert_eq!(axe.properties.physical_damage, Some(250.0));
    assert_eq!(axe.properties.elemental_damage, Some(50.0));
    assert_eq!(axe.properties.attack_speed, Some(1.5));
    assert_eq!(axe.properties.crit_chance, Some(5.0));
    assert_eq!(axe.properties.armour, None);
}

#[test]
fn poe2_rare_armour_reads_rune_fractured_desecrated_and_spirit() {
    let Some(item) = parse_poe2("en", "rare_armour.txt") else {
        return;
    };
    assert_eq!(item.game, Game::Poe2);
    assert_eq!(item.rarity, Some(Rarity::Rare));
    assert_eq!(item.base_type.as_deref(), Some("Chain Vestments"));
    assert_eq!(item.category.as_deref(), Some("Body Armour"));
    assert_eq!(item.properties.armour, Some(420.0));
    assert_eq!(item.properties.energy_shield, Some(120.0));
    assert_eq!(item.properties.spirit, Some(45.0));
    assert_eq!(item.rune_sockets, Some(2));
    assert_eq!(item.item_level, Some(82));
    assert_eq!(item.quality, Some(20));
    assert!(
        item.is_fractured,
        "plain (fractured) mod must set is_fractured"
    );
    assert_eq!(item.affixes, None, "plain copy has no affix slot headers");

    let kinds: Vec<(ModifierType, &str)> = item
        .mods
        .iter()
        .flat_map(|m| m.stats.iter().map(move |s| (m.kind, s.stat.as_str())))
        .collect();
    assert!(
        kinds.contains(&(
            ModifierType::Rune,
            "#% increased Armour, Evasion and Energy Shield"
        )),
        "rune mod missing: {kinds:?}"
    );
    assert!(
        kinds.contains(&(ModifierType::Fractured, "# to maximum Life")),
        "fractured mod missing: {kinds:?}"
    );
    assert!(
        kinds.contains(&(ModifierType::Desecrated, "#% to Fire Resistance")),
        "desecrated mod missing: {kinds:?}"
    );
    assert!(
        kinds.contains(&(ModifierType::Explicit, "#% to Cold Resistance")),
        "explicit cold res missing: {kinds:?}"
    );
    assert!(
        kinds.contains(&(ModifierType::Explicit, "#% to Lightning Resistance")),
        "explicit lightning res missing: {kinds:?}"
    );
}

#[test]
fn poe2_crossbow_sums_separate_elemental_damage_lines_and_reload_time() {
    let Some(item) = parse_poe2("en", "rare_crossbow.txt") else {
        return;
    };
    assert_eq!(item.game, Game::Poe2);
    assert_eq!(item.category.as_deref(), Some("Crossbow"));
    // 40-80 averages to 60; 12-28 (20) + 10-20 (15) = 35 elemental damage.
    assert_eq!(item.properties.physical_damage, Some(60.0));
    assert_eq!(item.properties.elemental_damage, Some(35.0));
    assert_eq!(item.properties.attack_speed, Some(1.6));
    assert_eq!(item.properties.crit_chance, Some(6.5));
    assert_eq!(item.properties.reload_time, Some(0.75));
    assert_eq!(item.rune_sockets, Some(2));
}

#[test]
fn poe2_unique_waystone_gem_and_russian_ring() {
    let Some(belt) = parse_poe2("en", "unique_belt.txt") else {
        return;
    };
    assert_eq!(belt.rarity, Some(Rarity::Unique));
    assert_eq!(belt.info.ref_name, "Headhunter");
    assert_eq!(belt.category.as_deref(), Some("Belt"));
    assert_eq!(belt.charm_slots, Some(3));

    let Some(waystone) = parse_poe2("en", "waystone.txt") else {
        return;
    };
    assert_eq!(waystone.waystone_tier, Some(15));
    assert_eq!(waystone.category.as_deref(), Some("Map"));

    let Some(gem) = parse_poe2("en", "skill_gem.txt") else {
        return;
    };
    assert_eq!(gem.category.as_deref(), Some("Active Skill Gem"));
    assert_eq!(gem.gem_level, Some(20));
    assert_eq!(gem.quality, Some(20));
    assert_eq!(gem.gem_sockets, Some(5));

    let Some(ru_ring) = parse_poe2("ru", "rare_ring.txt") else {
        return;
    };
    assert_eq!(ru_ring.info.ref_name, "Gold Ring");
    assert_eq!(ru_ring.category.as_deref(), Some("Ring"));
    let stats: Vec<&str> = ru_ring
        .mods
        .iter()
        .flat_map(|m| m.stats.iter().map(|s| s.stat.as_str()))
        .collect();
    assert!(stats.contains(&"# to maximum Life"), "stats: {stats:?}");
    assert!(stats.contains(&"#% to Fire Resistance"), "stats: {stats:?}");
}

#[test]
fn poe2_tablet_charm_jewel_flask_rune_and_unique_ring() {
    let Some(tablet) = parse_poe2("en", "tablet.txt") else {
        return;
    };
    assert_eq!(tablet.rarity, Some(Rarity::Magic));
    assert_eq!(tablet.info.ref_name, "Breach Tablet");
    assert_eq!(tablet.category.as_deref(), Some("TowerAugment"));

    let Some(charm) = parse_poe2("en", "charm.txt") else {
        return;
    };
    assert_eq!(charm.info.ref_name, "Amethyst Charm");
    assert_eq!(charm.category.as_deref(), Some("Charm"));

    let Some(jewel) = parse_poe2("en", "jewel.txt") else {
        return;
    };
    assert_eq!(jewel.rarity, Some(Rarity::Rare));
    assert_eq!(jewel.info.ref_name, "Ruby");
    assert_eq!(jewel.category.as_deref(), Some("Jewel"));

    let Some(flask) = parse_poe2("en", "flask.txt") else {
        return;
    };
    assert_eq!(flask.info.ref_name, "Colossal Life Flask");
    assert_eq!(flask.category.as_deref(), Some("Flask"));
    assert_eq!(flask.quality, Some(20));

    let Some(rune) = parse_poe2("en", "rune.txt") else {
        return;
    };
    assert_eq!(rune.info.ref_name, "Adept Rune");
    assert_eq!(rune.category.as_deref(), Some("SoulCore"));

    let Some(unique) = parse_poe2("en", "unique_ring.txt") else {
        return;
    };
    assert_eq!(unique.rarity, Some(Rarity::Unique));
    assert_eq!(unique.info.ref_name, "Andvarius");
    assert_eq!(unique.category.as_deref(), Some("Ring"));
}

#[test]
fn poe2_advanced_copy_extracts_modifier_tiers() {
    let Some(ring) = parse_poe2("en", "rare_ring_advanced.txt") else {
        return;
    };
    let tiers: Vec<(ModifierType, Option<u8>, &str)> = ring
        .mods
        .iter()
        .flat_map(|m| {
            m.stats
                .iter()
                .map(move |s| (m.kind, m.tier, s.stat.as_str()))
        })
        .collect();
    assert!(
        tiers.contains(&(ModifierType::Explicit, Some(1), "# to maximum Life")),
        "missing T1 life: {tiers:?}"
    );
    assert!(
        tiers.contains(&(ModifierType::Explicit, Some(1), "# to maximum Mana")),
        "missing T1 mana: {tiers:?}"
    );
    assert!(
        tiers.contains(&(ModifierType::Explicit, Some(2), "#% to Fire Resistance")),
        "missing T2 fire res: {tiers:?}"
    );
    assert!(
        tiers.contains(&(ModifierType::Explicit, Some(5), "#% to Cold Resistance")),
        "missing T5 cold res: {tiers:?}"
    );
}

#[test]
fn catalyzed_advanced_copy_scales_rolls_in_en_and_ru() {
    let root = data_root();
    if snapshot_dir(&root, Game::Poe2, "en")
        .join("items.ndjson")
        .exists()
    {
        let data = Data::load_for(&root, Game::Poe2, "en").expect("poe2 en loads");
        let text = "\
Item Class: Rings
Rarity: Rare
Rapture Coil
Gold Ring
--------
Item Level: 82
--------
{ Suffix Modifier \"of the Drake\" (Tier: 2) — Elemental, Fire, Resistance — 20% Increased }
+30(26-30)% to Fire Resistance";
        let item = pt_item::parse(text, &data).expect("en catalyzed ring parses");
        let stat = item
            .mods
            .iter()
            .flat_map(|m| &m.stats)
            .find(|s| s.stat == "#% to Fire Resistance")
            .expect("fire res stat");
        let roll = stat.roll.expect("roll present");
        assert_eq!(roll.value, 36.0);
        assert_eq!(roll.min, 31.0);
        assert_eq!(roll.max, 36.0);
        assert_eq!(stat.display_localized(), "36% to Fire Resistance");
    }

    if snapshot_dir(&root, Game::Poe2, "ru")
        .join("items.ndjson")
        .exists()
    {
        let data = Data::load_for(&root, Game::Poe2, "ru").expect("poe2 ru loads");
        let text = "\
Класс предмета: Кольца
Редкость: Редкий
Буря Греха
Золотое кольцо
--------
Уровень предмета: 82
--------
{ Свойство-суффикс \"дракона\" (Уровень: 2) — Стихии, Огонь, Сопротивление — 20% увеличение }
+30(26-30)% к сопротивлению огню";
        let item = pt_item::parse(text, &data).expect("ru catalyzed ring parses");
        let stat = item
            .mods
            .iter()
            .flat_map(|m| &m.stats)
            .find(|s| s.stat == "#% to Fire Resistance")
            .expect("fire res stat");
        let roll = stat.roll.expect("roll present");
        assert_eq!(roll.value, 36.0);
        assert!(
            stat.display_localized().contains("36"),
            "localized display should reflect scaled roll: {}",
            stat.display_localized()
        );
    }
}

#[test]
fn advanced_copy_counts_affix_slots_and_marks_fractured() {
    if let Some(ring) = parse_poe2("en", "rare_ring_advanced.txt") {
        assert_eq!(
            ring.affixes,
            Some(pt_item::AffixCounts {
                prefixes: 2,
                suffixes: 2,
            })
        );
        assert!(!ring.is_fractured);
    }
    if let Some(ring) = parse("en", "rare_ring_advanced.txt") {
        assert_eq!(
            ring.affixes,
            Some(pt_item::AffixCounts {
                prefixes: 1,
                suffixes: 1,
            })
        );
        assert!(ring.is_fractured);
    }
}
