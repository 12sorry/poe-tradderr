# poe-tradderr

[Русский](./README.md) | **English**

Lightweight native Linux/Wayland price-check overlay for **Path of Exile 1 and Path of Exile 2**. Rendered purely on the CPU (`0 MiB VRAM`) via [cpui](https://github.com/DEEIX-AI/cpui) and [`cpui-layer-shell`](https://github.com/12sorry/cpui-layer-shell) (`wlr-layer-shell` + `wl_shm`) in the brutalist Tuff Mono style (`1px` borders, `radius = 0`, `motion = 0`, `JetBrains Mono`).

> **Disclaimer.** Built for myself with heavy AI assistance. No claims to clean architecture, no promised support, and no intent to sell this. Use at your own risk; if AI-written code bothers you, just close the tab.
>
> In spirit this is **WTFPL — Do What The Fuck You Want To Public License**: do whatever you want with it, no complaints accepted. Formally the repository uses [MIT](./LICENSE).

![poe-tradderr overlay in Tuff Mono theme: price check and price-fix detection](./docs/screens/showcase.png)

A single `poetradderr` binary auto-detects whether the active window is **Path of Exile 1** (`steam_app_238960`) or **Path of Exile 2** (`steam_app_2694490`). The legacy `iced` frontend is archived in branch `legacy-iced`.

## Benchmarks

Measured on one machine (`i7-8700`, `15 GiB RAM`, Linux Wayland / `niri`, release build with `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`):

| Metric | Value |
| --- | ---: |
| Binary size (`poetradderr`) | **`12.1 MiB`** (`12 687 720 B`, stripped) |
| Shared libs (`ldd`) | **`4`** (`libxkbcommon`, `libgcc_s`, `libm`, `libc`) / **`0 MiB VRAM`** |
| Crates in `Cargo.lock` | **`372`** |
| RAM idle / after captures | **`22.3 MiB`** / **`46.2 MiB`** |
| Idle wakeups (5 s) | **`0`** (`voluntary_ctxt_switches`) |
| Warm reopen (`cpui-layer-shell`) | **`0.19 ms`** (cold `9.80 ms`) |
| Live PoE 2 capture (`capture_ms`, 8/8 `attempts=1`) | **`45–50 ms`** (median `48 ms`) |
| Data load (`poe2/en` / `poe2/ru` / `poe1/en`) | **`10.5 ms`** / **`13.4 ms`** / **`20.5 ms`** |
| Item parse (`pt-item`, PoE 2) | **`7–82 µs`** |
| Query build & frame format | **`4–5 µs`** |

## Features

- **PoE 1 & PoE 2 in one overlay**: automatic window detection, pinned snapshots in `data.lock` (`awakened-poe-trade` and `Exiled-Exchange-2`), routing to `/api/trade` and `/api/trade2`, client languages `en`, `ru`, `ko`, `cmn-Hant` (UI chrome in `en`/`ru` + shared upstream terms).
- **Native Wayland UI without XWayland**: `zwlr_layer_surface_v1` drawn above the game. Hiding destroys the surface completely — clicks, VRR, and direct scanout stay untouched. Font cache and `wl_shm` slots are retained, so warm reopen takes `< 0.2 ms`.
- **Direct compositor IPC**: Unix sockets without spawning `niri msg` / `hyprctl` / `swaymsg` (`$NIRI_SOCKET`, `$HYPRLAND_INSTANCE_SIGNATURE`, `$SWAYSOCK`) plus X11 fallback. Docks flush against the Inventory edge (`986 / 1600 * height`, matching Exiled Exchange 2) and tracks window resizes.
- **Global hotkeys with interception**: hybrid `XGrabKey(GrabMode::SYNC)` + XInput2 fallback. `Ctrl+D` runs quick hold-to-show mode, `Ctrl+Alt+D` pins the panel. Supports non-Latin layouts (Russian), standalone keys (`F1`–`F12`, `` ` `` / `~` / `ё`), and one-click `Rec` capture in Settings.
- **EE2-grade pricing & filters**: unified currency conversion via `poe.ninja` with disk cache (`rates.json`, 6 h TTL), `P/S` affix counter, mod-type tags (`IMP`, `CFT`, `FRC`, `DES`, `RUNE`, `ENC`, `PSEUDO`), `(Q20)` normalization, `Corrupted` / `Sanctified` / `Instant buyout` / listing-age toggles, pseudo totals, seller deduplication (`collapse = true`), `Allocates`, and `Retry` countdown on `429`.
- **Clipboard hygiene**: non-text contents (screenshots/images) are preserved, empty clipboards are properly released, and transient capture writes carry `x-kde-passwordManagerHint = secret`.
- **In-panel settings & scaling**: `Shift+Space` edits hotkeys, language, PoE 1/2 leagues, currency, copy mode, `POESESSID`, panel anchor/monitor, and UI scale (`85%`–`160%`), written atomically to `~/.config/poe-tradderr/config.toml`.

![poe-tradderr settings](./docs/screens/overlay-settings.png)

- **Diagnostics CLI**: `--doctor`, `--status`, `--capture-once`, `--parse`, `--price`, `--preview`, `--ctl`.

## Install & Run

### Requirements

- Wayland compositor with `wlr-layer-shell`: `niri`, `Hyprland`, or `Sway`.
- Path of Exile running in **borderless / windowed** mode (true fullscreen hides layer surfaces).
- Runtime: `libxkbcommon`, `JetBrains Mono` font (recommended), `xdg-utils` (for opening Trade/Wiki/PoEDB/CoE links).
- Building from source: Rust `1.99.1` (`rust-toolchain.toml`), `libwayland-dev` / `libxkbcommon-dev`.

### Prebuilt release (Linux x86_64)

```sh
curl -fsSL https://github.com/12sorry/poe-tradderr/releases/latest/download/install-release.sh | sh
```

Or manually download `poetradderr-v0.1.0-linux-x86_64.tar.gz` and `SHA256SUMS` from Releases, extract, and run:

```sh
./packaging/install.sh --no-build
```

`install-release.sh` flags: `--version v0.1.0`, `--prefix /usr/local`, `--uninstall`.

### Arch Linux (`PKGBUILD`)

```sh
cd packaging
makepkg -si
```

### From source

```sh
cargo data-sync                  # fetch data/poe1 and data/poe2 from data.lock
./packaging/install.sh           # build release and install into ~/.local
```

`packaging/install.sh` flags:
- `--link` — symlink `data/` instead of copying;
- `--dev` — symlink both `target/release/poetradderr` and `data/`;
- `--no-build` — skip `cargo build`;
- `--uninstall` — remove binary, data, icon, and `.desktop`;
- `PREFIX=/usr/local` — system-wide install (build as normal user first, then `sudo PREFIX=/usr/local ./packaging/install.sh --no-build`).

### Diagnostics, CLI & development

```sh
poetradderr --doctor                               # check config, snapshots, X11/Wayland, compositor, API
poetradderr --status                               # game window and compositor geometry
poetradderr --capture-once                         # capture hovered item once
poetradderr --parse item.txt ru --game poe2        # parse item from disk
poetradderr --price item.txt en --game poe2        # live trade query in terminal
poetradderr --preview item.txt ru --game poe2      # layout workbench without game
poetradderr --ctl state                            # running overlay JSON state

cargo xt dev                                       # rebuild and restart overlay
cargo xt check                                     # fmt --check, clippy -D warnings, tests
cargo run --release -p pt-core --example bench     # data load, parse, and query benchmarks
```

## Hotkeys

| Key | Action |
| --- | --- |
| `Ctrl+D` (global, hold) | Quick price check: stays open while held (clicking panel pins it) |
| `Ctrl+Alt+D` (global) | Pinned price check: stays open until `Esc` |
| `Shift+Space` (global) | Open / close settings |
| `Esc` (panel focused) | Hide panel or close settings |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` (panel focused) | Zoom UI scale (`85%`–`160%`) |
| `Ctrl+Q` (panel focused) | Quit |

Launching a second instance toggles the running overlay. Logs go to `~/.local/state/poe-tradderr/poetradderr.log` (3 rotated backups at 5 MiB; `PT_LOG=<path|off>`, `RUST_LOG`).

## Configuration

Optional `~/.config/poe-tradderr/config.toml` (override with `PT_CONFIG`):

```toml
hotkey = "Ctrl+D"
lock_hotkey = "Ctrl+Alt+D"
settings_hotkey = "Shift+Space"
copy_mode = "advanced"           # "advanced" (Ctrl+Alt+C) or "plain" (Ctrl+C)
listing_age = "any"              # "any", "1hour", "3hours", "12hours", "1day", "3days", "1week"
league = "auto"
poe1_league = "auto"
poe2_league = "auto"
poe1_currency = "chaos_divine"   # "chaos_divine", "chaos", "divine", "any"
poe2_currency = "exalted_divine" # "exalted_divine", "exalted", "chaos", "divine", "any"
language = "auto"                # "auto", "en", "ru", "ko", "cmn-Hant"
poe2_status = "available"        # "available" or "securable" (instant buyout)
# poesessid = ""                 # optional; sent only to GGG domains

[panel]
anchor = "inventory"             # "inventory", "auto", "left", "right"
output = "active"                # "active" or Wayland output name e.g. "DP-1"
scale_pct = 100                  # 85..160

[clipboard]
restore = true
```

`PT_LEAGUE`, `PT_LANG`, `PT_CONFIG`, `PT_DATA_DIR`, and `PT_GAME` override the config file. Changes apply via **Reload config** in the tray or saving in Settings.

## Project Layout

```text
Cargo.toml              workspace, unsafe_code = "forbid", profile.release (thin LTO + strip)
data.lock               pinned poe1 and poe2 upstream data commits
app/pt/                 poetradderr binary (CPUI + cpui-layer-shell, Tuff Mono theme)
crates/pt-core/         config, cache, cli, compositor (niri/Hyprland/Sway), format, i18n, tray, log
crates/pt-data/         items.ndjson / stats.ndjson / client_strings.js loader
crates/pt-host/         X11 layer: game window, clipboard, XTest, hybrid hotkeys, probes
crates/pt-item/         item parser and stat matcher
crates/pt-trade/        trade API client, rate limits, pseudo stats, bulk, poe.ninja
xtask/                  cargo data-sync and cargo xt dev|check|preview
packaging/              install.sh, install-release.sh, PKGBUILD, .desktop, .svg
docs/architecture.md    detailed architecture notes (Russian)
docs/screens/           current overlay screenshots
.github/workflows/      ci.yml (fmt/clippy/test/Xvfb/package) and release.yml
```

## Limitations

- **Borderless / windowed only** — true fullscreen hides `wlr-layer-shell` surfaces on `niri`, Hyprland, and Sway.
- **Plain `Ctrl+C`** omits `crafted`/`fractured` tags and tiers; use `copy_mode = "advanced"`.
- **Hyprland & Sway** IPC backends are tested on mock sockets and JSON fixtures; live testing is on `niri`.
- **English chrome fallback** is used for `ko` and `cmn-Hant` (shared upstream terms are localized).
- Game data is not committed — building from source requires `cargo data-sync` first.

## License

Formally [MIT](./LICENSE) (see also [Awakened PoE Trade](https://github.com/SnosMe/awakened-poe-trade), MIT, Copyright (c) 2020 Alexander Drozdov, and [Exiled Exchange 2](https://github.com/Kvan7/Exiled-Exchange-2)). In spirit WTFPL — see the disclaimer above.
