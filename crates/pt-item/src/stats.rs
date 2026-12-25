//! Turning printed modifier lines into trade stats.
//!
//! This is a port of the upstream `stat-translations.ts`, which is the part of the parser that
//! decides what a line like `+72 to maximum Life` means to the trade site. The rules are:
//!
//! 1. A line is split into numbers. Each number can become `#`, but upstream also tries variants
//!    that keep some numbers literal, because the game data contains both `Adds # to # Fire Damage`
//!    and stats that print a fixed value.
//! 2. The resulting string is looked up in the stat matchers, filtered to the modifier type the
//!    line came from (explicit, implicit, enchant, …).
//! 3. The numbers that were replaced are the roll of the stat, with the roll range the game data
//!    carries in `min(1-10)` notation when it is available.
//!
//! Multi-line modifiers exist (`Allocates X` plus a name line, for example), so the splitter tries
//! longer spans before giving up on a line.

use pt_data::{Data, Trade};

/// Where a modifier line came from. The string form is the key the trade site uses in its ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModifierType {
    Explicit,
    Implicit,
    Enchant,
    Scourge,
    Crafted,
    Fractured,
    Rune,
    Desecrated,
    Sanctum,
    Skill,
    Veiled,
}

impl ModifierType {
    pub fn as_str(self) -> &'static str {
        match self {
            ModifierType::Explicit => "explicit",
            ModifierType::Implicit => "implicit",
            ModifierType::Enchant => "enchant",
            ModifierType::Scourge => "scourge",
            ModifierType::Crafted => "crafted",
            ModifierType::Fractured => "fractured",
            ModifierType::Rune => "rune",
            ModifierType::Desecrated => "desecrated",
            ModifierType::Sanctum => "sanctum",
            ModifierType::Skill => "skill",
            // The trade site has no veiled ids; a veiled modifier is searched as an explicit one
            // once it is unveiled, and is skipped while it is still veiled.
            ModifierType::Veiled => "veiled",
        }
    }

    /// The suffix the client appends to a copied line of this type. The client writes these in
    /// English in every locale, which is why they are not in `client_strings.js`.
    fn suffix(self) -> Option<&'static str> {
        match self {
            ModifierType::Implicit => Some(" (implicit)"),
            ModifierType::Enchant => Some(" (enchant)"),
            ModifierType::Scourge => Some(" (scourge)"),
            _ => None,
        }
    }
}

/// Strips a known client modifier suffix (` (rune)`, ` (desecrated)`, ` (implicit)`, …) from a
/// single line. Longer suffixes are checked first so ` (added rune)` wins over ` (rune)`.
pub(crate) fn strip_line_suffix(line: &str) -> (Option<ModifierType>, &str) {
    const SUFFIXES: [(&str, ModifierType); 8] = [
        (" (added rune)", ModifierType::Rune),
        (" (rune)", ModifierType::Rune),
        (" (desecrated)", ModifierType::Desecrated),
        (" (fractured)", ModifierType::Fractured),
        (" (crafted)", ModifierType::Crafted),
        (" (implicit)", ModifierType::Implicit),
        (" (enchant)", ModifierType::Enchant),
        (" (scourge)", ModifierType::Scourge),
    ];
    for (suffix, kind) in SUFFIXES {
        if let Some(stripped) = line.strip_suffix(suffix) {
            return (Some(kind), stripped);
        }
    }
    (None, line)
}

/// The numeric reading of a matched line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Roll {
    /// The value cannot be changed by a Divine Orb, so it says nothing about the roll quality.
    pub unscalable: bool,
    /// The stat is shown with decimals on the trade site.
    pub dp: bool,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    /// The printed value is outside the range the game data knows about, which means an old roll.
    pub legacy: bool,
}

/// One printed line, resolved to a trade stat.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchedStat {
    /// The stat reference name, e.g. `+# to maximum Life`.
    pub stat: String,
    /// Higher is better (1), lower is better (-1) or no ordering (0).
    pub better: i32,
    pub dp: bool,
    /// Trade ids by modifier type, with same-line siblings merged in.
    pub trade: Trade,
    /// The matcher that was used, for the `[min,max]` semantics of the value.
    pub roll: Option<Roll>,
    /// Numeric option id for option stats such as PoE 2 instilled/anointed `Allocates #`.
    pub option: Option<i64>,
    /// Exact printed text kept for option stats (e.g. `Allocates Void`).
    pub text: Option<String>,
    /// Client-localized matcher template (e.g. Russian text from `ru/stats.ndjson`).
    pub localized: Option<String>,
}

