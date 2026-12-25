//! Immediate-mode CPUI interface for `poetradderr`.

use std::time::Instant;

use cpui::{App, Key, Shortcut, Style, Ui};
use pt_core::cache::{MarketRate, cached_divine_rate, cached_poe2_market_rate};
use pt_core::config::{CopyMode, MAX_SCALE_PCT, MIN_SCALE_PCT, PanelAnchor};
use pt_core::format::{
    amount_text, format_listing_price, headline_price, item_summary_badges,
    median_with_sellers_text, price_amount_text, rate_text, shorten, stat_name,
};
use pt_data::Game;
use pt_trade::{
    AccountStatus, CorruptedFilter, ListingAge, PriceCurrency, SanctifiedFilter,
    supports_corrupted_filter,
};

use crate::state::{
    AppState, BULK_LISTINGS_SHOWN, HotkeyField, LISTINGS_SHOWN, RowKind, RowTag, SettingsDraft,
    TradeState, external_links, open_url,
};
use crate::theme::{
    ACCENT, BG, BORDER, BORDER_SUBTLE, CARD, MUTED, STATUS_AFK, STATUS_ONLINE, SURFACE_ACTIVE,
    TEXT, TEXT_SUBTLE, age_color,
};

pub(crate) struct OverlayApp {
    pub(crate) state: AppState,
}

impl App for OverlayApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.state.drain_events();
        if let Some(deadline) = self.state.debounce_deadline {
            let now = Instant::now();
            if deadline > now {
                ui.request_repaint_after(deadline - now);
            } else {
                ui.request_repaint();
            }
        }

        if ui.key_pressed(Key::Escape) {
            if std::mem::take(&mut self.state.suppress_escape_once) {
                return;
            }
            if self.state.recording_hotkey.is_some() {
                self.state.recording_hotkey = None;
                return;
            }
            if self.state.settings_open {
                self.state.close_settings();
            } else if self.state.live {
                self.state.hide_panel();
            } else {
                self.state.handle.close();
            }
            return;
        }

        if ui.shortcut_pressed(Shortcut::new('=').ctrl())
            || ui.shortcut_pressed(Shortcut::new('+').ctrl())
        {
            self.state.adjust_scale(10);
        } else if ui.shortcut_pressed(Shortcut::new('-').ctrl()) {
            self.state.adjust_scale(-10);
        } else if ui.shortcut_pressed(Shortcut::new('0').ctrl()) {
            self.state.reset_scale();
        }

        let desired_pct = self.state.effective_scale_pct();
        if desired_pct != self.state.applied_scale_pct {
            self.state.applied_scale_pct = desired_pct;
            ui.set_theme(crate::theme::tuff_mono_theme(
                f32::from(desired_pct) / 100.0,
            ));
            self.state.relayout(false);
            ui.request_repaint();
        }

        ui.container(
            Style::column()
                .w_fill()
                .h_fill()
                .p(12)
                .gap(8)
                .bg(BG)
                .rounded(0.0)
                .border(1.0, BORDER),
        )
        .children(|ui| {
            self.draw_header(ui);
            ui.separator();
            if self.state.settings_open {
                self.draw_settings(ui);
            } else {
                self.draw_main(ui);
            }
            self.draw_footer(ui);
        });
    }
}

impl OverlayApp {
    fn draw_header(&mut self, ui: &mut Ui<'_>) {
        let (title, subtitle) = if self.state.settings_open {
            let path = pt_core::config::config_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            (self.state.lang.text("pt.settings"), path)
        } else {
            match &self.state.parsed {
                Some(Ok(item)) => {
                    let hint = self
                        .state
                        .lang
                        .category_hint(item.rarity, item.category.as_deref());
                    let subtitle = match &item.base_type {
                        Some(base) if base != &item.name => format!("{hint} · {base}"),
                        _ => hint,
                    };
                    (item.name.to_uppercase(), subtitle)
                }
                Some(Err(_)) => (
                    self.state.lang.text("pt.unreadable").to_uppercase(),
                    self.state.lang.text("pt.unreadable_hint"),
                ),
                None => (
                    self.state.lang.text("pt.no_item").to_uppercase(),
                    if self.state.connection_error.is_some() {
                        self.state.lang.text("pt.no_window")
                    } else {
                        self.state
                            .lang
                            .f1("pt.hover_hint", self.state.config.hotkey)
                    },
                ),
            }
        };

        ui.container(Style::row().w_fill().gap(8).items_start())
            .children(|ui| {
                ui.container(Style::column().w_fill().gap(2))
                    .children(|ui| {
                        ui.heading(title).text_color(TEXT);
                        ui.text(subtitle).text_sm().text_color(MUTED);
                    });
                ui.text(self.state.game.label())
                    .text_sm()
                    .text_color(TEXT_SUBTLE);
                if ui.button("×").small().outline().clicked() {
                    if self.state.settings_open {
                        self.state.close_settings();
                    } else if self.state.live {
                        self.state.hide_panel();
                    } else {
                        self.state.handle.close();
                    }
                }
            });

        if !self.state.settings_open
            && let Some(Ok(item)) = &self.state.parsed
        {
            let badges = item_summary_badges(item, &self.state.lang);
            if !badges.is_empty() {
                ui.flow().w_fill().gap(4).children(|ui| {
                    for badge in badges {
                        let border_color = if badge.accent { ACCENT } else { BORDER_SUBTLE };
                        let text_color = if badge.accent { ACCENT } else { MUTED };
                        ui.container(Style::row().px(5).py(1).bg(CARD).border(1.0, border_color))
                            .children(|ui| {
                                ui.text(badge.text).text_sm().text_color(text_color);
                            });
                    }
                });
            }
        }
    }

