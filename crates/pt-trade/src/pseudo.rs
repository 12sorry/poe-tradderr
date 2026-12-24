//! Pseudo stats: one filter the trade site computes from several printed lines.
//!
//! A rare with `+45% to Fire Resistance` and `+38% to Cold Resistance` is priced by what it adds up
//! to, not by the pair of lines: the site can search `+#% total Elemental Resistance`, and that is
//! the question a buyer asks. This is a reduced port of the `pseudo` half of upstream's
//! `create-stat-filters.ts`, limited to the totals that decide a price: the resistances and maximum
//! life.
//!
//! A switched-on total replaces the lines it was built from, the way upstream does it. Asking for
//! the total and every line at once would only find the rare that rolled all of them, and no two
//! rares roll alike. The lines stay in the panel, switched off, so they can be turned back on.

use pt_data::{Data, Game, Stat};
use pt_item::{Influence, Item, ModifierType, Rarity, Roll};

use crate::query::default_range;

/// One printed line that feeds a pseudo total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PseudoSource {
    /// Index into [`Item::mods`].
    pub modifier: usize,
    /// Index into that modifier's `stats`.
    pub stat: usize,
}

/// A filter the trade site derives from several printed lines.
#[derive(Debug, Clone, PartialEq)]
pub struct PseudoChoice {
    /// The trade id, taken from the game data so a renamed stat cannot silently break a query.
    pub id: String,
    /// The line the panel shows, with the sum in it: `+137% total Elemental Resistance`.
    pub label: String,
    /// The lines the sum was built from.
    pub sources: Vec<PseudoSource>,
    /// Whether the filter goes into the query.
    pub include: bool,
    /// The lower bound in the units the game prints, or `None` for "no lower bound".
    pub min: Option<f64>,
    /// The upper bound in the units the game prints, or `None` for "no upper bound".
    pub max: Option<f64>,
}

/// A resistance printed as a line, and the elements it adds.
///
/// The count matters: `+#% to All Resistances` adds three times its value to the elemental total,
/// a single-element line once. That is what makes the total worth searching instead of the lines.
const RESISTANCES: [(&str, &[Element]); 12] = [
    (
        "+#% to All Resistances",
        &[Element::Fire, Element::Cold, Element::Lightning],
    ),
    (
        "+#% to all Elemental Resistances",
        &[Element::Fire, Element::Cold, Element::Lightning],
    ),
    ("+#% to Fire Resistance", &[Element::Fire]),
    ("+#% to Cold Resistance", &[Element::Cold]),
    ("+#% to Lightning Resistance", &[Element::Lightning]),
    (
        "+#% to Fire and Lightning Resistances",
        &[Element::Fire, Element::Lightning],
    ),
    (
        "+#% to Fire and Cold Resistances",
        &[Element::Fire, Element::Cold],
    ),
    (
        "+#% to Cold and Lightning Resistances",
        &[Element::Cold, Element::Lightning],
    ),
    ("+#% to Chaos Resistance", &[Element::Chaos]),
    (
        "+#% to Fire and Chaos Resistances",
        &[Element::Fire, Element::Chaos],
    ),
    (
        "+#% to Cold and Chaos Resistances",
        &[Element::Cold, Element::Chaos],
    ),
    (
        "+#% to Lightning and Chaos Resistances",
        &[Element::Lightning, Element::Chaos],
    ),
];

/// Ten strength is five life, so a strength line adds half its value to the life total.
const LIFE_ATTRIBUTES: [&str; 4] = [
    "+# to Strength",
    "+# to all Attributes",
    "+# to Strength and Intelligence",
    "+# to Strength and Dexterity",
];

const MANA_ATTRIBUTES: [&str; 4] = [
    "+# to Intelligence",
    "+# to all Attributes",
    "+# to Strength and Intelligence",
    "+# to Dexterity and Intelligence",
];

