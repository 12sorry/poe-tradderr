//! The JSON body of a trade search, built from a parsed item.
//!
//! This is a reduced port of the upstream `pathofexile-trade.ts`: the same field names, the same
//! "10 % around the roll" relaxation the site's default preset uses, and the same way stat ids are
//! grouped. The pseudo totals built from several lines live in [`crate::pseudo`], and currency is
//! priced by [`crate::bulk`] instead of this module.
//!
//! The query is deliberately a plain data structure so it can be printed, diffed in tests and sent
//! to `xdg-open` as a trade site URL.

use pt_data::{Data, Game};
use pt_item::{Item, MatchedStat, ModifierType, Rarity, Roll};
use serde::Serialize;

use crate::pseudo::{PseudoChoice, PseudoSource, pseudo_choices};

/// How far around the printed roll the default search relaxes, in percent.
///
/// This is the upstream default (`searchStatRange: 10`) and it is what makes a price check useful:
/// exact rolls would only ever find identical items.
pub const SEARCH_PERCENT: f64 = 10.0;

/// A complete search request: `POST /api/trade/search/<league>`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchRequest {
    pub query: Query,
    pub sort: Sort,
}

impl SearchRequest {
    /// The request body as pretty JSON, which is what `--price` prints and what makes a bug report
    /// readable.
    pub fn to_pretty_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// The trade site always sorts price checks by price, cheapest first.
    pub fn sorted_by_price(query: Query) -> Self {
        Self {
            query,
            sort: Sort {
                price: String::from("asc"),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Query {
    pub status: Status,
    /// The unique name, when the item is unique.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The base type (or the unique's base).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub base_type: Option<String>,
    pub stats: Vec<StatGroup>,
    pub filters: Filters,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub option: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sort {
    pub price: String,
}

/// One group of stat filters. `kind` is `and` (all of them must match) or `count` (at least
/// `value.min` of them must match, used when one printed line maps to several trade ids).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatGroup {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    pub filters: Vec<StatFilter>,
}

impl StatGroup {
    fn and() -> Self {
        Self {
            kind: String::from("and"),
            value: None,
            filters: Vec::new(),
        }
    }

    fn count(min: f64, filters: Vec<StatFilter>) -> Self {
        Self {
            kind: String::from("count"),
            value: Some(Value {
                min: Some(min),
                ..Value::default()
            }),
            filters,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatFilter {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// Which listing pool a search queries.
///
/// `Available` returns both instant-buyout and online sellers. `Securable` narrows PoE 2 searches
/// to instant-buyout listings only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListingStatus {
    #[default]
    Available,
    Securable,
}

impl ListingStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ListingStatus::Available => "available",
            ListingStatus::Securable => "securable",
        }
    }
}

/// Maximum listing age passed as `trade_filters.filters.indexed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListingAge {
    #[default]
    Any,
    Hour1,
    Hours3,
    Hours12,
    Day1,
    Days3,
    Week1,
    Weeks2,
    Month1,
    Months2,
}

impl ListingAge {
    pub fn as_option(self) -> Option<&'static str> {
        match self {
            ListingAge::Any => None,
            ListingAge::Hour1 => Some("1hour"),
            ListingAge::Hours3 => Some("3hours"),
            ListingAge::Hours12 => Some("12hours"),
            ListingAge::Day1 => Some("1day"),
            ListingAge::Days3 => Some("3days"),
            ListingAge::Week1 => Some("1week"),
            ListingAge::Weeks2 => Some("2weeks"),
            ListingAge::Month1 => Some("1month"),
            ListingAge::Months2 => Some("2months"),
        }
    }

    pub fn parse(spec: &str) -> Result<Self, String> {
        match spec.trim().to_ascii_lowercase().as_str() {
            "" | "any" => Ok(ListingAge::Any),
            "1h" | "1hour" => Ok(ListingAge::Hour1),
            "3h" | "3hours" => Ok(ListingAge::Hours3),
            "12h" | "12hours" => Ok(ListingAge::Hours12),
            "1d" | "1day" => Ok(ListingAge::Day1),
            "3d" | "3days" => Ok(ListingAge::Days3),
            "1w" | "1week" => Ok(ListingAge::Week1),
            "2w" | "2weeks" => Ok(ListingAge::Weeks2),
            "1m" | "1month" => Ok(ListingAge::Month1),
            "2m" | "2months" => Ok(ListingAge::Months2),
            other => Err(format!(
                "unknown listing_age {other:?}; expected any, 1hour, 3hours, 12hours, 1day, 3days, 1week, 2weeks, 1month, or 2months"
            )),
        }
    }

    /// Cycles the quick age filter button in the panel: `Any -> 1d -> 3d -> 1w -> Any`.
    pub fn next_preset(self) -> Self {
        match self {
            ListingAge::Any => ListingAge::Day1,
            ListingAge::Day1 => ListingAge::Days3,
            ListingAge::Days3 => ListingAge::Week1,
            _ => ListingAge::Any,
        }
    }
}

/// Buyout price currency filter and primary display currency for a trade search.
///
/// `ChaosDivine` (PoE 1) and `ExaltedDivine` (PoE 2) keep the main currencies while filtering out
/// dust listings priced in alchemy/regal/augmentation orbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PriceCurrency {
    #[default]
    Any,
    ChaosDivine,
    ExaltedDivine,
    Chaos,
    Exalted,
    Divine,
}

impl PriceCurrency {
    pub fn default_for(game: Game) -> Self {
        match game {
            Game::Poe1 => Self::ChaosDivine,
            Game::Poe2 => Self::ExaltedDivine,
        }
    }

    pub fn as_trade_option(self, game: Game) -> Option<&'static str> {
        match self {
            Self::Any => None,
            Self::ChaosDivine => match game {
                Game::Poe1 => Some("chaos_divine"),
                Game::Poe2 => Some("chaos"),
            },
            Self::ExaltedDivine => match game {
                Game::Poe2 => Some("exalted_divine"),
                Game::Poe1 => Some("chaos_divine"),
            },
            Self::Chaos => Some("chaos"),
            Self::Exalted => Some("exalted"),
            Self::Divine => Some("divine"),
        }
    }

    pub fn primary_unit(self, game: Game) -> &'static str {
        match self {
            Self::Any => match game {
                Game::Poe1 => "chaos",
                Game::Poe2 => "exalted",
            },
            Self::ChaosDivine | Self::Chaos => "chaos",
            Self::ExaltedDivine | Self::Exalted => "exalted",
            Self::Divine => "divine",
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::ChaosDivine => "chaos_divine",
            Self::ExaltedDivine => "exalted_divine",
            Self::Chaos => "chaos",
            Self::Exalted => "exalted",
            Self::Divine => "divine",
        }
    }

    pub fn parse_for(game: Game, spec: &str) -> Result<Self, String> {
        match spec.trim().to_ascii_lowercase().as_str() {
            "" | "auto" | "default" => Ok(Self::default_for(game)),
            "any" => Ok(Self::Any),
            "chaos" | "c" => Ok(Self::Chaos),
            "divine" | "div" => Ok(Self::Divine),
            "chaos_divine" | "chaos/divine" | "c/d" if game == Game::Poe1 => Ok(Self::ChaosDivine),
            "exalted_divine" | "exalted/divine" | "ex/div" if game == Game::Poe2 => {
                Ok(Self::ExaltedDivine)
            }
            "exalted" | "ex" if game == Game::Poe2 => Ok(Self::Exalted),
            other => match game {
                Game::Poe1 => Err(format!(
                    "unknown poe1_currency {other:?}; expected auto, any, chaos_divine, chaos, or divine"
                )),
                Game::Poe2 => Err(format!(
                    "unknown poe2_currency {other:?}; expected auto, any, exalted_divine, exalted, chaos, or divine"
                )),
            },
        }
    }

    pub fn next_preset(self, game: Game) -> Self {
        match game {
            Game::Poe2 => match self {
                Self::ExaltedDivine => Self::Exalted,
                Self::Exalted => Self::Chaos,
                Self::Chaos => Self::Divine,
                Self::Divine => Self::Any,
                _ => Self::ExaltedDivine,
            },
            Game::Poe1 => match self {
                Self::ChaosDivine => Self::Chaos,
                Self::Chaos => Self::Divine,
                Self::Divine => Self::Any,
                _ => Self::ChaosDivine,
            },
        }
    }
}

