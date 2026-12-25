//! Global hotkeys using a hybrid `XGrabKey` (`GrabMode::SYNC`) + XInput2 raw-event fallback.
//!
//! When Path of Exile runs borderless under XWayland (e.g. `niri` + `xwayland-satellite`), passive
//! `XGrabKey` grabs on the root window intercept and *consume* hotkey chords (like `Shift+Space` or
//! `Ctrl+F`) before the game sees them — so the character does not dodge-roll or trigger in-game
//! binds. Using `GrabMode::SYNC` lets us check whether a PoE window is focused:
//!
//! - Game focused: `AllowEvents(AsyncKeyboard)` swallows the key press while keeping the passive
//!   grab active until physical `KeyRelease`. Only then does X11 end the grab and send
//!   `FocusIn(NotifyUngrab)` + `KeymapNotify` with the trigger key bit already cleared (calling
//!   `ungrab_keyboard` while `D`/`W`/`A`/`S` is still held causes Wine's `winex11.drv` to sync
//!   `GetAsyncKeyState` from `KeymapNotify` and move the character in PoE 2 WASD mode).
//! - Another X11 window focused: `AllowEvents(ReplayKeyboard)` forwards the keystroke transparently.
//! - Native Wayland windows: unaffected by X11 grabs.
//!
//! If `XGrabKey` fails (e.g. `BadAccess` because another overlay already owns the chord) or an
//! exclusive-fullscreen client holds an active grab, XInput2 `XI_RawKeyPress` acts as a fallback.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{ConnectionExt as _, EventMask, XIEventMask};
use x11rb::protocol::xproto::{
    self, Allow, Atom, ClientMessageEvent, ConnectionExt as _, GrabMode, KeyButMask, ModMask,
    Window,
};
use x11rb::rust_connection::RustConnection;

use crate::{Error, Result, clipboard, game, input};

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

    /// `Ctrl+D`, the upstream default (quick hold price check).
    pub const CTRL_D: Self = Self::new(Self::CONTROL, 0x0064);
    /// `Ctrl+Alt+D`, the pinned price-check default.
    pub const CTRL_ALT_D: Self = Self::new(Self::CONTROL | Self::ALT, 0x0064);
    /// `Ctrl+F`, the price-check hotkey.
    pub const CTRL_F: Self = Self::new(Self::CONTROL, 0x0066);
    /// `Ctrl+C`, the key the game itself uses to copy an item.
    pub const CTRL_C: Self = Self::new(Self::CONTROL, 0x0063);
    /// `Shift+Space`, the default hotkey for opening the settings panel.
    pub const SHIFT_SPACE: Self = Self::new(Self::SHIFT, 0x0020);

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

        let key_lower = key_part.to_lowercase();
        let keysym = match key_lower.as_str() {
            "`" | "~" | "ё" | "grave" | "backtick" | "tilde" => 0x0060,
            "-" | "minus" => 0x002d,
            "=" | "equal" => 0x003d,
            "[" => 0x005b,
            "]" => 0x005d,
            "\\" => 0x005c,
            ";" => 0x003b,
            "'" => 0x0027,
            "," => 0x002c,
            "." => 0x002e,
            "/" => 0x002f,
            "space" => {
                if modifiers == 0 {
                    return Err(format!(
                        "invalid hotkey {spec:?}: Space requires a modifier (e.g. Shift+Space)"
                    ));
                }
                0x0020
            }
            "tab" => {
                if modifiers == 0 {
                    return Err(format!(
                        "invalid hotkey {spec:?}: Tab requires a modifier (e.g. Ctrl+Tab)"
                    ));
                }
                0xff09
            }
            other if other.len() == 1 => {
                let byte = other.as_bytes()[0];
                if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
                    u32::from(byte)
                } else {
                    return Err(format!("invalid hotkey {spec:?}: unknown key {key_part:?}"));
                }
            }
            other => {
                if let Some(rest) = other.strip_prefix('f') {
                    match rest.parse::<u32>() {
                        Ok(num @ 1..=12) => 0xffbe + (num - 1),
                        _ => {
                            return Err(format!(
                                "invalid hotkey {spec:?}: unknown key {key_part:?}"
                            ));
                        }
                    }
                } else {
                    return Err(format!("invalid hotkey {spec:?}: unknown key {key_part:?}"));
                }
            }
        };

        let combo = Self::new(modifiers, keysym);
        if combo == Self::CTRL_C {
            return Err(String::from(
                "Ctrl+C is reserved for copying items from the game",
            ));
        }
        Ok(combo)
    }

    /// Returns true for modifier-only XKB keysyms (Shift, Control, Caps, Meta, Alt, Super, Hyper,
    /// ISO_Level3_Shift).
    pub fn is_modifier_keysym(keysym: u32) -> bool {
        matches!(keysym, 0xffe1..=0xffee | 0xfe03)
    }

    /// Builds a [`Combo`] from raw XKB modifier bits and a keysym, rejecting unsupported keys,
    /// bare `Space`/`Tab`, and `Ctrl+C`.
    pub fn from_xkb(modifiers: u16, keysym: u32) -> std::result::Result<Self, String> {
        let modifiers = modifiers & (Self::SHIFT | Self::CONTROL | Self::ALT);
        let normalized = match keysym {
            0x0041..=0x005a => keysym + 0x20,
            0x007e | 0x06a3 | 0x06b3 => 0x0060,
            0x0060
            | 0x002d
            | 0x003d
            | 0x005b
            | 0x005d
            | 0x005c
            | 0x003b
            | 0x0027
            | 0x002c
            | 0x002e
            | 0x002f
            | 0x0061..=0x007a
            | 0x0030..=0x0039
            | 0xffbe..=0xffc9 => keysym,
            0x0020 => {
                if modifiers == 0 {
                    return Err(String::from("Space requires a modifier (e.g. Shift+Space)"));
                }
                0x0020
            }
            0xff09 => {
                if modifiers == 0 {
                    return Err(String::from("Tab requires a modifier (e.g. Ctrl+Tab)"));
                }
                0xff09
            }
            other => return Err(format!("unsupported key (keysym {other:#x})")),
        };
        let combo = Self::new(modifiers, normalized);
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
            0x0020 => f.write_str("Space"),
            0xff09 => f.write_str("Tab"),
            0x0060 => f.write_str("`"),
            0x002d | 0x003d | 0x005b | 0x005d | 0x005c | 0x003b | 0x0027 | 0x002c | 0x002e
            | 0x002f => write!(f, "{}", char::from(self.keysym as u8)),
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

/// Event emitted when a registered hotkey fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyPress {
    pub combo: Combo,
    /// `true` when `XGrabKey` intercepted and swallowed the press before the game received it.
    pub consumed: bool,
}

