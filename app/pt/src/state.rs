//! Application state, background workers, hotkeys, capture queue, and settings draft for
//! `poetradderr`.

use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use cpui_layer_shell::{KeyPressEvent, KeyReleaseEvent, LayerShellHandle};
use pt_core::cache::{
    MarketRate, cached_divine_rate, cached_poe2_market_rate, divine_rate, game_data,
    ninja_quote_for, parse_item, poe2_overview_cached, search_cache, search_league,
    unsupported_language_error,
};
pub(crate) use pt_core::cli::{GAME_TITLE, LISTINGS_SHOWN, Preview, host_game_to_data};
use pt_core::compositor::{self, CompositorWindow};
use pt_core::config::{
    ClipboardConfig, Config, CopyMode, MAX_SCALE_PCT, MIN_SCALE_PCT, PanelAnchor, PanelConfig,
    PanelOutput,
};
use pt_core::format::{
    HeadlinePrice, ItemSummaryBadge, amount_text, bound, bound_text, error_text,
    format_listing_price, headline_price, item_summary_badges, loosened, median_with_sellers_text,
    sentence_case,
};
use pt_core::instance::{self, ControlCommand, ControlReply};
use pt_core::lang::{self, Lang};
use pt_core::tray::{self, TrayAction, TrayStatus};
use pt_data::Game;
use pt_host::hotkey::{Combo, HotkeyEvent, HotkeyPress, Hotkeys, HotkeysGuard};
use pt_host::{CaptureOptions, CapturedItem, GameKind, Host, ScreenSide, WindowGeometry};
use pt_item::{AffixSlot, Item, ModifierType};
use pt_trade::{
    AccountStatus, BulkOutcome, CancelToken, CorruptedFilter, ListingAge, ListingStatus,
    NinjaQuote, Poe2Rates, PriceCurrency, PropertyChoice, PropertyKind, PseudoChoice, QueryOptions,
    SanctifiedFilter, SearchOutcome, StatChoice, property_display_value, supports_corrupted_filter,
};

use crate::layout::{compute_surface_config, output_for_game};

pub(crate) const DEBOUNCE_MS: u64 = 350;
pub(crate) const WATCHDOG_DISCONNECTED_SECS: u64 = 2;
pub(crate) const WATCHDOG_CONNECTED_SECS: u64 = 5;
pub(crate) const BULK_LISTINGS_SHOWN: usize = 4;

