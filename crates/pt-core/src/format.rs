//! Pure text formatting and filter-bound helpers for the overlay panel and CLI.

use pt_data::Game;
use pt_trade::{PriceCurrency, SearchOutcome, short_currency_label};

use crate::cache::MarketRate;
use crate::lang::Lang;

/// An empty field means "no bound"; anything else has to be a number.
pub fn bound(text: &str, label: &str, lang: &Lang) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<f64>()
        .map(Some)
        .map_err(|_| lang.f2("pt.not_a_number", format!("{text:?}"), label))
}

pub fn bound_text(value: Option<f64>) -> String {
    value.map(|value| format!("{value}")).unwrap_or_default()
}

/// 20 % further from zero: a lower minimum admits weaker copies, and a negative one has to move
/// towards minus infinity to do the same. Rounded to two decimals so 100 becomes 80, not
/// 79.99999999999999.
pub fn loosened(min: f64) -> f64 {
    ((min - 0.2 * min.abs()) * 100.0).round() / 100.0
}

/// A printed modifier starts with its own roll ("+35% to Fire Resistance") and optionally a tier
/// prefix ("[T1] "); the chip already shows the bound, so the roll and filler words are dropped
/// while keeping the tier marker concise ("T1 Fire Resistance").
pub fn stat_name(printed: &str) -> String {
    let (tier, body) = if let Some(rest) = printed.strip_prefix("[T")
        && let Some((digits, after)) = rest.split_once("] ")
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        (Some(digits), after)
    } else {
        (None, printed)
    };
    let name = body.trim_start_matches(|c: char| {
        c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | '%' | ' ')
    });
    let name = ["increased ", "reduced ", "more ", "less "]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    let name = name
        .strip_prefix("to ")
        .or_else(|| name.strip_prefix("к "))
        .unwrap_or(name)
        .trim();
    if name.is_empty() {
        return printed.to_owned();
    }
    let formatted = sentence_case(name);
    match tier {
        Some(digits) => format!("T{digits} {formatted}"),
        None => formatted,
    }
}

/// `energy shield` -> `Energy shield`: the property labels are written lowercase so they read as a
/// value ("armour 420"), but a row label starts a line.
pub fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Trims a label to `limit` characters, with an ellipsis when it had to cut.
pub fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// Smart headline price matching EE2's `autoCurrency` plus price-fix outlier guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlinePrice {
    pub primary: String,
    pub original: Option<String>,
    pub warning: Option<String>,
}

/// Formats an amount already expressed in `target` currency, promoting values near or above
/// 1 divine (≥ 0.94 div) to `divine` when `auto_divine` is enabled (matching EE2 `autoCurrency`).
pub fn format_auto_price(
    amount_in_target: f64,
    target: &str,
    auto_divine: bool,
    rate: Option<&MarketRate>,
    prefix: &str,
) -> (String, Option<String>) {
    if auto_divine
        && target != "divine"
        && let Some(rate) = rate
        && rate.is_valid()
        && let Some(per_divine) = rate.convert(1.0, "divine", target)
        && per_divine > 0.0
    {
        let divines = amount_in_target / per_divine;
        if divines >= 0.94 {
            let display_div = if divines <= 1.06 {
                String::from("1")
            } else {
                price_amount_text(divines)
            };
            return (
                format!("{prefix}{display_div} divine"),
                Some(format!("~{} {target}", price_amount_text(amount_in_target))),
            );
        }
    }
    (
        format!("{prefix}{} {target}", price_amount_text(amount_in_target)),
        None,
    )
}

