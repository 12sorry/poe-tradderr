//! User configuration loaded from `~/.config/poe-tradderr/config.toml` (or `PT_CONFIG`).
//!
//! Uses a small, zero-dependency TOML-subset parser supporting `[section]`, `key = value`,
//! `#` comments outside quotes, quoted strings with basic escapes, bare words, and booleans.
//! Invalid keys or values never prevent startup: defaults stay in place and readable warnings are
//! returned so the overlay can surface them in the log and footer.

use std::path::PathBuf;

use pt_data::Game;
use pt_host::hotkey::Combo;
use pt_trade::{ListingAge, PriceCurrency};

pub const MIN_SCALE_PCT: u16 = 85;
pub const MAX_SCALE_PCT: u16 = 160;
pub const DEFAULT_SCALE_PCT: u16 = 100;

/// Parses a UI scale specification as a multiplier (`1.25`) or percentage (`125`, `"125%"`),
/// clamping valid values to [`MIN_SCALE_PCT`]`..=`[`MAX_SCALE_PCT`].
pub fn parse_scale_pct(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim();
    let (num_str, is_pct_explicit) = match unquoted.strip_suffix('%') {
        Some(rest) => (rest.trim(), true),
        None => (unquoted, false),
    };
    let value: f64 = num_str
        .parse()
        .map_err(|_| format!("invalid scale {raw:?}; expected e.g. 1.25 or 125%"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("invalid scale {raw:?}; must be positive"));
    }
    let pct = if is_pct_explicit || value >= 10.0 {
        value.round()
    } else {
        (value * 100.0).round()
    };
    Ok((pct as i64).clamp(i64::from(MIN_SCALE_PCT), i64::from(MAX_SCALE_PCT)) as u16)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CopyMode {
    Plain,
    #[default]
    Advanced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub hotkey: Combo,
    pub lock_hotkey: Combo,
    pub settings_hotkey: Combo,
    pub copy_mode: CopyMode,
    pub listing_age: ListingAge,
    pub league: Option<String>,
    pub poe1_league: Option<String>,
    pub poe2_league: Option<String>,
    pub poe1_currency: PriceCurrency,
    pub poe2_currency: PriceCurrency,
    pub language: Option<String>,
    pub poe2_instant_buyout: bool,
    /// Optional `POESESSID` cookie used only for GGG trade endpoints (account-scoped rate limits).
    pub poesessid: Option<String>,
    pub panel: PanelConfig,
    pub clipboard: ClipboardConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: Combo::CTRL_D,
            lock_hotkey: Combo::CTRL_ALT_D,
            settings_hotkey: Combo::SHIFT_SPACE,
            copy_mode: CopyMode::Advanced,
            listing_age: ListingAge::Any,
            league: None,
            poe1_league: None,
            poe2_league: None,
            poe1_currency: PriceCurrency::ChaosDivine,
            poe2_currency: PriceCurrency::ExaltedDivine,
            language: None,
            poe2_instant_buyout: true,
            poesessid: None,
            panel: PanelConfig::default(),
            clipboard: ClipboardConfig::default(),
        }
    }
}

