//! Self-test for the XTest key injection.
//!
//! Creates a small X11 window, focuses it, injects `Ctrl+C` and checks that the key events
//! arrive in the right order with the right modifiers:
//!
//! ```shell
//! cargo run -p pt-host --example xtest_probe
//! ```
//!
//! It needs a reachable `DISPLAY` (a real Xwayland session or `Xvfb`), and it gives the focus back
//! to whatever window had it before.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, KeyButMask, WindowClass,
};
use x11rb::rust_connection::RustConnection;

const WIDTH: u16 = 240;
const HEIGHT: u16 = 120;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| String::from(":0"));
    let (conn, screen_num) = RustConnection::connect(Some(&display))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let window = conn.generate_id()?;
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        WIDTH,
        HEIGHT,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .background_pixel(screen.white_pixel)
            .event_mask(
                EventMask::KEY_PRESS | EventMask::KEY_RELEASE | EventMask::STRUCTURE_NOTIFY,
            ),
    )?
    .check()?;
    conn.map_window(window)?.check()?;
    conn.flush()?;

    wait_for_map(&conn)?;

    let previous = conn.get_input_focus()?.reply()?.focus;
    conn.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?
        .check()?;
    conn.flush()?;

    // Give the server a moment to move the focus before the fake keys are queued.
    std::thread::sleep(Duration::from_millis(120));
    let focused = conn.get_input_focus()?.reply()?.focus;
    if focused != window {
        eprintln!("focus stayed on {focused:#x}, expected our window {window:#x}");
        return Err("cannot focus the probe window".into());
    }

    pt_host::input::send_ctrl_c(&conn, root)?;

    // The modifier state is updated *after* the press of the modifier itself, so the Control
    // press arrives with a clean state and its release still reports Control as held.
    // Go by the physical key, exactly like the game path does: on a layout without a Latin group
    // the `c` keysym is not in the keymap at all, and only the position is left.
    let named = pt_host::input::keycode_named(&conn, pt_host::input::KEY_C)?;
    let c = pt_host::input::game_keycode(&conn, 0x63)?;
    println!("physical C is keycode {named}, the game path uses {c}");
    if named != c {
        return Err(format!("the physical C key resolves to {named}, not {c}").into());
    }
    // On a Latin keymap the symbol and the position must agree; on a layout without a Latin group
    // the symbol lookup fails, which is the whole reason the physical lookup exists.
    match pt_host::input::keycode_of(&conn, 0x63) {
        Ok(symbol) if symbol != named => {
            return Err(format!("the `c` symbol is keycode {symbol}, not {named}").into());
        }
        _ => {}
    }
    let expected = [
        (true, pt_host::input::keycode_of(&conn, 0xffe3)?, false),
        (true, c, true),
        (false, c, true),
        (false, pt_host::input::keycode_of(&conn, 0xffe3)?, true),
    ];

    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(800);
    while seen.len() < expected.len() && Instant::now() < deadline {
        if let Some(event) = conn.poll_for_event()? {
            if let x11rb::protocol::Event::KeyPress(event) = event {
                seen.push((
                    true,
                    event.detail,
                    event.state.contains(KeyButMask::CONTROL),
                ));
            } else if let x11rb::protocol::Event::KeyRelease(event) = event {
                seen.push((
                    false,
                    event.detail,
                    event.state.contains(KeyButMask::CONTROL),
                ));
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    if focused != previous && previous != x11rb::NONE {
        let _ = conn.set_input_focus(InputFocus::PARENT, previous, x11rb::CURRENT_TIME);
        let _ = conn.flush();
    }

    println!("expected: {expected:?}");
    println!("received: {seen:?}");
    if seen == expected {
        println!("PASS: Ctrl+C reached the focused X11 window");
        Ok(())
    } else {
        Err("the injected keys did not arrive as expected".into())
    }
}

fn wait_for_map(conn: &RustConnection) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Some(event) = conn.poll_for_event()? {
            if matches!(event, x11rb::protocol::Event::MapNotify(_)) {
                return Ok(());
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Err("the probe window was never mapped".into())
}