/// Explicit filter state for `misc_filters.filters.corrupted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CorruptedFilter {
    /// Preserve the legacy item-derived default (`corrupted: false` for uncorrupted items).
    #[default]
    Auto,
    /// Do not filter by corrupted state.
    Any,
    /// Require uncorrupted items (`corrupted: "false"`).
    Uncorrupted,
    /// Require corrupted items (`corrupted: "true"`).
    Corrupted,
}

impl CorruptedFilter {
    /// Initial toolbar state matching the trade site's default for `item`.
    pub fn initial_for(item: &Item) -> Self {
        let unique = item.rarity == Some(Rarity::Unique);
        let craftable = item.info.craftable.is_some();
        let is_poe2_waystone = item.game == Game::Poe2 && item.category.as_deref() == Some("Map");
        if !item.is_unmodifiable
            && !is_poe2_waystone
            && (craftable || unique)
            && item.corruption.is_none()
            && (item.game == Game::Poe1 || !item.is_sanctified)
        {
            Self::Uncorrupted
        } else {
            Self::Any
        }
    }

    pub fn next_preset(self) -> Self {
        match self {
            Self::Uncorrupted => Self::Any,
            Self::Any | Self::Auto => Self::Corrupted,
            Self::Corrupted => Self::Uncorrupted,
        }
    }
}

/// Whether the panel should offer the `Uncorrupted` / `Any` / `Corrupted` toggle for `item`.
pub fn supports_corrupted_filter(item: &Item) -> bool {
    if item.is_unmodifiable {
        return false;
    }
    let unique = item.rarity == Some(Rarity::Unique);
    let craftable = item.info.craftable.is_some();
    let is_gem = matches!(
        item.category.as_deref(),
        Some("Gem" | "Active Skill Gem" | "Support Skill Gem" | "MetaSkillGem" | "UncutSkillGem")
    );
    let is_poe2_waystone = item.game == Game::Poe2 && item.category.as_deref() == Some("Map");
    craftable || unique || is_gem || is_poe2_waystone
}

/// Explicit filter state for PoE 2 `misc_filters.filters.sanctified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SanctifiedFilter {
    /// Preserve the legacy item-derived default (`sanctified: true` for sanctified items,
    /// `sanctified: false` for clean craftable PoE 2 items).
    #[default]
    Auto,
    /// Do not filter by sanctified state.
    Any,
    /// Require unsanctified items (`sanctified: "false"`).
    Unsanctified,
    /// Require sanctified items (`sanctified: "true"`).
    Sanctified,
}

impl SanctifiedFilter {
    /// Initial toolbar state matching the item's sanctified state.
    pub fn initial_for(item: &Item) -> Self {
        if item.game == Game::Poe2 && item.is_sanctified {
            Self::Sanctified
        } else {
            Self::Auto
        }
    }

    pub fn next_preset(self) -> Self {
        match self {
            Self::Sanctified => Self::Any,
            Self::Any | Self::Auto => Self::Unsanctified,
            Self::Unsanctified => Self::Sanctified,
        }
    }
}

/// Trade-level search modifiers applied outside item stats and properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueryOptions {
    pub status: ListingStatus,
    pub max_age: ListingAge,
    /// Optional `trade_filters.filters.price` option; `None` preserves the legacy default
    /// (`chaos_divine` only for non-craftable PoE 1 items).
    pub price_currency: Option<PriceCurrency>,
    /// When `true`, search the exact item base type (`type`) instead of relaxing to its category.
    pub exact_base: bool,
    /// Optional override for `misc_filters.filters.corrupted`.
    pub corrupted: CorruptedFilter,
    /// Optional override for PoE 2 `misc_filters.filters.sanctified`.
    pub sanctified: SanctifiedFilter,
}

/// Option value in a filter payload: string flags/categories or numeric option ids (anointments).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum FilterOption {
    Text(String),
    Number(i64),
}

impl FilterOption {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            FilterOption::Text(text) => Some(text.as_str()),
            FilterOption::Number(_) => None,
        }
    }
}

/// A filter value: a range or a select option.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Value {
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_number"
    )]
    pub min: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_number"
    )]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option: Option<FilterOption>,
}

