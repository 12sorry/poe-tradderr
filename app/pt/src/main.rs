//! Native Linux overlay for Path of Exile.
//!
//! A layer-shell panel on top of the game: `Ctrl+D` (or the button) sends `Ctrl+C` to the game,
//! reads the item text it puts into the clipboard, and parses that text with `pt-item`.

mod instance;
mod logging;
mod tray;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use iced::widget::text::Wrapping;
use iced::widget::{button, checkbox, column, container, row, scrollable, space, text, text_input};
use iced::{Color, Element, Font, Length, Subscription, Task};
use iced_exwlshell::actions::RegionActionCB;
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer, LayerSize};
use iced_exwlshell::settings::LayerShellSettings;
use iced_exwlshell::to_layer_message;
use pt_data::Data;
use pt_host::hotkey::{Combo, Hotkeys};
use pt_host::{CaptureOptions, CapturedItem, Host};
use pt_item::Item;
use pt_trade::{PropertyChoice, PropertyKind, SearchOutcome, StatChoice};

const GAME_TITLE: &str = "Path of Exile";
/// The global price-check hotkey, the same `Ctrl+D` the Electron app uses by default.
///
/// `Ctrl+C` is deliberately not bound: it is the key the game itself copies an item with, and
/// binding it would make every manual copy start a price check (and re-inject its own `Ctrl+C`).
const HOTKEYS: [Combo; 1] = [Combo::CTRL_D];
/// Panel size in logical pixels; the layer surface keeps it while the panel is hidden.
const PANEL_WIDTH: i32 = 640;
const PANEL_HEIGHT: i32 = 720;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut preview = None;
    match args.first().map(String::as_str) {
        Some("--status" | "--capture-once") => return run_headless(&args),
        Some("--parse") => return run_parse(&args),
        Some("--price") => return run_price(&args),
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

    let log = logging::init();
    if let Some(path) = &log {
        tracing::info!(log = %path.display(), "poe traderr started");
    }

    application(
        move || App::boot(preview.clone()),
        App::namespace,
        App::update,
        App::view,
    )
    .theme(iced::Theme::Dracula)
    .style(App::style)
    .subscription(App::subscription)
    .layer_settings(LayerShellSettings {
        size: LayerSize::px(PANEL_WIDTH as u32, PANEL_HEIGHT as u32),
        anchor: Anchor::Top | Anchor::Left,
        layer: Layer::Overlay,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        ..LayerShellSettings::default()
    })
    .run()
    .map_err(|error| anyhow::anyhow!("{error}"))
}

/// `--preview <file> [lang]`: the panel with the item from a file, without the game.
///
/// This is the layout workbench: it shows the filters, the wrapping and the trade listings for a
/// real capture without needing the game focused, and it runs next to a normal copy.
fn preview_item(args: &[String]) -> anyhow::Result<Item> {
    let Some(path) = args.get(1) else {
        anyhow::bail!("usage: poetradderr --preview <item.txt> [lang]");
    };
    let lang = args.get(2).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    parse_item(&text, lang).map_err(anyhow::Error::msg)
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
    println!(
        "captured {} bytes, client language {}",
        captured.text.len(),
        captured.language
    );
    match parse_item(&captured.text, captured.language) {
        Ok(item) => print_item(&item),
        Err(error) => println!("parsed: {error}"),
    }
    println!("--- item text ---");
    println!("{}", captured.text);
    Ok(())
}

/// `--parse <file> [lang]`: parses item text from disk, no game and no X11 needed.
fn run_parse(args: &[String]) -> anyhow::Result<()> {
    let Some(path) = args.get(1) else {
        anyhow::bail!("usage: poetradderr --parse <item.txt> [lang]");
    };
    let lang = args.get(2).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let item = parse_item(&text, lang).map_err(anyhow::Error::msg)?;
    print_item(&item);
    Ok(())
}