    fn draw_main(&mut self, ui: &mut Ui<'_>) {
        if let Some(error) = self.state.hotkey_error.clone() {
            ui.text(format!(
                "! {}",
                self.state
                    .lang
                    .f2("pt.hotkey_error", self.state.config.hotkey, error)
            ))
            .text_sm()
            .text_color(ACCENT);
        }
        if let Some(error) = self.state.capture_error.clone() {
            ui.text(format!("! {error}")).text_sm().text_color(ACCENT);
        }

        if self.state.parsed.as_ref().is_some_and(Result::is_ok) {
            self.draw_price_card(ui);
            self.draw_listings(ui);
            if !self.state.filters.is_empty() {
                ui.separator();
                self.draw_filters(ui);
            } else {
                ui.spacer();
            }
        } else {
            self.draw_empty(ui);
            ui.spacer();
        }

        ui.separator();
        self.draw_actions(ui);
    }

    fn draw_empty(&mut self, ui: &mut Ui<'_>) {
        ui.container(
            Style::column()
                .w_fill()
                .p(12)
                .gap(6)
                .bg(CARD)
                .border(1.0, BORDER_SUBTLE),
        )
        .children(|ui| match &self.state.parsed {
            Some(Err(err)) => {
                ui.text(err.clone()).text_sm().text_color(MUTED);
            }
            _ if self.state.connection_error.is_some() => {
                if let Some(err) = self.state.connection_error.clone() {
                    ui.text(err).text_sm().text_color(TEXT_SUBTLE);
                }
            }
            _ if self.state.capture_error.is_some() => {
                ui.text(self.state.lang.text("pt.nothing_copied"))
                    .text_sm()
                    .text_color(MUTED);
            }
            _ => {
                ui.text(self.state.lang.text("pt.borderless"))
                    .text_sm()
                    .text_color(MUTED);
            }
        });
    }

    fn draw_price_card(&mut self, ui: &mut Ui<'_>) {
        let mut retry = false;
        let searching = self.state.searching;
        let updating_label = self.state.lang.text("pt.updating");
        let s = f32::from(self.state.effective_scale_pct()) / 100.0;

        ui.container(
            Style::column()
                .w_fill()
                .p(12)
                .gap(3)
                .bg(CARD)
                .border(1.0, BORDER_SUBTLE),
        )
        .children(|ui| match &self.state.trade {
            TradeState::Idle if searching => {
                ui.text(format!("• {}", self.state.lang.text("pt.searching")))
                    .text_color(MUTED);
            }
            TradeState::Matched { total, .. } => {
                ui.text(format!(
                    "• {}",
                    self.state.lang.f1("pt.loading_prices", total)
                ))
                .text_color(MUTED);
            }
            TradeState::Idle => {
                ui.text(self.state.lang.text("pt.not_searched"))
                    .text_color(MUTED);
            }
            TradeState::Failed(err) => {
                ui.container(Style::row().w_fill().gap(8).items_center())
                    .children(|ui| {
                        ui.text(format!("! {}", self.state.lang.text("pt.search_failed")))
                            .text_color(ACCENT);
                        ui.spacer();
                        if ui
                            .button(self.state.lang.text("Retry"))
                            .small()
                            .outline()
                            .clicked()
                        {
                            retry = true;
                        }
                    });
                ui.text(err.clone()).text_sm().text_color(MUTED);
            }
            TradeState::Bulk(outcome) => {
                let wanted = if self.state.price_currency == PriceCurrency::Divine {
                    "divine"
                } else {
                    "chaos"
                };
                let preferred = outcome
                    .offers
                    .iter()
                    .find(|o| o.have == wanted && !o.listings.is_empty())
                    .or_else(|| outcome.preferred());
                let cheapest = preferred.and_then(|o| o.listings.first());
                let item = self.state.item_name().unwrap_or("item");
                let primary = match (cheapest, preferred) {
                    (Some(l), Some(o)) => format!("{} {}", rate_text(l.rate()), o.have),
                    _ => self.state.lang.text("pt.no_offers"),
                };
                ui.container(Style::row().w_fill().items_center())
                    .children(|ui| {
                        ui.text(primary).text_size(26.0 * s).text_color(TEXT);
                        ui.spacer();
                        if searching {
                            ui.text(format!("• {updating_label}"))
                                .text_sm()
                                .text_color(ACCENT);
                        }
                    });
                let secondary = match (cheapest, preferred) {
                    (Some(_), Some(o)) => format!(
                        "{} · {}",
                        self.state.lang.f1("pt.per", item),
                        self.state.lang.count("pt.offers", o.listings.len() as u64)
                    ),
                    _ => self.state.lang.text("pt.nothing_matched"),
                };
                ui.text(secondary).text_sm().text_color(MUTED);
                ui.text(format!(
                    "{} · {}",
                    self.state.lang.count("pt.offers", outcome.total as u64),
                    outcome.league
                ))
                .text_sm()
                .text_color(TEXT_SUBTLE);
            }
            TradeState::Ninja(quote) => {
                let target = self.state.price_currency.primary_unit(Game::Poe2);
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
                ui.container(Style::row().w_fill().items_center())
                    .children(|ui| {
                        ui.text(headline).text_size(26.0 * s).text_color(TEXT);
                        ui.spacer();
                        if searching {
                            ui.text(format!("• {updating_label}"))
                                .text_sm()
                                .text_color(ACCENT);
                        }
                    });
                ui.text(secondary).text_sm().text_color(MUTED);
                let footer = if quote.volume_divine > 0.0 {
                    format!(
                        "{} · {}",
                        self.state.lang.f1("pt.ninja_footer", &quote.league),
                        self.state
                            .lang
                            .f1("pt.ninja_volume", amount_text(quote.volume_divine))
                    )
                } else {
                    self.state.lang.f1("pt.ninja_footer", &quote.league)
                };
                ui.text(footer).text_sm().text_color(TEXT_SUBTLE);
            }
            TradeState::Ready(outcome) => {
                let rate = match self.state.game {
                    Game::Poe1 => cached_divine_rate(&outcome.league).map(MarketRate::Poe1),
                    Game::Poe2 => cached_poe2_market_rate(&outcome.league),
                };
                let target = self.state.price_currency.primary_unit(self.state.game);
                let head = headline_price(
                    &self.state.lang,
                    outcome,
                    rate.as_ref(),
                    self.state.price_currency,
                    self.state.game,
                );
                let median =
                    median_with_sellers_text(&self.state.lang, outcome, rate.as_ref(), target);
                ui.container(Style::row().w_fill().gap(8).items_center())
                    .children(|ui| {
                        match &head {
                            Some(h) => {
                                ui.text(h.primary.clone())
                                    .text_size(26.0 * s)
                                    .text_color(TEXT);
                                if let Some(orig) = &h.original {
                                    ui.text(format!("({orig})")).text_sm().text_color(MUTED);
                                }
                            }
                            None => {
                                ui.text(self.state.lang.text("pt.no_price"))
                                    .text_size(26.0 * s)
                                    .text_color(TEXT);
                            }
                        }
                        ui.spacer();
                        if searching {
                            ui.text(format!("• {updating_label}"))
                                .text_sm()
                                .text_color(ACCENT);
                        }
                    });
                if let Some(warning) = head.as_ref().and_then(|h| h.warning.clone()) {
                    ui.text(warning).text_sm().text_color(ACCENT);
                }
                ui.text(median).text_sm().text_color(MUTED);
                ui.text(self.state.lang.count_with(
                    "pt.listings",
                    outcome.total as u64,
                    &outcome.league,
                ))
                .text_sm()
                .text_color(TEXT_SUBTLE);
            }
        });

        if retry {
            self.state.start_search(true);
        }
    }

