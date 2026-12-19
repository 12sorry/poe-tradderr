//! Native Linux overlay for Path of Exile.
//!
//! A layer-shell panel on top of the game: `Ctrl+F` (or the button) sends `Ctrl+C` to the game,
//! reads the item text it puts into the clipboard, and parses that text with `pt-item`.

mod config;
mod instance;
mod lang;
mod logging;
mod tray;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::futures::SinkExt as _;
use iced::widget::text::Wrapping;
use iced::widget::{
    Row, button, checkbox, column, container, row, scrollable, space, text, text_input,
};
use iced::{Border, Color, Element, Font, Length, Subscription, Task};
use iced_exwlshell::daemon;
use iced_exwlshell::reexport::{
    Anchor, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings, OutputOption,
};
use iced_exwlshell::settings::{LayerShellSettings, StartMode};
use iced_exwlshell::to_exwlshell_message;
use lang::Lang;
use pt_data::{Data, Game};
use pt_host::hotkey::{Combo, Hotkeys};
use pt_host::{CaptureOptions, CapturedItem, GameKind, Host};
use pt_item::Item;
use pt_trade::{
    BulkOutcome, CancelToken, ListingAge, ListingStatus, NinjaQuote, Poe2Overview, Poe2Rates,
    PropertyChoice, PropertyKind, PseudoChoice, QueryOptions, SearchOutcome, StatChoice,
};

const GAME_TITLE: &str = "Path of Exile";
/// Panel width in logical pixels. The height follows the content: every state change asks the
/// compositor for exactly the height the blocks below need (see `App::relayout`).
const PANEL_WIDTH: i32 = 560;
/// Height at startup, and the height the panel keeps while it has nothing to show.
const PANEL_HEIGHT: i32 = 640;
/// Distance between the panel and the screen edges in logical pixels.
const PANEL_MARGIN: i32 = 24;
/// Outer padding of the panel, in logical pixels.
const PADDING: i32 = 16;
/// The gap between the panel's blocks. All spacing is a multiple of four.
const SPACING: i32 = 12;
/// The width left for content after the padding and border; chip wrapping is estimated from it.
const CONTENT_WIDTH: f32 = 520.0;
/// The price block's height, reserved even when there is no median or the search failed.
const PRICE_HEIGHT: i32 = 100;
/// The action bar's height.
const ACTIONS_HEIGHT: i32 = 34;
/// A price check shows the cheapest few; the browser link is the way to see the rest.
const LISTINGS_SHOWN: usize = 5;
/// The exchange has two currency buckets (divine and chaos); each shows this many offers.
const BULK_LISTINGS_SHOWN: usize = 4;
/// The expanded filter editor scrolls instead of growing past this height.
const FILTER_SCROLL_HEIGHT: f32 = 240.0;
/// How long a filter edit (bound typing or checkbox toggle) waits before sending a search.
const DEBOUNCE_MS: u64 = 350;
/// Short in-memory cache for identical trade search bodies so toggling a filter back and forth
/// does not spend another GGG search slot.
const SEARCH_CACHE_TTL: Duration = Duration::from_secs(60);
const SEARCH_CACHE_MAX: usize = 64;
/// How often the overlay looks for the game / checks that it is still there.
const WATCHDOG_SECS: u64 = 3;

/// Layer-shell creation settings for a visible panel surface.
///
/// Opening a surface on show and destroying it on hide (P1-6) prevents an invisible overlay from
/// interfering with direct scanout/VRR or swallowing clicks on the game (P0-2).
fn panel_shell_settings(
    height: i32,
    anchor: Anchor,
    output_option: OutputOption,
) -> NewLayerShellSettings {
    NewLayerShellSettings {
        size: LayerSize::px(PANEL_WIDTH as u32, height as u32),
        layer: Layer::Overlay,
        anchor,
        exclusive_zone: Some(-1),
        margin: Some(Margin {
            top: PANEL_MARGIN,
            right: PANEL_MARGIN,
            bottom: PANEL_MARGIN,
            left: PANEL_MARGIN,
        }),
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        output_option,
        namespace: Some(App::namespace()),
        ..NewLayerShellSettings::default()
    }
}

fn host_game_to_data(game: GameKind) -> Game {
    match game {
        GameKind::Poe1 => Game::Poe1,
        GameKind::Poe2 => Game::Poe2,
    }
}

/// Parses optional `--game poe1|poe2` anywhere after the subcommand flag, returning the remaining
/// positional arguments and the selected game (defaulting to `PT_GAME` or PoE 1).
fn parse_game_flag(args: &[String]) -> anyhow::Result<(Game, Vec<String>)> {
    let mut game = match std::env::var("PT_GAME") {
        Ok(value) if !value.trim().is_empty() => Game::parse_str(&value)
            .ok_or_else(|| anyhow::anyhow!("unknown PT_GAME {value:?}; expected poe1 or poe2"))?,
        _ => Game::Poe1,
    };
    let mut rest = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--game" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("--game needs a value (poe1 or poe2)"))?;
            game = Game::parse_str(value).ok_or_else(|| {
                anyhow::anyhow!("unknown --game {value:?}; expected poe1 or poe2")
            })?;
        } else {
            rest.push(arg.clone());
        }
    }
    Ok((game, rest))
}

/// `--preview` hands the panel an item from a file and the language it was written in.
#[derive(Clone)]
struct Preview {
    game: Game,
    data: Arc<Data>,
    item: Item,
    lang: String,
}

/// A capture that is already parsed, both produced on a worker thread.
///
/// The parse used to run in `update`, i.e. on the UI thread. A malformed paste could then panic the
/// whole overlay (`index out of bounds` in the parser), and loading the game data for a client
/// language seen for the first time blocked a frame.
#[derive(Debug, Clone)]
struct CaptureResult {
    item: CapturedItem,
    parsed: Result<Item, String>,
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

    daemon(
        move || App::boot(preview.clone(), config.clone(), config_warnings.clone()),
        App::namespace,
        App::update,
        App::view,
    )
    .theme(iced::Theme::Dark)
    .style(App::style)
    .subscription(App::subscription)
    .layer_settings(LayerShellSettings {
        start_mode: StartMode::Background,
        ..LayerShellSettings::default()
    })
    .run()
    .map_err(|error| anyhow::anyhow!("{error}"))
}

/// `--preview <file> [lang] [--game poe1|poe2]`: the panel with the item from a file, without the
/// game.
///
/// This is the layout workbench: it shows the filters, the wrapping and the trade listings for a
/// real capture without needing the game focused, and it runs next to a normal copy.
fn preview_item(args: &[String]) -> anyhow::Result<Preview> {
    let (game, rest) = parse_game_flag(&args[1..])?;
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr --preview <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let data = game_data(game, lang).map_err(anyhow::Error::msg)?;
    let item = pt_item::parse(&text, &data).map_err(anyhow::Error::msg)?;
    Ok(Preview {
        game,
        data,
        item,
        lang: lang.to_owned(),
    })
}

/// Command line entry points that exercise the host without starting the overlay.
fn run_headless(args: &[String]) -> anyhow::Result<()> {
    let mut host = Host::connect(GAME_TITLE)?;
    let display = host.display().to_owned();
    {
        let game = host.game()?;
        println!(
            "display {display} window {:#x} {:?} class {:?} geometry {}x{} at {},{}",
            game.id,
            game.title,
            game.class,
            game.geometry.width,
            game.geometry.height,
            game.geometry.x,
            game.geometry.y,
        );
    }
    println!("focused: {}", host.is_game_focused()?);

    if args[0] == "--status" {
        return Ok(());
    }

    let captured = host.capture_item_text(&CaptureOptions::default())?;
    let game = host_game_to_data(captured.game);
    println!(
        "captured {} bytes, game {}, client language {}",
        captured.text.len(),
        game.label(),
        captured.language
    );
    match parse_item(game, &captured.text, captured.language) {
        Ok(item) => print_item(&item),
        Err(error) => println!("parsed: {error}"),
    }
    println!("--- item text ---");
    println!("{}", captured.text);
    Ok(())
}

/// `--parse <file> [lang] [--game poe1|poe2]`: parses item text from disk, no game and no X11
/// needed.
fn run_parse(args: &[String]) -> anyhow::Result<()> {
    let (game, rest) = parse_game_flag(&args[1..])?;
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr --parse <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let item = parse_item(game, &text, lang).map_err(anyhow::Error::msg)?;
    print_item(&item);
    Ok(())
}