/// Writes a whole number without a fractional part.
///
/// Most filters are counts (`links`, `gem_level`) and the site rejects `6.0` for them as "not an
/// integer". Stats with a real fraction keep it.
fn serialize_number<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match *value {
        Some(value) if value.fract() == 0.0 => serializer.serialize_i64(value as i64),
        Some(value) => serializer.serialize_f64(value),
        None => serializer.serialize_none(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Filters {
    #[serde(flatten)]
    pub groups: std::collections::BTreeMap<&'static str, FilterGroup>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FilterGroup {
    pub filters: std::collections::BTreeMap<&'static str, Value>,
}

impl Filters {
    fn set_option(&mut self, group: &'static str, key: &'static str, option: &str) {
        self.groups
            .entry(group)
            .or_default()
            .filters
            .insert(key, Value::option(option));
    }

    fn set_min(&mut self, group: &'static str, key: &'static str, min: f64) {
        self.groups
            .entry(group)
            .or_default()
            .filters
            .insert(key, Value::min(min));
    }

    fn set_range(
        &mut self,
        group: &'static str,
        key: &'static str,
        min: Option<f64>,
        max: Option<f64>,
    ) {
        self.groups.entry(group).or_default().filters.insert(
            key,
            Value {
                min,
                max,
                option: None,
            },
        );
    }

    fn set_bool(&mut self, group: &'static str, key: &'static str, value: bool) {
        self.set_option(group, key, if value { "true" } else { "false" });
    }
}

impl Value {
    fn option(option: &str) -> Self {
        Self {
            option: Some(FilterOption::Text(option.to_owned())),
            ..Self::default()
        }
    }

    fn option_id(id: i64) -> Self {
        Self {
            option: Some(FilterOption::Number(id)),
            ..Self::default()
        }
    }

    fn min(min: f64) -> Self {
        Self {
            min: Some(min),
            ..Self::default()
        }
    }
}

/// One line of the item, as a search filter the player can switch on and narrow.
///
/// The panel edits these instead of handing the whole item to [`build_query`]: a price check is a
/// negotiation with the market, and "the same ring with 60 life instead of 72" is a different
/// question from "this ring exactly".
#[derive(Debug, Clone, PartialEq)]
pub struct StatChoice {
    /// Index into [`Item::mods`].
    pub modifier: usize,
    /// Index into that modifier's `stats`.
    pub stat: usize,
    /// Whether the stat may be searched at all: option stats (anointments, oils) and veiled lines
    /// have no id this build can use, and the panel shows them without a checkbox.
    pub searchable: bool,
    /// Whether the player wants the stat in the query.
    pub include: bool,
    /// The lower bound in the units the game prints, or `None` for "no lower bound".
    pub min: Option<f64>,
    /// The upper bound in the units the game prints, or `None` for "no upper bound".
    pub max: Option<f64>,
}

/// True when a local armour or weapon property modifier is already reflected in the item's
/// defence or DPS filters (so keeping it enabled would double-count the roll).
fn is_local_property_stat(stat_ref: &str, item: &Item) -> bool {
    let trimmed = stat_ref.trim_start_matches('+');
    let props = item.properties;
    let has_armour = props.armour.is_some()
        || props.evasion.is_some()
        || props.energy_shield.is_some()
        || props.ward.is_some()
        || props.block.is_some();
    if has_armour
        && matches!(
            trimmed,
            "# to Armour"
                | "# to Evasion Rating"
                | "# to maximum Energy Shield"
                | "# to maximum Runic Ward"
                | "#% increased Armour"
                | "#% increased Evasion Rating"
                | "#% increased Energy Shield"
                | "#% increased Armour and Evasion"
                | "#% increased Armour and Energy Shield"
                | "#% increased Evasion and Energy Shield"
                | "#% increased Armour, Evasion and Energy Shield"
                | "#% increased Runic Ward"
                | "#% increased Block chance"
        )
    {
        return true;
    }
    let has_weapon = props.physical_damage.is_some()
        || props.elemental_damage.is_some()
        || props.attack_speed.is_some()
        || props.crit_chance.is_some()
        || props.spirit.is_some();
    has_weapon
        && matches!(
            trimmed,
            "Adds # to # Physical Damage"
                | "#% increased Physical Damage"
                | "#% increased Attack Speed"
                | "#% to Critical Hit Chance"
                | "Adds # to # Fire Damage"
                | "Adds # to # Cold Damage"
                | "Adds # to # Lightning Damage"
                | "#% increased Spirit"
        )
}

/// The filters a fresh capture starts with: every line that can be searched, relaxed the way the
/// site's default preset relaxes it, plus the pseudo totals.
pub fn default_choices(item: &Item, data: &Data) -> (Vec<StatChoice>, Vec<PseudoChoice>) {
    let pseudo = pseudo_choices(item, data);
    let mut stats = stat_choices(item);
    for choice in &mut stats {
        // Match EE2's `initUiModFilters`: regular price checks leave plain explicit mods unchecked
        // by default (even T1–T2 rolls such as Life Regeneration or Light Radius), relying on
        // pseudo totals, defences/DPS, implicits, crafts, fractures, and desecrated mods instead.
        // PoE 2 runes stay off like plain explicits, and local armour/weapon rolls stay off so
        // they do not double-count against the item's own defence / DPS filters.
        let modifier = &item.mods[choice.modifier];
        let stat = &modifier.stats[choice.stat];
        let is_local =
            modifier.kind == ModifierType::Explicit && is_local_property_stat(&stat.stat, item);
        if modifier.kind == ModifierType::Rune
            || is_local
            || modifier.kind == ModifierType::Explicit
        {
            choice.include = false;
        }
        // A line that feeds a switched-on total is switched off, because the total asks for the sum
        // across every line: the search would otherwise demand that this exact rare sold again. A
        // total that is off by default (the single-element totals) leaves its lines alone.
        let source = PseudoSource {
            modifier: choice.modifier,
            stat: choice.stat,
        };
        if pseudo
            .iter()
            .any(|total| total.include && total.sources.contains(&source))
        {
            choice.include = false;
        }
    }

    // For uniques with 1..=3 variable rolls, enable them automatically (matching EE2).
    if item.rarity == Some(Rarity::Unique) {
        let variable: Vec<usize> = stats
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                let m = &item.mods[c.modifier];
                let s = &m.stats[c.stat];
                c.searchable
                    && matches!(m.kind, ModifierType::Explicit | ModifierType::Implicit)
                    && s.roll.is_some_and(|r| !r.unscalable && r.min < r.max)
            })
            .map(|(i, _)| i)
            .collect();
        if (1..=3).contains(&variable.len()) {
            for idx in variable {
                stats[idx].include = true;
            }
        }
    }
    (stats, pseudo)
}

/// The stat filters for every line that can be searched, all switched on.
pub fn stat_choices(item: &Item) -> Vec<StatChoice> {
    let mut choices = Vec::new();
    for (modifier_index, modifier) in item.mods.iter().enumerate() {
        for (stat_index, stat) in modifier.stats.iter().enumerate() {
            let searchable = is_searchable(stat, modifier.kind);
            let is_option = stat.trade.option || has_pipe_option(stat, modifier.kind);
            let (min, max) = match stat.roll {
                Some(roll) if searchable && !is_option => {
                    default_range(roll, stat.better, item.rarity)
                }
                _ => (None, None),
            };
            choices.push(StatChoice {
                modifier: modifier_index,
                stat: stat_index,
                searchable,
                include: true,
                min,
                max,
            });
        }
    }
    choices
}

/// Whether a printed line has a trade id this build can send.
fn is_searchable(stat: &MatchedStat, kind: ModifierType) -> bool {
    let Some(ids) = stat.trade.ids.get(kind.as_str()) else {
        return false;
    };
    if ids.is_empty() {
        return false;
    }
    if stat.trade.option {
        return stat.option.is_some();
    }
    true
}

fn has_pipe_option(stat: &MatchedStat, kind: ModifierType) -> bool {
    stat.trade
        .ids
        .get(kind.as_str())
        .is_some_and(|ids| ids.iter().any(|id| id.contains('|')))
}

/// A number the game prints in the property block, as the trade site filters it.
///
/// These are not modifier lines: they are the item's own defence or weapon numbers, and the site
/// keeps them in `armour_filters`/`weapon_filters` instead of the stat filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyKind {
    Armour,
    Evasion,
    EnergyShield,
    Ward,
    Block,
    TotalDps,
    PhysicalDps,
    ElementalDps,
    AttackSpeed,
    CriticalChance,
    Spirit,
    ReloadTime,
    RuneSockets,
    WaystoneTier,
    ItemLevel,
    Quality,
}

