//! Keyboard injection through XTest.
//!
//! The game is an X11 client, so XTest is enough: it sends events to whatever window has the input
//! focus in that X server, which is the game while the player is playing.

use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, Window};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::{Error, Result};

/// The game is a Windows build, so it reacts to the `C` keysym regardless of the host layout.
const KEYSYM_C: u32 = 0x0063;
const KEYSYM_CONTROL_L: u32 = 0xffe3;

/// Delay between the injected key events; Proton drops them when they arrive in one batch.
const KEY_DELAY: Duration = Duration::from_millis(4);

/// Sends `Ctrl+C`, which is how the game copies the hovered item.
pub fn send_ctrl_c(conn: &RustConnection, root: Window) -> Result<()> {
    let control = keycode_of(conn, KEYSYM_CONTROL_L)?;
    let c = keycode_of(conn, KEYSYM_C)?;

    press(conn, root, control)?;
    press(conn, root, c)?;
    release(conn, root, c)?;
    release(conn, root, control)?;

    conn.flush()?;
    Ok(())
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
