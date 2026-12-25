//! Game data snapshots: base types, stat matchers and client strings.
//!
//! The data is not committed; `cargo data-sync` pulls the upstream snapshots into `data/<lang>/`.
//! This crate reads them once at start-up and builds the indexes the parser needs:
//!
//! - base types by translated name and by reference name, per namespace;
//! - stat matchers by their normalized text (`12 to maximum Life` → `# to maximum Life`);
//! - the client strings dictionary, which carries every literal the item text can contain.
//!
//! Upstream uses FNV-1a binary-search indexes generated at build time. With 4.7k items and 9.9k
//! stats a plain hash map is smaller, simpler and fast enough for a desktop app.

pub mod client_strings;

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;

pub use client_strings::{ClientStrings, Value};

/// Client languages shipped by the upstream data snapshots.
pub const SUPPORTED_LANGUAGES: [&str; 4] = ["en", "ru", "ko", "cmn-Hant"];

/// Returns whether `lang` has a data snapshot in the upstream repositories.
pub fn is_supported_language(lang: &str) -> bool {
    SUPPORTED_LANGUAGES.contains(&lang)
}

/// Which Path of Exile game a snapshot, item, or trade request belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Game {
    #[default]
    Poe1,
    Poe2,
}

impl Game {
    /// Directory name under `data/`.
    pub fn dir_name(self) -> &'static str {
        match self {
            Game::Poe1 => "poe1",
            Game::Poe2 => "poe2",
        }
    }

    /// Short human-readable label for panel chrome and logs.
    pub fn label(self) -> &'static str {
        match self {
            Game::Poe1 => "PoE 1",
            Game::Poe2 => "PoE 2",
        }
    }

    /// Parses a CLI flag or environment variable value (`poe1`, `1`, `poe2`, `2`).
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "poe1" | "1" => Some(Game::Poe1),
            "poe2" | "2" => Some(Game::Poe2),
            _ => None,
        }
    }
}

impl fmt::Display for Game {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.dir_name())
    }
}

/// Base types, unique items, gems, areas — everything with a name the game can print.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BaseType {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "refName", default)]
    pub ref_name: String,
    pub namespace: String,
    #[serde(default)]
    pub w: Option<u32>,
    #[serde(default)]
    pub h: Option<u32>,
    #[serde(rename = "tradeTag", default)]
    pub trade_tag: Option<String>,
    #[serde(default)]
    pub exchangeable: bool,
    #[serde(default)]
    pub craftable: Option<Craftable>,
    #[serde(default)]
    pub unique: Option<Unique>,
    #[serde(default)]
    pub gem: Option<Gem>,
    #[serde(default)]
    pub disc: Option<Disc>,
}