/// `--price <file> [lang]`: parses item text from disk and runs a real trade search.
///
/// This is the whole price check without the overlay, which makes it the fastest way to see the
/// query the panel would send and what the trade site answers.
fn run_price(args: &[String]) -> anyhow::Result<()> {
    let Some(path) = args.get(1) else {
        anyhow::bail!("usage: poetradderr --price <item.txt> [lang]");
    };
    let lang = args.get(2).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let item = parse_item(&text, lang).map_err(anyhow::Error::msg)?;
    print_item(&item);

    let client = pt_trade::Client::new();
    let league = search_league(&client).map_err(anyhow::Error::msg)?;
    let request = pt_trade::build_query(&item, &league).map_err(anyhow::Error::msg)?;
    println!("--- query ---");
    println!("{}", request.to_pretty_json()?);

    let outcome = client
        .price_check(&league, &request)
        .map_err(anyhow::Error::msg)?;
    println!("--- {} ---", outcome.league);
    for (index, listing) in outcome.listings.iter().enumerate() {
        println!(
            "{:>2}. {:<16} {}",
            index + 1,
            listing.price().unwrap_or_else(|| String::from("no price")),
            listing.listed().unwrap_or_default(),
        );
    }
    println!("{} listings of {}", outcome.listings.len(), outcome.total);
    println!("{}", outcome.url);
    Ok(())
}