impl PropertyKind {
    pub fn label(self) -> &'static str {
        match self {
            PropertyKind::Armour => "armour",
            PropertyKind::Evasion => "evasion",
            PropertyKind::EnergyShield => "energy shield",
            PropertyKind::Ward => "ward",
            PropertyKind::Block => "block",
            PropertyKind::TotalDps => "total dps",
            PropertyKind::PhysicalDps => "physical dps",
            PropertyKind::ElementalDps => "elemental dps",
            PropertyKind::AttackSpeed => "attack speed",
            PropertyKind::CriticalChance => "crit chance",
            PropertyKind::Spirit => "spirit",
            PropertyKind::ReloadTime => "reload time",
            PropertyKind::RuneSockets => "rune sockets",
            PropertyKind::WaystoneTier => "waystone tier",
            PropertyKind::ItemLevel => "item level",
            PropertyKind::Quality => "quality",
        }
    }

    /// The name the collapsed filter chips use: the label has to fit in a chip next to a bound,
    /// and the item's own numbers are the ones the trade site abbreviates anyway.
    pub fn short_label(self) -> &'static str {
        match self {
            PropertyKind::Armour => "Armour",
            PropertyKind::Evasion => "Evasion",
            PropertyKind::EnergyShield => "ES",
            PropertyKind::Ward => "Ward",
            PropertyKind::Block => "Block",
            PropertyKind::TotalDps => "DPS",
            PropertyKind::PhysicalDps => "pDPS",
            PropertyKind::ElementalDps => "eDPS",
            PropertyKind::AttackSpeed => "APS",
            PropertyKind::CriticalChance => "Crit",
            PropertyKind::Spirit => "Spirit",
            PropertyKind::ReloadTime => "Reload",
            PropertyKind::RuneSockets => "Sockets",
            PropertyKind::WaystoneTier => "Tier",
            PropertyKind::ItemLevel => "ilvl",
            PropertyKind::Quality => "Quality",
        }
    }

    /// The group and key the site expects in `filters`.
    fn trade(self, game: Game) -> (&'static str, &'static str) {
        match game {
            Game::Poe1 => match self {
                PropertyKind::Armour => ("armour_filters", "ar"),
                PropertyKind::Evasion => ("armour_filters", "ev"),
                PropertyKind::EnergyShield => ("armour_filters", "es"),
                PropertyKind::Ward => ("armour_filters", "ward"),
                PropertyKind::Block => ("armour_filters", "block"),
                PropertyKind::TotalDps => ("weapon_filters", "dps"),
                PropertyKind::PhysicalDps => ("weapon_filters", "pdps"),
                PropertyKind::ElementalDps => ("weapon_filters", "edps"),
                PropertyKind::AttackSpeed => ("weapon_filters", "aps"),
                PropertyKind::CriticalChance => ("weapon_filters", "crit"),
                PropertyKind::Spirit => ("equipment_filters", "spirit"),
                PropertyKind::ReloadTime => ("equipment_filters", "reload_time"),
                PropertyKind::RuneSockets => ("equipment_filters", "rune_sockets"),
                PropertyKind::WaystoneTier => ("map_filters", "map_tier"),
                PropertyKind::ItemLevel => ("misc_filters", "ilvl"),
                PropertyKind::Quality => ("misc_filters", "quality"),
            },
            Game::Poe2 => match self {
                PropertyKind::Armour => ("equipment_filters", "ar"),
                PropertyKind::Evasion => ("equipment_filters", "ev"),
                PropertyKind::EnergyShield => ("equipment_filters", "es"),
                PropertyKind::Ward => ("equipment_filters", "es"),
                PropertyKind::Block => ("equipment_filters", "block"),
                PropertyKind::TotalDps => ("equipment_filters", "dps"),
                PropertyKind::PhysicalDps => ("equipment_filters", "pdps"),
                PropertyKind::ElementalDps => ("equipment_filters", "edps"),
                PropertyKind::AttackSpeed => ("equipment_filters", "aps"),
                PropertyKind::CriticalChance => ("equipment_filters", "crit"),
                PropertyKind::Spirit => ("equipment_filters", "spirit"),
                PropertyKind::ReloadTime => ("equipment_filters", "reload_time"),
                PropertyKind::RuneSockets => ("equipment_filters", "rune_sockets"),
                PropertyKind::WaystoneTier => ("map_filters", "map_tier"),
                PropertyKind::ItemLevel => ("type_filters", "ilvl"),
                PropertyKind::Quality => ("type_filters", "quality"),
            },
        }
    }

    /// Attack speed, crit chance, and reload time are printed with two decimals.
    pub fn is_decimal(self) -> bool {
        matches!(
            self,
            PropertyKind::AttackSpeed | PropertyKind::CriticalChance | PropertyKind::ReloadTime
        )
    }

    fn dp(self) -> bool {
        self.is_decimal()
    }
}

/// One property row of the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyChoice {
    pub kind: PropertyKind,
    pub include: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

fn is_modifiable_for_q20(item: &Item) -> bool {
    !item.is_unmodifiable && item.corruption.is_none() && !item.is_mirrored && !item.is_sanctified
}

/// Scales a quality-affected property (`armour`, `evasion`, `energy_shield`, `physical_damage`)
/// to 20% quality on modifiable items with `< 20%` quality, matching EE2 `propAt20Quality`.
fn scale_to_q20(value: f64, item: &Item) -> f64 {
    if is_modifiable_for_q20(item) {
        let q = item.quality.unwrap_or(0);
        if q < 20 {
            return value * 1.20 / (1.0 + f64::from(q) / 100.0);
        }
    }
    value
}

fn is_q20_scaled(item: &Item) -> bool {
    is_modifiable_for_q20(item) && item.quality.unwrap_or(0) < 20
}

/// Returns the effective value shown alongside a property filter row and whether it was scaled
/// to 20% quality to match [`property_choices`].
pub fn property_display_value(item: &Item, kind: PropertyKind) -> Option<(f64, bool)> {
    let props = item.properties;
    let q20 = is_q20_scaled(item);
    let positive = |v: Option<f64>| v.filter(|v| *v > 0.0);

    match kind {
        PropertyKind::Armour => positive(props.armour).map(|v| (scale_to_q20(v, item), q20)),
        PropertyKind::Evasion => positive(props.evasion).map(|v| (scale_to_q20(v, item), q20)),
        PropertyKind::EnergyShield => {
            positive(props.energy_shield).map(|v| (scale_to_q20(v, item), q20))
        }
        PropertyKind::Ward => positive(props.ward).map(|v| (v, false)),
        PropertyKind::Spirit => positive(props.spirit).map(|v| (v, false)),
        PropertyKind::Block => positive(props.block).map(|v| (v, false)),
        PropertyKind::TotalDps => {
            let speed = positive(props.attack_speed)?;
            let phys = positive(props.physical_damage);
            let elem = positive(props.elemental_damage);
            if phys.is_none() && elem.is_none() {
                return None;
            }
            let total = (phys.map_or(0.0, |v| scale_to_q20(v, item)) + elem.unwrap_or(0.0)) * speed;
            (total > 0.0).then_some((total, q20 && phys.is_some()))
        }
        PropertyKind::PhysicalDps => {
            let speed = positive(props.attack_speed)?;
            let phys = positive(props.physical_damage)?;
            let pdps = scale_to_q20(phys, item) * speed;
            (pdps > 0.0).then_some((pdps, q20))
        }
        PropertyKind::ElementalDps => {
            let speed = positive(props.attack_speed)?;
            let elem = positive(props.elemental_damage)?;
            let edps = elem * speed;
            (edps > 0.0).then_some((edps, false))
        }
        PropertyKind::AttackSpeed => positive(props.attack_speed).map(|v| (v, false)),
        PropertyKind::CriticalChance => positive(props.crit_chance).map(|v| (v, false)),
        PropertyKind::ReloadTime => positive(props.reload_time).map(|v| (v, false)),
        PropertyKind::RuneSockets => item
            .rune_sockets
            .filter(|v| *v > 0)
            .map(|v| (f64::from(v), false)),
        PropertyKind::WaystoneTier => item.waystone_tier.map(|v| (f64::from(v), false)),
        PropertyKind::ItemLevel => item.item_level.map(|v| (f64::from(v), false)),
        PropertyKind::Quality => item
            .quality
            .filter(|v| *v > 0)
            .map(|v| (f64::from(v), false)),
    }
}

fn is_pdps_important(category: Option<&str>) -> bool {
    matches!(
        category,
        Some(
            "One-Handed Axe"
                | "Two-Handed Axe"
                | "One Hand Axe"
                | "Two Hand Axe"
                | "One-Handed Sword"
                | "Two-Handed Sword"
                | "One Hand Sword"
                | "Two Hand Sword"
                | "One-Handed Mace"
                | "Two-Handed Mace"
                | "One Hand Mace"
                | "Two Hand Mace"
                | "Bow"
                | "Warstaff"
                | "Crossbow"
                | "Spear"
                | "Flail"
                | "TrapTool"
                | "Claw"
                | "Dagger"
                | "Rune Dagger"
        )
    )
}

fn normal_max_rune_sockets(category: Option<&str>) -> Option<u32> {
    match category {
        Some(
            "Body Armour" | "Bow" | "Crossbow" | "Staff" | "Warstaff" | "Two Hand Axe"
            | "Two Hand Mace" | "Two Hand Sword" | "Two-Handed Axe" | "Two-Handed Mace"
            | "Two-Handed Sword" | "Talisman",
        ) => Some(2),
        Some(
            "Helmet" | "Boots" | "Gloves" | "Shield" | "Buckler" | "CrestShield" | "Targe"
            | "Focus" | "Wand" | "Sceptre" | "One Hand Axe" | "One Hand Mace" | "One Hand Sword"
            | "One-Handed Axe" | "One-Handed Mace" | "One-Handed Sword" | "Spear" | "Flail"
            | "Dagger" | "Claw",
        ) => Some(1),
        _ => None,
    }
}