/// `--price <file> [lang] [--game poe1|poe2]`: parses item text from disk and runs a real trade
/// search.
///
/// This is the whole price check without the overlay, which makes it the fastest way to see the
/// query the panel would send and what the trade site answers.
fn run_price(args: &[String], config: &config::Config) -> anyhow::Result<()> {
    let (game, rest) = parse_game_flag(&args[1..])?;
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr --price <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let item = parse_item(game, &text, lang).map_err(anyhow::Error::msg)?;
    print_item(&item);

    let client = pt_trade::Client::new();
    client.set_poesessid(config.effective_poesessid());
    let league =
        search_league(&client, game, config.league_override(game)).map_err(anyhow::Error::msg)?;

    // A stackable is answered by the exchange, where a listing has two sides instead of a price.
    if let Some(exchange) = pt_trade::build_exchange_request(&item) {
        println!("--- exchange ---");
        println!("{}", exchange.to_pretty_json()?);
        let outcome = client
            .exchange(&league, &exchange)
            .map_err(anyhow::Error::msg)?;
        println!("--- {} ---", outcome.league);
        for offer in &outcome.offers {
            for listing in offer.listings.iter().take(LISTINGS_SHOWN) {
                println!(
                    "{:>10} {:<8} {:>6} / {:<6} stock {:<6} {}",
                    format!("{:.4}", listing.rate()),
                    offer.have,
                    listing.pay,
                    listing.receive,
                    listing.stock,
                    listing.listed().unwrap_or_default(),
                );
            }
        }
        println!("{} offers of {}", outcome.total, item.info.ref_name);
        println!("{}", outcome.url);
        return Ok(());
    }

    // In PoE 2, currency/stackables are quoted from poe.ninja (the in-game exchange leaves
    // `/api/trade2/exchange` empty).
    if game == Game::Poe2
        && let Some(overview_type) = pt_trade::ninja::overview_type_for(&item)
        && let Ok(quote) = ninja_quote_for(&client, &league, overview_type, &item)
    {
        println!("--- poe.ninja ({}) ---", quote.league);
        println!("divine     {}", rate_text(quote.divine));
        println!("exalted    {}", rate_text(quote.exalted));
        println!("chaos      {}", rate_text(quote.chaos));
        if quote.volume_divine > 0.0 {
            println!("24h vol    {} div", amount_text(quote.volume_divine));
        }
        println!("{}", quote.url);
        return Ok(());
    }

    let data = game_data(game, lang).map_err(anyhow::Error::msg)?;
    let request = pt_trade::build_query(&item, &league, &data);
    println!("--- query ---");
    println!("{}", request.to_pretty_json()?);

    let outcome = client
        .price_check_for(game, &league, &request)
        .map_err(anyhow::Error::msg)?;
    println!("--- {} ({}) ---", outcome.league, game.label());
    for (index, listing) in outcome.listings.iter().enumerate() {
        println!(
            "{:>2}. {:<16} {}",
            index + 1,
            listing.price().unwrap_or_else(|| String::from("no price")),
            listing.listed().unwrap_or_default(),
        );
    }
    println!("{} listings of {}", outcome.listings.len(), outcome.total);
    if game == Game::Poe1 {
        match client.chaos_per_divine(&league) {
            Ok(rate) => {
                println!("rate       {} chaos per divine", amount_text(rate));
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, Some(MarketRate::Poe1(rate)))
                );
            }
            Err(error) => {
                println!("rate       unavailable: {error}");
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, None)
                );
            }
        }
    } else {
        match client.poe2_rates(&league) {
            Ok(rates) => {
                println!(
                    "rate       {} exalted / {} chaos per divine",
                    amount_text(rates.exalted_per_divine),
                    amount_text(rates.chaos_per_divine)
                );
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, Some(MarketRate::Poe2(rates)))
                );
            }
            Err(error) => {
                println!("rate       unavailable: {error}");
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, None)
                );
            }
        }
    }
    println!("{}", outcome.url);
    Ok(())
}

fn print_item(item: &Item) {
    println!("game       {}", item.game.label());
    println!("name       {}", item.name);
    println!("base       {}", item.base_type.as_deref().unwrap_or("-"));
    println!("rarity     {:?}", item.rarity);
    println!("category   {}", item.category.as_deref().unwrap_or("-"));
    println!("ref        {}", item.info.ref_name);
    println!("item level {:?}", item.item_level);
    println!("quality    {:?}", item.quality);
    println!("stack      {:?}", item.stack_size);
    println!("sockets    {:?}", item.sockets);
    println!("props      {:?}", item.properties);
    println!("influences {:?}", item.influences);
    for modifier in &item.mods {
        println!("{:?} modifiers:", modifier.kind);
        for stat in &modifier.stats {
            let roll = stat.roll.map(|roll| roll.value);
            println!(
                "  {:<45} {:<10} {:?}",
                stat.display(),
                format!("{roll:?}"),
                stat.trade
                    .ids
                    .get(modifier.kind.as_str())
                    .map(|ids| ids.join(","))
                    .unwrap_or_default()
            );
        }
        for line in &modifier.unknown {
            println!("  ? {line}");
        }
    }
}

type DataCache = HashMap<(Game, String), Arc<Data>>;

/// The game data is loaded once per `(game, client language)`.
static GAME_DATA: OnceLock<Mutex<DataCache>> = OnceLock::new();

/// Parses item text for `game` in the client language it was copied in.
fn parse_item(game: Game, text: &str, lang: &str) -> Result<Item, String> {
    let data = game_data(game, lang)?;
    pt_item::parse(text, &data).map_err(|error| error.to_string())
}

fn unsupported_language_error(lang_tag: &str, ui_lang: Option<&Lang>) -> String {
    let supported = pt_data::SUPPORTED_LANGUAGES.join(", ");
    match ui_lang {
        Some(lang) => lang.f2("pt.unsupported_language", lang_tag, supported),
        None => {
            format!("client language {lang_tag:?} is not supported yet (supported: {supported})")
        }
    }
}

fn game_data(game: Game, lang: &str) -> Result<Arc<Data>, String> {
    if !pt_data::is_supported_language(lang) {
        return Err(unsupported_language_error(lang, None));
    }
    let cache = GAME_DATA.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (game, lang.to_owned());
    if let Some(data) = cache.get(&key) {
        return Ok(Arc::clone(data));
    }

    let root = data_root();
    let data = Arc::new(Data::load_for(&root, game, lang).map_err(|error| {
        format!(
            "cannot load {} data from {}: {error}",
            game.label(),
            root.display()
        )
    })?);
    cache.insert(key, Arc::clone(&data));
    Ok(data)
}

/// Where `cargo data-sync` put the snapshots, in the order a launch from a desktop entry needs it:
///
/// 1. `PT_DATA_DIR`, for anything unusual;
/// 2. `./data`, when started from the repository;
/// 3. `data` next to the executable;
/// 4. `<prefix>/share/poe-tradderr/data`, i.e. `/usr/local/bin/poetradderr` →
///    `/usr/local/share/poe-tradderr/data`;
/// 5. `$XDG_DATA_HOME/poe-tradderr/data`, i.e. a user install with the binary in `~/.local/bin`.
///
/// A desktop entry has no working directory to speak of, so the last two are what make a launcher
/// click work at all; the first two keep `cargo run` and the repository as they were.
fn data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("PT_DATA_DIR") {
        return PathBuf::from(dir);
    }

    let local = PathBuf::from("data");
    if has_snapshot(&local) {
        return local;
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));

    if let Some(dir) = &exe_dir {
        let next_to_exe = dir.join("data");
        if has_snapshot(&next_to_exe) {
            return next_to_exe;
        }

        // `<prefix>/bin/poetradderr` next to `<prefix>/share/poe-tradderr/data`.
        let shared = dir.join("../share/poe-tradderr/data");
        if has_snapshot(&shared) {
            return shared;
        }
    }

    if let Some(dir) = xdg_data_home() {
        let user = dir.join("poe-tradderr/data");
        if has_snapshot(&user) {
            return user;
        }
    }

    local
}

/// `$XDG_DATA_HOME`, or `~/.local/share` when it is not set.
fn xdg_data_home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".local/share"))
}

fn has_snapshot(dir: &Path) -> bool {
    dir.join("poe1/en/items.ndjson").exists()
        || dir.join("poe2/en/items.ndjson").exists()
        || dir.join("en/items.ndjson").exists()
}

/// How long a cached league name stays fresh before re-checking the API (P1-7).
const LEAGUE_TTL: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Debug, Clone)]
struct CachedLeague {
    name: String,
    at: Instant,
}

impl CachedLeague {
    fn fresh(&self) -> bool {
        self.at.elapsed() < LEAGUE_TTL
    }
}

/// The league every price check searches per game: `PT_LEAGUE` if the player set it, otherwise the
/// current challenge league, refreshed every few hours. If a refresh fails, the last known league
/// for that game stays in use.
static TRADE_LEAGUE: OnceLock<Mutex<HashMap<Game, CachedLeague>>> = OnceLock::new();

fn search_league(
    client: &pt_trade::Client,
    game: Game,
    configured: Option<&str>,
) -> Result<String, String> {
    if let Some(league) = std::env::var_os("PT_LEAGUE") {
        let league = league.to_string_lossy().trim().to_owned();
        if !league.is_empty() {
            return Ok(league);
        }
    }
    if let Some(league) = configured
        && !league.trim().is_empty()
    {
        return Ok(league.trim().to_owned());
    }

    let cache = TRADE_LEAGUE.get_or_init(|| Mutex::new(HashMap::new()));
    let last = {
        let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.get(&game).cloned()
    };
    if let Some(entry) = &last
        && entry.fresh()
    {
        return Ok(entry.name.clone());
    }

    match client.default_league_for(game) {
        Ok(league) => {
            tracing::info!(game = %game.label(), %league, "price checks search this league");
            let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                game,
                CachedLeague {
                    name: league.clone(),
                    at: Instant::now(),
                },
            );
            Ok(league)
        }
        Err(error) => {
            if let Some(entry) = last {
                tracing::warn!(%error, game = %game.label(), league = %entry.name, "league refresh failed; keeping cached league");
                Ok(entry.name)
            } else {
                Err(error.to_string())
            }
        }
    }
}

