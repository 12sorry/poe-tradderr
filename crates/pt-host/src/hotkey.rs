//! Global hotkeys through XInput2 raw key events.
//!
//! The usual approach is a passive `XGrabKey` on the root window, but that does not work here: the
//! game (Wine under Proton) keeps an *active* keyboard grab for as long as it is focused, and an
//! active grab takes precedence over every passive one. Raw XInput2 events are delivered straight
//! from the device, below grabs and focus, and they do not consume the key — the game still gets its
//! own `Ctrl+C`, which is exactly what a price check wants.
//!
//! Modifier state is tracked by hand because raw key events carry only a keycode.
//!
//! A modifier that was already held when the listener started is not in that state: the listener
//! only sees presses that happen while it runs, so a `Ctrl+F` typed with `Ctrl` held from before
//! the launch is missed once. Releasing and pressing the modifier again fixes it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{ConnectionExt as _, EventMask, XIEventMask};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

use crate::{Error, Result, input};

/// A key combination to watch for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Combo {
    /// Bit set of the modifiers that have to be held.
    pub modifiers: u16,
    /// The keysym of the key on a US layout. It identifies the key, not the character the player's
    /// layout produces: the listener presses the physical key through `input::game_keycode`, so
    /// `Ctrl+F` is the same key on a Russian layout.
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
    /// `Ctrl+F`, the price-check hotkey.
    pub const CTRL_F: Self = Self::new(Self::CONTROL, 0x0066);
    /// `Ctrl+C`, the key the game itself uses to copy an item.
    pub const CTRL_C: Self = Self::new(Self::CONTROL, 0x0063);

    /// Parses a human-readable hotkey specification such as `"Ctrl+F"`, `"Ctrl+Shift+D"`, or
    /// `"F5"`. Rejects `Ctrl+C`, which is reserved for the game's own item copy.
    pub fn parse(spec: &str) -> std::result::Result<Self, String> {
        let parts: Vec<&str> = spec
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();
        let Some((key_part, mod_parts)) = parts.split_last() else {
            return Err(format!("invalid hotkey {spec:?}: missing key"));
        };

        let mut modifiers = 0u16;
        for part in mod_parts {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= Self::CONTROL,
                "alt" => modifiers |= Self::ALT,
                "shift" => modifiers |= Self::SHIFT,
                _ => {
                    return Err(format!(
                        "invalid hotkey {spec:?}: unknown modifier {part:?}"
                    ));
                }
            }
        }

        let key_lower = key_part.to_ascii_lowercase();
        let keysym = if key_lower.len() == 1 {
            let byte = key_lower.as_bytes()[0];
            if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
                u32::from(byte)
            } else {
                return Err(format!("invalid hotkey {spec:?}: unknown key {key_part:?}"));
            }
        } else if let Some(rest) = key_lower.strip_prefix('f') {
            match rest.parse::<u32>() {
                Ok(num @ 1..=12) => 0xffbe + (num - 1),
                _ => return Err(format!("invalid hotkey {spec:?}: unknown key {key_part:?}")),
            }
        } else {
            return Err(format!("invalid hotkey {spec:?}: unknown key {key_part:?}"));
        };

        let combo = Self::new(modifiers, keysym);
        if combo == Self::CTRL_C {
            return Err(String::from(
                "Ctrl+C is reserved for copying items from the game",
            ));
        }
        Ok(combo)
    }
}

impl std::fmt::Display for Combo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.modifiers & Self::CONTROL != 0 {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers & Self::ALT != 0 {
            f.write_str("Alt+")?;
        }
        if self.modifiers & Self::SHIFT != 0 {
            f.write_str("Shift+")?;
        }
        match self.keysym {
            0x0061..=0x007a => write!(
                f,
                "{}",
                char::from((self.keysym as u8).to_ascii_uppercase())
            ),
            0x0030..=0x0039 => write!(f, "{}", char::from(self.keysym as u8)),
            0xffbe..=0xffc9 => write!(f, "F{}", self.keysym - 0xffbe + 1),
            other => write!(f, "{other:#x}"),
        }
    }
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

/// How long to wait for the first raw event before saying that the session is not delivering them.
///
/// This exists because the failure is invisible: the listener sits in `wait_for_event` looking
/// perfectly healthy while the player presses `Ctrl+F` and nothing happens. One line in the log is
/// the difference between "the hotkey never arrived" and "the hotkey fired and the capture failed".
/// It stays at `debug`: a session where nobody pressed a key in the first 20 seconds is normal, and
/// an `info` line there would look like a failure on every launch.
const DELIVERY_GRACE: Duration = Duration::from_secs(20);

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

/// Tracks each physically pressed modifier keycode so releasing one side (e.g. `Control_R`) never
/// clears the mask while the other side (`Control_L`) is still held.
#[derive(Debug, Default)]
struct ModifierState {
    held_codes: Vec<(u32, u16)>,
}