/// The property filters a fresh capture starts with.
///
/// Defence values and weapon physical damage are normalized to 20% quality on modifiable items so
/// unqualitied drops compare fairly with 20% trade listings (matching Exiled Exchange 2). Attack
/// speed, crit chance and block start switched off.
pub fn property_choices(item: &Item) -> Vec<PropertyChoice> {
    let props = item.properties;
    let mut choices = Vec::new();
    let mut add = |kind: PropertyKind, value: Option<f64>, include: bool| {
        if let Some(value) = value
            && value > 0.0
        {
            choices.push(PropertyChoice {
                kind,
                include,
                min: Some(percent_roll(value, -SEARCH_PERCENT, false, kind.dp())),
                max: None,
            });
        }
    };

    add(
        PropertyKind::Armour,
        props.armour.map(|v| scale_to_q20(v, item)),
        true,
    );
    add(
        PropertyKind::Evasion,
        props.evasion.map(|v| scale_to_q20(v, item)),
        true,
    );
    add(
        PropertyKind::EnergyShield,
        props.energy_shield.map(|v| scale_to_q20(v, item)),
        true,
    );
    add(PropertyKind::Ward, props.ward, true);
    add(PropertyKind::Spirit, props.spirit, true);
    add(PropertyKind::Block, props.block, false);

    let attack_speed = props.attack_speed.filter(|speed| *speed > 0.0);
    let physical = attack_speed
        .zip(props.physical_damage)
        .map(|(speed, damage)| scale_to_q20(damage, item) * speed);
    let elemental = attack_speed
        .zip(props.elemental_damage)
        .map(|(speed, damage)| damage * speed);
    if physical.is_some() || elemental.is_some() {
        let physical = physical.unwrap_or(0.0);
        let elemental = elemental.unwrap_or(0.0);
        let total = physical + elemental;
        if elemental > 0.0 {
            add(PropertyKind::TotalDps, Some(total), true);
            add(
                PropertyKind::ElementalDps,
                Some(elemental),
                total > 0.0 && elemental / total >= 0.15,
            );
        }
        add(
            PropertyKind::PhysicalDps,
            (physical > 0.0).then_some(physical),
            is_pdps_important(item.category.as_deref()) && total > 0.0 && physical / total >= 0.67,
        );
    }
    add(PropertyKind::AttackSpeed, props.attack_speed, false);
    add(PropertyKind::CriticalChance, props.crit_chance, false);
    if let Some(reload) = props.reload_time.filter(|reload| *reload > 0.0) {
        choices.push(PropertyChoice {
            kind: PropertyKind::ReloadTime,
            include: false,
            min: None,
            max: Some(reload),
        });
    }
    if let Some(sockets) = item.rune_sockets.filter(|sockets| *sockets > 0) {
        let extra = item.game == Game::Poe2
            && normal_max_rune_sockets(item.category.as_deref())
                .is_some_and(|normal| u32::from(sockets) > normal);
        choices.push(PropertyChoice {
            kind: PropertyKind::RuneSockets,
            include: extra,
            min: Some(f64::from(sockets)),
            max: None,
        });
    }
    if let Some(tier) = item.waystone_tier {
        choices.push(PropertyChoice {
            kind: PropertyKind::WaystoneTier,
            include: true,
            min: Some(f64::from(tier)),
            max: Some(f64::from(tier)),
        });
    }

    // Item level and quality are exact numbers, not rolls with a range: an item level 85 base is
    // worth more than an 84 one, and a 20% quality gem is the finished one. They start switched off,
    // because adding them to every search would hide a lot of legitimate listings; ticking them is
    // how a player asks for "only this base level".
    if let Some(level) = item.item_level {
        choices.push(PropertyChoice {
            kind: PropertyKind::ItemLevel,
            include: false,
            min: Some(f64::from(level)),
            max: None,
        });
    }
    if let Some(quality) = item.quality.filter(|quality| *quality > 0) {
        choices.push(PropertyChoice {
            kind: PropertyKind::Quality,
            include: false,
            min: Some(f64::from(quality)),
            max: None,
        });
    }

    choices
}

/// Builds the search request for an item, with the filters a capture starts with.
///
/// `league` matters for one thing only: the upstream default keeps a `Split = No` filter out of
/// permanent leagues, because split items do not exist there.
pub fn build_query(item: &Item, league: &str, data: &Data) -> SearchRequest {
    let (stats, pseudo) = default_choices(item, data);
    build_query_full(item, league, &stats, &property_choices(item), &pseudo)
}

/// Builds the search request for an item from the stat filters the player chose, with the pseudo
/// totals a fresh capture would use.
///
/// `league` matters for one thing only: the upstream default keeps a `Split = No` filter out of
/// permanent leagues, because split items do not exist there.
pub fn build_query_with(item: &Item, league: &str, choices: &[StatChoice]) -> SearchRequest {
    build_query_full(item, league, choices, &property_choices(item), &[])
}

/// Builds the search request from the choices the panel holds.
pub fn build_query_full(
    item: &Item,
    league: &str,
    choices: &[StatChoice],
    properties: &[PropertyChoice],
    pseudo: &[PseudoChoice],
) -> SearchRequest {
    build_query_with_status(
        item,
        league,
        choices,
        properties,
        pseudo,
        ListingStatus::Available,
    )
}

/// Like [`build_query_full`], with an explicit [`ListingStatus`] (e.g. `Securable` for PoE 2
/// instant-buyout-only searches).
pub fn build_query_with_status(
    item: &Item,
    league: &str,
    choices: &[StatChoice],
    properties: &[PropertyChoice],
    pseudo: &[PseudoChoice],
    status: ListingStatus,
) -> SearchRequest {
    build_query_with_options(
        item,
        league,
        choices,
        properties,
        pseudo,
        QueryOptions {
            status,
            max_age: ListingAge::Any,
            price_currency: None,
            exact_base: false,
            corrupted: CorruptedFilter::Auto,
            sanctified: SanctifiedFilter::Auto,
        },
    )
}

/// Whether a non-unique craftable item defaults to a category-relaxed search (omitting `type`)
/// matching Exiled Exchange 2's `searchRelaxed`.
pub fn uses_category_search(item: &Item) -> bool {
    if item.rarity == Some(Rarity::Unique) || item.info.craftable.is_none() {
        return false;
    }
    let Some(cat) = item.category.as_deref() else {
        return false;
    };
    if category_trade_id_for(cat, item.game).is_none() {
        return false;
    }
    !matches!(
        cat,
        "Cluster Jewel"
            | "Charm"
            | "Sanctum Relic"
            | "Relic"
            | "TowerAugment"
            | "Tablet"
            | "Expedition Logbook"
            | "ExpeditionLogbook"
            | "Heist Blueprint"
            | "Heist Contract"
            | "Heist Tool"
            | "Heist Brooch"
            | "Heist Gear"
            | "Heist Cloak"
            | "SoulCore"
            | "Omen"
            | "Currency"
            | "MapFragment"
            | "PinnacleKey"
            | "VaultKey"
            | "Breachstone"
            | "Gem"
            | "Active Skill Gem"
            | "Support Skill Gem"
            | "MetaSkillGem"
            | "UncutSkillGem"
            | "Invitation"
    )
}