impl BaseType {
    /// The category the trade site expects, when the record describes a craftable base.
    pub fn category(&self) -> Option<&str> {
        self.craftable
            .as_ref()
            .map(|craftable| craftable.category.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Craftable {
    pub category: String,
    #[serde(default)]
    pub corrupted: bool,
    #[serde(rename = "uniqueOnly", default)]
    pub unique_only: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Unique {
    pub base: String,
    #[serde(rename = "disenchantValue", default)]
    pub disenchant_value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Gem {
    #[serde(default)]
    pub vaal: bool,
    #[serde(default)]
    pub transfigured: bool,
    #[serde(rename = "maxLevel", default)]
    pub max_level: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Disc {
    #[serde(rename = "propAR", default)]
    pub prop_ar: bool,
    #[serde(rename = "propEV", default)]
    pub prop_ev: bool,
    #[serde(rename = "propES", default)]
    pub prop_es: bool,
    #[serde(rename = "sectionText", default)]
    pub section_text: Option<String>,
}

/// One way the game can print a stat.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Matcher {
    pub string: String,
    #[serde(default)]
    pub advanced: Option<String>,
    #[serde(default)]
    pub negate: bool,
    #[serde(default)]
    pub value: Option<f64>,
}

fn deserialize_ids<'de, D>(deserializer: D) -> Result<HashMap<String, Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<HashMap<String, Vec<String>>>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_dp<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Dp {
        Bool(bool),
        Num(u32),
    }

    match Dp::deserialize(deserializer)? {
        Dp::Bool(value) => Ok(value),
        Dp::Num(value) => Ok(value > 0),
    }
}

/// A stat the trade site knows about.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Stat {
    #[serde(rename = "ref")]
    pub ref_name: String,
    #[serde(default)]
    pub better: i32,
    #[serde(default)]
    pub matchers: Vec<Matcher>,
    #[serde(default, deserialize_with = "deserialize_dp")]
    pub dp: bool,
    #[serde(rename = "modFamily", default)]
    pub mod_family: Vec<String>,
    #[serde(default)]
    pub trade: Option<Trade>,
}

impl Stat {
    /// Trade filter ids by modifier type, e.g. `explicit → explicit.stat_123`.
    pub fn filter_ids(&self, modifier_type: &str) -> &[String] {
        self.trade
            .as_ref()
            .and_then(|trade| trade.ids.get(modifier_type))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Trade {
    #[serde(default)]
    pub inverted: bool,
    #[serde(default)]
    pub option: bool,
    #[serde(default, deserialize_with = "deserialize_ids")]
    pub ids: HashMap<String, Vec<String>>,
}

/// A group of stats that share one printed line and have to be told apart by their values.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StatGroup {
    pub resolve: StatGroupResolver,
    #[serde(default)]
    pub stats: Vec<Stat>,
}

/// How to pick one stat out of a [`StatGroup`]. The JSON carries a `strat` tag.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "strat", rename_all = "kebab-case")]
pub enum StatGroupResolver {
    /// Pick by item category or rarity; `null` means "any item".
    Select { test: Vec<Option<String>> },
    /// Filter members by category (falling back to `null`), then pick the first matching line.
    Filter { test: Vec<Option<String>> },
    /// Pick by `(modifier_type -> category)` mapping; `null` means "any item".
    OnlyType {
        test: Vec<Option<HashMap<String, String>>>,
    },
    /// Pick by exact item `refName`; `null` means "any item".
    WithRef { test: Vec<Option<String>> },
    /// Every member is the same stat with a different trade id, so the query ORs them.
    TrivialMerge,
    /// `percent` and `value` are two readings of one printed line.
    PercentMerge { kind: Vec<MergeKind> },
    /// `value` and `flag` are the numeric and the boolean reading of one line.
    FlagMerge { kind: Vec<MergeKind> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeKind {
    Percent,
    Value,
    Flag,
}

/// One resolved reading of a printed line, with trade ids ready for the query.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStat<'a> {
    pub stat: &'a Stat,
    pub matcher: &'a Matcher,
    /// Clone of the stat's trade block with the ids of same-line siblings merged in. Some ids can
    /// carry a `{div_by_100}` / `{empty}` / `{empty_if_100}` prefix; the query builder strips it.
    pub trade: Trade,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum StatEntry {
    Stat(Stat),
    Group(StatGroup),
}

#[derive(Debug)]
pub enum Error {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json {
        path: PathBuf,
        line: Option<usize>,
        source: serde_json::Error,
    },
    Strings(client_strings::Error),
    MissingData {
        path: PathBuf,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Json {
                path,
                line: Some(line),
                source,
            } => write!(f, "{}:{line}: {source}", path.display()),
            Error::Json {
                path,
                line: None,
                source,
            } => write!(f, "{}: {source}", path.display()),
            Error::Strings(error) => write!(f, "client_strings.js: {error}"),
            Error::MissingData { path } => write!(
                f,
                "{} is missing; run `cargo data-sync` first",
                path.display()
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Everything the parser needs to turn item text into a structured item.
pub struct Data {
    game: Game,
    lang: String,
    strings: ClientStrings,
    items: Vec<BaseType>,
    stats: Vec<StatEntry>,
    items_by_name: HashMap<String, Vec<u32>>,
    items_by_ref: HashMap<String, Vec<u32>>,
    stats_by_match: HashMap<String, Vec<u32>>,
    stats_by_ref: HashMap<String, u32>,
    pseudo_by_ref: HashMap<String, u32>,
}

impl Data {
    /// Reads PoE 1 `items.ndjson`, `stats.ndjson` and `client_strings.js` from `<root>/poe1/<lang>/`
    /// (falling back to the legacy `<root>/<lang>/` layout).
    pub fn load(root: impl AsRef<Path>, lang: &str) -> Result<Self, Error> {
        Self::load_for(root, Game::Poe1, lang)
    }

    /// Reads `items.ndjson`, `stats.ndjson` and `client_strings.js` for `game` and `lang`.
    pub fn load_for(root: impl AsRef<Path>, game: Game, lang: &str) -> Result<Self, Error> {
        let root = root.as_ref();
        let dir = snapshot_dir(root, game, lang);
        let items_path = dir.join("items.ndjson");
        let stats_path = dir.join("stats.ndjson");
        let strings_path = dir.join("client_strings.js");

        for path in [&items_path, &stats_path, &strings_path] {
            if !path.exists() {
                return Err(Error::MissingData { path: path.clone() });
            }
        }

        let strings =
            client_strings::ClientStrings::parse(&read(&strings_path)?).map_err(Error::Strings)?;
        let items: Vec<BaseType> = read_ndjson::<BaseType>(&items_path)?
            .into_iter()
            // Exiled Exchange 2 ships a few nameless placeholder unique rows (`icon: "%NOT_FOUND%"`).
            .filter(|item| !item.name.is_empty() && !item.ref_name.is_empty())
            .collect();
        let stats: Vec<StatEntry> = read_ndjson(&stats_path)?;

        let items_cap = items.len();
        let stats_cap = stats.len();
        let mut data = Self {
            game,
            lang: lang.to_owned(),
            strings,
            items,
            stats,
            items_by_name: HashMap::with_capacity(items_cap),
            items_by_ref: HashMap::with_capacity(items_cap),
            stats_by_match: HashMap::with_capacity(stats_cap * 2),
            stats_by_ref: HashMap::with_capacity(stats_cap),
            pseudo_by_ref: HashMap::new(),
        };
        data.build_indexes();
        Ok(data)
    }

    fn build_indexes(&mut self) {
        for (index, item) in self.items.iter().enumerate() {
            let index = index as u32;
            push(
                &mut self.items_by_name,
                &name_key(&item.namespace, &item.name),
                index,
            );
            push(
                &mut self.items_by_ref,
                &name_key(&item.namespace, &item.ref_name),
                index,
            );
        }

        for (index, entry) in self.stats.iter().enumerate() {
            let index = index as u32;
            match entry {
                StatEntry::Stat(stat) => {
                    self.stats_by_ref.insert(stat.ref_name.clone(), index);
                    if !stat.filter_ids("pseudo").is_empty() {
                        self.pseudo_by_ref
                            .entry(stat.ref_name.clone())
                            .or_insert(index);
                    }
                    index_stat(&mut self.stats_by_match, stat, index);
                }
                StatEntry::Group(group) => {
                    for stat in &group.stats {
                        self.stats_by_ref.insert(stat.ref_name.clone(), index);
                        if !stat.filter_ids("pseudo").is_empty() {
                            self.pseudo_by_ref
                                .entry(stat.ref_name.clone())
                                .or_insert(index);
                        }
                    }
                    for stat in &group.stats {
                        index_stat(&mut self.stats_by_match, stat, index);
                    }
                }
            }
        }
    }

    pub fn game(&self) -> Game {
        self.game
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    pub fn strings(&self) -> &ClientStrings {
        &self.strings
    }

    pub fn items(&self) -> &[BaseType] {
        &self.items
    }

    pub fn stats(&self) -> &[StatEntry] {
        &self.stats
    }

    /// Base types whose translated name matches, in the order the game data lists them.
    pub fn item_by_name(&self, namespace: &str, name: &str) -> Vec<&BaseType> {
        self.lookup(&self.items_by_name, namespace, name)
    }

    /// Base types whose reference name matches.
    pub fn item_by_ref(&self, namespace: &str, name: &str) -> Vec<&BaseType> {
        self.lookup(&self.items_by_ref, namespace, name)
    }

    /// The records behind the ids stored under one key.
    ///
    /// The ids are NOT assumed to be a contiguous run: the upstream snapshot lists the same
    /// `(namespace, name)` in more than one place (`ko`, `cmn-Hant`), and a slice between the first
    /// and the last id then carries a thousand unrelated records. The order is the insertion order,
    /// which keeps the upstream ordering (the first variant wins until the parser picks another).
    fn lookup<'a>(
        &'a self,
        index: &HashMap<String, Vec<u32>>,
        namespace: &str,
        name: &str,
    ) -> Vec<&'a BaseType> {
        match index.get(&name_key(namespace, name)) {
            Some(ids) => ids.iter().map(|&id| &self.items[id as usize]).collect(),
            None => Vec::new(),
        }
    }

    /// The stats that can be printed as `matcher` (a line with numbers already replaced by `#`).
    ///
    /// Several records can share one printed line: the same stat listed twice for different trade
    /// filters, or a group that expects a value or an item category to tell the members apart.
    pub fn resolve(
        &self,
        matcher: &str,
        modifier_type: &str,
        category: Option<&str>,
        roll: Option<f64>,
    ) -> Option<ResolvedStat<'_>> {
        self.resolve_with(matcher, modifier_type, category, None, None, roll)
    }

    /// Like [`Data::resolve`], with optional item rarity and `refName` context used by PoE 2 stat
    /// group resolvers (`select` by rarity and `with-ref`).
    pub fn resolve_with(
        &self,
        matcher: &str,
        modifier_type: &str,
        category: Option<&str>,
        rarity: Option<&str>,
        ref_name: Option<&str>,
        roll: Option<f64>,
    ) -> Option<ResolvedStat<'_>> {
        for &line in self.stats_by_match.get(matcher.trim_end())? {
            let resolved = match &self.stats[line as usize] {
                StatEntry::Stat(stat) => self.resolve_single(stat, matcher, modifier_type),
                StatEntry::Group(group) => self.resolve_group(
                    group,
                    matcher,
                    modifier_type,
                    category,
                    rarity,
                    ref_name,
                    roll,
                ),
            };
            if resolved.is_some() {
                return resolved;
            }
        }
        None
    }

    fn resolve_single<'a>(
        &'a self,
        stat: &'a Stat,
        matcher: &str,
        modifier_type: &str,
    ) -> Option<ResolvedStat<'a>> {
        let found = find_matcher(stat, matcher)?;
        let trade = stat.trade.as_ref()?;
        if !trade.ids.contains_key(modifier_type) {
            return None;
        }
        Some(ResolvedStat {
            stat,
            matcher: found,
            trade: trade.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_group<'a>(
        &'a self,
        group: &'a StatGroup,
        matcher: &str,
        modifier_type: &str,
        category: Option<&str>,
        rarity: Option<&str>,
        ref_name: Option<&str>,
        roll: Option<f64>,
    ) -> Option<ResolvedStat<'a>> {
        // Members the trade site knows about for this kind of modifier. Keep the mapping mask so
        // `resolve.test` stays aligned with `on_trade` even when some members lack this modifier.
        let mapping: Vec<bool> = group
            .stats
            .iter()
            .map(|stat| {
                stat.trade
                    .as_ref()
                    .is_some_and(|trade| trade.ids.contains_key(modifier_type))
            })
            .collect();
        let on_trade: Vec<&Stat> = group
            .stats
            .iter()
            .zip(&mapping)
            .filter_map(|(stat, &keep)| keep.then_some(stat))
            .collect();

        let pick = |stat: &'a Stat, trade: Trade| {
            Some(ResolvedStat {
                stat,
                matcher: find_matcher(stat, matcher)?,
                trade,
            })
        };

        // For non-merge strategies, a single member with trade ids needs no further discrimination.
        if on_trade.len() == 1
            && !matches!(
                group.resolve,
                StatGroupResolver::PercentMerge { .. } | StatGroupResolver::FlagMerge { .. }
            )
        {
            let stat = on_trade[0];
            return pick(stat, trade_of(stat));
        }

        match &group.resolve {
            StatGroupResolver::Select { test } => {
                let tests: Vec<&Option<String>> = test
                    .iter()
                    .zip(&mapping)
                    .filter_map(|(entry, &keep)| keep.then_some(entry))
                    .collect();
                // An exact item-category match wins over rarity, which wins over `null` (any item).
                let index = tests
                    .iter()
                    .position(|expected| {
                        expected
                            .as_deref()
                            .is_some_and(|expected| category_matches(category, expected))
                    })
                    .or_else(|| {
                        rarity.and_then(|rarity| {
                            tests
                                .iter()
                                .position(|expected| expected.as_deref() == Some(rarity))
                        })
                    })
                    .or_else(|| tests.iter().position(|entry| entry.is_none()))?;
                let stat = *on_trade.get(index)?;
                pick(stat, trade_of(stat))
            }

            StatGroupResolver::Filter { test } => {
                let tests: Vec<&Option<String>> = test
                    .iter()
                    .zip(&mapping)
                    .filter_map(|(entry, &keep)| keep.then_some(entry))
                    .collect();
                let mut matches: Vec<bool> = tests
                    .iter()
                    .map(|expected| {
                        expected
                            .as_deref()
                            .is_some_and(|expected| category_matches(category, expected))
                    })
                    .collect();
                if !matches.iter().any(|&matched| matched) {
                    matches = tests.iter().map(|expected| expected.is_none()).collect();
                }
                for (stat, matched) in on_trade.into_iter().zip(matches) {
                    if matched && find_matcher(stat, matcher).is_some() {
                        return pick(stat, trade_of(stat));
                    }
                }
                None
            }

            StatGroupResolver::OnlyType { test } => {
                let tests: Vec<&Option<HashMap<String, String>>> = test
                    .iter()
                    .zip(&mapping)
                    .filter_map(|(entry, &keep)| keep.then_some(entry))
                    .collect();
                let index = tests
                    .iter()
                    .position(|expected| {
                        expected
                            .as_ref()
                            .and_then(|map| map.get(modifier_type))
                            .is_some_and(|expected| category_matches(category, expected))
                    })
                    .or_else(|| tests.iter().position(|entry| entry.is_none()))?;
                let stat = *on_trade.get(index)?;
                pick(stat, trade_of(stat))
            }

            StatGroupResolver::WithRef { test } => {
                let tests: Vec<&Option<String>> = test
                    .iter()
                    .zip(&mapping)
                    .filter_map(|(entry, &keep)| keep.then_some(entry))
                    .collect();
                let index = ref_name
                    .and_then(|ref_name| {
                        tests
                            .iter()
                            .position(|expected| expected.as_deref() == Some(ref_name))
                    })
                    .or_else(|| tests.iter().position(|entry| entry.is_none()))?;
                let stat = *on_trade.get(index)?;
                pick(stat, trade_of(stat))
            }

            StatGroupResolver::TrivialMerge => {
                let matching: Vec<&Stat> = on_trade
                    .into_iter()
                    .filter(|stat| find_matcher(stat, matcher).is_some())
                    .collect();
                let stat = *matching.first()?;
                let mut trade = trade_of(stat);
                for other in &matching {
                    if std::ptr::eq(*other, stat) {
                        continue;
                    }
                    if let Some(source) = other.trade.as_ref() {
                        merge_ids(&mut trade, source, "");
                    }
                }
                pick(stat, trade)
            }

            StatGroupResolver::PercentMerge { kind } => {
                let percent = member(group, kind, MergeKind::Percent)?;
                let found = find_matcher(percent, matcher);
                if found.is_some_and(|found| found.value == Some(100.0)) {
                    // "+100% to X" reads as the plain "X" flag stat.
                    let value = member(group, kind, MergeKind::Value)?;
                    let is_flag =
                        value.matchers.len() == 1 && !value.matchers[0].string.contains('#');
                    let mut trade = trade_of(percent);
                    if let Some(source) = value.trade.as_ref() {
                        merge_ids(
                            &mut trade,
                            source,
                            if is_flag {
                                "{empty_if_100}"
                            } else {
                                "{div_by_100}"
                            },
                        );
                    }
                    return pick(percent, trade);
                }
                let stat = on_trade
                    .iter()
                    .copied()
                    .find(|stat| find_matcher(stat, matcher).is_some())
                    .unwrap_or(percent);
                pick(stat, trade_of(stat))
            }

            StatGroupResolver::FlagMerge { kind } => {
                let value = member(group, kind, MergeKind::Value)?;
                let flag = member(group, kind, MergeKind::Flag)?;
                let flag_value = flag.matchers.first()?.value?;
                let mut trade = trade_of(value);
                if roll == Some(flag_value)
                    && let Some(source) = flag.trade.as_ref()
                {
                    merge_ids(&mut trade, source, "{empty}");
                }
                pick(value, trade)
            }
        }
    }

    pub fn stat_by_ref(&self, ref_name: &str) -> Option<&Stat> {
        let id = *self.stats_by_ref.get(ref_name)?;
        match &self.stats[id as usize] {
            StatEntry::Stat(stat) => Some(stat),
            StatEntry::Group(group) => group.stats.iter().find(|stat| stat.ref_name == ref_name),
        }
    }

    /// Looks up a stat that carries a `pseudo.*` trade id, preferring the first matching entry so
    /// later non-pseudo groups with the same `ref` (e.g. PoE 2's sanctum-only Movement Speed) do
    /// not shadow the pseudo id.
    pub fn pseudo_stat_by_ref(&self, ref_name: &str) -> Option<&Stat> {
        let trimmed = ref_name.trim_start_matches('+');
        let (key, id) = self
            .pseudo_by_ref
            .get_key_value(ref_name)
            .or_else(|| self.pseudo_by_ref.get_key_value(trimmed))?;
        match &self.stats[*id as usize] {
            StatEntry::Stat(stat) if !stat.filter_ids("pseudo").is_empty() => Some(stat),
            StatEntry::Group(group) => group
                .stats
                .iter()
                .find(|stat| stat.ref_name == *key && !stat.filter_ids("pseudo").is_empty()),
            _ => None,
        }
    }
}

/// Adds every printed form of one stat to the matcher index.
fn index_stat(index: &mut HashMap<String, Vec<u32>>, stat: &Stat, line: u32) {
    for matcher in &stat.matchers {
        let mut keys = vec![matcher.string.trim_end().to_owned()];
        if let Some(advanced) = &matcher.advanced {
            keys.push(advanced.trim_end().to_owned());
        }
        for key in keys {
            let ids = index.entry(key).or_default();
            // The same line is normally indexed once per stat, but `string` and `advanced` can
            // normalize to the same key.
            if ids.last() != Some(&line) {
                ids.push(line);
            }
        }
    }
}

/// The group member that plays the given role in a merge, e.g. the `percent` half of a
/// `percent-merge`.
fn member<'a>(group: &'a StatGroup, kind: &[MergeKind], wanted: MergeKind) -> Option<&'a Stat> {
    let index = kind.iter().position(|item| *item == wanted)?;
    group.stats.get(index)
}

/// The trade block of a stat, or an empty one for the handful of stats the trade site ignores.
fn trade_of(stat: &Stat) -> Trade {
    stat.trade.clone().unwrap_or_default()
}

/// Finds the matcher a printed line came from. Trailing whitespace is ignored because the game data
/// has a few matcher strings with a stray trailing space (`#% increased Rarity of Items found `).
fn find_matcher<'a>(stat: &'a Stat, printed: &str) -> Option<&'a Matcher> {
    let printed = printed.trim_end();
    stat.matchers.iter().find(|matcher| {
        matcher.string.trim_end() == printed
            || matcher
                .advanced
                .as_deref()
                .is_some_and(|advanced| advanced.trim_end() == printed)
    })
}

