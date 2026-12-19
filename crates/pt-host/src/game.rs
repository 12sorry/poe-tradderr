//! The game window: lookup by title/class, geometry, focus state.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, MapState, Window};
use x11rb::rust_connection::RustConnection;

use crate::Result;

/// Which Path of Exile game a window belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameKind {
    Poe1,
    Poe2,
}

impl GameKind {
    pub fn label(self) -> &'static str {
        match self {
            GameKind::Poe1 => "Path of Exile",
            GameKind::Poe2 => "Path of Exile 2",
        }
    }
}

impl std::fmt::Display for GameKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Proton `WM_CLASS` substrings for Path of Exile 2 (checked first because PoE 2 titles/classes
/// contain PoE 1 substrings).
const POE2_CLASSES: [&str; 3] = ["steam_app_2694490", "pathofexile2", "path of exile 2"];
/// Proton `WM_CLASS` substrings for Path of Exile 1.
const POE1_CLASSES: [&str; 3] = ["steam_app_238960", "pathofexile", "path of exile"];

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
    pub game: GameKind,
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

/// Finds all mapped Path of Exile 1 / Path of Exile 2 windows, largest first.
pub fn find_all(conn: &RustConnection, root: Window) -> Result<Vec<GameWindow>> {
    let atoms = Atoms::new(conn)?;
    find_all_matching(conn, root, &atoms, "")
}

/// Finds the active (focused) game window, or the largest mapped matching window.
pub fn find(conn: &RustConnection, root: Window, needle: &str) -> Result<Option<GameWindow>> {
    let atoms = Atoms::new(conn)?;
    let needle = needle.trim();
    let custom = if needle.eq_ignore_ascii_case("path of exile") {
        ""
    } else {
        needle
    };
    let windows = find_all_matching(conn, root, &atoms, custom)?;
    if windows.is_empty() {
        return Ok(None);
    }

    // Prefer whichever game window actually has focus when both PoE 1 and PoE 2 are running.
    for window in &windows {
        if is_focused(conn, root, window.id).unwrap_or(false) {
            return Ok(Some(window.clone()));
        }
    }

    Ok(windows.into_iter().next())
}

fn find_all_matching(
    conn: &RustConnection,
    root: Window,
    atoms: &Atoms,
    needle: &str,
) -> Result<Vec<GameWindow>> {
    let tree = conn.query_tree(root)?.reply()?;
    let needle = needle.to_lowercase();
    let mut found = Vec::new();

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

        let title = window_title(conn, window, atoms)
            .ok()
            .flatten()
            .unwrap_or_default();
        let class = window_class(conn, window).ok().flatten();

        let game = match detect_game(&title, class.as_deref()) {
            Some(game) => game,
            None if !needle.is_empty() && title.to_lowercase().contains(&needle) => GameKind::Poe1,
            None => continue,
        };

        let Ok(translated) = conn.translate_coordinates(window, root, 0, 0)?.reply() else {
            continue;
        };

        found.push(GameWindow {
            id: window,
            game,
            title,
            class,
            geometry: WindowGeometry {
                x: i32::from(translated.dst_x),
                y: i32::from(translated.dst_y),
                width: u32::from(geometry.width),
                height: u32::from(geometry.height),
            },
        });
    }

    found.sort_by_key(|a| std::cmp::Reverse(a.geometry.area()));
    Ok(found)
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

/// Identifies whether an X11 window belongs to Path of Exile 2 or Path of Exile 1.
///
/// PoE 2 is checked first because `"Path of Exile 2"` contains `"Path of Exile"`. Window titles
/// are matched strictly (not by substring) so browser tabs like `"Path of Exile 2 Wiki - Firefox"`
/// do not hijack the game window role.
pub fn detect_game(title: &str, class: Option<&str>) -> Option<GameKind> {
    if let Some(class) = class {
        let class = class.to_lowercase();
        if POE2_CLASSES.iter().any(|known| class.contains(known)) {
            return Some(GameKind::Poe2);
        }
        if POE1_CLASSES.iter().any(|known| class.contains(known)) {
            return Some(GameKind::Poe1);
        }
    }

    let title = title.trim();
    if title.eq_ignore_ascii_case("path of exile 2") {
        return Some(GameKind::Poe2);
    }
    if title.eq_ignore_ascii_case("path of exile") {
        return Some(GameKind::Poe1);
    }

    None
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

/// Which horizontal half of the game window currently holds the mouse cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenSide {
    Left,
    Right,
}

pub(crate) fn side_for_pointer(pointer_x: i32, geometry: WindowGeometry) -> Option<ScreenSide> {
    if geometry.width == 0 {
        return None;
    }
    let width = i64::from(geometry.width);
    let rel = i64::from(pointer_x) - i64::from(geometry.x);
    if rel < 0 || rel > width {
        return None;
    }
    if rel * 2 < width {
        Some(ScreenSide::Left)
    } else {
        Some(ScreenSide::Right)
    }
}

/// Queries the pointer on `root` and reports which half of `game` it sits in.
pub fn pointer_side(
    conn: &RustConnection,
    root: Window,
    game: &GameWindow,
) -> Result<Option<ScreenSide>> {
    let reply = conn.query_pointer(root)?.reply()?;
    Ok(side_for_pointer(i32::from(reply.root_x), game.geometry))
}

/// Cached atoms used by [`focused_game`] to avoid interning round-trips while the keyboard is
/// briefly frozen in `GrabMode::SYNC`.
pub struct FocusAtoms(Atoms);

impl FocusAtoms {
    pub fn new(conn: &RustConnection) -> Result<Self> {
        Ok(Self(Atoms::new(conn)?))
    }
}

fn window_game(conn: &RustConnection, window: Window, atoms: &Atoms) -> Option<GameKind> {
    let class = window_class(conn, window).ok().flatten();
    if let Some(game) = detect_game("", class.as_deref()) {
        return Some(game);
    }
    let title = window_title(conn, window, atoms)
        .ok()
        .flatten()
        .unwrap_or_default();
    detect_game(&title, class.as_deref())
}

/// Fast O(1) check returning the Path of Exile game owning keyboard focus, if any.
///
/// Checks `_NET_ACTIVE_WINDOW` first, then walks at most 8 ancestors of `GetInputFocus` (stopping
/// at `NONE` or `root`). Never scans `query_tree(root)`.
pub fn focused_game(conn: &RustConnection, root: Window, atoms: &FocusAtoms) -> Option<GameKind> {
    let atoms = &atoms.0;
    if let Ok(cookie) =
        conn.get_property(false, root, atoms.net_active_window, AtomEnum::WINDOW, 0, 1)
        && let Ok(reply) = cookie.reply()
        && reply.format == 32
        && let Some(active) = reply.value32().and_then(|mut values| values.next())
        && active != x11rb::NONE
        && let Some(game) = window_game(conn, active, atoms)
    {
        return Some(game);
    }

    let mut candidate = conn.get_input_focus().ok()?.reply().ok()?.focus;
    for _ in 0..8 {
        if candidate == x11rb::NONE || candidate == root {
            return None;
        }
        if let Some(game) = window_game(conn, candidate, atoms) {
            return Some(game);
        }
        let Ok(cookie) = conn.query_tree(candidate) else {
            return None;
        };
        let Ok(tree) = cookie.reply() else {
            return None;
        };
        candidate = tree.parent;
    }
    None
}

/// Reads the current keyboard focus window. Exposed for diagnostics in the UI.
pub fn input_focus(conn: &RustConnection) -> Result<Window> {
    Ok(conn.get_input_focus()?.reply()?.focus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_poe1_and_poe2_without_matching_browsers() {
        assert_eq!(
            detect_game("Path of Exile", Some("steam_app_238960")),
            Some(GameKind::Poe1)
        );
        assert_eq!(
            detect_game("Path of Exile 2", Some("steam_app_2694490")),
            Some(GameKind::Poe2)
        );
        // Standalone client class / title checks.
        assert_eq!(
            detect_game("Path of Exile 2", Some("pathofexile2.exe")),
            Some(GameKind::Poe2)
        );
        assert_eq!(
            detect_game("Path of Exile", Some("pathofexilesteam.exe")),
            Some(GameKind::Poe1)
        );
        assert_eq!(detect_game("Path of Exile 2", None), Some(GameKind::Poe2));
        assert_eq!(detect_game("Path of Exile", None), Some(GameKind::Poe1));
        // Even if the title is unexpected, the Steam app class identifies PoE 2 over PoE 1.
        assert_eq!(
            detect_game("Path of Exile", Some("steam_app_2694490")),
            Some(GameKind::Poe2)
        );
        // Browser / Discord false positives must not match.
        assert_eq!(
            detect_game("Path of Exile 2 Wiki - Mozilla Firefox", Some("firefox")),
            None
        );
        assert_eq!(
            detect_game("Path of Exile Trade — Chromium", Some("chromium")),
            None
        );
    }

    #[test]
    fn side_for_pointer_splits_game_window_halves_and_handles_offsets() {
        let primary = WindowGeometry {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        assert_eq!(side_for_pointer(100, primary), Some(ScreenSide::Left));
        assert_eq!(side_for_pointer(959, primary), Some(ScreenSide::Left));
        assert_eq!(side_for_pointer(960, primary), Some(ScreenSide::Right));
        assert_eq!(side_for_pointer(1920, primary), Some(ScreenSide::Right));
        assert_eq!(side_for_pointer(-1, primary), None);
        assert_eq!(side_for_pointer(1921, primary), None);

        let left_monitor = WindowGeometry {
            x: -2560,
            y: 0,
            width: 2560,
            height: 1440,
        };
        assert_eq!(
            side_for_pointer(-2000, left_monitor),
            Some(ScreenSide::Left)
        );
        assert_eq!(
            side_for_pointer(-1000, left_monitor),
            Some(ScreenSide::Right)
        );

        let zero = WindowGeometry {
            x: 0,
            y: 0,
            width: 0,
            height: 1080,
        };
        assert_eq!(side_for_pointer(0, zero), None);
    }
}
