//! Panel layout, height estimates, and widget rendering for [`App`].

use iced::widget::text::Wrapping;
use iced::widget::{Row, button, column, container, row, scrollable, space, text, text_input};
use iced::{Color, Element, Length, Padding};
use pt_data::Game;
use pt_trade::{BulkOutcome, ListingAge, PriceCurrency};

use crate::cache::{MarketRate, cached_divine_rate, cached_poe2_market_rate};
use crate::format::{
    amount_text, bound, format_listing_price, headline_price, median_with_sellers_text,
    price_amount_text, rate_text, shorten, stat_name,
};
use crate::lang::Lang;
use crate::theme::{
    ACCENT, DANGER, DIM, MONO, MUTED, SEMIBOLD, TEXT, TEXT_SUBTLE, age_color, button_chip,
    button_chip_inactive, button_filter_summary, button_plain, button_primary, button_secondary,
    card_style, filter_input_style, filter_row_active_style, panel_style, rule_strong_style,
    rule_style, scrollable_style,
};
use crate::{
    App, BULK_LISTINGS_SHOWN, FilterRow, LISTINGS_SHOWN, Message, PADDING, RowKind, SPACING,
    TradeState,
};

impl App {
    pub(crate) fn view(&self, window: iced::window::Id) -> Element<'_, Message> {
        if self.window_id != Some(window) {
            return container(column![]).into();
        }

        let mut content = column![self.title_view(), h_rule_strong()];

        if self.settings_open {
            content = content.push(self.settings_view());
        } else {
            if let Some(error) = &self.hotkey_error {
                content = content.push(
                    text(format!(
                        "! {}",
                        self.lang.f2("pt.hotkey_error", self.config.hotkey, error)
                    ))
                    .size(11)
                    .color(DANGER)
                    .wrapping(Wrapping::Word),
                );
            }

            if let Some(error) = &self.capture_error {
                content = content.push(
                    text(format!("! {error}"))
                        .size(11)
                        .color(DANGER)
                        .wrapping(Wrapping::Word),
                );
            }

            if self.parsed.as_ref().is_some_and(Result::is_ok) {
                content = content.push(self.price_view());
                if let Some(listings) = self.listings_view() {
                    content = content.push(h_rule());
                    content = content.push(listings);
                }
                if !self.filters.is_empty() {
                    content = content.push(h_rule());
                    content = content.push(self.filters_view());
                    if !self.filters_open {
                        content = content.push(space().height(Length::Fill));
                    }
                } else {
                    content = content.push(space().height(Length::Fill));
                }
            } else {
                content = content.push(self.empty_view());
                content = content.push(space().height(Length::Fill));
            }

            content = content.push(h_rule());
            content = content.push(self.actions_view());
        }

        if let Some(notice) = &self.notice {
            let line = if self.notice_is_error {
                format!("! {notice}")
            } else {
                notice.clone()
            };
            content = content.push(
                text(line)
                    .size(11)
                    .color(if self.notice_is_error { DANGER } else { MUTED })
                    .wrapping(Wrapping::Word),
            );
        }

        content = content.push(
            container(
                text(self.lang.f3(
                    "pt.hint",
                    self.config.hotkey,
                    self.config.lock_hotkey,
                    self.config.settings_hotkey,
                ))
                .size(9.5)
                .color(TEXT_SUBTLE)
                .wrapping(Wrapping::Word),
            )
            .width(Length::Fill)
            .padding([2, 0]),
        );

        container(content.spacing(SPACING as f32).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(PADDING as u16)
            .style(panel_style)
            .into()
    }

