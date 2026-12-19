//! Pure text formatting and filter-bound helpers for the overlay panel and CLI.

use pt_trade::SearchOutcome;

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

/// The median line under the cheapest price, with unique seller count appended when known.
pub(crate) fn median_with_sellers_text(
    lang: &Lang,
    outcome: &SearchOutcome,
    rate: Option<MarketRate>,
) -> String {
    let median = median_text(lang, outcome, rate);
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
/// With today's rate, chaos and divine listings pool into one number, which is what makes a thin
/// market readable. The number is quoted in chaos so items priced in different currencies can be
/// compared, and a divine equivalent is added once it reaches one divine, because "2 divine" reads
/// better than "360 chaos".
pub(crate) fn median_text(
    lang: &Lang,
    outcome: &SearchOutcome,
    rate: Option<MarketRate>,
) -> String {
    match rate {
        Some(MarketRate::Poe1(chaos_per_divine))
            if chaos_per_divine.is_finite() && chaos_per_divine > 0.0 =>
        {
            if let Some(chaos) = outcome.median_chaos(chaos_per_divine) {
                return if chaos >= chaos_per_divine {
                    lang.f2(
                        "pt.median_chaos_divine",
                        amount_text(chaos),
                        amount_text(chaos / chaos_per_divine),
                    )
                } else {
                    lang.f1("pt.median_chaos", amount_text(chaos))
                };
            }
        }
        Some(MarketRate::Poe2(rates)) if rates.is_valid() => {
            if let Some(exalted) = outcome.median_exalted(&rates) {
                return if exalted >= rates.exalted_per_divine {
                    lang.f2(
                        "pt.median_exalted_divine",
                        amount_text(exalted),
                        amount_text(exalted / rates.exalted_per_divine),
                    )
                } else {
                    lang.f1("pt.median_exalted", amount_text(exalted))
                };
            }
        }
        _ => {}
    }

    match outcome.median_price() {
        Some((amount, currency)) => lang.f2("pt.median", amount_text(amount), currency),
        // Too few listings of one currency to say anything useful; the count line already tells the
        // player how thin the market is.
        None => String::new(),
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
        assert_eq!(
            median_text(&Lang::english(), &mixed, Some(MarketRate::Poe1(180.0))),
            "~180 chaos median (1 divine)"
        );

        // Without the rate there are not three comparable prices, so there is no median line.
        assert_eq!(median_text(&Lang::english(), &mixed, None), "");

        // The fallback percent-style median still works in one currency.
        let divines = market(vec![
            priced(1.0, "divine"),
            priced(2.0, "divine"),
            priced(4.0, "divine"),
        ]);
        assert_eq!(
            median_text(&Lang::english(), &divines, None),
            "~2 divine median"
        );
        assert_eq!(
            median_text(&Lang::english(), &divines, Some(MarketRate::Poe1(180.0))),
            "~360 chaos median (2 divine)"
        );

        let poe2 = market(vec![
            priced(100.0, "exalted"),
            priced(20.0, "chaos"),
            priced(1.0, "divine"),
        ]);
        let rates = Poe2Rates {
            exalted_per_divine: 200.0,
            chaos_per_divine: 20.0,
        };
        assert_eq!(
            median_text(&Lang::english(), &poe2, Some(MarketRate::Poe2(rates))),
            "~200 exalted median (1 divine)"
        );
    }

    #[test]
    fn a_median_ignores_currencies_the_rate_does_not_cover() {
        let thin = market(vec![
            priced(3.0, "alchemy"),
            priced(10.0, "chaos"),
            priced(12.0, "chaos"),
        ]);
        // Only two listings are in a currency the rate converts, which is not a market.
        assert_eq!(
            median_text(&Lang::english(), &thin, Some(MarketRate::Poe1(180.0))),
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
            median_text(&Lang::english(), &alchemy, Some(MarketRate::Poe1(0.0))),
            "~12 chaos median"
        );
        assert_eq!(
            median_text(&Lang::english(), &alchemy, Some(MarketRate::Poe1(f64::NAN))),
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
            median_with_sellers_text(&Lang::english(), &outcome, None),
            "~12 chaos median · 2 sellers"
        );
    }

    #[test]
    fn stat_name_preserves_tier_prefix_and_strips_filler_words() {
        assert_eq!(stat_name("[T1] +72 to maximum Life"), "T1 Maximum Life");
        assert_eq!(stat_name("[T2] +40 к уклонению"), "T2 Уклонению");
        assert_eq!(stat_name("+35% to Fire Resistance"), "Fire Resistance");
    }
}
