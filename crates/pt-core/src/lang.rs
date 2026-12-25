//! The panel's own words, in the language the game client speaks.
//!
//! Item text is never translated: the game printed it, and the panel shows it as printed. What is
//! translated here is the panel's own chrome — headings, buttons, the state of a price check, how
//! old a listing is.
//!
//! Upstream ships `data/<lang>/app_i18n.json`, and its words win over the table below wherever the
//! panel uses the same key (`Refresh`, `min`, `widget.hide`, `item_category.ring`, …). That is also
//! what makes a client language without its own table (Korean, for example) read better than
//! English: the shared words are already translated, only the panel-specific ones fall back. The
//! table itself has English baked in because the snapshot is not committed, and a launch without
//! it must still draw a readable panel.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use pt_data::{Game, snapshot_dir};
use pt_item::Rarity;
use pt_trade::PropertyKind;

/// The languages the panel has a table for. Everything else uses [`Code::En`] plus whatever words
/// `app_i18n.json` provides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Code {
    En,
    Ru,
}

impl Code {
    fn of(tag: &str) -> Code {
        if tag.eq_ignore_ascii_case("ru") {
            Code::Ru
        } else {
            Code::En
        }
    }
}

/// One panel language: the compiled table plus the words upstream ships for it.
///
/// Cloning shares the word map, so a worker thread can own a language without copying it.
#[derive(Debug, Clone)]
pub struct Lang {
    code: Code,
    shared: Arc<HashMap<String, String>>,
}

/// `PT_LANG` pins the panel's language. Without it the panel follows the client language of the
/// last capture, which is also the language the item text is already in.
pub fn forced() -> Option<String> {
    std::env::var_os("PT_LANG")
        .map(|tag| tag.to_string_lossy().trim().to_owned())
        .filter(|tag| !tag.is_empty())
}

/// The panel language for `game` and `tag`, read from the snapshot once and kept for the run: a
/// price check happens every few seconds and re-reading the file each time would buy nothing.
/// Falls back to PoE 1 words for keys that are only present there.
pub fn cached_for(game: Game, tag: &str) -> Lang {
    static LANGS: OnceLock<Mutex<HashMap<(Game, String), Lang>>> = OnceLock::new();

    let cache = LANGS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (game, tag.to_owned());
    if let Some(lang) = cache.get(&key) {
        return lang.clone();
    }
    let lang = Lang::load_for(&crate::cache::data_root(), game, tag);
    cache.insert(key, lang.clone());
    lang
}

/// The language the panel is drawing in, for code that cannot be handed the panel (the tray icon
/// builds its menu from a DBus callback).
pub fn set_current(lang: Lang) {
    *current_cell()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = lang;
}

pub fn current() -> Lang {
    current_cell()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn current_cell() -> &'static Mutex<Lang> {
    static CURRENT: OnceLock<Mutex<Lang>> = OnceLock::new();
    CURRENT.get_or_init(|| Mutex::new(Lang::english()))
}

impl Lang {
    /// English, with no snapshot: the fallback for tests and for a launch that cannot read data.
    pub fn english() -> Lang {
        Lang::bare(Code::En)
    }

    /// Reads PoE 1 `app_i18n.json`; a missing or broken file only costs the shared words.
    #[cfg(test)]
    pub fn load(root: &Path, tag: &str) -> Lang {
        Lang::load_for(root, Game::Poe1, tag)
    }

    /// Reads `app_i18n.json` for `game` and `tag`, merging over PoE 1 shared words when loading
    /// PoE 2 so common UI terms keep working even if one file drops a key.
    pub fn load_for(root: &Path, game: Game, tag: &str) -> Lang {
        let mut shared = read_words(root, Game::Poe1, tag);
        if game == Game::Poe2 {
            shared.extend(read_words(root, Game::Poe2, tag));
        }
        Lang {
            code: Code::of(tag),
            shared: Arc::new(shared),
        }
    }

    fn bare(code: Code) -> Lang {
        Lang {
            code,
            shared: Arc::new(HashMap::new()),
        }
    }

    /// The word for `key`, in this language. An unknown key is returned as-is, which makes a
    /// missing table entry visible in the panel instead of printing an empty line.
    pub fn text(&self, key: &str) -> String {
        self.lookup(key).unwrap_or_else(|| key.to_owned())
    }

