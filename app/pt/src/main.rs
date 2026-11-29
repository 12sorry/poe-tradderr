//! Native Linux overlay for Path of Exile.
//!
//! A layer-shell panel on top of the game: `Ctrl+D` (or the button) sends `Ctrl+C` to the game,
//! reads the item text it puts into the clipboard, and parses that text with `pt-item`.

mod tray;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use iced::widget::{button, column, container, row, scrollable, text};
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

const GAME_TITLE: &str = "Path of Exile";
/// The global price-check hotkey, the same `Ctrl+D` the Electron app uses by default.
///
/// `Ctrl+C` is deliberately not bound: it is the key the game itself copies an item with, and
/// binding it would make every manual copy start a price check (and re-inject its own `Ctrl+C`).
const HOTKEYS: [Combo; 1] = [Combo::CTRL_D];
/// Panel size in logical pixels; the layer surface keeps it while the panel is hidden.
const PANEL_WIDTH: i32 = 560;
const PANEL_HEIGHT: i32 = 520;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--status" | "--capture-once") => return run_headless(&args),
        Some("--parse") => return run_parse(&args),
        Some(other) => anyhow::bail!("unknown argument {other:?}"),
        None => {}
    }

    application(App::boot, App::namespace, App::update, App::view)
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

/// Where `cargo data-sync` put the snapshots. `PT_DATA_DIR` wins, then `./data` (running from the
/// repository), then `data` next to the executable (packaged layout).
fn data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("PT_DATA_DIR") {
        return PathBuf::from(dir);
    }

    let local = PathBuf::from("data");
    if has_snapshot(&local) {
        return local;
    }

    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned))
    {
        let next_to_exe = dir.join("data");
        if has_snapshot(&next_to_exe) {
            return next_to_exe;
        }
    }

    local
}

fn has_snapshot(dir: &Path) -> bool {
    dir.join("en/items.ndjson").exists()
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
    status: String,
    busy: bool,
    /// Whether the panel is mapped and clickable. Hiding keeps the surface alive but makes it
    /// fully transparent and lets every click through to the game.
    visible: bool,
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
    fn boot() -> (Self, Task<Message>) {
        let mut app = Self {
            host: None,
            display: None,
            connection_error: None,
            snapshot: None,
            captured: None,
            parsed: None,
            status: String::new(),
            busy: false,
            visible: true,
        };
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

        Subscription::batch([tray::subscription(), keys, hotkeys])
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
            Message::Hotkey(combo) => {
                tracing::debug!(?combo, "hotkey triggered a capture");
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
                        self.parsed = Some(parsed);
                        self.captured = Some(captured);
                    }
                    Err(error) => {
                        self.status = error;
                        self.parsed = None;
                        self.captured = None;
                    }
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
                    text(snapshot.title.clone()).size(11),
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
                    .style(iced::widget::text::secondary),
                    button("Refresh").padding(2).on_press(Message::Refresh),
                ]
                .spacing(8),
                text(format!(
                    "class {}",
                    snapshot.class.as_deref().unwrap_or("-")
                ))
                .size(10)
                .style(iced::widget::text::secondary),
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
                Some(Ok(item)) => item_view(item),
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
                text(&self.status).size(12),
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
        text(value).size(12).font(Font::MONOSPACE),
    ]
    .spacing(8)
    .into()
}

/// The parsed item: name plate, the values the trade query will use, and the remaining lines.
fn item_view(item: &Item) -> Element<'_, Message> {
    let name = column![
        text(item.name.clone()).size(20),
        text(item.category_hint())
            .size(12)
            .style(iced::widget::text::secondary),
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

    let mut lines = column![].spacing(2);
    for modifier in &item.mods {
        for stat in &modifier.stats {
            let line = text(stat.display()).size(12).font(Font::MONOSPACE);
            let line = if modifier.kind == pt_item::ModifierType::Implicit {
                line.style(iced::widget::text::secondary)
            } else {
                line
            };
            lines = lines.push(line);
        }
        for unknown in &modifier.unknown {
            lines = lines.push(
                text(unknown.clone())
                    .size(11)
                    .style(iced::widget::text::secondary),
            );
        }
    }
    for line in item.leftover_lines() {
        lines = lines.push(
            text(line.to_owned())
                .size(11)
                .style(iced::widget::text::secondary),
        );
    }

    column![name, properties, lines].spacing(10).into()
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
