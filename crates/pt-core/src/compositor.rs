//! Optional Wayland compositor IPC helpers for exact game-window geometry.
//!
//! XWayland reports a client window's size accurately, but under compositors such as `niri`,
//! `Hyprland`, or `Sway`, a floating or shifted window's X11 origin `(x, y)` may only reflect the
//! output origin rather than its real placement on screen. Querying the compositor's Unix socket
//! directly (`$NIRI_SOCKET`, `$HYPRLAND_INSTANCE_SIGNATURE`, `$SWAYSOCK`) gives exact
//! output-local logical coordinates and the owning output name without spawning any subprocesses.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

const IPC_IO_TIMEOUT: Duration = Duration::from_millis(150);
const MAX_IPC_BYTES: usize = 8 * 1024 * 1024;
const SWAY_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const SWAY_IPC_GET_TREE: u32 = 4;

/// Supported Wayland compositors with direct Unix-socket window-geometry IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositorKind {
    Niri,
    Hyprland,
    Sway,
}

impl CompositorKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Niri => "niri",
            Self::Hyprland => "hyprland",
            Self::Sway => "sway",
        }
    }
}

/// Logical placement and size of the game window reported by the Wayland compositor.
///
/// `x` and `y` are output-local logical coordinates relative to the owning monitor's origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositorWindow {
    pub output_name: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: i32,
    pub height: i32,
    pub is_floating: bool,
}

/// Detects the active supported compositor from its IPC environment variables.
pub fn detect_compositor() -> Option<CompositorKind> {
    if non_empty_env("NIRI_SOCKET").is_some() {
        return Some(CompositorKind::Niri);
    }
    if non_empty_env("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return Some(CompositorKind::Hyprland);
    }
    if non_empty_env("SWAYSOCK").is_some() {
        return Some(CompositorKind::Sway);
    }
    None
}

/// Queries the active Wayland compositor for the Path of Exile window geometry.
///
/// Supports `niri` (`$NIRI_SOCKET`), `Hyprland` (`$HYPRLAND_INSTANCE_SIGNATURE`), and `Sway`
/// (`$SWAYSOCK`), falling through cleanly if a stale env var fails; returns `None` elsewhere or on
/// any IPC error.
pub fn query_game_window() -> Option<CompositorWindow> {
    query_niri_game_window()
        .or_else(query_hyprland_game_window)
        .or_else(query_sway_game_window)
}

fn non_empty_env(name: &str) -> Option<std::ffi::OsString> {
    let val = std::env::var_os(name)?;
    if val.is_empty() { None } else { Some(val) }
}

fn connect_ipc(socket_path: &Path) -> Option<UnixStream> {
    let stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
    Some(stream)
}

fn is_poe_class(s: &str) -> bool {
    matches!(s, "steam_app_2694490" | "steam_app_238960")
        || s.to_ascii_lowercase().contains("pathofexile")
}

fn is_poe_title(s: &str) -> bool {
    s.contains("Path of Exile")
}

fn is_poe_niri_window(window: &Value) -> bool {
    let app_id = window
        .get("app_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if is_poe_class(app_id) {
        return true;
    }
    let title = window
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    is_poe_title(title)
}

fn parse_pair_f64(value: Option<&Value>) -> Option<(f64, f64)> {
    let arr = value?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some((arr[0].as_f64()?, arr[1].as_f64()?))
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn parse_rect(value: Option<&Value>) -> Option<Rect> {
    let obj = value?.as_object()?;
    Some(Rect {
        x: obj.get("x")?.as_f64()?.round() as i32,
        y: obj.get("y")?.as_f64()?.round() as i32,
        width: obj.get("width")?.as_f64()?.round() as i32,
        height: obj.get("height")?.as_f64()?.round() as i32,
    })
}

// ---------------------------------------------------------------------------
// niri ($NIRI_SOCKET)
// ---------------------------------------------------------------------------

fn query_niri_game_window() -> Option<CompositorWindow> {
    let socket_path = non_empty_env("NIRI_SOCKET")?;
    let windows = niri_request(socket_path.as_ref(), "\"Windows\"\n")?;
    let workspaces = niri_request(socket_path.as_ref(), "\"Workspaces\"\n")?;
    parse_niri_game_window(&windows, &workspaces)
}

fn niri_request(socket_path: &Path, request: &str) -> Option<String> {
    let mut stream = connect_ipc(socket_path)?;
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream).take(MAX_IPC_BYTES as u64);
    reader.read_line(&mut line).ok()?;
    if line.is_empty() { None } else { Some(line) }
}

