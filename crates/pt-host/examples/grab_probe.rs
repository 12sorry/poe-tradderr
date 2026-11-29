//! Checks whether an X11 key grab fires while the game has the focus.
//!
//! ```shell
//! cargo run -p pt-host --example grab_probe
//! ```
//!
//! Phase 1 focuses a window of our own, grabs `Ctrl+C` on the root window and injects `Ctrl+C`
//! through XTest: this proves the grab mechanism itself works on this X server.
//!
//! Phase 2 gives the focus back to the game window and repeats the injection: this proves whether
//! the game (Wine keeps an active keyboard grab, most likely) lets passive grabs through. If it
//! does not, the hotkey has to come from the compositor instead.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, InputFocus, ModMask, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

const TITLE: &str = "Path of Exile";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| String::from(":0"));
    let (conn, screen_num) = RustConnection::connect(Some(&display))?;
    let root = conn.setup().roots[screen_num].root;

    let control = pt_host::input::keycode_of(&conn, 0xffe3)?;
    let c = pt_host::input::keycode_of(&conn, 0x63)?;
    println!("keycodes: Control_L={control} c={c}");

    let game = pt_host::game::find(&conn, root, TITLE)?
        .ok_or("no game window found")?
        .id;

    conn.grab_key(
        false,
        root,
        ModMask::CONTROL,
        c,
        GrabMode::ASYNC,
        GrabMode::ASYNC,
    )?
    .check()?;
    conn.flush()?;
    println!("grabbed Ctrl+C on the root window");

    let helper = create_helper(&conn, root)?;
    focus(&conn, helper)?;

    let own = inject_and_wait(&conn, root, c)?;
    println!("phase 1 (our own window focused): grabbed = {own}");
    if !own {
        return Err("FAIL: the grab does not even fire for our own window".into());
    }

    focus(&conn, game)?;
    let with_game = inject_and_wait(&conn, root, c)?;
    println!("phase 2 (game focused): grabbed = {with_game}");

    let _ = conn.set_input_focus(InputFocus::PARENT, game, x11rb::CURRENT_TIME);
    let _ = conn.ungrab_key(c, root, ModMask::CONTROL);
    let _ = conn.flush();

    if with_game {
        println!("PASS: XGrabKey sees Ctrl+C with the game focused");
        Ok(())
    } else {
        println!("FAIL: with the game focused the key is consumed before the grab");
        Ok(())
    }
}

fn inject_and_wait(
    conn: &RustConnection,
    root: Window,
    keycode: u8,
) -> Result<bool, Box<dyn std::error::Error>> {
    pt_host::input::send_ctrl_c(conn, root)?;

    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        match conn.poll_for_event()? {
            Some(Event::KeyPress(event)) if event.detail == keycode => return Ok(true),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    Ok(false)
}

fn create_helper(
    conn: &RustConnection,
    root: Window,
) -> Result<Window, Box<dyn std::error::Error>> {
    let window = conn.generate_id()?;
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        window,
        root,
        20,
        20,
        200,
        100,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().event_mask(EventMask::KEY_PRESS | EventMask::STRUCTURE_NOTIFY),
    )?
    .check()?;
    conn.map_window(window)?.check()?;
    conn.flush()?;

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match conn.poll_for_event()? {
            Some(Event::MapNotify(_)) => break,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    Ok(window)
}

fn focus(conn: &RustConnection, window: Window) -> Result<(), Box<dyn std::error::Error>> {
    conn.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?
        .check()?;
    conn.flush()?;
    std::thread::sleep(Duration::from_millis(150));
    let focused = conn.get_input_focus()?.reply()?.focus;
    println!("focus is now {focused:#x} (asked for {window:#x})");
    Ok(())
}
