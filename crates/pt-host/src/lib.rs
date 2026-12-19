//! Linux host layer: everything that talks to Path of Exile running under XWayland.
//!
//! The game is a Windows build under Proton, so it is an X11 client even on a pure Wayland
//! session. Window lookup, key injection and the clipboard therefore go through X11, while the
//! overlay itself is a native Wayland surface (see `app/pt`).

pub mod clipboard;
pub mod display;
pub mod game;
pub mod hotkey;
pub mod input;

use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

pub use game::{GameKind, GameWindow, ScreenSide, WindowGeometry};

/// How long to wait for the game to put the item text into the clipboard.
const POLL_DELAY: Duration = Duration::from_millis(15);
const POLL_TIMEOUT: Duration = Duration::from_millis(600);
/// If the clipboard is still empty after this long while the game holds focus, send one more
/// `Ctrl+C` (recovers from lifting `Ctrl` mid-tap or a frame hitch dropping the first pulse).
const RETRY_CTRL_C_AFTER: Duration = Duration::from_millis(180);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no X display with a window titled {title:?} found (tried {displays})")]
    NoDisplay { title: String, displays: String },
    #[error(transparent)]
    Connection(#[from] x11rb::errors::ConnectionError),
    #[error(transparent)]
    Reply(#[from] x11rb::errors::ReplyError),
    #[error(transparent)]
    Id(#[from] x11rb::errors::ReplyOrIdError),
    #[error("the game window is gone")]
    GameWindowGone,
    #[error("the game window is not focused")]
    GameNotFocused,
    #[error("no item text in the clipboard after {0:?}")]
    ClipboardTimeout(Duration),
    #[error("clipboard owner failed: {0}")]
    ClipboardOwner(String),
    #[error("hotkey listener failed: {0}")]
    Hotkeys(String),
    #[error("keysym {0:#x} is not in the keymap")]
    Keycode(u32),
    #[error("the keymap has no key named {0:?}")]
    KeyName(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// A captured item, as the game put it into the clipboard.
#[derive(Debug, Clone)]
pub struct CapturedItem {
    /// Raw "Ctrl+C" text of the item.
    pub text: String,
    /// Client language detected from the first line.
    pub language: &'static str,
    /// Which game window supplied the item.
    pub game: GameKind,
    /// Horizontal half of the game window holding the cursor at capture time.
    pub pointer_side: Option<ScreenSide>,
}

/// First lines of the item text, per client language.
const LANGUAGE_DETECTOR: [(&str, &str); 10] = [
    ("en", "Item Class: "),
    ("ru", "Класс предмета: "),
    ("fr", "Classe d'objet: "),
    ("de", "Gegenstandsklasse: "),
    ("pt", "Classe do Item: "),
    ("es", "Clase de objeto: "),
    ("th", "ชนิดไอเทม: "),
    ("ko", "아이템 종류: "),
    ("cmn-Hant", "物品種類: "),
    ("cmn-Hans", "物品类别: "),
];

/// Detects the client language of a clipboard text, if it looks like a PoE item at all.
pub fn detect_language(text: &str) -> Option<&'static str> {
    LANGUAGE_DETECTOR
        .iter()
        .find(|(_, first_line)| text.starts_with(first_line))
        .map(|(language, _)| *language)
}

/// Options of the clipboard round trip.
#[derive(Debug, Clone)]
pub struct CaptureOptions {
    /// Put the previous clipboard content back once the item text is read.
    pub restore_clipboard: bool,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            restore_clipboard: true,
        }
    }
}

/// Connection to the game side: the X11 display the game lives on, its window, and the clipboard.
pub struct Host {
    conn: RustConnection,
    root: Window,
    /// X11 display the game was found on, e.g. `:0`.
    display: String,
    title: String,
    game: Option<GameWindow>,
    /// Input-only helper window used as the requestor of clipboard conversions.
    clipboard_window: Window,
    /// Interned once: a capture polls the clipboard several times and each lookup is a round trip.
    clipboard_atoms: clipboard::Atoms,
    clipboard_owner: clipboard::Owner,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The connection and the clipboard threads have no useful representation; the display and
        // the window are what a log line needs.
        f.debug_struct("Host")
            .field("display", &self.display)
            .field("title", &self.title)
            .field("game", &self.game)
            .finish_non_exhaustive()
    }
}

