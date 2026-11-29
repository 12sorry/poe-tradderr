//! Checks the global hotkey listener against the running game.
//!
//! ```shell
//! cargo run -p pt-host --example hotkey_probe
//! ```
//!
//! Starts the listener for `Ctrl+D` and `Ctrl+C`, then injects `Ctrl+D` and `Ctrl+C` through XTest.
//! The injection travels the same path as a real key press, so a firing listener proves the hotkey
//! works while the game holds its active keyboard grab.

use std::time::{Duration, Instant};

use pt_host::hotkey::{Combo, Hotkeys};
use x11rb::connection::Connection;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let display = std::env::var("DISPLAY").unwrap_or_else(|_| String::from(":0"));
    let hotkeys = Hotkeys::spawn(&display, &[Combo::CTRL_D, Combo::CTRL_C])?;
    let events = hotkeys.into_receiver();

    let (conn, screen_num) = RustConnection::connect(Some(&display))?;
    let root = conn.setup().roots[screen_num].root;

    println!("injecting Ctrl+D");
    send_ctrl(&conn, root, 0x64)?;
    println!("injecting Ctrl+C");
    send_ctrl(&conn, root, 0x63)?;

    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut seen = Vec::new();
    while Instant::now() < deadline && seen.len() < 2 {
        if let Ok(combo) = events.recv_timeout(Duration::from_millis(50)) {
            seen.push(combo);
        }
    }

    println!("received: {seen:?}");
    let d = seen.contains(&Combo::CTRL_D);
    let c = seen.contains(&Combo::CTRL_C);
    if d && c {
        println!("PASS: both hotkeys fire while the game is focused");
        Ok(())
    } else {
        Err(format!("FAIL: Ctrl+D={d}, Ctrl+C={c}").into())
    }
}

fn send_ctrl(
    conn: &RustConnection,
    root: x11rb::protocol::xproto::Window,
    keysym: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let control = pt_host::input::keycode_of(conn, 0xffe3)?;
    let key = pt_host::input::keycode_of(conn, keysym)?;
    for (kind, keycode) in [(2u8, control), (2, key), (3, key), (3, control)] {
        conn.xtest_fake_input(kind, keycode, x11rb::CURRENT_TIME, root, 0, 0, 0)?
            .check()?;
        conn.flush()?;
        std::thread::sleep(Duration::from_millis(4));
    }
    Ok(())
}
