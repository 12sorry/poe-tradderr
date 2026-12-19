//! Advanced mod descriptions: the `{ ... }` headers the game writes for `Ctrl+Alt+C`.
//!
//! Plain copied text marks only implicits, enchants and scourge mods (with a suffix), so a crafted
//! or fractured line is indistinguishable from an explicit one. The advanced copy replaces those
//! suffixes with one header per modifier:
//!
//! ```text
//! { Master Crafted Prefix Modifier "Sprouting" (Tier: 1) — Life }
//! +20 to maximum Life
//! ```
//!
//! The header names the modifier type, which is what the trade ids are keyed by: the same printed
//! line is searched under `crafted.…`, `fractured.…` or `explicit.…`. This module reads the header
//! only; the stat lines under it are matched by [`crate::stats`], with the type handed in.
//!
//! Only the modifier type is used. Tier, mod name and tags are read by upstream to pick filters,
//! and are deliberately left out until something in this app needs them.

use pt_data::ClientStrings;

use crate::stats::ModifierType;

/// One modifier group of an advanced section: its type and the printed lines under its header.
#[derive(Debug, Clone, PartialEq)]
pub struct AdvancedGroup {
    pub kind: ModifierType,
    pub lines: Vec<String>,
}

/// True for an advanced mod header: `{ Prefix Modifier "…" (Tier: 1) }`.
pub fn is_header(line: &str) -> bool {
    line.starts_with('{') && line.ends_with('}')
}

/// Splits an advanced section into one group per header.
///
/// Returns `None` when the section does not start with a header, which is the case for every
/// plain-text section; the caller then keeps its usual single-modifier path. Only lines after a
/// header are kept: a header that no stat follows would otherwise end up as unknown item text.
pub fn split_section(section: &[String], strings: &ClientStrings) -> Option<Vec<AdvancedGroup>> {
    if !section.first().is_some_and(|line| is_header(line)) {
        return None;
    }

    let mut groups: Vec<AdvancedGroup> = Vec::new();
    for line in section {
        if is_header(line) {
            groups.push(AdvancedGroup {
                kind: kind_of(line, strings),
                lines: Vec::new(),
            });
        } else if let Some(group) = groups.last_mut() {
            group.lines.push(line.clone());
        }
    }
    Some(groups)
}

/// The modifier type a header names.
///
/// Unknown or untranslated labels fall back to explicit: the line is still under a header, so it
/// is at worst searched the way plain text would search it.
fn kind_of(header: &str, strings: &ClientStrings) -> ModifierType {
    let inner = header
        .strip_prefix('{')
        .and_then(|line| line.strip_suffix('}'))
        .unwrap_or(header);
    // The tags after the em dash (`— Life`) are not part of the label.
    let mod_text = inner.split('\u{2014}').next().unwrap_or(inner).trim();
    let label = type_label(mod_text);

    // Eldritch implicits carry their rank in parentheses, which the label keeps, so they are
    // recognised by the literal prefix of the client's own pattern instead of an exact match.
    if has_prefix(strings, "EATER_IMPLICIT", label) || has_prefix(strings, "EXARCH_IMPLICIT", label)
    {
        return ModifierType::Implicit;
    }

    // PoE 2 prefixes the modifier label with `Fractured`, `Desecrated`, or `Crafted`.
    for (key, kind) in [
        ("FRACTURED_MODIFIER", ModifierType::Fractured),
        ("DESECRATED_MODIFIER", ModifierType::Desecrated),
        ("CRAFTED_MODIFIER", ModifierType::Crafted),
    ] {
        if strings
            .text(key)
            .is_ok_and(|prefix| label.starts_with(prefix))
        {
            return kind;
        }
    }

    for (keys, kind) in [
        (
            &["CRAFTED_PREFIX", "CRAFTED_SUFFIX"][..],
            ModifierType::Crafted,
        ),
        (
            &["FRACTURED_PREFIX", "FRACTURED_SUFFIX"][..],
            ModifierType::Fractured,
        ),
        (
            &[
                "IMPLICIT_MODIFIER",
                "CORRUPTED_IMPLICIT",
                "VESTIGIAL_IMPLICIT",
            ][..],
            ModifierType::Implicit,
        ),
        (
            &["ENCHANT_MODIFIER", "CORRUPTED_MODIFIER"][..],
            ModifierType::Enchant,
        ),
    ] {
        if keys
            .iter()
            .any(|key| strings.text(key).is_ok_and(|text| text == label))
        {
            return kind;
        }
    }

    ModifierType::Explicit
}

/// The label part of a header: the quoted mod name and the tier/rank in parentheses are removed.
fn type_label(mod_text: &str) -> &str {
    let label = mod_text.split('"').next().unwrap_or(mod_text).trim();
    match label.find(" (") {
        // `(Tier: 1)` and `(Уровень: 1)` are the only unnamed parenthesised parts; a rank is a name
        // rather than a number, so an eldritch label survives this.
        Some(at) if label[at..].chars().any(|c| c.is_ascii_digit()) => label[..at].trim_end(),
        _ => label,
    }
}

