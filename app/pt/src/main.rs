//! Native Linux overlay for Path of Exile.
//!
//! A layer-shell panel on top of the game: `Ctrl+D` (or the button) sends `Ctrl+C` / `Ctrl+Alt+C`
//! to the game, reads the item text it puts into the clipboard, and parses that text with `pt-item`.

mod cache;
mod cli;
mod config;
mod format;
mod instance;
mod lang;
mod logging;
mod settings;
mod theme;
mod tray;
mod view;
mod workers;

use std::sync::{Arc, Mutex};

use iced::futures::SinkExt as _;
use iced::{Subscription, Task};
use iced_exwlshell::daemon;
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings, OutputOption,
};
use iced_exwlshell::settings::{ExWlSettings, LayerShellSettings, StartMode};
use iced_exwlshell::shell::{self, ExWlOutputInfo, ShellEvent, ShellReceiver};
use iced_exwlshell::to_exwlshell_message;
use pt_data::Game;
use pt_host::hotkey::{Combo, HotkeyPress};
use pt_host::{CaptureOptions, CapturedItem, GameKind, Host, ScreenSide, WindowGeometry};
use pt_item::Item;
use pt_trade::{
    BulkOutcome, CancelToken, ListingAge, ListingStatus, NinjaQuote, PriceCurrency, PropertyChoice,
    PropertyKind, PseudoChoice, QueryOptions, SearchOutcome, StatChoice,
};

use cache::game_data;
use cli::{Preview, preview_item, run_headless, run_parse, run_price};
use format::{bound, bound_text, loosened, sentence_case};
use lang::Lang;
use workers::{
    bulk_check, capture, connect_host, copy_text, debounce, host_alive, hotkey_stream, ninja_check,
    open_url, poe2_rate_check, price_check, rate_check, warm_caches, watchdog_stream,
};

pub(crate) const GAME_TITLE: &str = "Path of Exile";
/// Default panel width in logical pixels (fits cleanly between Stash and Inventory, matching EE2).
pub(crate) const PANEL_WIDTH: i32 = 520;
/// Gap between the panel and compositor top bar / window edges in logical pixels.
pub(crate) const PANEL_MARGIN: i32 = 8;
/// Path of Exile 1 & 2 right/left sidebar (Inventory / Stash) width as a fraction of viewport
/// height (exact `986px` at `1600px` height from Awakened PoE Trade / Exiled Exchange 2).
const POE_SIDEBAR_RATIO: f64 = 986.0 / 1600.0;
/// Outer padding of the panel, in logical pixels (8px Tuff Mono unit grid).
pub(crate) const PADDING: i32 = 12;
/// The gap between the panel's blocks.
pub(crate) const SPACING: i32 = 8;
/// A price check shows the cheapest few; the browser link is the way to see the rest.
pub(crate) const LISTINGS_SHOWN: usize = 5;
/// The exchange has two currency buckets (divine and chaos); each shows this many offers.
pub(crate) const BULK_LISTINGS_SHOWN: usize = 4;
/// How long a filter edit (bound typing or checkbox toggle) waits before sending a search.
pub(crate) const DEBOUNCE_MS: u64 = 350;
/// How often the overlay looks for the game / checks that it is still there.
pub(crate) const WATCHDOG_SECS: u64 = 3;

