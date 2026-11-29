//! Finding the X11 display the game lives on.
//!
//! On a Wayland session the game (Proton) is an X11 client served either by the compositor's own
//! XWayland or by `xwayland-satellite`, which may pick a display number that is not in our
//! environment. So we try `$DISPLAY` first and then every X socket in `/tmp/.X11-unix`.

use std::path::Path;

const SOCKET_DIR: &str = "/tmp/.X11-unix";

/// Candidate display names, most likely first.
pub fn candidates() -> Vec<String> {
    let mut displays = Vec::new();

    if let Ok(display) = std::env::var("DISPLAY")
        && !display.is_empty()
    {
        displays.push(display);
    }

    let mut numbers: Vec<u32> = std::fs::read_dir(Path::new(SOCKET_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let number = name.to_str()?.strip_prefix('X')?;
            number.parse().ok()
        })
        .collect();
    numbers.sort_unstable();

    for number in numbers {
        let display = format!(":{number}");
        if !displays.contains(&display) {
            displays.push(display);
        }
    }

    displays
}
