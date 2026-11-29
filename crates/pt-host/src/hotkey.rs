//! Global hotkeys through XInput2 raw key events.
//!
//! The usual approach is a passive `XGrabKey` on the root window, but that does not work here: the
//! game (Wine under Proton) keeps an *active* keyboard grab for as long as it is focused, and an
//! active grab takes precedence over every passive one. Raw XInput2 events are delivered straight
//! from the device, below grabs and focus, and they do not consume the key — the game still gets its
//! own `Ctrl+C`, which is exactly what a price check wants.
//!
//! Modifier state is tracked by hand because raw key events carry only a keycode.

use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{ConnectionExt as _, EventMask, XIEventMask};
use x11rb::protocol::xproto::Window;
use x11rb::rust_connection::RustConnection;

use crate::{Error, Result, input};

/// A key combination to watch for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    /// Bit set of the modifiers that have to be held.
    pub modifiers: u16,
    pub keysym: u32,
}

impl Combo {
    pub const SHIFT: u16 = 0x01;
    pub const CONTROL: u16 = 0x04;
    pub const ALT: u16 = 0x08;

    pub const fn new(modifiers: u16, keysym: u32) -> Self {
        Self { modifiers, keysym }
    }

    /// `Ctrl+D`, the upstream default.
    pub const CTRL_D: Self = Self::new(Self::CONTROL, 0x0064);
    /// `Ctrl+C`, the key the game itself uses to copy an item.
    pub const CTRL_C: Self = Self::new(Self::CONTROL, 0x0063);
}

/// Keysyms of the modifier keys we track.
const MODIFIER_KEYSYMS: [(u32, u16); 8] = [
    (0xffe1, Combo::SHIFT),   // Shift_L
    (0xffe2, Combo::SHIFT),   // Shift_R
    (0xffe3, Combo::CONTROL), // Control_L
    (0xffe4, Combo::CONTROL), // Control_R
    (0xffe9, Combo::ALT),     // Alt_L
    (0xffea, Combo::ALT),     // Alt_R
    (0xffeb, 0x40),           // Super_L
    (0xffec, 0x40),           // Super_R
];

/// Guards against key auto-repeat and against the duplicate event the server sends for the master
/// and the slave device.
const REPEAT_GUARD: Duration = Duration::from_millis(250);

/// Listens for key combinations while the game has the focus.
pub struct Hotkeys {
    events: Receiver<Combo>,
}

impl Hotkeys {
    /// Starts listening on `display`. The listener thread stops when the receiver is dropped.
    pub fn spawn(display: &str, combos: &[Combo]) -> Result<Self> {
        let (sender, events) = mpsc::channel();
        let (ready, ready_rx) = mpsc::channel();

        thread::Builder::new()
            .name("pt-hotkeys".to_owned())
            .spawn({
                let display = display.to_owned();
                let combos = combos.to_vec();
                move || listen(&display, &combos, sender, ready)
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self { events }),
            Ok(Err(message)) => Err(Error::Hotkeys(message)),
            Err(_) => Err(Error::Hotkeys("timed out while connecting".to_owned())),
        }
    }

    /// Hands the event stream to a forwarding thread.
    pub fn into_receiver(self) -> Receiver<Combo> {
        self.events
    }
}

struct Keys {
    combos: Vec<(Combo, u32)>,
    modifiers: Vec<(u32, u16)>,
}

fn listen(
    display: &str,
    combos: &[Combo],
    events: mpsc::Sender<Combo>,
    ready: mpsc::Sender<std::result::Result<(), String>>,
) {
    let conn = match init(display) {
        Ok(conn) => conn,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };

    let mut keys = match resolve(&conn, combos) {
        Ok(keys) => keys,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };
    let _ = ready.send(Ok(()));

    let mut held = 0u16;
    let mut last: Option<(usize, Instant)> = None;

    loop {
        let event = match conn.wait_for_event() {
            Ok(event) => event,
            Err(error) => {
                tracing::warn!(%error, "hotkey listener stopped");
                return;
            }
        };

        match event {
            Event::XinputRawKeyPress(event) => {
                let keycode = event.detail;
                if let Some(&(_, modifier)) =
                    keys.modifiers.iter().find(|(code, _)| *code == keycode)
                {
                    held |= modifier;
                    continue;
                }

                let Some((index, (combo, _))) = keys
                    .combos
                    .iter()
                    .enumerate()
                    .find(|(_, (_, code))| *code == keycode)
                else {
                    continue;
                };

                if held != combo.modifiers {
                    continue;
                }
                if last.is_some_and(|(other, at)| other == index && at.elapsed() < REPEAT_GUARD) {
                    continue;
                }
                last = Some((index, Instant::now()));
                tracing::debug!(?combo, "hotkey pressed");

                if events.send(*combo).is_err() {
                    return;
                }
            }
            Event::XinputRawKeyRelease(event) => {
                if let Some(&(_, modifier)) = keys
                    .modifiers
                    .iter()
                    .find(|(code, _)| *code == event.detail)
                {
                    held &= !modifier;
                }
            }
            Event::MappingNotify(_) => {
                // The keymap changed (layout switch), so the cached keycodes mean other keys now.
                if let Ok(updated) = resolve(&conn, combos) {
                    keys = updated;
                    tracing::debug!("keymap changed, re-read the keycodes");
                }
            }
            Event::Error(error) => tracing::warn!(?error, "X11 error in the hotkey listener"),
            _ => {}
        }
    }
}

fn init(display: &str) -> std::result::Result<RustConnection, String> {
    let (conn, screen_num) = RustConnection::connect(Some(display)).map_err(|e| e.to_string())?;
    let root: Window = conn.setup().roots[screen_num].root;

    conn.xinput_xi_query_version(2, 2)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;

    // One mask element carrying both bits: the encoder counts mask elements, not words, so a list
    // of two single-bit masks is serialized too short and the server answers BadValue.
    conn.xinput_xi_select_events(
        root,
        &[EventMask {
            deviceid: 1,
            mask: vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE],
        }],
    )
    .map_err(|e| e.to_string())?
    .check()
    .map_err(|e| e.to_string())?;
    conn.flush().map_err(|e| e.to_string())?;

    Ok(conn)
}

fn resolve(conn: &RustConnection, combos: &[Combo]) -> std::result::Result<Keys, String> {
    let mut resolved = Vec::with_capacity(combos.len());
    for combo in combos {
        let keycode = input::keycode_of(conn, combo.keysym).map_err(|e| e.to_string())?;
        resolved.push((*combo, u32::from(keycode)));
    }

    let mut modifiers = Vec::with_capacity(MODIFIER_KEYSYMS.len());
    for (keysym, mask) in MODIFIER_KEYSYMS {
        if let Ok(keycode) = input::keycode_of(conn, keysym) {
            modifiers.push((u32::from(keycode), mask));
        }
    }

    Ok(Keys {
        combos: resolved,
        modifiers,
    })
}
