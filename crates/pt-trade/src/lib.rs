//! Price checks against the official Path of Exile trade site.
//!
//! Two pieces:
//!
//! - [`query`] turns a parsed [`pt_item::Item`] into the JSON body of a trade search: base type,
//!   rarity/category filters, the stat filters derived from the matched modifiers, and the relaxed
//!   roll bounds.
//! - [`pseudo`] derives the filters the site computes from several lines at once, like the total
//!   elemental resistance of a rare.
//! - [`api`] performs the search and fetches the first page of listings.
//!
//! The trade site is the only network dependency; no account, no cookies and no in-app browser are
//! involved, the overlay simply opens the search URL in the player's browser.

pub mod api;
pub mod bulk;
pub mod ninja;
pub mod pseudo;
pub mod query;

pub use api::{
    AccountStatus, CancelToken, Client, Error, GroupedListing, Notice, Pricing, SearchOutcome,
    SearchProgress, SearchResult,
};
pub use bulk::{
    BulkListing, BulkOffer, BulkOutcome, ExchangeQuery, ExchangeRequest, ExchangeSort,
    build_exchange_request, build_rate_request,
};
pub use ninja::{NinjaQuote, Poe2Overview, Poe2Rates, short_currency_label};
pub use pseudo::{PseudoChoice, PseudoSource, pseudo_choices};
pub use query::{
    CorruptedFilter, FilterOption, Filters, ListingAge, ListingStatus, PriceCurrency,
    PropertyChoice, PropertyKind, Query, QueryOptions, SanctifiedFilter, SearchRequest, StatChoice,
    StatFilter, StatGroup, build_query, build_query_full, build_query_with,
    build_query_with_options, build_query_with_status, default_choices, default_range,
    property_choices, property_display_value, stat_choices, supports_corrupted_filter,
};