/// Press or release event delivered by [`Hotkeys`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed(HotkeyPress),
    Released(Combo),
}

/// Modifiers we compare when matching grabbed `KeyPress` events (ignoring CapsLock, NumLock,
/// pointer buttons, and XKB layout group bits such as Russian `0x2000`).
const TRACKED_MOD_MASK: u16 = Combo::SHIFT | Combo::CONTROL | Combo::ALT | 0x40;

/// Keysyms of the modifier keys we track for the raw-event fallback.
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

/// Dedup window between an `XGrabKey` event and its sibling `XI_RawKeyPress`.
const GRAB_DEDUP_WINDOW: Duration = Duration::from_millis(100);

/// How long to wait for the first raw event before logging a debug hint.
const DELIVERY_GRACE: Duration = Duration::from_secs(20);

const ATOM_WAKE: &str = "PT_HOTKEYS_WAKE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrabScope {
    /// Intercept on every X11 window (used by probes such as `hotkey_probe` on `Xvfb`).
    AllWindows,
    /// Intercept only when Path of Exile 1 / 2 is focused; replay keys to other X11 windows.
    GameOnly,
}

/// Stops the hotkey listener and releases all `XGrabKey` registrations on drop.
pub struct HotkeysGuard {
    stopped: Arc<AtomicBool>,
    clear_holds: Arc<AtomicBool>,
    conn: Arc<RustConnection>,
    wake_window: Window,
    wake_atom: Atom,
    join: Option<thread::JoinHandle<()>>,
    detached: bool,
}

impl HotkeysGuard {
    /// Schedules clearing tracked `active_holds` and repeat-guard state on the listener thread.
    ///
    /// Needed when a Wayland overlay takes focus and observes the physical key release directly,
    /// because XWayland may not deliver the matching `XI_RawKeyRelease`.
    pub fn clear_holds(&self) {
        self.clear_holds.store(true, Ordering::SeqCst);
    }

