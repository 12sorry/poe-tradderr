//! The game window: lookup by title/class, geometry, focus state.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, MapState, Window};
use x11rb::rust_connection::RustConnection;

use crate::Result;

/// Titles/classes produced by Proton for Path of Exile, besides the configured title.
const GAME_CLASSES: [&str; 3] = ["path of exile", "pathofexile", "steam_app_238960"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowGeometry {
    /// Absolute position on the screen, in X11 pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowGeometry {
    pub fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

#[derive(Debug, Clone)]
pub struct GameWindow {
    pub id: Window,
    pub title: String,
    pub class: Option<String>,
    pub geometry: WindowGeometry,
}

impl GameWindow {
    /// Re-reads the geometry, returning `Error::GameWindowGone` if the window disappeared.
    pub fn refresh(&mut self, conn: &RustConnection) -> Result<()> {
        let geometry = conn.get_geometry(self.id)?.reply()?;
        let translated = conn
            .translate_coordinates(self.id, conn.setup().roots[0].root, 0, 0)?
            .reply()?;

        self.geometry = WindowGeometry {
            x: i32::from(translated.dst_x),
            y: i32::from(translated.dst_y),
            width: u32::from(geometry.width),
            height: u32::from(geometry.height),
        };
        Ok(())
    }
}

/// Finds the largest mapped window matching the game title or class.
pub fn find(conn: &RustConnection, root: Window, needle: &str) -> Result<Option<GameWindow>> {
    let atoms = Atoms::new(conn)?;
    let tree = conn.query_tree(root)?.reply()?;
    let needle = needle.to_lowercase();

    let mut best: Option<GameWindow> = None;

    for window in tree.children {
        let Ok(attributes) = conn.get_window_attributes(window)?.reply() else {
            continue;
        };
        if attributes.map_state != MapState::VIEWABLE {
            continue;
        }

        let Ok(geometry) = conn.get_geometry(window)?.reply() else {
            continue;
        };
        if geometry.width == 0 || geometry.height == 0 {
            continue;
        }

        let title = window_title(conn, window, &atoms)
            .ok()
            .flatten()
            .unwrap_or_default();
        let class = window_class(conn, window).ok().flatten();

        if !matches_game(&needle, &title, class.as_deref()) {
            continue;
        }

        let Ok(translated) = conn.translate_coordinates(window, root, 0, 0)?.reply() else {
            continue;
        };

        let candidate = GameWindow {
            id: window,
            title,
            class,
            geometry: WindowGeometry {
                x: i32::from(translated.dst_x),
                y: i32::from(translated.dst_y),
                width: u32::from(geometry.width),
                height: u32::from(geometry.height),
            },
        };

        if best
            .as_ref()
            .is_none_or(|best| candidate.geometry.area() > best.geometry.area())
        {
            best = Some(candidate);
        }
    }

    Ok(best)
}

/// Whether the window still exists.
pub fn exists(conn: &RustConnection, window: Window) -> Result<bool> {
    Ok(conn.get_window_attributes(window)?.reply().is_ok())
}

/// Whether `window` has the input focus, directly or through a child window.
pub fn is_focused(conn: &RustConnection, root: Window, window: Window) -> Result<bool> {
    let atoms = Atoms::new(conn)?;

    if let Ok(reply) = conn
        .get_property(false, root, atoms.net_active_window, AtomEnum::WINDOW, 0, 1)?
        .reply()
        && reply.format == 32
        && reply
            .value32()
            .is_some_and(|mut values| values.any(|active| active == window))
    {
        return Ok(true);
    }

    let focus = conn.get_input_focus()?.reply()?.focus;

    is_self_or_descendant(conn, focus, window)
}

fn is_self_or_descendant(
    conn: &RustConnection,
    mut candidate: Window,
    ancestor: Window,
) -> Result<bool> {
    for _ in 0..16 {
        if candidate == ancestor {
            return Ok(true);
        }
        if candidate == x11rb::NONE {
            return Ok(false);
        }
        let Ok(tree) = conn.query_tree(candidate)?.reply() else {
            return Ok(false);
        };
        candidate = tree.parent;
    }
    Ok(false)
}

fn matches_game(needle: &str, title: &str, class: Option<&str>) -> bool {
    if !needle.is_empty() && title.to_lowercase().contains(needle) {
        return true;
    }
    match class {
        Some(class) => {
            let class = class.to_lowercase();
            GAME_CLASSES.iter().any(|known| class.contains(known))
        }
        None => false,
    }
}

struct Atoms {
    net_wm_name: Atom,
    net_active_window: Atom,
}

impl Atoms {
    fn new(conn: &RustConnection) -> Result<Self> {
        Ok(Self {
            net_wm_name: intern(conn, "_NET_WM_NAME")?,
            net_active_window: intern(conn, "_NET_ACTIVE_WINDOW")?,
        })
    }
}

fn intern(conn: &RustConnection, name: &str) -> Result<Atom> {
    Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

fn window_title(conn: &RustConnection, window: Window, atoms: &Atoms) -> Result<Option<String>> {
    if let Ok(reply) = conn
        .get_property(
            false,
            window,
            atoms.net_wm_name,
            AtomEnum::ANY,
            0,
            u32::MAX / 4,
        )?
        .reply()
        && reply.format == 8
        && !reply.value.is_empty()
    {
        return Ok(Some(String::from_utf8_lossy(&reply.value).into_owned()));
    }

    let reply = conn
        .get_property(
            false,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::ANY,
            0,
            u32::MAX / 4,
        )?
        .reply()?;
    if reply.format == 8 && !reply.value.is_empty() {
        return Ok(Some(String::from_utf8_lossy(&reply.value).into_owned()));
    }

    Ok(None)
}

fn window_class(conn: &RustConnection, window: Window) -> Result<Option<String>> {
    let reply = conn
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)?
        .reply()?;
    if reply.format != 8 || reply.value.is_empty() {
        return Ok(None);
    }

    // WM_CLASS is "instance\0class\0"; the class is the second field.
    let class = reply
        .value
        .split(|byte| *byte == 0)
        .nth(1)
        .filter(|field| !field.is_empty())
        .map(|field| String::from_utf8_lossy(field).into_owned());

    Ok(class)
}

/// Reads the current keyboard focus window. Exposed for diagnostics in the UI.
pub fn input_focus(conn: &RustConnection) -> Result<Window> {
    Ok(conn.get_input_focus()?.reply()?.focus)
}
