//! In-overlay Settings editor and draft validation (`Shift+Space`, header button, or tray menu).

use iced::widget::{button, column, container, row, scrollable, space, text, text_input};
use iced::{Element, Length, Padding};
use pt_host::hotkey::Combo;
use pt_trade::{ListingAge, PriceCurrency};

use crate::config::{ClipboardConfig, Config, CopyMode, PanelAnchor, PanelConfig, PanelOutput};
use crate::lang::Lang;
use crate::theme::{
    ACCENT, DANGER, DIM, MONO, MUTED, SEMIBOLD, TEXT, TEXT_SUBTLE, button_chip,
    button_chip_inactive, button_plain, button_primary, button_secondary, card_style, input_style,
    rule_style, scrollable_style,
};
use crate::{App, Message};

/// Editable copy of [`Config`] while the Settings screen is open.
#[derive(Debug, Clone)]
pub(crate) struct SettingsDraft {
    pub(crate) hotkey: String,
    pub(crate) lock_hotkey: String,
    pub(crate) settings_hotkey: String,
    pub(crate) language: Option<String>,
    pub(crate) poe1_league: String,
    pub(crate) poe2_league: String,
    pub(crate) poe1_currency: PriceCurrency,
    pub(crate) poe2_currency: PriceCurrency,
    pub(crate) copy_mode: CopyMode,
    pub(crate) poe2_instant_buyout: bool,
    pub(crate) listing_age: ListingAge,
    pub(crate) poesessid: String,
    pub(crate) anchor: PanelAnchor,
    pub(crate) output: String,
    pub(crate) scale_pct: u16,
    pub(crate) restore_clipboard: bool,
    pub(crate) error: Option<String>,
}

impl SettingsDraft {
    pub(crate) fn from_config(cfg: &Config) -> Self {
        let poe1_league = cfg
            .poe1_league
            .as_deref()
            .or(cfg.league.as_deref())
            .unwrap_or("")
            .to_owned();
        let poe2_league = cfg
            .poe2_league
            .as_deref()
            .or(cfg.league.as_deref())
            .unwrap_or("")
            .to_owned();
        let output = match &cfg.panel.output {
            PanelOutput::Active => String::new(),
            PanelOutput::Named(name) => name.clone(),
        };
        Self {
            hotkey: cfg.hotkey.to_string(),
            lock_hotkey: cfg.lock_hotkey.to_string(),
            settings_hotkey: cfg.settings_hotkey.to_string(),
            language: cfg.language.clone(),
            poe1_league,
            poe2_league,
            poe1_currency: cfg.poe1_currency,
            poe2_currency: cfg.poe2_currency,
            copy_mode: cfg.copy_mode,
            poe2_instant_buyout: cfg.poe2_instant_buyout,
            listing_age: cfg.listing_age,
            poesessid: cfg.poesessid.clone().unwrap_or_default(),
            anchor: cfg.panel.anchor,
            output,
            scale_pct: cfg.panel.scale_pct,
            restore_clipboard: cfg.clipboard.restore,
            error: None,
        }
    }

    pub(crate) fn defaults() -> Self {
        Self::from_config(&Config::default())
    }