const STR_LINES: [&str; 4] = [
    "+# to Strength",
    "+# to all Attributes",
    "+# to Strength and Intelligence",
    "+# to Strength and Dexterity",
];
const DEX_LINES: [&str; 4] = [
    "+# to Dexterity",
    "+# to all Attributes",
    "+# to Strength and Dexterity",
    "+# to Dexterity and Intelligence",
];
const INT_LINES: [&str; 4] = [
    "+# to Intelligence",
    "+# to all Attributes",
    "+# to Strength and Intelligence",
    "+# to Dexterity and Intelligence",
];

fn matches_any(reference: &str, list: &[&str]) -> bool {
    let reference = reference.trim_start_matches('+');
    list.iter()
        .any(|candidate| candidate.trim_start_matches('+') == reference)
}

/// The largest total of each kind: the elemental sum, the five individual ones, and life.
///
/// Upstream keeps the elemental total and the life total switched on (`disabled: false`) and the
/// individual elemental totals off: the elemental total already covers them, and one filter is
/// worth more than four. Chaos is the exception on the panel — it is not part of the elemental
/// total — but it is off by default there too.
pub fn pseudo_choices(item: &Item, data: &Data) -> Vec<PseudoChoice> {
    let mut choices = Vec::new();
    let game = item.game;
    let attr_mult = if game == Game::Poe2 { 2.0 } else { 0.5 };

    total(
        &mut choices,
        item,
        data,
        "+#% total Elemental Resistance",
        None,
        |reference| {
            let count = elements_of(reference, game)?
                .iter()
                .filter(|element| **element != Element::Chaos)
                .count();
            (count > 0).then_some(count as f64)
        },
        true,
    );

    for (element, pseudo) in [
        (Element::Fire, "+#% total to Fire Resistance"),
        (Element::Cold, "+#% total to Cold Resistance"),
        (Element::Lightning, "+#% total to Lightning Resistance"),
    ] {
        total(
            &mut choices,
            item,
            data,
            pseudo,
            None,
            |reference| {
                elements_of(reference, game)?
                    .contains(&element)
                    .then_some(1.0)
            },
            false,
        );
    }

    // Chaos Resistance is not part of the elemental sum; like EE2, start it enabled unless every
    // contributing line comes from a socketed rune/augment.
    let before_chaos = choices.len();
    total(
        &mut choices,
        item,
        data,
        "+#% total to Chaos Resistance",
        None,
        |reference| {
            elements_of(reference, game)?
                .contains(&Element::Chaos)
                .then_some(1.0)
        },
        true,
    );
    if let Some(chaos) = choices.get_mut(before_chaos)
        && !chaos.sources.is_empty()
        && chaos
            .sources
            .iter()
            .all(|s| item.mods[s.modifier].kind == ModifierType::Rune)
    {
        chaos.include = false;
    }

    // The life rule needs a life line to exist at all: strength alone is not "maximum life".
    // PoE 2 grants 2 life per Strength (PoE 1 grants 0.5).
    total(
        &mut choices,
        item,
        data,
        "+# total maximum Life",
        Some("+# to maximum Life"),
        |reference| {
            let reference = reference.trim_start_matches('+');
            if reference == "# to maximum Life" {
                Some(1.0)
            } else if matches_any(reference, &LIFE_ATTRIBUTES) {
                Some(attr_mult)
            } else {
                None
            }
        },
        true,
    );

    // Remaining totals start switched off so fresh rare searches stay broad while remaining
    // available in one click inside the filter editor.
    for (pseudo_ref, lines) in [
        ("+# total to Strength", &STR_LINES[..]),
        ("+# total to Dexterity", &DEX_LINES[..]),
        ("+# total to Intelligence", &INT_LINES[..]),
    ] {
        total(
            &mut choices,
            item,
            data,
            pseudo_ref,
            None,
            |reference| matches_any(reference, lines).then_some(1.0),
            false,
        );
    }
    total(
        &mut choices,
        item,
        data,
        "+# total to all Attributes",
        None,
        |reference| (reference.trim_start_matches('+') == "# to all Attributes").then_some(1.0),
        false,
    );
    total(
        &mut choices,
        item,
        data,
        "+# total maximum Mana",
        Some("+# to maximum Mana"),
        |reference| {
            let trimmed = reference.trim_start_matches('+');
            if trimmed == "# to maximum Mana" {
                Some(1.0)
            } else if matches_any(trimmed, &MANA_ATTRIBUTES) {
                Some(attr_mult)
            } else {
                None
            }
        },
        false,
    );
    total(
        &mut choices,
        item,
        data,
        "+# total maximum Energy Shield",
        None,
        |reference| {
            (reference.trim_start_matches('+') == "# to maximum Energy Shield").then_some(1.0)
        },
        false,
    );
    total(
        &mut choices,
        item,
        data,
        "#% total increased maximum Energy Shield",
        None,
        |reference| {
            (reference.trim_start_matches('+') == "#% increased maximum Energy Shield")
                .then_some(1.0)
        },
        false,
    );
    total(
        &mut choices,
        item,
        data,
        "+#% total Attack Speed",
        None,
        |reference| {
            (reference.trim_start_matches('+') == "#% increased Attack Speed").then_some(1.0)
        },
        false,
    );
    total(
        &mut choices,
        item,
        data,
        "+#% total Cast Speed",
        None,
        |reference| (reference.trim_start_matches('+') == "#% increased Cast Speed").then_some(1.0),
        false,
    );

    // Movement Speed drives boot pricing in both games; enable by default unless it is a single
    // implicit line (matching EE2).
    let before_ms = choices.len();
    total(
        &mut choices,
        item,
        data,
        "#% increased Movement Speed",
        None,
        |reference| {
            (reference.trim_start_matches('+') == "#% increased Movement Speed").then_some(1.0)
        },
        true,
    );
    if let Some(ms) = choices.get_mut(before_ms)
        && ms.sources.len() == 1
        && item.mods[ms.sources[0].modifier].kind == ModifierType::Implicit
    {
        ms.include = false;
    }

    // PoE 2 Precursor Tablet `# uses remaining` pseudo total (exact minimum).
    if game == Game::Poe2 {
        let before_uses = choices.len();
        total(
            &mut choices,
            item,
            data,
            "# uses remaining",
            None,
            |reference| {
                (reference.ends_with("# use remaining") || reference.ends_with("# uses remaining"))
                    .then_some(1.0)
            },
            true,
        );
        if let Some(uses) = choices.get_mut(before_uses) {
            let exact: f64 = uses
                .sources
                .iter()
                .filter_map(|s| item.mods[s.modifier].stats[s.stat].roll.map(|r| r.value))
                .sum();
            uses.min = Some(exact);
            uses.max = None;
        }
    }

    // Influences are pseudo stats too, but they are not sums: `Has Shaper Influence` is a yes/no
    // question. Upstream leaves them switched off in the default preset, and so does this; the row
    // is visible so an influenced item can be narrowed with one click.
    for influence in &item.influences {
        let reference = influence_label(*influence);
        let Some(pseudo) = data.stat_by_ref(reference) else {
            continue;
        };
        let Some(id) = pseudo.filter_ids("pseudo").first() else {
            continue;
        };
        choices.push(PseudoChoice {
            id: id.clone(),
            label: printed(pseudo).to_owned(),
            sources: Vec::new(),
            include: false,
            min: None,
            max: None,
        });
    }

    choices
}