impl Config {
    /// Loads configuration from [`config_path`], returning defaults when the file does not exist.
    pub fn load() -> (Self, Vec<String>) {
        let Some(path) = config_path() else {
            return (Self::default(), Vec::new());
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Self::default(), Vec::new());
            }
            Err(error) => {
                return (
                    Self::default(),
                    vec![format!("cannot read {}: {error}", path.display())],
                );
            }
        };
        Self::parse(&contents)
    }

    /// Parses TOML-subset config text into a [`Config`] plus non-fatal warnings.
    pub fn parse(src: &str) -> (Self, Vec<String>) {
        let mut config = Self::default();
        let mut warnings = Vec::new();
        let mut section = String::new();

        for (index, raw_line) in src.lines().enumerate() {
            let line_no = index + 1;
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            if let Some(rest) = line.strip_prefix('[') {
                if let Some(name) = rest.strip_suffix(']') {
                    section = name.trim().to_ascii_lowercase();
                } else {
                    warnings.push(format!("config line {line_no}: unclosed section header"));
                }
                continue;
            }

            let Some((raw_key, raw_value)) = line.split_once('=') else {
                warnings.push(format!("config line {line_no}: expected key = value"));
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let raw_value = raw_value.trim();

            match (section.as_str(), key.as_str()) {
                ("", "hotkey") => match parse_string(raw_value) {
                    Ok(spec) => match Combo::parse(&spec) {
                        Ok(combo) => config.hotkey = combo,
                        Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: hotkey {error}"))
                    }
                },
                ("", "lock_hotkey") => match parse_string(raw_value) {
                    Ok(spec) => match Combo::parse(&spec) {
                        Ok(combo) => config.lock_hotkey = combo,
                        Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: lock_hotkey {error}"))
                    }
                },
                ("", "settings_hotkey") => match parse_string(raw_value) {
                    Ok(spec) => match Combo::parse(&spec) {
                        Ok(combo) => config.settings_hotkey = combo,
                        Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: settings_hotkey {error}"))
                    }
                },
                ("", "copy_mode") => match parse_string(raw_value) {
                    Ok(value) => match value.to_ascii_lowercase().as_str() {
                        "advanced" => config.copy_mode = CopyMode::Advanced,
                        "plain" => config.copy_mode = CopyMode::Plain,
                        other => warnings.push(format!(
                            "config line {line_no}: unknown copy_mode {other:?}; expected advanced or plain"
                        )),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: copy_mode {error}"))
                    }
                },
                ("", "listing_age") => match parse_string(raw_value) {
                    Ok(value) => match ListingAge::parse(&value) {
                        Ok(age) => config.listing_age = age,
                        Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: listing_age {error}"))
                    }
                },
                ("", "league") => match parse_string(raw_value) {
                    Ok(value) => config.league = non_auto(value),
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: league {error}"))
                    }
                },
                ("", "poe1_league") => match parse_string(raw_value) {
                    Ok(value) => config.poe1_league = non_auto(value),
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: poe1_league {error}"))
                    }
                },
                ("", "poe2_league") => match parse_string(raw_value) {
                    Ok(value) => config.poe2_league = non_auto(value),
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: poe2_league {error}"))
                    }
                },
                ("", "poe1_currency") => match parse_string(raw_value) {
                    Ok(value) => match PriceCurrency::parse_for(Game::Poe1, &value) {
                        Ok(currency) => config.poe1_currency = currency,
                        Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: poe1_currency {error}"))
                    }
                },
                ("", "poe2_currency") => match parse_string(raw_value) {
                    Ok(value) => match PriceCurrency::parse_for(Game::Poe2, &value) {
                        Ok(currency) => config.poe2_currency = currency,
                        Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: poe2_currency {error}"))
                    }
                },
                ("", "language") => match parse_string(raw_value) {
                    Ok(value) => config.language = non_auto(value),
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: language {error}"))
                    }
                },
                ("", "poe2_status") => match parse_string(raw_value) {
                    Ok(value) => match value.to_ascii_lowercase().as_str() {
                        "available" | "online" => config.poe2_instant_buyout = false,
                        "securable" | "instant" => config.poe2_instant_buyout = true,
                        other => warnings.push(format!(
                            "config line {line_no}: unknown poe2_status {other:?}; expected available or securable"
                        )),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: poe2_status {error}"))
                    }
                },
                ("", "poesessid") => match parse_string(raw_value) {
                    Ok(value) => {
                        let trimmed = value.trim();
                        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                            config.poesessid = None;
                        } else {
                            config.poesessid = Some(trimmed.to_owned());
                        }
                    }
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: poesessid {error}"))
                    }
                },
                ("panel", "anchor") => match parse_string(raw_value) {
                    Ok(value) => match value.to_ascii_lowercase().as_str() {
                        "inventory" | "center" | "top" => {
                            config.panel.anchor = PanelAnchor::Inventory
                        }
                        "auto" => config.panel.anchor = PanelAnchor::Auto,
                        "left" => config.panel.anchor = PanelAnchor::Left,
                        "right" => config.panel.anchor = PanelAnchor::Right,
                        other => warnings.push(format!(
                            "config line {line_no}: unknown panel.anchor {other:?}; expected inventory, auto, left, or right"
                        )),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: panel.anchor {error}"))
                    }
                },
                ("panel", "output") => match parse_string(raw_value) {
                    Ok(value) => match value.to_ascii_lowercase().as_str() {
                        "active" | "auto" | "focused" | "" => {
                            config.panel.output = PanelOutput::Active
                        }
                        _ => config.panel.output = PanelOutput::Named(value),
                    },
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: panel.output {error}"))
                    }
                },
                ("panel", "scale") => match parse_scale_pct(raw_value) {
                    Ok(pct) => config.panel.scale_pct = pct,
                    Err(error) => warnings.push(format!("config line {line_no}: {error}")),
                },
                ("clipboard", "restore") => match parse_bool(raw_value) {
                    Ok(value) => config.clipboard.restore = value,
                    Err(error) => {
                        warnings.push(format!("config line {line_no}: clipboard.restore {error}"))
                    }
                },
                _ => {
                    let full_key = if section.is_empty() {
                        key
                    } else {
                        format!("{section}.{key}")
                    };
                    tracing::warn!(line = line_no, key = %full_key, "ignoring unknown config key");
                    warnings.push(format!(
                        "config line {line_no}: unknown key {full_key:?}"
                    ));
                }
            }
        }

        (config, warnings)
    }

    /// Returns the configured league override for `game`, preferring per-game keys over `league`.
    pub fn league_override(&self, game: Game) -> Option<&str> {
        let per_game = match game {
            Game::Poe1 => self.poe1_league.as_deref(),
            Game::Poe2 => self.poe2_league.as_deref(),
        };
        per_game.or(self.league.as_deref())
    }

    /// Returns the configured price-check currency filter/display mode for `game`.
    pub fn currency_for(&self, game: Game) -> PriceCurrency {
        match game {
            Game::Poe1 => self.poe1_currency,
            Game::Poe2 => self.poe2_currency,
        }
    }

    /// Returns `PT_POESESSID` when set, otherwise `config.poesessid`.
    pub fn effective_poesessid(&self) -> Option<String> {
        if let Some(value) = std::env::var_os("PT_POESESSID") {
            let trimmed = value.to_string_lossy().trim().to_owned();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        self.poesessid.clone()
    }

    /// Serializes this configuration as a clean, commented TOML file.
    pub fn to_toml(&self) -> String {
        let mut out = String::from("# Poe Traderr configuration\n\n");
        out.push_str(&format!(
            "hotkey = {}\n",
            toml_quote(&self.hotkey.to_string())
        ));
        out.push_str(&format!(
            "lock_hotkey = {}\n",
            toml_quote(&self.lock_hotkey.to_string())
        ));
        out.push_str(&format!(
            "settings_hotkey = {}\n",
            toml_quote(&self.settings_hotkey.to_string())
        ));
        let copy_mode = match self.copy_mode {
            CopyMode::Advanced => "advanced",
            CopyMode::Plain => "plain",
        };
        out.push_str(&format!("copy_mode = {copy_mode:?}\n"));
        let age = self.listing_age.as_option().unwrap_or("any");
        out.push_str(&format!("listing_age = {age:?}\n"));
        let lang = self.language.as_deref().unwrap_or("auto");
        out.push_str(&format!("language = {}\n", toml_quote(lang)));
        if let Some(league) = &self.league {
            out.push_str(&format!("league = {}\n", toml_quote(league)));
        }
        if let Some(league) = &self.poe1_league {
            out.push_str(&format!("poe1_league = {}\n", toml_quote(league)));
        }
        if let Some(league) = &self.poe2_league {
            out.push_str(&format!("poe2_league = {}\n", toml_quote(league)));
        }
        out.push_str(&format!(
            "poe1_currency = {:?}\n",
            self.poe1_currency.as_config_str()
        ));
        out.push_str(&format!(
            "poe2_currency = {:?}\n",
            self.poe2_currency.as_config_str()
        ));
        let status = if self.poe2_instant_buyout {
            "securable"
        } else {
            "available"
        };
        out.push_str(&format!("poe2_status = {status:?}\n"));
        if let Some(poesessid) = &self.poesessid {
            out.push_str(&format!("poesessid = {}\n", toml_quote(poesessid)));
        }

        out.push_str("\n[panel]\n");
        let anchor = match self.panel.anchor {
            PanelAnchor::Inventory => "inventory",
            PanelAnchor::Auto => "auto",
            PanelAnchor::Left => "left",
            PanelAnchor::Right => "right",
        };
        out.push_str(&format!("anchor = {anchor:?}\n"));
        let output = match &self.panel.output {
            PanelOutput::Active => "active",
            PanelOutput::Named(name) => name.as_str(),
        };
        out.push_str(&format!("output = {}\n", toml_quote(output)));
        out.push_str(&format!(
            "scale = {:.2}\n",
            f32::from(self.panel.scale_pct) / 100.0
        ));

        out.push_str("\n[clipboard]\n");
        out.push_str(&format!("restore = {}\n", self.clipboard.restore));
        out
    }

    /// Atomically saves this configuration to [`config_path`].
    pub fn save(&self) -> Result<PathBuf, String> {
        let path = config_path().ok_or_else(|| String::from("cannot determine config path"))?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml()).map_err(|error| error.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|error| error.to_string())?;
        Ok(path)
    }
}