    pub(crate) fn build_config(&self, lang: &Lang) -> Result<Config, String> {
        let hotkey = Combo::parse(&self.hotkey)?;
        let lock_hotkey = Combo::parse(&self.lock_hotkey)?;
        let settings_hotkey = Combo::parse(&self.settings_hotkey)?;
        if hotkey == lock_hotkey || hotkey == settings_hotkey || lock_hotkey == settings_hotkey {
            return Err(lang.text("pt.settings.duplicate_hotkeys"));
        }

        let clean_opt = |value: &str| {
            let trimmed = value.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        let poesessid = {
            let trimmed = self.poesessid.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        let output = {
            let trimmed = self.output.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("active")
                || trimmed.eq_ignore_ascii_case("auto")
                || trimmed.eq_ignore_ascii_case("focused")
            {
                PanelOutput::Active
            } else {
                PanelOutput::Named(trimmed.to_owned())
            }
        };

        Ok(Config {
            hotkey,
            lock_hotkey,
            settings_hotkey,
            copy_mode: self.copy_mode,
            listing_age: self.listing_age,
            league: None,
            poe1_league: clean_opt(&self.poe1_league),
            poe2_league: clean_opt(&self.poe2_league),
            poe1_currency: self.poe1_currency,
            poe2_currency: self.poe2_currency,
            language: self.language.clone(),
            poe2_instant_buyout: self.poe2_instant_buyout,
            poesessid,
            panel: PanelConfig {
                anchor: self.anchor,
                output,
                scale_pct: self.scale_pct,
            },
            clipboard: ClipboardConfig {
                restore: self.restore_clipboard,
            },
        })
    }
}

impl App {
    pub(crate) fn settings_view(&self) -> Element<'_, Message> {
        let draft = &self.settings_draft;
        let lang = &self.lang;
        let input_w = if self.panel_width < 470 { 170.0 } else { 210.0 };
        let hotkey_w = if self.panel_width < 470 { 150.0 } else { 180.0 };

        let parsed_capture = Combo::parse(&draft.hotkey);
        let parsed_lock = Combo::parse(&draft.lock_hotkey);
        let parsed_settings = Combo::parse(&draft.settings_hotkey);
        let capture_ok = parsed_capture.is_ok()
            && parsed_capture.as_ref().ok() != parsed_lock.as_ref().ok()
            && parsed_capture.as_ref().ok() != parsed_settings.as_ref().ok();
        let lock_ok = parsed_lock.is_ok()
            && parsed_lock.as_ref().ok() != parsed_capture.as_ref().ok()
            && parsed_lock.as_ref().ok() != parsed_settings.as_ref().ok();
        let settings_ok = parsed_settings.is_ok()
            && parsed_settings.as_ref().ok() != parsed_capture.as_ref().ok()
            && parsed_settings.as_ref().ok() != parsed_lock.as_ref().ok();

        let hotkeys_card = card(
            lang.text("pt.settings.section_hotkeys"),
            column![
                setting_row(
                    lang.text("pt.settings.hotkey"),
                    text_input("Ctrl+D", &draft.hotkey)
                        .size(12)
                        .padding([5, 8])
                        .width(Length::Fixed(hotkey_w))
                        .style(input_style(capture_ok))
                        .on_input(Message::SettingsHotkeyChanged),
                ),
                setting_row(
                    lang.text("pt.settings.lock_hotkey"),
                    text_input("Ctrl+Alt+D", &draft.lock_hotkey)
                        .size(12)
                        .padding([5, 8])
                        .width(Length::Fixed(hotkey_w))
                        .style(input_style(lock_ok))
                        .on_input(Message::SettingsLockHotkeyChanged),
                ),
                setting_row(
                    lang.text("pt.settings.settings_hotkey"),
                    text_input("Shift+Space", &draft.settings_hotkey)
                        .size(12)
                        .padding([5, 8])
                        .width(Length::Fixed(hotkey_w))
                        .style(input_style(settings_ok))
                        .on_input(Message::SettingsOpenHotkeyChanged),
                ),
            ]
            .spacing(8),
        );

        let mut general_rows = column![
            setting_row(
                lang.text("pt.settings.language"),
                row![
                    seg_chip(
                        lang.text("pt.settings.auto"),
                        draft.language.is_none(),
                        Message::SettingsLanguageChanged(None),
                    ),
                    seg_chip(
                        String::from("English"),
                        draft.language.as_deref() == Some("en"),
                        Message::SettingsLanguageChanged(Some(String::from("en"))),
                    ),
                    seg_chip(
                        String::from("Русский"),
                        draft.language.as_deref() == Some("ru"),
                        Message::SettingsLanguageChanged(Some(String::from("ru"))),
                    ),
                ]
                .spacing(6),
            ),
            setting_row(
                lang.text("pt.settings.poe1_league"),
                text_input(
                    &lang.text("pt.settings.league_placeholder"),
                    &draft.poe1_league,
                )
                .size(12)
                .padding([5, 8])
                .width(Length::Fixed(input_w))
                .style(input_style(true))
                .on_input(Message::SettingsPoe1LeagueChanged),
            ),
            setting_row(
                lang.text("pt.settings.poe2_league"),
                text_input(
                    &lang.text("pt.settings.league_placeholder"),
                    &draft.poe2_league,
                )
                .size(12)
                .padding([5, 8])
                .width(Length::Fixed(input_w))
                .style(input_style(true))
                .on_input(Message::SettingsPoe2LeagueChanged),
            ),
        ]
        .spacing(8);

        if crate::lang::forced().is_some() {
            general_rows = general_rows.push(
                text(lang.text("pt.settings.env_lang_note"))
                    .size(10)
                    .color(DIM),
            );
        }
        let general_card = card(lang.text("pt.settings.section_general"), general_rows);

        let trade_card = card(
            lang.text("pt.settings.section_trade"),
            column![
                setting_row(
                    lang.text("pt.settings.copy_mode"),
                    row![
                        seg_chip(
                            lang.text("pt.settings.copy_advanced"),
                            draft.copy_mode == CopyMode::Advanced,
                            Message::SettingsCopyModeChanged(CopyMode::Advanced),
                        ),
                        seg_chip(
                            lang.text("pt.settings.copy_plain"),
                            draft.copy_mode == CopyMode::Plain,
                            Message::SettingsCopyModeChanged(CopyMode::Plain),
                        ),
                    ]
                    .spacing(6),
                ),
                setting_row(
                    lang.text("pt.settings.poe2_buyout"),
                    row![
                        seg_chip(
                            lang.text("pt.settings.buyout_all"),
                            !draft.poe2_instant_buyout,
                            Message::SettingsInstantBuyoutChanged(false),
                        ),
                        seg_chip(
                            lang.text("pt.settings.buyout_instant"),
                            draft.poe2_instant_buyout,
                            Message::SettingsInstantBuyoutChanged(true),
                        ),
                    ]
                    .spacing(6),
                ),
                setting_row(
                    lang.text("pt.settings.poe2_currency"),
                    row![
                        seg_chip(
                            lang.text("pt.currency.exalted_divine"),
                            draft.poe2_currency == PriceCurrency::ExaltedDivine,
                            Message::SettingsPoe2CurrencyChanged(PriceCurrency::ExaltedDivine),
                        ),
                        seg_chip(
                            lang.text("pt.currency.exalted"),
                            draft.poe2_currency == PriceCurrency::Exalted,
                            Message::SettingsPoe2CurrencyChanged(PriceCurrency::Exalted),
                        ),
                        seg_chip(
                            lang.text("pt.currency.chaos"),
                            draft.poe2_currency == PriceCurrency::Chaos,
                            Message::SettingsPoe2CurrencyChanged(PriceCurrency::Chaos),
                        ),
                        seg_chip(
                            lang.text("pt.currency.divine"),
                            draft.poe2_currency == PriceCurrency::Divine,
                            Message::SettingsPoe2CurrencyChanged(PriceCurrency::Divine),
                        ),
                        seg_chip(
                            lang.text("pt.currency.any"),
                            draft.poe2_currency == PriceCurrency::Any,
                            Message::SettingsPoe2CurrencyChanged(PriceCurrency::Any),
                        ),
                    ]
                    .spacing(6)
                    .wrap(),
                ),
                setting_row(
                    lang.text("pt.settings.poe1_currency"),
                    row![
                        seg_chip(
                            lang.text("pt.currency.chaos_divine"),
                            draft.poe1_currency == PriceCurrency::ChaosDivine,
                            Message::SettingsPoe1CurrencyChanged(PriceCurrency::ChaosDivine),
                        ),
                        seg_chip(
                            lang.text("pt.currency.chaos"),
                            draft.poe1_currency == PriceCurrency::Chaos,
                            Message::SettingsPoe1CurrencyChanged(PriceCurrency::Chaos),
                        ),
                        seg_chip(
                            lang.text("pt.currency.divine"),
                            draft.poe1_currency == PriceCurrency::Divine,
                            Message::SettingsPoe1CurrencyChanged(PriceCurrency::Divine),
                        ),
                        seg_chip(
                            lang.text("pt.currency.any"),
                            draft.poe1_currency == PriceCurrency::Any,
                            Message::SettingsPoe1CurrencyChanged(PriceCurrency::Any),
                        ),
                    ]
                    .spacing(6)
                    .wrap(),
                ),
                setting_row(
                    lang.text("pt.settings.listing_age"),
                    row![
                        seg_chip(
                            lang.text("pt.age_filter.any"),
                            draft.listing_age == ListingAge::Any,
                            Message::SettingsListingAgeChanged(ListingAge::Any),
                        ),
                        seg_chip(
                            lang.text("pt.age_filter.1day"),
                            draft.listing_age == ListingAge::Day1,
                            Message::SettingsListingAgeChanged(ListingAge::Day1),
                        ),
                        seg_chip(
                            lang.text("pt.age_filter.3days"),
                            draft.listing_age == ListingAge::Days3,
                            Message::SettingsListingAgeChanged(ListingAge::Days3),
                        ),
                        seg_chip(
                            lang.text("pt.age_filter.1week"),
                            draft.listing_age == ListingAge::Week1,
                            Message::SettingsListingAgeChanged(ListingAge::Week1),
                        ),
                    ]
                    .spacing(6),
                ),
                setting_row(
                    lang.text("pt.settings.poesessid"),
                    text_input(
                        &lang.text("pt.settings.poesessid_placeholder"),
                        &draft.poesessid,
                    )
                    .size(12)
                    .font(MONO)
                    .secure(true)
                    .padding([5, 8])
                    .width(Length::Fixed(input_w))
                    .style(input_style(true))
                    .on_input(Message::SettingsPoesessidChanged),
                ),
            ]
            .spacing(8),
        );

        let panel_card = card(
            lang.text("pt.settings.section_panel"),
            column![
                setting_row(
                    lang.text("pt.settings.anchor"),
                    row![
                        seg_chip(
                            lang.text("pt.settings.anchor_inventory"),
                            draft.anchor == PanelAnchor::Inventory,
                            Message::SettingsAnchorChanged(PanelAnchor::Inventory),
                        ),
                        seg_chip(
                            lang.text("pt.settings.auto"),
                            draft.anchor == PanelAnchor::Auto,
                            Message::SettingsAnchorChanged(PanelAnchor::Auto),
                        ),
                        seg_chip(
                            lang.text("pt.settings.anchor_left"),
                            draft.anchor == PanelAnchor::Left,
                            Message::SettingsAnchorChanged(PanelAnchor::Left),
                        ),
                        seg_chip(
                            lang.text("pt.settings.anchor_right"),
                            draft.anchor == PanelAnchor::Right,
                            Message::SettingsAnchorChanged(PanelAnchor::Right),
                        ),
                    ]
                    .spacing(6)
                    .wrap(),
                ),
                setting_row(
                    lang.text("pt.settings.output"),
                    text_input(&lang.text("pt.settings.output_placeholder"), &draft.output)
                        .size(12)
                        .padding([5, 8])
                        .width(Length::Fixed(input_w))
                        .style(input_style(true))
                        .on_input(Message::SettingsOutputChanged),
                ),
                button(
                    row![
                        text(if draft.restore_clipboard {
                            "■"
                        } else {
                            "□"
                        })
                        .size(11)
                        .font(MONO)
                        .color(if draft.restore_clipboard {
                            ACCENT
                        } else {
                            TEXT_SUBTLE
                        }),
                        text(lang.text("pt.settings.restore_clipboard"))
                            .size(11)
                            .color(if draft.restore_clipboard { TEXT } else { MUTED }),
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                )
                .padding([2, 0])
                .style(button_plain)
                .on_press(Message::SettingsRestoreClipboardChanged(
                    !draft.restore_clipboard,
                )),
            ]
            .spacing(8),
        );

        let sections =
            container(column![hotkeys_card, general_card, trade_card, panel_card].spacing(10))
                .padding(Padding {
                    top: 2.0,
                    right: 14.0,
                    bottom: 4.0,
                    left: 0.0,
                });

        let body = scrollable(sections)
            .height(Length::Fill)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(8).scroller_width(8),
            ))
            .style(scrollable_style);

        let mut footer = column![].spacing(8);
        if let Some(error) = &draft.error {
            footer = footer.push(text(format!("! {error}")).size(11).color(DANGER));
        }
        footer = footer.push(
            row![
                button(text(lang.text("pt.settings.save")).size(11))
                    .padding([4, 10])
                    .style(button_primary)
                    .on_press(Message::SaveSettings),
                button(text(lang.text("pt.settings.reset")).size(11))
                    .padding([4, 10])
                    .style(button_secondary)
                    .on_press(Message::ResetSettings),
                space().width(Length::Fill),
                button(text(lang.text("pt.settings.cancel")).size(11))
                    .padding([4, 10])
                    .style(button_secondary)
                    .on_press(Message::CloseSettings),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );

        column![body, footer]
            .spacing(10)
            .height(Length::Fill)
            .into()
    }
}

fn card<'a>(title: String, inner: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(
        column![
            text(title.to_uppercase())
                .size(11)
                .font(SEMIBOLD)
                .color(TEXT),
            container(space().height(Length::Fixed(1.0)))
                .width(Length::Fill)
                .style(rule_style),
            inner.into()
        ]
        .spacing(8),
    )
    .width(Length::Fill)
    .padding([8, 10])
    .style(card_style)
    .into()
}