pub(crate) fn open_url(url: &str) {
    if let Ok(mut child) = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = std::thread::Builder::new()
            .name("pt-open-reap".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Stat { modifier: usize, stat: usize },
    Pseudo { index: usize },
    Property(PropertyKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowTag {
    Pseudo,
    Implicit,
    Fractured,
    Desecrated,
    Crafted,
    Rune,
    Enchant,
    Scourge,
    Prefix,
    Suffix,
}

#[derive(Debug, Clone)]
pub(crate) struct FilterRow {
    pub(crate) kind: RowKind,
    pub(crate) tag: Option<RowTag>,
    pub(crate) label: String,
    pub(crate) searchable: bool,
    pub(crate) include: bool,
    pub(crate) ranged: bool,
    pub(crate) min: String,
    pub(crate) max: String,
}

#[derive(Debug, Clone)]
pub(crate) enum TradeState {
    Idle,
    Matched { total: u32, url: String },
    Ready(Box<SearchOutcome>),
    Bulk(Box<BulkOutcome>),
    Ninja(Box<NinjaQuote>),
    Failed(String),
}

pub(crate) struct CaptureResult {
    pub(crate) item: CapturedItem,
    pub(crate) parsed: Result<Item, String>,
    pub(crate) hold_still_down: bool,
    pub(crate) compositor_window: Option<CompositorWindow>,
}

pub(crate) enum Event {
    Connected(Result<(Arc<Mutex<Host>>, Option<CompositorWindow>), String>),
    HostChecked(Option<WindowGeometry>, Option<CompositorWindow>),
    HotkeyReady,
    HotkeyPressed(HotkeyPress),
    HotkeyReleased(Combo),
    SurfaceKeyPressed(KeyPressEvent),
    SurfaceKeyReleased(KeyReleaseEvent),
    Captured(u64, Box<Result<CaptureResult, String>>),
    SearchMatched(u64, pt_trade::SearchProgress),
    Searched(u64, Result<SearchOutcome, String>),
    Exchanged(u64, Result<BulkOutcome, String>),
    NinjaQuoted(u64, Result<NinjaQuote, String>),
    TradeNotice(u64, pt_trade::Notice),
    Tray(TrayAction),
    Control(Box<ControlCommand>, ControlReply),
    RateUpdated,
    Copied,
}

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
            scale_pct: cfg.panel.effective_scale_pct(),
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
            poesessid: clean_opt(&self.poesessid).filter(|s| !s.eq_ignore_ascii_case("none")),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HotkeyField {
    Capture,
    Lock,
    Settings,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ItemViewCache {
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) badges: Vec<ItemSummaryBadge>,
    pub(crate) links: Option<ExternalLinks>,
    pub(crate) can_relax_base: bool,
    pub(crate) can_filter_corrupted: bool,
    pub(crate) is_sanctified: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedListingRow {
    pub(crate) status: AccountStatus,
    pub(crate) is_instant_buyout: bool,
    pub(crate) primary: String,
    pub(crate) original: Option<String>,
    pub(crate) count: usize,
    pub(crate) corrupted: bool,
    pub(crate) item_level: Option<u32>,
    pub(crate) age_seconds: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TradeViewCache {
    pub(crate) headline: Option<HeadlinePrice>,
    pub(crate) median_line: String,
    pub(crate) listings_footer: String,
    pub(crate) grouped_rows: Vec<CachedListingRow>,
}

#[derive(Debug, Clone)]
pub(crate) struct ExternalLinks {
    pub(crate) wiki: String,
    pub(crate) poedb: String,
    pub(crate) coe: String,
}

fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => {
                out.push('%');
                out.push(char::from(b"0123456789ABCDEF"[usize::from(other >> 4)]));
                out.push(char::from(b"0123456789ABCDEF"[usize::from(other & 0x0f)]));
            }
        }
    }
    out
}

pub(crate) fn external_links(game: Game, item: &Item) -> ExternalLinks {
    let query = encode_query(&item.info.ref_name);
    match game {
        Game::Poe1 => ExternalLinks {
            wiki: format!("https://www.poewiki.net/wiki/Special:Search?search={query}"),
            poedb: format!("https://poedb.tw/us/search?q={query}"),
            coe: String::from("https://www.craftofexile.com/"),
        },
        Game::Poe2 => ExternalLinks {
            wiki: format!("https://www.poe2wiki.net/wiki/Special:Search?search={query}"),
            poedb: format!("https://poe2db.tw/us/search?q={query}"),
            coe: String::from("https://www.craftofexile.com/?game=poe2"),
        },
    }
}

pub(crate) struct AppState {
    pub(crate) handle: LayerShellHandle,
    pub(crate) tx: Sender<Event>,
    pub(crate) rx: Receiver<Event>,
    pub(crate) live: bool,
    pub(crate) config: Config,
    pub(crate) lang: Lang,
    pub(crate) lang_forced: bool,
    pub(crate) game: Game,
    pub(crate) host: Option<Arc<Mutex<Host>>>,
    pub(crate) host_slot: Arc<Mutex<Option<Arc<Mutex<Host>>>>>,
    pub(crate) display: Option<String>,
    pub(crate) hotkey_guard: Option<HotkeysGuard>,
    pub(crate) hotkey_key: Option<(String, Combo, Combo, Combo)>,
    pub(crate) connection_error: Option<String>,
    pub(crate) hotkey_error: Option<String>,
    pub(crate) capture_error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) notice_is_error: bool,
    pub(crate) notice_is_wait: bool,
    pub(crate) captured: Option<CapturedItem>,
    pub(crate) parsed: Option<Result<Item, String>>,
    pub(crate) client: pt_trade::Client,
    pub(crate) filters: Vec<FilterRow>,
    pub(crate) pseudo: Vec<PseudoChoice>,
    pub(crate) filters_open: bool,
    pub(crate) debounce_deadline: Option<Instant>,
    pub(crate) trade: TradeState,
    pub(crate) searching: bool,
    pub(crate) search: u64,
    pub(crate) active_cancel: Option<CancelToken>,
    pub(crate) instant_buyout: bool,
    pub(crate) exact_base: bool,
    pub(crate) corrupted_filter: CorruptedFilter,
    pub(crate) sanctified_filter: SanctifiedFilter,
    pub(crate) listing_age: ListingAge,
    pub(crate) price_currency: PriceCurrency,
    pub(crate) busy: bool,
    pub(crate) capture_gen: u64,
    pub(crate) pending_capture: Option<(Option<u32>, Option<Combo>)>,
    pub(crate) reveal_after_capture: bool,
    pub(crate) quick_mode: Option<Combo>,
    pub(crate) last_pointer_side: Option<ScreenSide>,
    pub(crate) game_geometry: Option<WindowGeometry>,
    pub(crate) compositor_window: Option<CompositorWindow>,
    pub(crate) settings_open: bool,
    pub(crate) hide_after_settings: bool,
    pub(crate) recording_hotkey: Option<HotkeyField>,
    pub(crate) suppress_escape_once: bool,
    pub(crate) applied_scale_pct: u16,
    pub(crate) settings_draft: SettingsDraft,
    pub(crate) item_view: ItemViewCache,
    pub(crate) trade_view: TradeViewCache,
}

impl AppState {
    pub(crate) fn new(
        handle: LayerShellHandle,
        tx: Sender<Event>,
        rx: Receiver<Event>,
        config: Config,
        warnings: Vec<String>,
        preview: Option<Preview>,
    ) -> Self {
        let forced = lang::forced();
        let initial_game = preview.as_ref().map_or(Game::Poe1, |p| p.game);
        let ui_tag = forced
            .clone()
            .or_else(|| config.language.clone())
            .or_else(|| preview.as_ref().map(|p| p.lang.clone()))
            .unwrap_or_else(|| String::from("en"));
        let ui_lang = lang::cached_for(initial_game, &ui_tag);
        lang::set_current(ui_lang.clone());

        let client = pt_trade::Client::new();
        client.set_poesessid(config.effective_poesessid());
        let (notice, notice_is_error) = if warnings.is_empty() {
            (None, false)
        } else {
            (Some(warnings.join("; ")), true)
        };
        let live = preview.is_none();
        let display = if live {
            pt_host::display::candidates().into_iter().next()
        } else {
            None
        };
        let host_slot = Arc::new(Mutex::new(None));
        let mut state = Self {
            handle,
            tx,
            rx,
            live,
            lang: ui_lang,
            lang_forced: forced.is_some() || config.language.is_some(),
            game: initial_game,
            host: None,
            host_slot,
            display,
            hotkey_guard: None,
            hotkey_key: None,
            connection_error: None,
            hotkey_error: None,
            capture_error: None,
            notice,
            notice_is_error,
            notice_is_wait: false,
            captured: None,
            parsed: None,
            client,
            filters: Vec::new(),
            pseudo: Vec::new(),
            filters_open: true,
            debounce_deadline: None,
            trade: TradeState::Idle,
            searching: false,
            search: 0,
            active_cancel: None,
            instant_buyout: config.poe2_instant_buyout,
            exact_base: false,
            corrupted_filter: CorruptedFilter::Auto,
            sanctified_filter: SanctifiedFilter::Auto,
            listing_age: config.listing_age,
            price_currency: config.currency_for(initial_game),
            busy: false,
            capture_gen: 0,
            pending_capture: None,
            reveal_after_capture: false,
            quick_mode: None,
            last_pointer_side: None,
            game_geometry: None,
            compositor_window: compositor::query_game_window(),
            settings_open: false,
            hide_after_settings: false,
            recording_hotkey: None,
            suppress_escape_once: false,
            applied_scale_pct: config.panel.effective_scale_pct(),
            settings_draft: SettingsDraft::from_config(&config),
            item_view: ItemViewCache::default(),
            trade_view: TradeViewCache::default(),
            config,
        };

        if let Some(preview) = preview {
            let (stats, pseudo) = pt_trade::default_choices(&preview.item, &preview.data);
            state.filters = filter_rows(&preview.item, stats, &pseudo, &state.lang);
            state.pseudo = pseudo;
            state.corrupted_filter = CorruptedFilter::initial_for(&preview.item);
            state.sanctified_filter = SanctifiedFilter::initial_for(&preview.item);
            state.parsed = Some(Ok(preview.item));
            state.refresh_item_view();
            state.refresh_trade_view();
            state.filters_open = std::env::var("PT_FILTERS_OPEN")
                .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            state.settings_open = std::env::var("PT_SETTINGS_OPEN")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            state.relayout(true);
            state.start_search(false);
        } else {
            tray::set_status(TrayStatus::Waiting);
            state.spawn_tray();
            state.spawn_control_listener();
            state.spawn_watchdog();
            state.ensure_hotkeys();
        }
        state
    }

    fn emit_sender(&self) -> (Sender<Event>, LayerShellHandle) {
        (self.tx.clone(), self.handle.clone())
    }

    fn sync_tray_status(&self) {
        if !self.live {
            return;
        }
        let status = if self.hotkey_error.is_some() {
            TrayStatus::HotkeyError
        } else if self.host.is_some() {
            TrayStatus::Connected(self.game)
        } else {
            TrayStatus::Waiting
        };
        tray::set_status(status);
    }

    fn spawn_tray(&self) {
        let (tx, handle) = self.emit_sender();
        tray::spawn(move |action| {
            if tx.send(Event::Tray(action)).is_ok() {
                handle.request_redraw();
            }
        });
    }

    fn spawn_control_listener(&self) {
        let (tx, handle) = self.emit_sender();
        instance::spawn_listener(move |command, reply| {
            if tx.send(Event::Control(Box::new(command), reply)).is_err() {
                return false;
            }
            handle.request_redraw();
            true
        });
    }

    fn spawn_watchdog(&self) {
        let (tx, handle) = self.emit_sender();
        let host_slot = Arc::clone(&self.host_slot);
        let initial_cw = self.compositor_window.clone();
        std::thread::spawn(move || {
            let mut last_geom: Option<WindowGeometry> = None;
            let mut last_cw: Option<CompositorWindow> = initial_cw;
            loop {
                let current_host = host_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let sleep_secs = match current_host {
                    None => {
                        let result = Host::connect(GAME_TITLE)
                            .map(|h| {
                                let cw = compositor::query_game_window();
                                last_geom = h.game_geometry();
                                last_cw = cw.clone();
                                (Arc::new(Mutex::new(h)), cw)
                            })
                            .map_err(|e| e.to_string());
                        if tx.send(Event::Connected(result)).is_err() {
                            return;
                        }
                        handle.request_redraw();
                        WATCHDOG_DISCONNECTED_SECS
                    }
                    Some(host) => {
                        let geom = host
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .game()
                            .ok()
                            .map(|g| g.geometry);
                        let cw = geom.and_then(|_| compositor::query_game_window());
                        // Only wake the UI thread when window presence or geometry actually changed.
                        if geom.is_none() || geom != last_geom || cw != last_cw {
                            last_geom = geom;
                            last_cw = cw.clone();
                            if tx.send(Event::HostChecked(geom, cw)).is_err() {
                                return;
                            }
                            handle.request_redraw();
                        }
                        WATCHDOG_CONNECTED_SECS
                    }
                };
                std::thread::sleep(Duration::from_secs(sleep_secs));
            }
        });
    }

    pub(crate) fn ensure_hotkeys(&mut self) {
        if !self.live {
            return;
        }
        let Some(display) = self.display.clone() else {
            return;
        };
        let key = (
            display.clone(),
            self.config.hotkey,
            self.config.lock_hotkey,
            self.config.settings_hotkey,
        );
        if self.hotkey_key.as_ref() == Some(&key) {
            return;
        }
        // Drop old guard first so XGrabKey releases cleanly before re-grabbing.
        self.hotkey_guard = None;
        self.hotkey_key = Some(key);

        let mut combos = vec![self.config.hotkey];
        if !combos.contains(&self.config.lock_hotkey) {
            combos.push(self.config.lock_hotkey);
        }
        if !combos.contains(&self.config.settings_hotkey) {
            combos.push(self.config.settings_hotkey);
        }
        let (tx, handle) = self.emit_sender();
        match Hotkeys::spawn_for_game(&display, &combos) {
            Ok(hotkeys) => {
                let (guard, receiver) = hotkeys.into_parts();
                self.hotkey_guard = Some(guard);
                let _ = tx.send(Event::HotkeyReady);
                std::thread::spawn(move || {
                    for event in receiver {
                        let msg = match event {
                            HotkeyEvent::Pressed(press) => Event::HotkeyPressed(press),
                            HotkeyEvent::Released(combo) => Event::HotkeyReleased(combo),
                        };
                        if tx.send(msg).is_err() {
                            return;
                        }
                        handle.request_redraw();
                    }
                });
            }
            Err(error) => {
                self.hotkey_error = Some(error.to_string());
                self.sync_tray_status();
            }
        }
    }

    fn spawn_warm_caches(&self) {
        let client = self.client.clone();
        let game = self.game;
        let league_override = self.config.league_override(game).map(str::to_owned);
        let preferred_lang = lang::forced().or_else(|| self.config.language.clone());
        std::thread::spawn(move || {
            // Warm only the active/configured language to keep idle RSS low; secondary client
            // languages load lazily on first capture.
            let target_lang = preferred_lang
                .as_deref()
                .filter(|tag| pt_data::is_supported_language(tag))
                .unwrap_or("en");
            let _ = game_data(game, target_lang);
            let Ok(league) = search_league(&client, game, league_override.as_deref()) else {
                return;
            };
            if game == Game::Poe2 {
                let _ = poe2_overview_cached(&client, &league, "Currency");
            }
        });
    }

    pub(crate) fn refresh_item_view(&mut self) {
        self.item_view = match &self.parsed {
            Some(Ok(item)) => {
                let hint = self
                    .lang
                    .category_hint(item.rarity, item.category.as_deref());
                let subtitle = match &item.base_type {
                    Some(base) if base != &item.name => format!("{hint} · {base}"),
                    _ => hint,
                };
                ItemViewCache {
                    title: item.name.to_uppercase(),
                    subtitle,
                    badges: item_summary_badges(item, &self.lang),
                    links: Some(external_links(self.game, item)),
                    can_relax_base: pt_trade::query::uses_category_search(item),
                    can_filter_corrupted: supports_corrupted_filter(item),
                    is_sanctified: item.is_sanctified,
                }
            }
            _ => ItemViewCache::default(),
        };
    }

    pub(crate) fn refresh_trade_view(&mut self) {
        let TradeState::Ready(outcome) = &self.trade else {
            self.trade_view = TradeViewCache::default();
            return;
        };
        let rate = match self.game {
            Game::Poe1 => cached_divine_rate(&outcome.league).map(MarketRate::Poe1),
            Game::Poe2 => cached_poe2_market_rate(&outcome.league),
        };
        let target = self.price_currency.primary_unit(self.game);
        let headline = headline_price(
            &self.lang,
            outcome,
            rate.as_ref(),
            self.price_currency,
            self.game,
        );
        let median_line = median_with_sellers_text(&self.lang, outcome, rate.as_ref(), target);
        let listings_footer =
            self.lang
                .count_with("pt.listings", outcome.total as u64, &outcome.league);
        let grouped_rows = outcome
            .grouped_listings()
            .into_iter()
            .take(LISTINGS_SHOWN)
            .map(|grouped| {
                let listing = grouped.listing;
                let (primary, original) = match format_listing_price(listing, target, rate.as_ref())
                {
                    Some((p, o)) => (p, o),
                    None => (String::from("—"), None),
                };
                CachedListingRow {
                    status: listing.status,
                    is_instant_buyout: listing.is_instant_buyout,
                    primary,
                    original,
                    count: grouped.count,
                    corrupted: listing.corrupted,
                    item_level: listing.item_level,
                    age_seconds: listing.age_seconds(),
                }
            })
            .collect();
        self.trade_view = TradeViewCache {
            headline,
            median_line,
            listings_footer,
            grouped_rows,
        };
    }

    pub(crate) fn relayout(&self, force_show: bool) {
        let outputs = self.handle.outputs();
        let chosen = if let PanelOutput::Named(name) = &self.config.panel.output {
            outputs
                .iter()
                .find(|o| o.name.as_deref() == Some(name.as_str()))
                .or_else(|| outputs.first())
        } else {
            output_for_game(
                &outputs,
                self.compositor_window.as_ref(),
                self.game_geometry,
            )
        };
        let output_metrics = chosen.map(|o| (o.logical_width, o.logical_height, o.scale_factor));
        let output_name = match &self.config.panel.output {
            PanelOutput::Named(name) => Some(name.clone()),
            PanelOutput::Active if !self.settings_open => {
                chosen.and_then(|o| o.name.clone()).or_else(|| {
                    self.compositor_window
                        .as_ref()
                        .and_then(|cw| cw.output_name.clone())
                })
            }
            PanelOutput::Active => None,
        };
        let cfg = compute_surface_config(
            self.config.panel.anchor,
            self.last_pointer_side,
            output_metrics,
            output_name,
            self.game_geometry,
            self.compositor_window.as_ref(),
            f32::from(self.effective_scale_pct()) / 100.0,
        );
        if force_show || self.handle.is_visible() {
            self.handle.show_with(cfg);
        }
    }

    pub(crate) fn effective_scale_pct(&self) -> u16 {
        if self.settings_open {
            self.settings_draft
                .scale_pct
                .clamp(MIN_SCALE_PCT, MAX_SCALE_PCT)
        } else {
            self.config.panel.effective_scale_pct()
        }
    }

    pub(crate) fn adjust_scale(&mut self, delta: i16) {
        let current = self.effective_scale_pct() as i16;
        let next = (current + delta).clamp(MIN_SCALE_PCT as i16, MAX_SCALE_PCT as i16) as u16;
        if self.settings_open {
            self.settings_draft.scale_pct = next;
        } else {
            self.config.panel.scale_pct = next;
            if self.live {
                let _ = self.config.save();
            }
        }
        self.notice = Some(self.lang.f1("pt.scale_changed", next));
        self.notice_is_error = false;
        self.notice_is_wait = false;
    }

    pub(crate) fn reset_scale(&mut self) {
        let next = pt_core::config::DEFAULT_SCALE_PCT;
        if self.settings_open {
            self.settings_draft.scale_pct = next;
        } else {
            self.config.panel.scale_pct = next;
            if self.live {
                let _ = self.config.save();
            }
        }
        self.notice = Some(self.lang.f1("pt.scale_changed", next));
        self.notice_is_error = false;
        self.notice_is_wait = false;
    }

    pub(crate) fn show_panel(&mut self) {
        self.quick_mode = None;
        self.relayout(true);
    }

    pub(crate) fn hide_panel(&mut self) {
        tracing::debug!(
            was_visible = self.handle.is_visible(),
            quick_mode = ?self.quick_mode,
            "hide_panel"
        );
        self.quick_mode = None;
        self.reveal_after_capture = false;
        self.settings_open = false;
        self.hide_after_settings = false;
        self.recording_hotkey = None;
        self.capture_gen += 1;
        self.pending_capture = None;
        self.cancel_search();
        if let Some(guard) = &self.hotkey_guard {
            guard.clear_holds();
        }
        self.handle.hide();
    }

    pub(crate) fn reload_config(&mut self) {
        let (config, warnings) = Config::load();
        for warning in &warnings {
            tracing::warn!("{warning}");
        }
        self.instant_buyout = config.poe2_instant_buyout;
        self.listing_age = config.listing_age;
        self.price_currency = config.currency_for(self.game);
        let env_lang = lang::forced();
        self.lang_forced = env_lang.is_some() || config.language.is_some();
        if let Some(tag) = env_lang.or_else(|| config.language.clone()) {
            let ui_lang = lang::cached_for(self.game, &tag);
            lang::set_current(ui_lang.clone());
            self.lang = ui_lang;
        }
        self.client.set_poesessid(config.effective_poesessid());
        self.config = config;
        self.refresh_item_view();
        self.refresh_trade_view();
        self.ensure_hotkeys();
        self.relayout(false);
        self.notice_is_wait = false;
        if warnings.is_empty() {
            self.notice = Some(self.lang.text("pt.config_reloaded"));
            self.notice_is_error = false;
        } else {
            self.notice = Some(warnings.join("; "));
            self.notice_is_error = true;
        }
    }

    pub(crate) fn open_settings(&mut self) {
        self.quick_mode = None;
        self.hide_after_settings = !self.handle.is_visible();
        self.settings_draft = SettingsDraft::from_config(&self.config);
        self.recording_hotkey = None;
        self.settings_open = true;
        self.relayout(true);
    }

    pub(crate) fn close_settings(&mut self) {
        self.settings_open = false;
        self.recording_hotkey = None;
        if self.hide_after_settings {
            self.hide_after_settings = false;
            self.handle.hide();
        } else {
            self.relayout(false);
        }
    }

    pub(crate) fn save_settings(&mut self) {
        let new_config = match self.settings_draft.build_config(&self.lang) {
            Ok(cfg) => cfg,
            Err(error) => {
                self.settings_draft.error = Some(error);
                return;
            }
        };
        if let Err(error) = new_config.save() {
            self.settings_draft.error = Some(error);
            return;
        }
        self.instant_buyout = new_config.poe2_instant_buyout;
        self.listing_age = new_config.listing_age;
        self.price_currency = new_config.currency_for(self.game);
        let env_lang = lang::forced();
        self.lang_forced = env_lang.is_some() || new_config.language.is_some();
        if let Some(tag) = env_lang.or_else(|| new_config.language.clone()) {
            let ui_lang = lang::cached_for(self.game, &tag);
            lang::set_current(ui_lang.clone());
            self.lang = ui_lang;
        }
        self.client.set_poesessid(new_config.effective_poesessid());
        self.config = new_config;
        self.refresh_item_view();
        self.refresh_trade_view();
        self.ensure_hotkeys();
        self.notice = Some(self.lang.text("pt.settings.saved"));
        self.notice_is_error = false;
        self.notice_is_wait = false;
        self.recording_hotkey = None;
        self.close_settings();
    }

    pub(crate) fn drain_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            self.handle_event(event);
        }
        if let Some(deadline) = self.debounce_deadline
            && Instant::now() >= deadline
        {
            self.debounce_deadline = None;
            self.start_search(false);
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Connected(result) => match result {
                Ok((host, cw)) => {
                    {
                        let guard = host.lock().unwrap_or_else(PoisonError::into_inner);
                        self.display = Some(guard.display().to_owned());
                        if let Some(kind) = guard.game_kind() {
                            let new_game = host_game_to_data(kind);
                            if self.game != new_game {
                                self.game = new_game;
                                self.price_currency = self.config.currency_for(new_game);
                            }
                        }
                        self.game_geometry = guard.game_geometry();
                    }
                    self.compositor_window = cw;
                    self.connection_error = None;
                    *self
                        .host_slot
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&host));
                    self.host = Some(host);
                    self.sync_tray_status();
                    self.ensure_hotkeys();
                    self.spawn_warm_caches();
                    self.relayout(false);
                }
                Err(error) => {
                    self.connection_error = Some(error);
                    *self
                        .host_slot
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                    self.host = None;
                    self.compositor_window = None;
                    self.sync_tray_status();
                }
            },
            Event::HostChecked(geom, cw) => {
                if let Some(geom) = geom {
                    let changed = self.game_geometry != Some(geom) || self.compositor_window != cw;
                    self.game_geometry = Some(geom);
                    self.compositor_window = cw;
                    if changed {
                        self.relayout(false);
                    }
                } else {
                    *self
                        .host_slot
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                    self.host = None;
                    self.game_geometry = None;
                    self.compositor_window = None;
                    self.connection_error = Some(String::from("the game window is gone"));
                    self.sync_tray_status();
                }
            }
            Event::HotkeyReady => {
                self.hotkey_error = None;
                self.sync_tray_status();
            }
            Event::HotkeyPressed(press) => {
                let combo = press.combo;
                tracing::debug!(
                    ?combo,
                    consumed = press.consumed,
                    visible = self.handle.is_visible(),
                    busy = self.busy,
                    quick_mode = ?self.quick_mode,
                    "Event::HotkeyPressed"
                );
                if combo == self.config.settings_hotkey {
                    if self.handle.is_visible() && self.settings_open {
                        self.close_settings();
                    } else {
                        self.open_settings();
                    }
                    return;
                }
                let is_pin = combo == self.config.lock_hotkey;
                if !is_pin
                    && self.quick_mode == Some(combo)
                    && (self.busy || self.handle.is_visible() || self.reveal_after_capture)
                {
                    tracing::debug!(
                        ?combo,
                        "Event::HotkeyPressed ignored (already active in quick_mode)"
                    );
                    return;
                }
                let hold_combo = (!is_pin).then_some(combo);
                self.quick_mode = hold_combo;
                self.settings_open = false;
                self.hide_after_settings = false;
                if !self.handle.is_visible() {
                    self.reveal_after_capture = true;
                }
                let trigger_keysym =
                    (!(press.consumed && combo.modifiers == 0)).then_some(combo.keysym);
                self.start_capture(trigger_keysym, hold_combo);
            }
            Event::HotkeyReleased(combo) => {
                tracing::debug!(?combo, quick_mode = ?self.quick_mode, "Event::HotkeyReleased");
                if self.quick_mode == Some(combo) {
                    self.hide_panel();
                }
            }
            Event::SurfaceKeyPressed(ev) => {
                if !self.settings_open {
                    return;
                }
                let Some(field) = self.recording_hotkey else {
                    return;
                };
                if ev.keysym == 0xff1b || ev.base_keysym == 0xff1b {
                    self.recording_hotkey = None;
                    self.suppress_escape_once = true;
                    return;
                }
                if Combo::is_modifier_keysym(ev.keysym) || Combo::is_modifier_keysym(ev.base_keysym)
                {
                    return;
                }
                let mut mods = 0u16;
                if ev.ctrl {
                    mods |= Combo::CONTROL;
                }
                if ev.alt {
                    mods |= Combo::ALT;
                }
                if ev.shift {
                    mods |= Combo::SHIFT;
                }
                let result = Combo::from_xkb(mods, ev.base_keysym)
                    .or_else(|_| Combo::from_xkb(mods, ev.keysym));
                match result {
                    Ok(combo) => {
                        let text = combo.to_string();
                        match field {
                            HotkeyField::Capture => self.settings_draft.hotkey = text,
                            HotkeyField::Lock => self.settings_draft.lock_hotkey = text,
                            HotkeyField::Settings => self.settings_draft.settings_hotkey = text,
                        }
                        self.settings_draft.error = None;
                    }
                    Err(err) => {
                        self.settings_draft.error = Some(err);
                    }
                }
                self.recording_hotkey = None;
            }
            Event::SurfaceKeyReleased(ev) => {
                tracing::debug!(
                    keysym = format_args!("{:#x}", ev.keysym),
                    ctrl = ev.ctrl,
                    shift = ev.shift,
                    alt = ev.alt,
                    quick_mode = ?self.quick_mode,
                    "Event::SurfaceKeyReleased"
                );
                let matched = if let Some(combo) = self.quick_mode {
                    if combo.modifiers != 0 {
                        (combo.modifiers & Combo::CONTROL != 0 && !ev.ctrl)
                            || (combo.modifiers & Combo::SHIFT != 0 && !ev.shift)
                            || (combo.modifiers & Combo::ALT != 0 && !ev.alt)
                    } else {
                        ev.keysym == combo.keysym
                            || Combo::from_xkb(0, ev.keysym)
                                .is_ok_and(|normalized| normalized.keysym == combo.keysym)
                    }
                } else {
                    false
                };
                if let Some(guard) = &self.hotkey_guard {
                    guard.clear_holds();
                }
                if matched {
                    self.hide_panel();
                }
            }
            Event::Captured(capture_gen, result) => {
                self.busy = false;
                if let Some((trig, hold)) = self.pending_capture.take() {
                    if hold.is_none() || self.quick_mode == hold {
                        self.start_capture(trig, hold);
                    }
                    return;
                }
                if capture_gen != self.capture_gen {
                    tracing::debug!(
                        capture_gen,
                        current_gen = self.capture_gen,
                        "Event::Captured dropped (stale capture_gen)"
                    );
                    return;
                }
                let reveal = std::mem::take(&mut self.reveal_after_capture);
                match *result {
                    Ok(captured) => {
                        if self.quick_mode.is_some() && !captured.hold_still_down {
                            tracing::debug!(
                                quick_mode = ?self.quick_mode,
                                "Event::Captured dropped (hold released before capture finished)"
                            );
                            self.hide_panel();
                            return;
                        }
                        let game = host_game_to_data(captured.item.game);
                        let game_changed = self.game != game;
                        self.game = game;
                        if game_changed {
                            self.price_currency = self.config.currency_for(game);
                            self.sync_tray_status();
                        }
                        self.game_geometry = Some(captured.item.game_geometry);
                        if captured.compositor_window.is_some() {
                            self.compositor_window = captured.compositor_window;
                        }
                        self.last_pointer_side = captured.item.pointer_side;
                        let language = captured.item.language;
                        if !self.lang_forced {
                            let ui_lang = lang::cached_for(game, language);
                            if game_changed || ui_lang.code() != self.lang.code() {
                                self.lang = ui_lang;
                                lang::set_current(self.lang.clone());
                            }
                        }
                        let parsed = captured.parsed;
                        self.capture_error = parsed.as_ref().err().cloned();
                        if let Ok(item) = &parsed
                            && let Ok(data) = game_data(game, language)
                        {
                            let (stats, pseudo) = pt_trade::default_choices(item, &data);
                            self.filters = filter_rows(item, stats, &pseudo, &self.lang);
                            self.pseudo = pseudo;
                            self.filters_open = true;
                            self.exact_base = false;
                            self.corrupted_filter = CorruptedFilter::initial_for(item);
                            self.sanctified_filter = SanctifiedFilter::initial_for(item);
                            self.trade = TradeState::Idle;
                        } else {
                            self.cancel_search();
                            self.trade = TradeState::Idle;
                        }
                        let ok = parsed.is_ok();
                        self.parsed = Some(parsed);
                        self.captured = Some(captured.item);
                        self.refresh_item_view();
                        self.refresh_trade_view();
                        tracing::debug!(
                            reveal,
                            visible = self.handle.is_visible(),
                            "calling relayout after capture"
                        );
                        self.relayout(reveal);
                        if ok {
                            self.start_search(false);
                        }
                    }
                    Err(error) => {
                        self.capture_error = Some(error);
                        if reveal {
                            self.relayout(true);
                        }
                    }
                }
            }
            Event::SearchMatched(id, progress) if id == self.search => {
                if !matches!(self.trade, TradeState::Ready(_)) {
                    self.trade = TradeState::Matched {
                        total: progress.total,
                        url: progress.url,
                    };
                }
            }
            Event::Searched(id, result) if id == self.search => {
                self.searching = false;
                self.active_cancel = None;
                if self.notice_is_wait {
                    self.notice = None;
                    self.notice_is_wait = false;
                }
                match result {
                    Ok(outcome) => self.trade = TradeState::Ready(Box::new(outcome)),
                    Err(error) => self.trade = TradeState::Failed(error),
                }
                self.refresh_trade_view();
            }
            Event::Exchanged(id, result) if id == self.search => {
                self.searching = false;
                self.active_cancel = None;
                match result {
                    Ok(outcome) => self.trade = TradeState::Bulk(Box::new(outcome)),
                    Err(error) => self.trade = TradeState::Failed(error),
                }
                self.refresh_trade_view();
            }
            Event::NinjaQuoted(id, result) if id == self.search => {
                self.searching = false;
                self.active_cancel = None;
                match result {
                    Ok(quote) => self.trade = TradeState::Ninja(Box::new(quote)),
                    Err(error) => self.trade = TradeState::Failed(error),
                }
                self.refresh_trade_view();
            }
            Event::TradeNotice(id, notice) if id == self.search => {
                let text = match notice {
                    pt_trade::Notice::RateLimited { wait_seconds } => {
                        self.lang.f1("pt.rate_limited_wait", wait_seconds)
                    }
                    pt_trade::Notice::Pacing { wait_seconds } => {
                        self.lang.f1("pt.pacing_wait", wait_seconds)
                    }
                };
                self.notice = Some(text);
                self.notice_is_error = false;
                self.notice_is_wait = true;
            }
            Event::Copied => {
                self.notice = Some(self.lang.text("pt.copied"));
                self.notice_is_error = false;
            }
            Event::Tray(action) => match action {
                TrayAction::TogglePanel => {
                    if self.handle.is_visible() {
                        self.hide_panel();
                    } else {
                        self.show_panel();
                    }
                }
                TrayAction::ShowPanel => self.show_panel(),
                TrayAction::HidePanel => self.hide_panel(),
                TrayAction::OpenSettings => self.open_settings(),
                TrayAction::ReloadConfig => self.reload_config(),
                TrayAction::Quit => {
                    instance::cleanup();
                    self.handle.close();
                }
            },
            Event::Control(command, reply) => self.handle_control(*command, reply),
            Event::RateUpdated => self.refresh_trade_view(),
            _ => {}
        }
    }

    fn handle_control(&mut self, command: ControlCommand, reply: ControlReply) {
        match command {
            ControlCommand::Toggle => {
                if self.handle.is_visible() {
                    self.hide_panel();
                } else {
                    self.show_panel();
                }
                reply.send("ok");
            }
            ControlCommand::Show => {
                self.show_panel();
                reply.send("ok");
            }
            ControlCommand::Hide => {
                self.hide_panel();
                reply.send("ok");
            }
            ControlCommand::OpenSettings => {
                self.open_settings();
                reply.send("ok");
            }
            ControlCommand::CloseSettings => {
                self.close_settings();
                reply.send("ok");
            }
            ControlCommand::SetFiltersOpen(open) => {
                self.quick_mode = None;
                self.filters_open = open;
                reply.send("ok");
            }
            ControlCommand::Feed {
                game,
                lang: item_lang,
                path,
                search,
            } => match std::fs::read_to_string(&path) {
                Ok(text) => match game_data(game, &item_lang).and_then(|data| {
                    pt_item::parse(&text, &data)
                        .map(|item| (data, item))
                        .map_err(|error| error.to_string())
                }) {
                    Ok((data, item)) => {
                        let game_changed = self.game != game;
                        self.game = game;
                        if game_changed {
                            self.price_currency = self.config.currency_for(game);
                            self.sync_tray_status();
                        }
                        if !self.lang_forced {
                            let ui_lang = lang::cached_for(game, &item_lang);
                            self.lang = ui_lang;
                            lang::set_current(self.lang.clone());
                        }
                        let (stats, pseudo) = pt_trade::default_choices(&item, &data);
                        self.filters = filter_rows(&item, stats, &pseudo, &self.lang);
                        self.pseudo = pseudo;
                        self.filters_open = true;
                        self.exact_base = false;
                        self.corrupted_filter = CorruptedFilter::initial_for(&item);
                        self.sanctified_filter = SanctifiedFilter::initial_for(&item);
                        self.compositor_window = compositor::query_game_window();
                        self.settings_open = false;
                        self.hide_after_settings = false;
                        self.quick_mode = None;
                        self.capture_error = None;
                        self.trade = TradeState::Idle;
                        self.captured = Some(CapturedItem {
                            text,
                            language: match item_lang.as_str() {
                                "ru" => "ru",
                                "ko" => "ko",
                                "cmn-Hant" => "cmn-Hant",
                                _ => "en",
                            },
                            game: match game {
                                Game::Poe1 => GameKind::Poe1,
                                Game::Poe2 => GameKind::Poe2,
                            },
                            pointer_side: None,
                            game_geometry: self.game_geometry.unwrap_or(WindowGeometry {
                                x: 0,
                                y: 0,
                                width: 1920,
                                height: 1080,
                            }),
                        });
                        self.parsed = Some(Ok(item));
                        self.refresh_item_view();
                        self.refresh_trade_view();
                        self.relayout(true);
                        if search {
                            self.start_search(false);
                        } else {
                            self.cancel_search();
                        }
                        reply.send("ok");
                    }
                    Err(error) => reply.send(format!("error: {error}")),
                },
                Err(error) => reply.send(format!("error: {error}")),
            },
            ControlCommand::State => {
                reply.send(self.control_state_json());
            }
            ControlCommand::Quit => {
                reply.send("ok");
                instance::cleanup();
                self.handle.close();
            }
        }
    }

    fn control_state_json(&self) -> String {
        let outputs: Vec<serde_json::Value> = self
            .handle
            .outputs()
            .into_iter()
            .map(|o| {
                serde_json::json!({
                    "global_name": o.global_name,
                    "name": o.name,
                    "logical_x": o.logical_x,
                    "logical_y": o.logical_y,
                    "logical_width": o.logical_width,
                    "logical_height": o.logical_height,
                    "physical_width": o.physical_width,
                    "physical_height": o.physical_height,
                    "scale_factor": o.scale_factor,
                })
            })
            .collect();
        let game_geometry = self.game_geometry.map(|g| {
            serde_json::json!({
                "x": g.x,
                "y": g.y,
                "width": g.width,
                "height": g.height,
            })
        });
        let compositor_window = self.compositor_window.as_ref().map(|cw| {
            serde_json::json!({
                "output_name": cw.output_name,
                "x": cw.x,
                "y": cw.y,
                "width": cw.width,
                "height": cw.height,
                "is_floating": cw.is_floating,
            })
        });
        let trade = match &self.trade {
            TradeState::Idle => serde_json::json!({"kind": "idle"}),
            TradeState::Matched { total, url } => {
                serde_json::json!({"kind": "matched", "total": total, "url": url})
            }
            TradeState::Ready(outcome) => serde_json::json!({
                "kind": "ready",
                "league": outcome.league,
                "total": outcome.total,
                "fetched": outcome.listings.len(),
                "url": outcome.url,
            }),
            TradeState::Bulk(outcome) => serde_json::json!({
                "kind": "bulk",
                "league": outcome.league,
                "total": outcome.total,
                "offers": outcome.offers.len(),
                "url": outcome.url,
            }),
            TradeState::Ninja(quote) => serde_json::json!({
                "kind": "ninja",
                "league": quote.league,
                "exalted": quote.exalted,
                "divine": quote.divine,
                "url": quote.url,
            }),
            TradeState::Failed(error) => serde_json::json!({"kind": "failed", "error": error}),
        };
        let item_name = self
            .parsed
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|i| i.name.clone());
        let filters_active = self
            .filters
            .iter()
            .filter(|r| r.searchable && r.include)
            .count();
        serde_json::json!({
            "visible": self.handle.is_visible(),
            "settings_open": self.settings_open,
            "filters_open": self.filters_open,
            "searching": self.searching,
            "busy": self.busy,
            "game": self.game.dir_name(),
            "lang": self.lang.code(),
            "item_name": item_name,
            "filters_active": filters_active,
            "outputs": outputs,
            "game_geometry": game_geometry,
            "compositor_window": compositor_window,
            "trade": trade,
            "capture_error": self.capture_error,
            "hotkey_error": self.hotkey_error,
        })
        .to_string()
    }

    pub(crate) fn start_capture(&mut self, trigger_keysym: Option<u32>, hold_combo: Option<Combo>) {
        let Some(host) = self.host.as_ref().map(Arc::clone) else {
            return;
        };
        if self.busy {
            self.capture_gen += 1;
            self.pending_capture = Some((trigger_keysym, hold_combo));
            return;
        }
        self.capture_gen += 1;
        let capture_gen = self.capture_gen;
        self.busy = true;
        self.capture_error = None;
        self.notice = None;
        self.notice_is_error = false;
        self.notice_is_wait = false;

        let options = CaptureOptions {
            restore_clipboard: self.config.clipboard.restore,
            advanced_copy: self.config.copy_mode == CopyMode::Advanced,
            trigger_keysym,
        };
        let ui_lang = self.lang.clone();
        let known_geom = self.game_geometry;
        let has_cw = self.compositor_window.is_some();
        let (tx, handle) = self.emit_sender();
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = (|| {
                let (item, hold_still_down) = {
                    let mut guard = host.lock().unwrap_or_else(PoisonError::into_inner);
                    let item = guard
                        .capture_item_text(&options)
                        .map_err(|e| e.to_string())?;
                    let still = hold_combo.is_none_or(|c| guard.is_combo_held(c));
                    (item, still)
                };
                let capture_ms = started.elapsed().as_millis() as u64;
                let game = host_game_to_data(item.game);
                let parse_started = Instant::now();
                let parsed = if pt_data::is_supported_language(item.language) {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        parse_item(game, &item.text, item.language)
                    }))
                    .unwrap_or_else(|_| Err(String::from("the item text could not be parsed")))
                } else {
                    Err(unsupported_language_error(item.language, Some(&ui_lang)))
                };
                tracing::info!(
                    capture_ms,
                    parse_ms = parse_started.elapsed().as_millis() as u64,
                    hold_still_down,
                    game = %game.label(),
                    "item captured"
                );
                let compositor_window = if !has_cw || Some(item.game_geometry) != known_geom {
                    compositor::query_game_window()
                } else {
                    None
                };
                Ok(CaptureResult {
                    item,
                    parsed,
                    hold_still_down,
                    compositor_window,
                })
            })();
            let _ = tx.send(Event::Captured(capture_gen, Box::new(result)));
            handle.request_redraw();
        });
    }

    pub(crate) fn copy_captured(&mut self) {
        let (Some(host), Some(captured)) = (self.host.clone(), self.captured.clone()) else {
            return;
        };
        let (tx, handle) = self.emit_sender();
        std::thread::spawn(move || {
            host.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write_clipboard(captured.text);
            let _ = tx.send(Event::Copied);
            handle.request_redraw();
        });
    }

    pub(crate) fn schedule_debounce(&mut self) {
        self.cancel_search();
        self.debounce_deadline = Some(Instant::now() + Duration::from_millis(DEBOUNCE_MS));
    }

    pub(crate) fn cancel_search(&mut self) {
        if let Some(prev) = self.active_cancel.take() {
            prev.cancel();
        }
        self.search += 1;
        self.searching = false;
    }

    fn next_search(&mut self) -> (u64, CancelToken) {
        if let Some(prev) = self.active_cancel.take() {
            prev.cancel();
        }
        self.debounce_deadline = None;
        self.search += 1;
        self.searching = true;
        let token = CancelToken::new();
        self.active_cancel = Some(token.clone());
        (self.search, token)
    }

    pub(crate) fn loosen_filters(&mut self) {
        self.quick_mode = None;
        for row in &mut self.filters {
            if !(row.searchable && row.include) {
                continue;
            }
            if let Ok(Some(min)) = bound(&row.min, &row.label, &self.lang) {
                row.min = bound_text(Some(loosened(min)));
            }
        }
        self.start_search(false);
    }

    pub(crate) fn clear_filters(&mut self) {
        self.quick_mode = None;
        for row in &mut self.filters {
            row.include = false;
        }
        self.start_search(false);
    }

    pub(crate) fn reset_default_filters(&mut self) {
        let Some(Ok(item)) = self.parsed.as_ref() else {
            return;
        };
        let lang_code = self
            .captured
            .as_ref()
            .map(|c| c.language)
            .unwrap_or_else(|| self.lang.code());
        let data = match game_data(self.game, lang_code) {
            Ok(data) => data,
            Err(_) => return,
        };
        let (stats, pseudo) = pt_trade::default_choices(item, &data);
        self.filters = filter_rows(item, stats, &pseudo, &self.lang);
        self.pseudo = pseudo;
        self.exact_base = false;
        self.corrupted_filter = CorruptedFilter::initial_for(item);
        self.sanctified_filter = SanctifiedFilter::initial_for(item);
        self.quick_mode = None;
        self.start_search(false);
    }

    pub(crate) fn start_search(&mut self, bypass_cache: bool) {
        let Some(Ok(item)) = self.parsed.as_ref() else {
            self.cancel_search();
            self.trade = TradeState::Idle;
            return;
        };
        if let Some(overview_type) = pt_trade::ninja::overview_type_for(item)
            && item.game == Game::Poe2
        {
            let item = item.clone();
            let league_override = self.config.league_override(Game::Poe2).map(str::to_owned);
            let (search, _) = self.next_search();
            let client = self.client.clone();
            let (tx, handle) = self.emit_sender();
            std::thread::spawn(move || {
                let res = search_league(&client, Game::Poe2, league_override.as_deref())
                    .and_then(|league| ninja_quote_for(&client, &league, overview_type, &item));
                let _ = tx.send(Event::NinjaQuoted(search, res));
                handle.request_redraw();
            });
            return;
        }
        if let Some(exchange) = pt_trade::build_exchange_request(item) {
            let league_override = self.config.league_override(Game::Poe1).map(str::to_owned);
            let (search, cancel) = self.next_search();
            let client = self.client.clone();
            let lang = self.lang.clone();
            let (tx, handle) = self.emit_sender();
            std::thread::spawn(move || {
                let tx_n = tx.clone();
                let h_n = handle.clone();
                let mut on_notice = move |n| {
                    let _ = tx_n.send(Event::TradeNotice(search, n));
                    h_n.request_redraw();
                };
                let res = search_league(&client, Game::Poe1, league_override.as_deref()).and_then(
                    |league| {
                        client
                            .exchange_cancellable(&league, &exchange, &cancel, &mut on_notice)
                            .map_err(|e| error_text(&e, &lang))
                    },
                );
                let _ = tx.send(Event::Exchanged(search, res));
                handle.request_redraw();
            });
            return;
        }

        let (choices, properties, pseudo) =
            match choices_of(&self.filters, &self.pseudo, &self.lang) {
                Ok(c) => c,
                Err(error) => {
                    self.notice = Some(error);
                    self.notice_is_error = true;
                    return;
                }
            };
        let item = item.clone();
        let game = item.game;
        let status = if game == Game::Poe2 && self.instant_buyout {
            ListingStatus::Securable
        } else {
            ListingStatus::Available
        };
        let options = QueryOptions {
            status,
            max_age: self.listing_age,
            price_currency: Some(self.price_currency),
            exact_base: self.exact_base,
            corrupted: self.corrupted_filter,
            sanctified: self.sanctified_filter,
        };
        let league_override = self.config.league_override(game).map(str::to_owned);
        let (search, cancel) = self.next_search();
        let client = self.client.clone();
        let lang = self.lang.clone();
        let (tx, handle) = self.emit_sender();

        std::thread::spawn(move || {
            let res = (|| {
                let league = search_league(&client, game, league_override.as_deref())?;
                let request = pt_trade::build_query_with_options(
                    &item,
                    &league,
                    &choices,
                    &properties,
                    &pseudo,
                    options,
                );
                let cache_key = serde_json::to_string(&request)
                    .ok()
                    .map(|body| (game, league.clone(), body));
                if !bypass_cache
                    && let Some(key) = &cache_key
                    && let Some(cached) = search_cache()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(key, Instant::now())
                {
                    return Ok(cached);
                }
                let tx_p = tx.clone();
                let h_p = handle.clone();
                let mut on_progress = move |p| {
                    let _ = tx_p.send(Event::SearchMatched(search, p));
                    h_p.request_redraw();
                };
                let tx_n = tx.clone();
                let h_n = handle.clone();
                let mut on_notice = move |n| {
                    let _ = tx_n.send(Event::TradeNotice(search, n));
                    h_n.request_redraw();
                };
                let outcome = client
                    .price_check_progressive(
                        game,
                        &league,
                        &request,
                        &cancel,
                        &mut on_progress,
                        &mut on_notice,
                    )
                    .map_err(|e| error_text(&e, &lang))?;
                if let Some(key) = cache_key {
                    search_cache()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(key, outcome.clone(), Instant::now());
                }
                Ok(outcome)
            })();
            let league = res.as_ref().ok().map(|o| o.league.clone());
            let _ = tx.send(Event::Searched(search, res));
            handle.request_redraw();
            if let Some(league) = league {
                let got_rate = match game {
                    Game::Poe1 => divine_rate(&client, &league, &mut |_| {}).is_some(),
                    Game::Poe2 => poe2_overview_cached(&client, &league, "Currency")
                        .ok()
                        .map(|o| o.rates)
                        .filter(Poe2Rates::is_valid)
                        .is_some(),
                };
                if got_rate {
                    let _ = tx.send(Event::RateUpdated);
                    handle.request_redraw();
                }
            }
        });
    }

    pub(crate) fn item_name(&self) -> Option<&str> {
        match &self.parsed {
            Some(Ok(item)) => Some(item.name.as_str()),
            _ => None,
        }
    }

    pub(crate) fn trade_url(&self) -> Option<&str> {
        match &self.trade {
            TradeState::Matched { url, .. } => Some(url.as_str()),
            TradeState::Ready(o) => Some(o.url.as_str()),
            TradeState::Bulk(o) => Some(o.url.as_str()),
            TradeState::Ninja(q) => Some(q.url.as_str()),
            _ => None,
        }
    }
}