impl MatchedStat {
    /// The canonical stat reference name with the matched roll put back in. Stats with more than
    /// one number (which are stored as one averaged value) keep their `#`s, so nothing is invented.
    pub fn display(&self) -> String {
        if let Some(text) = &self.text {
            return text.clone();
        }
        format_stat_template(&self.stat, self.roll)
    }

    /// The stat formatted using the client-localized matcher template when available, falling back
    /// to [`Self::display`].
    pub fn display_localized(&self) -> String {
        if let Some(text) = &self.text {
            return text.clone();
        }
        let template = self.localized.as_deref().unwrap_or(&self.stat);
        format_stat_template(template, self.roll)
    }
}

fn format_stat_template(template: &str, roll: Option<Roll>) -> String {
    let Some(roll) = roll else {
        return template.to_owned();
    };
    if template.matches('#').count() != 1 {
        return template.to_owned();
    }
    let value = if roll.dp {
        format!("{:.1}", roll.value)
    } else {
        format!("{}", roll.value)
    };
    template.replacen('#', &value, 1)
}

/// Whether an advanced (`Ctrl+Alt+C`) modifier occupies a prefix or suffix slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AffixSlot {
    Prefix,
    Suffix,
}

/// Number of prefix and suffix modifiers parsed from advanced (`Ctrl+Alt+C`) headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AffixCounts {
    pub prefixes: u8,
    pub suffixes: u8,
}

/// A group of lines that share one modifier type.
#[derive(Debug, Clone, PartialEq)]
pub struct Modifier {
    pub kind: ModifierType,
    /// Prefix or suffix slot parsed from an advanced (`Ctrl+Alt+C`) header, when available.
    pub slot: Option<AffixSlot>,
    /// Modifier tier parsed from an advanced (`Ctrl+Alt+C`) header, when available.
    pub tier: Option<u8>,
    pub stats: Vec<MatchedStat>,
    /// Lines that no stat matched, kept so the panel can show them.
    pub unknown: Vec<String>,
}

/// What a printed `${number}` looked like, so the placeholder pass can put it back.
#[derive(Debug, Clone, PartialEq)]
struct Number {
    roll: f64,
    /// The number exactly as it was printed, which is what the "literal" placeholders put back.
    roll_str: String,
    decimal: bool,
    min: Option<f64>,
    max: Option<f64>,
}

/// Matches every line of a section, in order, splitting multi-line modifiers as needed.
///
/// `category` is the item category, which some stat groups use to pick between members.
pub fn match_modifiers(
    section: &[String],
    data: &Data,
    category: Option<&str>,
) -> (ModifierType, Vec<MatchedStat>, Vec<String>) {
    let (kind, lines) = detect_type(section, data);
    let (stats, unknown) = match_lines(&lines, kind, data, category);
    (kind, stats, unknown)
}