    fn draw_listings(&mut self, ui: &mut Ui<'_>) {
        let mut widen = false;
        match &self.state.trade {
            TradeState::Bulk(outcome) => {
                ui.separator();
                ui.text(self.state.lang.text("pt.best_offers").to_uppercase())
                    .text_sm()
                    .text_color(TEXT_SUBTLE);
                for offer in &outcome.offers {
                    ui.text(self.state.lang.f1("pt.paying", &offer.have))
                        .text_sm()
                        .text_color(MUTED);
                    for listing in offer.listings.iter().take(BULK_LISTINGS_SHOWN) {
                        ui.container(Style::row().w_fill().gap(8).items_center())
                            .children(|ui| {
                                ui.text(format!("{} {}", rate_text(listing.rate()), offer.have))
                                    .text_color(TEXT);
                                ui.text(format!(
                                    "{} / {} · {}",
                                    amount_text(listing.pay),
                                    amount_text(listing.receive),
                                    self.state.lang.f1("pt.stock", listing.stock)
                                ))
                                .text_sm()
                                .text_color(MUTED);
                                ui.spacer();
                                ui.text(self.state.lang.age(listing.age_seconds()))
                                    .text_sm()
                                    .text_color(age_color(listing.age_seconds()));
                            });
                    }
                }
            }
            TradeState::Ready(outcome) => {
                ui.separator();
                ui.text(self.state.lang.text("pt.cheapest").to_uppercase())
                    .text_sm()
                    .text_color(TEXT_SUBTLE);
                if outcome.listings.is_empty() {
                    ui.text(self.state.lang.text("pt.nothing_matches"))
                        .text_color(MUTED);
                    ui.text(self.state.lang.text("pt.widen_hint"))
                        .text_sm()
                        .text_color(TEXT_SUBTLE);
                    if ui
                        .button(self.state.lang.text("pt.widen"))
                        .small()
                        .outline()
                        .clicked()
                    {
                        widen = true;
                    }
                } else {
                    let rate = match self.state.game {
                        Game::Poe1 => cached_divine_rate(&outcome.league).map(MarketRate::Poe1),
                        Game::Poe2 => cached_poe2_market_rate(&outcome.league),
                    };
                    let s = f32::from(self.state.effective_scale_pct()) / 100.0;
                    let target = self.state.price_currency.primary_unit(self.state.game);
                    for grouped in outcome.grouped_listings().into_iter().take(LISTINGS_SHOWN) {
                        let listing = grouped.listing;
                        let dot_color = if listing.is_instant_buyout {
                            ACCENT
                        } else {
                            match listing.status {
                                AccountStatus::Online => STATUS_ONLINE,
                                AccountStatus::Afk => STATUS_AFK,
                                AccountStatus::Offline => TEXT_SUBTLE,
                            }
                        };
                        ui.container(
                            Style::row()
                                .w_fill()
                                .gap(6)
                                .h((20.0 * s).round())
                                .items_center(),
                        )
                        .children(|ui| {
                            ui.text("●").text_sm().text_color(dot_color);
                            match format_listing_price(listing, target, rate.as_ref()) {
                                Some((primary, Some(orig))) => {
                                    ui.text(primary).text_color(TEXT);
                                    ui.text(format!("({orig})"))
                                        .text_sm()
                                        .text_color(TEXT_SUBTLE);
                                }
                                Some((primary, None)) => {
                                    ui.text(primary).text_color(TEXT);
                                }
                                None => {
                                    ui.text("—").text_color(TEXT);
                                }
                            }
                            if grouped.count > 1 {
                                ui.text(format!("×{}", grouped.count))
                                    .text_sm()
                                    .text_color(ACCENT);
                            }
                            ui.spacer();
                            if listing.corrupted {
                                ui.text(self.state.lang.text("pt.listing_corrupted"))
                                    .text_sm()
                                    .text_color(ACCENT);
                            }
                            if let Some(ilvl) = listing.item_level {
                                ui.text(format!("ilvl {ilvl}"))
                                    .text_sm()
                                    .text_color(TEXT_SUBTLE);
                            }
                            ui.text(self.state.lang.age(listing.age_seconds()))
                                .text_sm()
                                .text_color(age_color(listing.age_seconds()));
                        });
                    }
                }
            }
            _ => {}
        }
        if widen {
            self.state.loosen_filters();
        }
    }

