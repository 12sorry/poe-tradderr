//! PoE 2 currency exchange rates and quotes from `poe.ninja`.
//!
//! Path of Exile 2 moved currency trading into the in-game exchange, so `/api/trade2/exchange`
//! returns empty results. `poe.ninja` publishes the live exchange overview per league as public
//! JSON:
//!
//! ```text
//! GET https://poe.ninja/poe2/api/economy/exchange/current/overview?league=<league>&type=<type>
//! ```
//!
//! Each response carries both `core.rates` (exalted/chaos per divine, used to pool mixed listing
//! currencies into one median) and `lines` + `items` (individual currency, fragment, rune, essence,
//! omen, and soul core values).

use std::collections::HashMap;

use pt_data::Game;
use pt_item::{Item, Rarity};
use serde::{Deserialize, Serialize};

/// Public `poe.ninja` origin.
pub const NINJA_BASE: &str = "https://poe.ninja";

/// PoE 2 core exchange rates for one league, expressed per one Divine Orb.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Poe2Rates {
    pub exalted_per_divine: f64,
    pub chaos_per_divine: f64,
}

impl Poe2Rates {
    pub fn is_valid(&self) -> bool {
        self.exalted_per_divine.is_finite() && self.exalted_per_divine > 0.0
    }

    /// Converts `amount` between `exalted`, `chaos`, and `divine`.
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        if !amount.is_finite() {
            return None;
        }
        if from == to {
            return Some(amount);
        }
        let divines = match from {
            "divine" => amount,
            "exalted" if self.exalted_per_divine.is_finite() && self.exalted_per_divine > 0.0 => {
                amount / self.exalted_per_divine
            }
            "chaos" if self.chaos_per_divine.is_finite() && self.chaos_per_divine > 0.0 => {
                amount / self.chaos_per_divine
            }
            _ => return None,
        };
        match to {
            "divine" => Some(divines),
            "exalted" if self.exalted_per_divine.is_finite() && self.exalted_per_divine > 0.0 => {
                Some(divines * self.exalted_per_divine)
            }
            "chaos" if self.chaos_per_divine.is_finite() && self.chaos_per_divine > 0.0 => {
                Some(divines * self.chaos_per_divine)
            }
            _ => None,
        }
    }

    /// Converts an `exalted`, `divine`, or `chaos` listing price into exalted orbs.
    pub fn to_exalted(&self, amount: f64, currency: &str) -> Option<f64> {
        if !self.is_valid() {
            return None;
        }
        self.convert(amount, currency, "exalted")
    }
}

/// One PoE 2 stackable item's live price quote from `poe.ninja`.
#[derive(Debug, Clone)]
pub struct NinjaQuote {
    pub id: String,
    pub name: String,
    pub category: String,
    pub league: String,
    pub divine: f64,
    pub exalted: f64,
    pub chaos: f64,
    pub volume_divine: f64,
    pub url: String,
}

/// Parsed `poe.ninja` PoE 2 exchange overview for one `(league, type)`.
#[derive(Debug, Clone)]
pub struct Poe2Overview {
    pub league: String,
    pub overview_type: String,
    pub rates: Poe2Rates,
    quotes_by_id: HashMap<String, NinjaQuote>,
    quotes_by_name: HashMap<String, NinjaQuote>,
}

impl Poe2Overview {
    /// Looks up a quote by `trade_tag` (preferred) or exact English `ref_name`.
    pub fn lookup(&self, trade_tag: Option<&str>, ref_name: &str) -> Option<&NinjaQuote> {
        if let Some(tag) = trade_tag
            && let Some(quote) = self.quotes_by_id.get(tag)
        {
            return Some(quote);
        }
        self.quotes_by_name.get(ref_name)
    }

