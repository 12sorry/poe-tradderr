//! Keyboard injection through XTest.
//!
//! The game is an X11 client, so XTest is enough: it sends events to whatever window has the input
//! focus in that X server, which is the game while the player is playing.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, Window};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::{Error, Result};

/// The game is a Windows build, so it reacts to the `C` keysym regardless of the host layout.
const KEYSYM_C: u32 = 0x0063;
const KEYSYM_CONTROL_L: u32 = 0xffe3;
const KEYSYM_CONTROL_R: u32 = 0xffe4;
const KEYSYM_SHIFT_L: u32 = 0xffe1;
const KEYSYM_SHIFT_R: u32 = 0xffe2;
const KEYSYM_ALT_L: u32 = 0xffe9;
const KEYSYM_ALT_R: u32 = 0xffea;

/// The physical keys, named the way the XKB keymap names positions rather than characters.
///
/// Row B, third key is `C` and row C, third key is `D` on every keyboard layout; only the symbol
/// the key produces changes. The names come from the standard XKB keycodes component.
pub const KEY_C: &str = "AB03";
pub const KEY_D: &str = "AC03";
pub const KEY_F: &str = "AC04";

/// The physical key that carries `keysym` on a US layout, for the handful of keys this app presses.
///
/// A layout does not have to include a Latin group at all: on a pure Russian layout the keysym
/// `d` is nowhere in the keymap, and a symbol lookup fails although the key is right there. The
/// game is a Windows build with its own keyboard handling, so what it needs is the physical key.
fn key_name_of(keysym: u32) -> Option<&'static str> {
    match keysym {
        0x0061 => Some("AC01"), // a
        0x0062 => Some("AB05"), // b
        0x0063 => Some(KEY_C),  // c
        0x0064 => Some(KEY_D),  // d
        0x0065 => Some("AD03"), // e
        0x0066 => Some(KEY_F),  // f
        0x0067 => Some("AC05"), // g
        0x0068 => Some("AC06"), // h
        0x0069 => Some("AD08"), // i
        0x006a => Some("AC07"), // j
        0x006b => Some("AC08"), // k
        0x006c => Some("AC09"), // l
        0x006d => Some("AB07"), // m
        0x006e => Some("AB06"), // n
        0x006f => Some("AD09"), // o
        0x0070 => Some("AD10"), // p
        0x0071 => Some("AD01"), // q
        0x0072 => Some("AD04"), // r
        0x0073 => Some("AC02"), // s
        0x0074 => Some("AD05"), // t
        0x0075 => Some("AD07"), // u
        0x0076 => Some("AB04"), // v
        0x0077 => Some("AD02"), // w
        0x0078 => Some("AB02"), // x
        0x0079 => Some("AD06"), // y
        0x007a => Some("AB01"), // z
        0x0031 => Some("AE01"), // 1
        0x0032 => Some("AE02"), // 2
        0x0033 => Some("AE03"), // 3
        0x0034 => Some("AE04"), // 4
        0x0035 => Some("AE05"), // 5
        0x0036 => Some("AE06"), // 6
        0x0037 => Some("AE07"), // 7
        0x0038 => Some("AE08"), // 8
        0x0039 => Some("AE09"), // 9
        0x0030 => Some("AE10"), // 0
        0x0060 => Some("TLDE"), // ` / ~ / ё
        0x002d => Some("AE11"), // -
        0x003d => Some("AE12"), // =
        0x005b => Some("AD11"), // [
        0x005d => Some("AD12"), // ]
        0x005c => Some("BKSL"), // \
        0x003b => Some("AC10"), // ;
        0x0027 => Some("AC11"), // '
        0x002c => Some("AB08"), // ,
        0x002e => Some("AB09"), // .
        0x002f => Some("AB10"), // /
        0x0020 => Some("SPCE"), // Space
        0xff09 => Some("TAB"),  // Tab
        0xffbe => Some("FK01"), // F1
        0xffbf => Some("FK02"), // F2
        0xffc0 => Some("FK03"), // F3
        0xffc1 => Some("FK04"), // F4
        0xffc2 => Some("FK05"), // F5
        0xffc3 => Some("FK06"), // F6
        0xffc4 => Some("FK07"), // F7
        0xffc5 => Some("FK08"), // F8
        0xffc6 => Some("FK09"), // F9
        0xffc7 => Some("FK10"), // F10
        0xffc8 => Some("FK11"), // F11
        0xffc9 => Some("FK12"), // F12
        _ => None,
    }
}

/// Step between pressing separate modifier keys.
const MODIFIER_STEP_DELAY: Duration = Duration::from_millis(4);
/// Step between releasing separate modifier keys after `C` has already been released.
const MODIFIER_RELEASE_DELAY: Duration = Duration::from_millis(2);
/// Settle time after pressing modifier(s) before pressing `C`.
const MODIFIER_SETTLE_DELAY: Duration = Duration::from_millis(14);
/// Hold time between pressing `C` and releasing `C`.
const KEY_HOLD_DELAY: Duration = Duration::from_millis(14);