/// PoE 2 modifier section matching.
///
/// Unlike PoE 1, a PoE 2 item can mix `(fractured)`, `(desecrated)`, and explicit lines in the
/// same section, while `(enchant)`, `(scourge)`, `(rune)`, `(added rune)`, and `Grants Skill:`
/// apply to the entire section.
pub fn match_modifiers_poe2(
    section: &[String],
    data: &Data,
    category: Option<&str>,
    rarity: Option<&str>,
    ref_name: Option<&str>,
) -> Vec<Modifier> {
    let grants_skill = data.strings().text("GRANTS_SKILL").ok();
    let section_kind = section.iter().find_map(|line| {
        if line.ends_with(" (enchant)") {
            Some(ModifierType::Enchant)
        } else if line.ends_with(" (scourge)") {
            Some(ModifierType::Scourge)
        } else if line.ends_with(" (added rune)") || line.ends_with(" (rune)") {
            Some(ModifierType::Rune)
        } else if grants_skill.is_some_and(|prefix| line.starts_with(prefix)) {
            Some(ModifierType::Skill)
        } else {
            None
        }
    });

    if let Some(kind) = section_kind {
        let lines: Vec<String> = section
            .iter()
            .map(|line| strip_line_suffix(line).1.to_owned())
            .collect();
        let (stats, unknown) = match_lines_with(&lines, kind, data, category, rarity, ref_name);
        if stats.is_empty() {
            return Vec::new();
        }
        return vec![Modifier {
            kind,
            slot: None,
            tier: None,
            stats,
            unknown,
        }];
    }

    let default_kind = if category == Some("Relic") {
        ModifierType::Sanctum
    } else {
        ModifierType::Explicit
    };

    // Group consecutive lines with the same modifier type so multi-line stats still match across
    // line breaks while mixed `(fractured)` / `(desecrated)` / explicit lines keep their ids.
    let mut groups: Vec<(ModifierType, Vec<String>)> = Vec::new();
    for line in section {
        let (detected, stripped) = strip_line_suffix(line);
        let kind = detected.unwrap_or(default_kind);
        if let Some((last_kind, lines)) = groups.last_mut()
            && *last_kind == kind
        {
            lines.push(stripped.to_owned());
        } else {
            groups.push((kind, vec![stripped.to_owned()]));
        }
    }

    let mut out = Vec::new();
    for (kind, lines) in groups {
        let (stats, unknown) = match_lines_with(&lines, kind, data, category, rarity, ref_name);
        if !stats.is_empty() {
            out.push(Modifier {
                kind,
                slot: None,
                tier: None,
                stats,
                unknown,
            });
        }
    }
    out
}

/// Matches lines whose modifier type is already known, which is how an advanced header is read.
pub fn match_lines(
    lines: &[String],
    kind: ModifierType,
    data: &Data,
    category: Option<&str>,
) -> (Vec<MatchedStat>, Vec<String>) {
    match_lines_with(lines, kind, data, category, None, None)
}

/// Like [`match_lines`], carrying optional item rarity and `refName` for PoE 2 stat resolvers.
pub fn match_lines_with(
    lines: &[String],
    kind: ModifierType,
    data: &Data,
    category: Option<&str>,
    rarity: Option<&str>,
    ref_name: Option<&str>,
) -> (Vec<MatchedStat>, Vec<String>) {
    let mut stats = Vec::new();
    let mut unknown = Vec::new();

    let mut start = 0;
    let mut reminder = false;
    'lines: while start < lines.len() {
        let line = &lines[start];
        if paren_left(line) {
            reminder = true;
        }
        if reminder {
            if paren_right(line) {
                reminder = false;
                start += 1;
                continue;
            }
            start += 1;
            continue;
        }

        // Try spans of one line, two lines, ... because some modifiers print their value on a
        // following line.
        let mut matched = None;
        let mut end = start;
        while end < lines.len() {
            let mut text = lines[start..=end].join("\n");
            let mut unscalable = false;
            if let Some(suffix) = unscalable_suffix(data)
                && let Some(stripped) = text.strip_suffix(suffix)
            {
                text = stripped.to_owned();
                unscalable = true;
            }

            if let Some(found) =
                try_parse_with(&text, unscalable, kind, data, category, rarity, ref_name)
            {
                matched = Some((found, end));
                break;
            }
            end += 1;
        }

        if let Some((found, end)) = matched {
            stats.push(found);
            start = end + 1;
            continue 'lines;
        }

        unknown.push(lines[start].clone());
        start += 1;
    }

    (stats, unknown)
}

/// Detects the modifier type from the suffixes the client appends, and removes them.
fn detect_type(section: &[String], _data: &Data) -> (ModifierType, Vec<String>) {
    for kind in [
        ModifierType::Scourge,
        ModifierType::Enchant,
        ModifierType::Implicit,
    ] {
        let Some(suffix) = kind.suffix() else {
            continue;
        };
        if !section.iter().any(|line| line.ends_with(suffix)) {
            continue;
        }
        let lines = section
            .iter()
            .map(|line| match line.strip_suffix(suffix) {
                Some(stripped) => stripped.to_owned(),
                None => line.clone(),
            })
            .collect();
        return (kind, lines);
    }

    (ModifierType::Explicit, section.to_vec())
}