impl ModifierState {
    fn press(&mut self, code: u32, mask: u16) {
        if !self
            .held_codes
            .iter()
            .any(|(existing, _)| *existing == code)
        {
            self.held_codes.push((code, mask));
        }
    }

    fn release(&mut self, code: u32) {
        self.held_codes.retain(|(existing, _)| *existing != code);
    }

    fn mask(&self) -> u16 {
        self.held_codes
            .iter()
            .fold(0u16, |acc, (_, mask)| acc | *mask)
    }

    fn sync_from_keymap(&mut self, keymap: &[u8; 32], modifiers: &[(u32, u16)]) {
        self.held_codes.clear();
        for &(code, mask) in modifiers {
            if let Ok(code_u8) = u8::try_from(code)
                && input::is_key_down(keymap, code_u8)
            {
                self.held_codes.push((code, mask));
            }
        }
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
    let heard = Arc::new(AtomicBool::new(false));
    watch_delivery(Arc::clone(&heard));

    let mut modifiers = ModifierState::default();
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
                if !heard.swap(true, Ordering::Relaxed) {
                    tracing::debug!("raw key events are arriving");
                }
                let keycode = event.detail;
                if let Some(&(_, modifier)) =
                    keys.modifiers.iter().find(|(code, _)| *code == keycode)
                {
                    if !input::is_injecting() {
                        modifiers.press(keycode, modifier);
                    }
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

                if modifiers.mask() != combo.modifiers {
                    // Fallback against a stale modifier state (e.g. Ctrl was already held before
                    // the listener started): check the X server's live keymap before dropping it.
                    if let Ok(cookie) = conn.query_keymap()
                        && let Ok(reply) = cookie.reply()
                    {
                        modifiers.sync_from_keymap(&reply.keys, &keys.modifiers);
                    }
                    if modifiers.mask() != combo.modifiers {
                        continue;
                    }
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
                if !input::is_injecting()
                    && keys.modifiers.iter().any(|(code, _)| *code == event.detail)
                {
                    modifiers.release(event.detail);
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

/// Warns when no raw key has arrived at all, which is the one failure the listener cannot report
/// on its own: it has no way to tell "nobody pressed anything" from "the events never arrive".
fn watch_delivery(heard: Arc<AtomicBool>) {
    let spawned = thread::Builder::new()
        .name("pt-hotkeys-watch".to_owned())
        .spawn(move || {
            thread::sleep(DELIVERY_GRACE);
            if !heard.load(Ordering::Relaxed) {
                tracing::debug!(
                    "no raw key events in the first {} s; set RUST_LOG=debug to see this while \
                     checking whether Ctrl+F reaches the window",
                    DELIVERY_GRACE.as_secs()
                );
            }
        });
    if let Err(error) = spawned {
        tracing::debug!(%error, "cannot start the hotkey watchdog");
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
        let keycode = input::game_keycode(conn, combo.keysym).map_err(|e| e.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_state_keeps_control_while_either_side_is_held() {
        let mut state = ModifierState::default();
        state.press(37, Combo::CONTROL);
        state.press(105, Combo::CONTROL);
        assert_eq!(state.mask(), Combo::CONTROL);

        state.release(105);
        assert_eq!(state.mask(), Combo::CONTROL);

        state.release(37);
        assert_eq!(state.mask(), 0);
    }

    #[test]
    fn combo_parses_and_displays_valid_specs_and_rejects_ctrl_c() {
        assert_eq!(Combo::parse("Ctrl+F").unwrap(), Combo::CTRL_F);
        assert_eq!(Combo::parse("control + d").unwrap(), Combo::CTRL_D);
        assert_eq!(Combo::CTRL_F.to_string(), "Ctrl+F");
        assert_eq!(Combo::CTRL_D.to_string(), "Ctrl+D");

        let combo = Combo::parse("ctrl+alt+shift+x").unwrap();
        assert_eq!(combo.modifiers, Combo::CONTROL | Combo::ALT | Combo::SHIFT);
        assert_eq!(combo.to_string(), "Ctrl+Alt+Shift+X");

        let f5 = Combo::parse("f5").unwrap();
        assert_eq!(f5.modifiers, 0);
        assert_eq!(f5.keysym, 0xffc2);
        assert_eq!(f5.to_string(), "F5");

        let digit = Combo::parse("Ctrl+0").unwrap();
        assert_eq!(digit.to_string(), "Ctrl+0");

        let err = Combo::parse("Ctrl+C").unwrap_err();
        assert!(err.contains("reserved"));
        assert!(Combo::parse("").is_err());
        assert!(Combo::parse("Ctrl+").is_err());
        assert!(Combo::parse("Super+F").is_err());
        assert!(Combo::parse("Ctrl+F13").is_err());
        assert!(Combo::parse("Ctrl+Space").is_err());
    }
}