fn print_item(item: &Item) {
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

/// The game data is loaded once per client language, because the player can switch languages.
static GAME_DATA: OnceLock<Mutex<HashMap<String, Arc<Data>>>> = OnceLock::new();

/// Parses item text in the client language it was copied in.
fn parse_item(text: &str, lang: &str) -> Result<Item, String> {
    let data = game_data(lang)?;
    pt_item::parse(text, &data).map_err(|error| error.to_string())
}

fn game_data(lang: &str) -> Result<Arc<Data>, String> {
    let cache = GAME_DATA.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(data) = cache.get(lang) {
        return Ok(Arc::clone(data));
    }

    let root = data_root();
    let data = Arc::new(
        Data::load(&root, lang)
            .map_err(|error| format!("cannot load game data from {}: {error}", root.display()))?,
    );
    cache.insert(lang.to_owned(), Arc::clone(&data));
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
    dir.join("en/items.ndjson").exists()
}

/// The league every price check searches: `PT_LEAGUE` if the player set it, otherwise the current
/// challenge league, looked up once per run and then kept.
///
/// The trade site organizes listings per league and a league only changes when a new one launches,
/// so re-reading `/api/leagues` before every price check would buy nothing.
static TRADE_LEAGUE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn search_league(client: &pt_trade::Client) -> Result<String, String> {
    if let Some(league) = std::env::var_os("PT_LEAGUE") {
        let league = league.to_string_lossy().trim().to_owned();
        if !league.is_empty() {
            return Ok(league);
        }
    }

    let cache = TRADE_LEAGUE.get_or_init(|| Mutex::new(None));
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(league) = cache.as_ref() {
        return Ok(league.clone());
    }

    let league = client.default_league().map_err(|error| error.to_string())?;
    tracing::info!(%league, "price checks search this league");
    *cache = Some(league.clone());
    Ok(league)
}

/// What the panel knows about the game right now.
#[derive(Debug, Clone)]
struct GameSnapshot {
    display: String,
    title: String,
    class: Option<String>,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    focused: bool,
}

struct App {
    host: Option<Arc<Mutex<Host>>>,
    /// X display the hotkey listener watches; `None` until the game is found.
    display: Option<String>,
    connection_error: Option<String>,
    snapshot: Option<GameSnapshot>,
    captured: Option<CapturedItem>,
    /// The captured text after `pt-item` read it. The error is kept rather than dropped so the
    /// panel can say what went wrong with the text it just got.
    parsed: Option<Result<Item, String>>,
    /// The trade site client. Cloning it shares the connection pool with the worker threads.
    client: pt_trade::Client,
    /// The search filters: the item's numbers and every printed modifier line.
    filters: Vec<FilterRow>,
    /// Set when a bound was typed but not applied, so the panel can ask for a new search.
    filters_dirty: bool,
    trade: TradeState,
    /// Counts captures so a search that finishes late cannot overwrite a newer one.
    search: u64,
    status: String,
    busy: bool,
    /// Whether the panel is mapped and clickable. Hiding keeps the surface alive but makes it
    /// fully transparent and lets every click through to the game.
    visible: bool,
}

/// What a filter row edits: a printed modifier line, or one of the item's own numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Stat { modifier: usize, stat: usize },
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
#[derive(Debug, Clone)]
enum TradeState {
    /// Nothing to search yet.
    Idle,
    Searching,
    Ready(Box<SearchOutcome>),
    /// The item cannot be searched, or the site answered with an error.
    Failed(String),
}

#[to_layer_message]
#[derive(Debug, Clone)]
enum Message {
    Reconnect,
    Refresh,
    Capture,
    CopyCaptured,
    Refreshed(Result<GameSnapshot, String>),
    Captured(Outcome),
    /// A search finished; the number is the capture it belongs to.
    Searched(u64, Result<SearchOutcome, String>),
    /// Opens the search on the trade site in the player's browser.
    OpenSearch,
    /// A stat row's checkbox was toggled; the bool is the new state.
    FilterToggled(usize, bool),
    /// A value was typed into a row; the bool is `true` for the upper bound.
    BoundChanged(usize, bool, String),
    /// Runs the search again with the bounds that are in the panel.
    ApplyFilters,
    /// A global hotkey fired while the game had the focus.
    Hotkey(Combo),
    /// Sent by the tray icon's left click.
    TogglePanel,
    ShowPanel,
    HidePanel,
    Quit,
}

#[derive(Debug, Clone)]
struct Outcome {
    captured: Result<CapturedItem, String>,
    snapshot: Option<GameSnapshot>,
}

impl App {
    fn boot(preview: Option<Item>) -> (Self, Task<Message>) {
        let mut app = Self {
            host: None,
            display: None,
            connection_error: None,
            snapshot: None,
            captured: None,
            parsed: None,
            client: pt_trade::Client::new(),
            filters: Vec::new(),
            filters_dirty: false,
            trade: TradeState::Idle,
            search: 0,
            status: String::new(),
            busy: false,
            visible: true,
        };
        if let Some(item) = preview {
            app.status = format!("preview - {}", item.name);
            app.filters = filter_rows(&item);
            app.parsed = Some(Ok(item));
            app.connect();
            let search = app.start_search();
            return (app, search);
        }
        app.connect();
        (app, Task::none())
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
            Some(display) => Subscription::run_with(display.clone(), hotkey_stream),
            None => Subscription::none(),
        };

        Subscription::batch([
            tray::subscription(),
            keys,
            hotkeys,
            instance::subscription(),
        ])
    }

    fn connect(&mut self) {
        match Host::connect(GAME_TITLE) {
            Ok(mut host) => {
                let snapshot = snapshot(&mut host);
                self.status = String::from("game window found");
                self.snapshot = Some(snapshot);
                self.connection_error = None;
                self.display = Some(host.display().to_owned());
                self.host = Some(Arc::new(Mutex::new(host)));
            }
            Err(error) => {
                tracing::info!(%error, "cannot reach the game yet");
                self.connection_error = Some(error.to_string());
                self.host = None;
                self.snapshot = None;
            }
        }
    }

    /// Starts the trade search for the item the panel just parsed, with the filters as they are.
    fn start_search(&mut self) -> Task<Message> {
        let Some(Ok(item)) = self.parsed.as_ref() else {
            self.trade = TradeState::Idle;
            return Task::none();
        };
        let (choices, properties) = match choices_of(&self.filters) {
            Ok(choices) => choices,
            Err(error) => {
                // A typo in a bound must not quietly become a different search.
                self.status = error;
                return Task::none();
            }
        };
        self.filters_dirty = false;
        self.search += 1;
        self.trade = TradeState::Searching;
        let search = self.search;
        Task::perform(
            price_check(self.client.clone(), item.clone(), choices, properties),
            move |result| Message::Searched(search, result),
        )
    }

    fn start_capture(&mut self) -> Task<Message> {
        let Some(host) = self.host.as_ref().map(Arc::clone) else {
            self.status = String::from("game window not found");
            return Task::none();
        };
        if self.busy {
            return Task::none();
        }
        self.busy = true;
        self.status = String::from("capturing...");
        Task::perform(capture(host), Message::Captured)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Reconnect => {
                self.connect();
                Task::none()
            }
            Message::Refresh => {
                let Some(host) = self.host.as_ref().map(Arc::clone) else {
                    self.connect();
                    return Task::none();
                };
                Task::perform(refresh(host), Message::Refreshed)
            }
            Message::Capture => self.start_capture(),
            Message::FilterToggled(index, include) => {
                if let Some(row) = self.filters.get_mut(index) {
                    row.include = include;
                }
                // A checkbox is a yes/no question, so it applies at once.
                self.start_search()
            }
            Message::BoundChanged(index, upper, text) => {
                if let Some(row) = self.filters.get_mut(index) {
                    if upper {
                        row.max = text;
                    } else {
                        row.min = text;
                    }
                }
                self.filters_dirty = true;
                Task::none()
            }
            Message::ApplyFilters => self.start_search(),
            Message::Hotkey(combo) => {
                tracing::info!(?combo, "hotkey triggered a capture");
                // A price check from the game has to reveal the panel, otherwise the result lands in
                // a surface that draws nothing.
                let reveal = if self.visible {
                    Task::none()
                } else {
                    self.show()
                };
                Task::batch([reveal, self.start_capture()])
            }
            Message::CopyCaptured => {
                if let (Some(host), Some(captured)) = (self.host.as_ref(), self.captured.as_ref()) {
                    lock(host).write_clipboard(captured.text.clone());
                    self.status = String::from("item text copied to the clipboard");
                }
                Task::none()
            }
            Message::Refreshed(result) => {
                match result {
                    Ok(snapshot) => {
                        self.snapshot = Some(snapshot);
                        self.status = String::from("refreshed");
                    }
                    Err(error) => self.status = error,
                }
                Task::none()
            }
            Message::Captured(outcome) => {
                self.busy = false;
                if let Some(snapshot) = outcome.snapshot {
                    self.snapshot = Some(snapshot);
                }
                match outcome.captured {
                    Ok(captured) => {
                        let parsed = parse_item(&captured.text, captured.language);
                        self.status = match &parsed {
                            Ok(item) => format!("{} - {}", item.name, item.category_hint()),
                            Err(error) => error.clone(),
                        };
                        if let Ok(item) = &parsed {
                            self.filters = filter_rows(item);
                            self.filters_dirty = false;
                        }
                        self.parsed = Some(parsed);
                        self.captured = Some(captured);
                        return self.start_search();
                    }
                    Err(error) => {
                        self.status = error;
                        self.parsed = None;
                        self.captured = None;
                        self.trade = TradeState::Idle;
                    }
                }
                Task::none()
            }
            Message::Searched(search, result) => {
                // A capture that finished while this search was in flight owns the panel now.
                if search != self.search {
                    return Task::none();
                }
                self.trade = match result {
                    Ok(outcome) => {
                        self.status = format!("{} listings in {}", outcome.total, outcome.league);
                        TradeState::Ready(Box::new(outcome))
                    }
                    Err(error) => {
                        self.status = String::from("the trade search failed");
                        TradeState::Failed(error)
                    }
                };
                Task::none()
            }
            Message::OpenSearch => {
                if let TradeState::Ready(outcome) = &self.trade {
                    self.status = match std::process::Command::new("xdg-open")
                        .arg(&outcome.url)
                        .spawn()
                    {
                        Ok(_) => String::from("opened the trade site in the browser"),
                        Err(error) => format!("cannot open a browser: {error}"),
                    };
                }
                Task::none()
            }
            Message::TogglePanel => {
                if self.visible {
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

    fn view(&self) -> Element<'_, Message> {
        // A hidden panel still owns its layer surface; drawing nothing lets the game show through.
        if !self.visible {
            return container(column![]).into();
        }

        let header = column![
            text("Poe Traderr").size(22),
            text("Ctrl+D in game to check the item under the cursor").size(12),
        ]
        .spacing(2);

        // A one-line window summary: small enough to keep, and it is the fastest way to see why a
        // capture would go to the wrong window.
        let window_line: Element<'_, Message> = match &self.snapshot {
            Some(snapshot) => column![
                row![
                    text(snapshot.title.clone())
                        .size(11)
                        .width(Length::Fill)
                        .wrapping(Wrapping::Word),
                    button("Refresh").padding(2).on_press(Message::Refresh),
                ]
                .spacing(8),
                text(format!(
                    "{} · {}x{} at {},{} · {}",
                    snapshot.display,
                    snapshot.width,
                    snapshot.height,
                    snapshot.x,
                    snapshot.y,
                    if snapshot.focused {
                        "focused"
                    } else {
                        "background"
                    }
                ))
                .size(11)
                .style(iced::widget::text::secondary)
                .wrapping(Wrapping::Word),
                text(format!(
                    "class {}",
                    snapshot.class.as_deref().unwrap_or("-")
                ))
                .size(10)
                .style(iced::widget::text::secondary)
                .wrapping(Wrapping::Word),
            ]
            .spacing(1)
            .into(),
            None => row![
                text("no game window yet")
                    .size(11)
                    .style(iced::widget::text::secondary),
                button("Look again").padding(2).on_press(Message::Reconnect),
            ]
            .spacing(8)
            .into(),
        };

        let body: Element<'_, Message> = match &self.connection_error {
            Some(error) => column![
                text("game window not found").size(14),
                text(error).size(12).font(Font::MONOSPACE),
                button("Look again").on_press(Message::Reconnect),
            ]
            .spacing(8)
            .into(),
            None => match &self.parsed {
                Some(Ok(item)) => column![
                    item_view(item),
                    filters_view(&self.filters, self.filters_dirty),
                    trade_view(&self.trade),
                ]
                .spacing(12)
                .into(),
                Some(Err(error)) => column![
                    text("cannot read the item text").size(14),
                    text(error).size(12),
                ]
                .spacing(6)
                .into(),
                None => text("no item captured yet").size(12).into(),
            },
        };

        let body = scrollable(container(body).width(Length::Fill).padding(8)).height(Length::Fill);

        let controls = row![
            button(if self.busy {
                "Capturing..."
            } else {
                "Capture item (Ctrl+D)"
            })
            .on_press_maybe((!self.busy).then_some(Message::Capture)),
            button("Copy text")
                .on_press_maybe(self.captured.as_ref().map(|_| Message::CopyCaptured)),
        ]
        .spacing(8);

        container(
            column![
                header,
                window_line,
                body,
                text(&self.status).size(12).wrapping(Wrapping::Word),
                controls,
                text("Esc - hide   Ctrl+Q - quit")
                    .size(11)
                    .style(iced::widget::text::secondary),
            ]
            .spacing(12)
            .padding(16),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn style(&self, theme: &iced::Theme) -> iced::theme::Style {
        let background_color = if self.visible {
            Color::from_rgba(0.07, 0.08, 0.10, 0.98)
        } else {
            Color::TRANSPARENT
        };
        iced::theme::Style {
            background_color,
            text_color: theme.palette().text,
        }
    }

    /// Reveals the panel and lets it receive input again.
    fn show(&mut self) -> Task<Message> {
        self.visible = true;
        Task::batch([
            Task::done(Message::KeyboardInteractivityChange(
                KeyboardInteractivity::OnDemand,
            )),
            Task::done(Message::SetInputRegion(RegionActionCB::new(|region| {
                let _ = region.add(0, 0, PANEL_WIDTH, PANEL_HEIGHT);
            }))),
        ])
    }

    /// Draws nothing and lets clicks reach the game, while the tray keeps running.
    fn hide(&mut self) -> Task<Message> {
        self.visible = false;
        Task::batch([
            Task::done(Message::KeyboardInteractivityChange(
                KeyboardInteractivity::None,
            )),
            Task::done(Message::SetInputRegion(RegionActionCB::new(|_| {}))),
        ])
    }
}

/// Streams global hotkey presses into the application.
///
/// The signature is dictated by `Subscription::run_with`, which hands the stream builder a reference to
/// the key it was registered with.
#[allow(clippy::ptr_arg, reason = "run_with keys the stream on &T")]
fn hotkey_stream(x_display: &String) -> impl iced::futures::Stream<Item = Message> + use<> {
    let x_display = x_display.clone();
    tracing::info!(%x_display, "starting the hotkey listener");
    iced::stream::channel(
        16,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            std::thread::spawn(move || match Hotkeys::spawn(&x_display, &HOTKEYS) {
                Ok(hotkeys) => {
                    for combo in hotkeys.into_receiver() {
                        if output.try_send(Message::Hotkey(combo)).is_err() {
                            break;
                        }
                    }
                }
                Err(error) => tracing::error!(%error, "global hotkeys are unavailable"),
            });
            // The listener lives in its own thread; this stream only forwards its events.
            std::future::pending::<()>().await;
        },
    )
}

fn lock(host: &Arc<Mutex<Host>>) -> MutexGuard<'_, Host> {
    host.lock().unwrap_or_else(PoisonError::into_inner)
}