impl Host {
    /// Finds the X display that hosts the window titled `title` and connects to it.
    pub fn connect(title: &str) -> Result<Self> {
        let mut tried = Vec::new();

        for display_name in display::candidates() {
            let Ok((conn, screen_num)) = RustConnection::connect(Some(&display_name)) else {
                tried.push(format!("{display_name} (unreachable)"));
                continue;
            };
            let screen = conn.setup().roots.get(screen_num).expect("X11 screen");
            let root = screen.root;

            match game::find(&conn, root, title)? {
                Some(window) => {
                    tracing::info!(
                        x_display = %display_name,
                        window = window.id,
                        title = %window.title,
                        class = ?window.class,
                        "game window found"
                    );
                    let clipboard_window = clipboard::create_helper_window(&conn, root)?;
                    let clipboard_atoms = clipboard::Atoms::load(&conn)?;
                    let clipboard_owner = clipboard::Owner::start(&display_name)?;
                    return Ok(Self {
                        conn,
                        root,
                        display: display_name,
                        title: title.to_owned(),
                        game: Some(window),
                        clipboard_window,
                        clipboard_atoms,
                        clipboard_owner,
                    });
                }
                None => tried.push(format!("{display_name} (no game window)")),
            }
        }

        Err(Error::NoDisplay {
            title: title.to_owned(),
            displays: tried.join(", "),
        })
    }