/// Builds the headline price block: uses EE2 `autoCurrency` on the cheapest active listing, or
/// promotes the median when an extreme outlier / non-standard currency flood looks price-fixed.
pub fn headline_price(
    lang: &Lang,
    outcome: &SearchOutcome,
    rate: Option<&MarketRate>,
    currency: PriceCurrency,
    game: Game,
) -> Option<HeadlinePrice> {
    let target = currency.primary_unit(game);
    let auto_divine = matches!(
        currency,
        PriceCurrency::ExaltedDivine | PriceCurrency::ChaosDivine
    );
    let active = outcome.active_listings();
    let cheapest_listing = active
        .iter()
        .find(|l| l.amount.is_some() && l.currency.is_some())?;
    let cheapest_formatted = format_listing_price(cheapest_listing, target, rate)?;

    let valid_rate = rate.filter(|r| r.is_valid());
    let price_fixed = outcome.is_likely_price_fixed(|amount, cur| {
        valid_rate
            .and_then(|r| r.convert(amount, cur, target))
            .or_else(|| (cur == target).then_some(amount))
    });

    if price_fixed
        && let Some(med) = valid_rate
            .and_then(|r| outcome.median_converted(|amount, cur| r.convert(amount, cur, target)))
            .or_else(|| {
                outcome
                    .median_price()
                    .filter(|(_, cur)| *cur == target)
                    .map(|(v, _)| v)
            })
    {
        let (primary, original) = format_auto_price(med, target, auto_divine, valid_rate, "~");
        let warning = Some(lang.f1("pt.price_fix_hint", &cheapest_formatted.0));
        return Some(HeadlinePrice {
            primary,
            original,
            warning,
        });
    }

    if let Some(rate_ref) = valid_rate
        && let Some(amount) = cheapest_listing.amount
        && let Some(cur) = cheapest_listing.currency.as_deref()
        && let Some(in_target) = rate_ref.convert(amount, cur, target)
    {
        let prefix = if cur == target { "" } else { "~" };
        let (primary, auto_orig) =
            format_auto_price(in_target, target, auto_divine, Some(rate_ref), prefix);
        let original = if cur == "divine" && primary.ends_with(" divine") {
            auto_orig
        } else if cur != target {
            Some(format!(
                "{} {}",
                price_amount_text(amount),
                short_currency_label(cur)
            ))
        } else {
            auto_orig
        };
        return Some(HeadlinePrice {
            primary,
            original,
            warning: None,
        });
    }

    Some(HeadlinePrice {
        primary: cheapest_formatted.0,
        original: cheapest_formatted.1,
        warning: None,
    })
}

/// The median line under the cheapest price, with unique seller count appended when known.
pub fn median_with_sellers_text(
    lang: &Lang,
    outcome: &SearchOutcome,
    rate: Option<&MarketRate>,
    target: &str,
) -> String {
    let median = median_text(lang, outcome, rate, target);
    let sellers = outcome.unique_sellers();
    if sellers == 0 {
        return median;
    }
    let sellers_text = lang.count("pt.sellers", sellers as u64);
    if median.is_empty() {
        sellers_text
    } else {
        format!("{median} · {sellers_text}")
    }
}

/// The median line under the cheapest price.
///
/// With today's rate, listings priced in supported currencies pool into one number in `target`,
/// and a divine equivalent is added when `target` is not `divine` and the median reaches at least
/// one divine.
pub fn median_text(
    lang: &Lang,
    outcome: &SearchOutcome,
    rate: Option<&MarketRate>,
    target: &str,
) -> String {
    if let Some(rate) = rate
        && rate.is_valid()
        && let Some(value) =
            outcome.median_converted(|amount, cur| rate.convert(amount, cur, target))
    {
        if target != "divine"
            && let Some(divines) = rate.convert(value, target, "divine")
            && divines >= 1.0
        {
            return lang.f3(
                "pt.median_divine",
                price_amount_text(value),
                target,
                amount_text(divines),
            );
        }
        return lang.f2("pt.median", price_amount_text(value), target);
    }

    match outcome.median_price() {
        Some((amount, currency)) => lang.f2(
            "pt.median",
            price_amount_text(amount),
            short_currency_label(currency),
        ),
        // Too few listings of one currency to say anything useful; the count line already tells the
        // player how thin the market is.
        None => String::new(),
    }
}