/// Like [`build_query_full`], applying explicit [`QueryOptions`] (`status`, `max_age`,
/// `price_currency`, and `exact_base`).
pub fn build_query_with_options(
    item: &Item,
    league: &str,
    choices: &[StatChoice],
    properties: &[PropertyChoice],
    pseudo: &[PseudoChoice],
    options: QueryOptions,
) -> SearchRequest {
    let status = options.status;
    let mut filters = Filters::default();
    let unique = item.rarity == Some(Rarity::Unique);
    let craftable = item.info.craftable.is_some();
    let corrupted = item.corruption.is_some();
    let relax_to_category = !unique && !options.exact_base && uses_category_search(item);

    if unique {
        // The name and the base type identify a unique; a rarity filter would only add noise.
    } else if craftable {
        filters.set_option("type_filters", "rarity", "nonunique");
        if relax_to_category
            && let Some(category) = item
                .category
                .as_deref()
                .and_then(|cat| category_trade_id_for(cat, item.game))
        {
            filters.set_option("type_filters", "category", category);
        }
    } else if let Some(rarity) = item.rarity {
        filters.set_option("type_filters", "rarity", rarity.trade_name());
    }

    let is_poe2_waystone = item.game == Game::Poe2 && item.category.as_deref() == Some("Map");
    match options.corrupted {
        CorruptedFilter::Auto => {
            if !item.is_unmodifiable && !is_poe2_waystone && (craftable || unique) {
                if let Some(corruption) = item.corruption {
                    if item.game == Game::Poe1 && !corruption.twice {
                        filters.set_bool("misc_filters", "twice_corrupted", false);
                    }
                } else if item.game == Game::Poe1 || !item.is_sanctified {
                    filters.set_bool("misc_filters", "corrupted", false);
                }
            }
        }
        CorruptedFilter::Any => {}
        CorruptedFilter::Uncorrupted => {
            filters.set_bool("misc_filters", "corrupted", false);
        }
        CorruptedFilter::Corrupted => {
            filters.set_bool("misc_filters", "corrupted", true);
            if item.game == Game::Poe1 && item.corruption.is_some_and(|c| !c.twice) {
                filters.set_bool("misc_filters", "twice_corrupted", false);
            }
        }
    }
    if item.game == Game::Poe2 {
        match options.sanctified {
            SanctifiedFilter::Auto => {
                if item.is_sanctified {
                    filters.set_bool("misc_filters", "sanctified", true);
                } else if craftable && !corrupted {
                    filters.set_bool("misc_filters", "sanctified", false);
                }
            }
            SanctifiedFilter::Any => {}
            SanctifiedFilter::Unsanctified => {
                filters.set_bool("misc_filters", "sanctified", false);
            }
            SanctifiedFilter::Sanctified => {
                filters.set_bool("misc_filters", "sanctified", true);
            }
        }
    }

    // Items that are neither corrupted nor mirrored are not mirrored/fractured/split. In normal
    // price checks (`!exact_base`), fractured rares stay valid comparables (matching EE2).
    if craftable && !corrupted && options.corrupted != CorruptedFilter::Corrupted {
        if !item.is_mirrored {
            filters.set_bool("misc_filters", "mirrored", false);
        }
        if options.exact_base && !item.is_fractured && !item.is_mirrored {
            filters.set_bool("misc_filters", "fractured_item", false);
        }
        if item.game == Game::Poe1
            && !item.is_fractured
            && !item.is_mirrored
            && !item.is_synthesised
            && item.influences.is_empty()
            && league != "Standard"
        {
            filters.set_bool("misc_filters", "split", false);
        }
    }

    let is_gem = matches!(
        item.category.as_deref(),
        Some("Gem" | "Active Skill Gem" | "Support Skill Gem" | "MetaSkillGem" | "UncutSkillGem")
    );
    if is_gem {
        if item.game == Game::Poe2 {
            if let Some(level) = item.gem_level
                && level >= 19
            {
                filters.set_min("misc_filters", "gem_level", f64::from(level));
            }
            if let Some(sockets) = item.gem_sockets
                && sockets >= 4
            {
                filters.set_min("misc_filters", "gem_sockets", f64::from(sockets));
            }
            if let Some(quality) = item.quality
                && quality >= 16
            {
                filters.set_min("type_filters", "quality", f64::from(quality));
            }
        } else {
            if let Some(level) = item.gem_level {
                let gem = item.info.gem.as_ref();
                if gem.and_then(|gem| gem.max_level) == Some(level) {
                    filters.set_min("misc_filters", "gem_level", f64::from(level));
                }
            }
            if let Some(quality) = item.quality {
                let disabled = match item.info.gem.as_ref() {
                    Some(gem) if gem.max_level == Some(1) => false,
                    Some(gem) if gem.max_level == Some(20) && !gem.transfigured => quality < 16,
                    _ => quality < 20,
                };
                if !disabled {
                    filters.set_min("misc_filters", "quality", f64::from(quality));
                }
            }
        }
    }

    // Only 5- and 6-links are worth a filter; the parser records those and leaves everything else
    // `None`. White sockets are not filtered by default: the site only offers that as a manual
    // toggle, because a white socket is often exactly what makes two otherwise equal items differ.
    if let Some(sockets) = item.sockets
        && let Some(links) = sockets.linked
    {
        filters.set_min("socket_filters", "links", f64::from(links));
    }

    if let Some(stack) = item.stack_size
        && stack.value > 1
    {
        filters.set_min("misc_filters", "stack_size", f64::from(stack.value));
    }

    // Collapse listings by seller so one price-fixer cannot flood the first page and skew medians.
    filters.set_bool("trade_filters", "collapse", true);
    if let Some(indexed) = options.max_age.as_option() {
        filters.set_option("trade_filters", "indexed", indexed);
    }

    // When the caller explicitly picks a price currency filter (the overlay always does), apply
    // it; otherwise keep the legacy default (`chaos_divine` only for non-craftable PoE 1 items).
    if let Some(currency) = options.price_currency {
        if let Some(option) = currency.as_trade_option(item.game) {
            filters.set_option("trade_filters", "price", option);
        }
    } else if item.game == Game::Poe1 && !unique && !craftable {
        filters.set_option("trade_filters", "price", "chaos_divine");
    }

    let mut groups = vec![StatGroup::and()];
    for choice in choices {
        if !choice.include || !choice.searchable {
            continue;
        }
        let Some(modifier) = item.mods.get(choice.modifier) else {
            continue;
        };
        let Some(stat) = modifier.stats.get(choice.stat) else {
            continue;
        };
        let Some(group) = stat_to_group(stat, modifier.kind, choice) else {
            continue;
        };

        if group.kind == "and" {
            // A single-id line joins the one `and` group, unless it is already there (two mods can
            // resolve to the same stat).
            for filter in group.filters {
                let and = &mut groups[0];
                if !and
                    .filters
                    .iter()
                    .any(|existing| existing.id == filter.id && existing.value == filter.value)
                {
                    and.filters.push(filter);
                }
            }
        } else {
            groups.push(group);
        }
    }

    for choice in pseudo {
        if !choice.include {
            continue;
        }
        let filter = StatFilter {
            id: choice.id.clone(),
            // Both bounds empty asks only that the total exists, like any other stat filter.
            value: (choice.min.is_some() || choice.max.is_some())
                .then(|| value_of(choice.min, choice.max, false, 1.0)),
        };
        let and = &mut groups[0];
        if !and.filters.contains(&filter) {
            and.filters.push(filter);
        }
    }

    for property in properties {
        if !property.include || (property.min.is_none() && property.max.is_none()) {
            continue;
        }
        let (group, key) = property.kind.trade(item.game);
        filters.set_range(group, key, property.min, property.max);
    }

    SearchRequest::sorted_by_price(Query {
        status: Status {
            option: status.as_str().to_owned(),
        },
        name: unique.then(|| item.info.ref_name.clone()),
        base_type: if unique {
            item.info.unique.as_ref().map(|unique| unique.base.clone())
        } else if relax_to_category {
            None
        } else {
            Some(item.info.ref_name.clone())
        },
        stats: groups,
        filters,
    })
}