    fn detach(mut self) {
        self.detached = true;
    }
}

impl Drop for HotkeysGuard {
    fn drop(&mut self) {
        if self.detached {
            return;
        }
        self.stopped.store(true, Ordering::SeqCst);
        let msg = ClientMessageEvent::new(32, self.wake_window, self.wake_atom, [0u32; 5]);
        let _ = self
            .conn
            .send_event(false, self.wake_window, xproto::EventMask::NO_EVENT, msg);
        let _ = self.conn.flush();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

/// Listens for global key combinations, preferring `XGrabKey` (`GrabMode::SYNC`) with an XInput2
/// raw-event fallback.
pub struct Hotkeys {
    guard: HotkeysGuard,
    events: Receiver<HotkeyEvent>,
}

struct ReadyInfo {
    conn: Arc<RustConnection>,
    wake_window: Window,
    wake_atom: Atom,
}

impl Hotkeys {
    /// Starts listening on `display`, consuming matching chords on all X11 windows.
    pub fn spawn(display: &str, combos: &[Combo]) -> Result<Self> {
        Self::spawn_scoped(display, combos, GrabScope::AllWindows)
    }

    /// Starts listening on `display`, consuming matching chords only when PoE 1 / 2 has focus and
    /// replaying them transparently to other X11 windows.
    pub fn spawn_for_game(display: &str, combos: &[Combo]) -> Result<Self> {
        Self::spawn_scoped(display, combos, GrabScope::GameOnly)
    }

    fn spawn_scoped(display: &str, combos: &[Combo], scope: GrabScope) -> Result<Self> {
        let (sender, events) = mpsc::channel();
        let (ready, ready_rx) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_worker = Arc::clone(&stopped);
        let clear_holds = Arc::new(AtomicBool::new(false));
        let clear_holds_worker = Arc::clone(&clear_holds);

        let handle = thread::Builder::new()
            .name("pt-hotkeys".to_owned())
            .spawn({
                let display = display.to_owned();
                let combos = combos.to_vec();
                move || {
                    listen(
                        &display,
                        &combos,
                        scope,
                        stopped_worker,
                        clear_holds_worker,
                        sender,
                        ready,
                    )
                }
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(info)) => Ok(Self {
                guard: HotkeysGuard {
                    stopped,
                    clear_holds,
                    conn: info.conn,
                    wake_window: info.wake_window,
                    wake_atom: info.wake_atom,
                    join: Some(handle),
                    detached: false,
                },
                events,
            }),
            Ok(Err(message)) => Err(Error::Hotkeys(message)),
            Err(_) => Err(Error::Hotkeys("timed out while connecting".to_owned())),
        }
    }

    /// Splits into a lifecycle guard (ungrabs on drop) and the [`HotkeyEvent`] stream.
    pub fn into_parts(self) -> (HotkeysGuard, Receiver<HotkeyEvent>) {
        (self.guard, self.events)
    }

    /// Hands the `Combo` press stream to a forwarding thread while keeping the listener alive.
    pub fn into_receiver(self) -> Receiver<Combo> {
        let (guard, events) = self.into_parts();
        guard.detach();
        let (tx, rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("pt-hotkeys-fwd".to_owned())
            .spawn(move || {
                for event in events {
                    if let HotkeyEvent::Pressed(press) = event
                        && tx.send(press.combo).is_err()
                    {
                        return;
                    }
                }
            });
        rx
    }
}

fn base_mod_mask(modifiers: u16) -> ModMask {
    let mut mask = ModMask::default();
    if modifiers & Combo::SHIFT != 0 {
        mask |= ModMask::SHIFT;
    }
    if modifiers & Combo::CONTROL != 0 {
        mask |= ModMask::CONTROL;
    }
    if modifiers & Combo::ALT != 0 {
        mask |= ModMask::M1;
    }
    mask
}

fn grab_mod_variants(modifiers: u16) -> [ModMask; 4] {
    let base = base_mod_mask(modifiers);
    [
        base,
        base | ModMask::LOCK,
        base | ModMask::M2,
        base | ModMask::LOCK | ModMask::M2,
    ]
}

fn clean_state_mask(state: KeyButMask) -> u16 {
    u16::from(state) & TRACKED_MOD_MASK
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

struct ComboEntry {
    combo: Combo,
    keycode: u8,
    grabbed: bool,
}

struct Keys {
    combos: Vec<ComboEntry>,
    modifiers: Vec<(u32, u16)>,
}

struct ListenerState<'a> {
    conn: &'a RustConnection,
    root: Window,
    scope: GrabScope,
    focus_atoms: &'a game::FocusAtoms,
    events: &'a mpsc::Sender<HotkeyEvent>,
    clear_holds: Arc<AtomicBool>,
    last_emit: Option<(Combo, Instant)>,
    last_grab_action: Option<(usize, Instant)>,
    active_holds: Vec<(Combo, u8)>,
}

impl ListenerState<'_> {
    fn drain_clear_holds(&mut self) {
        if self.clear_holds.swap(false, Ordering::SeqCst) {
            if !self.active_holds.is_empty() || self.last_emit.is_some() {
                tracing::debug!(
                    cleared = ?self.active_holds,
                    "cleared stale hotkey holds after Wayland release/hide"
                );
            }
            self.active_holds.clear();
            self.last_emit = None;
        }
    }

    fn record_hold(&mut self, combo: Combo, keycode: u8) {
        if !self.active_holds.iter().any(|(c, _)| *c == combo) {
            self.active_holds.push((combo, keycode));
        }
    }

    /// Handles a synchronous passive `XGrabKey` press.
    ///
    /// INVARIANT: every path MUST unfreeze the keyboard with `allow_events` + `flush`.
    fn handle_grab_press(&mut self, keys: &Keys, event: xproto::KeyPressEvent) -> bool {
        if input::is_injecting() {
            let _ = self.conn.allow_events(Allow::REPLAY_KEYBOARD, event.time);
            let _ = self.conn.flush();
            return true;
        }

        let state_mask = clean_state_mask(event.state);
        let Some((index, entry)) = keys.combos.iter().enumerate().find(|(_, entry)| {
            entry.keycode == event.detail && entry.combo.modifiers == state_mask
        }) else {
            let _ = self.conn.allow_events(Allow::REPLAY_KEYBOARD, event.time);
            let _ = self.conn.flush();
            return true;
        };

        self.last_grab_action = Some((index, Instant::now()));
        let should_consume = match self.scope {
            GrabScope::AllWindows => true,
            GrabScope::GameOnly => {
                game::focused_game(self.conn, self.root, self.focus_atoms).is_some()
            }
        };

        if should_consume {
            let _ = self.conn.allow_events(Allow::ASYNC_KEYBOARD, event.time);
            // For standalone keys (e.g. `` ` `` or `F5`), release the active grab immediately so
            // XTest `Ctrl+Alt+C` reaches PoE while the player keeps holding the key. For modified
            // chords (`Ctrl+D`, `Ctrl+Alt+D`), keep the passive grab until physical `KeyRelease`
            // so Wine does not receive `KeymapNotify` with `D` still set (WASD drift).
            if entry.combo.modifiers == 0 {
                let _ = self.conn.ungrab_keyboard(event.time);
            }
            let _ = self.conn.flush();
            if entry.combo.modifiers == 0
                && let Ok(cookie) = self.conn.get_input_focus()
            {
                // Sync barrier so Xwayland finishes `UngrabKeyboard` before `Host` injects
                // `Ctrl+Alt+C` on its separate X11 connection.
                let _ = cookie.reply();
            }

            // Suppress XKB auto-repeat re-triggers while the combo is still physically held
            // (already consumed above so the repeat does not leak to the game).
            self.drain_clear_holds();
            if self.active_holds.iter().any(|(c, _)| *c == entry.combo)
                && input::is_combo_held(self.conn, entry.combo)
            {
                tracing::debug!(
                    combo = ?entry.combo,
                    active_holds = ?self.active_holds,
                    "hotkey grab press suppressed (active_holds)"
                );
                return true;
            }
            if self
                .last_emit
                .is_some_and(|(other, at)| other == entry.combo && at.elapsed() < REPEAT_GUARD)
            {
                tracing::debug!(
                    combo = ?entry.combo,
                    "hotkey grab press suppressed (repeat guard)"
                );
                return true;
            }
            self.last_emit = Some((entry.combo, Instant::now()));
            self.record_hold(entry.combo, entry.keycode);
            tracing::debug!(combo = ?entry.combo, consumed = true, "hotkey pressed");
            if self
                .events
                .send(HotkeyEvent::Pressed(HotkeyPress {
                    combo: entry.combo,
                    consumed: true,
                }))
                .is_err()
            {
                return false;
            }
        } else {
            tracing::debug!(combo = ?entry.combo, "hotkey grab press replayed (game not focused)");
            let _ = self.conn.allow_events(Allow::REPLAY_KEYBOARD, event.time);
            let _ = self.conn.flush();
        }
        true
    }
}

fn listen(
    display: &str,
    combos: &[Combo],
    scope: GrabScope,
    stopped: Arc<AtomicBool>,
    clear_holds: Arc<AtomicBool>,
    events: mpsc::Sender<HotkeyEvent>,
    ready: mpsc::Sender<std::result::Result<ReadyInfo, String>>,
) {
    let (conn, root, wake_window, wake_atom, focus_atoms) = match init(display) {
        Ok(parts) => parts,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };
    let conn = Arc::new(conn);

    let mut keys = match resolve(&conn, combos) {
        Ok(keys) => keys,
        Err(message) => {
            let _ = conn.destroy_window(wake_window);
            let _ = conn.flush();
            let _ = ready.send(Err(message));
            return;
        }
    };
    grab_all(&conn, root, &mut keys);

    let _ = ready.send(Ok(ReadyInfo {
        conn: Arc::clone(&conn),
        wake_window,
        wake_atom,
    }));
    let heard = Arc::new(AtomicBool::new(false));
    watch_delivery(Arc::clone(&heard));

    let mut modifiers = ModifierState::default();
    let mut pending: VecDeque<Event> = VecDeque::new();
    let mut state = ListenerState {
        conn: &conn,
        root,
        scope,
        focus_atoms: &focus_atoms,
        events: &events,
        clear_holds,
        last_emit: None,
        last_grab_action: None,
        active_holds: Vec::new(),
    };

    loop {
        if stopped.load(Ordering::SeqCst) {
            break;
        }
        let event = match pending.pop_front() {
            Some(event) => event,
            None => match conn.wait_for_event() {
                Ok(event) => event,
                Err(error) => {
                    tracing::warn!(%error, "hotkey listener stopped");
                    break;
                }
            },
        };
        if stopped.load(Ordering::SeqCst) {
            break;
        }

        match event {
            Event::KeyPress(event) => {
                if !state.handle_grab_press(&keys, event) {
                    break;
                }
            }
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

                if !keys
                    .combos
                    .iter()
                    .any(|entry| u32::from(entry.keycode) == keycode)
                {
                    continue;
                }

                // Always sync against the live X keymap on a trigger press so neither a modifier
                // held before launch nor a physical release swallowed during `InjectGuard` can
                // leave stale state.
                if let Ok(cookie) = conn.query_keymap()
                    && let Ok(reply) = cookie.reply()
                {
                    modifiers.sync_from_keymap(&reply.keys, &keys.modifiers);
                }
                // Match BOTH keycode and modifier mask so combos sharing a key (e.g. `Ctrl+D` and
                // `Ctrl+Alt+D`) resolve to the right entry.
                let mod_mask = modifiers.mask();
                let Some((index, matched_combo, matched_keycode, grabbed)) = keys
                    .combos
                    .iter()
                    .enumerate()
                    .find(|(_, entry)| {
                        u32::from(entry.keycode) == keycode && entry.combo.modifiers == mod_mask
                    })
                    .map(|(index, entry)| (index, entry.combo, entry.keycode, entry.grabbed))
                else {
                    continue;
                };
                if state
                    .last_grab_action
                    .is_some_and(|(other, at)| other == index && at.elapsed() < GRAB_DEDUP_WINDOW)
                {
                    continue;
                }

                if grabbed {
                    // Zero-sleep sync barrier so any matching passive `KeyPress` is queued before
                    // we decide whether `XGrabKey` was preempted by an active grab.
                    if let Ok(cookie) = conn.get_input_focus() {
                        let _ = cookie.reply();
                    }
                    let mut keep_running = true;
                    while let Ok(Some(queued)) = conn.poll_for_event() {
                        match queued {
                            Event::KeyPress(press) => {
                                if !state.handle_grab_press(&keys, press) {
                                    keep_running = false;
                                    break;
                                }
                            }
                            other => pending.push_back(other),
                        }
                    }
                    if !keep_running {
                        break;
                    }
                    if state.last_grab_action.is_some_and(|(other, at)| {
                        other == index && at.elapsed() < GRAB_DEDUP_WINDOW
                    }) {
                        continue;
                    }
                }

                if scope == GrabScope::GameOnly
                    && game::focused_game(&conn, root, &focus_atoms).is_none()
                {
                    continue;
                }
                state.drain_clear_holds();
                if state.active_holds.iter().any(|(c, _)| *c == matched_combo)
                    && input::is_combo_held(&conn, matched_combo)
                {
                    tracing::debug!(
                        combo = ?matched_combo,
                        active_holds = ?state.active_holds,
                        "hotkey raw press suppressed (active_holds)"
                    );
                    continue;
                }
                if state.last_emit.is_some_and(|(other, at)| {
                    other == matched_combo && at.elapsed() < REPEAT_GUARD
                }) {
                    tracing::debug!(
                        combo = ?matched_combo,
                        "hotkey raw press suppressed (repeat guard)"
                    );
                    continue;
                }
                state.last_emit = Some((matched_combo, Instant::now()));
                state.record_hold(matched_combo, matched_keycode);
                tracing::debug!(combo = ?matched_combo, consumed = false, "hotkey pressed (raw fallback)");
                if events
                    .send(HotkeyEvent::Pressed(HotkeyPress {
                        combo: matched_combo,
                        consumed: false,
                    }))
                    .is_err()
                {
                    break;
                }
            }
            Event::XinputRawKeyRelease(event) => {
                let injecting = input::is_injecting();
                let released_mod_mask = keys
                    .modifiers
                    .iter()
                    .find(|(code, _)| *code == event.detail)
                    .map(|(_, mask)| *mask);
                if !injecting && released_mod_mask.is_some() {
                    modifiers.release(event.detail);
                }
                state.drain_clear_holds();
                if !state.active_holds.is_empty() {
                    let mut released = Vec::new();
                    state.active_holds.retain(|(combo, code)| {
                        let relevant = if combo.modifiers == 0 {
                            // Standalone trigger keycodes (e.g. `` ` ``) are never injected by
                            // `send_copy`, so process their physical release even during
                            // `InjectGuard`.
                            u32::from(*code) == event.detail
                        } else {
                            !injecting
                                && released_mod_mask.is_some_and(|mask| combo.modifiers & mask != 0)
                        };
                        let stale_prune = !injecting;
                        if (relevant || stale_prune) && !input::is_combo_held(&conn, *combo) {
                            released.push(*combo);
                            false
                        } else {
                            true
                        }
                    });
                    let mut closed = false;
                    for combo in released {
                        clear_emit_for(&mut state.last_emit, combo);
                        tracing::debug!(?combo, "hotkey hold released");
                        if events.send(HotkeyEvent::Released(combo)).is_err() {
                            closed = true;
                            break;
                        }
                    }
                    if closed {
                        break;
                    }
                }
            }
            Event::MappingNotify(_) => {
                // The keymap changed (layout switch), so the cached keycodes mean other keys now.
                ungrab_all(&conn, root, &keys);
                if let Ok(mut updated) = resolve(&conn, combos) {
                    grab_all(&conn, root, &mut updated);
                    keys = updated;
                    tracing::debug!("keymap changed, re-read the keycodes and re-grabbed");
                }
            }
            Event::ClientMessage(msg) if msg.window == wake_window => {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
            }
            Event::Error(error) => tracing::warn!(?error, "X11 error in the hotkey listener"),
            _ => {}
        }
    }

    ungrab_all(&conn, root, &keys);
    let _ = conn.destroy_window(wake_window);
    let _ = conn.flush();
}

fn clear_emit_for(last_emit: &mut Option<(Combo, Instant)>, released: Combo) {
    if last_emit.is_some_and(|(other, _)| other == released) {
        *last_emit = None;
    }
}

fn grab_all(conn: &RustConnection, root: Window, keys: &mut Keys) {
    for entry in &mut keys.combos {
        let variants = grab_mod_variants(entry.combo.modifiers);
        let mut acquired = Vec::with_capacity(variants.len());
        let mut failed = false;
        for variant in variants {
            let ok = conn
                .grab_key(
                    false,
                    root,
                    variant,
                    entry.keycode,
                    GrabMode::ASYNC,
                    GrabMode::SYNC,
                )
                .ok()
                .and_then(|cookie| cookie.check().ok())
                .is_some();
            if ok {
                acquired.push(variant);
            } else {
                failed = true;
                break;
            }
        }
        if failed {
            for variant in acquired {
                let _ = conn.ungrab_key(entry.keycode, root, variant);
            }
            entry.grabbed = false;
            tracing::info!(
                combo = %entry.combo,
                "XGrabKey unavailable; falling back to XInput2 raw events"
            );
        } else {
            entry.grabbed = true;
            tracing::info!(
                combo = %entry.combo,
                keycode = entry.keycode,
                "XGrabKey registered (sync intercept)"
            );
        }
    }
    let _ = conn.flush();
}

fn ungrab_all(conn: &RustConnection, root: Window, keys: &Keys) {
    for entry in &keys.combos {
        if !entry.grabbed {
            continue;
        }
        for variant in grab_mod_variants(entry.combo.modifiers) {
            let _ = conn.ungrab_key(entry.keycode, root, variant);
        }
    }
    let _ = conn.flush();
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

fn init(
    display: &str,
) -> std::result::Result<(RustConnection, Window, Window, Atom, game::FocusAtoms), String> {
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

    let wake_window = clipboard::create_helper_window(&conn, root).map_err(|e| e.to_string())?;
    let wake_atom = conn
        .intern_atom(false, ATOM_WAKE.as_bytes())
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?
        .atom;
    let focus_atoms = game::FocusAtoms::new(&conn).map_err(|e| e.to_string())?;
    conn.flush().map_err(|e| e.to_string())?;

    Ok((conn, root, wake_window, wake_atom, focus_atoms))
}

fn resolve(conn: &RustConnection, combos: &[Combo]) -> std::result::Result<Keys, String> {
    let mut resolved = Vec::with_capacity(combos.len());
    for combo in combos {
        let keycode = input::game_keycode(conn, combo.keysym).map_err(|e| e.to_string())?;
        resolved.push(ComboEntry {
            combo: *combo,
            keycode,
            grabbed: false,
        });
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
    fn grab_mod_variants_include_capslock_and_numlock() {
        assert_eq!(
            grab_mod_variants(0),
            [
                ModMask::default(),
                ModMask::LOCK,
                ModMask::M2,
                ModMask::LOCK | ModMask::M2,
            ]
        );
        assert_eq!(
            grab_mod_variants(Combo::SHIFT),
            [
                ModMask::SHIFT,
                ModMask::SHIFT | ModMask::LOCK,
                ModMask::SHIFT | ModMask::M2,
                ModMask::SHIFT | ModMask::LOCK | ModMask::M2,
            ]
        );
        assert_eq!(
            grab_mod_variants(Combo::CONTROL),
            [
                ModMask::CONTROL,
                ModMask::CONTROL | ModMask::LOCK,
                ModMask::CONTROL | ModMask::M2,
                ModMask::CONTROL | ModMask::LOCK | ModMask::M2,
            ]
        );
        let all = ModMask::SHIFT | ModMask::CONTROL | ModMask::M1;
        assert_eq!(
            grab_mod_variants(Combo::CONTROL | Combo::ALT | Combo::SHIFT),
            [
                all,
                all | ModMask::LOCK,
                all | ModMask::M2,
                all | ModMask::LOCK | ModMask::M2,
            ]
        );
    }

    #[test]
    fn clean_state_mask_ignores_lock_buttons_and_xkb_group_bits() {
        // Control (0x04) + CapsLock (0x02) + NumLock (0x10) + Button1 (0x100) + Russian group (0x2000)
        let dirty = KeyButMask::from(0x2116u16);
        assert_eq!(clean_state_mask(dirty), Combo::CONTROL);

        // Shift (0x01) + NumLock (0x10) + group 1 (0x2000)
        let shift_ru = KeyButMask::from(0x2011u16);
        assert_eq!(clean_state_mask(shift_ru), Combo::SHIFT);

        // Alt (0x08) + CapsLock (0x02)
        let alt_caps = KeyButMask::from(0x000au16);
        assert_eq!(clean_state_mask(alt_caps), Combo::ALT);
    }

    #[test]
    fn combo_parses_and_displays_valid_specs_and_rejects_ctrl_c() {
        assert_eq!(Combo::parse("Ctrl+F").unwrap(), Combo::CTRL_F);
        assert_eq!(Combo::parse("control + d").unwrap(), Combo::CTRL_D);
        assert_eq!(Combo::parse("Ctrl+Alt+D").unwrap(), Combo::CTRL_ALT_D);
        assert_eq!(Combo::CTRL_ALT_D.to_string(), "Ctrl+Alt+D");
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

        let shift_space = Combo::parse("Shift+Space").unwrap();
        assert_eq!(shift_space, Combo::SHIFT_SPACE);
        assert_eq!(shift_space.to_string(), "Shift+Space");
        assert_eq!(
            Combo::parse("Ctrl+Space").unwrap().to_string(),
            "Ctrl+Space"
        );
        assert_eq!(Combo::parse("Ctrl+Tab").unwrap().to_string(), "Ctrl+Tab");

        let backtick = Combo::parse("`").unwrap();
        assert_eq!(backtick, Combo::new(0, 0x0060));
        assert_eq!(backtick.to_string(), "`");
        assert_eq!(Combo::parse("ё").unwrap(), backtick);
        assert_eq!(Combo::parse("Ё").unwrap(), backtick);
        assert_eq!(Combo::parse("grave").unwrap(), backtick);
        assert_eq!(Combo::parse("~").unwrap(), backtick);
        assert_eq!(Combo::parse("Ctrl+`").unwrap().to_string(), "Ctrl+`");
        assert_eq!(Combo::parse("-").unwrap().to_string(), "-");

        let err = Combo::parse("Ctrl+C").unwrap_err();
        assert!(err.contains("reserved"));
        assert!(Combo::parse("").is_err());
        assert!(Combo::parse("Ctrl+").is_err());
        assert!(Combo::parse("Super+F").is_err());
        assert!(Combo::parse("Ctrl+F13").is_err());
        assert!(Combo::parse("Space").is_err());
        assert!(Combo::parse("Tab").is_err());
    }

    #[test]
    fn clear_emit_for_resets_only_matching_released_combo() {
        let backtick = Combo::new(0, 0x0060);
        let alt_backtick = Combo::new(Combo::ALT, 0x0060);
        let mut last_emit = Some((backtick, Instant::now()));

        clear_emit_for(&mut last_emit, alt_backtick);
        assert_eq!(last_emit.map(|(c, _)| c), Some(backtick));

        clear_emit_for(&mut last_emit, backtick);
        assert!(last_emit.is_none());
    }

    #[test]
    fn builds_combos_from_xkb_events() {
        assert!(Combo::is_modifier_keysym(0xffe1)); // Shift_L
        assert!(Combo::is_modifier_keysym(0xffe3)); // Control_L
        assert!(Combo::is_modifier_keysym(0xffe9)); // Alt_L
        assert!(Combo::is_modifier_keysym(0xfe03)); // ISO_Level3_Shift
        assert!(!Combo::is_modifier_keysym(0x0064));

        assert_eq!(Combo::from_xkb(Combo::CONTROL, 0x0044), Ok(Combo::CTRL_D));
        assert_eq!(Combo::from_xkb(0, 0x06a3), Ok(Combo::new(0, 0x0060))); // ё -> `
        assert_eq!(
            Combo::from_xkb(Combo::SHIFT, 0x0020),
            Ok(Combo::SHIFT_SPACE)
        );
        assert_eq!(Combo::from_xkb(0, 0xffc2).unwrap().to_string(), "F5");
        assert!(Combo::from_xkb(0, 0x0020).is_err());
        assert!(Combo::from_xkb(0, 0xff09).is_err());
        assert!(Combo::from_xkb(Combo::CONTROL, 0x0063).is_err());
        assert!(Combo::from_xkb(0, 0xff1b).is_err());
    }

    #[test]
    fn clear_holds_flag_resets_only_when_set() {
        let flag = Arc::new(AtomicBool::new(false));
        assert!(!flag.swap(false, Ordering::SeqCst));
        flag.store(true, Ordering::SeqCst);
        assert!(flag.swap(false, Ordering::SeqCst));
        assert!(!flag.swap(false, Ordering::SeqCst));
    }
}