    /// The language the panel is speaking, for a cheap "did it change" check.
    pub fn code(&self) -> &'static str {
        match self.code {
            Code::En => "en",
            Code::Ru => "ru",
        }
    }

    fn lookup(&self, key: &str) -> Option<String> {
        self.shared
            .get(key)
            .cloned()
            .or_else(|| fallback(self.code, key).map(str::to_owned))
    }

    /// `key` with `{0}` replaced by `first`.
    pub fn f1(&self, key: &str, first: impl fmt::Display) -> String {
        self.text(key).replace("{0}", &first.to_string())
    }

    /// `key` with `{0}` and `{1}` replaced.
    pub fn f2(&self, key: &str, first: impl fmt::Display, second: impl fmt::Display) -> String {
        self.text(key)
            .replace("{0}", &first.to_string())
            .replace("{1}", &second.to_string())
    }

    /// `key` with `{0}`, `{1}` and `{2}` replaced.
    pub fn f3(
        &self,
        key: &str,
        first: impl fmt::Display,
        second: impl fmt::Display,
        third: impl fmt::Display,
    ) -> String {
        self.text(key)
            .replace("{0}", &first.to_string())
            .replace("{1}", &second.to_string())
            .replace("{2}", &third.to_string())
    }

    /// `key` with a count in `{0}`, in the plural form the language needs.
    pub fn count(&self, key: &str, n: u64) -> String {
        self.f1(&self.plural_key(key, n), n)
    }

    /// [`Lang::count`] with a second value for `{1}` (`{0} listings · {1}`).
    pub fn count_with(&self, key: &str, n: u64, extra: impl fmt::Display) -> String {
        self.f2(&self.plural_key(key, n), n, extra)
    }

    fn plural_key(&self, key: &str, n: u64) -> String {
        let form = match self.code {
            Code::Ru => match (n % 100, n % 10) {
                (11..=14, _) => "many",
                (_, 1) => "one",
                (_, 2..=4) => "few",
                _ => "many",
            },
            Code::En => {
                if n == 1 {
                    "one"
                } else {
                    "many"
                }
            }
        };
        format!("{key}.{form}")
    }

    /// "just now", "12 min ago", "2 d ago"; empty when the site did not date the listing.
    pub fn age(&self, seconds: Option<i64>) -> String {
        match seconds {
            None => String::new(),
            Some(seconds) if seconds < 60 => self.text("pt.age_now"),
            Some(seconds) if seconds < 3_600 => self.f1("pt.age_minutes", seconds / 60),
            Some(seconds) if seconds < 86_400 => self.f1("pt.age_hours", seconds / 3_600),
            Some(seconds) => self.f1("pt.age_days", seconds / 86_400),
        }
    }

    /// The trade category (`Ring`, `Two-Handed Sword`, …) in this language, via upstream's
    /// `item_category` words. A category the file does not name stays English rather than turning
    /// into a key.
    pub fn category(&self, english: &str) -> String {
        if let Some((_, suffix)) = CATEGORIES.iter().find(|(label, _)| *label == english) {
            return self
                .lookup(&format!("item_category.{suffix}"))
                .unwrap_or_else(|| english.to_owned());
        }
        match english {
            "Currency" => self.text("pt.category.currency"),
            "Divination Card" => self.text("pt.category.divination_card"),
            "Gem" => self.text("pt.category.gem"),
            "Captured Beast" => self.text("pt.category.captured_beast"),
            "Metamorph Sample" => self.text("pt.category.metamorph"),
            _ => english.to_owned(),
        }
    }

    /// The subtitle under the item name: "Rare Ring", or "Кольцо · редкий".
    ///
    /// The pattern differs per language because Russian cannot agree an adjective with every
    /// category without a gender table; a tag pair reads correctly for all of them.
    pub fn category_hint(&self, rarity: Option<Rarity>, category: Option<&str>) -> String {
        let category = match category {
            Some(category) => self.category(category),
            None => self.text("pt.category.item"),
        };
        match rarity {
            Some(rarity) => {
                let rarity = match rarity {
                    Rarity::Normal => self.text("pt.rarity.normal"),
                    Rarity::Magic => self.text("pt.rarity.magic"),
                    Rarity::Rare => self.text("pt.rarity.rare"),
                    Rarity::Unique => self.text("pt.rarity.unique"),
                };
                self.f2("pt.category_hint", rarity, category)
            }
            None => category,
        }
    }

    /// A property row's label, e.g. "armour" ("броня").
    pub fn property(&self, kind: PropertyKind) -> String {
        self.text(property_key(kind))
    }

    /// The chip abbreviation for a property, e.g. "ES" ("ЭЩ").
    pub fn property_short(&self, kind: PropertyKind) -> String {
        self.text(property_short_key(kind))
    }
}

fn property_key(kind: PropertyKind) -> &'static str {
    match kind {
        PropertyKind::Armour => "pt.prop.armour",
        PropertyKind::Evasion => "pt.prop.evasion",
        PropertyKind::EnergyShield => "pt.prop.energy_shield",
        PropertyKind::Ward => "pt.prop.ward",
        PropertyKind::Block => "pt.prop.block",
        PropertyKind::TotalDps => "pt.prop.total_dps",
        PropertyKind::PhysicalDps => "pt.prop.physical_dps",
        PropertyKind::ElementalDps => "pt.prop.elemental_dps",
        PropertyKind::AttackSpeed => "pt.prop.attack_speed",
        PropertyKind::CriticalChance => "pt.prop.critical_chance",
        PropertyKind::Spirit => "pt.prop.spirit",
        PropertyKind::ReloadTime => "pt.prop.reload_time",
        PropertyKind::RuneSockets => "pt.prop.rune_sockets",
        PropertyKind::WaystoneTier => "pt.prop.waystone_tier",
        PropertyKind::ItemLevel => "pt.prop.item_level",
        PropertyKind::Quality => "pt.prop.quality",
    }
}

fn property_short_key(kind: PropertyKind) -> &'static str {
    match kind {
        PropertyKind::Armour => "pt.prop.short.armour",
        PropertyKind::Evasion => "pt.prop.short.evasion",
        PropertyKind::EnergyShield => "pt.prop.short.energy_shield",
        PropertyKind::Ward => "pt.prop.short.ward",
        PropertyKind::Block => "pt.prop.short.block",
        PropertyKind::TotalDps => "pt.prop.short.total_dps",
        PropertyKind::PhysicalDps => "pt.prop.short.physical_dps",
        PropertyKind::ElementalDps => "pt.prop.short.elemental_dps",
        PropertyKind::AttackSpeed => "pt.prop.short.attack_speed",
        PropertyKind::CriticalChance => "pt.prop.short.critical_chance",
        PropertyKind::Spirit => "pt.prop.short.spirit",
        PropertyKind::ReloadTime => "pt.prop.short.reload_time",
        PropertyKind::RuneSockets => "pt.prop.short.rune_sockets",
        PropertyKind::WaystoneTier => "pt.prop.short.waystone_tier",
        PropertyKind::ItemLevel => "pt.prop.short.item_level",
        PropertyKind::Quality => "pt.prop.short.quality",
    }
}

