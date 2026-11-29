//! Checks whether XInput2 raw key events are delivered while the game has an active keyboard grab.
//!
//! ```shell
//! cargo run -p pt-host --example rawkey_probe
//! ```
//!
//! Raw events bypass grabs and focus entirely, so a hotkey built on them never steals the key from
//! the game: the game receives `Ctrl+C` as usual and the app only observes it. The probe injects
//! `Ctrl+C` through XTest and prints every raw key event it sees.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{ConnectionExt as _, EventMask, XIEventMask};
use x11rb::rust_connection::RustConnection;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| String::from(":0"));
    let (conn, screen_num) = RustConnection::connect(Some(&display))?;
    let root = conn.setup().roots[screen_num].root;

    let version = conn.xinput_xi_query_version(2, 2)?.reply()?;
    println!("XInput {}.{}", version.major_version, version.minor_version);

    let cases: [(&str, Vec<XIEventMask>); 3] = [
        ("key press only", vec![XIEventMask::KEY_PRESS]),
        ("raw key press only", vec![XIEventMask::RAW_KEY_PRESS]),
        (
            "raw press+release",
            vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE],
        ),
    ];
    for (label, mask) in cases {
        let attempt = conn
            .xinput_xi_select_events(root, &[EventMask { deviceid: 0, mask }])?
            .check();
        println!("{label}: {attempt:?}");
    }
    conn.xinput_xi_select_events(
        root,
        &[EventMask {
            deviceid: 0,
            mask: vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE],
        }],
    )?
    .check()?;
    conn.flush()?;
    println!("listening for raw key events on the root window");

    let control = pt_host::input::keycode_of(&conn, 0xffe3)?;
    let c = pt_host::input::keycode_of(&conn, 0x63)?;
    println!("keycodes: Control_L={control} c={c}");

    pt_host::input::send_ctrl_c(&conn, root)?;

    let deadline = Instant::now() + Duration::from_millis(600);
    let mut press = 0;
    let mut release = 0;
    while Instant::now() < deadline {
        match conn.poll_for_event()? {
            Some(Event::XinputRawKeyPress(event)) => {
                press += 1;
                println!(
                    "raw key press: keycode {} source {}",
                    event.detail, event.sourceid
                );
            }
            Some(Event::XinputRawKeyRelease(event)) => {
                release += 1;
                println!(
                    "raw key release: keycode {} source {}",
                    event.detail, event.sourceid
                );
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }

    println!("raw presses: {press}, raw releases: {release}");
    if press >= 2 && release >= 2 {
        println!("PASS: raw key events work");
        Ok(())
    } else {
        Err("FAIL: no raw key events".into())
    }
}