pub(crate) fn filter_rows(
    item: &Item,
    stats: Vec<StatChoice>,
    pseudo: &[PseudoChoice],
    lang: &Lang,
) -> Vec<FilterRow> {
    let properties = pt_trade::property_choices(item).into_iter().map(|choice| {
        let base = sentence_case(&lang.property(choice.kind));
        let label = match property_display_value(item, choice.kind) {
            Some((val, q20)) => {
                let num = if choice.kind.is_decimal() {
                    amount_text(val)
                } else {
                    format!("{val:.0}")
                };
                if q20 {
                    format!("{base}: {num} (Q20)")
                } else {
                    format!("{base}: {num}")
                }
            }
            None => base,
        };
        FilterRow {
            kind: RowKind::Property(choice.kind),
            tag: None,
            label,
            searchable: true,
            include: choice.include,
            ranged: true,
            min: bound_text(choice.min),
            max: bound_text(choice.max),
        }
    });
    let totals = pseudo.iter().enumerate().map(|(index, choice)| FilterRow {
        kind: RowKind::Pseudo { index },
        tag: Some(RowTag::Pseudo),
        label: choice.label.clone(),
        searchable: true,
        include: choice.include,
        ranged: choice.min.is_some() || choice.max.is_some(),
        min: bound_text(choice.min),
        max: bound_text(choice.max),
    });
    let stats = stats.into_iter().map(|choice| {
        let modifier = &item.mods[choice.modifier];
        let stat = &modifier.stats[choice.stat];
        let label = match modifier.tier {
            Some(tier) => format!("[T{tier}] {}", stat.display_localized()),
            None => stat.display_localized(),
        };
        let tag = match modifier.kind {
            ModifierType::Implicit => Some(RowTag::Implicit),
            ModifierType::Fractured => Some(RowTag::Fractured),
            ModifierType::Desecrated => Some(RowTag::Desecrated),
            ModifierType::Crafted => Some(RowTag::Crafted),
            ModifierType::Rune => Some(RowTag::Rune),
            ModifierType::Enchant => Some(RowTag::Enchant),
            ModifierType::Scourge => Some(RowTag::Scourge),
            ModifierType::Explicit => match modifier.slot {
                Some(AffixSlot::Prefix) => Some(RowTag::Prefix),
                Some(AffixSlot::Suffix) => Some(RowTag::Suffix),
                None => None,
            },
            _ => None,
        };
        FilterRow {
            kind: RowKind::Stat {
                modifier: choice.modifier,
                stat: choice.stat,
            },
            tag,
            label,
            searchable: choice.searchable,
            include: choice.include,
            ranged: stat.roll.is_some(),
            min: bound_text(choice.min),
            max: bound_text(choice.max),
        }
    });
    properties.chain(totals).chain(stats).collect()
}