fn field(label: &'static str, value: String) -> Element<'static, Message> {
    row![
        text(label).size(12).width(Length::Fixed(90.0)),
        text(value)
            .size(12)
            .font(Font::MONOSPACE)
            .width(Length::Fill)
            .wrapping(Wrapping::Word),
    ]
    .spacing(8)
    .into()
}

/// The rows a fresh capture starts with: every printed line, with the bounds the site's preset
/// would search.
fn filter_rows(item: &Item) -> Vec<FilterRow> {
    let properties = pt_trade::property_choices(item)
        .into_iter()
        .map(|choice| FilterRow {
            kind: RowKind::Property(choice.kind),
            label: choice.kind.label().to_owned(),
            searchable: true,
            include: choice.include,
            ranged: true,
            min: bound_text(choice.min),
            max: bound_text(choice.max),
        });

    let stats = pt_trade::stat_choices(item).into_iter().map(|choice| {
        let stat = &item.mods[choice.modifier].stats[choice.stat];
        FilterRow {
            kind: RowKind::Stat {
                modifier: choice.modifier,
                stat: choice.stat,
            },
            label: stat.display(),
            searchable: choice.searchable,
            include: choice.include,
            ranged: stat.roll.is_some(),
            min: bound_text(choice.min),
            max: bound_text(choice.max),
        }
    });

    properties.chain(stats).collect()
}

/// The panel's rows as the choices the query builder takes.
fn choices_of(rows: &[FilterRow]) -> Result<(Vec<StatChoice>, Vec<PropertyChoice>), String> {
    let mut stats = Vec::new();
    let mut properties = Vec::new();
    for row in rows {
        let min = bound(&row.min, &row.label)?;
        let max = bound(&row.max, &row.label)?;
        match row.kind {
            RowKind::Stat { modifier, stat } => stats.push(StatChoice {
                modifier,
                stat,
                searchable: row.searchable,
                include: row.include,
                min,
                max,
            }),
            RowKind::Property(kind) => properties.push(PropertyChoice {
                kind,
                include: row.include,
                min,
                max,
            }),
        }
    }
    Ok((stats, properties))
}

/// An empty field means "no bound"; anything else has to be a number.
fn bound(text: &str, label: &str) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<f64>()
        .map(Some)
        .map_err(|_| format!("{text:?} is not a number: {label}"))
}