    fn draw_filters(&mut self, ui: &mut Ui<'_>) {
        let active_count = self
            .state
            .filters
            .iter()
            .filter(|r| r.searchable && r.include)
            .count();
        let open = self.state.filters_open;

        ui.container(Style::row().w_fill().gap(6).items_center())
            .children(|ui| {
                let arrow = if open { "▾" } else { "▸" };
                let label = format!(
                    "{arrow} {}",
                    self.state.lang.text("pt.filters").to_uppercase()
                );
                if ui.button(label).small().ghost().clicked() {
                    self.state.quick_mode = None;
                    self.state.filters_open = !self.state.filters_open;
                }
                ui.text(active_count.to_string())
                    .text_sm()
                    .text_color(if active_count > 0 {
                        ACCENT
                    } else {
                        TEXT_SUBTLE
                    });
                ui.spacer();
                if active_count > 0 {
                    if ui
                        .button(self.state.lang.text("pt.filters_clear"))
                        .small()
                        .ghost()
                        .clicked()
                    {
                        self.state.clear_filters();
                    }
                } else if !self.state.filters.is_empty()
                    && ui
                        .button(self.state.lang.text("pt.filters_auto"))
                        .small()
                        .ghost()
                        .clicked()
                {
                    self.state.reset_default_filters();
                }
                let action_key = if open { "widget.hide" } else { "widget.edit" };
                if ui
                    .button(self.state.lang.text(action_key))
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.state.quick_mode = None;
                    self.state.filters_open = !self.state.filters_open;
                }
            });

        // Quick filter toolbar.
        let mut search_now = false;
        let currency_key = match self.state.price_currency {
            PriceCurrency::Any => "pt.currency.any",
            PriceCurrency::ChaosDivine => "pt.currency.chaos_divine",
            PriceCurrency::ExaltedDivine => "pt.currency.exalted_divine",
            PriceCurrency::Chaos => "pt.currency.chaos",
            PriceCurrency::Exalted => "pt.currency.exalted",
            PriceCurrency::Divine => "pt.currency.divine",
        };
        let age_key = match self.state.listing_age {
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
        let can_relax_base = self
            .state
            .parsed
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .is_some_and(pt_trade::query::uses_category_search);
        let can_filter_corrupted = self
            .state
            .parsed
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .is_some_and(supports_corrupted_filter);
        let show_sanctified = self.state.game == Game::Poe2
            && (self
                .state
                .parsed
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|item| item.is_sanctified)
                || self.state.sanctified_filter != SanctifiedFilter::Auto);