    /// Converts `amount` between any currencies known to this `poe.ninja` overview (including
    /// `exalted`, `chaos`, `divine`, `annul`, `regal`, `alch`, `greater-exalted-orb`, etc.).
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        if !amount.is_finite() {
            return None;
        }
        let from_id = normalize_currency_id(from);
        let to_id = normalize_currency_id(to);
        if from_id == to_id {
            return Some(amount);
        }
        if let Some(converted) = self.rates.convert(amount, from_id, to_id) {
            return Some(converted);
        }
        let divines = if from_id == "divine" {
            amount
        } else if let Some(d) = self.rates.convert(amount, from_id, "divine") {
            d
        } else {
            let quote = self.quotes_by_id.get(from_id)?;
            if !quote.divine.is_finite() || quote.divine <= 0.0 {
                return None;
            }
            amount * quote.divine
        };
        if to_id == "divine" {
            return Some(divines);
        }
        if let Some(converted) = self.rates.convert(divines, "divine", to_id) {
            return Some(converted);
        }
        let target = self.quotes_by_id.get(to_id)?;
        if !target.divine.is_finite() || target.divine <= 0.0 {
            return None;
        }
        Some(divines / target.divine)
    }

    /// Parses the JSON body of `/poe2/api/economy/exchange/current/overview`.
    pub fn parse_json(
        league: &str,
        overview_type: &str,
        body: &str,
    ) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct RawOverview {
            #[serde(default)]
            core: RawCore,
            #[serde(default)]
            lines: Vec<RawLine>,
            #[serde(default)]
            items: Vec<RawItem>,
        }
        #[derive(Default, Deserialize)]
        struct RawCore {
            #[serde(default)]
            rates: HashMap<String, f64>,
            #[serde(default)]
            items: Vec<RawItem>,
        }
        #[derive(Deserialize)]
        struct RawLine {
            id: String,
            #[serde(rename = "primaryValue", default)]
            primary_value: f64,
            #[serde(rename = "volumePrimaryValue", default)]
            volume_primary_value: f64,
        }
        #[derive(Deserialize)]
        struct RawItem {
            id: String,
            name: String,
            #[serde(default)]
            category: String,
            #[serde(rename = "detailsId", default)]
            details_id: String,
        }

        let raw: RawOverview = serde_json::from_str(body)?;
        let exalted_per_divine = raw.core.rates.get("exalted").copied().unwrap_or(0.0);
        let chaos_per_divine = raw.core.rates.get("chaos").copied().unwrap_or(0.0);
        let rates = Poe2Rates {
            exalted_per_divine,
            chaos_per_divine,
        };

        let mut meta: HashMap<String, &RawItem> = HashMap::new();
        for item in raw.core.items.iter().chain(&raw.items) {
            meta.entry(item.id.clone()).or_insert(item);
        }

        let l_slug = league_slug(league);
        let mut quotes_by_id = HashMap::new();
        let mut quotes_by_name = HashMap::new();

        for line in raw.lines {
            let Some(item) = meta.get(&line.id) else {
                continue;
            };
            let exalted = if line.id == "exalted" {
                1.0
            } else {
                line.primary_value * rates.exalted_per_divine
            };
            let chaos = if line.id == "chaos" {
                1.0
            } else {
                line.primary_value * rates.chaos_per_divine
            };
            let cat_slug = category_slug(&item.category, overview_type);
            let url = format!(
                "{NINJA_BASE}/poe2/economy/{l_slug}/{cat_slug}/{}",
                item.details_id
            );
            let quote = NinjaQuote {
                id: line.id.clone(),
                name: item.name.clone(),
                category: item.category.clone(),
                league: league.to_owned(),
                divine: line.primary_value,
                exalted,
                chaos,
                volume_divine: line.volume_primary_value,
                url,
            };
            quotes_by_name.insert(quote.name.clone(), quote.clone());
            quotes_by_id.insert(quote.id.clone(), quote);
        }

        // `poe.ninja` lists the primary currency (`divine`) in `core.items` rather than `lines`;
        // synthesize its quote from `core.rates` so hovering a Divine Orb still resolves.
        if !quotes_by_id.contains_key("divine")
            && rates.is_valid()
            && let Some(item) = meta.get("divine")
        {
            let cat_slug = category_slug(&item.category, overview_type);
            let url = format!(
                "{NINJA_BASE}/poe2/economy/{l_slug}/{cat_slug}/{}",
                item.details_id
            );
            let quote = NinjaQuote {
                id: String::from("divine"),
                name: item.name.clone(),
                category: item.category.clone(),
                league: league.to_owned(),
                divine: 1.0,
                exalted: rates.exalted_per_divine,
                chaos: rates.chaos_per_divine,
                volume_divine: 0.0,
                url,
            };
            quotes_by_name.insert(quote.name.clone(), quote.clone());
            quotes_by_id.insert(quote.id.clone(), quote);
        }

        Ok(Self {
            league: league.to_owned(),
            overview_type: overview_type.to_owned(),
            rates,
            quotes_by_id,
            quotes_by_name,
        })
    }
}