/// The pseudo stat the site uses for "this item carries that influence".
fn influence_label(influence: Influence) -> &'static str {
    match influence {
        Influence::Crusader => "Has Crusader Influence",
        Influence::Elder => "Has Elder Influence",
        Influence::Hunter => "Has Hunter Influence",
        Influence::Redeemer => "Has Redeemer Influence",
        Influence::Shaper => "Has Shaper Influence",
        Influence::Warlord => "Has Warlord Influence",
    }
}

/// Sums the lines `weight` accepts into the pseudo stat `pseudo_ref` names, and pushes the result.
fn total(
    choices: &mut Vec<PseudoChoice>,
    item: &Item,
    data: &Data,
    pseudo_ref: &str,
    required: Option<&str>,
    weight: impl Fn(&str) -> Option<f64>,
    include: bool,
) {
    let Some(pseudo) = data.pseudo_stat_by_ref(pseudo_ref) else {
        return;
    };
    let Some(id) = pseudo.filter_ids("pseudo").first() else {
        return;
    };

    if let Some(required) = required
        && !item
            .mods
            .iter()
            .flat_map(|modifier| &modifier.stats)
            .any(|stat| {
                stat.stat.trim_start_matches('+') == required.trim_start_matches('+')
                    && stat.roll.is_some()
            })
    {
        return;
    }

    let (mut value, mut min, mut max) = (0.0, 0.0, 0.0);
    let mut sources = Vec::new();
    for (modifier_index, modifier) in item.mods.iter().enumerate() {
        for (stat_index, stat) in modifier.stats.iter().enumerate() {
            let Some(multiplier) = weight(&stat.stat) else {
                continue;
            };
            let Some(roll) = stat.roll else {
                continue;
            };
            value += roll.value * multiplier;
            min += roll.min * multiplier;
            max += roll.max * multiplier;
            sources.push(PseudoSource {
                modifier: modifier_index,
                stat: stat_index,
            });
        }
    }

    // One line is a stat, not a total: upstream asks for at least two before calling a unique's
    // roll a total, and a single line is searched better by its own id.
    let least = if item.rarity == Some(Rarity::Unique) {
        2
    } else {
        1
    };
    if sources.len() < least {
        return;
    }

    let roll = Roll {
        unscalable: false,
        dp: pseudo.dp,
        value,
        min,
        max,
        legacy: false,
    };
    let (min, max) = default_range(roll, pseudo.better, item.rarity);
    choices.push(PseudoChoice {
        id: id.clone(),
        label: print(printed(pseudo), value, pseudo.dp),
        sources,
        include,
        min,
        max,
    });
}