fn paren_left(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('(') || line.starts_with('\u{ff08}')
}

fn paren_right(line: &str) -> bool {
    let line = line.trim_end();
    line.ends_with(')') || line.ends_with('\u{ff09}')
}

fn unscalable_suffix(data: &Data) -> Option<&str> {
    data.strings().text("UNSCALABLE_VALUE").ok()
}

/// Tries every placeholder variant of `line` and returns the stat that matched.
pub fn try_parse(
    line: &str,
    unscalable: bool,
    kind: ModifierType,
    data: &Data,
    category: Option<&str>,
) -> Option<MatchedStat> {
    try_parse_with(line, unscalable, kind, data, category, None, None)
}

/// Like [`try_parse`], carrying optional item rarity and `refName` for PoE 2 stat resolvers.
pub fn try_parse_with(
    line: &str,
    unscalable: bool,
    kind: ModifierType,
    data: &Data,
    category: Option<&str>,
    rarity: Option<&str>,
    ref_name: Option<&str>,
) -> Option<MatchedStat> {
    for (candidate, numbers) in placeholders(line) {
        let roll = if numbers.len() == 1 {
            Some(numbers[0].roll)
        } else {
            None
        };
        let Some(found) =
            data.resolve_with(&candidate, kind.as_str(), category, rarity, ref_name, roll)
        else {
            continue;
        };
        if !found.trade.ids.contains_key(kind.as_str()) {
            continue;
        }

        let stat = found.stat;
        let matcher = found.matcher;
        let mut values = numbers;

        if matcher.negate {
            // The trade site publishes the raw stat and the game prints its opposite, e.g.
            // "-#% to Fire Resistance" is "increased" in the data.
            for value in &mut values {
                value.roll = -value.roll;
                value.min = value.min.map(|min| -min);
                value.max = value.max.map(|max| -max);
            }
        }

        // "Uses remaining" is printed as the number of uses the item has left, but the trade site
        // counts the uses that are missing and never lets the minimum go below 1.
        if stat.ref_name == "# uses remaining"
            && let Some(first) = values.first_mut()
        {
            let max = first.max.unwrap_or(first.roll);
            first.min = Some(1.0);
            first.max = Some(max);
        }

        let mut legacy = false;
        for value in &mut values {
            let (Some(mut min), Some(mut max)) = (value.min, value.max) else {
                continue;
            };
            if min > max {
                // Legacy modifiers print the range the other way around.
                std::mem::swap(&mut min, &mut max);
            }
            if value.roll > max {
                max = value.roll;
                legacy = true;
            }
            if value.roll < min {
                min = value.roll;
                legacy = true;
            }
            value.min = Some(min);
            value.max = Some(max);
        }

        if values.is_empty()
            && let Some(value) = matcher.value
        {
            values.push(Number {
                roll: value,
                roll_str: String::from("#"),
                decimal: false,
                min: Some(value),
                max: Some(value),
            });
        }

        let is_option = found.trade.option;
        let (roll, option, text) = if is_option {
            (
                None,
                matcher.value.map(|value| value as i64),
                Some(matcher.string.clone()),
            )
        } else {
            let roll = if values.is_empty() {
                None
            } else {
                let value = average(values.iter().map(|value| value.roll));
                Some(Roll {
                    unscalable,
                    dp: stat.dp || values.iter().any(|value| value.decimal),
                    value,
                    min: average(values.iter().map(|value| value.min.unwrap_or(value.roll))),
                    max: average(values.iter().map(|value| value.max.unwrap_or(value.roll))),
                    legacy,
                })
            };
            (roll, None, None)
        };

        return Some(MatchedStat {
            stat: stat.ref_name.clone(),
            better: stat.better,
            dp: stat.dp,
            trade: found.trade,
            roll,
            option,
            text,
            localized: Some(matcher.string.clone()),
        });
    }

    None
}