/// Picks the `poe.ninja` PoE 2 exchange overview `type` for a stackable item, or `None` when the
/// item belongs to regular `trade2` search instead.
pub fn overview_type_for(item: &Item) -> Option<&'static str> {
    if item.game != Game::Poe2 {
        return None;
    }
    if matches!(
        item.rarity,
        Some(Rarity::Magic | Rarity::Rare | Rarity::Unique)
    ) {
        return None;
    }

    let category = item.category.as_deref().unwrap_or("");
    match category {
        "UncutSkillGem" => return Some("UncutGems"),
        "SoulCore" => return Some("Ultimatum"),
        "Idol" => return Some("Idols"),
        "Omen" => return Some("Ritual"),
        "Breachstone" => return Some("Breach"),
        "MapFragment" | "PinnacleKey" | "VaultKey" => return Some("Fragments"),
        "Currency" => {}
        _ if item.info.exchangeable
            || (item.info.trade_tag.is_some() && item.info.craftable.is_none()) => {}
        _ => return None,
    }

    let name = item.info.ref_name.as_str();
    Some(if name.contains("Essence") {
        "Essences"
    } else if name.contains("Rune") {
        "Runes"
    } else if name.contains("Distilled") || name.contains("Simulacrum") {
        "Delirium"
    } else if name.contains("Catalyst") || name.contains("Breach") {
        "Breach"
    } else if name.contains("Artifact") || name.contains("Coinage") {
        "Expedition"
    } else if name.contains("Soul Core") {
        "Ultimatum"
    } else if name.contains("Omen") {
        "Ritual"
    } else if name.contains("Abyssal") {
        "Abyss"
    } else if name.contains("Talisman") {
        "Talismans"
    } else {
        "Currency"
    })
}

fn normalize_currency_id(currency: &str) -> &str {
    match currency {
        "exalt" | "ex" => "exalted",
        "div" => "divine",
        "c" => "chaos",
        "alchemy" => "alch",
        other => other,
    }
}

/// Concise display label for verbose PoE 2 currency ids (matching EE2 `CONVERT_CURRENCY`).
pub fn short_currency_label(currency: &str) -> &str {
    match currency {
        "greater-orb-of-transmutation" => "G. transmute",
        "perfect-orb-of-transmutation" => "P. transmute",
        "greater-orb-of-augmentation" => "G. aug",
        "perfect-orb-of-augmentation" => "P. aug",
        "greater-chaos-orb" => "G. chaos",
        "perfect-chaos-orb" => "P. chaos",
        "greater-regal-orb" => "G. regal",
        "perfect-regal-orb" => "P. regal",
        "greater-exalted-orb" => "G. exalted",
        "perfect-exalted-orb" => "P. exalted",
        other => other,
    }
}

/// Matches the slug format returned by `/poe2/api/data/index-state`.
fn league_slug(league: &str) -> String {
    league
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}

