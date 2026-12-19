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
        0x0063 => Some(KEY_C),
        0x0064 => Some(KEY_D),
        0x0066 => Some(KEY_F),
        _ => None,
    }
}

/// Delay between the injected key events; Proton drops them when they arrive in one batch.
const KEY_DELAY: Duration = Duration::from_millis(4);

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

/// Sends `Ctrl+C`, which is how the game copies the hovered item.
///
/// When the user is physically holding `Ctrl` (e.g. pressing `Ctrl+F` repeatedly), injecting a
/// `Control` release would desync the modifier state and turn the next `Ctrl+F` into a plain `F`.
/// Querying the X keymap lets us send only `C` while `Ctrl` is already down.
pub fn send_ctrl_c(conn: &RustConnection, root: Window) -> Result<()> {
    let ctrl_l = keycode_of(conn, KEYSYM_CONTROL_L)?;
    let ctrl_r = keycode_of(conn, 0xffe4).ok();
    let c = game_keycode(conn, KEYSYM_C)?;

    let keymap = conn
        .query_keymap()
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.keys)
        .unwrap_or([0; 32]);
    let ctrl_held =
        is_key_down(&keymap, ctrl_l) || ctrl_r.is_some_and(|code| is_key_down(&keymap, code));

    let _guard = InjectGuard::enter();
    if ctrl_held {
        press(conn, root, c)?;
        release(conn, root, c)?;
    } else {
        press(conn, root, ctrl_l)?;
        press(conn, root, c)?;
        release(conn, root, c)?;
        release(conn, root, ctrl_l)?;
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

fn press(conn: &RustConnection, root: Window, keycode: u8) -> Result<()> {
    fake_key(conn, root, KEY_PRESS_EVENT, keycode)?;
    std::thread::sleep(KEY_DELAY);
    Ok(())
}

fn release(conn: &RustConnection, root: Window, keycode: u8) -> Result<()> {
    fake_key(conn, root, KEY_RELEASE_EVENT, keycode)?;
    std::thread::sleep(KEY_DELAY);
    Ok(())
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
