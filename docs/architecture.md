# Architecture

The goal is a Linux-native replacement for Awakened PoE Trade: no Electron, no Chromium, and an overlay that is a
real Wayland surface instead of a transparent X11 window sized to the game.

## The one asymmetry that drives everything

Path of Exile on Linux is the Windows build under Proton. It is therefore an **X11 client inside XWayland**, and that
does not change with the port. So the app is split in two halves:

- **Game side (X11, `x11rb`)**: find the game window, read its geometry and focus state, inject `Ctrl+C`, read and own
  the `CLIPBOARD` selection.
- **Overlay side (Wayland, `iced` + `iced_exwlshell`)**: layer-shell surfaces drawn by the compositor.

Both halves run in one process. The X11 connection is never used for drawing, so the overlay works on a pure Wayland
session as long as the game has some Xwayland server (niri: `xwayland-satellite`, Hyprland: built-in).

## Why iced

`gpui` was the other candidate. It has no layer-shell support and no upstream plan for it, so it would have required
forking its Wayland internals; `iced` already sits on `winit` and has a maintained layer-shell fork (`iced_exwlshell`),
which also keeps the door open for Windows and macOS later through the same widget code.

## Each widget is its own surface

Upstream draws every widget into one fullscreen transparent window and relies on click-through, input regions and
per-pixel hit testing. Here each widget is a separate content-sized layer surface anchored to an output corner. No
fullscreen surface, no click-through hacks, no transparent-window resize bugs. Sized widgets also means the compositor
only re-composites the region that actually changed.

Input regions are still available (`Message::SetInputRegion` / `RegionActionCB`) for the cases that need them — the
panel uses an empty region while hidden so clicks fall through to the game.

## Measured behaviour of the stack (niri 26.04, iced 0.14, iced_exwlshell 0.21.4)

Verified while building the M0 spike:

| Question | Answer |
|---|---|
| Does a `Layer::Overlay` surface draw above the game? | Yes, above a borderless Proton window. |
| Does `iced_exwlshell` support `window::set_mode(Mode::Hidden)`? | No — `SetMode` is not implemented for layer windows. |
| How do you hide a layer surface then? | Draw nothing and set an empty input region: the surface stays mapped, is fully transparent and takes no input. `LayerSize::px` panics on `0`, so shrinking to zero is not an option. |
| Do clicks reach the game while the panel is hidden? | Yes, with an empty input region. |
| Does the X11 selection work between the game and this process? | Yes, both are X11 clients; no compositor involvement. |
| Does `XTest` reach the game? | Yes, it goes to the X input focus, which stays on the game while a layer surface has the Wayland keyboard focus. |
| Tray integration | `ksni` (StatusNotifierItem) works with quickshell and KDE trays; `Activate` toggles the panel. |
| Can a global hotkey be grabbed while the game has focus? | Not with `XGrabKey` — Wine holds an active keyboard grab. XInput2 raw key events do arrive, and they leave the key to the game. |

## Milestones

- **M0 — spike (done)**: layer-shell panel over the game, game window discovery, XTest `Ctrl+C`, X11 clipboard read and
  write, global `Ctrl+D` hotkey (XInput2 raw events), tray icon (show/hide/quit), headless `--status` /
  `--capture-once` entry points, dev probes (`clipboard_probe`, `xtest_probe`, `grab_probe`, `rawkey_probe`,
  `hotkey_probe`).
- **M1 — data and parser**: `cargo data-sync` (done), Rust port of `renderer/src/parser` (2534 lines), one-time oracle
  from the TypeScript parser to diff against.
- **M2 — trade and MVP UI**: item → search request → results list in a layer surface, `xdg-open` for the trade site.
- **M3 — price-check parity**: filters (3274 lines), stat matching, advanced mod descriptions.
- **M4 — locales**: `en`, `ru`, `cmn-Hant`, `ko`, matching upstream's fixed set.
- **M5 — other widgets**: regex, map mods, chat commands, etc.
- **M6 — packaging**: format not decided yet.

## Global hotkeys

Upstream registers OS-level shortcuts. The implemented approach is **XInput2 raw key events**
(`pt_host::hotkey`), which beat the two obvious alternatives:

| Approach | Result |
|---|---|
| Passive `XGrabKey` on the root window | Fires only while our own window has the X focus. With the game focused it never fires: Wine keeps an *active* keyboard grab, and an active grab beats every passive one (measured with `grab_probe`). |
| Compositor bindings (niri `binds`, Hyprland `bind`) | Works, but the hotkey moves into the user's config and needs an IPC client to talk back to the app. Kept as a documented fallback. |
| **XInput2 raw key events** (used) | Delivered from the device, below grabs and focus, and they do not consume the key. The game still receives its own `Ctrl+C`; the app only observes. Measured with `rawkey_probe` and `hotkey_probe`. |

Details of the listener:

- One mask element per device, with `RAW_KEY_PRESS | RAW_KEY_RELEASE` **or-ed**: the protocol counts mask
  elements, not words, so a two-element list is serialized too short and the server answers `BadValue`.
- Raw events carry a keycode only, so modifier state (`Shift`/`Control`/`Alt`/`Super`, both sides) is tracked by hand.
- Auto-repeat and the duplicate event the server sends for the master and the slave device are collapsed by a 250 ms
  guard per combination.
- `MappingNotify` re-resolves the keycodes, so a layout switch does not silently break the hotkey.
- Bound combination: `Ctrl+D` only — the upstream default. `Ctrl+C` is deliberately unbound, because it is the key the
  game copies with; binding it would start a price check on every manual copy and re-inject its own `Ctrl+C`.
- A hotkey pressed while the panel is hidden reveals the panel before capturing, otherwise the result would be
  rendered into a surface that draws nothing.

## Risks

- True fullscreen hides layer surfaces on niri and Hyprland; the game has to run borderless. Documented in the README.
- `xwayland-satellite` can expose the X display on a non-default `DISPLAY`; display discovery tries the usual sockets.
- Proton versions differ in how the clipboard is flushed; the read path polls for up to 500 ms like upstream.
- XTest only reaches the X input focus. While a Wayland surface has keyboard focus, X focus may move to it — the capture
  path re-checks focus and reports it instead of silently failing.