/// True when an item of `category` satisfies a group's `select` entry.
fn category_matches(category: Option<&str>, expected: &str) -> bool {
    let Some(category) = category else {
        return false;
    };
    match expected {
        "WEAPON" => WEAPON.contains(&category),
        "ARMOUR" => ARMOUR.contains(&category),
        "HEIST_EQUIPMENT" => HEIST_EQUIPMENT.contains(&category),
        other => other == category,
    }
}

/// Resolves `<root>/<game>/<lang>/`, falling back to legacy `<root>/<lang>/` for PoE 1.
pub fn snapshot_dir(root: &Path, game: Game, lang: &str) -> PathBuf {
    let nested = root.join(game.dir_name()).join(lang);
    if game == Game::Poe1 && !nested.join("items.ndjson").exists() {
        let legacy = root.join(lang);
        if legacy.join("items.ndjson").exists() {
            return legacy;
        }
    }
    nested
}

const WEAPON: [&str; 30] = [
    "Fishing Rod",
    "Bow",
    "Crossbow",
    "Wand",
    "One-Handed Axe",
    "One-Handed Mace",
    "One-Handed Sword",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Claw",
    "Dagger",
    "Rune Dagger",
    "Sceptre",
    "Two-Handed Axe",
    "Two-Handed Mace",
    "Two-Handed Sword",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "Staff",
    "Warstaff",
    "Spear",
    "Flail",
    "Talisman",
    "TrapTool",
    // Upstream also treats these as weapons; the trade site groups them the same way.
    "Trinket",
    "Heist Tool",
    "Heist Brooch",
    "Heist Cloak",
];