        ui.flow().w_fill().gap(6).children(|ui| {
            let cur_active = self.state.price_currency != PriceCurrency::Any;
            let cur_label = self.state.lang.text(currency_key);
            let cur_btn = ui
                .button(if cur_active {
                    format!("• {cur_label}")
                } else {
                    cur_label
                })
                .small();
            let cur_btn = if cur_active {
                cur_btn.primary()
            } else {
                cur_btn.outline()
            };
            if cur_btn.clicked() {
                self.state.quick_mode = None;
                self.state.price_currency = self.state.price_currency.next_preset(self.state.game);
                search_now = true;
            }

            let age_active = self.state.listing_age != ListingAge::Any;
            let age_label = self.state.lang.text(age_key);
            let age_btn = ui
                .button(if age_active {
                    format!("• {age_label}")
                } else {
                    age_label
                })
                .small();
            let age_btn = if age_active {
                age_btn.primary()
            } else {
                age_btn.outline()
            };
            if age_btn.clicked() {
                self.state.quick_mode = None;
                self.state.listing_age = self.state.listing_age.next_preset();
                search_now = true;
            }

            if can_relax_base {
                let key = if self.state.exact_base {
                    "pt.exact_base"
                } else {
                    "pt.category"
                };
                let label = self.state.lang.text(key);
                let btn = ui
                    .button(if self.state.exact_base {
                        format!("• {label}")
                    } else {
                        label
                    })
                    .small();
                let btn = if self.state.exact_base {
                    btn.primary()
                } else {
                    btn.outline()
                };
                if btn.clicked() {
                    self.state.quick_mode = None;
                    self.state.exact_base = !self.state.exact_base;
                    search_now = true;
                }
            }

            if self.state.game == Game::Poe2 {
                let label = self.state.lang.text("pt.instant_buyout");
                let btn = ui
                    .button(if self.state.instant_buyout {
                        format!("• {label}")
                    } else {
                        label
                    })
                    .small();
                let btn = if self.state.instant_buyout {
                    btn.primary()
                } else {
                    btn.outline()
                };
                if btn.clicked() {
                    self.state.quick_mode = None;
                    self.state.instant_buyout = !self.state.instant_buyout;
                    search_now = true;
                }
            }

            if can_filter_corrupted {
                let (key, active) = match self.state.corrupted_filter {
                    CorruptedFilter::Uncorrupted => ("pt.corrupted_filter.uncorrupted", true),
                    CorruptedFilter::Corrupted => ("pt.corrupted_filter.corrupted", true),
                    CorruptedFilter::Any | CorruptedFilter::Auto => {
                        ("pt.corrupted_filter.any", false)
                    }
                };
                let label = self.state.lang.text(key);
                let btn = ui
                    .button(if active {
                        format!("• {label}")
                    } else {
                        label
                    })
                    .small();
                let btn = if active { btn.primary() } else { btn.outline() };
                if btn.clicked() {
                    self.state.quick_mode = None;
                    self.state.corrupted_filter = self.state.corrupted_filter.next_preset();
                    search_now = true;
                }
            }

            if show_sanctified {
                let (key, active) = match self.state.sanctified_filter {
                    SanctifiedFilter::Sanctified => ("pt.sanctified_filter.sanctified", true),
                    SanctifiedFilter::Unsanctified => ("pt.sanctified_filter.unsanctified", true),
                    SanctifiedFilter::Any | SanctifiedFilter::Auto => {
                        ("pt.sanctified_filter.any", false)
                    }
                };
                let label = self.state.lang.text(key);
                let btn = ui
                    .button(if active {
                        format!("• {label}")
                    } else {
                        label
                    })
                    .small();
                let btn = if active { btn.primary() } else { btn.outline() };
                if btn.clicked() {
                    self.state.quick_mode = None;
                    self.state.sanctified_filter = self.state.sanctified_filter.next_preset();
                    search_now = true;
                }
            }
        });

        if !self.state.filters_open {
            let summaries: Vec<String> = self
                .state
                .filters
                .iter()
                .filter(|r| r.searchable && r.include)
                .map(|r| {
                    let base = match r.kind {
                        RowKind::Property(k) => self.state.lang.property_short(k),
                        RowKind::Stat { .. } | RowKind::Pseudo { .. } => stat_name(&r.label),
                    };
                    let base = shorten(&base, 26);
                    match (r.min.trim(), r.max.trim()) {
                        ("", "") => base,
                        (min, "") => format!("{base} ≥ {min}"),
                        ("", max) => format!("{base} ≤ {max}"),
                        (min, max) => format!("{base} {min}–{max}"),
                    }
                })
                .collect();
            if summaries.is_empty() {
                ui.text(self.state.lang.text("pt.no_filters"))
                    .text_sm()
                    .text_color(TEXT_SUBTLE);
            } else {
                ui.flow().w_fill().gap(6).children(|ui| {
                    for s in summaries {
                        if ui.button(s).small().outline().clicked() {
                            self.state.filters_open = true;
                        }
                    }
                });
            }
            ui.spacer();
            if search_now {
                self.state.start_search(false);
            }
            return;
        }

        let mut toggled: Option<(usize, bool)> = None;
        let mut edited = false;
        let mut apply_now = false;
        let lang = self.state.lang.clone();
        let min_ph = lang.text("min");
        let max_ph = lang.text("max");
        let not_searchable = lang.text("pt.not_searchable");
        let s = f32::from(self.state.effective_scale_pct()) / 100.0;
        let eff_ratio = s.min(1.35) / s;
        let ranged_chars = ((38.0 * eff_ratio).round() as usize).clamp(24, 40);
        let plain_chars = ((50.0 * eff_ratio).round() as usize).clamp(30, 54);
        let bound_w = (50.0 * s).round();

        ui.scroll().w_fill().h_fill().gap(2).children(|ui| {
            for (idx, row) in self.state.filters.iter_mut().enumerate() {
                ui.key(idx, |ui| {
                    let active = row.searchable && row.include;
                    let row_style = if active {
                        Style::row()
                            .w_fill()
                            .px(4)
                            .py(2)
                            .gap(6)
                            .items_center()
                            .bg(SURFACE_ACTIVE)
                    } else {
                        Style::row().w_fill().px(4).py(2).gap(6).items_center()
                    };
                    ui.container(row_style).children(|ui| {
                        if !row.searchable {
                            let label = shorten(&row.label, ranged_chars);
                            ui.text(format!("· {label}"))
                                .text_sm()
                                .text_color(TEXT_SUBTLE);
                            ui.spacer();
                            ui.text(&not_searchable).text_sm().text_color(TEXT_SUBTLE);
                        } else {
                            let prev = row.include;
                            let tag = row.tag.map(|t| {
                                let (key, color) = row_tag_style(t);
                                (lang.text(key), color)
                            });
                            let base_chars = if row.ranged {
                                ranged_chars
                            } else {
                                plain_chars
                            };
                            let max_chars = match &tag {
                                Some((text, _)) => {
                                    base_chars.saturating_sub(text.chars().count() + 2).max(18)
                                }
                                None => base_chars,
                            };
                            let label = shorten(&row.label, max_chars);
                            ui.checkbox(&mut row.include, label);
                            if row.include != prev {
                                toggled = Some((idx, row.include));
                            }
                            ui.spacer();
                            if let Some((text, color)) = tag {
                                ui.text(text).text_sm().text_color(color);
                            }
                            if row.ranged {
                                let min_resp = ui
                                    .text_input(&mut row.min)
                                    .placeholder(&min_ph)
                                    .small()
                                    .mono()
                                    .w(bound_w)
                                    .response();
                                if min_resp.submitted() {
                                    apply_now = true;
                                } else if min_resp.changed() {
                                    edited = true;
                                }
                                let max_resp = ui
                                    .text_input(&mut row.max)
                                    .placeholder(&max_ph)
                                    .small()
                                    .mono()
                                    .w(bound_w)
                                    .response();
                                if max_resp.submitted() {
                                    apply_now = true;
                                } else if max_resp.changed() {
                                    edited = true;
                                }
                            }
                        }
                    });
                });
            }
        });

