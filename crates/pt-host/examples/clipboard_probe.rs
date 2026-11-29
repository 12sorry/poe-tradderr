//! Debug tool for the clipboard bridge between X11 (the game) and Wayland (everything else).
//!
//! ```shell
//! cargo run -p pt-host --example clipboard_probe            # print what is in CLIPBOARD
//! cargo run -p pt-host --example clipboard_probe -- --set hi # set it, then read it back
//! ```

use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let mut args = std::env::args().skip(1);
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| String::from(":0"));
    let (conn, screen_num) = RustConnection::connect(Some(&display))?;
    let root = conn.setup().roots[screen_num].root;
    let window = pt_host::clipboard::create_helper_window(&conn, root)?;

    let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
    let before = conn.get_selection_owner(clipboard)?.reply()?.owner;
    println!("owner before: {before:#x} (our helper: {window:#x})");

    // Keep the owner alive for the whole probe: dropping it releases the selection.
    let mut owner = None;
    if let Some(flag) = args.next() {
        if flag != "--set" {
            return Err(format!("unknown flag {flag:?}").into());
        }
        let text = args.next().unwrap_or_default();
        let started = pt_host::clipboard::Owner::start(&display)?;
        started.set(text.clone());
        let after = conn.get_selection_owner(clipboard)?.reply()?.owner;
        println!("set {text:?}, owner after: {after:#x}");
        owner = Some(started);
    }

    match pt_host::clipboard::read(&conn, window)? {
        Some(text) => println!("read {} bytes: {text:?}", text.len()),
        None => println!("read: <empty or no text>"),
    }

    drop(owner);
    Ok(())
}