fn bound_text(value: Option<f64>) -> String {
    value.map(|value| format!("{value}")).unwrap_or_default()
}

/// The parsed item: name plate, the values the trade query will use, and the remaining lines.
fn item_view(item: &Item) -> Element<'_, Message> {
    let name = column![
        text(item.name.clone())
            .size(20)
            .width(Length::Fill)
            .wrapping(Wrapping::Word),
        text(item.category_hint())
            .size(12)
            .style(iced::widget::text::secondary)
            .width(Length::Fill)
            .wrapping(Wrapping::Word),
    ]
    .spacing(2);

    let mut properties =
        column![field("base", item.base_type.clone().unwrap_or_default())].spacing(2);
    if let Some(level) = item.item_level {
        properties = properties.push(field("item level", level.to_string()));
    }
    if let Some(quality) = item.quality {
        properties = properties.push(field("quality", format!("{quality}%")));
    }
    if let Some(level) = item.gem_level {
        properties = properties.push(field("gem level", level.to_string()));
    }
    if let Some(stack) = item.stack_size {
        properties = properties.push(field("stack", format!("{}/{}", stack.value, stack.max)));
    }
    if !item.influences.is_empty() {
        let names: Vec<&str> = item
            .influences
            .iter()
            .map(|influence| influence.trade_name())
            .collect();
        properties = properties.push(field("influences", names.join(", ")));
    }

    // The modifier lines are not repeated here: they are the search filters below, where each one
    // can be switched off or given a range. Requirements, gem help text and flavour are game text
    // that no price check uses, so the panel leaves them out.
    column![name, properties].spacing(10).into()
}