type Choices = (Vec<StatChoice>, Vec<PropertyChoice>, Vec<PseudoChoice>);

pub(crate) fn choices_of(
    rows: &[FilterRow],
    pseudo: &[PseudoChoice],
    lang: &Lang,
) -> Result<Choices, String> {
    let mut stats = Vec::new();
    let mut properties = Vec::new();
    let mut totals = Vec::new();
    for row in rows {
        let min = bound(&row.min, &row.label, lang)?;
        let max = bound(&row.max, &row.label, lang)?;
        match row.kind {
            RowKind::Stat { modifier, stat } => stats.push(StatChoice {
                modifier,
                stat,
                searchable: row.searchable,
                include: row.include,
                min,
                max,
            }),
            RowKind::Pseudo { index } => {
                if let Some(choice) = pseudo.get(index) {
                    totals.push(PseudoChoice {
                        include: row.include,
                        min,
                        max,
                        ..choice.clone()
                    });
                }
            }
            RowKind::Property(kind) => properties.push(PropertyChoice {
                kind,
                include: row.include,
                min,
                max,
            }),
        }
    }
    Ok((stats, properties, totals))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_external_links_for_both_games() {
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        let data = match pt_data::Data::load_for(root, Game::Poe2, "en") {
            Ok(data) => data,
            Err(err) if std::env::var_os("PT_REQUIRE_DATA").is_some() => {
                panic!("poe2 en data required: {err}");
            }
            Err(_) => return,
        };
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/pt-item/tests/items/poe2/en/rare_ring_advanced.txt"
        ))
        .expect("fixture");
        let item = pt_item::parse(&text, &data).expect("parse fixture");

        let poe2 = external_links(Game::Poe2, &item);
        assert!(
            poe2.wiki
                .starts_with("https://www.poe2wiki.net/wiki/Special:Search?search=")
        );
        assert!(poe2.poedb.starts_with("https://poe2db.tw/us/search?q="));
        assert_eq!(poe2.coe, "https://www.craftofexile.com/?game=poe2");
        assert!(!poe2.wiki.contains(' '));

        let poe1 = external_links(Game::Poe1, &item);
        assert!(
            poe1.wiki
                .starts_with("https://www.poewiki.net/wiki/Special:Search?search=")
        );
        assert!(poe1.poedb.starts_with("https://poedb.tw/us/search?q="));
        assert_eq!(poe1.coe, "https://www.craftofexile.com/");
    }

    #[test]
    fn encodes_query_special_chars() {
        assert_eq!(encode_query("Gold Ring & Co."), "Gold+Ring+%26+Co.");
        assert_eq!(encode_query("Kaom's Heart"), "Kaom%27s+Heart");
    }
}