/// Formats a listing price in `target` currency when a conversion rate is available, returning
/// `(primary, original_if_converted)`.
pub fn format_listing_price(
    listing: &pt_trade::Pricing,
    target: &str,
    rate: Option<&MarketRate>,
) -> Option<(String, Option<String>)> {
    let amount = listing.amount?;
    let raw_currency = listing.currency.as_deref()?;
    let label = short_currency_label(raw_currency);
    if raw_currency == target {
        return Some((format!("{} {label}", price_amount_text(amount)), None));
    }
    if let Some(converted) = rate.and_then(|rate| rate.convert(amount, raw_currency, target)) {
        return Some((
            format!("~{} {target}", price_amount_text(converted)),
            Some(format!("{} {label}", price_amount_text(amount))),
        ));
    }
    Some((format!("{} {label}", price_amount_text(amount)), None))
}

/// Formats a price amount, keeping extra precision for small converted fractions (e.g. `0.0055`).
pub fn price_amount_text(amount: f64) -> String {
    if amount.abs() > 0.0 && amount.abs() < 0.1 {
        rate_text(amount)
    } else {
        amount_text(amount)
    }
}

/// A unit rate needs more precision than a price: one chaos is 0.0055 divine, and rounding that to
/// "0.01" would be a different trade.
pub fn rate_text(rate: f64) -> String {
    let decimals = if rate >= 1.0 { 2 } else { 4 };
    let text = format!("{rate:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `1` instead of `1.00`, and `42.5` instead of `42.50`: prices are read at a glance, so only
/// meaningful decimals are shown.
pub fn amount_text(amount: f64) -> String {
    if (amount - amount.round()).abs() < 0.005 {
        return format!("{amount:.0}");
    }
    let text = format!("{amount:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Compact badge shown in the header summary strip under the item title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSummaryBadge {
    pub text: String,
    pub accent: bool,
}

/// Builds concise EE2-style stat and state chips for the item summary strip.
///
/// Weapon DPS uses the actual tooltip values (never Q20-scaled).
pub fn item_summary_badges(item: &pt_item::Item, lang: &Lang) -> Vec<ItemSummaryBadge> {
    let mut badges = Vec::new();
    let props = item.properties;

    if let Some(aps) = props.attack_speed.filter(|v| *v > 0.0)
        && (props.physical_damage.is_some() || props.elemental_damage.is_some())
    {
        let pdps = props.physical_damage.filter(|v| *v > 0.0).unwrap_or(0.0) * aps;
        let edps = props.elemental_damage.filter(|v| *v > 0.0).unwrap_or(0.0) * aps;
        let total = pdps + edps;
        if pdps > 0.0 && edps > 0.0 {
            badges.push(ItemSummaryBadge {
                text: lang.f1("pt.badge.dps", format!("{total:.0}")),
                accent: false,
            });
            badges.push(ItemSummaryBadge {
                text: lang.f1("pt.badge.pdps", format!("{pdps:.0}")),
                accent: false,
            });
            badges.push(ItemSummaryBadge {
                text: lang.f1("pt.badge.edps", format!("{edps:.0}")),
                accent: false,
            });
        } else if pdps > 0.0 {
            badges.push(ItemSummaryBadge {
                text: lang.f1("pt.badge.pdps", format!("{pdps:.0}")),
                accent: false,
            });
        } else if edps > 0.0 {
            badges.push(ItemSummaryBadge {
                text: lang.f1("pt.badge.edps", format!("{edps:.0}")),
                accent: false,
            });
        }
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.aps", amount_text(aps)),
            accent: false,
        });
        if let Some(crit) = props.crit_chance.filter(|v| *v > 0.0) {
            badges.push(ItemSummaryBadge {
                text: lang.f1("pt.badge.crit", amount_text(crit)),
                accent: false,
            });
        }
    }

    for (val, key) in [
        (props.armour, "pt.badge.armour"),
        (props.evasion, "pt.badge.evasion"),
        (props.energy_shield, "pt.badge.es"),
        (props.ward, "pt.badge.ward"),
        (props.block, "pt.badge.block"),
        (props.spirit, "pt.badge.spirit"),
    ] {
        if let Some(v) = val.filter(|v| *v > 0.0) {
            badges.push(ItemSummaryBadge {
                text: lang.f1(key, format!("{v:.0}")),
                accent: false,
            });
        }
    }

    if let Some(level) = item.gem_level {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.level", level),
            accent: false,
        });
    }
    if let Some(tier) = item.waystone_tier {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.tier", tier),
            accent: false,
        });
    }
    if let Some(gem_sockets) = item.gem_sockets.filter(|v| *v > 0) {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.sockets", gem_sockets),
            accent: false,
        });
    }
    if let Some(charms) = item.charm_slots.filter(|v| *v > 0) {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.charms", charms),
            accent: false,
        });
    }
    if let Some(rune_sockets) = item.rune_sockets.filter(|v| *v > 0) {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.sockets", rune_sockets),
            accent: false,
        });
    }
    if let Some(links) = item.sockets.and_then(|s| s.linked) {
        badges.push(ItemSummaryBadge {
            text: format!("{links}L"),
            accent: true,
        });
    }

    if let Some(quality) = item.quality.filter(|v| *v > 0) {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.quality", quality),
            accent: false,
        });
    }
    if let Some(ilvl) = item.item_level {
        badges.push(ItemSummaryBadge {
            text: lang.f1("pt.badge.ilvl", ilvl),
            accent: false,
        });
    }
    if let Some(affixes) = item.affixes {
        badges.push(ItemSummaryBadge {
            text: lang.f2("pt.badge.affixes", affixes.prefixes, affixes.suffixes),
            accent: false,
        });
    }

    if let Some(corruption) = item.corruption {
        let key = if corruption.twice {
            "pt.badge.twice_corrupted"
        } else {
            "pt.badge.corrupted"
        };
        badges.push(ItemSummaryBadge {
            text: lang.text(key),
            accent: true,
        });
    }
    if item.is_sanctified {
        badges.push(ItemSummaryBadge {
            text: lang.text("pt.badge.sanctified"),
            accent: true,
        });
    }
    if item.is_mirrored {
        badges.push(ItemSummaryBadge {
            text: lang.text("pt.badge.mirrored"),
            accent: true,
        });
    }
    if item.is_fractured {
        badges.push(ItemSummaryBadge {
            text: lang.text("pt.badge.fractured"),
            accent: true,
        });
    }
    if item.is_split {
        badges.push(ItemSummaryBadge {
            text: lang.text("pt.badge.split"),
            accent: false,
        });
    }
    if item.is_synthesised {
        badges.push(ItemSummaryBadge {
            text: lang.text("pt.badge.synthesised"),
            accent: false,
        });
    }
    if item.is_unidentified {
        badges.push(ItemSummaryBadge {
            text: lang.text("pt.badge.unidentified"),
            accent: true,
        });
    }

    badges
}