/// Trade category labels as the item data prints them, and the `item_category` key upstream files
/// the translation under.
const CATEGORIES: &[(&str, &str)] = &[
    ("Map", "map"),
    ("Abyss Jewel", "jewel_abyss"),
    ("Amulet", "accessory_amulet"),
    ("Belt", "accessory_belt"),
    ("Body Armour", "armour_chest"),
    ("Boots", "armour_boots"),
    ("Bow", "weapon_bow"),
    ("Claw", "weapon_claw"),
    ("Dagger", "weapon_dagger"),
    ("Fishing Rod", "weapon_rod"),
    ("Flask", "flask"),
    ("Gloves", "armour_gloves"),
    ("Helmet", "armour_helmet"),
    ("Jewel", "jewel"),
    ("One-Handed Axe", "weapon_oneaxe"),
    ("One-Handed Mace", "weapon_onemace"),
    ("One-Handed Sword", "weapon_onesword"),
    ("Quiver", "armour_quiver"),
    ("Ring", "accessory_ring"),
    ("Rune Dagger", "weapon_runedagger"),
    ("Sceptre", "weapon_sceptre"),
    ("Shield", "armour_shield"),
    ("Staff", "weapon_staff"),
    ("Two-Handed Axe", "weapon_twoaxe"),
    ("Two-Handed Mace", "weapon_twomace"),
    ("Two-Handed Sword", "weapon_twosword"),
    ("Wand", "weapon_wand"),
    ("Warstaff", "weapon_warstaff"),
    ("Cluster Jewel", "jewel_cluster"),
    ("Heist Blueprint", "heistmission_blueprint"),
    ("Heist Contract", "heistmission_contract"),
    ("Heist Tool", "heistequipment_heisttool"),
    ("Heist Brooch", "heistequipment_heistreward"),
    ("Heist Gear", "heistequipment_heistweapon"),
    ("Heist Cloak", "heistequipment_heistutility"),
    ("Trinket", "accessory_trinket"),
    ("Sanctum Relic", "sanctum_relic"),
    ("Tincture", "tincture"),
    ("Charm", "azmeri_charm"),
    ("Idol", "idol"),
    ("Graft", "graft"),
    ("Chart", "chart"),
    ("Upper Limb Viscera", "viscera_arm"),
    ("Lower Limb Viscera", "viscera_leg"),
    ("Head Viscera", "viscera_head"),
    ("Torso Viscera", "viscera_body"),
    ("Crossbow", "weapon_crossbow"),
    ("Focus", "armour_focus"),
    ("Buckler", "armour_buckler"),
    ("Spear", "weapon_spear"),
    ("Flail", "weapon_flail"),
    ("Talisman", "weapon_talisman"),
    ("TowerShield", "armour_towershield"),
    ("Targe", "armour_targe"),
    ("CrestShield", "armour_crestshield"),
    ("Active Skill Gem", "gem_activegem"),
    ("Support Skill Gem", "gem_supportgem"),
    ("MetaSkillGem", "gem_metagem"),
    ("Tablet", "map_tablet"),
    ("MapFragment", "map_fragment"),
    ("Waystone", "map_waystone"),
    ("One Hand Axe", "weapon_oneaxe"),
    ("One Hand Mace", "weapon_onemace"),
    ("One Hand Sword", "weapon_onesword"),
    ("Two Hand Axe", "weapon_twoaxe"),
    ("Two Hand Mace", "weapon_twomace"),
    ("Two Hand Sword", "weapon_twosword"),
];

/// Flattens `app_i18n.json` into `section.key` entries, the way upstream names its strings.
fn read_words(root: &Path, game: Game, tag: &str) -> HashMap<String, String> {
    let path = snapshot_dir(root, game, tag).join("app_i18n.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                %error,
                path = %path.display(),
                "app_i18n.json is not valid JSON; the panel uses its own words"
            );
            return HashMap::new();
        }
    };
    let mut words = HashMap::new();
    flatten(&value, "", &mut words);
    words
}

fn flatten(value: &serde_json::Value, prefix: &str, out: &mut HashMap<String, String>) {
    let serde_json::Value::Object(map) = value else {
        return;
    };
    for (key, value) in map {
        let key = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            serde_json::Value::String(text) => {
                out.insert(key, text.clone());
            }
            serde_json::Value::Object(_) => flatten(value, &key, out),
            _ => {}
        }
    }
}

fn fallback(code: Code, key: &str) -> Option<&'static str> {
    table(code)
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, text)| *text)
}

fn table(code: Code) -> &'static [(&'static str, &'static str)] {
    match code {
        Code::En => EN,
        Code::Ru => RU,
    }
}

