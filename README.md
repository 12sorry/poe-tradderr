# Poe Traderr

Native Linux price checker for **Path of Exile 1 and Path of Exile 2**. Rust rewrite of [Awakened PoE Trade](https://github.com/SnosMe/awakened-poe-trade)
and [Exiled Exchange 2](https://github.com/Kvan7/Exiled-Exchange-2) in a single overlay:
no Electron, no X11 windows for the overlay — the overlay is a real Wayland `wlr-layer-shell` surface.
The host auto-detects whether the active game window is Path of Exile 1 (`steam_app_238960`) or Path of Exile 2 (`steam_app_2694490`).

Status: the price check works end to end — global hotkey, `Ctrl+C`, clipboard, parser, editable search filters with
the pseudo totals the site computes (resistances, life, mana, energy shield, attributes, and PoE 1 attack/cast speed),
anointment/instilled `Allocates` options, PoE 2 `Instant buyout` toggle, trade search and a list of the cheapest listings,
and a panel that speaks the client's language (`en`, `ru`, plus shared upstream words for `ko` and `cmn-Hant`; `PT_LANG`
or `config.toml` overrides it). What is still missing is the remaining widgets (see [docs/architecture.md](docs/architecture.md)).

## How it works

Path of Exile on Linux is a Windows build running under Proton, i.e. an X11 client inside XWayland. That never changes,
so the split is:

| Layer | Implementation |
|---|---|
| Overlay widgets | native Wayland `wlr-layer-shell` surface rendered on CPU (`cpui` 0.4.3 + [`cpui-layer-shell`](https://github.com/12sorry/cpui-layer-shell), `wl_shm` — zero GPU/Vulkan overhead; legacy `iced` frontend archived in branch `legacy-iced`) |
| Game window: lookup, geometry, focus | X11 (`x11rb`) — the game itself is an X11 client |
| Ctrl+C / text injection | XTest |
| Clipboard | X11 `CLIPBOARD` selection, with the Proton and KDE workarounds |
| Hotkeys | XInput2 raw key events (a passive `XGrabKey` cannot win against Wine's active grab) |

The overlay therefore needs no XWayland, no `--ozone-platform` hacks and no fullscreen transparent window.

## Requirements

- A compositor with `wlr-layer-shell`: niri, Hyprland, or Sway (developed against niri 26.04). Direct Unix-socket IPC (`$NIRI_SOCKET`, `$HYPRLAND_INSTANCE_SIGNATURE`, `$SWAYSOCK`) tracks exact window docking and resizes without spawning subprocesses.
- Path of Exile running in **windowed / borderless** mode. True fullscreen hides layer surfaces on niri, Hyprland, and Sway.
- Rust 1.99 (pinned in `rust-toolchain.toml`).

## Build and run

```shell
cargo build --release -p poetradderr
cargo xt dev                                   # rebuild and restart poetradderr (see "While developing")
cargo run --release -p poetradderr             # overlay + tray icon
cargo run -p poetradderr -- --help             # list all CLI flags
cargo run -p poetradderr -- --doctor           # check config, snapshots, fonts, X11/Wayland host, and live API
cargo run -p poetradderr -- --ctl state        # inspect running overlay state over its Unix socket
cargo run -p poetradderr -- --status           # print the game window it found
cargo run -p poetradderr -- --capture-once     # hover an item, then run this to see the captured text
cargo run -p poetradderr -- --parse item.txt [lang] [--game poe1|poe2]    # parse item text from disk
cargo run -p poetradderr -- --price item.txt [lang] [--game poe1|poe2]    # parse and search live trade
cargo run -p poetradderr -- --preview item.txt [lang] [--game poe1|poe2]  # layout workbench without game
```

The panel is laid out top to bottom as what a price check is for: the item's name and base type with a compact
summary strip (`DPS`/`pDPS`/`eDPS`/`APS`/`Crit`, `AR`/`EV`/`ES`/`Spirit`, `Q%`, sockets, `ilvl`, and state badges),
then the price, then the listings (with a `corrupted` tag when applicable), then the filters, then the actions.

The price block shows the cheapest listing, the median of the returned prices and how many listings came back
(`230 listings · Covens`). While a search runs the old numbers stay on screen with a small spinner; a failed search
says why and offers `Retry`, and a rate-limited one first waits out the site's pause (the footer says how long) and
only then fails with the time to try again.

Below it are the five cheapest listings with their price and how long ago they went up, coloured by freshness. There is
no inner scroll: the panel asks the compositor for exactly the height its content needs, and more listings are a
browser click away.

The filters stay collapsed behind a `Filters` header that lists what is switched on as chips (`ES ≥ 70`) with a quick
`clear`/`auto` reset button; click the header or a chip to open the editor. The toolbar lets you cycle currency,
listing age, `Category`/`Exact base`, `Instant buyout` (PoE 2), and `Uncorrupted`/`Corrupt: any`/`Corrupted`. Inside,
the item's own numbers come first as search rows of their own — armour,
evasion, energy shield, ward, block, weapon dps, attack speed, crit chance, item level and quality — with the effective
values (and `(Q20)` when normalized to 20% quality). Every modifier line follows as another row with a checkbox and, when it has a
roll, a `min`/`max` pair: clear a box to search the item without that line, or widen a range to ask for cheaper
copies. Defence and weapon values start switched on (that is what makes one copy of a base worth more than another),
attack speed, crit, item level and quality start off, and so do explicit rolls: a plain copy cannot say which tier a
roll is, and asking for all of them at once only finds the listing that rolled all of them. Implicits, crafts and
fractures stay on. There is no `Apply` button: a checkbox searches at once, and a
typed bound searches on Enter or shortly after the last keystroke. Lines the trade site has no id for, such as
anointment options, are listed without a checkbox. Game text no price check uses (requirements, gem help, flavour) is
left out. The editor scrolls inside the panel so it never grows past the screen.

The action bar has one primary button, `Capture` (`Ctrl+D`), then `Refresh`, `Open in browser` (the same search on the
trade site; the overlay never embeds it) and `Copy text`. A dim line under it lists the remaining keys.

`--parse` prints the parse result plus the trade ids. `--price` does the whole price check in the terminal: it prints
the request body it sends and then the listings, which is the fastest way to see why a search came back empty.
`--preview` shows the panel for a file instead of the game, so the layout can be checked without hovering anything;
it neither listens for the hotkey nor connects to the game, and `PT_FILTERS_OPEN=1` starts it with the filter editor
open.

The league is picked automatically (the current challenge league for each game); set `PT_LEAGUE` or `config.toml` to search
another one, e.g. `PT_LEAGUE=Standard cargo run -p poetradderr`. In PoE 2, currency/stackables and the
Exalted/Chaos/Divine conversion rates used for pooled medians are fetched from `poe.ninja`'s public exchange API.

## Configuration

Optional config file at `~/.config/poe-tradderr/config.toml` (override path with `PT_CONFIG`):

```toml
hotkey = "Ctrl+D"            # quick hold-to-show price check (supports standalone F1-F12, ` / ~ / ё, punctuation)
lock_hotkey = "Ctrl+Alt+D"    # pinned price check (stays open until Esc or hide)
settings_hotkey = "Shift+Space"
copy_mode = "advanced"       # "advanced" (Ctrl+Alt+C for tiers/crafted/fractured) or "plain" (Ctrl+C)
listing_age = "any"          # "any", "1hour", "3hours", "12hours", "1day", "3days", "1week", ...
league = "auto"              # or a specific league name
poe1_league = "auto"         # overrides `league` for PoE 1
poe2_league = "auto"         # overrides `league` for PoE 2
poe1_currency = "chaos_divine"   # "chaos_divine", "chaos", "divine", "any"
poe2_currency = "exalted_divine" # "exalted_divine", "exalted", "chaos", "divine", "any"
language = "auto"            # "auto", "en", "ru", "ko", "cmn-Hant"
poe2_status = "available"    # "available" or "securable" (instant buyout)
# poesessid = ""             # optional: use account-scoped rate limits on GGG trade API (never share this cookie)

[panel]
anchor = "inventory"         # "inventory" (flush next to Inventory like EE2), "auto" (opposite cursor), "left", or "right"
output = "active"            # "active" or a Wayland output name like "DP-1"
scale_pct = 100              # UI scale from 85 to 160 (`Ctrl++`/`Ctrl+-`/`Ctrl+0` adjusts live)

[clipboard]
restore = true               # restore previous text (images/non-text are never overwritten)
```

Use **Reload config** in the tray menu to re-read `config.toml` without restarting. Environment variables (`PT_LEAGUE`, `PT_LANG`, `PT_CONFIG`) still take precedence over the file.

Supported client item-data languages are `en`, `ru`, `ko`, and `cmn-Hant`. Items copied from other client languages display an explicit unsupported-language message instead of a generic load failure.

Game data is not committed. `cargo data-sync` downloads `en`, `ru`, `cmn-Hant` and `ko` for both PoE 1 (`data/poe1/`) and PoE 2 (`data/poe2/`) from the commits pinned in `data.lock`.
Pass `--game poe1` or `--game poe2` to sync one game. `PT_DATA_DIR` overrides the location; otherwise `./data`, `data/` next to the executable,
`<prefix>/share/poe-tradderr/data` and `~/.local/share/poe-tradderr/data` are tried, in that order. `PT_GAME=poe2` sets the default game for CLI subcommands.

## Install

```shell
packaging/install.sh                    # builds & installs ~/.local/bin/poetradderr
packaging/install.sh --link             # the same, but data is a symlink to this checkout
packaging/install.sh --dev              # the same, but the binary links to target/release
packaging/install.sh --uninstall        # remove installed binary, data, icon and desktop entry
sudo PREFIX=/usr/local packaging/install.sh --no-build   # system-wide
```

For a system-wide install build first and install afterwards: `sudo` drops `PREFIX` from the
environment (`PREFIX=/usr/local sudo …` would install into `/root/.local`), and a `cargo build`
under `sudo` runs as root and leaves a root-owned `target/` in your checkout. So:

```shell
cargo build --release -p poetradderr
sudo PREFIX=/usr/local packaging/install.sh --no-build
```

After that "Poe Traderr" shows up in the launcher with a tray-worthy icon, and `poetradderr` runs from anywhere.
Re-running the script is the update path; `--link` avoids copying 17 MB of game data every time `cargo data-sync`
pulls a new league. `--dev` goes one step further and links the binary itself: from then on a launcher click runs
whatever `cargo build --release` last produced, so a fixed panel cannot hide behind an old copy in `~/.local/bin`.

A launcher click starts the app without a terminal, so its output goes to a log instead:
`~/.local/state/poe-tradderr/poetradderr.log` (up to 3 rotated backups at 5 MiB each, `.log.1`–`.log.3`). `PT_LOG=<path>` writes
somewhere else and `PT_LOG=off` turns the file off; `RUST_LOG` sets the level. Launching a second copy does not
start a second overlay: it toggles the panel of the running one.

Press `Shift+Space` (or click **Settings** in the bottom-right action bar / tray menu) to open in-panel settings (Tuff Mono theme matching `tuff-cpui`) for hotkeys (`hotkey`, `lock_hotkey`, `settings_hotkey` — with one-click press-to-record `Rec` buttons supporting Latin/Russian layouts and `` ` ``/`ё`), interface language, PoE 1 / PoE 2 league overrides, copy mode, PoE 2 instant buyout default, per-game price currency (`chaos_divine` / `exalted_divine` / single currency / any), listing age, `POESESSID`, panel side/monitor, UI scale (`85%`–`160%`), and clipboard restore. Saving writes `~/.config/poe-tradderr/config.toml` atomically.

If `Ctrl+D` seems dead, the log says whether the hotkey fired: `hotkey triggered a capture` means the listener is
fine and the capture failed afterwards, and `RUST_LOG=debug` also reports whether raw key events reached the window
at all (a session where keys go elsewhere never sees them).

Starting the overlay before the game is fine: the hotkey listener only needs an X display, and a watchdog looks for the
game every few seconds, reconnecting on its own when it appears, restarts, or when `xwayland-satellite` comes back.
The `Reconnect` button is only a manual nudge for the same thing.

The hotkey and the injected `Ctrl+C` follow the physical keys, not the letters: a Russian layout has no `d` symbol
anywhere, but the key is still the key the game copies with, so `Ctrl+D` works there too.

Hotkeys:

| Key | Action |
|---|---|
| `Ctrl+D` (global, hold) | quick price check: stays open while held, closes on release (clicking the panel pins it) |
| `Ctrl+Alt+D` (global) | pinned price check: stays open until `Esc` or hide |
| `Shift+Space` (global) | open/close settings |
| `Esc` (panel focused) | hide the panel (or close settings) |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` (panel focused) | zoom UI scale in/out/reset (`85%`–`160%`) |
| `Ctrl+Q` (panel focused) | quit |

The app starts hidden in the tray (StatusNotifierItem): the menu shows the current connection or hotkey status,
**Show/Hide panel**, **Settings**, **Reload config**, and **Quit**; left click toggles the panel. Hiding destroys the Wayland layer
surface (no invisible window stays above the game, so direct scanout/VRR and game clicks are untouched), and showing it
again opens a fresh surface on the active output. By default (`inventory`), the panel spans full vertical height
(`LayerSize::fill_height`) flush against the left edge of the Inventory (`986 / 1600 * height`, matching Exiled Exchange
2 / Awakened PoE Trade) and resizes dynamically with the monitor and game window. In `auto` anchor mode the panel docks
beside the Stash or Inventory on the side opposite the cursor at capture time.

If global hotkeys fail to register, the tray status switches to **Hotkey error — open panel** and the panel shows a red
error banner naming the configured hotkey and reason.

Non-text clipboard contents (such as screenshots/images) are preserved during capture: no placeholder is written and the
selection is never cleared on timeout. Transient capture placeholders and restores carry `x-kde-passwordManagerHint = secret`
so clipboard managers that honour the hint skip them.

Developer probes live in `crates/pt-host/examples`:

```shell
cargo run -p pt-host --example clipboard_probe              # read CLIPBOARD
cargo run -p pt-host --example clipboard_probe -- --set hi  # own CLIPBOARD, read it back, then release it
cargo run -p pt-host --example xtest_probe                  # check that Ctrl+C reaches the X focus
cargo run -p pt-host --example grab_probe                   # why XGrabKey is not enough (game focus)
cargo run -p pt-host --example rawkey_probe                 # XInput2 raw key events arrive
cargo run -p pt-host --example hotkey_probe                 # the hotkey listener fires on Ctrl+D
```

All three probes also run in CI under `Xvfb`. A Russian layout is not simulated there, because `Xvfb` accepts keymap
writes and keeps the US map; to check it by hand, run `xmodmap -e "keycode 54 = Cyrillic_es Cyrillic_ES"` (same for
keycode 41 with `Cyrillic_a`) and then `hotkey_probe` and `xtest_probe` again — both still follow the physical keys.

Game data (`items.ndjson`, `stats.ndjson`, translations) is not committed. Fetch it from the upstream data repository:

```shell
cargo data-sync                       # refreshes data/poe1/ and data/poe2/ from data.lock
cargo data-sync --game poe1 --rev <git-rev> --update-lock
cargo data-sync --game poe2 --rev <git-rev> --update-lock
```

## Layout

```
app/pt           binary: CPUI + cpui-layer-shell frontend (Tuff Mono UI; legacy iced archived in `legacy-iced`)
crates/pt-core    shared core: config, cache, cli, format, i18n, instance socket, tray, compositor IPC, logging
crates/pt-data    game data loader (items/stats/translations)
crates/pt-host    Linux host: X11 game window, clipboard, input injection, hotkeys
crates/pt-item    parser: copied text -> Item + matched trade stats
crates/pt-trade   trade site: search query body, league picker, search + fetch, poe.ninja rates
xtask             build/data tasks (cargo xtask ...)
data              game data, gitignored, fetched by `cargo data-sync`
```

## While developing

```shell
packaging/install.sh --dev     # once: the launcher entry points at target/release
cargo xt dev                   # rebuild, replace the running overlay with the new build
cargo xt dev --debug           # the same, with the faster debug build
cargo xt preview item.txt ru   # draw the panel for a saved item, in this terminal
cargo xt check                 # fmt --check, clippy --all-targets, tests
```

`cargo xt dev` is not the same as `cargo run -p poetradderr`. It stops the running copy first, because a second
launch only toggles the panel of the first one and would keep showing the old code; and it starts the app in its own
session, so closing the terminal leaves the overlay running. The overlay writes to its log file, not to the shell
that started it, and if it dies during startup the command prints what it said. It ends by naming the binary a
launcher click starts (`launcher: /home/boss/.local/bin/poetradderr`), which is the quickest way to notice that the
launcher is still on a copied build.

`cargo xt preview` is the layout workbench: it follows a saved item through parse and view without the game, and it
writes to the terminal instead of the shared log file, so it cannot rotate the log of the overlay that is running.
Close the panel (or `Ctrl+C`) to end it. `cargo xt dev -- --preview item.txt ru` does the same but detached, which is
handy when the panel should stay up while the log is tailed.

## Tests

```shell
cargo test --workspace                                   # no network
cargo test -p pt-trade --test live -- --ignored          # against the real trade site
```

## License

MIT, see [LICENSE](LICENSE). Ported from Awakened PoE Trade, MIT, Copyright (c) 2020 Alexander Drozdov.
