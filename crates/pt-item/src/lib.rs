//! Item text parser.
//!
//! Path of Exile copies an item as a plain-text block: a name plate followed by sections separated
//! by `--------`. This crate turns that text into a structured [`Item`], resolving the base type
//! against the game data ([`pt_data::Data`]).
//!
//! The parser follows the upstream one (`renderer/src/parser/Parser.ts`) step by step, so the two can
//! be diffed while the rest of the pipeline is ported. It handles the name plate, base type
//! resolution, item level, quality, sockets, stack size, influences, the "state" markers (corrupted,
//! mirrored, split, …) and modifier matching against the trade stats ([`stats`]).
//!
//! Item text is localized, so every literal comes from `client_strings.js` rather than from this
//! crate. That is what makes the parser work for `ru`, `cmn-Hant` and `ko` without special cases.

pub mod advanced;
pub mod stats;

use std::fmt;

use pt_data::{BaseType, ClientStrings, Data, Game};

pub use stats::{AffixCounts, AffixSlot, MatchedStat, Modifier, ModifierType, Roll};

/// What the game prints on the rarity line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rarity {
    Normal,
    Magic,
    Rare,
    Unique,
}

impl Rarity {
    /// The name the trade site uses in `filters.type_filters.filters.rarity`.
    pub fn trade_name(self) -> &'static str {
        match self {
            Rarity::Normal => "normal",
            Rarity::Magic => "magic",
            Rarity::Rare => "rare",
            Rarity::Unique => "unique",
        }
    }

    /// The name the game prints on the rarity line, in English.
    pub fn label(self) -> &'static str {
        match self {
            Rarity::Normal => "Normal",
            Rarity::Magic => "Magic",
            Rarity::Rare => "Rare",
            Rarity::Unique => "Unique",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Influence {
    Crusader,
    Elder,
    Hunter,
    Redeemer,
    Shaper,
    Warlord,
}

impl Influence {
    /// The key the trade site uses in `filters.misc_filters.filters.influence`.
    pub fn trade_name(self) -> &'static str {
        match self {
            Influence::Crusader => "crusader",
            Influence::Elder => "elder",
            Influence::Hunter => "hunter",
            Influence::Redeemer => "redeemer",
            Influence::Shaper => "shaper",
            Influence::Warlord => "warlord",
        }
    }
}

/// How corrupt the item is. `twice` is the "Twice Corrupted" marker from the current league.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Corruption {
    pub twice: bool,
}