/// The printed modifier lines as search filters.
///
/// A price check is a question about the market, not a copy of the item: switching a line off asks
/// for "the same ring without the life roll", and widening a range asks for "any fire resistance
/// from 30". The lines the trade site has no id for (veiled, anointment options) are listed without
/// a checkbox so the panel does not pretend they are searched.
fn filters_view(filters: &[FilterRow], dirty: bool) -> Element<'_, Message> {
    if filters.is_empty() {
        return column![].into();
    }

    let mut rows = column![].spacing(4);
    for (index, row) in filters.iter().enumerate() {
        rows = rows.push(filter_row(index, row));
    }

    // The button is always there: a price check that cannot be re-run looks broken, and it also
    // tells the player that the fields are what the search uses.
    let usable = filters.iter().any(|row| row.searchable && row.ranged);
    let mut header = row![
        text("search filters")
            .size(11)
            .style(iced::widget::text::secondary)
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center);
    if usable {
        header = header.push(
            button("Apply")
                .padding(2)
                .on_press_maybe(dirty.then_some(Message::ApplyFilters)),
        );
        header = header.push(
            text(if dirty {
                "bounds changed, Enter applies too"
            } else {
                "checkboxes apply at once, Enter applies bounds"
            })
            .size(10)
            .style(iced::widget::text::secondary)
            .width(Length::Fill)
            .wrapping(Wrapping::Word),
        );
    }

    column![header, rows].spacing(6).into()
}