fn toml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelConfig {
    pub anchor: PanelAnchor,
    pub output: PanelOutput,
    pub scale_pct: u16,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            anchor: PanelAnchor::default(),
            output: PanelOutput::default(),
            scale_pct: DEFAULT_SCALE_PCT,
        }
    }
}

impl PanelConfig {
    /// Returns `PT_SCALE` when set and valid, otherwise `self.scale_pct` clamped to the allowed
    /// range.
    pub fn effective_scale_pct(&self) -> u16 {
        if let Some(raw) = std::env::var_os("PT_SCALE") {
            let text = raw.to_string_lossy();
            if let Ok(pct) = parse_scale_pct(&text) {
                return pct;
            }
        }
        self.scale_pct.clamp(MIN_SCALE_PCT, MAX_SCALE_PCT)
    }

    /// Returns [`Self::effective_scale_pct`] as a scale multiplier (`1.0` for `100%`).
    pub fn effective_scale(&self) -> f32 {
        f32::from(self.effective_scale_pct()) / 100.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelAnchor {
    #[default]
    Inventory,
    Auto,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PanelOutput {
    #[default]
    Active,
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardConfig {
    pub restore: bool,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self { restore: true }
    }
}

/// Resolves the config file path: `PT_CONFIG`, then `$XDG_CONFIG_HOME/poe-tradderr/config.toml`,
/// then `$HOME/.config/poe-tradderr/config.toml`.
pub fn config_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PT_CONFIG")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir).join("poe-tradderr/config.toml"));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".config/poe-tradderr/config.toml"))
}

fn non_auto(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if q == '"' && ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '#' => return &line[..idx],
                _ => {}
            },
        }
    }
    line
}

