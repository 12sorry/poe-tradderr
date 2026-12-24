//! Optional Wayland compositor IPC helpers for exact game-window geometry.
//!
//! XWayland reports a client window's size accurately, but under compositors such as `niri` a
//! floating or shifted window's X11 origin `(x, y)` only reflects the output origin rather than
//! its real placement on screen. Querying `$NIRI_SOCKET` directly gives exact logical coordinates
//! and the owning output name without spawning any subprocesses.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::Value;

const NIRI_IO_TIMEOUT: Duration = Duration::from_millis(150);

/// Logical placement and size of the game window reported by the Wayland compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompositorWindow {
    pub(crate) output_name: Option<String>,
    pub(crate) x: Option<i32>,
    pub(crate) y: Option<i32>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) is_floating: bool,
}

/// Queries the active Wayland compositor for the Path of Exile window geometry.
///
/// Currently supports `niri` via `$NIRI_SOCKET`; returns `None` elsewhere or on any IPC error.
pub(crate) fn query_game_window() -> Option<CompositorWindow> {
    let socket_path = std::env::var_os("NIRI_SOCKET")?;
    if socket_path.is_empty() {
        return None;
    }
    let windows = niri_request(socket_path.as_ref(), "\"Windows\"\n")?;
    let workspaces = niri_request(socket_path.as_ref(), "\"Workspaces\"\n")?;
    parse_niri_game_window(&windows, &workspaces)
}

fn niri_request(socket_path: &std::path::Path, request: &str) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_read_timeout(Some(NIRI_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(NIRI_IO_TIMEOUT));
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line).ok()?;
    if line.is_empty() { None } else { Some(line) }
}

fn is_poe_window(window: &Value) -> bool {
    let app_id = window
        .get("app_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(app_id, "steam_app_2694490" | "steam_app_238960")
        || app_id.to_ascii_lowercase().contains("pathofexile")
    {
        return true;
    }
    let title = window
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    title.contains("Path of Exile")
}

fn parse_pair_f64(value: Option<&Value>) -> Option<(f64, f64)> {
    let arr = value?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    Some((arr[0].as_f64()?, arr[1].as_f64()?))
}

/// Parses `niri` IPC `"Windows"` and `"Workspaces"` responses into a [`CompositorWindow`].
pub(crate) fn parse_niri_game_window(
    windows_json: &str,
    workspaces_json: &str,
) -> Option<CompositorWindow> {
    let windows_val: Value = serde_json::from_str(windows_json).ok()?;
    let windows = windows_val
        .get("Ok")
        .and_then(|ok| ok.get("Windows"))
        .and_then(Value::as_array)?;

    let mut matches = windows.iter().filter(|w| is_poe_window(w));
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