fn category_slug(category: &str, fallback: &str) -> String {
    let source = if category.is_empty() {
        fallback
    } else {
        category
    };
    source
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pt_data::BaseType;
    use pt_item::Properties;

    const SAMPLE: &str = r#"{
        "core": {
            "items": [
                {"id": "divine", "name": "Divine Orb", "category": "Currency", "detailsId": "divine-orb"},
                {"id": "exalted", "name": "Exalted Orb", "category": "Currency", "detailsId": "exalted-orb"},
                {"id": "chaos", "name": "Chaos Orb", "category": "Currency", "detailsId": "chaos-orb"}
            ],
            "rates": {"exalted": 250.0, "chaos": 20.0}
        },
        "lines": [
            {"id": "alch", "primaryValue": 0.005, "volumePrimaryValue": 400.0},
            {"id": "exalted", "primaryValue": 0.004, "volumePrimaryValue": 10000.0},
            {"id": "chaos", "primaryValue": 0.05, "volumePrimaryValue": 5000.0}
        ],
        "items": [
            {"id": "alch", "name": "Orb of Alchemy", "category": "Currency", "detailsId": "orb-of-alchemy"},
            {"id": "exalted", "name": "Exalted Orb", "category": "Currency", "detailsId": "exalted-orb"},
            {"id": "chaos", "name": "Chaos Orb", "category": "Currency", "detailsId": "chaos-orb"}
        ]
    }"#;

    #[test]
    fn parses_poe2_overview_and_synthesizes_divine_quote() {
        let overview =
            Poe2Overview::parse_json("Conquerors of Wraeclast", "Currency", SAMPLE).unwrap();
        assert_eq!(overview.rates.exalted_per_divine, 250.0);
        assert_eq!(overview.rates.chaos_per_divine, 20.0);

        let alch = overview
            .lookup(Some("alch"), "Orb of Alchemy")
            .expect("alch found");
        assert!((alch.exalted - 1.25).abs() < 1e-6);
        assert!((alch.chaos - 0.1).abs() < 1e-6);
        assert_eq!(
            alch.url,
            "https://poe.ninja/poe2/economy/conquerorsofwraeclast/currency/orb-of-alchemy"
        );

        let divine = overview
            .lookup(Some("divine"), "Divine Orb")
            .expect("divine synthesized");
        assert_eq!(divine.divine, 1.0);
        assert_eq!(divine.exalted, 250.0);
        assert_eq!(divine.chaos, 20.0);

        let exalted = overview.lookup(None, "Exalted Orb").expect("by name");
        assert_eq!(exalted.exalted, 1.0);
    }

    #[test]
    fn converts_poe2_currencies_to_exalted() {
        let rates = Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 20.0,
        };
        assert_eq!(rates.to_exalted(5.0, "exalted"), Some(5.0));
        assert_eq!(rates.to_exalted(2.0, "divine"), Some(400.0));
        assert_eq!(rates.to_exalted(3.0, "chaos"), Some(30.0));
        assert_eq!(rates.to_exalted(1.0, "alch"), None);
    }

    #[test]
    fn converts_poe2_currencies_between_all_supported_pairs() {
        let rates = Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 20.0,
        };
        assert_eq!(rates.convert(5.0, "exalted", "exalted"), Some(5.0));
        assert!((rates.convert(100.0, "exalted", "divine").unwrap() - 0.5).abs() < 1e-9);
        assert!((rates.convert(100.0, "exalted", "chaos").unwrap() - 10.0).abs() < 1e-9);
        assert!((rates.convert(2.0, "divine", "chaos").unwrap() - 40.0).abs() < 1e-9);
        assert!((rates.convert(2.0, "divine", "exalted").unwrap() - 400.0).abs() < 1e-9);
        assert!((rates.convert(10.0, "chaos", "divine").unwrap() - 0.5).abs() < 1e-9);
        assert!((rates.convert(10.0, "chaos", "exalted").unwrap() - 100.0).abs() < 1e-9);
        assert_eq!(rates.convert(f64::NAN, "chaos", "exalted"), None);
        assert_eq!(rates.convert(1.0, "alch", "exalted"), None);
        assert_eq!(rates.convert(1.0, "exalted", "regal"), None);

        let no_chaos = Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 0.0,
        };
        assert_eq!(no_chaos.convert(1.0, "chaos", "exalted"), None);
        assert_eq!(no_chaos.convert(1.0, "exalted", "chaos"), None);
        assert_eq!(no_chaos.convert(1.0, "divine", "exalted"), Some(200.0));
    }

    fn dummy_item(game: Game, rarity: Option<Rarity>, category: &str, ref_name: &str) -> Item {
        Item {
            game,
            rarity,
            category: Some(category.to_owned()),
            name: ref_name.to_owned(),
            base_type: None,
            info: BaseType {
                name: ref_name.to_owned(),
                ref_name: ref_name.to_owned(),
                namespace: String::from("ITEM"),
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
            raw: String::new(),
        }
    }

    #[test]
    fn picks_overview_type_for_poe2_stackables_only() {
        assert_eq!(
            overview_type_for(&dummy_item(Game::Poe1, None, "Currency", "Chaos Orb")),
            None
        );
        assert_eq!(
            overview_type_for(&dummy_item(
                Game::Poe2,
                Some(Rarity::Rare),
                "Ring",
                "Gold Ring"
            )),
            None
        );
        assert_eq!(
            overview_type_for(&dummy_item(Game::Poe2, None, "Currency", "Divine Orb")),
            Some("Currency")
        );
        assert_eq!(
            overview_type_for(&dummy_item(Game::Poe2, None, "Currency", "Iron Rune")),
            Some("Runes")
        );
        assert_eq!(
            overview_type_for(&dummy_item(
                Game::Poe2,
                None,
                "Currency",
                "Essence of the Body"
            )),
            Some("Essences")
        );
        assert_eq!(
            overview_type_for(&dummy_item(Game::Poe2, None, "SoulCore", "Soul Core")),
            Some("Ultimatum")
        );
        assert_eq!(
            overview_type_for(&dummy_item(
                Game::Poe2,
                None,
                "UncutSkillGem",
                "Uncut Skill Gem (Level 19)"
            )),
            Some("UncutGems")
        );
        assert_eq!(
            overview_type_for(&dummy_item(Game::Poe2, None, "Omen", "Omen of Whittling")),
            Some("Ritual")
        );
    }

    #[test]
    fn overview_converts_secondary_currencies_and_shortens_labels() {
        let overview =
            Poe2Overview::parse_json("Conquerors of Wraeclast", "Currency", SAMPLE).unwrap();
        // alch is 0.005 div = 1.25 ex at 250 ex/div
        let ex = overview.convert(2.0, "alch", "exalted").unwrap();
        assert!((ex - 2.5).abs() < 1e-6);
        let div = overview.convert(250.0, "exalt", "div").unwrap();
        assert!((div - 1.0).abs() < 1e-6);
        assert_eq!(overview.convert(1.0, "unknown-orb", "exalted"), None);
        assert_eq!(short_currency_label("greater-exalted-orb"), "G. exalted");
        assert_eq!(short_currency_label("exalted"), "exalted");
    }
}
