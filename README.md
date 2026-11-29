# Poe Traderr

Native Linux price checker for Path of Exile. Rust rewrite of [Awakened PoE Trade](https://github.com/SnosMe/awakened-poe-trade):
no Electron, no X11 windows for the overlay — the overlay is a real Wayland `wlr-layer-shell` surface.

Status: the price check works end to end — global hotkey, `Ctrl+C`, clipboard, parser, editable search filters, trade
search and a list of the cheapest listings. What is still missing is upstream's depth: pseudo stats and computed
totals, the currency exchange and the other widgets (see [docs/architecture.md](docs/architecture.md)).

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
cargo run -p poetradderr -- --price item.txt [lang]  # parse and search the live trade site
cargo run -p poetradderr -- --preview item.txt [lang]  # the panel for a file, next to a normal copy
```

The panel shows what the parser made of the captured item: name, base type and the properties the trade query will
use. The item's own numbers come first as search rows of their own — armour, evasion, energy shield, ward, block,
weapon dps, attack speed, crit chance, item level and quality — with the numbers the game printed as the starting
point. Every modifier line follows as another row with a checkbox and, when it has a roll, a `min`/`max` pair: clear a
box to search the item without that line, or widen a range to ask for cheaper copies. Defence and weapon values start
switched on (that is what makes one copy of a base worth more than another), attack speed, crit, item level and
quality start off; a checkbox applies at once. The `Apply` button is always visible and becomes clickable when a typed
bound is waiting; Enter applies it too. Lines the trade site has no id for, such as anointment options, are listed
without a checkbox. Game text no price check uses (requirements, gem help, flavour) is left out.

Below the filters is the trade search: the ten cheapest listings (price and how long ago the listing went up) and a
button that opens the same search on the trade site in your browser. The overlay never embeds the site.

`--parse` prints the parse result plus the trade ids. `--price` does the whole price check in the terminal: it prints
the request body it sends and then the listings, which is the fastest way to see why a search came back empty.
`--preview` shows the panel for a file instead of the game, so the layout can be checked without hovering anything;
it runs next to a normal copy (the second-instance handoff is skipped for it).

The league is picked automatically (the current challenge league, currently `Covens`); set `PT_LEAGUE` to search
another one, e.g. `PT_LEAGUE=Standard cargo run -p poetradderr`.

Game data is not committed. `cargo data-sync` downloads `en`, `ru`, `cmn-Hant` and `ko` into `data/` (`PT_DATA_DIR`
overrides the location; otherwise `./data`, `data/` next to the executable, `<prefix>/share/poe-tradderr/data` and
`~/.local/share/poe-tradderr/data` are tried, in that order).

## Install

```shell
packaging/install.sh                    # binary + icon + desktop entry in ~/.local, data copied
packaging/install.sh --link             # the same, but data is a symlink to this checkout
PREFIX=/usr/local sudo packaging/install.sh
```

After that "Poe Traderr" shows up in the launcher with a tray-worthy icon, and `poetradderr` runs from anywhere.
Re-running the script is the update path; `--link` avoids copying 17 MB of game data every time `cargo data-sync`
pulls a new league.

A launcher click starts the app without a terminal, so its output goes to a log instead:
`~/.local/state/poe-tradderr/poetradderr.log` (the previous run is kept as `.log.1`). `PT_LOG=<path>` writes
somewhere else and `PT_LOG=off` turns the file off; `RUST_LOG` sets the level. Launching a second copy does not
start a second overlay: it toggles the panel of the running one.

If `Ctrl+D` seems dead, the log says whether the hotkey fired: `hotkey triggered a capture` means the listener is
fine and the capture failed afterwards, and `RUST_LOG=debug` also reports whether raw key events reached the window
at all (a session where keys go elsewhere never sees them).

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
crates/pt-item    parser: copied text -> Item + matched trade stats
crates/pt-trade   trade site: search query body, league picker, search + fetch
xtask             build/data tasks (cargo xtask ...)
data              game data, gitignored, fetched by `cargo data-sync`
```

## Tests

```shell
cargo test --workspace                              # no network
PT_LIVE=1 cargo test -p pt-trade --test live        # against the real trade site
```

## License

MIT, see [LICENSE](LICENSE). Ported from Awakened PoE Trade, MIT, Copyright (c) 2020 Alexander Drozdov.