/// Upstream `getRollOrMinmaxAvg`: two numbers are a "to" pair and average into one value.
fn average(values: impl Iterator<Item = f64>) -> f64 {
    let values: Vec<f64> = values.collect();
    if values.len() == 2 {
        (values[0] + values[1]) / 2.0
    } else {
        values[0]
    }
}

/// Every way the line can be read, in the order upstream tries them: literal numbers first, then
/// the placeholder variants, then the untouched line.
fn placeholders(line: &str) -> Vec<(String, Vec<Number>)> {
    let cleaned = line.replace("()", "").replace("(...)", "");
    let (with_hashes, positions, numbers) = scan_numbers(&cleaned);

    let mut out = Vec::new();
    if numbers.len() < MAP.len() {
        for replacement in MAP[numbers.len()] {
            let replacement: &[usize] = replacement;
            let mut result = String::with_capacity(with_hashes.len());
            let mut index = 0;
            for c in with_hashes.chars() {
                if c != '#' {
                    result.push(c);
                    continue;
                }
                match numbers.get(index) {
                    Some(number) if replacement.contains(&index) => {
                        result.push_str(&number.roll_str)
                    }
                    _ => result.push('#'),
                }
                index += 1;
            }
            let values = numbers
                .iter()
                .enumerate()
                .filter(|(index, _)| !replacement.contains(index))
                .map(|(_, number)| number.clone())
                .collect();
            out.push((result, values));
        }
    }

    // The untouched line, for stats that are written with their numbers in the game data.
    out.push((line.to_owned(), Vec::new()));
    let _ = positions;
    out
}

/// Placeholder maps from upstream: which numbers stay literal for a line with `n` numbers.
const MAP: [&[&[usize]]; 5] = [
    &[&[]],
    &[&[0], &[]],
    &[&[0, 1], &[0], &[1], &[]],
    &[&[0, 1, 2], &[1, 2], &[0, 2], &[0, 1], &[2], &[1], &[0]],
    &[
        &[0, 1, 2, 3],
        &[1, 2, 3],
        &[0, 2, 3],
        &[0, 1, 3],
        &[0, 1, 2],
        &[2, 3],
        &[1, 3],
        &[1, 2],
        &[0, 3],
        &[0, 2],
        &[0, 1],
    ],
];

/// Replaces every number with `#` and records what it was.
fn scan_numbers(text: &str) -> (String, Vec<(usize, usize)>, Vec<Number>) {
    let mut out = String::with_capacity(text.len());
    let mut positions = Vec::new();
    let mut numbers = Vec::new();
    let mut offset = 0;
    let mut previous: Option<char> = None;

    while offset < text.len() {
        let rest = &text[offset..];
        let can_start = previous != Some(')') && !previous.is_some_and(|c| c.is_ascii_digit());

        if can_start && let Some((number, length)) = number_at(rest) {
            numbers.push(number);
            positions.push((offset, offset + length));
            out.push('#');
            // Skip the whole number (and its range).
            let skipped = &rest[..length];
            previous = skipped.chars().next_back();
            offset += length;
            continue;
        }

        let c = rest.chars().next().expect("offset is inside the text");
        out.push(c);
        previous = Some(c);
        offset += c.len_utf8();
    }

    (out, positions, numbers)
}

/// Reads a number at the start of `text`, including its `(min-max)` range if it has one.
fn number_at(text: &str) -> Option<(Number, usize)> {
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        index += 1;
    }

    let digits_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digits_start {
        return None;
    }

    let mut decimal = false;
    if index + 1 < bytes.len() && bytes[index] == b'.' && bytes[index + 1].is_ascii_digit() {
        decimal = true;
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
    }

    let roll_str = text[..index].to_owned();
    let roll: f64 = roll_str.parse().ok()?;

    let mut min = None;
    let mut max = None;
    if let Some((parsed_min, parsed_max, length)) = range_at(&text[index..]) {
        min = Some(parsed_min);
        max = Some(parsed_max);
        index += length;
    }

    Some((
        Number {
            roll,
            roll_str,
            decimal,
            min,
            max,
        },
        index,
    ))
}