/// Cached physical keycodes used by `send_copy_with` so every capture avoids 5+ X11 round trips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyKeycodes {
    pub ctrl_l: u8,
    pub ctrl_r: Option<u8>,
    pub alt_l: Option<u8>,
    pub alt_r: Option<u8>,
    pub c: u8,
}

/// Resolves the X11 keycodes needed for plain and advanced item-copy chords.
pub fn resolve_copy_keycodes(conn: &RustConnection) -> Result<CopyKeycodes> {
    Ok(CopyKeycodes {
        ctrl_l: keycode_of(conn, KEYSYM_CONTROL_L)?,
        ctrl_r: keycode_of(conn, KEYSYM_CONTROL_R).ok(),
        alt_l: keycode_of(conn, KEYSYM_ALT_L).ok(),
        alt_r: keycode_of(conn, KEYSYM_ALT_R).ok(),
        c: game_keycode(conn, KEYSYM_C)?,
    })
}

/// Tracks active XTest injections so the raw-event hotkey listener can ignore synthetic modifier
/// transitions we generated ourselves.
static INJECTING: AtomicUsize = AtomicUsize::new(0);

struct InjectGuard;

impl InjectGuard {
    fn enter() -> Self {
        INJECTING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for InjectGuard {
    fn drop(&mut self) {
        INJECTING.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn is_injecting() -> bool {
    INJECTING.load(Ordering::SeqCst) > 0
}

pub(crate) fn is_key_down(keymap: &[u8; 32], keycode: u8) -> bool {
    let byte = (keycode / 8) as usize;
    let bit = 1u8 << (keycode % 8);
    keymap[byte] & bit != 0
}

/// Waits briefly until `keysym` (the hotkey trigger, e.g. `D` or `F`) is physically released so
/// X11 terminates the passive `XGrabKey` cleanly (with the trigger bit cleared in `KeymapNotify`)
/// and the game does not see `Ctrl+<trigger>+C` when we inject the copy chord.
pub fn wait_key_released(conn: &RustConnection, keysym: u32, max_wait: Duration) {
    let Ok(keycode) = game_keycode(conn, keysym) else {
        return;
    };
    let deadline = std::time::Instant::now() + max_wait;
    let mut waited = false;
    loop {
        let Ok(cookie) = conn.query_keymap() else {
            return;
        };
        let Ok(reply) = cookie.reply() else {
            return;
        };
        if !is_key_down(&reply.keys, keycode) {
            if waited {
                // Give Wine a moment to process `FocusIn(NotifyUngrab)` + `KeymapNotify` before
                // XTest injects `Ctrl+Alt+C`.
                std::thread::sleep(Duration::from_millis(6));
            }
            return;
        }
        if std::time::Instant::now() >= deadline {
            return;
        }
        waited = true;
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Sends `Ctrl+C`, which is how the game copies the hovered item.
pub fn send_ctrl_c(conn: &RustConnection, root: Window) -> Result<()> {
    send_copy(conn, root, false)
}

fn keys_any_down(conn: &RustConnection, primary: u8, secondary: Option<u8>) -> bool {
    let keymap = conn
        .query_keymap()
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.keys)
        .unwrap_or([0; 32]);
    is_key_down(&keymap, primary) || secondary.is_some_and(|code| is_key_down(&keymap, code))
}

/// Returns `true` while the hold portion of `combo` is physically down: all required modifier
/// bits (either left or right side) for modified chords, or the key itself for standalone keys
/// such as `` ` `` or `F5`.
pub fn is_combo_held(conn: &RustConnection, combo: crate::hotkey::Combo) -> bool {
    let Ok(cookie) = conn.query_keymap() else {
        return false;
    };
    let Ok(reply) = cookie.reply() else {
        return false;
    };
    let keymap = reply.keys;
    if combo.modifiers == 0 {
        return game_keycode(conn, combo.keysym).is_ok_and(|keycode| is_key_down(&keymap, keycode));
    }
    let any_down = |l: u32, r: u32| {
        keycode_of(conn, l).is_ok_and(|code| is_key_down(&keymap, code))
            || keycode_of(conn, r).is_ok_and(|code| is_key_down(&keymap, code))
    };
    if combo.modifiers & crate::hotkey::Combo::CONTROL != 0
        && !any_down(KEYSYM_CONTROL_L, KEYSYM_CONTROL_R)
    {
        return false;
    }
    if combo.modifiers & crate::hotkey::Combo::SHIFT != 0
        && !any_down(KEYSYM_SHIFT_L, KEYSYM_SHIFT_R)
    {
        return false;
    }
    if combo.modifiers & crate::hotkey::Combo::ALT != 0 && !any_down(KEYSYM_ALT_L, KEYSYM_ALT_R) {
        return false;
    }
    true
}

/// Sends `Ctrl+C` (plain) or `Ctrl+Alt+C` (advanced modifier tiers/crafted/fractured headers).
///
/// When the user is physically holding `Ctrl` (or `Alt`), injecting a release for that modifier
/// would desync the modifier state and turn the next hotkey into a plain key press. Querying the
/// X keymap lets us inject only the keys that are not already down.
pub fn send_copy(conn: &RustConnection, root: Window, advanced: bool) -> Result<()> {
    let keys = resolve_copy_keycodes(conn)?;
    send_copy_with(conn, root, advanced, keys)
}

/// Sends `Ctrl+C` (plain) or `Ctrl+Alt+C` (advanced) using pre-resolved [`CopyKeycodes`].
pub fn send_copy_with(
    conn: &RustConnection,
    root: Window,
    advanced: bool,
    keys: CopyKeycodes,
) -> Result<()> {
    let ctrl_l = keys.ctrl_l;
    let ctrl_r = keys.ctrl_r;
    let alt_l = if advanced { keys.alt_l } else { None };
    let alt_r = if advanced { keys.alt_r } else { None };
    let c = keys.c;

    let keymap = conn
        .query_keymap()
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.keys)
        .unwrap_or([0; 32]);
    let ctrl_held =
        is_key_down(&keymap, ctrl_l) || ctrl_r.is_some_and(|code| is_key_down(&keymap, code));
    let alt_held = alt_l.is_some_and(|code| is_key_down(&keymap, code))
        || alt_r.is_some_and(|code| is_key_down(&keymap, code));

    let _guard = InjectGuard::enter();
    let mut pressed_ctrl = false;
    let mut pressed_alt: Option<u8> = None;

    if !ctrl_held {
        fake_key(conn, root, KEY_PRESS_EVENT, ctrl_l)?;
        pressed_ctrl = true;
    }
    if advanced && !alt_held {
        let alt = alt_l.ok_or(Error::Keycode(KEYSYM_ALT_L))?;
        if pressed_ctrl {
            std::thread::sleep(MODIFIER_STEP_DELAY);
        }
        fake_key(conn, root, KEY_PRESS_EVENT, alt)?;
        pressed_alt = Some(alt);
    }
    if pressed_ctrl || pressed_alt.is_some() {
        std::thread::sleep(MODIFIER_SETTLE_DELAY);
    }

    // Re-check physical Ctrl right before tapping C: if the user lifted Ctrl while Alt was settling,
    // press Ctrl_L so we never send a bare Alt+C chord.
    if !pressed_ctrl && pressed_alt.is_some() && !keys_any_down(conn, ctrl_l, ctrl_r) {
        fake_key(conn, root, KEY_PRESS_EVENT, ctrl_l)?;
        pressed_ctrl = true;
        std::thread::sleep(MODIFIER_SETTLE_DELAY);
    }
    // Likewise, if the user held Ctrl+Alt+D and lifted Alt while Ctrl settled, re-press Alt_L so
    // an advanced copy still sends Ctrl+Alt+C.
    if advanced
        && pressed_alt.is_none()
        && pressed_ctrl
        && let Some(alt) = alt_l
        && !keys_any_down(conn, alt, alt_r)
    {
        fake_key(conn, root, KEY_PRESS_EVENT, alt)?;
        pressed_alt = Some(alt);
        std::thread::sleep(MODIFIER_SETTLE_DELAY);
    }

    fake_key(conn, root, KEY_PRESS_EVENT, c)?;
    std::thread::sleep(KEY_HOLD_DELAY);
    fake_key(conn, root, KEY_RELEASE_EVENT, c)?;

    if let Some(alt) = pressed_alt {
        std::thread::sleep(MODIFIER_RELEASE_DELAY);
        fake_key(conn, root, KEY_RELEASE_EVENT, alt)?;
    }
    if pressed_ctrl {
        std::thread::sleep(MODIFIER_RELEASE_DELAY);
        fake_key(conn, root, KEY_RELEASE_EVENT, ctrl_l)?;
    }

    conn.flush()?;
    Ok(())
}

/// The keycode of the physical key `name` in the current XKB keymap.
///
/// Key names are four characters and are stored in keycode order, so the name's index plus
/// `first_key` is the keycode. A server without XKB reports no names, which is not an error worth
/// distinguishing from "this keymap has no such key".
pub fn keycode_named(conn: &RustConnection, name: &str) -> Result<u8> {
    let missing = || Error::KeyName(name.to_owned());
    // XKB refuses every request until the client has agreed on a version, and the refusal is a
    // `BadAccess` that says nothing about the key; the handshake is one round trip and cheap
    // enough to do beside the lookup itself.
    let supported = conn
        .xkb_use_extension(1, 0)
        .map_err(|_| missing())?
        .reply()
        .map(|reply| reply.supported)
        .unwrap_or(false);
    if !supported {
        return Err(missing());
    }

    let reply = conn
        .xkb_get_names(xkb::ID::USE_CORE_KBD.into(), xkb::NameDetail::KEY_NAMES)
        .map_err(|_| missing())?
        .reply()
        .map_err(|_| missing())?;

    let names = reply.value_list.key_names.ok_or_else(missing)?;

    let wanted: [u8; 4] = name.as_bytes().try_into().unwrap_or_default();
    names
        .iter()
        .position(|key| key.name == wanted)
        .map(|index| reply.first_key + index as u8)
        .ok_or_else(missing)
}

/// The keycode of the key that carries `keysym`, going by physical position first and by symbol
/// second.
pub fn game_keycode(conn: &RustConnection, keysym: u32) -> Result<u8> {
    let physical = key_name_of(keysym).and_then(|name| keycode_named(conn, name).ok());
    // `keycode_of` is a round trip, so it stays a closure and only runs when the name gave nothing.
    choose_keycode(physical, || keycode_of(conn, keysym))
}

/// Picks the physical keycode when the keymap has the key, and asks for the symbol otherwise.
fn choose_keycode(physical: Option<u8>, symbol: impl FnOnce() -> Result<u8>) -> Result<u8> {
    match physical {
        Some(keycode) => Ok(keycode),
        None => symbol(),
    }
}

/// Translates a keysym into a keycode of the current keymap.
pub fn keycode_of(conn: &RustConnection, keysym: u32) -> Result<u8> {
    let setup = conn.setup();
    let min_keycode = setup.min_keycode;
    let count = setup.max_keycode - setup.min_keycode + 1;

    let reply = conn.get_keyboard_mapping(min_keycode, count)?.reply()?;
    let per_keycode = usize::from(reply.keysyms_per_keycode);
    if per_keycode == 0 {
        return Err(Error::Keycode(keysym));
    }

    reply
        .keysyms
        .chunks(per_keycode)
        .position(|keysyms| keysyms.contains(&keysym))
        .map(|index| min_keycode + index as u8)
        .ok_or(Error::Keycode(keysym))
}

fn fake_key(conn: &RustConnection, root: Window, kind: u8, keycode: u8) -> Result<()> {
    conn.xtest_fake_input(kind, keycode, x11rb::CURRENT_TIME, root, 0, 0, 0)?
        .check()?;
    conn.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_the_app_presses_have_physical_names() {
        // Row B third key and row C third key: the same position on every layout.
        assert_eq!(key_name_of(KEYSYM_C), Some(KEY_C));
        assert_eq!(key_name_of(0x0064), Some(KEY_D));
        assert_eq!(key_name_of(0x0066), Some(KEY_F));
        assert_eq!(key_name_of(0x0031), Some("AE01"));
        assert_eq!(key_name_of(0x0030), Some("AE10"));
        assert_eq!(key_name_of(0x0060), Some("TLDE"));
        assert_eq!(key_name_of(0x0020), Some("SPCE"));
        assert_eq!(key_name_of(0xffbe), Some("FK01"));
        assert_eq!(key_name_of(0xffc9), Some("FK12"));
        // Control is looked up by symbol: every layout carries it, and it is not a letter.
        assert_eq!(key_name_of(KEYSYM_CONTROL_L), None);
    }

    #[test]
    fn the_physical_key_wins_over_the_symbol() {
        assert_eq!(choose_keycode(Some(54), || Ok(99)).unwrap(), 54);
    }

    #[test]
    fn a_layout_without_the_symbol_still_finds_the_key() {
        // The regression: a pure Russian layout has no `d` keysym anywhere, so the symbol lookup
        // fails and the injection used to give up instead of pressing the key that is right there.
        assert_eq!(
            choose_keycode(Some(40), || Err(Error::Keycode(0x0064))).unwrap(),
            40
        );
    }

    #[test]
    fn an_unnamed_key_falls_back_to_its_symbol() {
        assert_eq!(choose_keycode(None, || Ok(27)).unwrap(), 27);
        assert!(choose_keycode(None, || Err(Error::Keycode(0x0063))).is_err());
    }

    #[test]
    fn is_key_down_checks_the_right_bit() {
        let mut keymap = [0u8; 32];
        keymap[37 / 8] |= 1 << (37 % 8);
        assert!(is_key_down(&keymap, 37));
        assert!(!is_key_down(&keymap, 36));
        assert!(!is_key_down(&keymap, 38));
    }
}