/// One filter line. A long stat name gets its own line so the bounds never squeeze the text (or fall
/// outside the panel); a short one keeps the bounds next to it to save vertical space.
fn filter_row(index: usize, row: &FilterRow) -> Element<'_, Message> {
    let marker: Element<'_, Message> = if row.searchable {
        checkbox(row.include)
            .size(16)
            .on_toggle(move |include| Message::FilterToggled(index, include))
            .into()
    } else {
        container(text("·").size(12).style(iced::widget::text::secondary))
            .width(Length::Fixed(16.0))
            .center_x(Length::Fixed(16.0))
            .into()
    };

    let label = text(row.label.clone())
        .size(12)
        .font(Font::MONOSPACE)
        .wrapping(Wrapping::Word)
        .width(Length::Fill);
    let label: Element<'_, Message> = if row.searchable && row.include {
        label.into()
    } else {
        label.style(iced::widget::text::secondary).into()
    };

    if !(row.searchable && row.ranged) {
        return row![marker, label]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into();
    }

    let bounds = || {
        row![
            text("min").size(10).style(iced::widget::text::secondary),
            text_input("min", &row.min)
                .size(11)
                .width(Length::Fixed(64.0))
                .on_input(move |text| Message::BoundChanged(index, false, text))
                .on_submit(Message::ApplyFilters),
            text("max").size(10).style(iced::widget::text::secondary),
            text_input("max", &row.max)
                .size(11)
                .width(Length::Fixed(64.0))
                .on_input(move |text| Message::BoundChanged(index, true, text))
                .on_submit(Message::ApplyFilters),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center)
    };

    // 24 columns is where a line stops fitting next to two textual fields.
    if row.label.chars().count() <= 32 {
        row![marker, label, bounds()]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into()
    } else {
        column![
            row![marker, label]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            row![space().width(Length::Fixed(22.0)), bounds()],
        ]
        .spacing(2)
        .into()
    }
}