/// How long a divine rate stays usable. The exchange moves by a few percent a day, so a quarter of
/// an hour old rate is still today's rate; asking again for every price check would spend the
/// exchange budget on numbers that did not change.
const RATE_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone)]
struct DivineRate {
    league: String,
    chaos_per_divine: f64,
    at: Instant,
}

impl DivineRate {
    /// Whether this rate may be used for a price check in `league` without asking the exchange.
    fn fresh(&self, league: &str) -> bool {
        self.league == league && self.at.elapsed() < RATE_TTL
    }
}

static DIVINE_RATE: OnceLock<Mutex<Option<DivineRate>>> = OnceLock::new();

fn rate_cache() -> &'static Mutex<Option<DivineRate>> {
    DIVINE_RATE.get_or_init(|| Mutex::new(None))
}

/// Today's divine price in chaos, fetched from the exchange when the cached one is stale.
///
/// The rate is what lets the median pool chaos and divine listings. A failed fetch keeps the last
/// rate for the same league: yesterday's number still beats refusing to show a median, and a rate
/// from another league would be a wrong number rather than an old one.
fn divine_rate(
    client: &pt_trade::Client,
    league: &str,
    notice: &mut dyn FnMut(pt_trade::Notice),
) -> Option<f64> {
    let last = {
        let cache = rate_cache().lock().unwrap_or_else(PoisonError::into_inner);
        cache.clone().filter(|rate| rate.league == league)
    };
    if let Some(rate) = &last
        && rate.fresh(league)
    {
        return Some(rate.chaos_per_divine);
    }

    let fetched = client
        .exchange_notified(league, &pt_trade::build_rate_request(), notice)
        .map_err(|error| error.to_string())
        .and_then(|outcome| {
            outcome
                .median_rate()
                .ok_or_else(|| String::from("too few offers to name a divine price"))
        });

    match fetched {
        Ok(chaos_per_divine) => {
            let mut cache = rate_cache().lock().unwrap_or_else(PoisonError::into_inner);
            *cache = Some(DivineRate {
                league: league.to_owned(),
                chaos_per_divine,
                at: Instant::now(),
            });
            drop(cache);
            store_disk_poe1_rate(league, chaos_per_divine);
            Some(chaos_per_divine)
        }
        Err(error) => {
            tracing::warn!(%error, "no divine rate; the median stays in its listed currency");
            last.map(|rate| rate.chaos_per_divine)
        }
    }
}

/// How long persisted exchange rates on disk stay usable across restarts.
const DISK_RATE_MAX_AGE_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DiskPoe1Rate {
    league: String,
    chaos_per_divine: f64,
    saved_unix: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DiskPoe2Rate {
    league: String,
    rates: Poe2Rates,
    saved_unix: u64,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
struct DiskRates {
    #[serde(default)]
    poe1: HashMap<String, DiskPoe1Rate>,
    #[serde(default)]
    poe2: HashMap<String, DiskPoe2Rate>,
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn rates_cache_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir).join("poe-tradderr/rates.json"));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".cache/poe-tradderr/rates.json"))
}

fn load_disk_rates(path: &Path, now_unix: u64) -> DiskRates {
    let Ok(text) = std::fs::read_to_string(path) else {
        return DiskRates::default();
    };
    let mut rates: DiskRates = serde_json::from_str(&text).unwrap_or_default();
    rates.poe1.retain(|_, entry| {
        entry.chaos_per_divine.is_finite()
            && entry.chaos_per_divine > 0.0
            && now_unix.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS
    });
    rates.poe2.retain(|_, entry| {
        entry.rates.is_valid() && now_unix.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS
    });
    rates
}

fn save_disk_rates(path: &Path, rates: &DiskRates) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_string_pretty(rates) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn disk_rates() -> &'static Mutex<DiskRates> {
    static DISK_RATES: OnceLock<Mutex<DiskRates>> = OnceLock::new();
    DISK_RATES.get_or_init(|| {
        let loaded = rates_cache_path()
            .map(|path| load_disk_rates(&path, now_unix_secs()))
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn store_disk_poe1_rate(league: &str, chaos_per_divine: f64) {
    let mut rates = disk_rates().lock().unwrap_or_else(PoisonError::into_inner);
    rates.poe1.insert(
        league.to_owned(),
        DiskPoe1Rate {
            league: league.to_owned(),
            chaos_per_divine,
            saved_unix: now_unix_secs(),
        },
    );
    if let Some(path) = rates_cache_path() {
        save_disk_rates(&path, &rates);
    }
}

fn store_disk_poe2_rate(league: &str, value: Poe2Rates) {
    if !value.is_valid() {
        return;
    }
    let mut rates = disk_rates().lock().unwrap_or_else(PoisonError::into_inner);
    rates.poe2.insert(
        league.to_owned(),
        DiskPoe2Rate {
            league: league.to_owned(),
            rates: value,
            saved_unix: now_unix_secs(),
        },
    );
    if let Some(path) = rates_cache_path() {
        save_disk_rates(&path, &rates);
    }
}

/// The last divine rate for `league`, read without touching the network: the panel asks for this
/// while it draws, falling back to the persisted disk cache right after startup.
fn cached_divine_rate(league: &str) -> Option<f64> {
    let in_memory = {
        let cache = rate_cache().lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .as_ref()
            .filter(|rate| rate.league == league)
            .map(|rate| rate.chaos_per_divine)
    };
    if in_memory.is_some() {
        return in_memory;
    }
    let now = now_unix_secs();
    disk_rates()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .poe1
        .get(league)
        .filter(|entry| now.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS)
        .map(|entry| entry.chaos_per_divine)
}

#[derive(Debug, Clone)]
struct CachedOverview {
    overview: Arc<Poe2Overview>,
    at: Instant,
}

impl CachedOverview {
    fn fresh(&self) -> bool {
        self.at.elapsed() < RATE_TTL
    }
}

type NinjaCache = HashMap<(String, String), CachedOverview>;

fn ninja_cache() -> &'static Mutex<NinjaCache> {
    static POE2_NINJA: OnceLock<Mutex<NinjaCache>> = OnceLock::new();
    POE2_NINJA.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loads a `poe.ninja` PoE 2 exchange overview with a 15-minute cache, keeping the last snapshot
/// if a refresh fails.
fn poe2_overview_cached(
    client: &pt_trade::Client,
    league: &str,
    overview_type: &str,
) -> Result<Arc<Poe2Overview>, String> {
    let key = (league.to_owned(), overview_type.to_owned());
    let last = {
        let cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
        cache.get(&key).cloned()
    };
    if let Some(entry) = &last
        && entry.fresh()
    {
        return Ok(Arc::clone(&entry.overview));
    }

    match client.poe2_overview(league, overview_type) {
        Ok(overview) => {
            let overview = Arc::new(overview);
            let mut cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                key,
                CachedOverview {
                    overview: Arc::clone(&overview),
                    at: Instant::now(),
                },
            );
            drop(cache);
            if overview_type == "Currency" {
                store_disk_poe2_rate(league, overview.rates);
            }
            Ok(overview)
        }
        Err(error) => {
            tracing::warn!(%error, league, overview_type, "poe.ninja refresh failed");
            last.map(|entry| entry.overview)
                .ok_or_else(|| error.to_string())
        }
    }
}

/// Cached PoE 2 exalted/chaos per divine rates for `league`, without touching the network.
fn cached_poe2_rates(league: &str) -> Option<Poe2Rates> {
    let in_memory = {
        let cache = ninja_cache().lock().unwrap_or_else(PoisonError::into_inner);
        let key = (league.to_owned(), String::from("Currency"));
        cache
            .get(&key)
            .map(|entry| entry.overview.rates)
            .filter(Poe2Rates::is_valid)
    };
    if in_memory.is_some() {
        return in_memory;
    }
    let now = now_unix_secs();
    disk_rates()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .poe2
        .get(league)
        .filter(|entry| {
            entry.rates.is_valid() && now.saturating_sub(entry.saved_unix) < DISK_RATE_MAX_AGE_SECS
        })
        .map(|entry| entry.rates)
}

/// Looks up a PoE 2 stackable quote in `poe.ninja`, falling back to `Currency` if a more specific
/// overview type did not list it.
fn ninja_quote_for(
    client: &pt_trade::Client,
    league: &str,
    overview_type: &str,
    item: &Item,
) -> Result<NinjaQuote, String> {
    let overview = poe2_overview_cached(client, league, overview_type)?;
    if let Some(quote) = overview.lookup(item.info.trade_tag.as_deref(), &item.info.ref_name) {
        return Ok(quote.clone());
    }
    if overview_type != "Currency" {
        let currency = poe2_overview_cached(client, league, "Currency")?;
        if let Some(quote) = currency.lookup(item.info.trade_tag.as_deref(), &item.info.ref_name) {
            return Ok(quote.clone());
        }
    }
    Err(format!("{} is not listed on poe.ninja", item.info.ref_name))
}

#[derive(Debug, Clone)]
struct CachedSearch {
    outcome: SearchOutcome,
    at: Instant,
}

type SearchCacheKey = (Game, String, String);

#[derive(Debug, Default)]
struct SearchCache {
    entries: HashMap<SearchCacheKey, CachedSearch>,
}

impl SearchCache {
    fn get(&mut self, key: &SearchCacheKey, now: Instant) -> Option<SearchOutcome> {
        let entry = self.entries.get(key)?;
        if now.saturating_duration_since(entry.at) < SEARCH_CACHE_TTL {
            Some(entry.outcome.clone())
        } else {
            self.entries.remove(key);
            None
        }
    }

    fn insert(&mut self, key: SearchCacheKey, outcome: SearchOutcome, now: Instant) {
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.at) < SEARCH_CACHE_TTL);
        if self.entries.len() >= SEARCH_CACHE_MAX
            && !self.entries.contains_key(&key)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, CachedSearch { outcome, at: now });
    }
}