/// Parses `niri` IPC `"Windows"` and `"Workspaces"` responses into a [`CompositorWindow`].
pub fn parse_niri_game_window(
    windows_json: &str,
    workspaces_json: &str,
) -> Option<CompositorWindow> {
    let windows_val: Value = serde_json::from_str(windows_json).ok()?;
    let windows = windows_val
        .get("Ok")
        .and_then(|ok| ok.get("Windows"))
        .and_then(Value::as_array)?;

    let mut matches = windows.iter().filter(|w| is_poe_niri_window(w));
    let first = matches.next()?;
    let target = if first
        .get("is_focused")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        first
    } else {
        matches
            .find(|w| {
                w.get("is_focused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .unwrap_or(first)
    };

    let layout = target.get("layout")?;
    let (width_f, height_f) = parse_pair_f64(layout.get("window_size"))
        .or_else(|| parse_pair_f64(layout.get("tile_size")))?;
    let width = width_f.round() as i32;
    let height = height_f.round() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }

    let (x, y) = if let Some((tx, ty)) = parse_pair_f64(layout.get("tile_pos_in_workspace_view")) {
        let (ox, oy) = parse_pair_f64(layout.get("window_offset_in_tile")).unwrap_or((0.0, 0.0));
        (
            Some((tx + ox).round() as i32),
            Some((ty + oy).round() as i32),
        )
    } else {
        (None, None)
    };

    let is_floating = target
        .get("is_floating")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let workspace_id = target.get("workspace_id").and_then(Value::as_u64);
    let output_name = workspace_id.and_then(|ws_id| {
        let ws_val: Value = serde_json::from_str(workspaces_json).ok()?;
        let workspaces = ws_val
            .get("Ok")
            .and_then(|ok| ok.get("Workspaces"))
            .and_then(Value::as_array)?;
        workspaces
            .iter()
            .find(|ws| ws.get("id").and_then(Value::as_u64) == Some(ws_id))
            .and_then(|ws| ws.get("output"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });

    Some(CompositorWindow {
        output_name,
        x,
        y,
        width,
        height,
        is_floating,
    })
}

// ---------------------------------------------------------------------------
// Hyprland ($HYPRLAND_INSTANCE_SIGNATURE)
// ---------------------------------------------------------------------------

fn hyprland_socket_candidates(xdg_runtime_dir: Option<&OsStr>, sig: &OsStr) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(2);
    if let Some(runtime) = xdg_runtime_dir
        && !runtime.is_empty()
    {
        candidates.push(
            Path::new(runtime)
                .join("hypr")
                .join(sig)
                .join(".socket.sock"),
        );
    }
    candidates.push(Path::new("/tmp/hypr").join(sig).join(".socket.sock"));
    candidates
}

fn hyprland_socket_path() -> Option<PathBuf> {
    let sig = non_empty_env("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime = non_empty_env("XDG_RUNTIME_DIR");
    hyprland_socket_candidates(runtime.as_deref(), sig.as_os_str())
        .into_iter()
        .find(|p| p.exists())
}

fn hyprland_request(socket_path: &Path, command: &str) -> Option<String> {
    let mut stream = connect_ipc(socket_path)?;
    stream.write_all(command.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut body = String::new();
    stream
        .take(MAX_IPC_BYTES as u64)
        .read_to_string(&mut body)
        .ok()?;
    if body.is_empty() { None } else { Some(body) }
}

fn query_hyprland_game_window() -> Option<CompositorWindow> {
    let socket_path = hyprland_socket_path()?;
    let clients = hyprland_request(&socket_path, "j/clients")?;
    let monitors = hyprland_request(&socket_path, "j/monitors")?;
    parse_hyprland_game_window(&clients, &monitors)
}

fn is_poe_hyprland_client(client: &Value) -> bool {
    if client.get("mapped").and_then(Value::as_bool) == Some(false)
        || client.get("hidden").and_then(Value::as_bool) == Some(true)
    {
        return false;
    }
    for key in ["class", "initialClass"] {
        if let Some(s) = client.get(key).and_then(Value::as_str)
            && is_poe_class(s)
        {
            return true;
        }
    }
    for key in ["title", "initialTitle"] {
        if let Some(s) = client.get(key).and_then(Value::as_str)
            && is_poe_title(s)
        {
            return true;
        }
    }
    false
}

/// Parses `Hyprland` IPC `j/clients` and `j/monitors` responses into a [`CompositorWindow`].
pub fn parse_hyprland_game_window(
    clients_json: &str,
    monitors_json: &str,
) -> Option<CompositorWindow> {
    let clients_val: Value = serde_json::from_str(clients_json).ok()?;
    let clients = clients_val.as_array()?;

    let mut best: Option<(&Value, u64)> = None;
    for client in clients.iter().filter(|c| is_poe_hyprland_client(c)) {
        let rank = match client.get("focusHistoryID").and_then(Value::as_i64) {
            Some(id) if id >= 0 => id as u64,
            _ => u64::MAX,
        };
        if best.is_none_or(|(_, best_rank)| rank < best_rank) {
            best = Some((client, rank));
        }
    }
    let (target, _) = best?;

    let (width_f, height_f) = parse_pair_f64(target.get("size"))?;
    let width = width_f.round() as i32;
    let height = height_f.round() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }

    let is_floating = target
        .get("floating")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let monitor_id = target.get("monitor").and_then(Value::as_i64);
    let monitor_info = monitor_id.and_then(|mon_id| {
        let monitors_val: Value = serde_json::from_str(monitors_json).ok()?;
        let monitors = monitors_val.as_array()?;
        let mon = monitors
            .iter()
            .find(|m| m.get("id").and_then(Value::as_i64) == Some(mon_id))?;
        let name = mon.get("name").and_then(Value::as_str).map(str::to_owned);
        let origin = match (
            mon.get("x").and_then(Value::as_f64),
            mon.get("y").and_then(Value::as_f64),
        ) {
            (Some(mx), Some(my)) => Some((mx.round() as i32, my.round() as i32)),
            _ => None,
        };
        Some((name, origin))
    });

    let (output_name, monitor_origin) = match monitor_info {
        Some((name, origin)) => (name, origin),
        None => (None, None),
    };

    let (x, y) = match (parse_pair_f64(target.get("at")), monitor_origin) {
        (Some((ax, ay)), Some((mx, my))) => {
            (Some(ax.round() as i32 - mx), Some(ay.round() as i32 - my))
        }
        _ => (None, None),
    };

    Some(CompositorWindow {
        output_name,
        x,
        y,
        width,
        height,
        is_floating,
    })
}

// ---------------------------------------------------------------------------
// Sway ($SWAYSOCK)
// ---------------------------------------------------------------------------

fn sway_get_tree(socket_path: &Path) -> Option<String> {
    let mut stream = connect_ipc(socket_path)?;
    let mut req = [0u8; 14];
    req[..6].copy_from_slice(SWAY_IPC_MAGIC);
    req[6..10].copy_from_slice(&0u32.to_ne_bytes());
    req[10..14].copy_from_slice(&SWAY_IPC_GET_TREE.to_ne_bytes());
    stream.write_all(&req).ok()?;
    stream.flush().ok()?;

    let mut header = [0u8; 14];
    stream.read_exact(&mut header).ok()?;
    if &header[..6] != SWAY_IPC_MAGIC {
        return None;
    }
    let payload_len = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
    let msg_type = u32::from_ne_bytes(header[10..14].try_into().ok()?);
    if msg_type != SWAY_IPC_GET_TREE || payload_len == 0 || payload_len > MAX_IPC_BYTES {
        return None;
    }
    let mut payload = vec![0u8; payload_len];
    stream.read_exact(&mut payload).ok()?;
    String::from_utf8(payload).ok()
}

fn query_sway_game_window() -> Option<CompositorWindow> {
    let socket_path = non_empty_env("SWAYSOCK")?;
    let tree = sway_get_tree(socket_path.as_ref())?;
    parse_sway_game_window(&tree)
}

fn is_poe_sway_node(node: &Value) -> bool {
    if let Some(app_id) = node.get("app_id").and_then(Value::as_str)
        && is_poe_class(app_id)
    {
        return true;
    }
    if let Some(props) = node.get("window_properties") {
        for key in ["class", "instance"] {
            if let Some(s) = props.get(key).and_then(Value::as_str)
                && is_poe_class(s)
            {
                return true;
            }
        }
        if let Some(title) = props.get("title").and_then(Value::as_str)
            && is_poe_title(title)
        {
            return true;
        }
    }
    if let Some(name) = node.get("name").and_then(Value::as_str)
        && is_poe_title(name)
    {
        return true;
    }
    false
}

fn collect_sway_candidate(
    node: &Value,
    output_name: Option<&str>,
    output_origin: Option<(i32, i32)>,
    in_floating: bool,
    best: &mut Option<((bool, bool), CompositorWindow)>,
) {
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or_default();

    let (cur_output, cur_origin) = if node_type == "output" {
        let name = node.get("name").and_then(Value::as_str);
        if name == Some("__i3") {
            return;
        }
        let origin = parse_rect(node.get("rect")).map(|r| (r.x, r.y));
        (name, origin)
    } else {
        (output_name, output_origin)
    };

    let node_floating = in_floating || node_type == "floating_con";

    if matches!(node_type, "con" | "floating_con")
        && is_poe_sway_node(node)
        && let Some(rect) = parse_rect(node.get("rect"))
    {
        let (abs_x, abs_y, width, height) = match parse_rect(node.get("window_rect")) {
            Some(wr) if wr.width > 0 && wr.height > 0 => {
                (rect.x + wr.x, rect.y + wr.y, wr.width, wr.height)
            }
            _ => (rect.x, rect.y, rect.width, rect.height),
        };
        if width > 0 && height > 0 {
            let (x, y) = match cur_origin {
                Some((ox, oy)) => (Some(abs_x - ox), Some(abs_y - oy)),
                None => (None, None),
            };
            let focused = node
                .get("focused")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let visible = node.get("visible").and_then(Value::as_bool).unwrap_or(true);
            let rank = (focused, visible);
            let candidate = CompositorWindow {
                output_name: cur_output.map(str::to_owned),
                x,
                y,
                width,
                height,
                is_floating: node_floating,
            };
            if best.as_ref().is_none_or(|(best_rank, _)| rank > *best_rank) {
                *best = Some((rank, candidate));
            }
        }
    }

    if let Some(nodes) = node.get("nodes").and_then(Value::as_array) {
        for child in nodes {
            collect_sway_candidate(child, cur_output, cur_origin, node_floating, best);
        }
    }
    if let Some(floating) = node.get("floating_nodes").and_then(Value::as_array) {
        for child in floating {
            collect_sway_candidate(child, cur_output, cur_origin, true, best);
        }
    }
}

/// Parses a `Sway` IPC `GET_TREE` response into a [`CompositorWindow`].
pub fn parse_sway_game_window(tree_json: &str) -> Option<CompositorWindow> {
    let tree: Value = serde_json::from_str(tree_json).ok()?;
    let mut best = None;
    collect_sway_candidate(&tree, None, None, false, &mut best);
    best.map(|(_, window)| window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempSocket {
        path: PathBuf,
    }

    impl TempSocket {
        fn new(prefix: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "pt_ipc_test_{prefix}_{}_{seq}.sock",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            Self { path }
        }
    }

    impl Drop for TempSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    // --- niri ---

    #[test]
    fn parses_floating_poe2_window_with_output() {
        let windows = r#"{
            "Ok": {
                "Windows": [
                    {
                        "id": 44,
                        "title": "Path of Exile 2",
                        "app_id": "steam_app_2694490",
                        "workspace_id": 5,
                        "is_focused": true,
                        "is_floating": true,
                        "layout": {
                            "window_size": [1280, 810],
                            "tile_size": [1280.0, 810.0],
                            "tile_pos_in_workspace_view": [326.0, 235.0],
                            "window_offset_in_tile": [2.0, -1.0]
                        }
                    }
                ]
            }
        }"#;
        let workspaces = r#"{
            "Ok": {
                "Workspaces": [
                    { "id": 1, "output": "DVI-D-1" },
                    { "id": 5, "output": "HDMI-A-2" }
                ]
            }
        }"#;

        let parsed = parse_niri_game_window(windows, workspaces).expect("should parse");
        assert_eq!(
            parsed,
            CompositorWindow {
                output_name: Some(String::from("HDMI-A-2")),
                x: Some(328),
                y: Some(234),
                width: 1280,
                height: 810,
                is_floating: true,
            }
        );
    }

    #[test]
    fn parses_tiled_poe_window_without_position() {
        let windows = r#"{
            "Ok": {
                "Windows": [
                    {
                        "id": 10,
                        "title": "Path of Exile",
                        "app_id": "steam_app_238960",
                        "workspace_id": 2,
                        "is_focused": false,
                        "is_floating": false,
                        "layout": {
                            "window_size": [1920, 1080],
                            "tile_size": [1920.0, 1080.0],
                            "tile_pos_in_workspace_view": null,
                            "window_offset_in_tile": [0.0, 0.0]
                        }
                    }
                ]
            }
        }"#;
        let workspaces = r#"{
            "Ok": {
                "Workspaces": [
                    { "id": 2, "output": "DP-1" }
                ]
            }
        }"#;

        let parsed = parse_niri_game_window(windows, workspaces).expect("should parse");
        assert_eq!(
            parsed,
            CompositorWindow {
                output_name: Some(String::from("DP-1")),
                x: None,
                y: None,
                width: 1920,
                height: 1080,
                is_floating: false,
            }
        );
    }

    #[test]
    fn prefers_focused_poe_window_and_ignores_unrelated_apps() {
        let windows = r#"{
            "Ok": {
                "Windows": [
                    {
                        "id": 1,
                        "title": "foot",
                        "app_id": "foot",
                        "workspace_id": 1,
                        "is_focused": true,
                        "is_floating": false,
                        "layout": { "window_size": [800, 600] }
                    },
                    {
                        "id": 2,
                        "title": "Path of Exile",
                        "app_id": "steam_app_238960",
                        "workspace_id": 1,
                        "is_focused": false,
                        "is_floating": false,
                        "layout": { "window_size": [1280, 720] }
                    },
                    {
                        "id": 3,
                        "title": "Path of Exile 2",
                        "app_id": "steam_app_2694490",
                        "workspace_id": 5,
                        "is_focused": true,
                        "is_floating": true,
                        "layout": {
                            "window_size": [1600, 900],
                            "tile_pos_in_workspace_view": [100.0, 50.0]
                        }
                    }
                ]
            }
        }"#;
        let workspaces = r#"{ "Ok": { "Workspaces": [{ "id": 5, "output": "HDMI-A-2" }] } }"#;

        let parsed = parse_niri_game_window(windows, workspaces).expect("should parse");
        assert_eq!(parsed.width, 1600);
        assert_eq!(parsed.height, 900);
        assert_eq!(parsed.output_name.as_deref(), Some("HDMI-A-2"));
    }

    // --- Hyprland ---

    #[test]
    fn hyprland_parses_floating_poe2_on_offset_monitor() {
        let clients = r#"[
            {
                "mapped": true,
                "hidden": false,
                "at": [1920, 120],
                "size": [1280, 810],
                "monitor": 1,
                "class": "steam_app_2694490",
                "title": "Path of Exile 2",
                "floating": true,
                "focusHistoryID": 0
            }
        ]"#;
        let monitors = r#"[
            { "id": 0, "name": "DVI-D-1", "x": 0, "y": 0 },
            { "id": 1, "name": "HDMI-A-2", "x": 1600, "y": 0 }
        ]"#;

        let parsed = parse_hyprland_game_window(clients, monitors).expect("should parse");
        assert_eq!(
            parsed,
            CompositorWindow {
                output_name: Some(String::from("HDMI-A-2")),
                x: Some(320),
                y: Some(120),
                width: 1280,
                height: 810,
                is_floating: true,
            }
        );
    }

    #[test]
    fn hyprland_handles_negative_monitor_origin() {
        let clients = r#"[
            {
                "mapped": true,
                "hidden": false,
                "at": [-1600, 120],
                "size": [1280, 720],
                "monitor": 2,
                "class": "steam_app_2694490",
                "title": "Path of Exile 2",
                "floating": true,
                "focusHistoryID": 0
            }
        ]"#;
        let monitors = r#"[
            { "id": 2, "name": "DP-2", "x": -1920, "y": 0 }
        ]"#;

        let parsed = parse_hyprland_game_window(clients, monitors).expect("should parse");
        assert_eq!(parsed.output_name.as_deref(), Some("DP-2"));
        assert_eq!(parsed.x, Some(320));
        assert_eq!(parsed.y, Some(120));
    }

    #[test]
    fn hyprland_prefers_lowest_focus_history_and_skips_unmapped_or_hidden() {
        let clients = r#"[
            {
                "mapped": false,
                "hidden": false,
                "at": [0, 0],
                "size": [800, 600],
                "monitor": 0,
                "class": "steam_app_2694490",
                "title": "Path of Exile 2",
                "floating": true,
                "focusHistoryID": 0
            },
            {
                "mapped": true,
                "hidden": true,
                "at": [0, 0],
                "size": [900, 600],
                "monitor": 0,
                "class": "steam_app_2694490",
                "title": "Path of Exile 2",
                "floating": true,
                "focusHistoryID": 0
            },
            {
                "mapped": true,
                "hidden": false,
                "at": [0, 0],
                "size": [1000, 700],
                "monitor": 0,
                "class": "steam_app_238960",
                "title": "Path of Exile",
                "floating": false,
                "focusHistoryID": -1
            },
            {
                "mapped": true,
                "hidden": false,
                "at": [10, 20],
                "size": [1280, 720],
                "monitor": 0,
                "class": "steam_app_238960",
                "title": "Path of Exile",
                "floating": false,
                "focusHistoryID": 1
            },
            {
                "mapped": true,
                "hidden": false,
                "at": [50, 60],
                "size": [1600, 900],
                "monitor": 0,
                "class": "steam_app_2694490",
                "title": "Path of Exile 2",
                "floating": true,
                "focusHistoryID": 0
            }
        ]"#;
        let monitors = r#"[{ "id": 0, "name": "DP-1", "x": 0, "y": 0 }]"#;

        let parsed = parse_hyprland_game_window(clients, monitors).expect("should parse");
        assert_eq!(parsed.width, 1600);
        assert_eq!(parsed.height, 900);
        assert_eq!(parsed.x, Some(50));
        assert_eq!(parsed.y, Some(60));
    }

    #[test]
    fn hyprland_matches_initial_fields_without_matching_monitor() {
        let clients = r#"[
            {
                "mapped": true,
                "hidden": false,
                "at": [100, 50],
                "size": [1920, 1080],
                "monitor": 99,
                "class": "",
                "initialClass": "pathofexile_x64steam.exe",
                "title": "",
                "initialTitle": "Path of Exile",
                "floating": false,
                "focusHistoryID": 0
            }
        ]"#;
        let monitors = r#"[{ "id": 0, "name": "DP-1", "x": 0, "y": 0 }]"#;

        let parsed = parse_hyprland_game_window(clients, monitors).expect("should parse");
        assert_eq!(
            parsed,
            CompositorWindow {
                output_name: None,
                x: None,
                y: None,
                width: 1920,
                height: 1080,
                is_floating: false,
            }
        );
    }

    #[test]
    fn hyprland_socket_candidates_order_runtime_then_tmp() {
        let with_runtime =
            hyprland_socket_candidates(Some(OsStr::new("/run/user/1000")), OsStr::new("abc123"));
        assert_eq!(
            with_runtime,
            vec![
                PathBuf::from("/run/user/1000/hypr/abc123/.socket.sock"),
                PathBuf::from("/tmp/hypr/abc123/.socket.sock"),
            ]
        );
        let without_runtime = hyprland_socket_candidates(None, OsStr::new("abc123"));
        assert_eq!(
            without_runtime,
            vec![PathBuf::from("/tmp/hypr/abc123/.socket.sock")]
        );
    }

    // --- Sway ---

    #[test]
    fn sway_parses_floating_xwayland_poe2_excluding_borders() {
        let tree = r#"{
            "type": "root",
            "nodes": [
                {
                    "type": "output",
                    "name": "HDMI-A-2",
                    "rect": { "x": 1600, "y": 0, "width": 1920, "height": 1080 },
                    "nodes": [
                        {
                            "type": "workspace",
                            "name": "1",
                            "nodes": [],
                            "floating_nodes": [
                                {
                                    "type": "floating_con",
                                    "app_id": null,
                                    "name": "Path of Exile 2",
                                    "focused": true,
                                    "visible": true,
                                    "window_properties": {
                                        "class": "steam_app_2694490",
                                        "instance": "steam_app_2694490",
                                        "title": "Path of Exile 2"
                                    },
                                    "rect": { "x": 1918, "y": 110, "width": 1284, "height": 832 },
                                    "window_rect": { "x": 2, "y": 20, "width": 1280, "height": 810 },
                                    "nodes": [],
                                    "floating_nodes": []
                                }
                            ]
                        }
                    ]
                }
            ]
        }"#;

        let parsed = parse_sway_game_window(tree).expect("should parse");
        assert_eq!(
            parsed,
            CompositorWindow {
                output_name: Some(String::from("HDMI-A-2")),
                x: Some(320),
                y: Some(130),
                width: 1280,
                height: 810,
                is_floating: true,
            }
        );
    }

    #[test]
    fn sway_parses_tiled_nested_window_and_skips_scratchpad_and_workspaces() {
        let tree = r#"{
            "type": "root",
            "nodes": [
                {
                    "type": "output",
                    "name": "__i3",
                    "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
                    "nodes": [
                        {
                            "type": "con",
                            "app_id": "steam_app_2694490",
                            "name": "Path of Exile 2",
                            "focused": true,
                            "visible": true,
                            "rect": { "x": 0, "y": 0, "width": 800, "height": 600 },
                            "nodes": [],
                            "floating_nodes": []
                        }
                    ]
                },
                {
                    "type": "output",
                    "name": "DP-1",
                    "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
                    "nodes": [
                        {
                            "type": "workspace",
                            "name": "Path of Exile",
                            "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
                            "nodes": [
                                {
                                    "type": "con",
                                    "name": null,
                                    "rect": { "x": 0, "y": 24, "width": 1920, "height": 1056 },
                                    "nodes": [
                                        {
                                            "type": "con",
                                            "app_id": null,
                                            "name": "Path of Exile",
                                            "focused": false,
                                            "visible": true,
                                            "window_properties": {
                                                "class": "steam_app_238960"
                                            },
                                            "rect": { "x": 0, "y": 24, "width": 1920, "height": 1056 },
                                            "window_rect": { "x": 0, "y": 0, "width": 1920, "height": 1056 },
                                            "nodes": [],
                                            "floating_nodes": []
                                        }
                                    ],
                                    "floating_nodes": []
                                }
                            ]
                        }
                    ]
                }
            ]
        }"#;

        let parsed = parse_sway_game_window(tree).expect("should parse");
        assert_eq!(
            parsed,
            CompositorWindow {
                output_name: Some(String::from("DP-1")),
                x: Some(0),
                y: Some(24),
                width: 1920,
                height: 1056,
                is_floating: false,
            }
        );
    }

    #[test]
    fn sway_prefers_focused_and_visible_poe_window() {
        let tree = r#"{
            "type": "root",
            "nodes": [
                {
                    "type": "output",
                    "name": "DP-1",
                    "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
                    "nodes": [
                        {
                            "type": "workspace",
                            "name": "1",
                            "nodes": [
                                {
                                    "type": "con",
                                    "app_id": "steam_app_238960",
                                    "name": "Path of Exile",
                                    "focused": false,
                                    "visible": false,
                                    "rect": { "x": 0, "y": 0, "width": 1000, "height": 700 }
                                },
                                {
                                    "type": "con",
                                    "app_id": "steam_app_2694490",
                                    "name": "Path of Exile 2",
                                    "focused": false,
                                    "visible": true,
                                    "rect": { "x": 0, "y": 0, "width": 1280, "height": 720 }
                                },
                                {
                                    "type": "con",
                                    "app_id": "steam_app_2694490",
                                    "name": "Path of Exile 2",
                                    "focused": true,
                                    "visible": true,
                                    "rect": { "x": 0, "y": 0, "width": 1600, "height": 900 }
                                }
                            ]
                        }
                    ]
                }
            ]
        }"#;

        let parsed = parse_sway_game_window(tree).expect("should parse");
        assert_eq!(parsed.width, 1600);
        assert_eq!(parsed.height, 900);
    }

    // --- Socket wire-protocol round-trips ---

    #[test]
    fn niri_socket_round_trip() {
        let sock = TempSocket::new("niri");
        let listener = UnixListener::bind(&sock.path).expect("bind niri mock");
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut line = String::new();
            BufReader::new(&conn).read_line(&mut line).expect("read");
            assert_eq!(line, "\"Windows\"\n");
            conn.write_all(b"{\"Ok\":{\"Windows\":[]}}\n")
                .expect("write");
        });

        let resp = niri_request(&sock.path, "\"Windows\"\n").expect("niri_request");
        assert_eq!(resp, "{\"Ok\":{\"Windows\":[]}}\n");
        server.join().expect("server thread");
    }

    #[test]
    fn hyprland_socket_round_trip() {
        let sock = TempSocket::new("hypr");
        let listener = UnixListener::bind(&sock.path).expect("bind hypr mock");
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 64];
            let n = conn.read(&mut buf).expect("read");
            assert_eq!(&buf[..n], b"j/clients");
            conn.write_all(b"[]").expect("write");
        });

        let resp = hyprland_request(&sock.path, "j/clients").expect("hyprland_request");
        assert_eq!(resp, "[]");
        server.join().expect("server thread");
    }

    #[test]
    fn sway_ipc_get_tree_round_trip() {
        let sock = TempSocket::new("sway");
        let listener = UnixListener::bind(&sock.path).expect("bind sway mock");
        let reply_body = br#"{"type":"root","nodes":[]}"#;
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut header = [0u8; 14];
            conn.read_exact(&mut header).expect("read req header");
            assert_eq!(&header[..6], SWAY_IPC_MAGIC);
            assert_eq!(u32::from_ne_bytes(header[6..10].try_into().unwrap()), 0);
            assert_eq!(
                u32::from_ne_bytes(header[10..14].try_into().unwrap()),
                SWAY_IPC_GET_TREE
            );
            let mut resp_header = [0u8; 14];
            resp_header[..6].copy_from_slice(SWAY_IPC_MAGIC);
            resp_header[6..10].copy_from_slice(&(reply_body.len() as u32).to_ne_bytes());
            resp_header[10..14].copy_from_slice(&SWAY_IPC_GET_TREE.to_ne_bytes());
            conn.write_all(&resp_header).expect("write resp header");
            conn.write_all(reply_body).expect("write resp body");
        });

        let resp = sway_get_tree(&sock.path).expect("sway_get_tree");
        assert_eq!(resp, std::str::from_utf8(reply_body).unwrap());
        server.join().expect("server thread");
    }
}