/// The panel's words, with upstream's keys where the panel shares one.
///
/// `pt.` is the panel's own namespace; the bare keys (`Refresh`, `min`, `widget.edit`, …) are read
/// from `app_i18n.json` and only stand here as the fallback for a missing snapshot.
const EN: &[(&str, &str)] = &[
    ("Refresh", "Refresh"),
    ("Retry", "Retry"),
    ("min", "min"),
    ("max", "max"),
    ("widget.hide", "hide"),
    ("widget.edit", "edit"),
    ("app.quit", "Quit"),
    ("pt.no_item", "No item captured"),
    ("pt.unreadable", "Unreadable item"),
    (
        "pt.unreadable_hint",
        "the copied text is not an item the parser knows",
    ),
    ("pt.no_window", "Path of Exile window not found"),
    ("pt.hover_hint", "hover an item in the game and press {0}"),
    ("pt.category_hint", "{0} {1}"),
    ("pt.category.item", "Item"),
    ("pt.category.currency", "Currency"),
    ("pt.category.divination_card", "Divination Card"),
    ("pt.category.gem", "Gem"),
    ("pt.category.captured_beast", "Captured Beast"),
    ("pt.category.metamorph", "Metamorph Sample"),
    ("pt.rarity.normal", "Normal"),
    ("pt.rarity.magic", "Magic"),
    ("pt.rarity.rare", "Rare"),
    ("pt.rarity.unique", "Unique"),
    ("pt.searching", "Searching the trade site…"),
    ("pt.loading_prices", "{0} found · loading prices…"),
    ("pt.not_searched", "Not searched yet"),
    ("pt.search_failed", "Search failed"),
    ("pt.no_price", "No price"),
    ("pt.no_offers", "No offers"),
    ("pt.nothing_matched", "nothing matched on the exchange"),
    ("pt.updating", "updating"),
    ("pt.or", "or"),
    ("pt.per", "per {0}"),
    ("pt.offers.one", "{0} offer"),
    ("pt.offers.few", "{0} offers"),
    ("pt.offers.many", "{0} offers"),
    ("pt.listings.one", "{0} listing · {1}"),
    ("pt.listings.few", "{0} listings · {1}"),
    ("pt.listings.many", "{0} listings · {1}"),
    ("pt.median_divine", "~{0} {1} median ({2} divine)"),
    ("pt.median_chaos", "~{0} chaos median"),
    ("pt.median_chaos_divine", "~{0} chaos median ({1} divine)"),
    ("pt.median_exalted", "~{0} exalted median"),
    (
        "pt.median_exalted_divine",
        "~{0} exalted median ({1} divine)",
    ),
    ("pt.currency.any", "Any"),
    ("pt.currency.chaos_divine", "Chaos/Div"),
    ("pt.currency.exalted_divine", "Ex/Div"),
    ("pt.currency.chaos", "Chaos"),
    ("pt.currency.exalted", "Exalted"),
    ("pt.currency.divine", "Divine"),
    ("pt.ninja_footer", "poe.ninja · {0}"),
    ("pt.ninja_volume", "24h vol {0} div"),
    ("pt.median", "~{0} {1} median"),
    ("pt.cheapest", "Cheapest listings"),
    ("pt.nothing_matches", "Nothing matches these filters"),
    ("pt.widen_hint", "Switch a filter off or widen a bound"),
    ("pt.widen", "Widen bounds 20%"),
    ("pt.best_offers", "Best offers"),
    ("pt.no_exchange", "No exchange offers"),
    ("pt.try_refresh", "Try Refresh in a moment"),
    ("pt.paying", "paying {0}"),
    ("pt.stock", "stock {0}"),
    ("pt.age_now", "just now"),
    ("pt.age_minutes", "{0} min ago"),
    ("pt.age_hours", "{0} h ago"),
    ("pt.age_days", "{0} d ago"),
    ("pt.filters", "Filters"),
    ("pt.filters_clear", "clear"),
    ("pt.filters_auto", "auto"),
    ("pt.active", "{0} active"),
    ("pt.no_filters", "No filters are switched on"),
    ("pt.not_searchable", "not searchable on the trade site"),
    ("pt.capture", "Capture  {0}"),
    ("pt.capturing", "Capturing…"),
    ("pt.open_browser", "Open in browser"),
    ("pt.open_browser_short", "Trade ↗"),
    ("pt.copy_text", "Copy text"),
    ("pt.copy_short", "Copy"),
    ("pt.try_again", "Try again"),
    (
        "pt.nothing_copied",
        "nothing was copied: hover an item in the game, then try again",
    ),
    (
        "pt.borderless",
        "the game has to run borderless for the overlay to sit on top",
    ),
    ("pt.copied", "Item text copied"),
    (
        "pt.rate_limited_wait",
        "Rate limited by the trade site: waiting {0} s, then one retry",
    ),
    ("pt.pacing_wait", "Rate limit pacing: waiting {0} s…"),
    ("pt.instant_buyout", "Instant buyout"),
    ("pt.category", "Category"),
    ("pt.exact_base", "Exact base"),
    ("pt.price_fix_hint", "min {0} · possible price-fix"),
    ("pt.sellers.one", "{0} seller"),
    ("pt.sellers.few", "{0} sellers"),
    ("pt.sellers.many", "{0} sellers"),
    ("pt.age_filter.any", "Any age"),
    ("pt.age_filter.1hour", "≤ 1h"),
    ("pt.age_filter.3hours", "≤ 3h"),
    ("pt.age_filter.12hours", "≤ 12h"),
    ("pt.age_filter.1day", "≤ 1d"),
    ("pt.age_filter.3days", "≤ 3d"),
    ("pt.age_filter.1week", "≤ 1w"),
    ("pt.age_filter.2weeks", "≤ 2w"),
    ("pt.age_filter.1month", "≤ 1mo"),
    ("pt.age_filter.2months", "≤ 2mo"),
    ("pt.opened", "Opened the trade site in the browser"),
    ("pt.open_failed", "Cannot open a browser: {0}"),
    ("pt.not_a_number", "{0} is not a number: {1}"),
    (
        "pt.hint",
        "Esc  hide  ·  {0}  quick  ·  {1}  pin  ·  {2}  settings",
    ),
    ("pt.settings", "Settings"),
    ("pt.settings.section_hotkeys", "Hotkeys"),
    ("pt.settings.hotkey", "Price check (hold)"),
    ("pt.settings.lock_hotkey", "Price check (pin)"),
    ("pt.settings.settings_hotkey", "Open settings"),
    ("pt.settings.record", "Rec"),
    ("pt.settings.press_key", "Press…"),
    ("pt.settings.section_general", "Language & Leagues"),
    ("pt.settings.language", "Interface language"),
    ("pt.settings.auto", "Auto"),
    ("pt.settings.poe1_league", "PoE 1 league"),
    ("pt.settings.poe2_league", "PoE 2 league"),
    ("pt.settings.league_placeholder", "Auto (current league)"),
    ("pt.settings.section_trade", "Trade & Capture"),
    ("pt.settings.copy_mode", "Copy mode"),
    ("pt.settings.copy_advanced", "Advanced (Ctrl+Alt+C)"),
    ("pt.settings.copy_plain", "Plain (Ctrl+C)"),
    ("pt.settings.poe2_buyout", "PoE 2 default"),
    ("pt.settings.poe1_currency", "PoE 1 currency"),
    ("pt.settings.poe2_currency", "PoE 2 currency"),
    ("pt.settings.buyout_all", "All online"),
    ("pt.settings.buyout_instant", "Instant buyout"),
    ("pt.settings.listing_age", "Default listing age"),
    ("pt.settings.poesessid", "POESESSID"),
    ("pt.settings.poesessid_placeholder", "Optional"),
    ("pt.settings.section_panel", "Panel & Clipboard"),
    ("pt.settings.anchor", "Panel side"),
    ("pt.settings.anchor_inventory", "Inventory"),
    ("pt.settings.anchor_left", "Left"),
    ("pt.settings.anchor_right", "Right"),
    ("pt.settings.output", "Monitor"),
    ("pt.settings.output_placeholder", "Active monitor"),
    ("pt.settings.scale", "UI scale"),
    ("pt.scale_changed", "UI scale: {0}%"),
    (
        "pt.settings.restore_clipboard",
        "Restore clipboard after capture",
    ),
    ("pt.settings.save", "Save"),
    ("pt.settings.reset", "Reset"),
    ("pt.settings.cancel", "Cancel"),
    ("pt.settings.saved", "Settings saved"),
    ("pt.settings.save_failed", "Could not save settings: {0}"),
    (
        "pt.settings.duplicate_hotkeys",
        "All hotkeys must be different",
    ),
    (
        "pt.settings.env_lang_note",
        "PT_LANG overrides this setting",
    ),
    ("pt.show_panel", "Show panel"),
    ("pt.hide_panel", "Hide panel"),
    ("pt.reload_config", "Reload config"),
    ("pt.config_reloaded", "Config reloaded"),
    ("pt.hotkey_error", "Global hotkey ({0}) unavailable: {1}"),
    (
        "pt.unsupported_language",
        "Client language \"{0}\" is not supported yet (supported: {1})",
    ),
    ("pt.tray_waiting", "Waiting for game…"),
    ("pt.tray_connected", "Connected · {0}"),
    ("pt.tray_hotkey_error", "Hotkey error — open panel"),
    ("pt.rate_limited_in", "Rate limited: try again in {0} s"),
    (
        "pt.rate_limited",
        "Rate limited: wait a minute before trying again",
    ),
    ("pt.api_error", "The trade site answered {0}: {1}"),
    ("pt.prop.armour", "armour"),
    ("pt.prop.evasion", "evasion"),
    ("pt.prop.energy_shield", "energy shield"),
    ("pt.prop.ward", "ward"),
    ("pt.prop.block", "block"),
    ("pt.prop.total_dps", "total dps"),
    ("pt.prop.physical_dps", "physical dps"),
    ("pt.prop.elemental_dps", "elemental dps"),
    ("pt.prop.attack_speed", "attack speed"),
    ("pt.prop.critical_chance", "crit chance"),
    ("pt.prop.spirit", "spirit"),
    ("pt.prop.reload_time", "reload time"),
    ("pt.prop.rune_sockets", "rune sockets"),
    ("pt.prop.waystone_tier", "waystone tier"),
    ("pt.prop.item_level", "item level"),
    ("pt.prop.quality", "quality"),
    ("pt.corrupted_filter.any", "Corrupt: any"),
    ("pt.corrupted_filter.uncorrupted", "Uncorrupted"),
    ("pt.corrupted_filter.corrupted", "Corrupted"),
    ("pt.sanctified_filter.sanctified", "Sanctified"),
    ("pt.sanctified_filter.any", "Sanct.: any"),
    ("pt.sanctified_filter.unsanctified", "Unsanctified"),
    ("pt.mod_tag.pseudo", "PSEUDO"),
    ("pt.mod_tag.implicit", "IMP"),
    ("pt.mod_tag.fractured", "FRAC"),
    ("pt.mod_tag.desecrated", "DESEC"),
    ("pt.mod_tag.crafted", "CRAFT"),
    ("pt.mod_tag.rune", "RUNE"),
    ("pt.mod_tag.enchant", "ENCH"),
    ("pt.mod_tag.scourge", "SCOURGE"),
    ("pt.mod_tag.prefix", "P"),
    ("pt.mod_tag.suffix", "S"),
    ("pt.badge.affixes", "P{0} · S{1}"),
    ("pt.listing_corrupted", "corrupted"),
    ("pt.badge.corrupted", "Corrupted"),
    ("pt.badge.twice_corrupted", "2× Corrupted"),
    ("pt.badge.sanctified", "Sanctified"),
    ("pt.badge.mirrored", "Mirrored"),
    ("pt.badge.fractured", "Fractured"),
    ("pt.badge.split", "Split"),
    ("pt.badge.synthesised", "Synthesised"),
    ("pt.badge.unidentified", "Unidentified"),
    ("pt.badge.level", "Lv {0}"),
    ("pt.badge.quality", "Q{0}%"),
    ("pt.badge.ilvl", "ilvl {0}"),
    ("pt.badge.sockets", "{0}S"),
    ("pt.badge.tier", "T{0}"),
    ("pt.badge.charms", "Charms {0}"),
    ("pt.badge.armour", "AR {0}"),
    ("pt.badge.evasion", "EV {0}"),
    ("pt.badge.es", "ES {0}"),
    ("pt.badge.ward", "Ward {0}"),
    ("pt.badge.block", "Block {0}%"),
    ("pt.badge.spirit", "Spirit {0}"),
    ("pt.badge.dps", "DPS {0}"),
    ("pt.badge.pdps", "pDPS {0}"),
    ("pt.badge.edps", "eDPS {0}"),
    ("pt.badge.aps", "APS {0}"),
    ("pt.badge.crit", "Crit {0}%"),
    ("pt.prop.short.armour", "Armour"),
    ("pt.prop.short.evasion", "Evasion"),
    ("pt.prop.short.energy_shield", "ES"),
    ("pt.prop.short.ward", "Ward"),
    ("pt.prop.short.block", "Block"),
    ("pt.prop.short.total_dps", "DPS"),
    ("pt.prop.short.physical_dps", "pDPS"),
    ("pt.prop.short.elemental_dps", "eDPS"),
    ("pt.prop.short.attack_speed", "APS"),
    ("pt.prop.short.critical_chance", "Crit"),
    ("pt.prop.short.spirit", "Spirit"),
    ("pt.prop.short.reload_time", "Reload"),
    ("pt.prop.short.rune_sockets", "Sockets"),
    ("pt.prop.short.waystone_tier", "Tier"),
    ("pt.prop.short.item_level", "ilvl"),
    ("pt.prop.short.quality", "Quality"),
];

