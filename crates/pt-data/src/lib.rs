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

/// Base types, unique items, gems, areas — everything with a name the game can print.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BaseType {
    pub name: String,
    #[serde(rename = "refName")]
    pub ref_name: String,
    pub namespace: String,
    #[serde(default)]
    pub icon: String,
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

/// A stat the trade site knows about.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Stat {
    #[serde(rename = "ref")]
    pub ref_name: String,
    #[serde(default)]
    pub better: i32,
    #[serde(default)]
    pub matchers: Vec<Matcher>,
    #[serde(default)]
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
    #[serde(default)]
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
    /// Pick by item category; `null` means "any item".
    Select { test: Vec<Option<String>> },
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
    lang: String,
    strings: ClientStrings,
    items: Vec<BaseType>,
    stats: Vec<StatEntry>,
    items_by_name: HashMap<String, Vec<u32>>,
    items_by_ref: HashMap<String, Vec<u32>>,
    stats_by_match: HashMap<String, Vec<u32>>,
    stats_by_ref: HashMap<String, u32>,
}

impl Data {
    /// Reads `items.ndjson`, `stats.ndjson` and `client_strings.js` from `<root>/<lang>/`.
    pub fn load(root: impl AsRef<Path>, lang: &str) -> Result<Self, Error> {
        let dir = root.as_ref().join(lang);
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
        let items: Vec<BaseType> = read_ndjson(&items_path)?;
        let stats: Vec<StatEntry> = read_ndjson(&stats_path)?;

        let mut data = Self {
            lang: lang.to_owned(),
            strings,
            items,
            stats,
            items_by_name: HashMap::new(),
            items_by_ref: HashMap::new(),
            stats_by_match: HashMap::new(),
            stats_by_ref: HashMap::new(),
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
                    index_stat(&mut self.stats_by_match, stat, index);
                }
                StatEntry::Group(group) => {
                    for stat in &group.stats {
                        self.stats_by_ref.insert(stat.ref_name.clone(), index);
                    }
                    for stat in &group.stats {
                        index_stat(&mut self.stats_by_match, stat, index);
                    }
                }
            }
        }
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
        for &line in self.stats_by_match.get(matcher.trim_end())? {
            let resolved = match &self.stats[line as usize] {
                StatEntry::Stat(stat) => self.resolve_single(stat, matcher, modifier_type),
                StatEntry::Group(group) => {
                    self.resolve_group(group, matcher, modifier_type, category, roll)
                }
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

    fn resolve_group<'a>(
        &'a self,
        group: &'a StatGroup,
        matcher: &str,
        modifier_type: &str,
        category: Option<&str>,
        roll: Option<f64>,
    ) -> Option<ResolvedStat<'a>> {
        // Members the trade site knows about for this kind of modifier. A single candidate needs no
        // further discrimination.
        let candidates: Vec<&Stat> = group
            .stats
            .iter()
            .filter(|stat| {
                stat.trade
                    .as_ref()
                    .is_some_and(|trade| trade.ids.contains_key(modifier_type))
            })
            .collect();

        let pick = |stat: &'a Stat, trade: Trade| {
            Some(ResolvedStat {
                stat,
                matcher: find_matcher(stat, matcher)?,
                trade,
            })
        };

        match &group.resolve {
            StatGroupResolver::Select { test } => {
                // An exact item-category match wins over the `null` (any item) entry.
                let index = test
                    .iter()
                    .position(|expected| {
                        expected
                            .as_deref()
                            .is_some_and(|expected| category_matches(category, expected))
                    })
                    .or_else(|| test.iter().position(Option::is_none))?;
                let stat = group.stats.get(index)?;
                pick(stat, trade_of(stat))
            }

            StatGroupResolver::TrivialMerge => {
                let stat = *candidates.first()?;
                let mut trade = trade_of(stat);
                for other in &candidates {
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
                let stat = candidates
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

const WEAPON: [&str; 19] = [
    "Fishing Rod",
    "Bow",
    "Wand",
    "One-Handed Axe",
    "One-Handed Mace",
    "One-Handed Sword",
    "Claw",
    "Dagger",
    "Rune Dagger",
    "Sceptre",
    "Two-Handed Axe",
    "Two-Handed Mace",
    "Two-Handed Sword",
    "Staff",
    "Warstaff",
    // Upstream also treats these as weapons; the trade site groups them the same way.
    "Trinket",
    "Heist Tool",
    "Heist Brooch",
    "Heist Cloak",
];

const ARMOUR: [&str; 5] = ["Body Armour", "Boots", "Gloves", "Helmet", "Shield"];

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

    /// Loads the snapshot for `lang`, or `None` when it was never synced.
    ///
    /// A missing snapshot must not pass silently in CI: without the data every test below would be
    /// green while testing nothing. `PT_REQUIRE_DATA=1` (set by CI) turns the skip into a failure.
    fn data(lang: &str) -> Option<Data> {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");
        if !std::path::Path::new(root)
            .join(lang)
            .join("items.ndjson")
            .exists()
        {
            if std::env::var_os("PT_REQUIRE_DATA").is_some() || std::env::var_os("CI").is_some() {
                panic!(
                    "the game data for {lang} is missing under {root}; run `cargo data-sync` \
                     (this is a failure because the tests would test nothing)"
                );
            }
            // Locally the snapshot is gitignored; `cargo data-sync` fetches it.
            return None;
        }
        Some(Data::load(root, lang).expect("the snapshot loads"))
    }

    #[test]
    fn loads_the_real_snapshot() {
        let Some(data) = data("en") else { return };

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

    /// Regression for the snapshot's broken contiguity assumption: `ko` and `cmn-Hant` list one
    /// name in two separate places, and the old slice-based index returned ~1.4k unrelated records
    /// (and tripped a `debug_assert` in debug builds). Every key must return exactly its own rows.
    #[test]
    fn every_name_lookup_returns_exactly_its_own_records() {
        for lang in LANGUAGES {
            let Some(data) = data(lang) else { continue };

            let mut expected: HashMap<(String, String), usize> = HashMap::new();
            for item in data.items() {
                *expected
                    .entry((item.namespace.clone(), item.name.clone()))
                    .or_default() += 1;
            }

            for ((namespace, name), count) in &expected {
                let found = data.item_by_name(namespace, name);
                assert_eq!(found.len(), *count, "{lang}: {namespace}/{name} (by name)");
                assert!(
                    found.iter().all(|base| base.name == *name),
                    "{lang}: {namespace}/{name} returned a different item"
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
                    "{lang}: {namespace}/{ref_name} (by ref)"
                );
                assert!(
                    found.iter().all(|base| base.ref_name == *ref_name),
                    "{lang}: {namespace}/{ref_name} returned a different ref"
                );
            }
        }
    }
}