/// Parses `(min-max)` or `(value)` at the start of `text`, returning the length it consumed.
fn range_at(text: &str) -> Option<(f64, f64, usize)> {
    let inner = text.strip_prefix('(')?;
    let close = inner.find(')')?;
    let body = &inner[..close];
    if body.is_empty() {
        return None;
    }

    // The separating dash is the first one after the first character, so a negative minimum stays
    // part of the minimum.
    let (min, max) = match body.char_indices().skip(1).find(|(_, c)| *c == '-') {
        Some((index, _)) => (&body[..index], &body[index + 1..]),
        None => (body, body),
    };
    if min.is_empty() || max.is_empty() {
        return None;
    }

    Some((
        min.trim().parse().ok()?,
        max.trim().parse().ok()?,
        close + 2,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn data(lang: &str) -> Option<Data> {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        if !root.join(lang).join("items.ndjson").exists() {
            return None;
        }
        Some(Data::load(root, lang).expect("the snapshot loads"))
    }

    #[test]
    fn numbers_become_hashes() {
        let (text, _, numbers) = scan_numbers("+72 to maximum Life");
        assert_eq!(text, "# to maximum Life");
        assert_eq!(numbers.len(), 1);
        assert_eq!(numbers[0].roll, 72.0);
    }

    #[test]
    fn a_pair_of_numbers_keeps_its_shape() {
        let (text, _, numbers) = scan_numbers("Adds 10 to 20 Fire Damage");
        assert_eq!(text, "Adds # to # Fire Damage");
        assert_eq!(numbers.len(), 2);
    }

    #[test]
    fn a_dash_inside_prose_is_not_a_number() {
        let (text, _, numbers) = scan_numbers("x-y");
        assert_eq!(text, "x-y");
        assert!(numbers.is_empty());
    }

    #[test]
    fn ranges_are_captured() {
        let (_, _, numbers) = scan_numbers("Adds 10(5-15) to 20 Fire Damage");
        assert_eq!(numbers[0].roll, 10.0);
        assert_eq!(numbers[0].roll_str, "10");
        assert_eq!(numbers[0].min, Some(5.0));
        assert_eq!(numbers[0].max, Some(15.0));

        let (_, _, numbers) = scan_numbers("Grants 100(100-100) Experience");
        assert_eq!(numbers[0].max, Some(100.0));
    }

    #[test]
    fn placeholders_try_literal_numbers_first() {
        let variants = placeholders("Adds 10 to 20 Fire Damage");
        assert_eq!(variants[0].0, "Adds 10 to 20 Fire Damage");
        assert!(
            variants
                .iter()
                .any(|(text, _)| text == "Adds # to # Fire Damage")
        );
    }

    #[test]
    fn matches_life_and_resistance() {
        let Some(data) = data("en") else { return };

        let found = try_parse(
            "+72 to maximum Life",
            false,
            ModifierType::Explicit,
            &data,
            Some("Ring"),
        )
        .expect("life matches");
        assert_eq!(found.stat, "+# to maximum Life");
        assert_eq!(found.roll.expect("has a roll").value, 72.0);

        let found = try_parse(
            "+45% to Fire Resistance",
            false,
            ModifierType::Explicit,
            &data,
            Some("Ring"),
        )
        .expect("fire resistance matches");
        assert_eq!(found.stat, "+#% to Fire Resistance");
        assert_eq!(found.roll.expect("has a roll").value, 45.0);
    }

    #[test]
    fn a_modifier_type_the_stat_does_not_have_is_not_matched() {
        let Some(data) = data("en") else { return };
        assert!(
            try_parse(
                "+18% to all Elemental Resistances",
                false,
                ModifierType::Veiled,
                &data,
                Some("Ring"),
            )
            .is_none()
        );
    }

    #[test]
    fn rolls_come_from_the_game_data_ranges() {
        let Some(data) = data("en") else { return };
        let found = try_parse(
            "+72 to maximum Life",
            false,
            ModifierType::Explicit,
            &data,
            Some("Ring"),
        )
        .expect("matches");
        let roll = found.roll.expect("has a roll");
        assert!(roll.min <= roll.value && roll.value <= roll.max, "{roll:?}");
        // The printed value is inside the range, so this is not a legacy roll.
        assert!(!roll.legacy);
    }
}