fn parse_string(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        return Err(format!("contains unsupported escape \\{other}"));
                    }
                    None => return Err(String::from("ends with a trailing backslash")),
                }
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Ok(inner.to_owned())
    } else if raw.starts_with('"') || raw.starts_with('\'') {
        Err(String::from("has an unclosed quote"))
    } else {
        Ok(raw.to_owned())
    }
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("expected true or false, got {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_existing_behavior() {
        let (cfg, warnings) = Config::parse("");
        assert!(warnings.is_empty());
        assert_eq!(cfg.hotkey, Combo::CTRL_D);
        assert_eq!(cfg.lock_hotkey, Combo::CTRL_ALT_D);
        assert_eq!(cfg.settings_hotkey, Combo::SHIFT_SPACE);
        assert_eq!(cfg.league, None);
        assert_eq!(cfg.poe1_league, None);
        assert_eq!(cfg.poe2_league, None);
        assert_eq!(cfg.language, None);
        assert!(cfg.poe2_instant_buyout);
        assert_eq!(cfg.panel.anchor, PanelAnchor::Inventory);
        assert_eq!(cfg.panel.output, PanelOutput::Active);
        assert!(cfg.clipboard.restore);
    }

    #[test]
    fn parses_full_config_with_comments_and_sections() {
        let src = r#"
            # User overrides
            hotkey = "Ctrl+Shift+D" # keep Ctrl+C for the game
            league = "Standard"
            poe2_league = "Dawn of the Hunt"
            language = 'ru'
            poe2_status = "securable"

            [panel]
            anchor = "right"
            output = "DP-1"

            [clipboard]
            restore = false
        "#;
        let (cfg, warnings) = Config::parse(src);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(cfg.hotkey, Combo::parse("Ctrl+Shift+D").unwrap());
        assert_eq!(cfg.league_override(Game::Poe1), Some("Standard"));
        assert_eq!(cfg.league_override(Game::Poe2), Some("Dawn of the Hunt"));
        assert_eq!(cfg.language.as_deref(), Some("ru"));
        assert!(cfg.poe2_instant_buyout);
        assert_eq!(cfg.panel.anchor, PanelAnchor::Right);
        assert_eq!(cfg.panel.output, PanelOutput::Named(String::from("DP-1")));
        assert!(!cfg.clipboard.restore);
    }

    #[test]
    fn auto_values_and_status_aliases_are_supported() {
        let src = r#"
            league = "auto"
            poe1_league = "AUTO"
            language = "auto"
            poe2_status = "instant"
            [panel]
            output = "focused"
        "#;
        let (cfg, warnings) = Config::parse(src);
        assert!(warnings.is_empty());
        assert_eq!(cfg.league, None);
        assert_eq!(cfg.poe1_league, None);
        assert_eq!(cfg.language, None);
        assert!(cfg.poe2_instant_buyout);
        assert_eq!(cfg.panel.output, PanelOutput::Active);
    }

    #[test]
    fn invalid_values_warn_and_keep_defaults() {
        let src = r#"
            hotkey = "Ctrl+C"
            unknown_key = true
            [panel]
            anchor = "middle"
            [clipboard]
            restore = "maybe"
        "#;
        let (cfg, warnings) = Config::parse(src);
        assert_eq!(cfg.hotkey, Combo::CTRL_D);
        assert_eq!(cfg.panel.anchor, PanelAnchor::Inventory);
        assert!(cfg.clipboard.restore);
        assert_eq!(warnings.len(), 4);
        assert!(warnings[0].contains("reserved"));
        assert!(warnings[1].contains("unknown_key"));
        assert!(warnings[2].contains("middle"));
        assert!(warnings[3].contains("expected true or false"));
    }

    #[test]
    fn center_and_top_aliases_parse_as_inventory_anchor() {
        for alias in ["inventory", "center", "top"] {
            let (cfg, warnings) = Config::parse(&format!("[panel]\nanchor = {alias:?}\n"));
            assert!(warnings.is_empty(), "alias {alias}: {warnings:?}");
            assert_eq!(cfg.panel.anchor, PanelAnchor::Inventory);
        }
    }

    #[test]
    fn poesessid_parses_and_treats_empty_or_none_as_unset() {
        let (cfg, warnings) = Config::parse(r#"poesessid = "  abc123  ""#);
        assert!(warnings.is_empty());
        assert_eq!(cfg.poesessid.as_deref(), Some("abc123"));

        let (cfg_empty, warnings) = Config::parse(r#"poesessid = """#);
        assert!(warnings.is_empty());
        assert_eq!(cfg_empty.poesessid, None);

        let (cfg_none, warnings) = Config::parse(r#"poesessid = "none""#);
        assert!(warnings.is_empty());
        assert_eq!(cfg_none.poesessid, None);
    }

    #[test]
    fn copy_mode_and_listing_age_parse_and_warn_on_invalid() {
        let (cfg, warnings) = Config::parse(
            r#"
            copy_mode = "plain"
            listing_age = "3d"
            "#,
        );
        assert!(warnings.is_empty());
        assert_eq!(cfg.copy_mode, CopyMode::Plain);
        assert_eq!(cfg.listing_age, ListingAge::Days3);

        let (defaults, warnings) = Config::parse(
            r#"
            copy_mode = "turbo"
            listing_age = "decade"
            "#,
        );
        assert_eq!(defaults.copy_mode, CopyMode::Advanced);
        assert_eq!(defaults.listing_age, ListingAge::Any);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn settings_hotkey_parses_and_config_round_trips_through_toml() {
        let original = Config {
            hotkey: Combo::parse("Ctrl+D").unwrap(),
            lock_hotkey: Combo::parse("Ctrl+Alt+F").unwrap(),
            settings_hotkey: Combo::parse("Ctrl+Tab").unwrap(),
            copy_mode: CopyMode::Plain,
            listing_age: ListingAge::Week1,
            league: None,
            poe1_league: Some(String::from("Standard")),
            poe2_league: Some(String::from("Dawn \"Quoted\"")),
            poe1_currency: PriceCurrency::Divine,
            poe2_currency: PriceCurrency::Chaos,
            language: Some(String::from("ru")),
            poe2_instant_buyout: true,
            poesessid: Some(String::from("sess_123")),
            panel: PanelConfig {
                anchor: PanelAnchor::Right,
                output: PanelOutput::Named(String::from("DP-1")),
                scale_pct: 120,
            },
            clipboard: ClipboardConfig { restore: false },
        };
        let toml = original.to_toml();
        let (parsed, warnings) = Config::parse(&toml);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(parsed, original);

        let (backtick_cfg, warnings) = Config::parse("hotkey = \"`\"\n");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(backtick_cfg.hotkey, Combo::new(0, 0x0060));
        let (round_tripped, warnings) = Config::parse(&backtick_cfg.to_toml());
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(round_tripped.hotkey, Combo::new(0, 0x0060));
    }

    #[test]
    fn currency_defaults_parse_and_warn_on_invalid() {
        let (defaults, warnings) = Config::parse("");
        assert!(warnings.is_empty());
        assert_eq!(defaults.poe1_currency, PriceCurrency::ChaosDivine);
        assert_eq!(defaults.poe2_currency, PriceCurrency::ExaltedDivine);
        assert_eq!(
            defaults.currency_for(Game::Poe1),
            PriceCurrency::ChaosDivine
        );
        assert_eq!(
            defaults.currency_for(Game::Poe2),
            PriceCurrency::ExaltedDivine
        );

        let (cfg, warnings) = Config::parse(
            r#"
            poe1_currency = "chaos"
            poe2_currency = "exalted"
            "#,
        );
        assert!(warnings.is_empty());
        assert_eq!(cfg.poe1_currency, PriceCurrency::Chaos);
        assert_eq!(cfg.poe2_currency, PriceCurrency::Exalted);

        let (invalid, warnings) = Config::parse(
            r#"
            poe1_currency = "exalted"
            poe2_currency = "mirror"
            "#,
        );
        assert_eq!(invalid.poe1_currency, PriceCurrency::ChaosDivine);
        assert_eq!(invalid.poe2_currency, PriceCurrency::ExaltedDivine);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn parses_and_roundtrips_panel_scale() {
        assert_eq!(parse_scale_pct("1.25"), Ok(125));
        assert_eq!(parse_scale_pct("125%"), Ok(125));
        assert_eq!(parse_scale_pct("125"), Ok(125));
        assert_eq!(parse_scale_pct("\"1.40\""), Ok(140));
        assert_eq!(parse_scale_pct("0.5"), Ok(MIN_SCALE_PCT));
        assert_eq!(parse_scale_pct("250%"), Ok(MAX_SCALE_PCT));
        assert!(parse_scale_pct("0").is_err());
        assert!(parse_scale_pct("-1.2").is_err());
        assert!(parse_scale_pct("big").is_err());

        let (cfg, warnings) = Config::parse("[panel]\nscale = 1.35\n");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(cfg.panel.scale_pct, 135);
        let (roundtrip, warnings) = Config::parse(&cfg.to_toml());
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(roundtrip.panel.scale_pct, 135);
    }
}