    pub(crate) fn style(&self, _theme: &iced::Theme) -> iced::theme::Style {
        // The surface itself stays transparent: the rounded panel below is the only thing painted,
        // so the game shows through its corners.
        iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: TEXT,
        }
    }

    fn compact_filters_header(&self) -> bool {
        self.panel_width < 490
    }

    fn title_view(&self) -> Element<'_, Message> {
        let (name, subtitle) = if self.settings_open {
            let path = crate::config::config_path()
                .map(|path| path.display().to_string())
                .unwrap_or_default();
            (self.lang.text("pt.settings"), path)
        } else {
            match &self.parsed {
                Some(Ok(item)) => {
                    let hint = self
                        .lang
                        .category_hint(item.rarity, item.category.as_deref());
                    let subtitle = match &item.base_type {
                        Some(base) if base != &item.name => format!("{hint} · {base}"),
                        _ => hint,
                    };
                    (item.name.clone(), subtitle)
                }
                Some(Err(_)) => (
                    self.lang.text("pt.unreadable"),
                    self.lang.text("pt.unreadable_hint"),
                ),
                None => (
                    self.lang.text("pt.no_item"),
                    if self.connection_error.is_some() {
                        self.lang.text("pt.no_window")
                    } else {
                        self.lang.f1("pt.hover_hint", self.config.hotkey)
                    },
                ),
            }
        };

        let settings_btn = button(text("◎").size(12).font(MONO))
            .padding([3, 7])
            .style(if self.settings_open {
                button_chip
            } else {
                button_secondary
            })
            .on_press(Message::ToggleSettings);

        row![
            column![
                text(name.to_uppercase())
                    .size(15)
                    .font(SEMIBOLD)
                    .color(TEXT)
                    .width(Length::Fill)
                    .wrapping(Wrapping::Word),
                text(subtitle)
                    .size(11)
                    .color(MUTED)
                    .width(Length::Fill)
                    .wrapping(Wrapping::Word),
            ]
            .spacing(2)
            .width(Length::Fill),
            row![
                text(self.game.label()).size(10).color(TEXT_SUBTLE),
                settings_btn,
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Start)
        .into()
    }

    /// The main answer: the cheapest listing, the median and the size of the market.
    fn price_view(&self) -> Element<'_, Message> {
        let inner: Element<'_, Message> = match &self.trade {
            TradeState::Idle if self.searching => row![
                text("•").size(12).color(ACCENT),
                text(self.lang.text("pt.searching")).size(12).color(MUTED),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into(),
            TradeState::Matched { total, .. } => row![
                text("•").size(12).color(ACCENT),
                text(self.lang.f1("pt.loading_prices", total))
                    .size(12)
                    .color(MUTED),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into(),
            TradeState::Idle => text(self.lang.text("pt.not_searched"))
                .size(12)
                .color(DIM)
                .into(),
            TradeState::Failed(error) => column![
                row![
                    text(format!("! {}", self.lang.text("pt.search_failed")))
                        .size(12)
                        .font(SEMIBOLD)
                        .color(DANGER),
                    space().width(Length::Fill),
                    button(text(self.lang.text("Retry")).size(11))
                        .padding([3, 8])
                        .style(button_secondary)
                        .on_press(Message::Refresh),
                ]
                .align_y(iced::Alignment::Center),
                text(error.clone())
                    .size(10)
                    .color(MUTED)
                    .wrapping(Wrapping::Word),
            ]
            .spacing(6)
            .into(),
            TradeState::Bulk(outcome) => {
                let wanted = if self.price_currency == PriceCurrency::Divine {
                    "divine"
                } else {
                    "chaos"
                };
                let preferred = outcome
                    .offers
                    .iter()
                    .find(|offer| offer.have == wanted && !offer.listings.is_empty())
                    .or_else(|| outcome.preferred());
                let cheapest = preferred.and_then(|offer| offer.listings.first());
                let item = self.item_name().unwrap_or("item");
                // The same stackable is quoted in both currencies; the second best rate is the
                // more useful line under the headline than a median skewed by joke offers.
                let other = outcome
                    .offers
                    .iter()
                    .filter(|offer| preferred.is_none_or(|picked| picked.have != offer.have))
                    .find_map(|offer| offer.listings.first().map(|listing| (listing, offer)));

                column![
                    row![
                        text(match (cheapest, preferred) {
                            (Some(listing), Some(offer)) =>
                                format!("{} {}", rate_text(listing.rate()), offer.have),
                            _ => self.lang.text("pt.no_offers"),
                        })
                        .size(30)
                        .font(MONO)
                        .color(TEXT),
                        space().width(Length::Fill),
                        self.loading_badge(),
                    ]
                    .align_y(iced::Alignment::Center),
                    text(match (cheapest, preferred) {
                        (Some(_), Some(offer)) => format!(
                            "{} · {}",
                            self.lang.f1("pt.per", item),
                            self.lang.count("pt.offers", offer.listings.len() as u64)
                        ),
                        _ => self.lang.text("pt.nothing_matched"),
                    })
                    .size(11)
                    .color(MUTED),
                    text(match other {
                        Some((listing, offer)) => format!(
                            "{} {} {} {} · {} · {}",
                            self.lang.text("pt.or"),
                            rate_text(listing.rate()),
                            offer.have,
                            self.lang.f1("pt.per", item),
                            self.lang.count("pt.offers", outcome.total as u64),
                            outcome.league
                        ),
                        None => format!(
                            "{} · {}",
                            self.lang.count("pt.offers", outcome.total as u64),
                            outcome.league
                        ),
                    })
                    .size(10)
                    .color(DIM)
                    .wrapping(Wrapping::Word),
                ]
                .spacing(2)
                .into()
            }
            TradeState::Ninja(quote) => {
                let target = self.price_currency.primary_unit(Game::Poe2);
                let (headline, secondary) = match target {
                    "divine" => (
                        format!("{} divine", price_amount_text(quote.divine)),
                        format!(
                            "~{} exalted · ~{} chaos",
                            price_amount_text(quote.exalted),
                            price_amount_text(quote.chaos)
                        ),
                    ),
                    "chaos" => (
                        format!("{} chaos", price_amount_text(quote.chaos)),
                        format!(
                            "~{} exalted · ~{} divine",
                            price_amount_text(quote.exalted),
                            price_amount_text(quote.divine)
                        ),
                    ),
                    _ => (
                        format!("{} exalted", price_amount_text(quote.exalted)),
                        format!(
                            "~{} divine · ~{} chaos",
                            price_amount_text(quote.divine),
                            price_amount_text(quote.chaos)
                        ),
                    ),
                };
                let footer = if quote.volume_divine > 0.0 {
                    format!(
                        "{} · {}",
                        self.lang.f1("pt.ninja_footer", &quote.league),
                        self.lang
                            .f1("pt.ninja_volume", amount_text(quote.volume_divine))
                    )
                } else {
                    self.lang.f1("pt.ninja_footer", &quote.league)
                };

                column![
                    row![
                        text(headline).size(30).font(MONO).color(TEXT),
                        space().width(Length::Fill),
                        self.loading_badge(),
                    ]
                    .align_y(iced::Alignment::Center),
                    text(secondary).size(11).color(MUTED),
                    text(footer).size(10).color(DIM).wrapping(Wrapping::Word),
                ]
                .spacing(2)
                .into()
            }
            TradeState::Ready(outcome) => {
                let rate = match self.game {
                    Game::Poe1 => cached_divine_rate(&outcome.league).map(MarketRate::Poe1),
                    Game::Poe2 => cached_poe2_market_rate(&outcome.league),
                };
                let target = self.price_currency.primary_unit(self.game);
                let head = headline_price(
                    &self.lang,
                    outcome,
                    rate.as_ref(),
                    self.price_currency,
                    self.game,
                );
                let median = median_with_sellers_text(&self.lang, outcome, rate.as_ref(), target);
                let warning = head.as_ref().and_then(|h| h.warning.clone());

                let headline: Element<'_, Message> = match head {
                    Some(h) if h.original.is_some() => row![
                        text(h.primary).size(30).font(MONO).color(TEXT),
                        text(format!("({})", h.original.unwrap_or_default()))
                            .size(12)
                            .font(MONO)
                            .color(MUTED),
                        space().width(Length::Fill),
                        self.loading_badge(),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center)
                    .into(),
                    Some(h) => row![
                        text(h.primary).size(30).font(MONO).color(TEXT),
                        space().width(Length::Fill),
                        self.loading_badge(),
                    ]
                    .align_y(iced::Alignment::Center)
                    .into(),
                    None => row![
                        text(self.lang.text("pt.no_price"))
                            .size(30)
                            .font(MONO)
                            .color(TEXT),
                        space().width(Length::Fill),
                        self.loading_badge(),
                    ]
                    .align_y(iced::Alignment::Center)
                    .into(),
                };

                let mut card = column![headline];
                if let Some(warning) = warning {
                    card = card.push(text(warning).size(10).color(ACCENT));
                }
                card.push(text(median).size(11).color(MUTED))
                    .push(
                        text(self.lang.count_with(
                            "pt.listings",
                            outcome.total as u64,
                            &outcome.league,
                        ))
                        .size(10)
                        .color(DIM)
                        .wrapping(Wrapping::Word),
                    )
                    .spacing(2)
                    .into()
            }
        };

        container(inner)
            .width(Length::Fill)
            .padding([12, 16])
            .style(card_style)
            .into()
    }

    /// A quiet "updating" marker while a search runs over an existing answer.
    fn loading_badge(&self) -> Element<'_, Message> {
        if self.searching {
            row![
                text("•").size(10).color(ACCENT),
                text(self.lang.text("pt.updating")).size(10).color(DIM),
            ]
            .spacing(4)
            .align_y(iced::Alignment::Center)
            .into()
        } else {
            space().into()
        }
    }

    /// Up to five listings, no scroll: a price check is the cheapest few, and the site link is the
    /// way to see the rest.
    fn listings_view(&self) -> Option<Element<'_, Message>> {
        if let TradeState::Bulk(outcome) = &self.trade {
            return Some(self.bulk_listings_view(outcome));
        }
        let TradeState::Ready(outcome) = &self.trade else {
            return None;
        };

        let mut block = column![
            text(self.lang.text("pt.cheapest").to_uppercase())
                .size(10)
                .font(SEMIBOLD)
                .color(DIM)
        ]
        .spacing(4);
        if outcome.listings.is_empty() {
            block = block.push(
                column![
                    text(self.lang.text("pt.nothing_matches"))
                        .size(12)
                        .color(MUTED),
                    text(self.lang.text("pt.widen_hint")).size(10).color(DIM),
                    button(text(self.lang.text("pt.widen")).size(11))
                        .padding([3, 8])
                        .style(button_secondary)
                        .on_press(Message::LoosenFilters),
                ]
                .spacing(6),
            );
        } else {
            let rate = match self.game {
                Game::Poe1 => cached_divine_rate(&outcome.league).map(MarketRate::Poe1),
                Game::Poe2 => cached_poe2_market_rate(&outcome.league),
            };
            let target = self.price_currency.primary_unit(self.game);
            for grouped in outcome.grouped_listings().into_iter().take(LISTINGS_SHOWN) {
                let listing = grouped.listing;
                let dot_color = if listing.is_instant_buyout {
                    ACCENT
                } else {
                    match listing.status {
                        pt_trade::AccountStatus::Online => MUTED,
                        pt_trade::AccountStatus::Afk => DIM,
                        pt_trade::AccountStatus::Offline => DANGER,
                    }
                };
                let mut price_row = row![text("●").size(8).color(dot_color)].spacing(6);
                match format_listing_price(listing, target, rate.as_ref()) {
                    Some((primary, Some(original))) => {
                        price_row = price_row
                            .push(text(primary).size(12).font(MONO).color(TEXT))
                            .push(text(format!("({original})")).size(10).font(MONO).color(DIM));
                    }
                    Some((primary, None)) => {
                        price_row = price_row.push(text(primary).size(12).font(MONO).color(TEXT));
                    }
                    None => {
                        price_row = price_row.push(text("—").size(12).font(MONO).color(TEXT));
                    }
                }
                if grouped.count > 1 {
                    price_row = price_row.push(
                        text(format!("×{}", grouped.count))
                            .size(10)
                            .font(MONO)
                            .color(ACCENT),
                    );
                }
                let mut meta = row![].spacing(8).align_y(iced::Alignment::Center);
                if let Some(ilvl) = listing.item_level {
                    meta = meta.push(text(format!("ilvl {ilvl}")).size(10).font(MONO).color(DIM));
                }
                meta = meta.push(
                    text(self.lang.age(listing.age_seconds()))
                        .size(10)
                        .color(age_color(listing.age_seconds())),
                );
                block = block.push(
                    container(
                        row![
                            price_row.align_y(iced::Alignment::Center),
                            space().width(Length::Fill),
                            meta,
                        ]
                        .align_y(iced::Alignment::Center)
                        .height(Length::Fixed(22.0)),
                    )
                    .padding([0, 4]),
                );
            }
        }
        Some(block.into())
    }

    /// The exchange offers, grouped by the currency they pay. Both buckets are shown so the
    /// player can compare the same stackable in chaos and in divine without another search.
    fn bulk_listings_view(&self, outcome: &BulkOutcome) -> Element<'_, Message> {
        let mut block =
            column![text(self.lang.text("pt.best_offers")).size(10).color(DIM)].spacing(6);
        if outcome.offers.is_empty() {
            block = block.push(
                column![
                    text(self.lang.text("pt.no_exchange")).size(12).color(MUTED),
                    text(self.lang.text("pt.try_refresh")).size(10).color(DIM),
                ]
                .spacing(6),
            );
        } else {
            for offer in &outcome.offers {
                block = block.push(
                    text(self.lang.f1("pt.paying", &offer.have))
                        .size(10)
                        .color(DIM),
                );
                for listing in offer.listings.iter().take(BULK_LISTINGS_SHOWN) {
                    block = block.push(
                        row![
                            text(format!("{} {}", rate_text(listing.rate()), offer.have))
                                .size(12)
                                .font(MONO)
                                .color(TEXT)
                                .width(Length::Fixed(150.0)),
                            text(format!(
                                "{} / {} · {}",
                                amount_text(listing.pay),
                                amount_text(listing.receive),
                                self.lang.f1("pt.stock", listing.stock)
                            ))
                            .size(10)
                            .color(MUTED),
                            space().width(Length::Fill),
                            text(self.lang.age(listing.age_seconds()))
                                .size(10)
                                .color(age_color(listing.age_seconds())),
                        ]
                        .align_y(iced::Alignment::Center)
                        .height(Length::Fixed(22.0)),
                    );
                }
            }
        }
        block.into()
    }

    fn item_name(&self) -> Option<&str> {
        match &self.parsed {
            Some(Ok(item)) => Some(item.name.as_str()),
            _ => None,
        }
    }

    /// The filters as a single collapsed line of chips, or the full editor when expanded.
    fn filters_view(&self) -> Element<'_, Message> {
        let active = self
            .filters
            .iter()
            .filter(|row| row.searchable && row.include)
            .count();
        let open = self.filters_open;

        let toggle = button(
            row![
                text(if open { "▾" } else { "▸" })
                    .size(11)
                    .color(TEXT_SUBTLE),
                text(self.lang.text("pt.filters").to_uppercase())
                    .size(10)
                    .font(SEMIBOLD)
                    .color(if open { TEXT } else { MUTED }),
                text(active.to_string()).size(10).color(if active > 0 {
                    ACCENT
                } else {
                    TEXT_SUBTLE
                }),
                space().width(Length::Fill),
                text(
                    self.lang
                        .text(if open { "widget.hide" } else { "widget.edit" })
                )
                .size(10)
                .color(TEXT_SUBTLE),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .padding([2, 0])
        .style(button_plain)
        .on_press(Message::ToggleFilters);

        let age_key = match self.listing_age {
            ListingAge::Any => "pt.age_filter.any",
            ListingAge::Hour1 => "pt.age_filter.1hour",
            ListingAge::Hours3 => "pt.age_filter.3hours",
            ListingAge::Hours12 => "pt.age_filter.12hours",
            ListingAge::Day1 => "pt.age_filter.1day",
            ListingAge::Days3 => "pt.age_filter.3days",
            ListingAge::Week1 => "pt.age_filter.1week",
            ListingAge::Weeks2 => "pt.age_filter.2weeks",
            ListingAge::Month1 => "pt.age_filter.1month",
            ListingAge::Months2 => "pt.age_filter.2months",
        };
        let age_active = self.listing_age != ListingAge::Any;
        let age_label = self.lang.text(age_key);
        let age_button = button(
            text(if age_active {
                format!("• {age_label}")
            } else {
                age_label
            })
            .size(10),
        )
        .padding([2, 6])
        .style(if age_active {
            button_chip
        } else {
            button_chip_inactive
        })
        .on_press(Message::CycleListingAge);

        let currency_key = match self.price_currency {
            PriceCurrency::Any => "pt.currency.any",
            PriceCurrency::ChaosDivine => "pt.currency.chaos_divine",
            PriceCurrency::ExaltedDivine => "pt.currency.exalted_divine",
            PriceCurrency::Chaos => "pt.currency.chaos",
            PriceCurrency::Exalted => "pt.currency.exalted",
            PriceCurrency::Divine => "pt.currency.divine",
        };
        let currency_active = self.price_currency != PriceCurrency::Any;
        let currency_label = self.lang.text(currency_key);
        let currency_button = button(
            text(if currency_active {
                format!("• {currency_label}")
            } else {
                currency_label
            })
            .size(10),
        )
        .padding([2, 6])
        .style(if currency_active {
            button_chip
        } else {
            button_chip_inactive
        })
        .on_press(Message::CyclePriceCurrency);

        let buyout_button = || {
            let label = self.lang.text("pt.instant_buyout");
            button(
                text(if self.instant_buyout {
                    format!("• {label}")
                } else {
                    label
                })
                .size(10),
            )
            .padding([2, 6])
            .style(if self.instant_buyout {
                button_chip
            } else {
                button_chip_inactive
            })
            .on_press(Message::ToggleInstantBuyout)
        };

        let can_relax_base = self
            .parsed
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .is_some_and(pt_trade::query::uses_category_search);
        let base_button = || {
            let key = if self.exact_base {
                "pt.exact_base"
            } else {
                "pt.category"
            };
            let label = self.lang.text(key);
            button(
                text(if self.exact_base {
                    format!("• {label}")
                } else {
                    label
                })
                .size(10),
            )
            .padding([2, 6])
            .style(if self.exact_base {
                button_chip
            } else {
                button_chip_inactive
            })
            .on_press(Message::ToggleExactBase)
        };

        let header: Element<'_, Message> = if self.compact_filters_header() {
            let mut chips: Vec<Element<'_, Message>> =
                vec![currency_button.into(), age_button.into()];
            if can_relax_base {
                chips.push(base_button().into());
            }
            if self.game == Game::Poe2 {
                chips.push(buyout_button().into());
            }
            column![toggle, Row::with_children(chips).spacing(6).wrap()]
                .spacing(6)
                .into()
        } else {
            let mut top = row![toggle, currency_button, age_button]
                .spacing(6)
                .align_y(iced::Alignment::Center);
            if can_relax_base {
                top = top.push(base_button());
            }
            if self.game == Game::Poe2 {
                top = top.push(buyout_button());
            }
            top.into()
        };

        let body: Element<'_, Message> = if open {
            let mut rows = column![].spacing(2);
            for (index, row) in self.filters.iter().enumerate() {
                rows = rows.push(filter_row(index, row, &self.lang, self.panel_width));
            }
            let padded = container(rows).padding(Padding {
                top: 2.0,
                right: 10.0,
                bottom: 2.0,
                left: 0.0,
            });
            scrollable(padded)
                .height(Length::Fill)
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(6).scroller_width(6),
                ))
                .style(scrollable_style)
                .into()
        } else {
            let chips: Vec<Element<'_, Message>> = self
                .filters
                .iter()
                .filter(|row| row.searchable && row.include)
                .map(|row| {
                    button(text(chip_text(row, &self.lang)).size(10).font(MONO))
                        .padding([2, 6])
                        .style(button_filter_summary)
                        .on_press(Message::ToggleFilters)
                        .into()
                })
                .collect();

            if chips.is_empty() {
                text(self.lang.text("pt.no_filters"))
                    .size(10)
                    .color(TEXT_SUBTLE)
                    .into()
            } else {
                Row::with_children(chips).spacing(6).wrap().into()
            }
        };

        if open {
            column![header, body].spacing(6).height(Length::Fill).into()
        } else {
            column![header, body].spacing(6).into()
        }
    }

    /// The capture and the actions that belong to the answer rather than to the item.
    fn actions_view(&self) -> Element<'_, Message> {
        let can_capture = !self.busy;
        let can_search = self.parsed.as_ref().is_some_and(Result::is_ok) && !self.searching;
        let can_open = matches!(
            self.trade,
            TradeState::Matched { .. }
                | TradeState::Ready(_)
                | TradeState::Bulk(_)
                | TradeState::Ninja(_)
        );

        let capture_label = if self.busy {
            self.lang.text("pt.capturing")
        } else if self.panel_width < 430 {
            self.config.hotkey.to_string()
        } else {
            self.lang.f1("pt.capture", self.config.hotkey)
        };
        let capture_btn = button(text(capture_label).size(11))
            .padding([4, 8])
            .style(button_primary)
            .on_press_maybe(can_capture.then_some(Message::Capture));

        let refresh_btn = button(text(self.lang.text("Refresh")).size(11))
            .padding([4, 8])
            .style(button_secondary)
            .on_press_maybe(can_search.then_some(Message::Refresh));

        let open_btn = button(text(self.lang.text("pt.open_browser_short")).size(11))
            .padding([4, 8])
            .style(button_secondary)
            .on_press_maybe(can_open.then_some(Message::OpenSearch));

        let copy_btn = button(text(self.lang.text("pt.copy_short")).size(11))
            .padding([4, 8])
            .style(button_secondary)
            .on_press_maybe(self.captured.as_ref().map(|_| Message::CopyCaptured));

        if self.panel_width < 380 {
            column![
                row![capture_btn, refresh_btn]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                row![open_btn, space().width(Length::Fill), copy_btn]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
            ]
            .spacing(6)
            .into()
        } else {
            row![
                capture_btn,
                refresh_btn,
                open_btn,
                space().width(Length::Fill),
                copy_btn,
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into()
        }
    }

    /// The details the title block has no room for: why the last capture failed, why the game is
    /// not connected, or the one caveat of the empty state. The title already names the state, so
    /// nothing here repeats it.
    fn empty_view(&self) -> Element<'_, Message> {
        let mut card = column![].spacing(6);

        match &self.parsed {
            Some(Err(error)) => {
                card = card.push(
                    text(error.clone())
                        .size(10)
                        .font(MONO)
                        .color(MUTED)
                        .wrapping(Wrapping::Word),
                );
            }
            _ if self.connection_error.is_some() => {
                if let Some(error) = &self.connection_error {
                    card = card.push(
                        text(error.clone())
                            .size(9)
                            .font(MONO)
                            .color(DIM)
                            .wrapping(Wrapping::Word),
                    );
                }
                card = card.push(
                    button(text(self.lang.text("pt.try_again")).size(11))
                        .padding([3, 8])
                        .style(button_secondary)
                        .on_press(Message::Reconnect),
                );
            }
            _ if self.capture_error.is_some() => {
                card = card.push(
                    text(self.lang.text("pt.nothing_copied"))
                        .size(10)
                        .color(DIM)
                        .wrapping(Wrapping::Word),
                );
            }
            _ => {
                card = card.push(
                    text(self.lang.text("pt.borderless"))
                        .size(10)
                        .color(DIM)
                        .wrapping(Wrapping::Word),
                );
            }
        }

        container(card)
            .width(Length::Fill)
            .padding(12)
            .style(card_style)
            .into()
    }
}