/// The numbers the game prints above the modifiers that the trade site can filter.
///
/// Only the properties a price check uses: an item's requirements, a gem's description or a flask's
/// charges are not part of it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Properties {
    pub armour: Option<f64>,
    pub evasion: Option<f64>,
    pub energy_shield: Option<f64>,
    pub ward: Option<f64>,
    /// Chance to block, in percent.
    pub block: Option<f64>,
    /// Average hit damage, before any `increased` modifiers.
    pub physical_damage: Option<f64>,
    /// Average hit damage of all the elemental lines added together.
    pub elemental_damage: Option<f64>,
    pub attack_speed: Option<f64>,
    /// Critical strike chance, in percent.
    pub crit_chance: Option<f64>,
    /// PoE 2 base spirit (sceptres, body armours, amulets, etc.).
    pub spirit: Option<f64>,
    /// PoE 2 crossbow reload time, in seconds.
    pub reload_time: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sockets {
    /// Number of white sockets, which the trade filter asks for separately.
    pub white: usize,
    /// Longest link, only reported for 5 and 6 (the values the trade site has filters for).
    pub linked: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackSize {
    pub value: u32,
    pub max: u32,
}

/// A parsed item.
#[derive(Debug, Clone)]
pub struct Item {
    /// Which game snapshot parsed this item (and therefore which trade API prices it).
    pub game: Game,
    pub rarity: Option<Rarity>,
    /// Trade category, e.g. `Ring` or `Two-Handed Axe`.
    pub category: Option<String>,
    pub name: String,
    pub base_type: Option<String>,
    /// The database record the item was resolved to.
    pub info: BaseType,
    pub item_level: Option<u32>,
    pub quality: Option<i32>,
    pub gem_level: Option<u32>,
    pub stack_size: Option<StackSize>,
    pub sockets: Option<Sockets>,
    /// PoE 2 augment/rune sockets (`Sockets: S S`).
    pub rune_sockets: Option<u8>,
    /// PoE 2 skill gem support sockets (`Sockets: S S S`).
    pub gem_sockets: Option<u8>,
    /// PoE 2 waystone tier (`Waystone Tier: 15`).
    pub waystone_tier: Option<u32>,
    /// PoE 2 belt charm slots (`Charm Slots: 3`).
    pub charm_slots: Option<u32>,
    pub properties: Properties,
    pub influences: Vec<Influence>,
    pub is_unidentified: bool,
    pub corruption: Option<Corruption>,
    pub is_unmodifiable: bool,
    pub is_mirrored: bool,
    pub is_split: bool,
    pub is_synthesised: bool,
    pub is_fractured: bool,
    pub is_sanctified: bool,
    pub is_veiled: bool,
    pub is_foil: bool,
    pub talisman_tier: Option<u32>,
    /// Prefix/suffix counts parsed from advanced (`Ctrl+Alt+C`) headers, when present.
    pub affixes: Option<AffixCounts>,
    /// Modifier sections, with each line resolved against the trade stats.
    pub mods: Vec<Modifier>,
    /// Sections that are neither properties nor modifiers: requirements, gem help text, flavour.
    pub leftover_sections: Vec<Vec<String>>,
    pub raw: String,
}

impl Item {
    /// The name to search for: uniques are searched by name, everything else by base type.
    pub fn search_name(&self) -> &str {
        match self.rarity {
            Some(Rarity::Unique) => &self.name,
            _ => self.base_type.as_deref().unwrap_or(&self.name),
        }
    }

    /// A short human label, e.g. `Rare Ring` or `Unique Belt`.
    pub fn category_hint(&self) -> String {
        match (self.rarity, self.category.as_deref()) {
            (Some(rarity), Some(category)) => format!("{} {category}", rarity.label()),
            (Some(rarity), None) => rarity.label().to_owned(),
            (None, Some(category)) => category.to_owned(),
            (None, None) => String::from("Item"),
        }
    }

    /// Every line the structural parsers did not claim, in the order the game printed them.
    pub fn leftover_lines(&self) -> impl Iterator<Item = &str> {
        self.leftover_sections
            .iter()
            .flat_map(|section| section.iter().map(String::as_str))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The text is not item text at all (no `Item Class:` line).
    NotAnItem,
    /// The name plate is cut off: the game always prints at least a name.
    TruncatedNamePlate,
    /// Item text the parser recognised but could not resolve to a base type.
    UnknownItem { name: String },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::NotAnItem => f.write_str("the clipboard does not contain item text"),
            ParseError::TruncatedNamePlate => f.write_str("the item name is missing"),
            ParseError::UnknownItem { name } => {
                write!(
                    f,
                    "unknown base type {name:?}; game data is probably outdated"
                )
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses one item block.
pub fn parse(text: &str, data: &Data) -> Result<Item, ParseError> {
    let strings = data.strings();
    let mut sections = to_sections(text);

    if sections.is_empty() {
        return Err(ParseError::NotAnItem);
    }

    // Items the character cannot use carry an extra line. The game puts it at the end of the name
    // plate block, which moves the plate itself into the next section; a paste that does not split
    // the block (or is truncated after the warning) must not panic and must not be misread.
    let cannot_use = strings.text("CANNOT_USE_ITEM").ok();
    if sections[0].get(2).map(String::as_str) == cannot_use {
        sections[0].remove(2);
        // Class and rarity alone: the name plate continues in the next section.
        if sections[0].len() < 3 {
            let first = std::mem::take(&mut sections[0]);
            sections.remove(0);
            let Some(rest) = sections.first_mut() else {
                // The paste stopped after the warning line, so the name plate is not there at all.
                // A malformed paste is an error, never a panic: the text comes from the clipboard.
                return Err(ParseError::TruncatedNamePlate);
            };
            rest.splice(0..0, first);
        }
    }
    if sections.is_empty() {
        return Err(ParseError::NotAnItem);
    }

    let mut item = Item {
        game: data.game(),
        rarity: None,
        category: None,
        name: String::new(),
        base_type: None,
        info: BaseType {
            name: String::new(),
            ref_name: String::new(),
            namespace: String::new(),
            icon: String::new(),
            w: None,
            h: None,
            trade_tag: None,
            exchangeable: false,
            craftable: None,
            unique: None,
            gem: None,
            disc: None,
        },
        item_level: None,
        quality: None,
        gem_level: None,
        stack_size: None,
        sockets: None,
        rune_sockets: None,
        gem_sockets: None,
        waystone_tier: None,
        charm_slots: None,
        properties: Properties::default(),
        influences: Vec::new(),
        is_unidentified: false,
        corruption: None,
        is_unmodifiable: false,
        is_mirrored: false,
        is_split: false,
        is_synthesised: false,
        is_fractured: false,
        is_sanctified: false,
        is_veiled: false,
        is_foil: false,
        talisman_tier: None,
        affixes: None,
        mods: Vec::new(),
        leftover_sections: Vec::new(),
        raw: text.to_owned(),
    };

    parse_name_plate(&mut sections[0], &mut item, strings)?;
    sections.remove(0);

    resolve_base_type(&mut item, data)?;

    let mut leftover = Vec::new();
    let mut mods = Vec::new();
    let mut prefix_count: u8 = 0;
    let mut suffix_count: u8 = 0;
    let mut saw_affix_slot = false;
    for section in &sections {
        // The defence and weapon numbers sit in the same section as quality, so they are read
        // before the section parsers decide whether the section is otherwise known.
        parse_combat_properties(section, &mut item, strings);
        if item.quality.is_none() {
            // Equipment prints "Quality: +20% (augmented)" next to its defence values; the section
            // itself is still needed for the armour/weapon numbers, so only the value is taken.
            item.quality = quality_of(section, strings);
        }
        if parse_property_section(section, &mut item, strings) {
            continue;
        }

        // An advanced (`Ctrl+Alt+C`) section holds one header per modifier, and the header is the
        // only place that says whether the line is crafted, fractured or plain explicit.
        let rarity_label = item.rarity.map(Rarity::label);
        let ref_name = (!item.info.ref_name.is_empty()).then_some(item.info.ref_name.as_str());
        if let Some(groups) = advanced::split_section(section, strings) {
            for group in groups {
                match group.slot {
                    Some(AffixSlot::Prefix) => {
                        prefix_count = prefix_count.saturating_add(1);
                        saw_affix_slot = true;
                    }
                    Some(AffixSlot::Suffix) => {
                        suffix_count = suffix_count.saturating_add(1);
                        saw_affix_slot = true;
                    }
                    None => {}
                }
                if group.kind == ModifierType::Fractured {
                    item.is_fractured = true;
                }
                let lines: Vec<String> = if data.game() == Game::Poe2 {
                    group
                        .lines
                        .iter()
                        .map(|line| stats::strip_line_suffix(line).1.to_owned())
                        .collect()
                } else {
                    group.lines
                };
                let (mut matched, unknown) = stats::match_lines_with(
                    &lines,
                    group.kind,
                    data,
                    item.category.as_deref(),
                    rarity_label,
                    ref_name,
                );
                if let Some(pct) = group.roll_incr {
                    for stat in &mut matched {
                        if let Some(roll) = &mut stat.roll
                            && !roll.unscalable
                        {
                            roll.value = advanced::incr_roll(roll.value, pct, roll.dp);
                            roll.min = advanced::incr_roll(roll.min, pct, roll.dp);
                            roll.max = advanced::incr_roll(roll.max, pct, roll.dp);
                        }
                    }
                }
                if matched.is_empty() {
                    // A line that no stat matched is still item text; the header itself is only
                    // metadata and is not shown.
                    leftover.push(lines);
                } else {
                    mods.push(Modifier {
                        kind: group.kind,
                        slot: group.slot,
                        tier: group.tier,
                        stats: matched,
                        unknown,
                    });
                }
            }
            continue;
        }

        if data.game() == Game::Poe2 {
            let parsed_mods = stats::match_modifiers_poe2(
                section,
                data,
                item.category.as_deref(),
                rarity_label,
                ref_name,
            );
            if parsed_mods.is_empty() {
                leftover.push(section.clone());
            } else {
                mods.extend(parsed_mods);
            }
            continue;
        }

        let (kind, matched, unknown) =
            stats::match_modifiers(section, data, item.category.as_deref());
        if matched.is_empty() {
            // Requirements, gem descriptions and flavour text end up here.
            leftover.push(section.clone());
        } else {
            mods.push(Modifier {
                kind,
                slot: None,
                tier: None,
                stats: matched,
                unknown,
            });
        }
    }
    if saw_affix_slot {
        item.affixes = Some(AffixCounts {
            prefixes: prefix_count,
            suffixes: suffix_count,
        });
    }
    if mods.iter().any(|m| m.kind == ModifierType::Fractured) {
        item.is_fractured = true;
    }
    item.mods = mods;
    item.leftover_sections = leftover;

    Ok(item)
}

/// Splits the text into sections on the `--------` separators. Blank sections are dropped, which is
/// what upstream does too: the game never prints a meaningful empty section.
pub fn to_sections(text: &str) -> Vec<Vec<String>> {
    // The game prints U+200B inside gem icons and U+00A0/U+202F where a space must not break, both
    // of which would otherwise make a name or a modifier line unmatchable.
    let text = text
        .replace('\u{200b}', "")
        .replace(['\u{a0}', '\u{202f}'], " ");

    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }

    let mut sections: Vec<Vec<String>> = vec![Vec::new()];
    for line in lines {
        if line == "--------" {
            sections.push(Vec::new());
        } else {
            sections
                .last_mut()
                .expect("sections always has at least one entry")
                .push(line.to_owned());
        }
    }

    // Upstream only drops sections with no lines at all; dropping sections that consist of nothing
    // but empty lines is stricter and costs nothing, since the game never prints an empty section.
    sections.retain(|section| section.iter().any(|line| !line.is_empty()));
    sections
}

fn parse_name_plate(
    section: &mut Vec<String>,
    item: &mut Item,
    strings: &ClientStrings,
) -> Result<(), ParseError> {
    let item_class = strings.text("ITEM_CLASS").unwrap_or("Item Class: ");
    let rarity_prefix = strings.text("RARITY").unwrap_or("Rarity: ");

    let mut lines = section.drain(..);
    let Some(class) = lines.next() else {
        return Err(ParseError::NotAnItem);
    };
    if !class.starts_with(item_class) {
        return Err(ParseError::NotAnItem);
    }

    let mut rarity_text = None;
    let mut line = lines.next();
    if let Some(rest) = line
        .as_deref()
        .and_then(|line| line.strip_prefix(rarity_prefix))
    {
        rarity_text = Some(rest.to_owned());
        line = lines.next();
    }

    let Some(name) = line else {
        return Err(ParseError::TruncatedNamePlate);
    };
    item.name = strip_markup(&name);

    if let Some(base) = lines.next() {
        let base = strip_markup(&base);
        if !base.is_empty() {
            item.base_type = Some(base);
        }
    }

    item.rarity = match rarity_text.as_deref() {
        Some(text) if text == strings.text("RARITY_CURRENCY").unwrap_or("Currency") => {
            item.category = Some(String::from("Currency"));
            None
        }
        Some(text) if text == strings.text("RARITY_DIVCARD").unwrap_or("Divination Card") => {
            item.category = Some(String::from("Divination Card"));
            None
        }
        Some(text) if text == strings.text("RARITY_GEM").unwrap_or("Gem") => {
            item.category = Some(String::from("Gem"));
            None
        }
        Some(text) if text == strings.text("RARITY_NORMAL").unwrap_or("Normal") => {
            Some(Rarity::Normal)
        }
        Some(text) if text == strings.text("RARITY_QUEST").unwrap_or("Quest") => {
            Some(Rarity::Normal)
        }
        Some(text) if text == strings.text("RARITY_MAGIC").unwrap_or("Magic") => {
            Some(Rarity::Magic)
        }
        Some(text) if text == strings.text("RARITY_RARE").unwrap_or("Rare") => Some(Rarity::Rare),
        Some(text) if text == strings.text("RARITY_UNIQUE").unwrap_or("Unique") => {
            Some(Rarity::Unique)
        }
        _ => None,
    };

    Ok(())
}

/// Removes the in-game markup the client leaves in copied text, e.g. `<<set:MS>>`.
fn strip_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;

    while let Some(start) = rest.find("<<") {
        out.push_str(&rest[..start]);
        match rest[start..].find(">>") {
            Some(end) => rest = &rest[start + end + 2..],
            None => {
                // Unbalanced markup: keep it rather than silently eating the name.
                out.push_str(&rest[start..]);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Upstream `findInDatabase`: which namespace to look in depends on the item.
fn resolve_base_type(item: &mut Item, data: &Data) -> Result<(), ParseError> {
    // Strip `Superior ` / `Exceptional ` prefixes or suffixes when the raw base is not found.
    let lookup_item = |name: &str| -> Vec<&BaseType> {
        let direct = data.item_by_name("ITEM", name);
        if !direct.is_empty() {
            return direct;
        }
        if let Some(stripped) = strip_quality_affix(name, data.strings()) {
            let found = data.item_by_name("ITEM", stripped);
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    };

    let category = item.category.as_deref();
    let is_gem = category == Some("Gem");
    let candidates: Vec<&BaseType> = match (item.rarity, category) {
        (_, Some("Divination Card")) => data.item_by_name("DIVINATION_CARD", &item.name),
        (_, Some("Captured Beast")) => data.item_by_name(
            "CAPTURED_BEAST",
            item.base_type.as_deref().unwrap_or(&item.name),
        ),
        (_, Some("Gem")) => {
            let gems = data.item_by_name("GEM", &item.name);
            if !gems.is_empty() {
                gems
            } else {
                // PoE 2 Uncut Skill/Support/Spirit Gems live in the `ITEM` namespace.
                lookup_item(&item.name)
            }
        }
        (_, Some("Metamorph Sample")) => data.item_by_name("ITEM", &item.name),
        (Some(Rarity::Unique), _) if !item.is_unidentified => {
            data.item_by_name("UNIQUE", &item.name)
        }
        // A magic item prints one composed name and no base line, so the base type has to be read
        // out of the name before the lookup.
        (Some(Rarity::Magic), _) => {
            if item.base_type.is_none() {
                item.base_type = magic_base_type(&item.name, data);
            }
            let name = item.base_type.clone().unwrap_or_else(|| item.name.clone());
            lookup_item(&name)
        }
        _ => lookup_item(item.base_type.as_deref().unwrap_or(&item.name)),
    };

    let Some(&first) = candidates.first() else {
        return Err(ParseError::UnknownItem {
            name: item.search_name().to_owned(),
        });
    };

    // A unique can share its name with variants for several bases (relics, foils, …). The copied
    // base type line picks the right one.
    let chosen = if first.unique.is_some() {
        let Some(base) = item.base_type.as_deref() else {
            return Err(ParseError::UnknownItem {
                name: item.name.clone(),
            });
        };
        let Some(base_ref) = lookup_item(base).first().copied() else {
            return Err(ParseError::UnknownItem {
                name: base.to_owned(),
            });
        };
        candidates
            .iter()
            .copied()
            .find(|candidate| {
                candidate
                    .unique
                    .as_ref()
                    .is_some_and(|unique| unique.base == base_ref.ref_name)
            })
            .unwrap_or(first)
    } else {
        first
    };

    item.info = chosen.clone();

    if data.game() == Game::Poe2
        && (is_gem || category == Some("Currency"))
        && let Some(data_category) = chosen.category()
    {
        item.category = Some(data_category.to_owned());
    } else if item.category.is_none() {
        item.category = chosen.category().map(str::to_owned).or_else(|| {
            let base = chosen.unique.as_ref()?.base.as_str();
            let base = data.item_by_ref("ITEM", base).first().copied()?;
            base.category().map(str::to_owned)
        });
    }

    Ok(())
}

/// Strips `ITEM_SUPERIOR` / `ITEM_EXCEPTIONAL` affixes described by `client_strings.js` without
/// needing a regex engine. Handles both prefix (`/^(?:A|B) (.*)$/`) and suffix (`/^(.*) suffix$/`).
fn strip_quality_affix<'a>(name: &'a str, strings: &ClientStrings) -> Option<&'a str> {
    for key in ["ITEM_SUPERIOR", "ITEM_EXCEPTIONAL"] {
        let Ok((source, _)) = strings.pattern(key) else {
            continue;
        };
        let body = source
            .strip_prefix('^')
            .unwrap_or(source)
            .strip_suffix('$')
            .unwrap_or(source);
        if let Some(suffix) = body.strip_prefix("(.*)")
            && !suffix.is_empty()
            && let Some(stripped) = name.strip_suffix(suffix)
        {
            return Some(stripped.trim());
        }
        if let Some(prefix) = body.strip_suffix("(.*)") {
            let prefix = prefix.trim_end();
            if let Some(inner) = prefix.strip_prefix("(?:").and_then(|s| s.strip_suffix(')')) {
                for alt in inner.split('|') {
                    if let Some(rest) = name.strip_prefix(alt)
                        && let Some(stripped) = rest.strip_prefix(' ')
                    {
                        return Some(stripped.trim());
                    }
                }
            } else if let Some(rest) = name.strip_prefix(prefix) {
                return Some(rest.trim());
            }
        }
    }
    None
}

/// The base type inside a magic item's name.
///
/// A magic item has prefix and suffix modifiers around the base type, printed as one line
/// (`Eternal Triumphant Lamellar of Bameth`) and no separate base line. The base type is the
/// longest run of words in that name the game data knows as a craftable base, which is how upstream
/// resolves it too. `cmn-Hant` does not put spaces between words, so for a name without spaces the
/// runs are made of characters instead.
fn magic_base_type(name: &str, data: &Data) -> Option<String> {
    let spaced = name.contains(' ');
    let pieces = split_name(name, spaced);
    let mut best: Option<String> = None;

    for start in 0..pieces.len() {
        for end in start..pieces.len() {
            let candidate = pieces[start..=end].join(if spaced { " " } else { "" });
            if best
                .as_ref()
                .is_some_and(|best| best.len() >= candidate.len())
            {
                continue;
            }
            if data
                .item_by_name("ITEM", &candidate)
                .iter()
                .any(|base| base.craftable.is_some())
            {
                best = Some(candidate);
            }
        }
    }

    best
}

/// Splits a magic name into the units a base type can be built from: words, or characters for the
/// locales that do not separate words.
fn split_name(name: &str, spaced: bool) -> Vec<&str> {
    if spaced {
        return name.split(' ').filter(|word| !word.is_empty()).collect();
    }

    let mut pieces = Vec::new();
    let mut start = 0;
    for (index, _) in name.char_indices().skip(1) {
        pieces.push(&name[start..index]);
        start = index;
    }
    if start < name.len() {
        pieces.push(&name[start..]);
    }
    pieces
}

/// Reads the numbers the trade site has defence and weapon filters for.
///
/// The game appends markers such as ` (augmented)` to the values, so only the first number of a
/// line is taken. Damage lines print a range (`Physical Damage: 42-88`) and elemental damage prints
/// one range per element (`Elemental Damage: 4-9, 12-20`), which is why they are turned into the
/// average hit first: the trade site filters by that, not by the two ends.
fn parse_combat_properties(section: &[String], item: &mut Item, strings: &ClientStrings) {
    for line in section {
        if item.properties.armour.is_none() {
            item.properties.armour = labelled_number(line, strings, "ARMOUR");
        }
        if item.properties.evasion.is_none() {
            item.properties.evasion = labelled_number(line, strings, "EVASION");
        }
        if item.properties.energy_shield.is_none() {
            item.properties.energy_shield = labelled_number(line, strings, "ENERGY_SHIELD");
        }
        if item.properties.ward.is_none() {
            item.properties.ward = labelled_number(line, strings, "TAG_WARD")
                .or_else(|| labelled_number(line, strings, "RUNIC_WARD"));
        }
        if item.properties.block.is_none() {
            item.properties.block = labelled_number(line, strings, "BLOCK_CHANCE");
        }
        if item.properties.spirit.is_none() {
            item.properties.spirit = labelled_number(line, strings, "BASE_SPIRIT");
        }
        if item.properties.physical_damage.is_none() {
            item.properties.physical_damage = labelled_damage(line, strings, "PHYSICAL_DAMAGE");
        }
        if item.properties.elemental_damage.is_none() {
            item.properties.elemental_damage = labelled_damage(line, strings, "ELEMENTAL_DAMAGE");
        }
        // PoE 2 prints Fire / Cold / Lightning Damage on separate lines instead of one Elemental line.
        for key in ["FIRE_DAMAGE", "COLD_DAMAGE", "LIGHTNING_DAMAGE"] {
            if let Some(damage) = labelled_damage(line, strings, key) {
                item.properties.elemental_damage =
                    Some(item.properties.elemental_damage.unwrap_or(0.0) + damage);
            }
        }
        if item.properties.attack_speed.is_none() {
            item.properties.attack_speed = labelled_number(line, strings, "ATTACK_SPEED");
        }
        if item.properties.crit_chance.is_none() {
            item.properties.crit_chance = labelled_number(line, strings, "CRIT_CHANCE");
        }
        if item.properties.reload_time.is_none() {
            item.properties.reload_time = labelled_number(line, strings, "RELOAD_SPEED");
        }
    }
}

/// The first number after a client-string label, e.g. `Energy Shield: 220 (augmented)`.
fn labelled_number(line: &str, strings: &ClientStrings, key: &str) -> Option<f64> {
    let rest = line.strip_prefix(strings.text(key).ok()?)?.trim_start();
    number(rest)
}

/// The average hit of the damage range(s) after a client-string label.
///
/// Elemental damage prints one range per element on the same line, and the game's total is their
/// sum, not their mean.
fn labelled_damage(line: &str, strings: &ClientStrings, key: &str) -> Option<f64> {
    let rest = line.strip_prefix(strings.text(key).ok()?)?.trim_start();
    let values: Vec<f64> = rest.split(',').flat_map(damage_range).collect();
    if values.is_empty() {
        return None;
    }
    Some(values.iter().sum())
}

/// `42-88` becomes `65`, `4-9` becomes `6.5`.
fn damage_range(text: &str) -> Vec<f64> {
    let text = text.trim();
    let (low, high) = match text.split_once('-') {
        Some((low, high)) => (low, Some(high)),
        None => (text, None),
    };
    let Some(low) = number(low) else {
        return Vec::new();
    };
    match high.and_then(number) {
        Some(high) => vec![(low + high) / 2.0],
        None => vec![low],
    }
}

/// The first number in `text`, with either decimal separator.
///
/// Large values come with thousands separators ("Armour: 1 234"), and the space between two digits
/// is part of the number, not the end of it; a space anywhere else still ends the number, so
/// "10 / 40" stays 10. The comma is the decimal separator in the Russian client ("1,5"), so it is
/// never a thousands separator.
fn number(text: &str) -> Option<f64> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let text = &text[start..];
    let end = text
        .find(|c: char| {
            !(c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '\u{a0}' | '\u{202f}'))
        })
        .unwrap_or(text.len());

    let mut digits = String::with_capacity(end);
    let mut chars = text[..end].chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, ' ' | '\u{a0}' | '\u{202f}') {
            let between_digits = digits
                .chars()
                .last()
                .is_some_and(|last| last.is_ascii_digit())
                && chars.peek().is_some_and(|next| next.is_ascii_digit());
            if !between_digits {
                break;
            }
            continue;
        }
        digits.push(c);
    }
    digits
        .parse()
        .ok()
        .or_else(|| digits.replace(',', ".").parse().ok())
}

/// Runs the section parsers in upstream order and reports whether the section was consumed.
fn parse_property_section(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    let first = section.first().map(String::as_str).unwrap_or("");

    if parse_item_level(section, item, strings) {
        return true;
    }
    if parse_waystone_tier(section, item, strings) {
        return true;
    }
    if parse_charm_slots(section, item, strings) {
        return true;
    }
    if parse_talisman_tier(first, item, strings) {
        return true;
    }
    if parse_gem(section, item, strings) {
        return true;
    }
    if parse_stack_size(first, item, strings) {
        return true;
    }
    if parse_sockets(first, item, strings) {
        return true;
    }
    if parse_corruption(first, item, strings) {
        return true;
    }
    if parse_unidentified(first, item, strings) {
        return true;
    }
    if parse_influence(section, item, strings) {
        return true;
    }
    if parse_marker(section, item, strings) {
        return true;
    }

    false
}

fn parse_waystone_tier(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    let Ok(prefix) = strings.text("WAYSTONE_TIER") else {
        return false;
    };
    for line in section {
        if let Some(rest) = line.strip_prefix(prefix) {
            item.waystone_tier = rest.trim().parse().ok();
            return true;
        }
    }
    false
}

fn parse_charm_slots(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    let Ok(prefix) = strings.text("CHARM_SLOTS") else {
        return false;
    };
    for line in section {
        if let Some(rest) = line.strip_prefix(prefix) {
            item.charm_slots = rest.trim().parse().ok();
            return true;
        }
    }
    false
}

fn text_of<'a>(strings: &'a ClientStrings, key: &str, fallback: &'a str) -> &'a str {
    strings.text(key).unwrap_or(fallback)
}

fn parse_item_level(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    // A filled coffin prints "Corpse Level:" instead of "Item Level:".
    let prefix = if item.info.ref_name == "Filled Coffin" {
        text_of(strings, "CORPSE_LEVEL", "Corpse Level: ")
    } else {
        text_of(strings, "ITEM_LEVEL", "Item Level: ")
    };

    for line in section {
        if let Some(rest) = line.strip_prefix(prefix) {
            item.item_level = rest.trim().parse().ok();
            return true;
        }
    }
    false
}

fn parse_talisman_tier(first: &str, item: &mut Item, strings: &ClientStrings) -> bool {
    let prefix = text_of(strings, "TALISMAN_TIER", "Talisman Tier: ");
    match first.strip_prefix(prefix) {
        Some(rest) => {
            item.talisman_tier = rest.trim().parse().ok();
            true
        }
        None => false,
    }
}

fn is_gem_category(category: Option<&str>) -> bool {
    matches!(
        category,
        Some("Gem" | "Active Skill Gem" | "Support Skill Gem" | "MetaSkillGem" | "UncutSkillGem")
    )
}

fn parse_gem(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    if !is_gem_category(item.category.as_deref()) {
        return false;
    }

    // Upstream reads the level from the second line of the section, which only holds for the order
    // the game happened to print back then. Scanning the section works for both orders and for the
    // extra "(Max)" suffix some gems carry.
    let prefix = text_of(strings, "GEM_LEVEL", "Level: ");
    let Some(line) = section.iter().find(|line| line.starts_with(prefix)) else {
        return false;
    };
    let rest = &line[prefix.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    item.gem_level = digits.parse().ok();
    // A later section repeats the level line (the skill description) without a quality line, so
    // only fill the value in when this section actually carries one.
    if item.quality.is_none() {
        item.quality = quality_of(section, strings);
    }
    true
}

fn parse_stack_size(first: &str, item: &mut Item, strings: &ClientStrings) -> bool {
    let allowed = item.rarity == Some(Rarity::Normal)
        || matches!(
            item.category.as_deref(),
            Some("Currency" | "Divination Card")
        );
    if !allowed {
        return false;
    }

    let prefix = text_of(strings, "STACK_SIZE", "Stack Size: ");
    let Some(rest) = first.strip_prefix(prefix) else {
        return false;
    };

    // Some locales use a thousands separator and some print "448/40": keep digits and the slash.
    let cleaned: String = rest
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '/')
        .collect();
    let mut parts = cleaned.split('/');
    let (Some(value), Some(max)) = (parts.next(), parts.next()) else {
        return false;
    };
    item.stack_size = Some(StackSize {
        value: value.parse().unwrap_or(0),
        max: max.parse().unwrap_or(0),
    });
    true
}

fn parse_sockets(first: &str, item: &mut Item, strings: &ClientStrings) -> bool {
    let prefix = text_of(strings, "SOCKETS", "Sockets: ");
    let Some(rest) = first.strip_prefix(prefix) else {
        return false;
    };

    let sockets = rest.trim_end();
    if item.game == Game::Poe2 {
        let count = sockets.matches('S').count() as u8;
        if is_gem_category(item.category.as_deref()) {
            item.gem_sockets = Some(count);
        } else {
            item.rune_sockets = Some(count);
        }
        return true;
    }

    let white = sockets.matches('W').count();

    // The link layout is drawn with spaces and dashes. Everything that is not a space becomes a
    // socket, so the shape can be matched literally.
    let shape: String = sockets
        .chars()
        .map(|c| if c == ' ' || c == '-' { c } else { '#' })
        .collect();

    let linked = match shape.as_str() {
        "#-#-#-#-#-#" => Some(6),
        "# #-#-#-#-#" | "#-#-#-#-# #" | "#-#-#-#-#" => Some(5),
        _ => None,
    };

    item.sockets = Some(Sockets { white, linked });
    true
}

fn parse_corruption(first: &str, item: &mut Item, strings: &ClientStrings) -> bool {
    if first == text_of(strings, "TWICE_CORRUPTED", "Twice Corrupted")
        || strings
            .text("DOUBLE_CORRUPTED")
            .is_ok_and(|text| first == text)
    {
        item.corruption = Some(Corruption { twice: true });
        return true;
    }
    if first == text_of(strings, "CORRUPTED", "Corrupted") {
        item.corruption = Some(Corruption { twice: false });
        return true;
    }
    if first == text_of(strings, "UNMODIFIABLE", "Unmodifiable") {
        item.corruption = Some(Corruption { twice: false });
        item.is_unmodifiable = true;
        return true;
    }
    false
}

fn parse_unidentified(first: &str, item: &mut Item, strings: &ClientStrings) -> bool {
    if let Ok(text) = strings.text("UNIDENTIFIED") {
        if first == text {
            item.is_unidentified = true;
            return true;
        }
        return false;
    }
    // PoE 2 stores `UNIDENTIFIED` as a regex like `/^Unidentified(?:\s*\(Tier\s*(?<tier>\d+)\))?$/`.
    if let Ok((source, _)) = strings.pattern("UNIDENTIFIED") {
        let word = source
            .strip_prefix('^')
            .unwrap_or(source)
            .split("(?")
            .next()
            .unwrap_or(source)
            .trim();
        if !word.is_empty() && (first == word || first.starts_with(&format!("{word} "))) {
            item.is_unidentified = true;
            return true;
        }
    }
    if first == "Unidentified" {
        item.is_unidentified = true;
        return true;
    }
    false
}

fn parse_influence(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    if section.len() > 2 {
        return false;
    }

    let before = item.influences.len();
    for line in section {
        let influence = [
            ("INFLUENCE_SHAPER", Influence::Shaper),
            ("INFLUENCE_ELDER", Influence::Elder),
            ("INFLUENCE_CRUSADER", Influence::Crusader),
            ("INFLUENCE_HUNTER", Influence::Hunter),
            ("INFLUENCE_REDEEMER", Influence::Redeemer),
            ("INFLUENCE_WARLORD", Influence::Warlord),
        ]
        .into_iter()
        .find(|(key, _)| line == text_of(strings, key, "\u{0}"));

        if let Some((_, influence)) = influence {
            item.influences.push(influence);
        }
    }

    item.influences.len() > before
}

/// Single-line markers: mirrored, split, synthesised, veiled, foil.
///
/// A marker only claims the section when the marker *is* the section. A veiled item prints its
/// hidden modifier on the lines under the `Veiled Prefix` marker, and those lines still have to be
/// matched as a modifier.
fn parse_marker(section: &[String], item: &mut Item, strings: &ClientStrings) -> bool {
    let Some(first) = section.first().map(String::as_str) else {
        return false;
    };
    let single_line = section.len() == 1;

    let markers: [(&str, &str); 7] = [
        ("MIRRORED", "Mirrored"),
        ("SPLIT", "Split"),
        ("VEILED_PREFIX", "Veiled Prefix"),
        ("VEILED_SUFFIX", "Veiled Suffix"),
        ("FOIL_UNIQUE", "Foil Unique"),
        ("FRACTURED_ITEM", "Fractured Item"),
        ("SANCTIFIED", "Sanctified"),
    ];
    for (key, fallback) in markers {
        if first != text_of(strings, key, fallback) {
            continue;
        }
        match key {
            "MIRRORED" => item.is_mirrored = true,
            "FRACTURED_ITEM" => item.is_fractured = true,
            "SANCTIFIED" => item.is_sanctified = true,
            "SPLIT" if single_line => item.is_split = true,
            "SPLIT" => return false,
            "FOIL_UNIQUE" if single_line => item.is_foil = true,
            "FOIL_UNIQUE" => return false,
            "VEILED_PREFIX" | "VEILED_SUFFIX" if single_line => item.is_veiled = true,
            _ => return false,
        }
        return true;
    }

    if single_line && first == text_of(strings, "SECTION_SYNTHESISED", "Synthesised Item") {
        item.is_synthesised = true;
        return true;
    }

    false
}

fn quality_of(section: &[String], strings: &ClientStrings) -> Option<i32> {
    let prefix = text_of(strings, "QUALITY", "Quality: ");
    section.iter().find_map(|line| {
        let rest = line.strip_prefix(prefix)?;
        // "+20% (augmented)"
        let digits: String = rest
            .trim_start_matches(['+', '-'])
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RARE_RING: &str = "\
Item Class: Rings
Rarity: Rare
Doom Glance
Gold Ring
--------
Requirements:
Level: 64
--------
Item Level: 82
--------
+18% to all Elemental Resistances (implicit)
--------
+72 to maximum Life
+45% to Fire Resistance
+38% to Cold Resistance
--------
Corrupted
";

    fn data() -> Option<Data> {
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        let dir = pt_data::snapshot_dir(root, Game::Poe1, "en");
        if !dir.join("items.ndjson").exists() {
            if std::env::var_os("PT_REQUIRE_DATA").is_some() || std::env::var_os("CI").is_some() {
                panic!(
                    "the game data is missing under {}; run `cargo data-sync` (the tests would \
                     otherwise test nothing)",
                    root.display()
                );
            }
            // The snapshot is gitignored; `cargo data-sync` fetches it.
            eprintln!("SKIPPED: no game data, run `cargo data-sync`");
            return None;
        }
        Some(Data::load(root, "en").expect("the snapshot loads"))
    }

    #[test]
    fn splits_sections_and_drops_separators() {
        let sections = to_sections("a\n--------\nb\n--------\n\n--------\nc\n");
        assert_eq!(sections, vec![vec!["a"], vec!["b"], vec!["c"]]);
    }

    #[test]
    fn normalises_non_breaking_spaces() {
        let sections = to_sections("a\u{a0}b\n--------\nc\u{202f}d\n");
        assert_eq!(sections, vec![vec!["a b"], vec!["c d"]]);
    }

    #[test]
    fn thousands_separators_belong_to_the_number() {
        assert_eq!(number("Броня: 1 234"), Some(1234.0));
        assert_eq!(number("Броня: 1\u{a0}234"), Some(1234.0));
        assert_eq!(number("Armour: 12\u{202f}345"), Some(12_345.0));
        // The comma is the decimal separator, never a thousands separator.
        assert_eq!(number("1,5"), Some(1.5));
        assert_eq!(number("1 234,5"), Some(1234.5));
        // A space that does not sit between two digits still ends the number.
        assert_eq!(number("10 / 40"), Some(10.0));
        assert_eq!(number("no number"), None);
    }

    /// Regression: a paste that stops right after the "you cannot use this item" line used to
    /// index a section that is not there and panic — on the UI thread, from clipboard text.
    #[test]
    fn a_cannot_use_paste_without_a_name_plate_is_an_error() {
        let Some(data) = data() else { return };
        let warning = data
            .strings()
            .text("CANNOT_USE_ITEM")
            .expect("the client strings carry the cannot-use line");
        let text = format!("Item Class: Rings\nRarity: Rare\n{warning}\n");

        assert_eq!(
            parse(&text, &data).unwrap_err(),
            ParseError::TruncatedNamePlate
        );
        // The same paste with the name plate behind the warning still parses.
        let text =
            format!("Item Class: Rings\nRarity: Rare\n{warning}\nInfernal Circle\nGold Ring\n");
        let item = parse(&text, &data).expect("the ring parses");
        assert_eq!(item.name, "Infernal Circle");
        assert_eq!(item.base_type.as_deref(), Some("Gold Ring"));
    }

    #[test]
    fn parses_a_rare_ring() {
        let Some(data) = data() else { return };
        let item = parse(RARE_RING, &data).expect("the ring parses");

        assert_eq!(item.rarity, Some(Rarity::Rare));
        assert_eq!(item.name, "Doom Glance");
        assert_eq!(item.base_type.as_deref(), Some("Gold Ring"));
        assert_eq!(item.info.ref_name, "Gold Ring");
        assert_eq!(item.category.as_deref(), Some("Ring"));
        assert_eq!(item.item_level, Some(82));
        assert_eq!(item.corruption, Some(Corruption { twice: false }));
        // Two modifier sections were matched; the requirements block is neither a property nor a
        // modifier, so it stays as a leftover.
        assert_eq!(item.mods.len(), 2);
        assert_eq!(item.mods[0].kind, ModifierType::Implicit);
        assert_eq!(item.mods[1].kind, ModifierType::Explicit);
        assert_eq!(item.mods[1].stats.len(), 3);
        assert_eq!(
            item.mods
                .iter()
                .flat_map(|modifier| &modifier.stats)
                .map(|stat| stat.stat.as_str())
                .collect::<Vec<_>>(),
            [
                "+#% to all Elemental Resistances",
                "+# to maximum Life",
                "+#% to Fire Resistance",
                "+#% to Cold Resistance",
            ]
        );
        assert_eq!(item.leftover_sections.len(), 1);
        assert!(item.leftover_lines().any(|line| line == "Requirements:"));
    }

    #[test]
    fn parses_links_and_white_sockets() {
        let Some(data) = data() else { return };
        let text = "\
Item Class: Body Armours
Rarity: Rare
Dread Mantle
Vaal Regalia
--------
Quality: +20% (augmented)
--------
Item Level: 86
--------
Sockets: G-G-G-G-G-G
--------
+100 to maximum Life
";
        let item = parse(text, &data).expect("the armour parses");
        assert_eq!(
            item.sockets,
            Some(Sockets {
                white: 0,
                linked: Some(6)
            })
        );

        let text = text.replace("G-G-G-G-G-G", "B-B-W-W G");
        let item = parse(&text, &data).expect("the armour parses");
        assert_eq!(
            item.sockets,
            Some(Sockets {
                white: 2,
                linked: None
            })
        );
    }

    #[test]
    fn parses_a_unique_by_name() {
        let Some(data) = data() else { return };
        let text = "\
Item Class: Rings
Rarity: Unique
Headhunter
Leather Belt
--------
Item Level: 80
--------
+40 to maximum Life
";
        // Leather Belt is a belt, not a ring: the parser trusts the base type line.
        let item = parse(text, &data).expect("the unique parses");
        assert_eq!(item.rarity, Some(Rarity::Unique));
        assert_eq!(item.category.as_deref(), Some("Belt"));
        assert_eq!(item.search_name(), "Headhunter");
    }

    #[test]
    fn rejects_text_that_is_not_an_item() {
        let Some(data) = data() else { return };
        assert_eq!(
            parse("just some text", &data).err(),
            Some(ParseError::NotAnItem)
        );
    }

    #[test]
    fn strips_client_markup_from_names() {
        assert_eq!(
            strip_markup("<<set:MS>>Doom <<set:S>>Glance"),
            "Doom Glance"
        );
        assert_eq!(strip_markup("no markup"), "no markup");
        assert_eq!(strip_markup("<<broken"), "<<broken");
    }
}