/// Turns a trade-site error into the sentence the price block shows. The rate limit is the one
/// answer whose wait time matters, so it is spelled out instead of being retried silently.
pub fn error_text(error: &pt_trade::Error, lang: &Lang) -> String {
    match error {
        pt_trade::Error::RateLimited {
            retry_after: Some(seconds),
        } => lang.f1("pt.rate_limited_in", seconds),
        pt_trade::Error::RateLimited { retry_after: None } => lang.text("pt.rate_limited"),
        pt_trade::Error::Network(_) => error.to_string(),
        pt_trade::Error::Api { code, message } => lang.f2("pt.api_error", code, message),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pt_trade::Poe2Rates;

    #[test]
    fn amounts_drop_the_decimal_noise() {
        assert_eq!(amount_text(204.0), "204");
        assert_eq!(amount_text(42.5), "42.5");
        assert_eq!(amount_text(1.25), "1.25");
        assert_eq!(amount_text(1.2), "1.2");
    }

    #[test]
    fn a_unit_rate_keeps_the_digits_that_matter() {
        assert_eq!(rate_text(0.005_461), "0.0055");
        assert_eq!(rate_text(0.166_667), "0.1667");
        assert_eq!(rate_text(180.25), "180.25");
        assert_eq!(rate_text(2.0), "2");
        assert_eq!(rate_text(1234.56), "1234.56");
    }

    fn priced(amount: f64, currency: &str) -> pt_trade::Pricing {
        pt_trade::Pricing {
            amount: Some(amount),
            currency: Some(currency.to_owned()),
            account: String::from("seller"),
            character: None,
            status: pt_trade::AccountStatus::Online,
            is_instant_buyout: false,
            gone: false,
            in_demand: false,
            item_level: None,
            stack_size: None,
            corrupted: false,
            indexed: String::new(),
        }
    }

    fn market(listings: Vec<pt_trade::Pricing>) -> SearchOutcome {
        SearchOutcome {
            league: String::from("Covens"),
            query_id: String::new(),
            total: listings.len() as u32,
            listings,
            url: String::new(),
        }
    }

    /// A chaos listing and two divine ones describe the same market once the rate is known: the
    /// divine prices become chaos, the median is pooled, and the divine equivalent is spelled out.
    #[test]
    fn a_median_pools_chaos_and_divine_at_todays_rate() {
        let mixed = market(vec![
            priced(100.0, "chaos"),
            priced(2.0, "divine"),
            priced(1.0, "divine"),
        ]);
        let r180 = MarketRate::Poe1(180.0);
        assert_eq!(
            median_text(&Lang::english(), &mixed, Some(&r180), "chaos"),
            "~180 chaos median (1 divine)"
        );
        assert_eq!(
            median_text(&Lang::english(), &mixed, Some(&r180), "divine"),
            "~1 divine median"
        );

        // Without the rate there are not three comparable prices, so there is no median line.
        assert_eq!(median_text(&Lang::english(), &mixed, None, "chaos"), "");

        // The fallback percent-style median still works in one currency.
        let divines = market(vec![
            priced(1.0, "divine"),
            priced(2.0, "divine"),
            priced(4.0, "divine"),
        ]);
        assert_eq!(
            median_text(&Lang::english(), &divines, None, "chaos"),
            "~2 divine median"
        );
        assert_eq!(
            median_text(&Lang::english(), &divines, Some(&r180), "chaos"),
            "~360 chaos median (2 divine)"
        );

        let poe2 = market(vec![
            priced(100.0, "exalted"),
            priced(20.0, "chaos"),
            priced(1.0, "divine"),
        ]);
        let rates = MarketRate::Poe2(Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 20.0,
        });
        assert_eq!(
            median_text(&Lang::english(), &poe2, Some(&rates), "exalted"),
            "~200 exalted median (1 divine)"
        );
        assert_eq!(
            median_text(&Lang::english(), &poe2, Some(&rates), "chaos"),
            "~20 chaos median (1 divine)"
        );
        assert_eq!(
            median_text(&Lang::english(), &poe2, Some(&rates), "divine"),
            "~1 divine median"
        );
    }

    #[test]
    fn format_listing_price_converts_and_keeps_original() {
        let rates = MarketRate::Poe2(Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 20.0,
        });
        assert_eq!(
            format_listing_price(&priced(50.0, "exalted"), "exalted", Some(&rates)),
            Some((String::from("50 exalted"), None))
        );
        assert_eq!(
            format_listing_price(&priced(2.0, "divine"), "exalted", Some(&rates)),
            Some((String::from("~400 exalted"), Some(String::from("2 divine"))))
        );
        assert_eq!(
            format_listing_price(&priced(10.0, "exalted"), "divine", Some(&rates)),
            Some((
                String::from("~0.05 divine"),
                Some(String::from("10 exalted"))
            ))
        );
        assert_eq!(
            format_listing_price(&priced(2.0, "divine"), "exalted", None),
            Some((String::from("2 divine"), None))
        );
        assert_eq!(
            format_listing_price(&priced(1.0, "alch"), "exalted", Some(&rates)),
            Some((String::from("1 alch"), None))
        );
    }

    #[test]
    fn a_median_ignores_currencies_the_rate_does_not_cover() {
        let thin = market(vec![
            priced(3.0, "alchemy"),
            priced(10.0, "chaos"),
            priced(12.0, "chaos"),
        ]);
        let r180 = MarketRate::Poe1(180.0);
        let r0 = MarketRate::Poe1(0.0);
        let rnan = MarketRate::Poe1(f64::NAN);
        // Only two listings are in a currency the rate converts, which is not a market.
        assert_eq!(
            median_text(&Lang::english(), &thin, Some(&r180), "chaos"),
            ""
        );

        let alchemy = market(vec![
            priced(10.0, "chaos"),
            priced(12.0, "chaos"),
            priced(14.0, "chaos"),
            priced(3.0, "alchemy"),
        ]);
        // A zero or nonsensical rate must not produce a division by zero or a fake median.
        assert_eq!(
            median_text(&Lang::english(), &alchemy, Some(&r0), "chaos"),
            "~12 chaos median"
        );
        assert_eq!(
            median_text(&Lang::english(), &alchemy, Some(&rnan), "chaos"),
            "~12 chaos median"
        );
    }

    #[test]
    fn loosening_moves_a_minimum_towards_the_weaker_rolls() {
        assert_eq!(loosened(100.0), 80.0);
        assert_eq!(loosened(45.0), 36.0);
        assert_eq!(loosened(1.5), 1.2);
        // A negative minimum gets more negative, not closer to zero.
        assert_eq!(loosened(-10.0), -12.0);
        assert_eq!(loosened(0.0), 0.0);
    }

    #[test]
    fn median_with_sellers_appends_unique_account_count() {
        let mut a = priced(10.0, "chaos");
        a.account = String::from("alice");
        let mut b = priced(12.0, "chaos");
        b.account = String::from("bob");
        let mut c = priced(14.0, "chaos");
        c.account = String::from("alice");
        let outcome = market(vec![a, b, c]);
        assert_eq!(
            median_with_sellers_text(&Lang::english(), &outcome, None, "chaos"),
            "~12 chaos median · 2 sellers"
        );
    }

    #[test]
    fn stat_name_preserves_tier_prefix_and_strips_filler_words() {
        assert_eq!(stat_name("[T1] +72 to maximum Life"), "T1 Maximum Life");
        assert_eq!(stat_name("[T2] +40 к уклонению"), "T2 Уклонению");
        assert_eq!(stat_name("+35% to Fire Resistance"), "Fire Resistance");
    }

    #[test]
    fn headline_price_uses_auto_currency_and_guards_price_fixing() {
        let rates = MarketRate::Poe2(Poe2Rates {
            exalted_per_divine: 290.0,
            chaos_per_divine: 24.0,
        });
        let near_div = market(vec![
            priced(285.0, "exalted"),
            priced(290.0, "exalted"),
            priced(300.0, "exalted"),
        ]);
        let h = headline_price(
            &Lang::english(),
            &near_div,
            Some(&rates),
            PriceCurrency::ExaltedDivine,
            Game::Poe2,
        )
        .unwrap();
        assert_eq!(h.primary, "1 divine");
        assert_eq!(h.original.as_deref(), Some("~285 exalted"));
        assert!(h.warning.is_none());

        let exact_ex = headline_price(
            &Lang::english(),
            &near_div,
            Some(&rates),
            PriceCurrency::Exalted,
            Game::Poe2,
        )
        .unwrap();
        assert_eq!(exact_ex.primary, "285 exalted");

        let baited = market(vec![
            priced(3.0, "exalted"),
            priced(9.0, "exalted"),
            priced(10.0, "exalted"),
            priced(10.0, "exalted"),
            priced(10.0, "exalted"),
        ]);
        let b = headline_price(
            &Lang::english(),
            &baited,
            Some(&rates),
            PriceCurrency::ExaltedDivine,
            Game::Poe2,
        )
        .unwrap();
        assert_eq!(b.primary, "~10 exalted");
        assert!(
            b.warning.as_deref().unwrap_or("").contains("price-fix"),
            "expected price-fix warning: {:?}",
            b.warning
        );
    }

    fn base_item(game: Game) -> pt_item::Item {
        pt_item::Item {
            game,
            rarity: Some(pt_item::Rarity::Rare),
            category: Some(String::from("Crossbow")),
            name: String::from("Test"),
            base_type: None,
            info: pt_data::BaseType {
                name: String::from("Test"),
                ref_name: String::from("Test"),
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
            properties: pt_item::Properties::default(),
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
    fn item_summary_badges_cover_weapon_armour_and_states() {
        let en = Lang::english();
        let ru = Lang::load(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data")),
            "ru",
        );

        let mut weapon = base_item(Game::Poe2);
        weapon.properties.physical_damage = Some(60.0);
        weapon.properties.elemental_damage = Some(35.0);
        weapon.properties.attack_speed = Some(1.6);
        weapon.properties.crit_chance = Some(6.5);
        weapon.rune_sockets = Some(2);
        weapon.quality = Some(20);
        weapon.item_level = Some(79);
        weapon.affixes = Some(pt_item::AffixCounts {
            prefixes: 2,
            suffixes: 3,
        });
        let wb: Vec<String> = item_summary_badges(&weapon, &en)
            .into_iter()
            .map(|b| b.text)
            .collect();
        assert_eq!(
            wb,
            vec![
                "DPS 152",
                "pDPS 96",
                "eDPS 56",
                "APS 1.6",
                "Crit 6.5%",
                "2S",
                "Q20%",
                "ilvl 79",
                "P2 · S3"
            ]
        );

        let mut armour = base_item(Game::Poe2);
        armour.properties.armour = Some(420.0);
        armour.properties.energy_shield = Some(120.0);
        armour.properties.spirit = Some(45.0);
        armour.rune_sockets = Some(2);
        armour.quality = Some(20);
        armour.item_level = Some(82);
        armour.affixes = Some(pt_item::AffixCounts {
            prefixes: 2,
            suffixes: 3,
        });
        armour.is_fractured = true;
        let ab = item_summary_badges(&armour, &ru);
        let at: Vec<&str> = ab.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            at,
            vec![
                "Броня 420",
                "ЭЩ 120",
                "Дух 45",
                "2 гн.",
                "К-во 20%",
                "ур. 82",
                "П2 · С3",
                "Расколот"
            ]
        );
        assert!(ab.last().unwrap().accent);

        let mut six_link = base_item(Game::Poe1);
        six_link.sockets = Some(pt_item::Sockets {
            linked: Some(6),
            white: 0,
        });
        six_link.corruption = Some(pt_item::Corruption { twice: true });
        six_link.is_mirrored = true;
        let sb = item_summary_badges(&six_link, &en);
        assert_eq!(
            sb,
            vec![
                ItemSummaryBadge {
                    text: String::from("6L"),
                    accent: true,
                },
                ItemSummaryBadge {
                    text: String::from("2× Corrupted"),
                    accent: true,
                },
                ItemSummaryBadge {
                    text: String::from("Mirrored"),
                    accent: true,
                },
            ]
        );
    }
}