/// The elements a resistance line adds, or `None` when the line is not a resistance.
/// Leading `+` is ignored so both PoE 1 (`+#% to ...`) and PoE 2 (`#% to ...`) match.
/// In PoE 2, `+#% to All Resistances` includes Chaos Resistance as well.
fn elements_of(reference: &str, game: Game) -> Option<&'static [Element]> {
    let reference = reference.trim_start_matches('+');
    if game == Game::Poe2 && reference == "#% to All Resistances" {
        return Some(&[
            Element::Fire,
            Element::Cold,
            Element::Lightning,
            Element::Chaos,
        ]);
    }
    RESISTANCES.iter().find_map(|(printed, elements)| {
        (printed.trim_start_matches('+') == reference).then_some(*elements)
    })
}

/// Puts the sum into the stat's printed shape: `+#% total Elemental Resistance` becomes
/// `+137% total Elemental Resistance`.
/// The stat as the game writes it, in the client's language: the first matcher is the printed form
/// with `#` where the roll goes, and the snapshot is per-language. The trade reference name is only
/// a fallback for a stat whose matcher list is empty.
fn printed(stat: &Stat) -> &str {
    stat.matchers
        .first()
        .map(|matcher| matcher.string.trim())
        .filter(|text| !text.is_empty())
        .unwrap_or(&stat.ref_name)
}

fn print(reference: &str, value: f64, dp: bool) -> String {
    let number = if dp {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    reference.replacen('#', &number, 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Element {
    Fire,
    Cold,
    Lightning,
    Chaos,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resistance_line_lists_the_elements_it_adds() {
        assert_eq!(
            elements_of("+#% to All Resistances", Game::Poe1),
            Some(&[Element::Fire, Element::Cold, Element::Lightning][..])
        );
        assert_eq!(
            elements_of("+#% to All Resistances", Game::Poe2),
            Some(
                &[
                    Element::Fire,
                    Element::Cold,
                    Element::Lightning,
                    Element::Chaos
                ][..]
            )
        );
        assert_eq!(
            elements_of("+#% to Lightning and Chaos Resistances", Game::Poe1),
            Some(&[Element::Lightning, Element::Chaos][..])
        );
        assert_eq!(elements_of("+# to maximum Life", Game::Poe1), None);
    }

    #[test]
    fn the_sum_takes_the_place_of_the_hash() {
        assert_eq!(
            print("+#% total Elemental Resistance", 137.0, false),
            "+137% total Elemental Resistance"
        );
        assert_eq!(
            print("+# total maximum Life", 72.0, false),
            "+72 total maximum Life"
        );
    }
}
