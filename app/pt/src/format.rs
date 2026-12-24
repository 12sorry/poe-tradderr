//! Pure text formatting and filter-bound helpers for the overlay panel and CLI.

use pt_data::Game;
use pt_trade::{PriceCurrency, SearchOutcome, short_currency_label};

use crate::cache::MarketRate;
use crate::lang::Lang;

/// An empty field means "no bound"; anything else has to be a number.
pub(crate) fn bound(text: &str, label: &str, lang: &Lang) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<f64>()
        .map(Some)
        .map_err(|_| lang.f2("pt.not_a_number", format!("{text:?}"), label))
}

pub(crate) fn bound_text(value: Option<f64>) -> String {
    value.map(|value| format!("{value}")).unwrap_or_default()
}

/// 20 % further from zero: a lower minimum admits weaker copies, and a negative one has to move
/// towards minus infinity to do the same. Rounded to two decimals so 100 becomes 80, not
/// 79.99999999999999.
pub(crate) fn loosened(min: f64) -> f64 {
    ((min - 0.2 * min.abs()) * 100.0).round() / 100.0
}

/// A printed modifier starts with its own roll ("+35% to Fire Resistance") and optionally a tier
/// prefix ("[T1] "); the chip already shows the bound, so the roll and filler words are dropped
/// while keeping the tier marker concise ("T1 Fire Resistance").
pub(crate) fn stat_name(printed: &str) -> String {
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
pub(crate) fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Trims a label to `limit` characters, with an ellipsis when it had to cut.
pub(crate) fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// Smart headline price matching EE2's `autoCurrency` plus price-fix outlier guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeadlinePrice {
    pub(crate) primary: String,
    pub(crate) original: Option<String>,
    pub(crate) warning: Option<String>,
}

/// Formats an amount already expressed in `target` currency, promoting values near or above
/// 1 divine (≥ 0.94 div) to `divine` when `auto_divine` is enabled (matching EE2 `autoCurrency`).
pub(crate) fn format_auto_price(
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
pub(crate) fn headline_price(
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
pub(crate) fn median_with_sellers_text(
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
pub(crate) fn median_text(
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
pub(crate) fn format_listing_price(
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
pub(crate) fn price_amount_text(amount: f64) -> String {
    if amount.abs() > 0.0 && amount.abs() < 0.1 {
        rate_text(amount)
    } else {
        amount_text(amount)
    }
}

/// A unit rate needs more precision than a price: one chaos is 0.0055 divine, and rounding that to
/// "0.01" would be a different trade.
pub(crate) fn rate_text(rate: f64) -> String {
    let decimals = if rate >= 1.0 { 2 } else { 4 };
    let text = format!("{rate:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `1` instead of `1.00`, and `42.5` instead of `42.50`: prices are read at a glance, so only
/// meaningful decimals are shown.
pub(crate) fn amount_text(amount: f64) -> String {
    if (amount - amount.round()).abs() < 0.005 {
        return format!("{amount:.0}");
    }
    let text = format!("{amount:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Turns a trade-site error into the sentence the price block shows. The rate limit is the one
/// answer whose wait time matters, so it is spelled out instead of being retried silently.
pub(crate) fn error_text(error: &pt_trade::Error, lang: &Lang) -> String {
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
}