        if let Some((idx, include)) = toggled {
            self.state.quick_mode = None;
            if include
                && let Some(RowKind::Pseudo { index }) = self.state.filters.get(idx).map(|r| r.kind)
                && let Some(sources) = self.state.pseudo.get(index).map(|p| p.sources.clone())
            {
                for src in sources {
                    let target_kind = RowKind::Stat {
                        modifier: src.modifier,
                        stat: src.stat,
                    };
                    if let Some(r) = self
                        .state
                        .filters
                        .iter_mut()
                        .find(|r| r.kind == target_kind)
                    {
                        r.include = false;
                    }
                }
            }
            self.state.schedule_debounce();
        } else if apply_now {
            self.state.quick_mode = None;
            self.state.start_search(false);
        } else if edited {
            self.state.quick_mode = None;
            self.state.schedule_debounce();
        } else if search_now {
            self.state.start_search(false);
        }
    }

    fn draw_actions(&mut self, ui: &mut Ui<'_>) {
        let can_search =
            self.state.parsed.as_ref().is_some_and(Result::is_ok) && !self.state.searching;
        let trade_url = self.state.trade_url().map(str::to_owned);
        let can_copy = self.state.captured.is_some();

        ui.container(Style::row().w_fill().gap(6).items_center())
            .children(|ui| {
                let capture_label = if self.state.busy {
                    self.state.lang.text("pt.capturing")
                } else {
                    self.state.lang.f1("pt.capture", self.state.config.hotkey)
                };
                if ui.button(capture_label).small().primary().clicked() && !self.state.busy {
                    self.state.quick_mode = None;
                    self.state.start_capture(None, None);
                }
                if ui
                    .button(self.state.lang.text("Refresh"))
                    .small()
                    .outline()
                    .clicked()
                    && can_search
                {
                    self.state.quick_mode = None;
                    self.state.start_search(true);
                }
                if ui
                    .button(self.state.lang.text("pt.open_browser_short"))
                    .small()
                    .outline()
                    .clicked()
                    && let Some(url) = trade_url
                {
                    open_url(&url);
                }
                ui.spacer();
                if ui
                    .button(self.state.lang.text("pt.copy_short"))
                    .small()
                    .outline()
                    .clicked()
                    && can_copy
                {
                    self.state.copy_captured();
                }
            });

        let links = match &self.state.parsed {
            Some(Ok(item)) => Some(external_links(self.state.game, item)),
            _ => None,
        };
        ui.container(Style::row().w_fill().gap(6).items_center())
            .children(|ui| {
                if let Some(links) = &links {
                    if ui.button("Wiki ↗").small().outline().clicked() {
                        open_url(&links.wiki);
                    }
                    if ui.button("PoEDB ↗").small().outline().clicked() {
                        open_url(&links.poedb);
                    }
                    if ui.button("CoE ↗").small().outline().clicked() {
                        open_url(&links.coe);
                    }
                }
                ui.spacer();
                if ui
                    .button(self.state.lang.text("pt.settings"))
                    .small()
                    .outline()
                    .clicked()
                {
                    self.state.open_settings();
                }
            });
    }

    fn draw_settings(&mut self, ui: &mut Ui<'_>) {
        let lang = self.state.lang.clone();
        let s = f32::from(self.state.effective_scale_pct()) / 100.0;
        let input_w = (190.0 * s.min(1.25)).round();
        let hotkey_w = (125.0 * s.min(1.25)).round();
        ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
            let draft = &mut self.state.settings_draft;
            let recording = &mut self.state.recording_hotkey;
            settings_card(ui, &lang.text("pt.settings.section_hotkeys"), |ui| {
                hotkey_row(
                    ui,
                    &lang,
                    &lang.text("pt.settings.hotkey"),
                    &mut draft.hotkey,
                    "Ctrl+D",
                    hotkey_w,
                    HotkeyField::Capture,
                    recording,
                );
                hotkey_row(
                    ui,
                    &lang,
                    &lang.text("pt.settings.lock_hotkey"),
                    &mut draft.lock_hotkey,
                    "Ctrl+Alt+D",
                    hotkey_w,
                    HotkeyField::Lock,
                    recording,
                );
                hotkey_row(
                    ui,
                    &lang,
                    &lang.text("pt.settings.settings_hotkey"),
                    &mut draft.settings_hotkey,
                    "Shift+Space",
                    hotkey_w,
                    HotkeyField::Settings,
                    recording,
                );
            });

            settings_card(ui, &lang.text("pt.settings.section_general"), |ui| {
                setting_row(ui, &lang.text("pt.settings.language"), |ui| {
                    ui.container(Style::row().gap(4)).children(|ui| {
                        seg_btn(
                            ui,
                            &lang.text("pt.settings.auto"),
                            draft.language.is_none(),
                            || {
                                draft.language = None;
                            },
                        );
                        seg_btn(ui, "EN", draft.language.as_deref() == Some("en"), || {
                            draft.language = Some(String::from("en"));
                        });
                        seg_btn(ui, "RU", draft.language.as_deref() == Some("ru"), || {
                            draft.language = Some(String::from("ru"));
                        });
                    });
                });
                setting_row(ui, &lang.text("pt.settings.poe1_league"), |ui| {
                    ui.text_input(&mut draft.poe1_league)
                        .placeholder(lang.text("pt.settings.league_placeholder"))
                        .small()
                        .w(input_w);
                });
                setting_row(ui, &lang.text("pt.settings.poe2_league"), |ui| {
                    ui.text_input(&mut draft.poe2_league)
                        .placeholder(lang.text("pt.settings.league_placeholder"))
                        .small()
                        .w(input_w);
                });
            });

            settings_card(ui, &lang.text("pt.settings.section_trade"), |ui| {
                setting_block(ui, &lang.text("pt.settings.copy_mode"), |ui| {
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.copy_advanced"),
                        draft.copy_mode == CopyMode::Advanced,
                        || draft.copy_mode = CopyMode::Advanced,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.copy_plain"),
                        draft.copy_mode == CopyMode::Plain,
                        || draft.copy_mode = CopyMode::Plain,
                    );
                });
                setting_block(ui, &lang.text("pt.settings.poe2_buyout"), |ui| {
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.buyout_all"),
                        !draft.poe2_instant_buyout,
                        || draft.poe2_instant_buyout = false,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.buyout_instant"),
                        draft.poe2_instant_buyout,
                        || draft.poe2_instant_buyout = true,
                    );
                });
                setting_block(ui, &lang.text("pt.settings.poe2_currency"), |ui| {
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.exalted_divine"),
                        draft.poe2_currency == PriceCurrency::ExaltedDivine,
                        || draft.poe2_currency = PriceCurrency::ExaltedDivine,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.exalted"),
                        draft.poe2_currency == PriceCurrency::Exalted,
                        || draft.poe2_currency = PriceCurrency::Exalted,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.chaos"),
                        draft.poe2_currency == PriceCurrency::Chaos,
                        || draft.poe2_currency = PriceCurrency::Chaos,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.divine"),
                        draft.poe2_currency == PriceCurrency::Divine,
                        || draft.poe2_currency = PriceCurrency::Divine,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.any"),
                        draft.poe2_currency == PriceCurrency::Any,
                        || draft.poe2_currency = PriceCurrency::Any,
                    );
                });
                setting_block(ui, &lang.text("pt.settings.poe1_currency"), |ui| {
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.chaos_divine"),
                        draft.poe1_currency == PriceCurrency::ChaosDivine,
                        || draft.poe1_currency = PriceCurrency::ChaosDivine,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.chaos"),
                        draft.poe1_currency == PriceCurrency::Chaos,
                        || draft.poe1_currency = PriceCurrency::Chaos,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.divine"),
                        draft.poe1_currency == PriceCurrency::Divine,
                        || draft.poe1_currency = PriceCurrency::Divine,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.currency.any"),
                        draft.poe1_currency == PriceCurrency::Any,
                        || draft.poe1_currency = PriceCurrency::Any,
                    );
                });
                setting_block(ui, &lang.text("pt.settings.listing_age"), |ui| {
                    seg_btn(
                        ui,
                        &lang.text("pt.age_filter.any"),
                        draft.listing_age == ListingAge::Any,
                        || draft.listing_age = ListingAge::Any,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.age_filter.1day"),
                        draft.listing_age == ListingAge::Day1,
                        || draft.listing_age = ListingAge::Day1,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.age_filter.3days"),
                        draft.listing_age == ListingAge::Days3,
                        || draft.listing_age = ListingAge::Days3,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.age_filter.1week"),
                        draft.listing_age == ListingAge::Week1,
                        || draft.listing_age = ListingAge::Week1,
                    );
                });
                setting_row(ui, &lang.text("pt.settings.poesessid"), |ui| {
                    ui.text_input(&mut draft.poesessid)
                        .placeholder(lang.text("pt.settings.poesessid_placeholder"))
                        .small()
                        .mono()
                        .password()
                        .w(input_w);
                });
            });

            settings_card(ui, &lang.text("pt.settings.section_panel"), |ui| {
                setting_block(ui, &lang.text("pt.settings.anchor"), |ui| {
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.anchor_inventory"),
                        draft.anchor == PanelAnchor::Inventory,
                        || draft.anchor = PanelAnchor::Inventory,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.auto"),
                        draft.anchor == PanelAnchor::Auto,
                        || draft.anchor = PanelAnchor::Auto,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.anchor_left"),
                        draft.anchor == PanelAnchor::Left,
                        || draft.anchor = PanelAnchor::Left,
                    );
                    seg_btn(
                        ui,
                        &lang.text("pt.settings.anchor_right"),
                        draft.anchor == PanelAnchor::Right,
                        || draft.anchor = PanelAnchor::Right,
                    );
                });
                let scale_label =
                    format!("{} ({}%)", lang.text("pt.settings.scale"), draft.scale_pct);
                setting_block(ui, &scale_label, |ui| {
                    if ui.button("−").small().outline().clicked() {
                        draft.scale_pct = draft.scale_pct.saturating_sub(5).max(MIN_SCALE_PCT);
                    }
                    for pct in [100u16, 115, 125, 140, 150] {
                        let label = format!("{pct}%");
                        seg_btn(ui, &label, draft.scale_pct == pct, || {
                            draft.scale_pct = pct;
                        });
                    }
                    if ui.button("+").small().outline().clicked() {
                        draft.scale_pct = draft.scale_pct.saturating_add(5).min(MAX_SCALE_PCT);
                    }
                });
                setting_row(ui, &lang.text("pt.settings.output"), |ui| {
                    ui.text_input(&mut draft.output)
                        .placeholder(lang.text("pt.settings.output_placeholder"))
                        .small()
                        .w(input_w);
                });
                ui.checkbox(
                    &mut draft.restore_clipboard,
                    lang.text("pt.settings.restore_clipboard"),
                );
            });
        });

        if let Some(error) = self.state.settings_draft.error.clone() {
            ui.text(format!("! {error}")).text_sm().text_color(ACCENT);
        }

        ui.container(Style::row().w_fill().gap(6).items_center())
            .children(|ui| {
                if ui
                    .button(lang.text("pt.settings.save"))
                    .small()
                    .primary()
                    .clicked()
                {
                    self.state.save_settings();
                }
                if ui
                    .button(lang.text("pt.settings.reset"))
                    .small()
                    .outline()
                    .clicked()
                {
                    self.state.settings_draft = SettingsDraft::defaults();
                }
                ui.spacer();
                if ui
                    .button(lang.text("pt.settings.cancel"))
                    .small()
                    .outline()
                    .clicked()
                {
                    self.state.close_settings();
                }
            });
    }

    fn draw_footer(&mut self, ui: &mut Ui<'_>) {
        if let Some(notice) = self.state.notice.clone() {
            let line = if self.state.notice_is_error {
                format!("! {notice}")
            } else {
                notice
            };
            ui.text(line)
                .text_sm()
                .text_color(if self.state.notice_is_error {
                    ACCENT
                } else {
                    MUTED
                });
        }
        ui.text(self.state.lang.f3(
            "pt.hint",
            self.state.config.hotkey,
            self.state.config.lock_hotkey,
            self.state.config.settings_hotkey,
        ))
        .text_sm()
        .text_color(TEXT_SUBTLE);
    }
}