fn h_rule<'a>() -> Element<'a, Message> {
    container(space().height(Length::Fixed(1.0)))
        .width(Length::Fill)
        .style(rule_style)
        .into()
}

fn h_rule_strong<'a>() -> Element<'a, Message> {
    container(space().height(Length::Fixed(1.0)))
        .width(Length::Fill)
        .style(rule_strong_style)
        .into()
}

/// One filter line. Clicking anywhere on the marker or label toggles the filter; `min`/`max`
/// sit inside the inputs as placeholders so more stat names fit on a single row.
fn filter_row<'a>(
    index: usize,
    row: &'a FilterRow,
    lang: &'a Lang,
    panel_width: i32,
) -> Element<'a, Message> {
    let next_include = !row.include;
    let active = row.searchable && row.include;
    let marker = || {
        text(if active { "■" } else { "□" })
            .size(11)
            .font(MONO)
            .color(if active { ACCENT } else { TEXT_SUBTLE })
    };

    let label = || {
        text(row.label.clone())
            .size(11)
            .font(MONO)
            .color(if active { TEXT } else { TEXT_SUBTLE })
            .wrapping(Wrapping::Word)
            .width(Length::Fill)
    };

    let wrap_row = |inner: Element<'a, Message>| -> Element<'a, Message> {
        let styled = container(inner).width(Length::Fill).padding([3, 4]);
        if active {
            styled.style(filter_row_active_style).into()
        } else {
            styled.into()
        }
    };

    if !row.searchable {
        // The line is shown so the item is complete, but the site has no id for it; saying so is
        // better than an empty row that looks broken.
        return wrap_row(
            row![
                container(text("·").size(11).font(MONO).color(TEXT_SUBTLE))
                    .width(Length::Fixed(12.0))
                    .center_x(Length::Fixed(12.0)),
                label(),
                text(lang.text("pt.not_searchable"))
                    .size(9)
                    .color(TEXT_SUBTLE),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into(),
        );
    }

    let toggle_label = button(
        row![marker(), label()]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([1, 0])
    .style(button_plain)
    .on_press(Message::FilterToggled(index, next_include));

    if !row.ranged {
        // No roll to widen: the toggleable label is the only control the line needs.
        return wrap_row(toggle_label.into());
    }

    let valid_min = bound(&row.min, &row.label, lang).is_ok();
    let valid_max = bound(&row.max, &row.label, lang).is_ok();
    let min_placeholder = lang.text("min");
    let max_placeholder = lang.text("max");
    let bounds = || {
        row![
            text_input(&min_placeholder, &row.min)
                .size(11)
                .padding([3, 5])
                .width(Length::Fixed(48.0))
                .style(filter_input_style(valid_min, active))
                .on_input(move |text| Message::BoundChanged(index, false, text))
                .on_submit(Message::ApplyFilters),
            text_input(&max_placeholder, &row.max)
                .size(11)
                .padding([3, 5])
                .width(Length::Fixed(48.0))
                .style(filter_input_style(valid_max, active))
                .on_input(move |text| Message::BoundChanged(index, true, text))
                .on_submit(Message::ApplyFilters),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center)
    };

    if row_inline(row, panel_width) {
        wrap_row(
            row![toggle_label, bounds()]
                .spacing(6)
                .align_y(iced::Alignment::Center)
                .into(),
        )
    } else {
        wrap_row(
            column![
                toggle_label,
                row![space().width(Length::Fixed(18.0)), bounds()],
            ]
            .spacing(3)
            .into(),
        )
    }
}

/// Whether a row's label and bounds fit on one line of the expanded editor.
fn row_inline(row: &FilterRow, panel_width: i32) -> bool {
    let max_chars = ((panel_width - 175).max(160) / 7) as usize;
    row.label.chars().count() <= max_chars
}

/// The chip text for an active filter: the stat's name and the bound it is searched with.
fn chip_text(row: &FilterRow, lang: &Lang) -> String {
    let label = match row.kind {
        RowKind::Property(kind) => lang.property_short(kind),
        RowKind::Stat { .. } | RowKind::Pseudo { .. } => stat_name(&row.label),
    };
    let label = shorten(&label, 26);

    match (row.min.trim(), row.max.trim()) {
        ("", "") => label,
        (min, "") => format!("{label} ≥ {min}"),
        ("", max) => format!("{label} ≤ {max}"),
        (min, max) => format!("{label} {min}–{max}"),
    }
}