fn setting_row<'a>(
    label: String,
    control: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    row![
        text(label).size(11).color(MUTED).width(Length::Fill),
        control.into(),
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center)
    .into()
}

fn seg_chip<'a>(label: String, active: bool, on_press: Message) -> Element<'a, Message> {
    button(text(label).size(10))
        .padding([3, 7])
        .style(if active {
            button_chip
        } else {
            button_chip_inactive
        })
        .on_press(on_press)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_config_round_trips_valid_draft() {
        let mut draft = SettingsDraft::from_config(&Config::default());
        draft.hotkey = String::from("Ctrl+D");
        draft.lock_hotkey = String::from("Ctrl+Alt+F");
        draft.settings_hotkey = String::from("Ctrl+Tab");
        draft.language = Some(String::from("ru"));
        draft.poe1_league = String::from("Standard");
        draft.poe2_league = String::from("  ");
        draft.poe1_currency = PriceCurrency::Chaos;
        draft.poe2_currency = PriceCurrency::Divine;
        draft.copy_mode = CopyMode::Plain;
        draft.poe2_instant_buyout = true;
        draft.listing_age = ListingAge::Days3;
        draft.poesessid = String::from(" secret ");
        draft.anchor = PanelAnchor::Left;
        draft.output = String::from("DP-1");
        draft.restore_clipboard = false;

        let cfg = draft.build_config(&Lang::english()).unwrap();
        assert_eq!(cfg.hotkey, Combo::CTRL_D);
        assert_eq!(cfg.lock_hotkey, Combo::parse("Ctrl+Alt+F").unwrap());
        assert_eq!(cfg.settings_hotkey, Combo::parse("Ctrl+Tab").unwrap());
        assert_eq!(cfg.language.as_deref(), Some("ru"));
        assert_eq!(cfg.poe1_league.as_deref(), Some("Standard"));
        assert_eq!(cfg.poe2_league, None);
        assert_eq!(cfg.poe1_currency, PriceCurrency::Chaos);
        assert_eq!(cfg.poe2_currency, PriceCurrency::Divine);
        assert_eq!(cfg.copy_mode, CopyMode::Plain);
        assert!(cfg.poe2_instant_buyout);
        assert_eq!(cfg.listing_age, ListingAge::Days3);
        assert_eq!(cfg.poesessid.as_deref(), Some("secret"));
        assert_eq!(cfg.panel.anchor, PanelAnchor::Left);
        assert_eq!(cfg.panel.output, PanelOutput::Named(String::from("DP-1")));
        assert!(!cfg.clipboard.restore);
    }

    #[test]
    fn build_config_rejects_invalid_and_duplicate_hotkeys() {
        let mut bad = SettingsDraft::defaults();
        bad.hotkey = String::from("Ctrl+C");
        assert!(bad.build_config(&Lang::english()).is_err());

        let mut dup = SettingsDraft::defaults();
        dup.hotkey = String::from("Ctrl+F");
        dup.settings_hotkey = String::from("ctrl+f");
        let err = dup.build_config(&Lang::english()).unwrap_err();
        assert!(err.contains("different"), "unexpected error: {err}");

        let mut dup_lock = SettingsDraft::defaults();
        dup_lock.hotkey = String::from("Ctrl+D");
        dup_lock.lock_hotkey = String::from("ctrl+d");
        let err = dup_lock.build_config(&Lang::english()).unwrap_err();
        assert!(err.contains("different"), "unexpected error: {err}");
    }
}