fn settings_card(ui: &mut Ui<'_>, title: &str, f: impl FnOnce(&mut Ui<'_>)) {
    ui.container(
        Style::column()
            .w_fill()
            .p(8)
            .gap(6)
            .bg(CARD)
            .border(1.0, BORDER_SUBTLE),
    )
    .children(|ui| {
        ui.text(title.to_uppercase()).text_sm().text_color(TEXT);
        ui.separator();
        f(ui);
    });
}

#[allow(clippy::too_many_arguments)]
fn hotkey_row(
    ui: &mut Ui<'_>,
    lang: &pt_core::lang::Lang,
    label: &str,
    value: &mut String,
    placeholder: &str,
    input_w: f32,
    field: HotkeyField,
    recording: &mut Option<HotkeyField>,
) {
    let active = *recording == Some(field);
    setting_row(ui, label, |ui| {
        ui.container(Style::row().gap(4).items_center())
            .children(|ui| {
                ui.text_input(value)
                    .placeholder(placeholder)
                    .small()
                    .mono()
                    .w(input_w);
                let btn_label = if active {
                    lang.text("pt.settings.press_key")
                } else {
                    lang.text("pt.settings.record")
                };
                let btn = ui.button(btn_label).small();
                let btn = if active { btn.primary() } else { btn.outline() };
                if btn.clicked() {
                    *recording = if active { None } else { Some(field) };
                }
            });
    });
}

