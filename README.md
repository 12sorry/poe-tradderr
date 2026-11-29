# Poe Traderr

Native Linux price checker for Path of Exile. Rust rewrite of [Awakened PoE Trade](https://github.com/SnosMe/awakened-poe-trade):
no Electron, no X11 windows for the overlay — the overlay is a real Wayland `wlr-layer-shell` surface.

Status: early. The overlay, the game window lookup, the clipboard and the key injection are being built first (see
[docs/architecture.md](docs/architecture.md)); the item parser and the trade client follow.

## How it works

Path of Exile on Linux is a Windows build running under Proton, i.e. an X11 client inside XWayland. That never changes,
so the split is:

| Layer | Implementation |
|---|---|
| Overlay widgets | native Wayland layer surfaces (`iced` + `iced_exwlshell`) |
| Game window: lookup, geometry, focus | X11 (`x11rb`) — the game itself is an X11 client |
| Ctrl+C / text injection | XTest |
| Clipboard | X11 `CLIPBOARD` selection, with the Proton and KDE workarounds |
| Hotkeys | XInput2 raw key events (a passive `XGrabKey` cannot win against Wine's active grab) |

The overlay therefore needs no XWayland, no `--ozone-platform` hacks and no fullscreen transparent window.

## Requirements

- A compositor with `wlr-layer-shell`: niri or Hyprland (developed against niri 26.04).
- Path of Exile running in **windowed / borderless** mode. True fullscreen hides layer surfaces on both niri and Hyprland.
- Rust 1.99 (pinned in `rust-toolchain.toml`).

## Build and run

```shell
cargo build
cargo run -p poetradderr          # overlay + tray icon
cargo run -p poetradderr -- --status        # print the game window it found
cargo run -p poetradderr -- --capture-once  # hover an item, then run this to see the captured text
cargo run -p poetradderr -- --parse item.txt [lang]  # parse item text from disk, no game needed
```

The panel shows what the parser made of the captured item: name, base type, the properties the trade query will use,
and every modifier line with the stat it resolved to. `--parse` prints the same plus the trade ids.

Game data is not committed. `cargo data-sync` downloads `en`, `ru`, `cmn-Hant` and `ko` into `data/` (`PT_DATA_DIR`
overrides the location; otherwise `./data` and then `data/` next to the executable are tried).

Hotkeys:

| Key | Action |
|---|---|
| `Ctrl+D` (global, works while the game has focus) | price check: inject `Ctrl+C`, read the item, reveal the panel |
| `Esc` (panel focused) | hide the panel |
| `Ctrl+Q` (panel focused) | quit |

The app puts an icon in the tray (StatusNotifierItem): left click toggles the panel, the menu can show it, hide it or
quit. Hiding keeps the process running with the surface transparent and click-through, so the game gets every click.

Developer probes live in `crates/pt-host/examples`:

```shell
cargo run -p pt-host --example clipboard_probe              # read CLIPBOARD
cargo run -p pt-host --example clipboard_probe -- --set hi  # own CLIPBOARD, then read it back
cargo run -p pt-host --example xtest_probe                  # check that Ctrl+C reaches the X focus
cargo run -p pt-host --example grab_probe                   # why XGrabKey is not enough (game focus)
cargo run -p pt-host --example rawkey_probe                 # XInput2 raw key events arrive
cargo run -p pt-host --example hotkey_probe                 # the hotkey listener fires on Ctrl+D
```

Game data (`items.ndjson`, `stats.ndjson`, translations) is not committed. Fetch it from the upstream data repository:

```shell
cargo data-sync            # refreshes data/ and data/SHA256SUMS
cargo data-sync --rev <git-rev>
```

## Layout

```
app/pt            binary: wiring, app state, iced views
crates/pt-host    Linux host: X11 game window, clipboard, input injection, hotkeys
xtask             build/data tasks (cargo xtask ...)
data              game data, gitignored, fetched by `cargo data-sync`
```

## License

MIT, see [LICENSE](LICENSE). Ported from Awakened PoE Trade, MIT, Copyright (c) 2020 Alexander Drozdov.