fn search_cache() -> &'static Mutex<SearchCache> {
    static SEARCH_CACHE: OnceLock<Mutex<SearchCache>> = OnceLock::new();
    SEARCH_CACHE.get_or_init(|| Mutex::new(SearchCache::default()))
}

/// Market conversion rate for pooling mixed listing currencies into one median.
#[derive(Debug, Clone, Copy)]
enum MarketRate {
    Poe1(f64),
    Poe2(Poe2Rates),
}

/// The panel's colour scale: the dark surface the game shows through, three text levels and the
/// violet accent. The four text levels are the whole hierarchy — a value is either the answer, a
/// supporting fact, a label, or a highlight.
const BG: Color = Color::from_rgb(0.055, 0.063, 0.078);
const CARD: Color = Color::from_rgb(0.086, 0.098, 0.122);
const CARD_HOVER: Color = Color::from_rgb(0.114, 0.129, 0.161);
const BORDER: Color = Color::from_rgb(0.18, 0.20, 0.25);
const TEXT: Color = Color::from_rgb(0.91, 0.93, 0.96);
const MUTED: Color = Color::from_rgb(0.66, 0.70, 0.77);
/// Also used for disabled labels: still above 4.5:1 on [`BG`], so a dimmed control stays readable.
const DIM: Color = Color::from_rgb(0.54, 0.58, 0.66);
const ACCENT: Color = Color::from_rgb(0.68, 0.55, 0.99);
const ACCENT_INK: Color = Color::from_rgb(0.05, 0.05, 0.08);
const ACCENT_SOFT: Color = Color::from_rgb(0.22, 0.18, 0.34);
const DANGER: Color = Color::from_rgb(0.96, 0.53, 0.53);

const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};
const MONO: Font = Font::MONOSPACE;

struct App {
    game: Game,
    config: config::Config,
    host: Option<Arc<Mutex<Host>>>,
    /// X display the hotkey listener watches. It is primed from `$DISPLAY`/the X sockets at start,
    /// before the game is found, because raw XInput2 events do not need the game window: waiting
    /// for it would silence the hotkey until the player pressed "Reconnect".
    display: Option<String>,
    connection_error: Option<String>,
    /// Failure returned when spawning or running the global hotkey listener (P2-3).
    hotkey_error: Option<String>,
    captured: Option<CapturedItem>,
    /// The captured text after `pt-item` read it. The error is kept rather than dropped so the
    /// panel can say what went wrong with the text it just got.
    parsed: Option<Result<Item, String>>,
    /// The trade site client. Cloning it shares the connection pool with the worker threads.
    client: pt_trade::Client,
    /// The search filters: the item's numbers, its printed modifier lines and the pseudo totals.
    filters: Vec<FilterRow>,
    /// The pseudo totals the rows were built from: their ids and the lines each one sums.
    pseudo: Vec<PseudoChoice>,
    /// Whether the filter editor is expanded. It starts collapsed, showing only active chips.
    filters_open: bool,
    /// Counts bound edits so a debounce timer for an older edit cannot start a search.
    filter_revision: u64,
    trade: TradeState,
    /// A search is in flight. The last answer stays on screen while it runs.
    searching: bool,
    /// The words the panel draws with; it follows the client language unless `PT_LANG` pins it.
    lang: Lang,
    /// `PT_LANG` was set, so a capture must not switch the panel's language.
    lang_forced: bool,
    /// Counts captures so a search that finishes late cannot overwrite a newer one.
    search: u64,
    /// Cancels the in-flight trade worker before it consumes a rate-limit slot when a newer search
    /// supersedes it (P1-3).
    active_cancel: Option<CancelToken>,
    /// PoE 2 filter toggle: `securable` (instant buyout only) vs `available` (instant + online).
    instant_buyout: bool,
    /// Optional listing freshness cap (`trade_filters.filters.indexed`).
    listing_age: ListingAge,
    /// Trigger keysym remembered when a capture is deferred until `Host::connect` completes.
    pending_trigger_keysym: Option<u32>,
    /// Why the last capture failed, if it did. Shown above the price until the next capture.
    capture_error: Option<String>,
    /// A short confirmation ("item text copied") for the footer.
    notice: Option<String>,
    notice_is_error: bool,
    /// The notice is the trade site's rate limit, so it goes away once the search lands.
    notice_is_wait: bool,
    busy: bool,
    /// A `Host::connect` is in flight.
    connecting: bool,
    /// A capture was asked for before the host was ready; it runs once the connection lands.
    capture_when_connected: bool,
    /// The active layer surface id while the panel is open, or `None` when hidden/destroyed (P1-6).
    window_id: Option<iced::window::Id>,
    /// Logical height the surface is currently sized to.
    panel_height: i32,
    /// Anchor requested for the panel (computed from `config.panel.anchor` and pointer side).
    active_anchor: Anchor,
    /// Anchor currently applied to the open layer surface.
    applied_anchor: Anchor,
    /// Whether this is the overlay (`true`) and not a `--preview` workbench. A preview runs next to
    /// the real overlay and must not fight it over the game or the hotkey.
    live: bool,
    /// Whether to open the panel once the in-flight hotkey capture returns (avoids racing a new
    /// Wayland `OnDemand` surface against XTest `Ctrl+C` while hidden).
    reveal_after_capture: bool,
    /// A check of the game window is already in flight.
    probing: bool,
}

/// What a filter row edits: a printed modifier line, a total the site computes from several lines,
/// or one of the item's own numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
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
struct FilterRow {
    kind: RowKind,
    label: String,
    /// Whether the trade site can search this row at all.
    searchable: bool,
    include: bool,
    /// Whether the row carries a number, and so gets the two value fields.
    ranged: bool,
    /// The bounds in the units the game prints, as the text of the two inputs.
    min: String,
    max: String,
}

/// What the panel knows about the trade search for the item it parsed.
///
/// `Ready` is deliberately not replaced by a `Searching` state: a refresh keeps the old answer on
/// screen (with a loading badge on the price) instead of blanking the panel.
#[derive(Debug, Clone)]
enum TradeState {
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
enum Message {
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
    /// Whether the connected host still sees the game window.
    HostChecked(bool),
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
    Hotkey(Combo),
    /// Sent by the tray icon's left click.
    TogglePanel,
    ShowPanel,
    HidePanel,
    Quit,
}

impl App {
    fn boot(
        preview: Option<Preview>,
        config: config::Config,
        config_warnings: Vec<String>,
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
        let initial_anchor = config.panel.anchor_for(None, Anchor::Top | Anchor::Left);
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
            pending_trigger_keysym: None,
            capture_error: None,
            notice,
            notice_is_error,
            notice_is_wait: false,
            busy: false,
            connecting: false,
            capture_when_connected: false,
            window_id: None,
            panel_height: PANEL_HEIGHT,
            active_anchor: initial_anchor,
            applied_anchor: initial_anchor,
            live: preview.is_none(),
            reveal_after_capture: false,
            probing: false,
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
        } else {
            tasks.push(app.connect());
        }
        tasks.push(app.show());
        (app, Task::batch(tasks))
    }