fn setting_block(ui: &mut Ui<'_>, label: &str, controls: impl FnOnce(&mut Ui<'_>)) {
    ui.container(Style::column().w_fill().gap(4))
        .children(|ui| {
            ui.text(label).text_sm().text_color(MUTED);
            ui.flow().w_fill().gap(4).children(controls);
        });
}

fn setting_row(ui: &mut Ui<'_>, label: &str, control: impl FnOnce(&mut Ui<'_>)) {
    ui.container(Style::row().w_fill().gap(8).items_center())
        .children(|ui| {
            ui.text(label).text_sm().text_color(MUTED);
            ui.spacer();
            control(ui);
        });
}

fn seg_btn(ui: &mut Ui<'_>, label: &str, active: bool, on_click: impl FnOnce()) {
    let btn = ui.button(label).small();
    let btn = if active { btn.primary() } else { btn.outline() };
    if btn.clicked() {
        on_click();
    }
}

fn row_tag_style(tag: RowTag) -> (&'static str, cpui::Color) {
    match tag {
        RowTag::Pseudo => ("pt.mod_tag.pseudo", TEXT_SUBTLE),
        RowTag::Implicit => ("pt.mod_tag.implicit", MUTED),
        RowTag::Fractured => ("pt.mod_tag.fractured", STATUS_AFK),
        RowTag::Desecrated => ("pt.mod_tag.desecrated", STATUS_ONLINE),
        RowTag::Crafted => ("pt.mod_tag.crafted", MUTED),
        RowTag::Rune => ("pt.mod_tag.rune", MUTED),
        RowTag::Enchant => ("pt.mod_tag.enchant", MUTED),
        RowTag::Scourge => ("pt.mod_tag.scourge", ACCENT),
        RowTag::Prefix => ("pt.mod_tag.prefix", TEXT_SUBTLE),
        RowTag::Suffix => ("pt.mod_tag.suffix", TEXT_SUBTLE),
    }
}