/// Turns one matched stat into a stat group.
///
/// A stat with a single trade id becomes a normal `and` filter. A stat group (one printed line,
/// several trade ids) becomes a `count` group: at least one of the ids has to match.
fn stat_to_group(stat: &MatchedStat, kind: ModifierType, choice: &StatChoice) -> Option<StatGroup> {
    let ids = stat
        .trade
        .ids
        .get(kind.as_str())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if ids.is_empty() {
        return None;
    }

    if stat.trade.option {
        let option = stat.option?;
        let filters: Vec<StatFilter> = ids
            .iter()
            .map(|id| {
                let parsed = TradeId::parse(id, stat.roll);
                StatFilter {
                    id: parsed.id.to_owned(),
                    value: Some(Value::option_id(option)),
                }
            })
            .collect();
        return if filters.len() == 1 {
            Some(StatGroup {
                kind: String::from("and"),
                value: None,
                filters,
            })
        } else {
            Some(StatGroup::count(1.0, filters))
        };
    }

    let filters: Vec<StatFilter> = ids
        .iter()
        .map(|id| {
            let parsed = TradeId::parse(id, stat.roll);
            let value = if let Some(option) = parsed.option {
                Some(Value::option_id(option))
            } else {
                match (parsed.drop_roll, choice.min, choice.max) {
                    (true, ..) => None,
                    // The player left both bounds empty: the stat has to be there, its roll does
                    // not matter.
                    (false, None, None) => None,
                    (false, min, max) => {
                        Some(value_of(min, max, stat.trade.inverted, parsed.divisor))
                    }
                }
            };
            StatFilter {
                id: parsed.id.to_owned(),
                value,
            }
        })
        .collect();

    if filters.len() == 1 {
        Some(StatGroup {
            kind: String::from("and"),
            value: None,
            filters,
        })
    } else {
        Some(StatGroup::count(1.0, filters))
    }
}

/// The trade id prefixes and suffixes the data carries. `{div_by_100}` marks a stat the site stores
/// divided by 100, `{empty}` a stat that is a flag, `{empty_if_100}` a flag only at 100 %, and
/// `|<option_id>` (used by PoE 1 anointments and Forbidden jewels) encodes a numeric option id.
struct TradeId<'a> {
    id: &'a str,
    divisor: f64,
    drop_roll: bool,
    option: Option<i64>,
}

impl<'a> TradeId<'a> {
    fn parse(id: &'a str, roll: Option<Roll>) -> Self {
        let mut this = Self {
            id,
            divisor: 1.0,
            drop_roll: false,
            option: None,
        };
        if let Some(rest) = this.id.strip_prefix('{')
            && let Some(end) = rest.find('}')
        {
            this.id = &rest[end + 1..];
            match &rest[..end] {
                "div_by_100" => this.divisor = 100.0,
                "empty" => this.drop_roll = true,
                // The flag only exists when the printed value is exactly 100.
                "empty_if_100" => this.drop_roll = roll.is_some_and(|roll| roll.value == 100.0),
                hint => tracing::warn!(hint, "unknown trade id prefix"),
            }
        }
        if let Some((base, option)) = this.id.split_once('|')
            && let Ok(option) = option.parse::<i64>()
        {
            this.id = base;
            this.option = Some(option);
        }
        this
    }
}

/// The bounds a fresh capture puts in the panel, in the units the game prints.
///
/// The rules are the upstream ones (`create-stat-filters.ts`):
///
/// - the search is relaxed by [`SEARCH_PERCENT`] around the printed value;
/// - uniques are relaxed by the same percentage of their roll *range* instead, because a unique's
///   roll range is what makes one copy more valuable than another;
/// - the relaxation is clamped to the stat's real range, which is only known when the line prints
///   one (`Adds 10 to 20 Fire Damage`); a plain `+72 to maximum Life` has `min == max == 72`, so it
///   is searched exactly, the same way the upstream overlay does;
/// - a stat where higher is better only sends `min`, one where lower is better only sends `max`.
pub fn default_range(
    roll: Roll,
    better: i32,
    rarity: Option<Rarity>,
) -> (Option<f64>, Option<f64>) {
    let dp = roll.dp;

    if better == 0 {
        // Nothing is better, so the item has to match the printed value exactly.
        (Some(roll.value), Some(roll.value))
    } else {
        let perfect_unique = rarity == Some(Rarity::Unique)
            && roll.min < roll.max
            && ((better > 0 && roll.value >= roll.max) || (better < 0 && roll.value <= roll.min));
        let (mut min, mut max) = if perfect_unique {
            (roll.value, roll.value)
        } else if rarity == Some(Rarity::Unique) && roll.min < roll.max {
            let range = roll.max - roll.min;
            (
                percent_delta(roll.value, range, -SEARCH_PERCENT, false, dp),
                percent_delta(roll.value, range, SEARCH_PERCENT, true, dp),
            )
        } else {
            (
                percent_roll(roll.value, -SEARCH_PERCENT, false, dp),
                percent_roll(roll.value, SEARCH_PERCENT, true, dp),
            )
        };

        // Never ask for rolls outside the range the game allows.
        min = min.max(percent_roll(roll.min, 0.0, false, dp));
        max = max.min(percent_roll(roll.max, 0.0, true, dp));

        if better > 0 {
            (Some(min), None)
        } else {
            (None, Some(max))
        }
    }
}

/// Turns the panel's bounds into the filter value the site expects.
///
/// `trade.inverted` stats are published by the site with the opposite sign, so the bounds swap with
/// it, and `{div_by_100}` ids are stored divided by a hundred.
fn value_of(min: Option<f64>, max: Option<f64>, inverted: bool, divisor: f64) -> Value {
    let sign = if inverted { -1.0 } else { 1.0 };
    let a = min.map(|value| value * sign / divisor);
    let b = max.map(|value| value * sign / divisor);
    if inverted {
        Value {
            min: b,
            max: a,
            ..Value::default()
        }
    } else {
        Value {
            min: a,
            max: b,
            ..Value::default()
        }
    }
}

/// Upstream `decimalPlaces`: `dp` stats keep at most two decimals, and never any above 10.
fn decimal_places(value: f64, dp: bool) -> i32 {
    if !dp || value.abs() >= 10.0 {
        0
    } else if value.abs() < 2.3 {
        2
    } else {
        1
    }
}

fn percent_roll(value: f64, percent: f64, ceil: bool, dp: bool) -> f64 {
    let factor = 10f64.powi(decimal_places(value, dp));
    let res = value + value.abs() * percent / 100.0;
    let scaled = (res + f64::EPSILON) * factor;
    if ceil {
        scaled.ceil() / factor
    } else {
        scaled.floor() / factor
    }
}

fn percent_delta(value: f64, delta: f64, percent: f64, ceil: bool, dp: bool) -> f64 {
    let factor = 10f64.powi(decimal_places(value, dp));
    let res = value + delta * percent / 100.0;
    let scaled = (res + f64::EPSILON) * factor;
    if ceil {
        scaled.ceil() / factor
    } else {
        scaled.floor() / factor
    }
}

/// The PoE 1 trade site's category ids, ported from `CATEGORY_TO_TRADE_ID`.
pub fn category_trade_id(category: &str) -> Option<&'static str> {
    category_trade_id_for(category, Game::Poe1)
}

