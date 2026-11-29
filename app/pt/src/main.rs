//! Native Linux overlay for Path of Exile.
//!
//! This is the M0 spike: a layer-shell panel on top of the game, which can send `Ctrl+C` to the
//! game through XTest and read the item text the game puts into the clipboard.

mod tray;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Color, Element, Font, Length, Subscription, Task};
use iced_exwlshell::actions::RegionActionCB;
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer, LayerSize};
use iced_exwlshell::settings::LayerShellSettings;
use iced_exwlshell::to_layer_message;
use pt_host::hotkey::{Combo, Hotkeys};
use pt_host::{CaptureOptions, CapturedItem, Host};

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

    match std::env::args().nth(1) {
        Some(flag) if flag == "--status" || flag == "--capture-once" => {
            return run_headless(&flag);
        }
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
fn run_headless(argument: &str) -> anyhow::Result<()> {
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

    if argument == "--status" {
        return Ok(());
    }

    let captured = host.capture_item_text(&CaptureOptions::default())?;
    println!(
        "captured {} bytes, client language {}",
        captured.text.len(),
        captured.language
    );
    println!("--- item text ---");
    println!("{}", captured.text);
    Ok(())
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
                        self.status = format!(
                            "captured {} bytes, client language {}",
                            captured.text.len(),
                            captured.language
                        );
                        self.captured = Some(captured);
                    }
                    Err(error) => self.status = error,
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
            text("M0 spike: layer-shell overlay + X11 game access").size(12),
        ]
        .spacing(2);

        let body: Element<'_, Message> = match (&self.connection_error, &self.snapshot) {
            (Some(error), _) => column![
                text("game window not found").size(14),
                text(error).size(12).font(Font::MONOSPACE),
                button("Look again").on_press(Message::Reconnect),
            ]
            .spacing(8)
            .into(),
            (None, Some(snapshot)) => column![
                field("display", snapshot.display.clone()),
                field("window", snapshot.title.clone()),
                field(
                    "class",
                    snapshot.class.clone().unwrap_or_else(|| String::from("-"))
                ),
                field(
                    "geometry",
                    format!(
                        "{}x{} at {},{}",
                        snapshot.width, snapshot.height, snapshot.x, snapshot.y
                    ),
                ),
                field("focused", snapshot.focused.to_string()),
            ]
            .spacing(4)
            .into(),
            (None, None) => text("connecting...").size(12).into(),
        };

        let controls = row![
            button("Refresh").on_press(Message::Refresh),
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

        let captured_view: Element<'_, Message> = match &self.captured {
            Some(captured) => scrollable(
                container(text(&captured.text).font(Font::MONOSPACE).size(12))
                    .width(Length::Fill)
                    .padding(8),
            )
            .height(Length::Fill)
            .into(),
            None => container(text("no item captured yet").size(12))
                .height(Length::Fill)
                .into(),
        };

        container(
            column![
                header,
                body,
                text(&self.status).size(12),
                controls,
                text("Ctrl+D in game - price check   Esc - hide   Ctrl+Q - quit")
                    .size(11)
                    .style(iced::widget::text::secondary),
                captured_view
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