/// The trade side of the panel: the cheapest listings for the parsed item, or why there are none.
fn trade_view(state: &TradeState) -> Element<'_, Message> {
    let frame = match state {
        TradeState::Idle => return column![].into(),
        TradeState::Searching => column![
            text("searching the trade site...")
                .size(13)
                .style(iced::widget::text::secondary),
        ],
        TradeState::Failed(error) => {
            column![text("not searched").size(14), text(error.clone()).size(12),]
        }
        TradeState::Ready(outcome) => {
            let mut rows = column![].spacing(3);
            if outcome.listings.is_empty() {
                rows = rows.push(
                    text("nothing found with these filters")
                        .size(12)
                        .style(iced::widget::text::secondary),
                );
            }
            // The panel answers "what does it cost": the price, and how long ago the listing went
            // up (a price from three weeks ago is often gone).
            for listing in &outcome.listings {
                rows = rows.push(
                    row![
                        text(listing.price().unwrap_or_else(|| String::from("no price")))
                            .size(13)
                            .font(Font::MONOSPACE)
                            .width(Length::Fixed(130.0)),
                        text(listing.listed().unwrap_or_default())
                            .size(11)
                            .style(iced::widget::text::secondary)
                            .width(Length::Fill),
                    ]
                    .spacing(8),
                );
            }

            column![
                row![
                    text(format!(
                        "{} of {} listings in {}",
                        outcome.listings.len(),
                        outcome.total,
                        outcome.league
                    ))
                    .size(12)
                    .width(Length::Fill)
                    .wrapping(Wrapping::Word),
                    button("Open in browser")
                        .padding(2)
                        .on_press(Message::OpenSearch),
                ]
                .spacing(8),
                rows,
            ]
        }
    };

    // A quiet divider keeps the prices from looking like part of the item text.
    column![
        text("cheapest on the trade site")
            .size(11)
            .style(iced::widget::text::secondary),
        frame,
    ]
    .spacing(4)
    .into()
}

fn snapshot(host: &mut Host) -> GameSnapshot {
    let display = host.display().to_owned();
    match host.game() {
        Ok(game) => GameSnapshot {
            display,
            title: game.title.clone(),
            class: game.class.clone(),
            x: game.geometry.x,
            y: game.geometry.y,
            width: game.geometry.width,
            height: game.geometry.height,
            focused: host.is_game_focused().unwrap_or(false),
        },
        Err(error) => GameSnapshot {
            display,
            title: error.to_string(),
            class: None,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            focused: false,
        },
    }
}

/// Runs a blocking clipboard round trip off the UI thread.
async fn capture(host: Arc<Mutex<Host>>) -> Outcome {
    run_blocking(move || {
        let mut host = lock(&host);
        let captured = host
            .capture_item_text(&CaptureOptions::default())
            .map_err(|error| error.to_string());
        let snapshot = Some(snapshot(&mut host));
        Outcome { captured, snapshot }
    })
    .await
    .unwrap_or_else(|error| Outcome {
        captured: Err(error),
        snapshot: None,
    })
}

async fn refresh(host: Arc<Mutex<Host>>) -> Result<GameSnapshot, String> {
    run_blocking(move || snapshot(&mut lock(&host))).await
}

/// Runs the whole price check off the UI thread: league, query body, search and first page.
async fn price_check(
    client: pt_trade::Client,
    item: Item,
    choices: Vec<StatChoice>,
    properties: Vec<PropertyChoice>,
) -> Result<SearchOutcome, String> {
    run_blocking(move || {
        let league = search_league(&client)?;
        let request = pt_trade::build_query_full(&item, &league, &choices, &properties)
            .map_err(|error| error.to_string())?;
        client
            .price_check(&league, &request)
            .map_err(|error| error.to_string())
    })
    .await
    .and_then(|result| result)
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