/// True when `label` starts with the literal text in front of the pattern's first group.
fn has_prefix(strings: &ClientStrings, key: &str, label: &str) -> bool {
    let Ok((source, _)) = strings.pattern(key) else {
        return false;
    };
    let prefix = source.trim_start_matches('^');
    let prefix = prefix.split("\\(").next().unwrap_or(prefix).trim_end();
    !prefix.is_empty() && label.starts_with(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The headers this parser has keys for, in both languages.
    fn strings() -> ClientStrings {
        ClientStrings::parse(
            r#"export default {
                PREFIX_MODIFIER: 'Prefix Modifier',
                SUFFIX_MODIFIER: 'Suffix Modifier',
                CRAFTED_PREFIX: 'Master Crafted Prefix Modifier',
                CRAFTED_SUFFIX: 'Master Crafted Suffix Modifier',
                IMPLICIT_MODIFIER: 'Implicit Modifier',
                FRACTURED_PREFIX: 'Fractured Prefix Modifier',
                FRACTURED_SUFFIX: 'Fractured Suffix Modifier',
                CORRUPTED_IMPLICIT: 'Corruption Implicit Modifier',
                VESTIGIAL_IMPLICIT: 'Vestigial Implicit Modifier',
                EATER_IMPLICIT: /^Eater of Worlds Implicit Modifier \((?<rank>.+)\)$/,
                EXARCH_IMPLICIT: /^Searing Exarch Implicit Modifier \((?<rank>.+)\)$/
            }"#,
        )
        .expect("the test strings parse")
    }

    /// The same dictionary with the Russian labels, which is what the `ru` client writes.
    fn russian_strings() -> ClientStrings {
        ClientStrings::parse(
            r#"export default {
                CRAFTED_PREFIX: 'Ремесленное Свойство-префикс',
                IMPLICIT_MODIFIER: 'Собственное свойство',
                FRACTURED_PREFIX: 'Расколотое Свойство-префикс'
            }"#,
        )
        .expect("the test strings parse")
    }

    #[test]
    fn a_header_is_a_braced_line() {
        assert!(is_header("{ Prefix Modifier \"Rotund\" (Tier: 1) }"));
        assert!(!is_header("+72 to maximum Life"));
        assert!(!is_header("{ unterminated"));
    }

    #[test]
    fn the_header_names_the_modifier_type() {
        let strings = strings();
        assert_eq!(
            kind_of("{ Prefix Modifier \"Rotund\" (Tier: 1) — Life }", &strings),
            ModifierType::Explicit
        );
        assert_eq!(
            kind_of(
                "{ Master Crafted Prefix Modifier \"Sprouting\" (Tier: 1) — Life }",
                &strings
            ),
            ModifierType::Crafted
        );
        assert_eq!(
            kind_of(
                "{ Fractured Suffix Modifier \"of the Flatworm\" (Tier: 2) }",
                &strings
            ),
            ModifierType::Fractured
        );
        assert_eq!(
            kind_of("{ Implicit Modifier — Elemental }", &strings),
            ModifierType::Implicit
        );
        assert_eq!(
            kind_of("{ Eater of Worlds Implicit Modifier (Lesser) }", &strings),
            ModifierType::Implicit
        );
        // An unknown label is searched the way plain text would search it.
        assert_eq!(
            kind_of("{ Something New — Fire }", &strings),
            ModifierType::Explicit
        );
    }

    #[test]
    fn the_russian_labels_are_read_from_the_client_strings() {
        let strings = russian_strings();
        assert_eq!(
            kind_of(
                "{ Ремесленное Свойство-префикс \"Всходящий\" (Уровень: 1) — Здоровье }",
                &strings
            ),
            ModifierType::Crafted
        );
        assert_eq!(
            kind_of("{ Собственное свойство }", &strings),
            ModifierType::Implicit
        );
        assert_eq!(
            kind_of(
                "{ Расколотое Свойство-префикс \"Крепкий\" (Уровень: 3) }",
                &strings
            ),
            ModifierType::Fractured
        );
    }

    #[test]
    fn a_section_is_split_at_its_headers() {
        let strings = strings();
        let section: Vec<String> = [
            "{ Master Crafted Prefix Modifier \"Sprouting\" (Tier: 1) — Life }",
            "+20 to maximum Life",
            "{ Fractured Suffix Modifier \"of the Flatworm\" (Tier: 2) }",
            "+35% to Chaos Resistance",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let groups = split_section(&section, &strings).expect("the section is advanced");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].kind, ModifierType::Crafted);
        assert_eq!(groups[0].lines, ["+20 to maximum Life"]);
        assert_eq!(groups[1].kind, ModifierType::Fractured);
        assert_eq!(groups[1].lines, ["+35% to Chaos Resistance"]);

        assert!(split_section(&["+72 to maximum Life".to_owned()], &strings).is_none());
    }
}