const ARMOUR: [&str; 10] = [
    "Body Armour",
    "Boots",
    "Gloves",
    "Helmet",
    "Shield",
    "TowerShield",
    "Targe",
    "CrestShield",
    "Buckler",
    "Focus",
];

const HEIST_EQUIPMENT: [&str; 4] = ["Heist Tool", "Heist Brooch", "Heist Gear", "Heist Cloak"];

/// Adds `source` ids to `dest` under the modifier types it does not have yet, honoring a prefix.
fn merge_ids(dest: &mut Trade, source: &Trade, prefix: &str) {
    for (modifier_type, ids) in &source.ids {
        let Some(id) = ids.first() else {
            continue;
        };
        let id = format!("{prefix}{id}");
        let entry = dest.ids.entry(modifier_type.clone()).or_default();
        if !entry.contains(&id) {
            entry.push(id);
        }
    }
}

/// Index key for a namespace and a name. `\u{1f}` cannot appear in either half.
fn name_key(namespace: &str, name: &str) -> String {
    let mut key = String::with_capacity(namespace.len() + name.len() + 1);
    key.push_str(namespace);
    key.push('\u{1f}');
    key.push_str(name);
    key
}

fn push(index: &mut HashMap<String, Vec<u32>>, key: &str, value: u32) {
    index.entry(key.to_owned()).or_default().push(value);
}