/// Layer-shell creation settings for a visible panel surface.
///
/// Opening a surface on show and destroying it on hide (P1-6) prevents an invisible overlay from
/// interfering with direct scanout/VRR or swallowing clicks on the game (P0-2).
fn panel_shell_settings(
    width: i32,
    anchor: Anchor,
    margin: Margin,
    output_option: OutputOption,
) -> NewLayerShellSettings {
    NewLayerShellSettings {
        size: LayerSize::fill_height(width as u32),
        layer: Layer::Overlay,
        anchor,
        // `0` respects compositor top bars instead of drawing behind/over them.
        exclusive_zone: Some(0),
        margin: Some(margin),
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        output_option,
        namespace: Some(App::namespace()),
        ..NewLayerShellSettings::default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OutputMetrics {
    pub(crate) id: u32,
    pub(crate) name: Option<String>,
    pub(crate) logical_width: i32,
    pub(crate) logical_height: i32,
    pub(crate) scale_factor: f64,
}

fn output_metrics_from(output: &ExWlOutputInfo) -> Option<OutputMetrics> {
    let info = &output.info;
    let current_mode = info
        .modes
        .iter()
        .find(|mode| mode.current)
        .map(|mode| mode.dimensions);
    let fallback_scale = f64::from(info.scale_factor.max(1));
    let (logical_width, logical_height) = info.logical_size.or_else(|| {
        current_mode.map(|(pw, ph)| {
            (
                (f64::from(pw) / fallback_scale).round() as i32,
                (f64::from(ph) / fallback_scale).round() as i32,
            )
        })
    })?;
    if logical_width <= 0 || logical_height <= 0 {
        return None;
    }
    let scale_factor = current_mode
        .map(|(pw, ph)| {
            let max_phys = f64::from(pw.max(ph));
            let max_log = f64::from(logical_width.max(logical_height));
            let ratio = max_phys / max_log;
            if ratio.is_finite() && ratio > 0.25 {
                ratio
            } else {
                fallback_scale
            }
        })
        .unwrap_or(fallback_scale);
    Some(OutputMetrics {
        id: info.id,
        name: info.name.clone(),
        logical_width,
        logical_height,
        scale_factor,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PanelLayout {
    width: i32,
    anchor: Anchor,
    margin: Margin,
}

fn compute_panel_layout(
    panel_anchor: config::PanelAnchor,
    pointer: Option<ScreenSide>,
    output: Option<(i32, i32, f64)>,
    game: Option<WindowGeometry>,
) -> PanelLayout {
    let (out_w, out_h, scale) = output.unwrap_or((1920, 1080, 1.0));
    let scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let (mut avail_w, mut avail_h) = (out_w, out_h);
    let mut game_w = out_w;
    if let Some(geom) = game
        && geom.width >= 320
        && geom.height >= 240
    {
        game_w = (f64::from(geom.width) / scale).round() as i32;
        let game_h = (f64::from(geom.height) / scale).round() as i32;
        avail_w = out_w.min(game_w).max(360);
        avail_h = out_h.min(game_h).max(300);
    }

    let width = target_panel_width(avail_w);
    let raw_sidebar = (f64::from(avail_h) * POE_SIDEBAR_RATIO).round() as i32;
    let edge_inset = if out_w > game_w && out_w - game_w <= 64 {
        (out_w - game_w) / 2
    } else {
        PANEL_MARGIN
    };
    let max_sidebar = (out_w - width - PANEL_MARGIN).max(PANEL_MARGIN);
    let sidebar_margin = (edge_inset + raw_sidebar).clamp(PANEL_MARGIN, max_sidebar);

    let vert = Anchor::Top | Anchor::Bottom;
    let (anchor, margin) = match panel_anchor {
        config::PanelAnchor::Inventory => (
            vert | Anchor::Right,
            Margin {
                top: PANEL_MARGIN,
                right: sidebar_margin,
                bottom: PANEL_MARGIN,
                left: PANEL_MARGIN,
            },
        ),
        config::PanelAnchor::Auto => match pointer {
            Some(ScreenSide::Left) => (
                vert | Anchor::Left,
                Margin {
                    top: PANEL_MARGIN,
                    right: PANEL_MARGIN,
                    bottom: PANEL_MARGIN,
                    left: sidebar_margin,
                },
            ),
            Some(ScreenSide::Right) | None => (
                vert | Anchor::Right,
                Margin {
                    top: PANEL_MARGIN,
                    right: sidebar_margin,
                    bottom: PANEL_MARGIN,
                    left: PANEL_MARGIN,
                },
            ),
        },
        config::PanelAnchor::Left => (
            vert | Anchor::Left,
            Margin {
                top: PANEL_MARGIN,
                right: PANEL_MARGIN,
                bottom: PANEL_MARGIN,
                left: PANEL_MARGIN,
            },
        ),
        config::PanelAnchor::Right => (
            vert | Anchor::Right,
            Margin {
                top: PANEL_MARGIN,
                right: PANEL_MARGIN,
                bottom: PANEL_MARGIN,
                left: PANEL_MARGIN,
            },
        ),
    };

    PanelLayout {
        width,
        anchor,
        margin,
    }
}

fn target_panel_width(avail_w: i32) -> i32 {
    ((avail_w as f32 * 0.36).round() as i32)
        .clamp(420, PANEL_WIDTH)
        .min((avail_w - PANEL_MARGIN * 2).max(360))
}

pub(crate) fn host_game_to_data(game: GameKind) -> Game {
    match game {
        GameKind::Poe1 => Game::Poe1,
        GameKind::Poe2 => Game::Poe2,
    }
}

/// A capture that is already parsed, both produced on a worker thread.
///
/// The parse used to run in `update`, i.e. on the UI thread. A malformed paste could then panic the
/// whole overlay (`index out of bounds` in the parser), and loading the game data for a client
/// language seen for the first time blocked a frame.
#[derive(Debug, Clone)]
pub(crate) struct CaptureResult {
    pub(crate) item: CapturedItem,
    pub(crate) parsed: Result<Item, String>,
    pub(crate) hold_still_down: bool,
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (config, config_warnings) = config::Config::load();
    let mut preview = None;
    match args.first().map(String::as_str) {
        Some("--status" | "--capture-once") => return run_headless(&args),
        Some("--parse") => return run_parse(&args),
        Some("--price") => return run_price(&args, &config),
        Some("--preview") => preview = Some(preview_item(&args)?),
        Some(other) => anyhow::bail!("unknown argument {other:?}"),
        None => {}
    }

    // A second launch is a click on the launcher while the tray copy already runs: hand it to the
    // running overlay instead of starting a rival panel. This has to happen before logging is
    // initialised, because rotation would move the log out from under the running copy. A preview
    // is a development tool meant to run next to a real copy, so it skips the check.
    if preview.is_none() && instance::claim() == instance::Startup::Secondary {
        return Ok(());
    }

    // A preview is a workbench run: its output belongs in the terminal. Writing the log file too
    // would rotate the log of the overlay that is already running, and the next report would be
    // read from the wrong file.
    let log = if preview.is_some() {
        logging::init_terminal();
        None
    } else {
        logging::init()
    };
    if let Some(path) = &log {
        tracing::info!(log = %path.display(), "poe traderr started");
    }
    for warning in &config_warnings {
        tracing::warn!("{warning}");
    }

    let (shell_broadcast, shell_events) = shell::channel();
    let wl_settings = ExWlSettings {
        shell_broadcast,
        layer_settings: LayerShellSettings {
            start_mode: StartMode::Background,
            ..LayerShellSettings::default()
        },
        ..ExWlSettings::default()
    };

    daemon(
        move || {
            App::boot(
                preview.clone(),
                config.clone(),
                config_warnings.clone(),
                shell_events.clone(),
            )
        },
        App::namespace,
        App::update,
        App::view,
    )
    .theme(iced::Theme::Dark)
    .default_font(theme::MONO)
    .style(App::style)
    .subscription(App::subscription)
    .wl_settings(wl_settings)
    .run()
    .map_err(|error| anyhow::anyhow!("{error}"))
}

pub(crate) struct App {
    pub(crate) game: Game,
    pub(crate) config: config::Config,
    host: Option<Arc<Mutex<Host>>>,
    /// X display the hotkey listener watches. It is primed from `$DISPLAY`/the X sockets at start,
    /// before the game is found, because raw XInput2 events do not need the game window: waiting
    /// for it would silence the hotkey until the player pressed "Reconnect".
    display: Option<String>,
    pub(crate) connection_error: Option<String>,
    /// Failure returned when spawning or running the global hotkey listener (P2-3).
    pub(crate) hotkey_error: Option<String>,
    pub(crate) captured: Option<CapturedItem>,
    /// The captured text after `pt-item` read it. The error is kept rather than dropped so the
    /// panel can say what went wrong with the text it just got.
    pub(crate) parsed: Option<Result<Item, String>>,
    /// The trade site client. Cloning it shares the connection pool with the worker threads.
    client: pt_trade::Client,
    /// The search filters: the item's numbers, its printed modifier lines and the pseudo totals.
    pub(crate) filters: Vec<FilterRow>,
    /// The pseudo totals the rows were built from: their ids and the lines each one sums.
    pseudo: Vec<PseudoChoice>,
    /// Whether the filter editor is expanded. It starts collapsed, showing only active chips.
    pub(crate) filters_open: bool,
    /// Counts bound edits so a debounce timer for an older edit cannot start a search.
    filter_revision: u64,
    pub(crate) trade: TradeState,
    /// A search is in flight. The last answer stays on screen while it runs.
    pub(crate) searching: bool,
    /// The words the panel draws with; it follows the client language unless `PT_LANG` pins it.
    pub(crate) lang: Lang,
    /// `PT_LANG` was set, so a capture must not switch the panel's language.
    lang_forced: bool,
    /// Counts captures so a search that finishes late cannot overwrite a newer one.
    search: u64,
    /// Cancels the in-flight trade worker before it consumes a rate-limit slot when a newer search
    /// supersedes it (P1-3).
    active_cancel: Option<CancelToken>,
    /// PoE 2 filter toggle: `securable` (instant buyout only) vs `available` (instant + online).
    pub(crate) instant_buyout: bool,
    /// Optional listing freshness cap (`trade_filters.filters.indexed`).
    pub(crate) listing_age: ListingAge,
    /// Active buyout price currency filter and primary display currency.
    pub(crate) price_currency: PriceCurrency,
    /// Trigger keysym remembered when a capture is deferred until `Host::connect` completes.
    pending_trigger_keysym: Option<u32>,
    /// Why the last capture failed, if it did. Shown above the price until the next capture.
    pub(crate) capture_error: Option<String>,
    /// A short confirmation ("item text copied") for the footer.
    pub(crate) notice: Option<String>,
    pub(crate) notice_is_error: bool,
    /// The notice is the trade site's rate limit, so it goes away once the search lands.
    notice_is_wait: bool,
    pub(crate) busy: bool,
    /// A `Host::connect` is in flight.
    connecting: bool,
    /// A capture was asked for before the host was ready; it runs once the connection lands.
    capture_when_connected: bool,
    /// The active layer surface id while the panel is open, or `None` when hidden/destroyed (P1-6).
    window_id: Option<iced::window::Id>,
    /// Logical width the surface is currently sized to.
    pub(crate) panel_width: i32,
    /// Horizontal half of the game window holding the cursor on the last capture (`Auto` mode).
    last_pointer_side: Option<ScreenSide>,
    /// Anchor currently applied to the open layer surface.
    applied_anchor: Anchor,
    /// Margin currently applied to the open layer surface.
    applied_margin: Margin,
    /// Known Wayland outputs and their logical dimensions / scale factors.
    outputs: Vec<OutputMetrics>,
    /// Wayland output id where the active panel surface currently sits.
    active_output_id: Option<u32>,
    /// Latest X11 geometry of the game window (refreshed on connect, capture, and watchdog ticks).
    game_geometry: Option<WindowGeometry>,
    /// Broadcast receiver for Wayland output additions, updates, and removals.
    shell_events: ShellReceiver,
    /// Whether this is the overlay (`true`) and not a `--preview` workbench. A preview runs next to
    /// the real overlay and must not fight it over the game or the hotkey.
    live: bool,
    /// Whether to open the panel once the in-flight hotkey capture returns (avoids racing a new
    /// Wayland `OnDemand` surface against XTest `Ctrl+C` while hidden).
    reveal_after_capture: bool,
    /// A check of the game window is already in flight.
    probing: bool,
    /// Active quick (hold-to-show) combo; `None` when the panel is pinned.
    quick_mode: Option<Combo>,
    /// Whether the in-overlay Settings screen is currently shown.
    pub(crate) settings_open: bool,
    /// Whether closing Settings should hide the panel again (when opened from the hidden state).
    hide_after_settings: bool,
    /// Editable draft of `config` while Settings is open.
    pub(crate) settings_draft: settings::SettingsDraft,
}

/// What a filter row edits: a printed modifier line, a total the site computes from several lines,
/// or one of the item's own numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Stat {
        modifier: usize,
        stat: usize,
    },
    /// Index into the app's pseudo choices, which hold the id and the lines the total sums.
    Pseudo {
        index: usize,
    },
    Property(PropertyKind),
}

/// A row of the search filters.
///
/// The panel edits these instead of sending the item as captured: "the same ring with 60 life
/// instead of 72" is a different question from "this ring exactly", and it is the one a price check
/// usually wants to ask. The item's defence and weapon numbers are rows too, because they are what
/// makes one copy of a base worth more than another.
#[derive(Debug, Clone)]
pub(crate) struct FilterRow {
    pub(crate) kind: RowKind,
    pub(crate) label: String,
    /// Whether the trade site can search this row at all.
    pub(crate) searchable: bool,
    pub(crate) include: bool,
    /// Whether the row carries a number, and so gets the two value fields.
    pub(crate) ranged: bool,
    /// The bounds in the units the game prints, as the text of the two inputs.
    pub(crate) min: String,
    pub(crate) max: String,
}

/// What the panel knows about the trade search for the item it parsed.
///
/// `Ready` is deliberately not replaced by a `Searching` state: a refresh keeps the old answer on
/// screen (with a loading badge on the price) instead of blanking the panel.
#[derive(Debug, Clone)]
pub(crate) enum TradeState {
    /// Nothing to search yet.
    Idle,
    /// `POST /search` succeeded and returned a match count and URL while `GET /fetch` is still
    /// downloading the cheapest listings.
    Matched {
        total: u32,
        url: String,
    },
    Ready(Box<SearchOutcome>),
    /// A stackable, priced by the bulk exchange instead of a listing search.
    Bulk(Box<BulkOutcome>),
    /// A PoE 2 stackable, priced by `poe.ninja` because `/api/trade2/exchange` is empty.
    Ninja(Box<NinjaQuote>),
    /// The item cannot be searched, or the site answered with an error.
    Failed(String),
}

#[to_exwlshell_message]
#[derive(Debug, Clone)]
pub(crate) enum Message {
    Reconnect,
    ReloadConfig,
    /// Re-runs the current search, for the Retry button and the Refresh action.
    Refresh,
    Capture,
    CopyCaptured,
    Captured(Result<CaptureResult, String>),
    /// The compositor or app closed the panel layer surface.
    WindowClosed(iced::window::Id),
    /// The global hotkey listener registered successfully or reported an error.
    HotkeyReady,
    HotkeyError(String),
    /// The periodic check of the connection: it reconnects while the game is not there and watches
    /// the window once it is (the game may be restarted, or XWayland may come back).
    Watchdog,
    /// Latest game window geometry returned by the watchdog probe (`None` if the game is gone).
    HostChecked(Option<WindowGeometry>),
    /// A Wayland monitor was added or changed resolution / scale.
    OutputUpdated(OutputMetrics),
    /// The active panel surface moved onto `OutputMetrics`.
    WindowOutputChanged(iced::window::Id, OutputMetrics),
    /// A Wayland monitor was removed.
    OutputRemoved(u32),
    /// The host found the game (or did not); the connection runs off the UI thread because
    /// scanning every X window can take a while on a busy server.
    Connected(Result<Arc<Host>, String>),
    /// The item text was written to the clipboard by a worker.
    Copied,
    /// A search finished; the number is the capture it belongs to.
    Searched(u64, Result<SearchOutcome, String>),
    /// `POST /search` succeeded before `GET /fetch` finished.
    SearchMatched(u64, pt_trade::SearchProgress),
    /// Background cache warm-up completed.
    Warmed,
    /// A bulk exchange finished; the number is the capture it belongs to.
    Exchanged(u64, Result<BulkOutcome, String>),
    /// A PoE 2 `poe.ninja` quote finished (or missed, triggering a `trade2` fallback).
    NinjaQuoted(u64, Result<NinjaQuote, String>),
    /// Today's divine rate arrived after the answer, so the median line can be re-read.
    Rate,
    /// The trade site made the running search wait, so the panel can say why it is slow.
    TradeNotice(u64, pt_trade::Notice),
    /// Opens the search on the trade site in the player's browser.
    OpenSearch,
    /// Expands or collapses the filter editor.
    ToggleFilters,
    /// Switches PoE 2 searches between `available` and `securable` (instant buyout only).
    ToggleInstantBuyout,
    /// Cycles the listing freshness filter (`Any -> 1d -> 3d -> 1w -> Any`).
    CycleListingAge,
    /// Cycles the buyout price / display currency filter for the current game.
    CyclePriceCurrency,
    /// A filter row's checkbox was toggled; the bool is the new state.
    FilterToggled(usize, bool),
    /// A value was typed into a row; the bool is `true` for the upper bound.
    BoundChanged(usize, bool, String),
    /// The debounce after a bound edit expired; the number guards against stale timers.
    BoundSettled(u64),
    /// Enter in a bound field: apply at once instead of waiting for the debounce.
    ApplyFilters,
    /// Nothing matched: lower every switched-on minimum by 20 % and search again.
    LoosenFilters,
    /// A global hotkey fired while the game had the focus.
    Hotkey(HotkeyPress),
    /// The hold portion of a quick-mode hotkey was released.
    HotkeyReleased(Combo),
    /// A key was released while the overlay surface held Wayland keyboard focus.
    WindowKeyReleased(iced::keyboard::Key),
    /// Sent by the tray icon's left click.
    TogglePanel,
    ShowPanel,
    HidePanel,
    EscapePressed,
    ToggleSettings,
    OpenSettings,
    CloseSettings,
    SaveSettings,
    ResetSettings,
    SettingsHotkeyChanged(String),
    SettingsLockHotkeyChanged(String),
    SettingsOpenHotkeyChanged(String),
    SettingsLanguageChanged(Option<String>),
    SettingsPoe1LeagueChanged(String),
    SettingsPoe2LeagueChanged(String),
    SettingsPoe1CurrencyChanged(PriceCurrency),
    SettingsPoe2CurrencyChanged(PriceCurrency),
    SettingsCopyModeChanged(config::CopyMode),
    SettingsInstantBuyoutChanged(bool),
    SettingsListingAgeChanged(ListingAge),
    SettingsPoesessidChanged(String),
    SettingsAnchorChanged(config::PanelAnchor),
    SettingsOutputChanged(String),
    SettingsRestoreClipboardChanged(bool),
    Quit,
}

impl App {
    fn boot(
        preview: Option<Preview>,
        config: config::Config,
        config_warnings: Vec<String>,
        shell_events: ShellReceiver,
    ) -> (Self, Task<Message>) {
        // The panel language: `PT_LANG` wins, then `config.language`, then the language of a
        // previewed item, then English until the first capture names the client language.
        let forced = lang::forced();
        let tag = match (&forced, &config.language, &preview) {
            (Some(tag), _, _) => tag.as_str(),
            (None, Some(tag), _) => tag.as_str(),
            (None, None, Some(preview)) => preview.lang.as_str(),
            (None, None, None) => "en",
        };
        let initial_game = preview.as_ref().map(|p| p.game).unwrap_or(Game::Poe1);
        let lang = lang::cached_for(initial_game, tag);
        lang::set_current(lang.clone());
        tracing::info!(game = %initial_game.label(), language = %tag, "panel language");
        tray::set_status(tray::TrayStatus::Waiting);
        // The hotkey listener is started before the game is found: it only needs an X display, and
        // starting it late is what left the hotkey dead when the overlay came up first (P0-3).
        let display = if preview.is_none() {
            pt_host::display::candidates().into_iter().next()
        } else {
            None
        };
        let initial_layout = compute_panel_layout(config.panel.anchor, None, None, None);
        let (notice, notice_is_error) = if config_warnings.is_empty() {
            (None, false)
        } else {
            (Some(config_warnings.join("; ")), true)
        };
        let client = pt_trade::Client::new();
        client.set_poesessid(config.effective_poesessid());
        let mut app = Self {
            game: initial_game,
            host: None,
            display,
            connection_error: None,
            hotkey_error: None,
            captured: None,
            parsed: None,
            client,
            filters: Vec::new(),
            pseudo: Vec::new(),
            filters_open: false,
            filter_revision: 0,
            trade: TradeState::Idle,
            searching: false,
            search: 0,
            active_cancel: None,
            instant_buyout: config.poe2_instant_buyout,
            listing_age: config.listing_age,
            price_currency: config.currency_for(initial_game),
            pending_trigger_keysym: None,
            capture_error: None,
            notice,
            notice_is_error,
            notice_is_wait: false,
            busy: false,
            connecting: false,
            capture_when_connected: false,
            window_id: None,
            panel_width: initial_layout.width,
            last_pointer_side: None,
            applied_anchor: initial_layout.anchor,
            applied_margin: initial_layout.margin,
            outputs: Vec::new(),
            active_output_id: None,
            game_geometry: None,
            shell_events,
            live: preview.is_none(),
            reveal_after_capture: false,
            probing: false,
            quick_mode: None,
            settings_open: false,
            hide_after_settings: false,
            settings_draft: settings::SettingsDraft::from_config(&config),
            lang,
            lang_forced: forced.is_some() || config.language.is_some(),
            config,
        };
        let mut tasks = Vec::new();
        if let Some(preview) = preview {
            // A preview is a layout workbench for a file: it deliberately does not connect to
            // the game, so it neither listens for the global hotkey nor replaces the item with
            // whatever the player has under the cursor.
            let (stats, pseudo) = pt_trade::default_choices(&preview.item, &preview.data);
            app.filters = filter_rows(&preview.item, stats, &pseudo, &app.lang);
            app.pseudo = pseudo;
            app.parsed = Some(Ok(preview.item));
            // The layout workbench: `--preview` with this set opens the editor without a click, so
            // the expanded panel can be screenshotted.
            app.filters_open = std::env::var_os("PT_FILTERS_OPEN").is_some();
            tasks.push(app.start_search());
            tasks.push(app.show());
        } else {
            tasks.push(app.connect());
        }
        (app, Task::batch(tasks))
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.window_id.is_some()
    }

    fn refresh_tray_status(&self) {
        let status = if self.hotkey_error.is_some() {
            tray::TrayStatus::HotkeyError
        } else if self.host.is_some() {
            tray::TrayStatus::Connected(self.game)
        } else {
            tray::TrayStatus::Waiting
        };
        tray::set_status(status);
    }

    fn namespace() -> String {
        String::from("poe-tradderr")
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = iced::keyboard::listen().filter_map(|event| match event {
            iced::keyboard::Event::KeyPressed { key, modifiers, .. } => match key.as_ref() {
                iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                    Some(Message::EscapePressed)
                }
                iced::keyboard::Key::Character("q" | "Q") if modifiers.command() => {
                    Some(Message::Quit)
                }
                _ => None,
            },
            iced::keyboard::Event::KeyReleased { key, .. } => Some(Message::WindowKeyReleased(key)),
            _ => None,
        });

        let hotkeys = match &self.display {
            Some(display) => Subscription::run_with(
                (
                    display.clone(),
                    self.config.hotkey,
                    self.config.lock_hotkey,
                    self.config.settings_hotkey,
                ),
                hotkey_stream,
            ),
            None => Subscription::none(),
        };

        // Without the game there is nothing to watch, but there is something to wait for: a
        // periodic reconnect is what makes "start the overlay, then the game" work, instead of
        // leaving the hotkey dead until the player finds the Reconnect button.
        let watchdog = if self.live {
            Subscription::run(watchdog_stream)
        } else {
            Subscription::none()
        };

        let shell = self.shell_events.listen().filter_map(|event| match event {
            ShellEvent::OutputAdded(info) | ShellEvent::OutputUpdated(info) => {
                output_metrics_from(&info).map(Message::OutputUpdated)
            }
            ShellEvent::WindowOutputChanged {
                window,
                output: Some(info),
            } => output_metrics_from(&info).map(|m| Message::WindowOutputChanged(window, m)),
            ShellEvent::OutputRemoved(info) => Some(Message::OutputRemoved(info.info.id)),
            _ => None,
        });

        Subscription::batch([
            tray::subscription(),
            keys,
            hotkeys,
            watchdog,
            shell,
            instance::subscription(),
            iced::window::close_events().map(Message::WindowClosed),
        ])
    }

    /// Starts looking for the game on a worker thread.
    ///
    /// `Host::connect` walks every window of every candidate display, which is fast on an idle
    /// session and not on a loaded one; doing it in `update` would freeze the panel before its
    /// first frame.
    fn connect(&mut self) -> Task<Message> {
        if self.connecting {
            return Task::none();
        }
        self.connecting = true;
        Task::perform(connect_host(), Message::Connected)
    }

    /// One tick of the connection watchdog (P0-3).
    ///
    /// The overlay may be started before the game, and the game may be restarted or its XWayland
    /// server may come back. Every tick either retries the connection or checks that the window the
    /// host remembers still exists, instead of leaving a dead hotkey and a manual Reconnect.
    fn watch_game(&mut self) -> Task<Message> {
        if !self.live || self.connecting || self.probing {
            return Task::none();
        }
        match self.host.as_ref().map(Arc::clone) {
            None => self.connect(),
            Some(host) => {
                self.probing = true;
                Task::perform(host_alive(host), Message::HostChecked)
            }
        }
    }

    /// Starts the trade search for the item the panel just parsed, with the filters as they are.
    ///
    /// Bumping `filter_revision` here cancels any debounce timer that is still waiting, so a quick
    /// checkbox click right after typing a bound does not run the query twice.
    fn next_search(&mut self) -> (u64, CancelToken) {
        if let Some(previous) = self.active_cancel.take() {
            previous.cancel();
        }
        self.filter_revision += 1;
        self.search += 1;
        self.searching = true;
        let token = CancelToken::new();
        self.active_cancel = Some(token.clone());
        (self.search, token)
    }

    fn cancel_search(&mut self) {
        if let Some(previous) = self.active_cancel.take() {
            previous.cancel();
        }
        self.search += 1;
        self.searching = false;
    }

    fn start_search(&mut self) -> Task<Message> {
        self.start_search_with(false)
    }

    fn start_search_with(&mut self, bypass_cache: bool) -> Task<Message> {
        let Some(Ok(item)) = self.parsed.as_ref() else {
            self.cancel_search();
            self.trade = TradeState::Idle;
            return Task::none();
        };
        // In PoE 2, currency/stackables live on `poe.ninja` instead of `/api/trade2/exchange`.
        if let Some(overview_type) = pt_trade::ninja::overview_type_for(item)
            && item.game == Game::Poe2
        {
            let item = item.clone();
            let league_override = self.config.league_override(Game::Poe2).map(str::to_owned);
            let (search, _cancel) = self.next_search();
            let client = self.client.clone();
            return Task::perform(
                ninja_check(client, item, overview_type, league_override),
                move |result| Message::NinjaQuoted(search, result),
            );
        }
        // A stackable is priced where it is actually traded: every exchange offer names what the
        // seller pays and what they want, so there is no query body to edit.
        if let Some(exchange) = pt_trade::build_exchange_request(item) {
            let league_override = self.config.league_override(Game::Poe1).map(str::to_owned);
            let (search, cancel) = self.next_search();
            let client = self.client.clone();
            let lang = self.lang.clone();
            return Task::stream(iced::stream::channel(4, async move |mut output| {
                let mut reports = output.clone();
                let notice = move |notice: pt_trade::Notice| {
                    let _ = reports.try_send(Message::TradeNotice(search, notice));
                };
                let result =
                    bulk_check(client, exchange, league_override, cancel, lang, notice).await;
                let _ = output.send(Message::Exchanged(search, result)).await;
            }));
        }

        self.start_trade_search(bypass_cache)
    }

    fn start_trade_search(&mut self, bypass_cache: bool) -> Task<Message> {
        let Some(Ok(item)) = self.parsed.as_ref() else {
            self.cancel_search();
            self.trade = TradeState::Idle;
            return Task::none();
        };
        let (choices, properties, pseudo) =
            match choices_of(&self.filters, &self.pseudo, &self.lang) {
                Ok(choices) => choices,
                Err(error) => {
                    // A typo in a bound is not a search; the field is marked and the footer says why.
                    self.notice = Some(error);
                    self.notice_is_error = true;
                    return Task::none();
                }
            };
        let item = item.clone();
        let status = if item.game == Game::Poe2 && self.instant_buyout {
            ListingStatus::Securable
        } else {
            ListingStatus::Available
        };
        let options = QueryOptions {
            status,
            max_age: self.listing_age,
            price_currency: Some(self.price_currency),
        };
        let league_override = self.config.league_override(item.game).map(str::to_owned);
        let (search, cancel) = self.next_search();
        let client = self.client.clone();
        let pseudo = pseudo.clone();
        let lang = self.lang.clone();
        // A stream rather than a `Task::perform`, because a rate-limited search has something to
        // say before it finishes: the panel shows the wait while the worker sits it out.
        Task::stream(iced::stream::channel(4, async move |mut output| {
            let mut reports = output.clone();
            let notice = move |notice: pt_trade::Notice| {
                let _ = reports.try_send(Message::TradeNotice(search, notice));
            };
            let rate_client = client.clone();
            let item_game = item.game;
            let mut progress_out = output.clone();
            let on_search = move |progress: pt_trade::SearchProgress| {
                let _ = progress_out.try_send(Message::SearchMatched(search, progress));
            };
            let result = price_check(
                client,
                item,
                choices,
                properties,
                pseudo,
                options,
                league_override,
                bypass_cache,
                cancel,
                lang,
                on_search,
                notice,
            )
            .await;
            // The answer goes to the panel first: the rate only changes how the median line reads,
            // so a slow or refused exchange must not hold the price back.
            let league = result.as_ref().ok().map(|outcome| outcome.league.clone());
            let _ = output.send(Message::Searched(search, result)).await;
            if let Some(league) = league {
                let got_rate = match item_game {
                    Game::Poe1 => rate_check(rate_client, league).await.is_some(),
                    Game::Poe2 => poe2_rate_check(rate_client, league).await.is_some(),
                };
                if got_rate {
                    let _ = output.send(Message::Rate).await;
                }
            }
        }))
    }

    fn start_capture(
        &mut self,
        trigger_keysym: Option<u32>,
        hold_combo: Option<Combo>,
    ) -> Task<Message> {
        if self.host.is_none() {
            // The lookup is asynchronous now, so the capture waits for its answer instead of
            // failing while the connection is still being made.
            self.capture_when_connected = true;
            self.pending_trigger_keysym = trigger_keysym;
            return self.connect();
        }
        let Some(host) = self.host.as_ref().map(Arc::clone) else {
            return Task::none();
        };
        if self.busy {
            return Task::none();
        }
        self.busy = true;
        self.capture_error = None;
        self.notice = None;
        self.notice_is_error = false;
        self.notice_is_wait = false;
        let options = CaptureOptions {
            restore_clipboard: self.config.clipboard.restore,
            advanced_copy: self.config.copy_mode == config::CopyMode::Advanced,
            trigger_keysym,
        };
        let ui_lang = self.lang.clone();
        Task::perform(
            capture(host, options, hold_combo, ui_lang),
            Message::Captured,
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        // The surface is sized to its content, so every state change may need a resize. `relayout`
        // does nothing when the height is unchanged.
        Task::batch([task, self.relayout()])
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Reconnect => self.connect(),
            Message::ReloadConfig => {
                let (config, warnings) = config::Config::load();
                for warning in &warnings {
                    tracing::warn!("{warning}");
                }
                self.instant_buyout = config.poe2_instant_buyout;
                self.listing_age = config.listing_age;
                self.price_currency = config.currency_for(self.game);
                let env_lang = lang::forced();
                self.lang_forced = env_lang.is_some() || config.language.is_some();
                if let Some(tag) = env_lang.or_else(|| config.language.clone()) {
                    let lang = lang::cached_for(self.game, &tag);
                    lang::set_current(lang.clone());
                    self.lang = lang;
                }
                self.config = config;
                self.client.set_poesessid(self.config.effective_poesessid());
                self.notice_is_wait = false;
                if warnings.is_empty() {
                    self.notice = Some(self.lang.text("pt.config_reloaded"));
                    self.notice_is_error = false;
                } else {
                    self.notice = Some(warnings.join("; "));
                    self.notice_is_error = true;
                }
                Task::none()
            }
            Message::WindowClosed(id) => {
                if self.window_id == Some(id) {
                    self.window_id = None;
                    self.settings_open = false;
                    self.hide_after_settings = false;
                }
                Task::none()
            }
            Message::HotkeyReady => {
                self.hotkey_error = None;
                self.refresh_tray_status();
                Task::none()
            }
            Message::HotkeyError(error) => {
                self.hotkey_error = Some(error);
                self.refresh_tray_status();
                Task::none()
            }
            Message::Refresh => {
                self.quick_mode = None;
                self.start_search_with(true)
            }
            Message::Capture => {
                self.quick_mode = None;
                self.start_capture(None, None)
            }
            Message::FilterToggled(index, include) => {
                self.quick_mode = None;
                let sources = if let Some(row) = self.filters.get_mut(index) {
                    row.include = include;
                    match row.kind {
                        RowKind::Pseudo { index } => {
                            self.pseudo.get(index).map(|choice| choice.sources.clone())
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                // A total and the lines it sums are one question: switching the total on switches
                // the individual lines off, because asking for both would only find an item that
                // rolled every line at once. Switching the total off leaves them as they are, so
                // the total can be swapped back for a line without a second click.
                if include && let Some(sources) = sources {
                    for source in sources {
                        let kind = RowKind::Stat {
                            modifier: source.modifier,
                            stat: source.stat,
                        };
                        if let Some(row) = self.filters.iter_mut().find(|row| row.kind == kind) {
                            row.include = false;
                        }
                    }
                }
                // Debounce rapid checkbox clicks the same way as bound edits so toggling several
                // filters in a row spends one search slot instead of one per click.
                self.cancel_search();
                self.filter_revision += 1;
                let revision = self.filter_revision;
                Task::perform(debounce(), move |()| Message::BoundSettled(revision))
            }
            Message::BoundChanged(index, upper, text) => {
                self.quick_mode = None;
                if let Some(row) = self.filters.get_mut(index) {
                    if upper {
                        row.max = text;
                    } else {
                        row.min = text;
                    }
                }
                // Bumping the revision cancels the timer of the previous keystroke: only the
                // latest edit gets to start a search.
                self.filter_revision += 1;
                let revision = self.filter_revision;
                Task::perform(debounce(), move |()| Message::BoundSettled(revision))
            }
            Message::BoundSettled(revision) => {
                if revision == self.filter_revision {
                    self.start_search()
                } else {
                    Task::none()
                }
            }
            Message::ApplyFilters => {
                self.quick_mode = None;
                // Applying by hand makes any pending debounce redundant.
                self.filter_revision += 1;
                self.start_search()
            }
            Message::LoosenFilters => {
                self.quick_mode = None;
                for row in &mut self.filters {
                    if !(row.searchable && row.include) {
                        continue;
                    }
                    if let Ok(Some(min)) = bound(&row.min, &row.label, &self.lang) {
                        row.min = bound_text(Some(loosened(min)));
                    }
                }
                // A widen is a search, not a debounced edit: run it now.
                self.filter_revision += 1;
                self.start_search()
            }
            Message::ToggleFilters => {
                self.quick_mode = None;
                self.filters_open = !self.filters_open;
                Task::none()
            }
            Message::ToggleInstantBuyout => {
                self.quick_mode = None;
                self.instant_buyout = !self.instant_buyout;
                self.start_search()
            }
            Message::CycleListingAge => {
                self.quick_mode = None;
                self.listing_age = self.listing_age.next_preset();
                self.start_search()
            }
            Message::CyclePriceCurrency => {
                self.quick_mode = None;
                self.price_currency = self.price_currency.next_preset(self.game);
                self.start_search()
            }
            Message::Hotkey(press) => {
                let combo = press.combo;
                if combo == self.config.settings_hotkey {
                    tracing::info!(?combo, consumed = press.consumed, "hotkey toggled settings");
                    if self.is_visible() && self.settings_open {
                        return self.close_settings();
                    }
                    return self.open_settings();
                }
                let is_pin = combo == self.config.lock_hotkey;
                let hold_combo = (!is_pin).then_some(combo);
                self.quick_mode = hold_combo;
                tracing::info!(
                    ?combo,
                    consumed = press.consumed,
                    quick = !is_pin,
                    "hotkey triggered a capture"
                );
                self.settings_open = false;
                self.hide_after_settings = false;
                // Defer opening the panel until capture completes when hidden so mapping a new
                // `OnDemand` overlay surface cannot race with XTest `Ctrl+C` or jump corners after
                // `pointer_side` arrives.
                if !self.is_visible() {
                    self.reveal_after_capture = true;
                }
                // For consumed standalone keys (e.g. `` ` ``), the grab is already released so
                // skip waiting; for modified chords (`Ctrl+D`, `Ctrl+Alt+D`), always wait for the
                // trigger key release so X11 clears the key bit in `KeymapNotify`.
                let trigger_keysym =
                    (!(press.consumed && combo.modifiers == 0)).then_some(combo.keysym);
                self.start_capture(trigger_keysym, hold_combo)
            }
            Message::HotkeyReleased(combo) => {
                if self.quick_mode == Some(combo) {
                    tracing::debug!(?combo, "closing quick-mode panel on key release");
                    self.quick_mode = None;
                    self.reveal_after_capture = false;
                    self.cancel_search();
                    return self.hide();
                }
                Task::none()
            }
            Message::WindowKeyReleased(key) => {
                if let Some(combo) = self.quick_mode
                    && key_matches_hold_release(&key, combo)
                {
                    tracing::debug!(
                        ?combo,
                        ?key,
                        "closing quick-mode panel on window key release"
                    );
                    self.quick_mode = None;
                    self.reveal_after_capture = false;
                    self.cancel_search();
                    return self.hide();
                }
                Task::none()
            }
            Message::CopyCaptured => {
                self.quick_mode = None;
                let Some(host) = self.host.as_ref().map(Arc::clone) else {
                    return Task::none();
                };
                let Some(captured) = self.captured.as_ref() else {
                    return Task::none();
                };
                // Taking the selection can wait for the owner to answer, so it happens on a worker
                // and the confirmation appears when the clipboard is actually ours.
                Task::perform(copy_text(host, captured.text.clone()), |()| Message::Copied)
            }
            Message::Copied => {
                self.notice = Some(self.lang.text("pt.copied"));
                self.notice_is_error = false;
                Task::none()
            }
            Message::Connected(result) => {
                self.connecting = false;
                match result {
                    Ok(host) => {
                        self.display = Some(host.display().to_owned());
                        if let Some(kind) = host.game_kind() {
                            let new_game = host_game_to_data(kind);
                            if self.game != new_game {
                                self.game = new_game;
                                self.price_currency = self.config.currency_for(new_game);
                            }
                        }
                        self.game_geometry = host.game_geometry();
                        self.connection_error = None;
                        // This message is the only owner of the connection.
                        let host =
                            Arc::into_inner(host).expect("a fresh connection has no other owner");
                        self.host = Some(Arc::new(Mutex::new(host)));
                        self.refresh_tray_status();
                    }
                    Err(error) => {
                        // The watchdog retries every few seconds and the log lives for weeks in the
                        // tray, so an unchanged failure is worth one `info` line, not one every tick.
                        if self.connection_error.as_deref() == Some(error.as_str()) {
                            tracing::debug!(%error, "still cannot reach the game");
                        } else {
                            tracing::info!(%error, "cannot reach the game yet");
                        }
                        self.connection_error = Some(error);
                        self.host = None;
                        self.refresh_tray_status();
                    }
                }
                if self.capture_when_connected {
                    self.capture_when_connected = false;
                    let trigger = self.pending_trigger_keysym.take();
                    if self.host.is_some() {
                        let hold = self.quick_mode;
                        return self.start_capture(trigger, hold);
                    }
                }
                if self.host.is_some() {
                    let game = self.game;
                    let league_override = self.config.league_override(game).map(str::to_owned);
                    return Task::perform(
                        warm_caches(self.client.clone(), game, league_override),
                        |()| Message::Warmed,
                    );
                }
                Task::none()
            }
            Message::Captured(result) => {
                self.busy = false;
                let reveal = std::mem::take(&mut self.reveal_after_capture);
                match result {
                    Ok(captured) => {
                        if self.quick_mode.is_some() && !captured.hold_still_down {
                            tracing::debug!(
                                "quick-mode hold already released during capture; skipping search"
                            );
                            self.quick_mode = None;
                            self.cancel_search();
                            return if self.is_visible() {
                                self.hide()
                            } else {
                                Task::none()
                            };
                        }
                        let game = host_game_to_data(captured.item.game);
                        let game_changed = self.game != game;
                        self.game = game;
                        if game_changed {
                            self.price_currency = self.config.currency_for(game);
                        }
                        self.game_geometry = Some(captured.item.game_geometry);
                        self.last_pointer_side = captured.item.pointer_side;
                        self.refresh_tray_status();
                        let language = captured.item.language;
                        // The item text names the client language, so the panel's chrome can speak
                        // it too — unless the player pinned a language with `PT_LANG`.
                        if !self.lang_forced {
                            let lang = lang::cached_for(game, language);
                            if game_changed || lang.code() != self.lang.code() {
                                tracing::info!(game = %game.label(), language, "panel follows the client language");
                                self.lang = lang;
                                lang::set_current(self.lang.clone());
                            }
                        }
                        let parsed = captured.parsed;
                        self.capture_error = match &parsed {
                            Ok(_) => None,
                            Err(error) => Some(error.clone()),
                        };
                        if let Ok(item) = &parsed
                            && let Ok(data) = game_data(game, language)
                        {
                            let (stats, pseudo) = pt_trade::default_choices(item, &data);
                            self.filters = filter_rows(item, stats, &pseudo, &self.lang);
                            self.pseudo = pseudo;
                            // A new item starts with the filters as the site would search them.
                            self.filters_open = false;
                            // Clear the previous item's answer immediately so a new capture never
                            // shows stale prices under "updating".
                            self.trade = TradeState::Idle;
                        } else {
                            // Nothing to search; also invalidate a search already in flight.
                            self.cancel_search();
                            self.trade = TradeState::Idle;
                        }
                        let ok = parsed.is_ok();
                        self.parsed = Some(parsed);
                        self.captured = Some(captured.item);
                        let show_task = if reveal { self.show() } else { Task::none() };
                        let search_task = if ok {
                            self.start_search()
                        } else {
                            Task::none()
                        };
                        return Task::batch([show_task, search_task]);
                    }
                    Err(error) => {
                        // Keep the previous item on screen; the error is shown above it.
                        self.capture_error = Some(error);
                        if reveal {
                            return self.show();
                        }
                    }
                }
                Task::none()
            }
            Message::Watchdog => self.watch_game(),
            Message::OutputUpdated(metrics) => {
                self.upsert_output(metrics);
                Task::none()
            }
            Message::WindowOutputChanged(id, metrics) => {
                let output_id = metrics.id;
                self.upsert_output(metrics);
                if self.window_id == Some(id) {
                    self.active_output_id = Some(output_id);
                }
                Task::none()
            }
            Message::OutputRemoved(id) => {
                self.outputs.retain(|output| output.id != id);
                if self.active_output_id == Some(id) {
                    self.active_output_id = None;
                }
                Task::none()
            }
            Message::HostChecked(geom) => {
                self.probing = false;
                if let Some(geom) = geom {
                    self.game_geometry = Some(geom);
                    return Task::none();
                }
                // The game was restarted (or XWayland came back): drop the stale connection and
                // wait for the next tick to find the new window.
                tracing::info!("the game window is gone; waiting for it");
                self.host = None;
                self.game_geometry = None;
                self.capture_when_connected = false;
                self.connection_error = Some(String::from("the game window is gone"));
                self.refresh_tray_status();
                Task::none()
            }
            Message::Searched(search, result) => {
                if let Ok(outcome) = &result {
                    // A price check that finds nothing is the report that is hardest to act on
                    // from a screenshot, so the log names the search that came back empty.
                    if outcome.total == 0 {
                        tracing::info!(
                            url = %outcome.url,
                            "search returned no listings; a filter is too narrow"
                        );
                    } else if outcome
                        .listings
                        .iter()
                        .all(|listing| listing.price().is_none())
                    {
                        tracing::info!(
                            total = outcome.total,
                            "listings arrived without a price; the sellers left them unpriced"
                        );
                    }
                }
                self.answer(
                    search,
                    result.map(|outcome| TradeState::Ready(Box::new(outcome))),
                )
            }
            Message::Exchanged(search, result) => {
                if let Ok(outcome) = &result
                    && outcome.offers.is_empty()
                {
                    tracing::info!(
                        url = %outcome.url,
                        "exchange returned no offers; a filter is too narrow"
                    );
                }
                self.answer(
                    search,
                    result.map(|outcome| TradeState::Bulk(Box::new(outcome))),
                )
            }
            Message::NinjaQuoted(search, result) => {
                if search != self.search {
                    return Task::none();
                }
                match result {
                    Ok(quote) => self.answer(search, Ok(TradeState::Ninja(Box::new(quote)))),
                    Err(error) => {
                        tracing::debug!(%error, "poe.ninja missed; falling back to trade2 search");
                        self.start_trade_search(false)
                    }
                }
            }
            // No state of its own: the view reads the rate out of its cache, so landing it is
            // enough to redraw the median line.
            Message::SearchMatched(search, progress) => {
                if search == self.search
                    && self.searching
                    && !matches!(
                        self.trade,
                        TradeState::Ready(_) | TradeState::Bulk(_) | TradeState::Ninja(_)
                    )
                {
                    self.trade = TradeState::Matched {
                        total: progress.total,
                        url: progress.url,
                    };
                }
                Task::none()
            }
            Message::Warmed => Task::none(),
            Message::Rate => Task::none(),
            Message::TradeNotice(search, notice) => {
                if search != self.search {
                    return Task::none();
                }
                self.notice = Some(match notice {
                    pt_trade::Notice::Pacing { wait_seconds } => {
                        self.lang.f1("pt.pacing_wait", wait_seconds)
                    }
                    pt_trade::Notice::RateLimited { wait_seconds } => {
                        self.lang.f1("pt.rate_limited_wait", wait_seconds)
                    }
                });
                self.notice_is_error = false;
                self.notice_is_wait = true;
                Task::none()
            }
            Message::OpenSearch => {
                self.quick_mode = None;
                let url = match &self.trade {
                    TradeState::Matched { url, .. } => Some(url.as_str()),
                    TradeState::Ready(outcome) => Some(outcome.url.as_str()),
                    TradeState::Bulk(outcome) => Some(outcome.url.as_str()),
                    TradeState::Ninja(quote) => Some(quote.url.as_str()),
                    _ => None,
                };
                if let Some(url) = url {
                    self.notice = Some(match open_url(url) {
                        Ok(()) => self.lang.text("pt.opened"),
                        Err(error) => self.lang.f1("pt.open_failed", error),
                    });
                    self.notice_is_error = false;
                }
                Task::none()
            }
            Message::TogglePanel => {
                self.quick_mode = None;
                if self.is_visible() {
                    self.hide()
                } else {
                    self.show()
                }
            }
            Message::ShowPanel => {
                self.quick_mode = None;
                self.show()
            }
            Message::HidePanel => {
                self.quick_mode = None;
                self.settings_open = false;
                self.hide_after_settings = false;
                self.hide()
            }
            Message::EscapePressed => {
                self.quick_mode = None;
                if self.settings_open {
                    self.close_settings()
                } else {
                    self.hide()
                }
            }
            Message::ToggleSettings => {
                if self.settings_open {
                    self.close_settings()
                } else {
                    self.open_settings()
                }
            }
            Message::OpenSettings => self.open_settings(),
            Message::CloseSettings => self.close_settings(),
            Message::ResetSettings => {
                self.settings_draft = settings::SettingsDraft::defaults();
                Task::none()
            }
            Message::SettingsHotkeyChanged(value) => {
                self.settings_draft.hotkey = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsLockHotkeyChanged(value) => {
                self.settings_draft.lock_hotkey = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsOpenHotkeyChanged(value) => {
                self.settings_draft.settings_hotkey = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsLanguageChanged(value) => {
                self.settings_draft.language = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsPoe1LeagueChanged(value) => {
                self.settings_draft.poe1_league = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsPoe2LeagueChanged(value) => {
                self.settings_draft.poe2_league = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsPoe1CurrencyChanged(value) => {
                self.settings_draft.poe1_currency = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsPoe2CurrencyChanged(value) => {
                self.settings_draft.poe2_currency = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsCopyModeChanged(value) => {
                self.settings_draft.copy_mode = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsInstantBuyoutChanged(value) => {
                self.settings_draft.poe2_instant_buyout = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsListingAgeChanged(value) => {
                self.settings_draft.listing_age = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsPoesessidChanged(value) => {
                self.settings_draft.poesessid = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsAnchorChanged(value) => {
                self.settings_draft.anchor = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsOutputChanged(value) => {
                self.settings_draft.output = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SettingsRestoreClipboardChanged(value) => {
                self.settings_draft.restore_clipboard = value;
                self.settings_draft.error = None;
                Task::none()
            }
            Message::SaveSettings => {
                let new_config = match self.settings_draft.build_config(&self.lang) {
                    Ok(config) => config,
                    Err(error) => {
                        self.settings_draft.error = Some(error);
                        return Task::none();
                    }
                };
                let league_changed = self.config.league_override(Game::Poe1)
                    != new_config.league_override(Game::Poe1)
                    || self.config.league_override(Game::Poe2)
                        != new_config.league_override(Game::Poe2);
                let search_changed = league_changed
                    || self.config.poe2_instant_buyout != new_config.poe2_instant_buyout
                    || self.config.listing_age != new_config.listing_age
                    || self.config.currency_for(self.game) != new_config.currency_for(self.game);

                let save_result = new_config.save();
                self.instant_buyout = new_config.poe2_instant_buyout;
                self.listing_age = new_config.listing_age;
                self.price_currency = new_config.currency_for(self.game);
                let env_lang = lang::forced();
                self.lang_forced = env_lang.is_some() || new_config.language.is_some();
                if let Some(tag) = env_lang.or_else(|| new_config.language.clone()) {
                    let lang = lang::cached_for(self.game, &tag);
                    lang::set_current(lang.clone());
                    self.lang = lang;
                }
                self.client.set_poesessid(new_config.effective_poesessid());
                self.config = new_config;
                if league_changed {
                    cache::clear_league_cache();
                }
                self.settings_open = false;
                let hide_after = std::mem::take(&mut self.hide_after_settings);
                self.notice_is_wait = false;
                let save_ok = save_result.is_ok();
                match save_result {
                    Ok(path) => {
                        tracing::info!(path = %path.display(), "saved settings");
                        self.notice = Some(self.lang.text("pt.settings.saved"));
                        self.notice_is_error = false;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not save settings");
                        self.notice = Some(self.lang.f1("pt.settings.save_failed", error));
                        self.notice_is_error = true;
                    }
                }
                let search_task =
                    if search_changed && self.parsed.as_ref().is_some_and(Result::is_ok) {
                        self.start_search()
                    } else {
                        Task::none()
                    };
                let hide_task = if save_ok && hide_after {
                    self.hide()
                } else {
                    Task::none()
                };
                Task::batch([search_task, hide_task])
            }
            Message::Quit => iced::exit(),
            // Layer-shell actions (input regions, activation tokens, ...) are consumed by the
            // runtime; they never reach the application.
            other => {
                tracing::debug!(?other, "shell message");
                Task::none()
            }
        }
    }

    /// Lands a finished search, unless a newer capture already owns the panel.
    fn answer(&mut self, search: u64, result: Result<TradeState, String>) -> Task<Message> {
        if search != self.search {
            return Task::none();
        }
        self.searching = false;
        self.trade = match result {
            Ok(state) => state,
            Err(error) => TradeState::Failed(error),
        };
        // The wait it announced is over, so the line would only be stale.
        if self.notice_is_wait {
            self.notice = None;
            self.notice_is_wait = false;
        }
        Task::none()
    }

    fn open_settings(&mut self) -> Task<Message> {
        self.quick_mode = None;
        if !self.settings_open {
            self.hide_after_settings = !self.is_visible();
        }
        self.settings_draft = settings::SettingsDraft::from_config(&self.config);
        self.settings_open = true;
        self.show()
    }

    fn close_settings(&mut self) -> Task<Message> {
        self.settings_open = false;
        if std::mem::take(&mut self.hide_after_settings) {
            self.hide()
        } else {
            Task::none()
        }
    }

    fn upsert_output(&mut self, metrics: OutputMetrics) {
        if let Some(existing) = self.outputs.iter_mut().find(|o| o.id == metrics.id) {
            *existing = metrics;
        } else {
            self.outputs.push(metrics);
        }
    }

    fn current_output(&self) -> Option<&OutputMetrics> {
        if let config::PanelOutput::Named(name) = &self.config.panel.output
            && let Some(output) = self
                .outputs
                .iter()
                .find(|output| output.name.as_deref() == Some(name.as_str()))
        {
            return Some(output);
        }
        if let Some(active_id) = self.active_output_id
            && let Some(output) = self.outputs.iter().find(|output| output.id == active_id)
        {
            return Some(output);
        }
        self.outputs.first()
    }

    fn desired_layout(&self) -> PanelLayout {
        let output = self
            .current_output()
            .map(|o| (o.logical_width, o.logical_height, o.scale_factor));
        compute_panel_layout(
            self.config.panel.anchor,
            self.last_pointer_side,
            output,
            self.game_geometry,
        )
    }

    /// Opens a fresh layer surface docked to the configured edge/sidebar with full vertical height.
    fn show(&mut self) -> Task<Message> {
        if self.window_id.is_some() {
            return Task::none();
        }
        let layout = self.desired_layout();
        self.panel_width = layout.width;
        self.applied_anchor = layout.anchor;
        self.applied_margin = layout.margin;
        let settings = panel_shell_settings(
            layout.width,
            layout.anchor,
            layout.margin,
            self.config.panel.output_option(),
        );
        let (id, task) = Message::layershell_open(settings);
        self.window_id = Some(id);
        task
    }

    /// Destroys the layer surface while hidden so direct scanout/VRR and game clicks are untouched.
    fn hide(&mut self) -> Task<Message> {
        let Some(id) = self.window_id.take() else {
            return Task::none();
        };
        Task::done(Message::RemoveWindow(id))
    }

    /// Updates width, anchor, and sidebar margin whenever the monitor or game window changes.
    fn relayout(&mut self) -> Task<Message> {
        let layout = self.desired_layout();
        let prev_width = self.panel_width;
        self.panel_width = layout.width;
        let Some(id) = self.window_id else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        if layout.width != prev_width || layout.anchor != self.applied_anchor {
            self.applied_anchor = layout.anchor;
            tasks.push(Task::done(Message::LayoutChange {
                id,
                anchor: layout.anchor,
                size: LayerSize::fill_height(layout.width as u32),
            }));
        }
        if layout.margin != self.applied_margin {
            self.applied_margin = layout.margin;
            tasks.push(Task::done(Message::MarginChange {
                id,
                margin: layout.margin,
            }));
        }
        Task::batch(tasks)
    }
}

/// The rows a fresh capture starts with: every printed line and every pseudo total, with the bounds
/// the site's preset would search.
fn filter_rows(
    item: &Item,
    stats: Vec<StatChoice>,
    pseudo: &[PseudoChoice],
    lang: &Lang,
) -> Vec<FilterRow> {
    let properties = pt_trade::property_choices(item)
        .into_iter()
        .map(|choice| FilterRow {
            kind: RowKind::Property(choice.kind),
            label: sentence_case(&lang.property(choice.kind)),
            searchable: true,
            include: choice.include,
            ranged: true,
            min: bound_text(choice.min),
            max: bound_text(choice.max),
        });

    let totals = pseudo.iter().enumerate().map(|(index, choice)| FilterRow {
        kind: RowKind::Pseudo { index },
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
        FilterRow {
            kind: RowKind::Stat {
                modifier: choice.modifier,
                stat: choice.stat,
            },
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

/// The three lists a search is built from, in the order the builder takes them.
type Choices = (Vec<StatChoice>, Vec<PropertyChoice>, Vec<PseudoChoice>);

/// The panel's rows as the choices the query builder takes.
fn choices_of(rows: &[FilterRow], pseudo: &[PseudoChoice], lang: &Lang) -> Result<Choices, String> {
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

fn key_matches_hold_release(key: &iced::keyboard::Key, combo: Combo) -> bool {
    use iced::keyboard::Key;
    use iced::keyboard::key::Named;

    if combo.modifiers != 0 {
        return matches!(
            key,
            Key::Named(Named::Control) if combo.modifiers & Combo::CONTROL != 0
        ) || matches!(
            key,
            Key::Named(Named::Shift) if combo.modifiers & Combo::SHIFT != 0
        ) || matches!(
            key,
            Key::Named(Named::Alt) if combo.modifiers & Combo::ALT != 0
        );
    }

    match combo.keysym {
        0xffbe => matches!(key, Key::Named(Named::F1)),
        0xffbf => matches!(key, Key::Named(Named::F2)),
        0xffc0 => matches!(key, Key::Named(Named::F3)),
        0xffc1 => matches!(key, Key::Named(Named::F4)),
        0xffc2 => matches!(key, Key::Named(Named::F5)),
        0xffc3 => matches!(key, Key::Named(Named::F6)),
        0xffc4 => matches!(key, Key::Named(Named::F7)),
        0xffc5 => matches!(key, Key::Named(Named::F8)),
        0xffc6 => matches!(key, Key::Named(Named::F9)),
        0xffc7 => matches!(key, Key::Named(Named::F10)),
        0xffc8 => matches!(key, Key::Named(Named::F11)),
        0xffc9 => matches!(key, Key::Named(Named::F12)),
        0x0060 => matches!(
            key,
            Key::Character(ch) if matches!(ch.as_str(), "`" | "~" | "ё" | "Ё")
        ),
        sym @ 0x0021..=0x007e => {
            let expected = char::from(sym as u8);
            matches!(
                key,
                Key::Character(ch)
                    if ch.chars().next().is_some_and(|c| c.eq_ignore_ascii_case(&expected))
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_matches_hold_release_handles_modifiers_and_standalone_keys() {
        use iced::keyboard::Key;
        use iced::keyboard::key::Named;

        assert!(key_matches_hold_release(
            &Key::Named(Named::Control),
            Combo::CTRL_D
        ));
        assert!(!key_matches_hold_release(
            &Key::Named(Named::Shift),
            Combo::CTRL_D
        ));

        let backtick = Combo::parse("`").unwrap();
        assert!(key_matches_hold_release(
            &Key::Character("`".into()),
            backtick
        ));
        assert!(key_matches_hold_release(
            &Key::Character("ё".into()),
            backtick
        ));
        assert!(!key_matches_hold_release(
            &Key::Named(Named::Control),
            backtick
        ));

        let f5 = Combo::parse("F5").unwrap();
        assert!(key_matches_hold_release(&Key::Named(Named::F5), f5));
        assert!(!key_matches_hold_release(&Key::Named(Named::F6), f5));
    }

    #[test]
    fn panel_shell_settings_use_overlay_layer_margins_and_output() {
        let margin = Margin {
            top: PANEL_MARGIN,
            right: 684,
            bottom: PANEL_MARGIN,
            left: PANEL_MARGIN,
        };
        let settings = panel_shell_settings(
            PANEL_WIDTH,
            Anchor::Top | Anchor::Bottom | Anchor::Right,
            margin,
            OutputOption::OutputName(String::from("DP-1")),
        );
        assert_eq!(settings.layer, Layer::Overlay);
        assert_eq!(
            settings.anchor,
            Anchor::Top | Anchor::Bottom | Anchor::Right
        );
        assert_eq!(settings.exclusive_zone, Some(0));
        assert_eq!(settings.size, LayerSize::fill_height(PANEL_WIDTH as u32));
        assert_eq!(settings.margin, Some(margin));
        assert_eq!(
            settings.output_option,
            OutputOption::OutputName(String::from("DP-1"))
        );
    }

    #[test]
    fn panel_layout_docks_flush_to_inventory_and_adapts_on_resize() {
        let full_poe2 = WindowGeometry {
            x: 0,
            y: 0,
            width: 2541,
            height: 1372,
        };
        let layout = compute_panel_layout(
            config::PanelAnchor::Inventory,
            None,
            Some((2048, 1152, 1.25)),
            Some(full_poe2),
        );
        assert_eq!(layout.width, 520);
        assert_eq!(layout.anchor, Anchor::Top | Anchor::Bottom | Anchor::Right);
        assert_eq!(layout.margin.top, PANEL_MARGIN);
        assert_eq!(layout.margin.bottom, PANEL_MARGIN);
        assert_eq!(layout.margin.right, 684);

        let hd = compute_panel_layout(
            config::PanelAnchor::Inventory,
            None,
            Some((1920, 1080, 1.0)),
            None,
        );
        assert_eq!(hd.width, 520);
        assert_eq!(hd.margin.right, 674);

        let half_tile = WindowGeometry {
            x: 0,
            y: 0,
            width: 1266,
            height: 1372,
        };
        let half = compute_panel_layout(
            config::PanelAnchor::Inventory,
            None,
            Some((2048, 1152, 1.25)),
            Some(half_tile),
        );
        assert_eq!(half.width, 420);

        let auto_left = compute_panel_layout(
            config::PanelAnchor::Auto,
            Some(ScreenSide::Left),
            Some((2048, 1152, 1.25)),
            Some(full_poe2),
        );
        assert_eq!(
            auto_left.anchor,
            Anchor::Top | Anchor::Bottom | Anchor::Left
        );
        assert_eq!(auto_left.margin.left, 684);
        assert_eq!(auto_left.margin.right, PANEL_MARGIN);
    }

    #[test]
    fn live_boot_starts_hidden() {
        let (app, _task) = App::boot(
            None,
            config::Config::default(),
            Vec::new(),
            shell::channel().1,
        );
        assert!(!app.is_visible());
        assert!(!app.settings_open);
        assert!(!app.hide_after_settings);
    }

    #[test]
    fn settings_opened_from_hidden_hides_on_close_but_keeps_visible_panel() {
        let (mut app, _task) = App::boot(
            None,
            config::Config::default(),
            Vec::new(),
            shell::channel().1,
        );
        assert!(!app.is_visible());

        let _ = app.handle(Message::OpenSettings);
        assert!(app.is_visible());
        assert!(app.settings_open);
        assert!(app.hide_after_settings);

        let _ = app.handle(Message::CloseSettings);
        assert!(!app.is_visible());
        assert!(!app.settings_open);
        assert!(!app.hide_after_settings);

        let _ = app.handle(Message::ShowPanel);
        assert!(app.is_visible());

        let _ = app.handle(Message::OpenSettings);
        assert!(app.is_visible());
        assert!(app.settings_open);
        assert!(!app.hide_after_settings);

        let _ = app.handle(Message::CloseSettings);
        assert!(app.is_visible());
        assert!(!app.settings_open);
    }
}