    fn is_visible(&self) -> bool {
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
        let keys = iced::keyboard::listen().filter_map(|event| {
            let iced::keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
                return None;
            };
            match key.as_ref() {
                iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                    Some(Message::HidePanel)
                }
                iced::keyboard::Key::Character("q" | "Q") if modifiers.command() => {
                    Some(Message::Quit)
                }
                _ => None,
            }
        });

        let hotkeys = match &self.display {
            Some(display) => {
                Subscription::run_with((display.clone(), self.config.hotkey), hotkey_stream)
            }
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

        Subscription::batch([
            tray::subscription(),
            keys,
            hotkeys,
            watchdog,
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

    fn start_capture(&mut self, trigger_keysym: Option<u32>) -> Task<Message> {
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
        Task::perform(capture(host, options, ui_lang), Message::Captured)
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
                self.active_anchor = config.panel.anchor_for(None, self.active_anchor);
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
            Message::Refresh => self.start_search_with(true),
            Message::Capture => self.start_capture(None),
            Message::FilterToggled(index, include) => {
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
                // Applying by hand makes any pending debounce redundant.
                self.filter_revision += 1;
                self.start_search()
            }
            Message::LoosenFilters => {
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
                self.filters_open = !self.filters_open;
                Task::none()
            }
            Message::ToggleInstantBuyout => {
                self.instant_buyout = !self.instant_buyout;
                self.start_search()
            }
            Message::CycleListingAge => {
                self.listing_age = self.listing_age.next_preset();
                self.start_search()
            }
            Message::Hotkey(combo) => {
                tracing::info!(?combo, "hotkey triggered a capture");
                // Defer opening the panel until capture completes when hidden so mapping a new
                // `OnDemand` overlay surface cannot race with XTest `Ctrl+C` or jump corners after
                // `pointer_side` arrives.
                if !self.is_visible() {
                    self.reveal_after_capture = true;
                }
                self.start_capture(Some(combo.keysym))
            }
            Message::CopyCaptured => {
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
                            self.game = host_game_to_data(kind);
                        }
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
                        return self.start_capture(trigger);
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
                        let game = host_game_to_data(captured.item.game);
                        let game_changed = self.game != game;
                        self.game = game;
                        self.active_anchor = self
                            .config
                            .panel
                            .anchor_for(captured.item.pointer_side, self.active_anchor);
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
            Message::HostChecked(alive) => {
                self.probing = false;
                if alive {
                    return Task::none();
                }
                // The game was restarted (or XWayland came back): drop the stale connection and
                // wait for the next tick to find the new window.
                tracing::info!("the game window is gone; waiting for it");
                self.host = None;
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
                let url = match &self.trade {
                    TradeState::Matched { url, .. } => Some(url.as_str()),
                    TradeState::Ready(outcome) => Some(outcome.url.as_str()),
                    TradeState::Bulk(outcome) => Some(outcome.url.as_str()),
                    TradeState::Ninja(quote) => Some(quote.url.as_str()),
                    _ => None,
                };
                if let Some(url) = url {
                    self.notice = Some(
                        match std::process::Command::new("xdg-open").arg(url).spawn() {
                            Ok(_) => self.lang.text("pt.opened"),
                            Err(error) => self.lang.f1("pt.open_failed", error),
                        },
                    );
                    self.notice_is_error = false;
                }
                Task::none()
            }
            Message::TogglePanel => {
                if self.is_visible() {
                    self.hide()
                } else {
                    self.show()
                }
            }
            Message::ShowPanel => self.show(),
            Message::HidePanel => self.hide(),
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

    fn view(&self, _window: iced::window::Id) -> Element<'_, Message> {
        if !self.is_visible() {
            return container(column![]).into();
        }

        let mut content = column![self.title_view()];

        if let Some(error) = &self.hotkey_error {
            content = content.push(
                text(self.lang.f2("pt.hotkey_error", self.config.hotkey, error))
                    .size(10)
                    .color(DANGER)
                    .wrapping(Wrapping::Word),
            );
        }

        if let Some(error) = &self.capture_error {
            content = content.push(
                text(error.clone())
                    .size(10)
                    .color(DANGER)
                    .wrapping(Wrapping::Word),
            );
        }

        if self.parsed.as_ref().is_some_and(Result::is_ok) {
            content = content.push(self.price_view());
            if let Some(listings) = self.listings_view() {
                content = content.push(listings);
            }
            if !self.filters.is_empty() {
                content = content.push(self.filters_view());
            }
        } else {
            content = content.push(self.empty_view());
        }

        content = content.push(self.actions_view());

        if let Some(notice) = &self.notice {
            content = content.push(
                text(notice.clone())
                    .size(10)
                    .color(if self.notice_is_error { DANGER } else { MUTED })
                    .wrapping(Wrapping::Word),
            );
        }

        content = content.push(
            text(self.lang.f1("pt.hint", self.config.hotkey))
                .size(10)
                .color(DIM),
        );

        container(content.spacing(SPACING as f32))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(PADDING as u16)
            .style(panel_style)
            .into()
    }

    fn style(&self, _theme: &iced::Theme) -> iced::theme::Style {
        // The surface itself stays transparent: the rounded panel below is the only thing painted,
        // so the game shows through its corners.
        iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: TEXT,
        }
    }

    /// Opens a fresh layer surface for the panel on the configured output and anchor (P1-6).
    fn show(&mut self) -> Task<Message> {
        if self.window_id.is_some() {
            return Task::none();
        }
        let height = self.content_height().clamp(220, 1000);
        self.panel_height = height;
        self.applied_anchor = self.active_anchor;
        let settings = panel_shell_settings(
            height,
            self.active_anchor,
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

    /// Sizes and anchors the open layer surface to what the panel is showing.
    fn relayout(&mut self) -> Task<Message> {
        let height = self.content_height().clamp(220, 1000);
        let Some(id) = self.window_id else {
            self.panel_height = height;
            return Task::none();
        };
        if height == self.panel_height && self.active_anchor == self.applied_anchor {
            return Task::none();
        }
        self.panel_height = height;
        self.applied_anchor = self.active_anchor;
        Task::done(Message::LayoutChange {
            id,
            anchor: self.active_anchor,
            size: LayerSize::px(PANEL_WIDTH as u32, height as u32),
        })
    }

    fn content_height(&self) -> i32 {
        let mut height = PADDING * 2;
        height += self.title_height();

        if self.hotkey_error.is_some() {
            height += SPACING + 16;
        }
        if self.capture_error.is_some() {
            height += SPACING + 16;
        }

        if self.parsed.as_ref().is_some_and(Result::is_ok) {
            height += SPACING + PRICE_HEIGHT;
            if matches!(self.trade, TradeState::Ready(_) | TradeState::Bulk(_)) {
                height += SPACING + self.listings_height();
            }
            if !self.filters.is_empty() {
                height += SPACING + self.filters_height();
            }
        } else {
            height += SPACING + self.empty_height();
        }

        height += SPACING + ACTIONS_HEIGHT;
        if self.notice.is_some() {
            height += SPACING + 16;
        }
        // The hint line, plus a few pixels so a rounding error never clips the last row.
        height += SPACING + 15 + 8;
        height
    }

    fn title_height(&self) -> i32 {
        let name = match &self.parsed {
            Some(Ok(item)) => item.name.clone(),
            Some(Err(_)) => self.lang.text("pt.unreadable"),
            None => self.lang.text("pt.no_item"),
        };
        // Roughly 44 characters fit on one line of the 17px title inside the content column.
        let lines = name.chars().count().div_ceil(44).clamp(1, 3) as i32;
        lines * 22 + 3 + 15
    }

    fn listings_height(&self) -> i32 {
        match &self.trade {
            TradeState::Ready(outcome) => {
                if outcome.listings.is_empty() {
                    // The header, two lines of explanation and the widen button.
                    return 15 + 6 + 67;
                }
                let rows = outcome.listings.len().min(LISTINGS_SHOWN) as i32;
                15 + 6 + rows * 24
            }
            TradeState::Bulk(outcome) => {
                if outcome.offers.is_empty() {
                    // The header and two lines of explanation.
                    return 15 + 6 + 39;
                }
                // Each bucket is a label and its rows; every child of the block is spaced by 6.
                let mut height = 15;
                for offer in &outcome.offers {
                    height += 6 + 15 + 6;
                    height += offer.listings.len().min(BULK_LISTINGS_SHOWN) as i32 * 24;
                }
                height
            }
            _ => 0,
        }
    }

    fn empty_height(&self) -> i32 {
        match (&self.parsed, &self.connection_error) {
            (Some(Err(_)), _) => 24 + 24,
            (_, Some(_)) => 24 + 18 + 36,
            _ => 24 + 18,
        }
    }

    fn filters_height(&self) -> i32 {
        let header = 20;
        if self.filters_open {
            header + 6 + self.filters_scroll_height() as i32 + 4
        } else {
            header + 6 + self.chips_height()
        }
    }

    /// Height of the expanded editor: one bounded scroll, so a rare with ten mods cannot push the
    /// panel past the screen.
    fn filters_scroll_height(&self) -> f32 {
        let mut height = 0.0;
        for (index, row) in self.filters.iter().enumerate() {
            if index > 0 {
                height += 4.0;
            }
            height += filter_row_height(row);
        }
        height.min(FILTER_SCROLL_HEIGHT)
    }

    fn chips_height(&self) -> i32 {
        let active: Vec<&FilterRow> = self
            .filters
            .iter()
            .filter(|row| row.searchable && row.include)
            .collect();
        if active.is_empty() {
            return 15;
        }

        let mut lines = 1;
        let mut line_width = 0.0;
        for row in active {
            let width = chip_text(row, &self.lang).chars().count() as f32 * 6.1 + 18.0;
            if line_width > 0.0 && line_width + width > CONTENT_WIDTH {
                lines += 1;
                line_width = 0.0;
            }
            line_width += width + 6.0;
        }
        lines * 24
    }

    fn title_view(&self) -> Element<'_, Message> {
        let (name, subtitle) = match &self.parsed {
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
        };

        row![
            column![
                text(name)
                    .size(17)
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
            .spacing(3)
            .width(Length::Fill),
            text(format!("Poe Traderr · {}", self.game.label()))
                .size(9)
                .color(DIM),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Start)
        .into()
    }

    /// The main answer: the cheapest listing, the median and the size of the market.
    fn price_view(&self) -> Element<'_, Message> {
        let inner: Element<'_, Message> = match &self.trade {
            TradeState::Idle if self.searching => row![
                text("●").size(8).color(ACCENT),
                text(self.lang.text("pt.searching")).size(12).color(MUTED),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into(),
            TradeState::Matched { total, .. } => row![
                text("●").size(8).color(ACCENT),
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
                    text(self.lang.text("pt.search_failed"))
                        .size(12)
                        .font(SEMIBOLD)
                        .color(DANGER),
                    space().width(Length::Fill),
                    button(text(self.lang.text("Retry")).size(11).color(TEXT))
                        .padding([4, 10])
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
                let preferred = outcome.preferred();
                let cheapest = preferred.and_then(|offer| offer.listings.first());
                let item = self.item_name().unwrap_or("item");
                // The same stackable is quoted in both currencies; the second best rate is the
                // more useful line under the headline than a median skewed by joke offers.
                let other = outcome
                    .offers
                    .iter()
                    .skip(1)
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
                let (headline, secondary) = if quote.divine >= 1.0 {
                    (
                        format!("{} divine", rate_text(quote.divine)),
                        format!(
                            "~{} exalted · ~{} chaos",
                            rate_text(quote.exalted),
                            rate_text(quote.chaos)
                        ),
                    )
                } else {
                    (
                        format!("{} exalted", rate_text(quote.exalted)),
                        format!(
                            "~{} divine · ~{} chaos",
                            rate_text(quote.divine),
                            rate_text(quote.chaos)
                        ),
                    )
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
                let cheapest = outcome.listings.iter().find_map(|listing| listing.price());
                let rate = match self.game {
                    Game::Poe1 => cached_divine_rate(&outcome.league).map(MarketRate::Poe1),
                    Game::Poe2 => cached_poe2_rates(&outcome.league).map(MarketRate::Poe2),
                };
                let median = median_with_sellers_text(&self.lang, outcome, rate);

                column![
                    row![
                        text(cheapest.unwrap_or_else(|| self.lang.text("pt.no_price")))
                            .size(30)
                            .font(MONO)
                            .color(TEXT),
                        space().width(Length::Fill),
                        self.loading_badge(),
                    ]
                    .align_y(iced::Alignment::Center),
                    text(median).size(11).color(MUTED),
                    text(self.lang.count_with(
                        "pt.listings",
                        outcome.total as u64,
                        &outcome.league,
                    ))
                    .size(10)
                    .color(DIM)
                    .wrapping(Wrapping::Word),
                ]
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
                text("●").size(7).color(ACCENT),
                text(self.lang.text("pt.updating")).size(9).color(DIM),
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

        let mut block = column![text(self.lang.text("pt.cheapest")).size(10).color(DIM)].spacing(6);
        if outcome.listings.is_empty() {
            block = block.push(
                column![
                    text(self.lang.text("pt.nothing_matches"))
                        .size(12)
                        .color(MUTED),
                    text(self.lang.text("pt.widen_hint")).size(10).color(DIM),
                    button(text(self.lang.text("pt.widen")))
                        .padding([5, 10])
                        .style(button_secondary)
                        .on_press(Message::LoosenFilters),
                ]
                .spacing(6),
            );
        } else {
            for listing in outcome.listings.iter().take(LISTINGS_SHOWN) {
                block = block.push(
                    row![
                        text(listing.price().unwrap_or_else(|| String::from("—")))
                            .size(12)
                            .font(MONO)
                            .color(TEXT)
                            .width(Length::Fixed(150.0)),
                        text(self.lang.age(listing.age_seconds()))
                            .size(10)
                            .color(age_color(listing.age_seconds())),
                        space().width(Length::Fill),
                    ]
                    .align_y(iced::Alignment::Center)
                    .height(Length::Fixed(24.0)),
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
                        .height(Length::Fixed(24.0)),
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
                text(if open { "▾" } else { "▸" }).size(10).color(DIM),
                text(self.lang.text("pt.filters"))
                    .size(11)
                    .color(if open { TEXT } else { MUTED }),
                text(self.lang.f1("pt.active", active))
                    .size(10)
                    .color(ACCENT),
                space().width(Length::Fill),
                text(
                    self.lang
                        .text(if open { "widget.hide" } else { "widget.edit" })
                )
                .size(10)
                .color(DIM),
            ]
            .spacing(8)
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
        let age_button = button(text(self.lang.text(age_key)).size(10).color(if age_active {
            ACCENT
        } else {
            MUTED
        }))
        .padding([2, 8])
        .style(if age_active {
            button_chip
        } else {
            button_secondary
        })
        .on_press(Message::CycleListingAge);

        let header: Element<'_, Message> = if self.game == Game::Poe2 {
            let buyout = button(
                text(self.lang.text("pt.instant_buyout"))
                    .size(10)
                    .color(if self.instant_buyout { ACCENT } else { MUTED }),
            )
            .padding([2, 8])
            .style(if self.instant_buyout {
                button_chip
            } else {
                button_secondary
            })
            .on_press(Message::ToggleInstantBuyout);
            row![toggle, age_button, buyout]
                .spacing(6)
                .align_y(iced::Alignment::Center)
                .into()
        } else {
            row![toggle, age_button]
                .spacing(6)
                .align_y(iced::Alignment::Center)
                .into()
        };

        let body: Element<'_, Message> = if open {
            let mut rows = column![].spacing(4);
            for (index, row) in self.filters.iter().enumerate() {
                rows = rows.push(filter_row(index, row, &self.lang));
            }
            scrollable(rows)
                .height(Length::Fixed(self.filters_scroll_height()))
                .into()
        } else {
            let chips: Vec<Element<'_, Message>> = self
                .filters
                .iter()
                .filter(|row| row.searchable && row.include)
                .map(|row| {
                    button(
                        text(chip_text(row, &self.lang))
                            .size(10)
                            .font(MONO)
                            .color(ACCENT),
                    )
                    .padding([3, 8])
                    .style(button_chip)
                    .on_press(Message::ToggleFilters)
                    .into()
                })
                .collect();

            if chips.is_empty() {
                text(self.lang.text("pt.no_filters"))
                    .size(10)
                    .color(DIM)
                    .into()
            } else {
                Row::with_children(chips).spacing(6).wrap().into()
            }
        };

        column![header, body].spacing(6).into()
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

        row![
            button(
                text(if self.busy {
                    self.lang.text("pt.capturing")
                } else {
                    self.lang.f1("pt.capture", self.config.hotkey)
                })
                .size(12)
            )
            .padding([8, 16])
            .style(button_primary)
            .on_press_maybe(can_capture.then_some(Message::Capture)),
            button(text(self.lang.text("Refresh")))
                .padding([7, 12])
                .style(button_secondary)
                .on_press_maybe(can_search.then_some(Message::Refresh)),
            button(text(self.lang.text("pt.open_browser")))
                .padding([7, 12])
                .style(button_secondary)
                .on_press_maybe(can_open.then_some(Message::OpenSearch)),
            space().width(Length::Fill),
            button(text(self.lang.text("pt.copy_text")))
                .padding([7, 12])
                .style(button_secondary)
                .on_press_maybe(self.captured.as_ref().map(|_| Message::CopyCaptured)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .into()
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
                    button(text(self.lang.text("pt.try_again")))
                        .padding([5, 10])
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

/// Streams the periodic connection check into the application.
///
/// `iced::time::every` is only available for the tokio and smol executors; this build runs on the
/// plain thread pool, so the timer is an `async_io::Timer`, the same way the bound debounce works.
fn watchdog_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(
        4,
        |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            loop {
                async_io::Timer::after(Duration::from_secs(WATCHDOG_SECS)).await;
                if output.send(Message::Watchdog).await.is_err() {
                    break;
                }
            }
        },
    )
}

/// Streams global hotkey presses into the application.
///
/// The signature is dictated by `Subscription::run_with`, which hands the stream builder a reference to
/// the key it was registered with.
fn hotkey_stream(key: &(String, Combo)) -> impl iced::futures::Stream<Item = Message> + use<> {
    let (x_display, combo) = key.clone();
    tracing::info!(%x_display, %combo, "starting the hotkey listener");
    iced::stream::channel(
        16,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            let combos = [combo];
            std::thread::spawn(move || match Hotkeys::spawn(&x_display, &combos) {
                Ok(hotkeys) => {
                    let _ = output.try_send(Message::HotkeyReady);
                    for combo in hotkeys.into_receiver() {
                        if output.try_send(Message::Hotkey(combo)).is_err() {
                            return;
                        }
                    }
                    let _ = output.try_send(Message::HotkeyError(String::from(
                        "hotkey listener stopped",
                    )));
                }
                Err(error) => {
                    tracing::error!(%error, %combo, "global hotkeys are unavailable");
                    let _ = output.try_send(Message::HotkeyError(error.to_string()));
                }
            });
            // The listener lives in its own thread; this stream only forwards its events.
            std::future::pending::<()>().await;
        },
    )
}

/// Waits out a bound edit before the search runs.
///
/// iced runs `Task::perform` on a plain futures thread pool with no tokio reactor, so
/// `tokio::time::sleep` would panic there and the timer would never fire; `async_io::Timer` works
/// on any executor.
async fn debounce() {
    async_io::Timer::after(Duration::from_millis(DEBOUNCE_MS)).await;
}

fn lock(host: &Arc<Mutex<Host>>) -> MutexGuard<'_, Host> {
    host.lock().unwrap_or_else(PoisonError::into_inner)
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
            Some(tier) => format!("[T{tier}] {}", stat.display()),
            None => stat.display(),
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

/// An empty field means "no bound"; anything else has to be a number.
fn bound(text: &str, label: &str, lang: &Lang) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<f64>()
        .map(Some)
        .map_err(|_| lang.f2("pt.not_a_number", format!("{text:?}"), label))
}

fn bound_text(value: Option<f64>) -> String {
    value.map(|value| format!("{value}")).unwrap_or_default()
}

/// 20 % further from zero: a lower minimum admits weaker copies, and a negative one has to move
/// towards minus infinity to do the same. Rounded to two decimals so 100 becomes 80, not
/// 79.99999999999999.
fn loosened(min: f64) -> f64 {
    ((min - 0.2 * min.abs()) * 100.0).round() / 100.0
}

/// One filter line. A long stat name gets its own line so the bounds never squeeze the text or fall
/// outside the panel; a short one keeps the bounds next to it to save vertical space.
fn filter_row<'a>(index: usize, row: &'a FilterRow, lang: &'a Lang) -> Element<'a, Message> {
    let marker: Element<'_, Message> = if row.searchable {
        checkbox(row.include)
            .size(15)
            .style(checkbox_style)
            .on_toggle(move |include| Message::FilterToggled(index, include))
            .into()
    } else {
        container(text("·").size(12).color(DIM))
            .width(Length::Fixed(15.0))
            .center_x(Length::Fixed(15.0))
            .into()
    };

    let label = || {
        text(row.label.clone())
            .size(11)
            .font(MONO)
            .color(if row.searchable && row.include {
                TEXT
            } else {
                DIM
            })
            .wrapping(Wrapping::Word)
            .width(Length::Fill)
    };

    if !row.searchable {
        // The line is shown so the item is complete, but the site has no id for it; saying so is
        // better than an empty row that looks broken.
        return row![
            marker,
            label(),
            space().width(Length::Fill),
            text(lang.text("pt.not_searchable")).size(9).color(DIM),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .into();
    }

    if !row.ranged {
        // No roll to widen: the checkbox is the only control the line needs.
        return row![marker, label()]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into();
    }

    let valid_min = bound(&row.min, &row.label, lang).is_ok();
    let valid_max = bound(&row.max, &row.label, lang).is_ok();
    let bounds = || {
        row![
            text(lang.text("min")).size(9).color(DIM),
            text_input("", &row.min)
                .size(11)
                .padding([4, 6])
                .width(Length::Fixed(66.0))
                .style(input_style(valid_min))
                .on_input(move |text| Message::BoundChanged(index, false, text))
                .on_submit(Message::ApplyFilters),
            text(lang.text("max")).size(9).color(DIM),
            text_input("", &row.max)
                .size(11)
                .padding([4, 6])
                .width(Length::Fixed(66.0))
                .style(input_style(valid_max))
                .on_input(move |text| Message::BoundChanged(index, true, text))
                .on_submit(Message::ApplyFilters),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center)
    };

    if row_inline(row) {
        row![marker, label(), bounds()]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into()
    } else {
        column![
            row![marker, label()]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            row![space().width(Length::Fixed(21.0)), bounds()],
        ]
        .spacing(3)
        .into()
    }
}

/// Whether a row's label and bounds fit on one line of the expanded editor.
fn row_inline(row: &FilterRow) -> bool {
    row.label.chars().count() <= 34
}

fn filter_row_height(row: &FilterRow) -> f32 {
    if !(row.searchable && row.ranged) {
        18.0
    } else if row_inline(row) {
        26.0
    } else {
        48.0
    }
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

/// A printed modifier starts with its own roll ("+35% to Fire Resistance"); the chip already shows
/// the bound, so the roll and the filler words in front of the name are dropped.
fn stat_name(printed: &str) -> String {
    let name = printed.trim_start_matches(|c: char| {
        c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | '%' | ' ')
    });
    let name = ["increased ", "reduced ", "more ", "less "]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    let name = name.trim_start_matches("to ").trim();
    if name.is_empty() {
        return printed.to_owned();
    }
    sentence_case(name)
}

/// `energy shield` -> `Energy shield`: the property labels are written lowercase so they read as a
/// value ("armour 420"), but a row label starts a line.
fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Trims a label to `limit` characters, with an ellipsis when it had to cut.
fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// `1` instead of `1.00`, and `42.5` instead of `42.50`: prices are read at a glance, so only
/// meaningful decimals are shown.
/// The median line under the cheapest price.
///
/// With today's rate, chaos and divine listings pool into one number, which is what makes a thin
/// market readable. The number is quoted in chaos so items priced in different currencies can be
/// compared, and a divine equivalent is added once it reaches one divine, because "2 divine" reads
/// better than "360 chaos".
fn median_with_sellers_text(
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

fn median_text(lang: &Lang, outcome: &SearchOutcome, rate: Option<MarketRate>) -> String {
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
fn rate_text(rate: f64) -> String {
    let decimals = if rate >= 1.0 { 2 } else { 4 };
    let text = format!("{rate:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn amount_text(amount: f64) -> String {
    if (amount - amount.round()).abs() < 0.005 {
        return format!("{amount:.0}");
    }
    let text = format!("{amount:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Fresh listings are bright, a day-old one is muted, an old one is dim: the panel answers "can I
/// still buy this" as much as "what does it cost".
fn age_color(age: Option<i64>) -> Color {
    match age {
        Some(seconds) if seconds < 3_600 => TEXT,
        Some(seconds) if seconds < 86_400 => MUTED,
        _ => DIM,
    }
}

fn panel_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(BG.into()),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

fn card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(CARD.into()),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    }
}

fn button_primary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Hovered => (ACCENT, ACCENT_INK),
        button::Status::Pressed => (Color::from_rgb(0.58, 0.45, 0.90), ACCENT_INK),
        button::Status::Disabled => (CARD, DIM),
        button::Status::Active => (ACCENT, ACCENT_INK),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: background,
            width: 0.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

fn button_secondary(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, text_color, border) = match status {
        button::Status::Hovered => (CARD_HOVER, TEXT, MUTED),
        button::Status::Pressed => (CARD, TEXT, ACCENT),
        button::Status::Disabled => (Color::TRANSPARENT, DIM, BORDER),
        button::Status::Active => (Color::TRANSPARENT, MUTED, BORDER),
    };
    button::Style {
        background: Some(background.into()),
        text_color,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// A button that is only a clickable line or chip; the colours live on its child text.
fn button_plain(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered => CARD,
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(background.into()),
        text_color: TEXT,
        border: Border::default(),
        ..button::Style::default()
    }
}

fn button_chip(_theme: &iced::Theme, status: button::Status) -> button::Style {
    let (background, border) = match status {
        button::Status::Hovered => (ACCENT_SOFT, ACCENT),
        _ => (
            Color::from_rgb(0.13, 0.12, 0.19),
            Color::from_rgb(0.30, 0.26, 0.44),
        ),
    };
    button::Style {
        background: Some(background.into()),
        text_color: ACCENT,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

fn checkbox_style(_theme: &iced::Theme, status: checkbox::Status) -> checkbox::Style {
    let (is_checked, is_hovered, is_disabled) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true, false),
        checkbox::Status::Disabled { is_checked } => (is_checked, false, true),
    };

    checkbox::Style {
        background: if is_checked {
            ACCENT.into()
        } else {
            Color::TRANSPARENT.into()
        },
        icon_color: ACCENT_INK,
        border: Border {
            color: match (is_checked, is_hovered, is_disabled) {
                (true, _, _) => ACCENT,
                (_, _, true) => BORDER,
                (_, true, _) => MUTED,
                _ => DIM,
            },
            width: 1.0,
            radius: 3.0.into(),
        },
        text_color: Some(if is_disabled { DIM } else { MUTED }),
    }
}

/// A min/max field; `valid` is false when the text is not a number, which turns the border red
/// instead of silently searching something else.
fn input_style(valid: bool) -> impl Fn(&iced::Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let border = if !valid {
            DANGER
        } else {
            match status {
                text_input::Status::Focused { .. } => ACCENT,
                text_input::Status::Hovered => MUTED,
                _ => BORDER,
            }
        };

        text_input::Style {
            background: Color::from_rgb(0.035, 0.040, 0.050).into(),
            border: Border {
                color: border,
                width: 1.0,
                radius: 4.0.into(),
            },
            icon: MUTED,
            placeholder: DIM,
            value: TEXT,
            selection: ACCENT_SOFT,
        }
    }
}

/// Finds the game on a worker thread.
async fn connect_host() -> Result<Arc<Host>, String> {
    run_blocking(|| {
        Host::connect(GAME_TITLE)
            .map(Arc::new)
            .map_err(|error| error.to_string())
    })
    .await
    .and_then(|result| result)
}

/// Hands the captured text back to the clipboard on a worker thread.
async fn copy_text(host: Arc<Mutex<Host>>, text: String) {
    let _ = run_blocking(move || lock(&host).write_clipboard(text)).await;
}

/// Runs the whole capture off the UI thread: the clipboard round trip and the parse.
///
/// The parse needs the game data, which may have to be read from disk the first time the client
/// speaks a new language; that is I/O the UI thread must not do.
async fn capture(
    host: Arc<Mutex<Host>>,
    options: CaptureOptions,
    ui_lang: Lang,
) -> Result<CaptureResult, String> {
    run_blocking(move || {
        let started = Instant::now();
        let item = lock(&host).capture_item_text(&options).map_err(|error| {
            tracing::warn!(
                capture_ms = started.elapsed().as_millis() as u64,
                %error,
                "item capture failed"
            );
            error.to_string()
        })?;
        let capture_ms = started.elapsed().as_millis() as u64;
        let game = host_game_to_data(item.game);
        tracing::info!(
            capture_ms,
            game = %game.label(),
            language = item.language,
            "item captured"
        );
        let parsed = if pt_data::is_supported_language(item.language) {
            parse_item_caught(game, &item.text, item.language)
        } else {
            Err(unsupported_language_error(item.language, Some(&ui_lang)))
        };
        Ok(CaptureResult { item, parsed })
    })
    .await
    .and_then(|result| result)
}

/// Parses captured text, turning a parser panic into an error.
///
/// The parser reads a string that came from the outside world, so it must not panic (and its tests
/// cover that). `catch_unwind` is the cheap second line: a panic here kills the whole overlay,
/// while an error only shows as "could not parse" in the panel.
fn parse_item_caught(game: Game, text: &str, lang: &str) -> Result<Item, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        parse_item(game, text, lang)
    }))
    .unwrap_or_else(|_| Err(String::from("the item text could not be parsed")))
}

/// Says whether the connected host still sees the game window, off the UI thread.
async fn host_alive(host: Arc<Mutex<Host>>) -> bool {
    run_blocking(move || lock(&host).game().is_ok())
        .await
        .unwrap_or(false)
}

/// Runs the whole price check off the UI thread: league, query body, search and first page.
async fn warm_caches(client: pt_trade::Client, game: Game, league_override: Option<String>) {
    let _ = run_blocking(move || {
        let Ok(league) = search_league(&client, game, league_override.as_deref()) else {
            return;
        };
        if game == Game::Poe2 {
            let _ = poe2_overview_cached(&client, &league, "Currency");
        }
    })
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn price_check(
    client: pt_trade::Client,
    item: Item,
    choices: Vec<StatChoice>,
    properties: Vec<PropertyChoice>,
    pseudo: Vec<PseudoChoice>,
    options: QueryOptions,
    league_override: Option<String>,
    bypass_cache: bool,
    cancel: CancelToken,
    lang: Lang,
    mut on_search: impl FnMut(pt_trade::SearchProgress) + Send + 'static,
    mut notice: impl FnMut(pt_trade::Notice) + Send + 'static,
) -> Result<SearchOutcome, String> {
    run_blocking(move || {
        let game = item.game;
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
        let outcome = client
            .price_check_progressive(
                game,
                &league,
                &request,
                &cancel,
                &mut on_search,
                &mut notice,
            )
            .map_err(|error| error_text(&error, &lang))?;
        if let Some(key) = cache_key {
            search_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, outcome.clone(), Instant::now());
        }
        Ok(outcome)
    })
    .await
    .and_then(|result| result)
}

/// Runs the bulk exchange off the UI thread, with the same league and notice handling as a search.
async fn bulk_check(
    client: pt_trade::Client,
    request: pt_trade::ExchangeRequest,
    league_override: Option<String>,
    cancel: CancelToken,
    lang: Lang,
    mut notice: impl FnMut(pt_trade::Notice) + Send + 'static,
) -> Result<BulkOutcome, String> {
    run_blocking(move || {
        let league = search_league(&client, Game::Poe1, league_override.as_deref())?;
        client
            .exchange_cancellable(&league, &request, &cancel, &mut notice)
            .map_err(|error| error_text(&error, &lang))
    })
    .await
    .and_then(|result| result)
}

/// Refreshes the divine rate off the UI thread, after the answer is already on screen. A failure is
/// only logged by [`divine_rate`]: the panel has the search result and the median falls back to the
/// currency the listing is priced in.
async fn rate_check(client: pt_trade::Client, league: String) -> Option<f64> {
    run_blocking(move || divine_rate(&client, &league, &mut |_| {}))
        .await
        .ok()
        .flatten()
}

async fn poe2_rate_check(client: pt_trade::Client, league: String) -> Option<Poe2Rates> {
    run_blocking(move || {
        poe2_overview_cached(&client, &league, "Currency")
            .ok()
            .map(|overview| overview.rates)
            .filter(Poe2Rates::is_valid)
    })
    .await
    .ok()
    .flatten()
}

async fn ninja_check(
    client: pt_trade::Client,
    item: Item,
    overview_type: &'static str,
    league_override: Option<String>,
) -> Result<NinjaQuote, String> {
    run_blocking(move || {
        let league = search_league(&client, Game::Poe2, league_override.as_deref())?;
        ninja_quote_for(&client, &league, overview_type, &item)
    })
    .await
    .and_then(|result| result)
}

/// Turns a trade-site error into the sentence the price block shows. The rate limit is the one
/// answer whose wait time matters, so it is spelled out instead of being retried silently.
fn error_text(error: &pt_trade::Error, lang: &Lang) -> String {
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

async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (sender, receiver) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
        .await
        .map_err(|_| String::from("the worker thread died"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_rate_is_fresh_for_one_league_and_a_quarter_of_an_hour() {
        let now = Instant::now();
        let rate = DivineRate {
            league: String::from("Covens"),
            chaos_per_divine: 180.0,
            at: now,
        };
        assert!(rate.fresh("Covens"));
        assert!(!rate.fresh("Standard"), "another league has another price");

        let old = DivineRate {
            at: now - RATE_TTL - Duration::from_secs(1),
            ..rate
        };
        assert!(!old.fresh("Covens"));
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

    /// Regression: the debounce used to be `tokio::time::sleep`, which panics on the futures
    /// thread pool iced uses ("there is no reactor running") — a bound edit then killed a worker
    /// and never started the search. Running the real debounce on a runtime-less executor proves
    /// the replacement timer resolves there.
    #[test]
    fn the_debounce_timer_runs_without_a_runtime() {
        let started = std::time::Instant::now();
        iced::futures::executor::block_on(debounce());
        assert!(started.elapsed() >= Duration::from_millis(DEBOUNCE_MS - 10));
    }

    #[test]
    fn panel_shell_settings_use_overlay_layer_margins_and_output() {
        let settings = panel_shell_settings(
            420,
            Anchor::Top | Anchor::Right,
            OutputOption::OutputName(String::from("DP-1")),
        );
        assert_eq!(settings.layer, Layer::Overlay);
        assert_eq!(settings.anchor, Anchor::Top | Anchor::Right);
        assert_eq!(settings.size, LayerSize::px(PANEL_WIDTH as u32, 420));
        assert_eq!(
            settings.margin,
            Some(Margin {
                top: PANEL_MARGIN,
                right: PANEL_MARGIN,
                bottom: PANEL_MARGIN,
                left: PANEL_MARGIN,
            })
        );
        assert_eq!(
            settings.output_option,
            OutputOption::OutputName(String::from("DP-1"))
        );
    }

    #[test]
    fn unsupported_client_language_returns_explicit_error() {
        let Err(err) = game_data(Game::Poe2, "de") else {
            panic!("expected unsupported language error");
        };
        assert!(err.contains("de"), "unexpected error: {err}");
        assert!(
            err.contains("en, ru, ko, cmn-Hant"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn search_cache_hits_expires_and_evicts_oldest() {
        let now = Instant::now();
        let mut cache = SearchCache::default();
        let key = (Game::Poe2, String::from("Test"), String::from("q1"));
        let outcome = market(vec![priced(10.0, "exalted")]);

        cache.insert(key.clone(), outcome, now);
        assert!(cache.get(&key, now + Duration::from_secs(30)).is_some());
        assert!(cache.get(&key, now + SEARCH_CACHE_TTL).is_none());

        for i in 0..=SEARCH_CACHE_MAX {
            let k = (Game::Poe2, String::from("Test"), format!("k{i}"));
            cache.insert(k, market(Vec::new()), now + Duration::from_millis(i as u64));
        }
        assert_eq!(cache.entries.len(), SEARCH_CACHE_MAX);
        assert!(
            cache
                .get(
                    &(Game::Poe2, String::from("Test"), String::from("k0")),
                    now + Duration::from_secs(1)
                )
                .is_none()
        );
        assert!(
            cache
                .get(
                    &(
                        Game::Poe2,
                        String::from("Test"),
                        format!("k{SEARCH_CACHE_MAX}")
                    ),
                    now + Duration::from_secs(1)
                )
                .is_some()
        );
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
    fn disk_rate_cache_round_trips_and_expires_old_entries() {
        let path = std::env::temp_dir().join(format!(
            "poe-tradderr-rates-test-{}-{}.json",
            std::process::id(),
            now_unix_secs()
        ));
        let now = 1_800_000_000;
        let mut rates = DiskRates::default();
        rates.poe1.insert(
            String::from("Fresh"),
            DiskPoe1Rate {
                league: String::from("Fresh"),
                chaos_per_divine: 180.0,
                saved_unix: now - 60,
            },
        );
        rates.poe1.insert(
            String::from("Old"),
            DiskPoe1Rate {
                league: String::from("Old"),
                chaos_per_divine: 150.0,
                saved_unix: now - DISK_RATE_MAX_AGE_SECS - 1,
            },
        );
        rates.poe2.insert(
            String::from("Poe2"),
            DiskPoe2Rate {
                league: String::from("Poe2"),
                rates: Poe2Rates {
                    exalted_per_divine: 210.0,
                    chaos_per_divine: 21.0,
                },
                saved_unix: now - 120,
            },
        );

        save_disk_rates(&path, &rates);
        let loaded = load_disk_rates(&path, now);
        let _ = std::fs::remove_file(&path);

        assert_eq!(
            loaded.poe1.get("Fresh").map(|r| r.chaos_per_divine),
            Some(180.0)
        );
        assert!(!loaded.poe1.contains_key("Old"));
        assert_eq!(
            loaded.poe2.get("Poe2").map(|r| r.rates.exalted_per_divine),
            Some(210.0)
        );
    }
}