fn read(path: &Path) -> Result<String, Error> {
    std::fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })
}

fn read_ndjson<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, Error> {
    let text = read(path)?;
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value = serde_json::from_str(line).map_err(|source| Error::Json {
            path: path.to_owned(),
            line: Some(index + 1),
            source,
        })?;
        out.push(value);
    }
    Ok(out)
}

/// Bytes of the loaded data, for the status line.
pub fn memory_footprint(range: Range<usize>) -> usize {
    range.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANGUAGES: [&str; 4] = ["en", "ru", "ko", "cmn-Hant"];

    /// Loads the snapshot for `game` and `lang`, or `None` when it was never synced.
    ///
    /// A missing snapshot must not pass silently in CI: without the data every test below would be
    /// green while testing nothing. `PT_REQUIRE_DATA=1` (set by CI) turns the skip into a failure.
    fn data(game: Game, lang: &str) -> Option<Data> {
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        let dir = snapshot_dir(root, game, lang);
        if !dir.join("items.ndjson").exists() {
            if std::env::var_os("PT_REQUIRE_DATA").is_some() || std::env::var_os("CI").is_some() {
                panic!(
                    "the {game} game data for {lang} is missing under {}; run `cargo data-sync` \
                     (this is a failure because the tests would test nothing)",
                    root.display()
                );
            }
            // Locally the snapshot is gitignored; `cargo data-sync` fetches it.
            return None;
        }
        Some(Data::load_for(root, game, lang).expect("the snapshot loads"))
    }

    #[test]
    fn loads_the_real_snapshot() {
        let Some(data) = data(Game::Poe1, "en") else {
            return;
        };

        assert_eq!(data.game(), Game::Poe1);
        assert!(!data.items().is_empty());
        assert!(!data.stats().is_empty());
        assert_eq!(data.strings().text("RARITY_RARE").unwrap(), "Rare");

        let rings = data.item_by_name("ITEM", "Gold Ring");
        assert_eq!(rings.len(), 1, "Gold Ring is a single base type");
        assert_eq!(rings[0].category(), Some("Ring"));

        let life = data
            .resolve("# to maximum Life", "explicit", Some("Ring"), None)
            .expect("maximum Life is a known stat");
        assert_eq!(life.stat.ref_name, "+# to maximum Life");
        assert_eq!(
            life.trade.ids["explicit"],
            [String::from("explicit.stat_3299347043")]
        );

        // The same line resolves differently for a modifier type the stat is not on the site for.
        assert!(
            data.resolve("# to maximum Life", "veiled", Some("Ring"), None)
                .is_none()
        );

        // A group: the same printed line, resolved by module type.
        assert!(
            data.resolve(
                "#% chance to Avoid being Chilled during Effect",
                "explicit",
                None,
                None
            )
            .is_some()
        );
    }

    #[test]
    fn loads_poe2_snapshots_in_all_languages() {
        for lang in LANGUAGES {
            let Some(data) = data(Game::Poe2, lang) else {
                continue;
            };
            assert_eq!(data.game(), Game::Poe2);
            assert!(!data.items().is_empty(), "poe2/{lang} items is empty");
            assert!(!data.stats().is_empty(), "poe2/{lang} stats is empty");
            assert!(
                data.strings().text("RARITY_RARE").is_ok(),
                "poe2/{lang} missing RARITY_RARE"
            );
        }
    }

    /// Regression for the snapshot's broken contiguity assumption: `ko` and `cmn-Hant` list one
    /// name in two separate places, and the old slice-based index returned ~1.4k unrelated records
    /// (and tripped a `debug_assert` in debug builds). Every key must return exactly its own rows.
    #[test]
    fn every_name_lookup_returns_exactly_its_own_records() {
        for game in [Game::Poe1, Game::Poe2] {
            for lang in LANGUAGES {
                let Some(data) = data(game, lang) else {
                    continue;
                };

                let mut expected: HashMap<(String, String), usize> = HashMap::new();
                for item in data.items() {
                    *expected
                        .entry((item.namespace.clone(), item.name.clone()))
                        .or_default() += 1;
                }

                for ((namespace, name), count) in &expected {
                    let found = data.item_by_name(namespace, name);
                    assert_eq!(
                        found.len(),
                        *count,
                        "{game}/{lang}: {namespace}/{name} (by name)"
                    );
                    assert!(
                        found.iter().all(|base| base.name == *name),
                        "{game}/{lang}: {namespace}/{name} returned a different item"
                    );
                }

                let mut expected_refs: HashMap<(String, String), usize> = HashMap::new();
                for item in data.items() {
                    *expected_refs
                        .entry((item.namespace.clone(), item.ref_name.clone()))
                        .or_default() += 1;
                }

                for ((namespace, ref_name), count) in &expected_refs {
                    let found = data.item_by_ref(namespace, ref_name);
                    assert_eq!(
                        found.len(),
                        *count,
                        "{game}/{lang}: {namespace}/{ref_name} (by ref)"
                    );
                    assert!(
                        found.iter().all(|base| base.ref_name == *ref_name),
                        "{game}/{lang}: {namespace}/{ref_name} returned a different ref"
                    );
                }
            }
        }
    }

    #[test]
    fn supported_language_list_matches_snapshots() {
        for lang in ["en", "ru", "ko", "cmn-Hant"] {
            assert!(is_supported_language(lang), "{lang} should be supported");
        }
        for lang in ["de", "fr", "ja", "es", "pt", "th", "cmn-Hans"] {
            assert!(
                !is_supported_language(lang),
                "{lang} should not be supported"
            );
        }
    }

    #[test]
    fn pseudo_stat_by_ref_resolves_movement_speed_in_poe2() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        for lang in ["en", "ru"] {
            if !snapshot_dir(root, Game::Poe2, lang)
                .join("stats.ndjson")
                .exists()
            {
                continue;
            }
            let data = Data::load_for(root, Game::Poe2, lang).expect("poe2 snapshot loads");
            let ms = data
                .pseudo_stat_by_ref("#% increased Movement Speed")
                .expect("movement speed pseudo stat found");
            assert_eq!(
                ms.filter_ids("pseudo").first().map(String::as_str),
                Some("pseudo.pseudo_increased_movement_speed"),
                "lang={lang}"
            );
        }
    }
}