    pub fn display(&self) -> &str {
        &self.display
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn game_kind(&self) -> Option<GameKind> {
        self.game.as_ref().map(|game| game.game)
    }

    /// Re-reads the geometry of the game window and finds it again if it was recreated.
    pub fn game(&mut self) -> Result<&GameWindow> {
        let known_alive = match &self.game {
            Some(game) => game::exists(&self.conn, game.id)?,
            None => false,
        };

        if !known_alive {
            self.game = game::find(&self.conn, self.root, &self.title)?;
        } else if let Some(game) = &mut self.game {
            game.refresh(&self.conn)?;
        }

        self.game.as_ref().ok_or(Error::GameWindowGone)
    }

    /// Whether the game window currently has the keyboard focus (in the X11 sense).
    pub fn is_game_focused(&self) -> Result<bool> {
        let Some(game) = &self.game else {
            return Ok(false);
        };
        game::is_focused(&self.conn, self.root, game.id)
    }

    /// Reads the clipboard, leaving the selection untouched.
    pub fn read_clipboard(&self) -> Result<Option<String>> {
        clipboard::read(&self.conn, self.clipboard_window, &self.clipboard_atoms)
    }

    /// Replaces the clipboard content. The text is served by a background thread, so it stays
    /// available for as long as this process lives.
    pub fn write_clipboard(&self, text: impl Into<String>) {
        self.clipboard_owner.set(text.into());
    }

    /// Replaces the clipboard content with a hint asking clipboard managers not to record it.
    pub fn write_clipboard_secret(&self, text: impl Into<String>) {
        self.clipboard_owner.set_secret(text.into());
    }

    /// Empties the clipboard by releasing the selection, so it is empty without this process
    /// holding it (and every later paste is not served by us).
    pub fn clear_clipboard(&self) {
        self.clipboard_owner.clear();
    }

    /// Sends Ctrl+C to the game and reads the item text it puts into the clipboard.
    ///
    /// Mirrors the Electron implementation: the clipboard is emptied first, because both Proton 10
    /// and KDE's "prevent empty clipboard" feature can otherwise hand back the previous content
    /// instead of the item text.
    pub fn capture_item_text(&mut self, options: &CaptureOptions) -> Result<CapturedItem> {
        let mut active = None;
        if let Some(current) = &self.game
            && game::exists(&self.conn, current.id).unwrap_or(false)
            && game::is_focused(&self.conn, self.root, current.id).unwrap_or(false)
        {
            active = Some(current.clone());
        }
        // Re-scan if the remembered window is gone or unfocused so switching between PoE 1 and
        // PoE 2 works without restarting the overlay.
        if active.is_none() {
            let windows = game::find_all(&self.conn, self.root)?;
            if let Some(focused) = windows
                .into_iter()
                .find(|window| game::is_focused(&self.conn, self.root, window.id).unwrap_or(false))
            {
                self.game = Some(focused.clone());
                active = Some(focused);
            }
        }
        let active = active.ok_or_else(|| {
            if self.game.is_some() {
                Error::GameNotFocused
            } else {
                Error::GameWindowGone
            }
        })?;
        let game_kind = active.game;
        let pointer_side = game::pointer_side(&self.conn, self.root, &active)
            .ok()
            .flatten();

        let previous = clipboard::inspect(&self.conn, self.clipboard_window, &self.clipboard_atoms)
            .unwrap_or(clipboard::ClipboardState::Empty);
        if !matches!(previous, clipboard::ClipboardState::NonText { .. }) {
            let placeholder = format!("__PT_FORCE_EMPTY_{}", now_millis());
            self.write_clipboard_secret(placeholder);
        }

        input::send_ctrl_c(&self.conn, self.root)?;

        let started = std::time::Instant::now();
        let deadline = started + POLL_TIMEOUT;
        let mut retried_ctrl_c = false;
        let captured = loop {
            std::thread::sleep(POLL_DELAY);

            // When the previous clipboard held non-text data (e.g. a screenshot), we skipped the
            // placeholder to keep it intact. Wait until the selection owner changes before reading
            // so we neither spam conversion requests on the image nor lose it if nothing hovered.
            if let clipboard::ClipboardState::NonText { owner } = &previous {
                let current_owner = self
                    .conn
                    .get_selection_owner(self.clipboard_atoms.clipboard)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .map(|reply| reply.owner);
                if current_owner == Some(*owner) {
                    if !retried_ctrl_c
                        && started.elapsed() >= RETRY_CTRL_C_AFTER
                        && game::is_focused(&self.conn, self.root, active.id).unwrap_or(false)
                    {
                        retried_ctrl_c = true;
                        tracing::debug!("retrying Ctrl+C after empty clipboard poll");
                        input::send_ctrl_c(&self.conn, self.root)?;
                    }
                    if std::time::Instant::now() >= deadline {
                        break None;
                    }
                    continue;
                }
            }

            let text = self.read_clipboard().unwrap_or(None).unwrap_or_default();
            if let Some(language) = detect_language(&text) {
                break Some(CapturedItem {
                    text,
                    language,
                    game: game_kind,
                    pointer_side,
                });
            }

            if !retried_ctrl_c
                && started.elapsed() >= RETRY_CTRL_C_AFTER
                && game::is_focused(&self.conn, self.root, active.id).unwrap_or(false)
            {
                retried_ctrl_c = true;
                tracing::debug!("retrying Ctrl+C after empty clipboard poll");
                input::send_ctrl_c(&self.conn, self.root)?;
            }

            if std::time::Instant::now() >= deadline {
                break None;
            }
        };

        if options.restore_clipboard {
            match previous {
                clipboard::ClipboardState::Text(text) => self.write_clipboard_secret(text),
                // Do not grab the selection to serve nothing: the clipboard was empty before the
                // check, and owning it with an empty string would keep it that way until exit.
                clipboard::ClipboardState::Empty => self.clear_clipboard(),
                // Preserve non-text selections (images, rich text) rather than overwriting or
                // clearing them when we could not capture their original representation.
                clipboard::ClipboardState::NonText { .. } => {}
            }
        }

        captured.ok_or(Error::ClipboardTimeout(POLL_TIMEOUT))
    }
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default()
}