const RU: &[(&str, &str)] = &[
    ("Refresh", "Обновить"),
    ("Retry", "Повторить"),
    ("min", "мин"),
    ("max", "макс"),
    ("widget.hide", "скрыть"),
    ("widget.edit", "редактировать"),
    ("app.quit", "Выход"),
    ("pt.no_item", "Предмет не захвачен"),
    ("pt.unreadable", "Предмет не распознан"),
    (
        "pt.unreadable_hint",
        "скопированный текст не похож на предмет",
    ),
    ("pt.no_window", "Окно Path of Exile не найдено"),
    (
        "pt.hover_hint",
        "наведите курсор на предмет в игре и нажмите {0}",
    ),
    ("pt.category_hint", "{1} · {0}"),
    ("pt.category.item", "Предмет"),
    ("pt.category.currency", "Валюта"),
    ("pt.category.divination_card", "Гадальная карта"),
    ("pt.category.gem", "Камень умения"),
    ("pt.category.captured_beast", "Пойманный зверь"),
    ("pt.category.metamorph", "Образец Метаморфа"),
    ("pt.rarity.normal", "обычный"),
    ("pt.rarity.magic", "волшебный"),
    ("pt.rarity.rare", "редкий"),
    ("pt.rarity.unique", "уникальный"),
    ("pt.searching", "Ищу на торговой площадке…"),
    ("pt.loading_prices", "Найдено: {0} · загружаю цены…"),
    ("pt.not_searched", "Ещё не искали"),
    ("pt.search_failed", "Поиск не удался"),
    ("pt.no_price", "Нет цены"),
    ("pt.no_offers", "Нет предложений"),
    ("pt.nothing_matched", "на обмене ничего не нашлось"),
    ("pt.updating", "обновляю"),
    ("pt.or", "или"),
    ("pt.per", "за {0}"),
    ("pt.offers.one", "{0} предложение"),
    ("pt.offers.few", "{0} предложения"),
    ("pt.offers.many", "{0} предложений"),
    ("pt.listings.one", "{0} объявление · {1}"),
    ("pt.listings.few", "{0} объявления · {1}"),
    ("pt.listings.many", "{0} объявлений · {1}"),
    ("pt.median_divine", "медиана ~{0} {1} ({2} divine)"),
    ("pt.median_chaos", "медиана ~{0} chaos"),
    ("pt.median_chaos_divine", "медиана ~{0} chaos ({1} divine)"),
    ("pt.median_exalted", "медиана ~{0} exalted"),
    (
        "pt.median_exalted_divine",
        "медиана ~{0} exalted ({1} divine)",
    ),
    ("pt.currency.any", "Любая"),
    ("pt.currency.chaos_divine", "Chaos/Div"),
    ("pt.currency.exalted_divine", "Ex/Div"),
    ("pt.currency.chaos", "Chaos"),
    ("pt.currency.exalted", "Exalted"),
    ("pt.currency.divine", "Divine"),
    ("pt.ninja_footer", "poe.ninja · {0}"),
    ("pt.ninja_volume", "объём 24ч: {0} div"),
    ("pt.median", "медиана ~{0} {1}"),
    ("pt.cheapest", "Самые дешёвые"),
    ("pt.nothing_matches", "Под эти фильтры ничего не подходит"),
    ("pt.widen_hint", "Отключите фильтр или ослабьте границу"),
    ("pt.widen", "Ослабить границы на 20%"),
    ("pt.best_offers", "Лучшие предложения"),
    ("pt.no_exchange", "На обмене нет предложений"),
    ("pt.try_refresh", "Попробуйте «Обновить» чуть позже"),
    ("pt.paying", "платят {0}"),
    ("pt.stock", "запас {0}"),
    ("pt.age_now", "только что"),
    ("pt.age_minutes", "{0} мин назад"),
    ("pt.age_hours", "{0} ч назад"),
    ("pt.age_days", "{0} дн назад"),
    ("pt.filters", "Фильтры"),
    ("pt.filters_clear", "сброс"),
    ("pt.filters_auto", "авто"),
    ("pt.active", "включено: {0}"),
    ("pt.no_filters", "Ни один фильтр не включён"),
    ("pt.not_searchable", "не ищется на торговой площадке"),
    ("pt.capture", "Захват  {0}"),
    ("pt.capturing", "Захватываю…"),
    ("pt.open_browser", "В браузере"),
    ("pt.open_browser_short", "Сайт ↗"),
    ("pt.copy_text", "Копировать"),
    ("pt.copy_short", "Копия"),
    ("pt.try_again", "Попробовать снова"),
    (
        "pt.nothing_copied",
        "ничего не скопировано: наведите курсор на предмет в игре и попробуйте ещё раз",
    ),
    (
        "pt.borderless",
        "игра должна работать в безрамочном окне, чтобы оверлей был поверх",
    ),
    ("pt.copied", "Текст предмета скопирован"),
    (
        "pt.rate_limited_wait",
        "Сайт ограничил запросы: ждём {0} с, затем одна повторная попытка",
    ),
    ("pt.pacing_wait", "Ожидание лимита сайта: {0} с…"),
    ("pt.instant_buyout", "Мгновенный выкуп"),
    ("pt.category", "Категория"),
    ("pt.exact_base", "Точная база"),
    ("pt.price_fix_hint", "мин. {0} · возможен прайс-фикс"),
    ("pt.sellers.one", "{0} продавец"),
    ("pt.sellers.few", "{0} продавца"),
    ("pt.sellers.many", "{0} продавцов"),
    ("pt.age_filter.any", "Любой срок"),
    ("pt.age_filter.1hour", "≤ 1ч"),
    ("pt.age_filter.3hours", "≤ 3ч"),
    ("pt.age_filter.12hours", "≤ 12ч"),
    ("pt.age_filter.1day", "≤ 1д"),
    ("pt.age_filter.3days", "≤ 3д"),
    ("pt.age_filter.1week", "≤ 1н"),
    ("pt.age_filter.2weeks", "≤ 2н"),
    ("pt.age_filter.1month", "≤ 1м"),
    ("pt.age_filter.2months", "≤ 2м"),
    ("pt.opened", "Торговая площадка открыта в браузере"),
    ("pt.open_failed", "Не удалось открыть браузер: {0}"),
    ("pt.not_a_number", "{0} — не число: {1}"),
    (
        "pt.hint",
        "Esc  скрыть  ·  {0}  быстр.  ·  {1}  закреп.  ·  {2}  настройки",
    ),
    ("pt.settings", "Настройки"),
    ("pt.settings.section_hotkeys", "Горячие клавиши"),
    ("pt.settings.hotkey", "Прайс-чек (удержание)"),
    ("pt.settings.lock_hotkey", "Прайс-чек (закрепить)"),
    ("pt.settings.settings_hotkey", "Открыть настройки"),
    ("pt.settings.record", "Запись"),
    ("pt.settings.press_key", "Нажмите…"),
    ("pt.settings.section_general", "Язык и лиги"),
    ("pt.settings.language", "Язык интерфейса"),
    ("pt.settings.auto", "Авто"),
    ("pt.settings.poe1_league", "Лига PoE 1"),
    ("pt.settings.poe2_league", "Лига PoE 2"),
    ("pt.settings.league_placeholder", "Авто (текущая лига)"),
    ("pt.settings.section_trade", "Торговля и захват"),
    ("pt.settings.copy_mode", "Режим копирования"),
    ("pt.settings.copy_advanced", "Расширенный (Ctrl+Alt+C)"),
    ("pt.settings.copy_plain", "Обычный (Ctrl+C)"),
    ("pt.settings.poe2_buyout", "По умолчанию в PoE 2"),
    ("pt.settings.poe1_currency", "Валюта PoE 1"),
    ("pt.settings.poe2_currency", "Валюта PoE 2"),
    ("pt.settings.buyout_all", "Все онлайн"),
    ("pt.settings.buyout_instant", "Мгновенный выкуп"),
    ("pt.settings.listing_age", "Срок объявлений"),
    ("pt.settings.poesessid", "POESESSID"),
    ("pt.settings.poesessid_placeholder", "Необязательно"),
    ("pt.settings.section_panel", "Панель и буфер"),
    ("pt.settings.anchor", "Сторона панели"),
    ("pt.settings.anchor_inventory", "У инвентаря"),
    ("pt.settings.anchor_left", "Слева"),
    ("pt.settings.anchor_right", "Справа"),
    ("pt.settings.output", "Монитор"),
    ("pt.settings.output_placeholder", "Активный монитор"),
    ("pt.settings.scale", "Масштаб интерфейса"),
    ("pt.scale_changed", "Масштаб: {0}%"),
    (
        "pt.settings.restore_clipboard",
        "Восстанавливать буфер после захвата",
    ),
    ("pt.settings.save", "Сохранить"),
    ("pt.settings.reset", "Сбросить"),
    ("pt.settings.cancel", "Отмена"),
    ("pt.settings.saved", "Настройки сохранены"),
    (
        "pt.settings.save_failed",
        "Не удалось сохранить настройки: {0}",
    ),
    (
        "pt.settings.duplicate_hotkeys",
        "Все хоткеи должны различаться",
    ),
    (
        "pt.settings.env_lang_note",
        "Переменная PT_LANG переопределяет этот параметр",
    ),
    ("pt.show_panel", "Показать панель"),
    ("pt.hide_panel", "Скрыть панель"),
    ("pt.reload_config", "Перечитать конфиг"),
    ("pt.config_reloaded", "Конфиг перечитан"),
    ("pt.hotkey_error", "Глобальный хоткей ({0}) недоступен: {1}"),
    (
        "pt.unsupported_language",
        "Язык клиента «{0}» пока не поддерживается (доступны: {1})",
    ),
    ("pt.tray_waiting", "Ожидание игры…"),
    ("pt.tray_connected", "Подключено · {0}"),
    ("pt.tray_hotkey_error", "Ошибка хоткея — откройте панель"),
    (
        "pt.rate_limited_in",
        "Сайт ограничил запросы: повтор через {0} с",
    ),
    (
        "pt.rate_limited",
        "Сайт ограничил запросы: подождите минуту",
    ),
    ("pt.api_error", "Торговая площадка ответила {0}: {1}"),
    ("pt.prop.armour", "броня"),
    ("pt.prop.evasion", "уклонение"),
    ("pt.prop.energy_shield", "энерг. щит"),
    ("pt.prop.ward", "барьер"),
    ("pt.prop.block", "блок"),
    ("pt.prop.total_dps", "общий дпс"),
    ("pt.prop.physical_dps", "физ. дпс"),
    ("pt.prop.elemental_dps", "стих. дпс"),
    ("pt.prop.attack_speed", "атак в секунду"),
    ("pt.prop.critical_chance", "шанс крита"),
    ("pt.prop.spirit", "дух"),
    ("pt.prop.reload_time", "перезарядка"),
    ("pt.prop.rune_sockets", "гнезда рун"),
    ("pt.prop.waystone_tier", "уровень путевого камня"),
    ("pt.prop.item_level", "уровень предмета"),
    ("pt.prop.quality", "качество"),
    ("pt.corrupted_filter.any", "Оскв.: любое"),
    ("pt.corrupted_filter.uncorrupted", "Не осквернён"),
    ("pt.corrupted_filter.corrupted", "Осквернён"),
    ("pt.sanctified_filter.sanctified", "Освящён"),
    ("pt.sanctified_filter.any", "Осв.: любое"),
    ("pt.sanctified_filter.unsanctified", "Не освящён"),
    ("pt.mod_tag.pseudo", "ПСЕВДО"),
    ("pt.mod_tag.implicit", "СОБСТВ"),
    ("pt.mod_tag.fractured", "РАСК"),
    ("pt.mod_tag.desecrated", "ОЧЕРН"),
    ("pt.mod_tag.crafted", "КРАФТ"),
    ("pt.mod_tag.rune", "РУНА"),
    ("pt.mod_tag.enchant", "ЧАРЫ"),
    ("pt.mod_tag.scourge", "СКВЕРН"),
    ("pt.mod_tag.prefix", "П"),
    ("pt.mod_tag.suffix", "С"),
    ("pt.badge.affixes", "П{0} · С{1}"),
    ("pt.listing_corrupted", "оскв."),
    ("pt.badge.corrupted", "Осквернён"),
    ("pt.badge.twice_corrupted", "2× осквернён"),
    ("pt.badge.sanctified", "Освящён"),
    ("pt.badge.mirrored", "Отражён"),
    ("pt.badge.fractured", "Расколот"),
    ("pt.badge.split", "Разделён"),
    ("pt.badge.synthesised", "Синтез."),
    ("pt.badge.unidentified", "Неопознан"),
    ("pt.badge.level", "Ур. {0}"),
    ("pt.badge.quality", "К-во {0}%"),
    ("pt.badge.ilvl", "ур. {0}"),
    ("pt.badge.sockets", "{0} гн."),
    ("pt.badge.tier", "Т{0}"),
    ("pt.badge.charms", "Обереги {0}"),
    ("pt.badge.armour", "Броня {0}"),
    ("pt.badge.evasion", "Укл. {0}"),
    ("pt.badge.es", "ЭЩ {0}"),
    ("pt.badge.ward", "Барьер {0}"),
    ("pt.badge.block", "Блок {0}%"),
    ("pt.badge.spirit", "Дух {0}"),
    ("pt.badge.dps", "ДПС {0}"),
    ("pt.badge.pdps", "фДПС {0}"),
    ("pt.badge.edps", "сДПС {0}"),
    ("pt.badge.aps", "Атак/с {0}"),
    ("pt.badge.crit", "Крит {0}%"),
    ("pt.prop.short.armour", "Броня"),
    ("pt.prop.short.evasion", "Уклонение"),
    ("pt.prop.short.energy_shield", "ЭЩ"),
    ("pt.prop.short.ward", "Барьер"),
    ("pt.prop.short.block", "Блок"),
    ("pt.prop.short.total_dps", "ДПС"),
    ("pt.prop.short.physical_dps", "фДПС"),
    ("pt.prop.short.elemental_dps", "сДПС"),
    ("pt.prop.short.attack_speed", "атак/с"),
    ("pt.prop.short.critical_chance", "Крит"),
    ("pt.prop.short.spirit", "Дух"),
    ("pt.prop.short.reload_time", "Перез."),
    ("pt.prop.short.rune_sockets", "Гнезда"),
    ("pt.prop.short.waystone_tier", "Тир"),
    ("pt.prop.short.item_level", "ур."),
    ("pt.prop.short.quality", "Качество"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            let Some(end) = rest[start..].find('}') else {
                break;
            };
            found.push(rest[start..start + end + 1].to_owned());
            rest = &rest[start + end + 1..];
        }
        found.sort();
        found
    }

    /// A missing translation is a key printed into the panel; a placeholder count mismatch is a
    /// sentence with a hole in it. Both are caught here instead of in a screenshot.
    #[test]
    fn both_tables_say_the_same_things() {
        let mut english: Vec<&str> = EN.iter().map(|(key, _)| *key).collect();
        english.sort_unstable();
        let mut unique = english.clone();
        unique.dedup();
        assert_eq!(english, unique, "a key is listed twice");

        for (key, sentence) in EN {
            let russian = fallback(Code::Ru, key)
                .unwrap_or_else(|| panic!("{key} has no Russian translation"));
            assert!(!sentence.is_empty(), "{key} has no English text");
            assert!(!russian.is_empty(), "{key} has no Russian text");
            assert_eq!(
                placeholders(sentence),
                placeholders(russian),
                "{key} has different placeholders per language"
            );
        }
        for (key, _) in RU {
            assert!(
                fallback(Code::En, key).is_some(),
                "{key} exists only in Russian"
            );
        }
    }

    #[test]
    fn upstream_words_win_over_the_panel_table() {
        let mut words = HashMap::new();
        words.insert(String::from("Refresh"), String::from("Перезагрузить"));
        words.insert(String::from("widget.hide"), String::from("спрятать"));
        let lang = Lang {
            code: Code::Ru,
            shared: Arc::new(words),
        };
        assert_eq!(lang.text("Refresh"), "Перезагрузить");
        assert_eq!(lang.text("widget.hide"), "спрятать");
        assert_eq!(lang.text("pt.filters"), "Фильтры");
    }

    #[test]
    fn russian_counts_use_the_right_plural() {
        let ru = Lang::bare(Code::Ru);
        assert_eq!(ru.count("pt.offers", 1), "1 предложение");
        assert_eq!(ru.count("pt.offers", 3), "3 предложения");
        assert_eq!(ru.count("pt.offers", 11), "11 предложений");
        assert_eq!(ru.count("pt.offers", 21), "21 предложение");
        assert_eq!(ru.count("pt.offers", 0), "0 предложений");
        assert_eq!(
            ru.count_with("pt.listings", 2, "Covens"),
            "2 объявления · Covens"
        );

        let en = Lang::english();
        assert_eq!(en.count("pt.offers", 1), "1 offer");
        assert_eq!(en.count("pt.offers", 2), "2 offers");
    }

    #[test]
    fn a_listing_age_is_a_phrase_not_a_number() {
        let ru = Lang::bare(Code::Ru);
        assert_eq!(ru.age(None), "");
        assert_eq!(ru.age(Some(5)), "только что");
        assert_eq!(ru.age(Some(120)), "2 мин назад");
        assert_eq!(ru.age(Some(7_200)), "2 ч назад");
        assert_eq!(ru.age(Some(172_800)), "2 дн назад");
    }

    #[test]
    fn the_item_subtitle_localizes_both_halves() {
        let mut words = HashMap::new();
        words.insert(
            String::from("item_category.accessory_ring"),
            String::from("Кольцо"),
        );
        let ru = Lang {
            code: Code::Ru,
            shared: Arc::new(words),
        };
        assert_eq!(
            ru.category_hint(Some(Rarity::Rare), Some("Ring")),
            "Кольцо · редкий"
        );
        assert_eq!(ru.category("Currency"), "Валюта");
        assert_eq!(
            ru.category_hint(Some(Rarity::Unique), None),
            "Предмет · уникальный"
        );
        // A category upstream does not name stays as the item data prints it.
        assert_eq!(ru.category("Some New Class"), "Some New Class");

        let en = Lang::english();
        assert_eq!(
            en.category_hint(Some(Rarity::Rare), Some("Ring")),
            "Rare Ring"
        );
        assert_eq!(en.category("Gem"), "Gem");
    }

    #[test]
    fn property_labels_are_words_not_keys() {
        let ru = Lang::bare(Code::Ru);
        assert_eq!(ru.property(PropertyKind::EnergyShield), "энерг. щит");
        assert_eq!(ru.property_short(PropertyKind::EnergyShield), "ЭЩ");
        assert_eq!(ru.property_short(PropertyKind::Quality), "Качество");
        let en = Lang::english();
        assert_eq!(en.property(PropertyKind::EnergyShield), "energy shield");
        assert_eq!(en.property_short(PropertyKind::EnergyShield), "ES");
    }

    /// The snapshot is gitignored, so this only runs where `cargo data-sync` has been.
    #[test]
    fn the_installed_snapshot_answers_in_russian() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        let dir = snapshot_dir(root, Game::Poe1, "ru");
        if !dir.join("app_i18n.json").exists() {
            return;
        }
        let ru = Lang::load(root, "ru");
        assert_eq!(ru.text("Refresh"), "Обновить");
        assert_eq!(ru.text("item_category.accessory_ring"), "Кольцо");
        assert_eq!(
            ru.category_hint(Some(Rarity::Rare), Some("Ring")),
            "Кольцо · редкий"
        );
        assert_eq!(ru.text("pt.filters"), "Фильтры");
    }
}