/// The trade site's category ids for `game`, handling PoE 2 categories and the `Charm` collision.
pub fn category_trade_id_for(category: &str, game: Game) -> Option<&'static str> {
    if category == "Charm" {
        return Some(match game {
            Game::Poe1 => "azmeri.charm",
            Game::Poe2 => "flask.charm",
        });
    }
    if game == Game::Poe2 {
        match category {
            "Crossbow" => return Some("weapon.crossbow"),
            "Focus" => return Some("armour.focus"),
            "Buckler" => return Some("armour.buckler"),
            "Spear" => return Some("weapon.spear"),
            "Flail" => return Some("weapon.flail"),
            "Talisman" => return Some("weapon.talisman"),
            "TowerShield" => return Some("armour.towershield"),
            "Targe" => return Some("armour.targe"),
            "CrestShield" => return Some("armour.crestshield"),
            "Active Skill Gem" => return Some("gem.activegem"),
            "Support Skill Gem" => return Some("gem.supportgem"),
            "MetaSkillGem" => return Some("gem.metagem"),
            "TowerAugment" | "Tablet" => return Some("map.tablet"),
            "MapFragment" => return Some("map.fragment"),
            "Waystone" => return Some("map.waystone"),
            "One Hand Axe" => return Some("weapon.oneaxe"),
            "One Hand Mace" => return Some("weapon.onemace"),
            "One Hand Sword" => return Some("weapon.onesword"),
            "Two Hand Axe" => return Some("weapon.twoaxe"),
            "Two Hand Mace" => return Some("weapon.twomace"),
            "Two Hand Sword" => return Some("weapon.twosword"),
            _ => {}
        }
    }
    Some(match category {
        "Map" => "map",
        "Abyss Jewel" => "jewel.abyss",
        "Amulet" => "accessory.amulet",
        "Belt" => "accessory.belt",
        "Body Armour" => "armour.chest",
        "Boots" => "armour.boots",
        "Bow" => "weapon.bow",
        "Claw" => "weapon.claw",
        "Dagger" => "weapon.dagger",
        "Fishing Rod" => "weapon.rod",
        "Flask" => "flask",
        "Gloves" => "armour.gloves",
        "Helmet" => "armour.helmet",
        "Jewel" => "jewel",
        "One-Handed Axe" => "weapon.oneaxe",
        "One-Handed Mace" => "weapon.onemace",
        "One-Handed Sword" => "weapon.onesword",
        "Quiver" => "armour.quiver",
        "Ring" => "accessory.ring",
        "Rune Dagger" => "weapon.runedagger",
        "Sceptre" => "weapon.sceptre",
        "Shield" => "armour.shield",
        "Staff" => "weapon.staff",
        "Two-Handed Axe" => "weapon.twoaxe",
        "Two-Handed Mace" => "weapon.twomace",
        "Two-Handed Sword" => "weapon.twosword",
        "Wand" => "weapon.wand",
        "Warstaff" => "weapon.warstaff",
        "Cluster Jewel" => "jewel.cluster",
        "Heist Blueprint" => "heistmission.blueprint",
        "Heist Contract" => "heistmission.contract",
        "Heist Tool" => "heistequipment.heisttool",
        "Heist Brooch" => "heistequipment.heistreward",
        "Heist Gear" => "heistequipment.heistweapon",
        "Heist Cloak" => "heistequipment.heistutility",
        "Trinket" => "accessory.trinket",
        "Sanctum Relic" => "sanctum.relic",
        "Tincture" => "tincture",
        "Idol" => "idol",
        "Graft" => "graft",
        "Chart" => "chart",
        "Head Viscera" => "viscera.head",
        "Torso Viscera" => "viscera.body",
        "Lower Limb Viscera" => "viscera.leg",
        "Upper Limb Viscera" => "viscera.arm",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roll(value: f64, min: f64, max: f64, dp: bool) -> Roll {
        Roll {
            unscalable: false,
            dp,
            value,
            min,
            max,
            legacy: false,
        }
    }

    #[test]
    fn ranges_grow_by_ten_percent_and_stay_inside_the_real_range() {
        let (min, max) = default_range(roll(72.0, 60.0, 80.0, false), 1, Some(Rarity::Rare));
        assert_eq!((min, max), (Some(64.0), None));
    }

    #[test]
    fn listing_age_parses_aliases_and_cycles_presets() {
        assert_eq!(ListingAge::parse("any").unwrap(), ListingAge::Any);
        assert_eq!(ListingAge::parse("1d").unwrap(), ListingAge::Day1);
        assert_eq!(ListingAge::parse("3days").unwrap(), ListingAge::Days3);
        assert_eq!(ListingAge::parse("1w").unwrap(), ListingAge::Week1);
        assert_eq!(ListingAge::Days3.as_option(), Some("3days"));
        assert_eq!(ListingAge::Any.as_option(), None);
        assert!(ListingAge::parse("century").is_err());

        assert_eq!(ListingAge::Any.next_preset(), ListingAge::Day1);
        assert_eq!(ListingAge::Day1.next_preset(), ListingAge::Days3);
        assert_eq!(ListingAge::Days3.next_preset(), ListingAge::Week1);
        assert_eq!(ListingAge::Week1.next_preset(), ListingAge::Any);
        assert_eq!(ListingAge::Hour1.next_preset(), ListingAge::Any);
    }

    #[test]
    fn listing_age_keeps_module_tail() {
        let _ = default_range(roll(72.0, 60.0, 80.0, false), 1, Some(Rarity::Rare));

        // A top roll cannot relax upwards past the maximum.
        let (min, max) = default_range(roll(80.0, 60.0, 80.0, false), -1, Some(Rarity::Rare));
        assert_eq!((min, max), (None, Some(80.0)));
    }

    #[test]
    fn uniques_relax_by_a_share_of_the_range() {
        // +/- 10% of a 0..40 range is +/- 4, not +/- 10% of the roll.
        let (min, _) = default_range(roll(30.0, 20.0, 60.0, false), 1, Some(Rarity::Unique));
        assert_eq!(min, Some(26.0));
    }

    #[test]
    fn a_roll_without_a_printed_range_is_searched_exactly() {
        // "+72 to maximum Life" carries no bounds, so `min` and `max` are the roll itself and the
        // 10% relaxation is clamped away. This is what the upstream overlay sends too.
        let (min, max) = default_range(roll(72.0, 72.0, 72.0, false), 1, Some(Rarity::Rare));
        assert_eq!((min, max), (Some(72.0), None));
    }

    #[test]
    fn stats_the_site_publishes_divided_by_hundred() {
        let (min, max) = default_range(roll(72.0, 60.0, 80.0, false), 1, Some(Rarity::Rare));
        let value = value_of(min, max, false, 100.0);
        assert_eq!(value.min, Some(0.64));
    }

    #[test]
    fn inverted_stats_swap_the_bounds() {
        // "50% less Critical Strike Chance": the site publishes it as -50 increased chance, and a
        // higher printed value is worse, so the search needs `min = -55` (at most 55% less).
        let (min, max) = default_range(roll(50.0, 40.0, 60.0, false), -1, Some(Rarity::Rare));
        let value = value_of(min, max, true, 1.0);
        assert_eq!(value.min, Some(-55.0));
        assert_eq!(value.max, None);

        // The mirror case: higher printed value is better, so the published values have to stay
        // below the relaxed bound.
        let (min, max) = default_range(roll(50.0, 25.0, 50.0, false), 1, Some(Rarity::Rare));
        let value = value_of(min, max, true, 1.0);
        assert_eq!(value.min, None);
        assert_eq!(value.max, Some(-45.0));
    }

    #[test]
    fn trade_id_prefixes_are_stripped() {
        let parsed = TradeId::parse("{div_by_100}explicit.stat_1", None);
        assert_eq!(parsed.id, "explicit.stat_1");
        assert_eq!(parsed.divisor, 100.0);

        let parsed = TradeId::parse("{empty}explicit.stat_2", None);
        assert!(parsed.drop_roll);

        let parsed = TradeId::parse(
            "{empty_if_100}explicit.stat_3",
            Some(roll(100.0, 100.0, 100.0, false)),
        );
        assert!(parsed.drop_roll);
        let parsed = TradeId::parse(
            "{empty_if_100}explicit.stat_3",
            Some(roll(50.0, 1.0, 100.0, false)),
        );
        assert!(!parsed.drop_roll);
    }

    #[test]
    fn the_body_uses_the_field_names_the_site_expects() {
        let json = serde_json::to_value(Value::option("nonunique")).expect("serialises");
        assert_eq!(json["option"], "nonunique");
        assert!(json.get("min").is_none());

        let parsed = TradeId::parse("enchant.stat_2954116742|22535", None);
        assert_eq!(parsed.id, "enchant.stat_2954116742");
        assert_eq!(parsed.option, Some(22535));
        let json = serde_json::to_value(Value::option_id(22535)).expect("serialises");
        assert_eq!(json["option"], 22535);
    }
}
