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

The panel now runs as an `iced_exwlshell` daemon (`StartMode::Background`) that starts hidden in the tray (except
`--preview`): `App::show` creates a fresh layer surface with `Message::layershell_open`, and `App::hide` destroys it with
`Message::RemoveWindow`. No invisible surface stays mapped above the game while hidden, which avoids interfering with
direct scanout/VRR or swallowing clicks (P0-2, P1-6).

## The panel

One surface while visible, laid out top to bottom in the order a price check is read: item title, optional hotkey/capture
error banners, price block, listings, filters, actions, a dim hotkey line. By default (`[panel] anchor = "inventory"`),
the panel spans the full vertical viewport (`Anchor::Top | Anchor::Bottom` with `LayerSize::fill_height`,
`exclusive_zone = 0` to stay below top bars) and docks flush against the left edge of the Inventory using the upstream
`986 / 1600 * height` sidebar width formula from Exiled Exchange 2 / Awakened PoE Trade, tracking Wayland output metrics
(`shell_events`) plus X11 game window geometry so resizing the game window or changing display scale updates the panel
width and sidebar margin dynamically. In `[panel] anchor = "auto"` mode, each capture reads the pointer side on the game
window via `query_pointer` and docks beside Stash or Inventory on the opposite side. User settings live in
`~/.config/poe-tradderr/config.toml` (loaded by `app/pt/src/config.rs` with zero extra dependencies and reloadable from
the tray menu). Expanded filter lists and Settings fill the full vertical panel height with action bars pinned at the
bottom.

`iced` has no layout-pass callback, so `App::content_height` adds up what each block is about to need (title rows,
the reserved price block, one row per shown listing, the wrapped filter chips, the action bar, the hint) and
`Message::LayoutChange` asks the compositor for that height. Every state change — a new item, a search finishing, the
filters opening — calls `App::relayout` and, when the height actually changed, resizes the surface and its
input region. The estimates only need to be close: a block estimates its own wrapping from the 520 logical pixels of
content width.

There is no scrolling on the main screen. The listings are capped at five; the expanded filter editor is the one
`scrollable`, bounded to 240 logical pixels, so a rare item with eight modifiers does not push the action bar off the
screen.

States are explicit and never leave stale data on screen looking fresh:

| State | Price block | Listings |
|---|---|---|
| idle (nothing captured) | "hover an item and press Ctrl+D" | none |
| searching | the previous numbers, plus a spinner and a dim "searching" | the previous rows |
| ready | the median of the returned prices, the count and the league | up to five rows, age coloured by freshness |
| empty result | "No price" and the reason | one line saying how to widen the search |
| waiting out a rate limit | the previous numbers, footer "waiting N s, then one retry" | previous rows |
| still rate limited | "Rate limited: try again in N s" plus `Retry` | previous rows |
| failed | the error plus `Retry` | none |

Filter edits have no `Apply` button. A checkbox rebuilds the query and starts a search at once; a typed bound waits
for Enter or 400 ms of silence. The debounce is an `async_io::Timer` task — iced 0.14 runs `Task::perform` on a plain
futures thread pool with no tokio reactor, where `tokio::time::sleep` panics — and `App::filter_revision` is bumped by
every edit and by every search start, so a timer that fires for an older revision does nothing.

## Language

Item text is never translated. The game printed it in the client's language, it is what the trade site is asked
about, and the panel shows it as printed. What is translated is the panel's own chrome: headings, price states, how
old a listing is, the action bar, the notices, the tray menu.

`pt.` keys in `app/pt/src/lang.rs` are the panel's own words with an English and a Russian table; the bare keys the
panel shares with upstream (`Refresh`, `Retry`, `min`, `max`, `widget.edit`, `item_category.ring`, …) are read from
`data/<lang>/app_i18n.json` and override the table wherever the file has the key. That split is deliberate: the
shared words are already translated for every client language upstream supports, so `ko` gets `Refresh` and its
category names without a single new table, and only the panel-specific sentences fall back to English. The table has
English baked in because the snapshot is gitignored and a launch without it must still draw a readable panel.

The panel's language is the client language of the last capture — the same language the item text just arrived in.
`PT_LANG` pins it for a run (and `--preview <file> [lang]` uses that argument), which is how the Russian panel was
checked against an English client. A capture in the other language switches the panel live; a pinned language
ignores the switch. The language is also published process-wide for the tray menu, whose labels are built by a DBus
callback with no panel in reach.

Russian needs more than a dictionary: counts take the `one`/`few`/`many` form (`1 предложение`, `3 предложения`,
`11 предложений`), so counts go through `Lang::count` rather than a `{}` format string. The item subtitle reorders
into `Кольцо · редкий` rather than agreeing an adjective with every category — Russian gender would need a table of
category genders, and a tag pair reads correctly for all of them. The trade category itself comes from upstream's
`item_category.*` words, so a category the snapshot does not name stays English instead of turning into a key.

Still English by design, because they are diagnostics rather than panel chrome: stat and modifier text (it comes
from the client's own item data, which may not be English), the parser's error strings, and the `--parse` / `--price`
terminal output. The remaining upstream languages (`cmn-Hant`, `ko`) have no panel table yet; they get the shared
words and English chrome.

## Measured behaviour of the stack (niri 26.04, iced 0.14, iced_exwlshell 0.21.4)

Verified while building the M0 spike:

| Question | Answer |
|---|---|
| Does a `Layer::Overlay` surface draw above the game? | Yes, above a borderless Proton window. |
| Does `iced_exwlshell` support `window::set_mode(Mode::Hidden)`? | No — `SetMode` is not implemented for layer windows. |
| How do you hide a layer surface then? | Run as `iced_exwlshell::daemon::daemon` (`StartMode::Background`): open on `show()` with `layershell_open`, destroy on `hide()` with `RemoveWindow`. Nothing stays mapped above the game. |
| Do clicks reach the game while the panel is hidden? | Yes — there is no surface at all while hidden. |
| Does the X11 selection work between the game and this process? | Yes, both are X11 clients; no compositor involvement. `pt-host::clipboard` drains events before handling commands (avoiding the `SelectionClear` race), uses ICCCM `PropertyNotify` timestamps, skips placeholders/clears for non-text clipboards, and advertises `x-kde-passwordManagerHint = secret` for transient capture writes. |
| Does `XTest` reach the game? | Yes, it goes to the X input focus, which stays on the game while a layer surface has the Wayland keyboard focus. |
| Tray integration | `ksni` (StatusNotifierItem) works with quickshell and KDE trays; `Activate` toggles the panel. |
| Can a global hotkey be grabbed while the game has focus? | Not with `XGrabKey` — Wine holds an active keyboard grab. XInput2 raw key events do arrive, and they leave the key to the game. |

## Path of Exile 1 and Path of Exile 2

One binary serves both games without duplicating the overlay or host layer:

- **Window detection (`pt-host::game::detect_game`)**: identifies PoE 2 first (`steam_app_2694490`, `pathofexile2`, exact title `Path of Exile 2`) and then PoE 1 (`steam_app_238960`, `pathofexile`, exact title `Path of Exile`), avoiding browser false positives. `capture_item_text` re-scans active game windows when the cached window is unfocused, so switching between PoE 1 and PoE 2 works without restarting.
- **Snapshots (`pt-data::Game`, `snapshot_dir`)**: PoE 1 data lives under `data/poe1/<lang>/` (from `SnosMe/awakened-poe-trade`, with fallback to legacy `data/<lang>/`) and PoE 2 data under `data/poe2/<lang>/` (from `Kvan7/Exiled-Exchange-2`). `StatGroupResolver` supports PoE 2's `filter`, `only-type`, and `with-ref` strategies alongside PoE 1's resolvers.
- **Parsing (`pt-item`)**: PoE 2 modifier sections handle per-line `(rune)`, `(added rune)`, `(fractured)`, `(desecrated)`, `(enchant)`, `(scourge)`, and `Grants Skill:`, plus PoE 2 properties (`Spirit`, `Reload Time`, separate Fire/Cold/Lightning damage lines, `Runic Ward`, `Waystone Tier`, `Charm Slots`, `S`-socket counts).
- **Trade (`pt-trade`)**: `Client` keeps separate rate-limit budgets per `Game` and per published `(scope, period)` rule bucket (supporting both `X-Rate-Limit-Ip` and `X-Rate-Limit-Account`, so long-window counters like `40:21600:0` never poison short windows like `5:10` or `30:300`), adds a 500 ms window safety pad, learns headers and pauses only the offending endpoint on `429`, cancels stale searches via `CancelToken` before reserving a slot, accepts an optional `POESESSID` cookie sent only to GGG endpoints, and reports progressive `SearchProgress` right after `POST /search` (before `GET /fetch` completes). The panel pre-warms the league and PoE 2 `poe.ninja` `Currency` caches on connect, debounces both bound edits and checkbox toggles (350 ms), and caches identical trade queries in memory for 60 s (`Refresh` bypasses it). It routes PoE 2 to `/api/trade2/data/leagues`, `/api/trade2/search/poe2/<league>`, and `/api/trade2/fetch/…`. Queries set `trade_filters.collapse = true` to deduplicate sellers against price-fixing, support `Allocates` option stats (both PoE 1 pipe-encoded ids and PoE 2 `trade.option` ids), and derive resistance, life, mana, energy shield, attribute, and PoE 1 speed pseudo totals. PoE 2 queries place armour/weapon/spirit/reload/rune sockets under `equipment_filters`, `ilvl`/`quality` under `type_filters`, `map_tier` under `map_filters`, map `Charm` to `flask.charm`, leave rune modifiers off by default, and toggle between `"available"` and `"securable"` (instant buyout only). The league cache refreshes every 4 hours. The PoE 2 bulk exchange endpoint is empty (in-game currency exchange), so `build_exchange_request` returns `None` for PoE 2; `pt_trade::ninja` reads `poe.ninja`'s public PoE 2 exchange overview (cached 15 min per league/type) for currency/stackable/uncut-gem quotes and exalted/chaos/divine median conversion.

## Item parsing

Two crates, split so the game data can be tested without the parser:

- `pt-data` reads `data/<lang>/`: `items.ndjson` (base types, uniques, gems, …), `stats.ndjson` (trade stats and
  matcher strings) and `client_strings.js`. The last one is a JavaScript object literal upstream feeds to the browser,
  so it has a small parser of its own (single-quoted strings, regex literals, arrays) instead of a JSON conversion step.
  Lookups are plain hash maps: 4.7k items and 9.9k stats are small enough that upstream's FNV binary-search indexes
  would only add a generator.
- `pt-item` turns copied text into an `Item`: section split, name plate, base type resolution, item level, quality,
  sockets, stack size, influences, state markers, defence/weapon properties, then modifier matching. A magic item
  prints one composed name and no base line, so its base type is the longest run of words in the name the game data
  knows as a craftable base — a port of upstream's `magicBasetype`.

Everything literal comes from `client_strings.js`, so `en`, `ru`, `cmn-Hant` and `ko` are handled by the same code.

Modifier matching is a port of `renderer/src/parser/stat-translations.ts`: replace the numbers in a line with `#`, try
variants that keep some numbers literal, look the result up in the stat matchers filtered by modifier type, then read
the roll (with the `min(1-10)` range notation and legacy-roll detection). Multi-line modifiers are matched by trying
spans of increasing length. Stat groups (one printed line, several trade stats) are resolved by item category, by
value, or by merging the trade ids, depending on the group's `resolve.strat`.

An advanced copy (`Ctrl+Alt+C`, default `copy_mode = "advanced"` in `config.toml`) is read header-first: each `{ ... }`
line names the modifier type (`crafted`, `fractured`, `desecrated`, `implicit`, the eldritch implicits, …) and modifier
tier (`(Tier: N)` / `(Уровень: N)`), the stat lines under it are matched with that type, and the header is dropped.
Before injecting `Ctrl+Alt+C` / `Ctrl+C`, `pt-host` waits briefly for the hotkey trigger key (e.g. `F`) to be released
so the game never sees `Ctrl+F+C` and drops the first copy. `pt_trade::default_choices` automatically turns on T1–T2
explicit rolls on non-uniques (while still deduplicating any line absorbed into an enabled pseudo total) and shows `[T1]`
badges in the filter editor. Currency conversion rates are persisted to `$XDG_CACHE_HOME/poe-tradderr/rates.json` (6 h
TTL) so the first search after restart pools currencies immediately; the price block shows the unique seller count next
to the median and the filter header exposes a quick listing-age chip (`Any -> 1d -> 3d -> 1w`).

Measured on the real snapshots (release build): 28 ms to load `en`, 12 µs per item parse. Data is loaded once per
client language and cached.

Known gaps, in the order they matter:

| Gap | Effect |
|---|---|
| The implicit marker `(implicit)` is hardcoded in English, exactly like upstream. Whether the `ru` client writes it in English is unverified. | A localized marker would leave implicit mods as unknown lines. |
| A plain copy carries no crafted/fractured marker. | Only an advanced copy (`Ctrl+Alt+C`) searches those lines under their own ids; a plain copy searches them as explicit. |
| Advanced headers give the type but not the tier or mod name. | Veiled mods are still recognised by their `Veiled Prefix`/`Veiled Suffix` lines, and no filter depends on a tier: a plain copy cannot say "this is a tier-1 roll", which is why explicit rolls start switched off instead of being guessed at. |

## Trade search

`pt-trade` has four modules and no async runtime:

- `query` builds the JSON body of `POST /api/trade/search/<league>` from an [`Item`].
- `pseudo` derives the totals the site computes from several printed lines, like the elemental resistance of a rare.
- `bulk` builds `POST /api/trade/exchange/<league>` for stackables, where a listing has two amounts instead of a price.
- `api` is the client: `default_league`, `search`, `fetch` (ten ids at a time), `price_check` and `exchange`, which
  return the listings (or offers) plus the URL a browser should open.

The request is a plain `Serialize` struct, so `--price` prints it and the tests diff its fields instead of parsing
JSON strings. Three calls, all unauthenticated: no account, no cookies, no embedded browser.

What the query contains, ported from `pathofexile-trade.ts` and `create-stat-filters.ts`:

| Part | Rule |
|---|---|
| identity | `type` = base type; for uniques also `name`, and the base comes from the unique's data entry |
| category / rarity | craftable Normal/Magic/Rare items get `rarity = nonunique` and the `CATEGORY_TO_TRADE_ID` category |
| state | `corrupted = false` when the item is not corrupted; `twice_corrupted = false` when it is but not twice; `mirrored`/`fractured_item`/`split` = false only for an uncorrupted, unfractured, unmirrored item — and `split` only outside Standard |
| gems | `gem_level.min` at max level, `quality.min` when the quality is worth filtering |
| sockets | `links.min` for 5- and 6-links. White sockets are deliberately not filtered: they are what makes two otherwise equal items differ |
| defence / weapon | `armour_filters` (`ar`, `ev`, `es`, `ward`, `block`) and `weapon_filters` (`dps`, `pdps`, `edps`, `aps`, `crit`) from the property block, by default only the defence values and the dps share that carries the weapon |
| item level / quality | `misc_filters.ilvl` and `misc_filters.quality`, switched off by default and searched exactly when a player ticks them |
| currency of price | configurable per game via `PriceCurrency` (`poe1_currency = "chaos_divine"` displaying in `chaos` by default; `poe2_currency = "exalted_divine"` displaying in `exalted` by default); filters `trade_filters.price` to skip alchemy/regal dust and converts headline, listing, and median prices to the chosen display currency when a market rate is known (legacy `price_currency: None` keeps `chaos_divine` only for non-craftable PoE 1 items) |
| stats | one `and` group; a printed line that resolves to several trade ids becomes a `count(min 1)` group |
| pseudo totals | resistances and maximum life are summed from the lines that feed them; a switched-on total replaces those lines, so the query asks for the sum instead of repeating the roll |
| influences | `Has Shaper Influence` and its five siblings, switched off by default like upstream's default preset |
| which stats are on | explicit rolls start switched off: a plain copy says nothing about tiers, and requiring every explicit line at the item's own roll finds only the one listing that rolled all of them — the "No price" that looks like a broken search. Implicits, crafts and fractures stay on. The rows keep their bounds, so switching one on is a single click |

Rolls are relaxed the way the site's default preset does it: ±10 % around the printed value, clamped to the roll's
range. A plain `+72 to maximum Life` has no printed range, so `min == max == 72` and it is searched exactly; a
`Adds 10 to 20 Fire Damage` is averaged to 15 and searched as ≥13. Uniques relax by 10 % of the *range* instead,
because the range is the part that varies between copies. `{div_by_100}`, `{empty}` and `{empty_if_100}` are applied
per trade id, and `inverted` stats flip the sign and swap their bounds before they are sent.

The league is read once per process from `/api/leagues?type=main&realm=pc`: hardcore, ruthless, SSF and hard-mode
realms are dropped, and the first league that is not `Standard` wins — currently `Covens`. `PT_LEAGUE` overrides it.
Searches always go to the English site (`www.pathofexile.com` with `ref_name`), not the localized domains, so one code
path serves `en`, `ru`, `cmn-Hant` and `ko`; only the item names on the site differ.

The overlay never embeds the trade site. It shows the five cheapest listings (price and how long ago the listing went
up) and a button that hands the search URL to `xdg-open`.

## Currency conversion

The median is easier to read when chaos and divine listings are one market, so the panel learns today's divine price
from the exchange: `build_rate_request` asks for divine in chaos, and the median of the offers is the rate. A price
check fetches it after the search, so a failed exchange call costs only the converted median line, never the answer;
the rate is cached for fifteen minutes per league (the exchange moves by a few percent a day, and re-asking for every
check would spend the exchange budget on numbers that did not change), and a failed refresh keeps the last rate of the
same league. `SearchOutcome::median_chaos` then pools chaos and divine listings into one chaos median, and the price
block adds the divine equivalent once the median reaches one divine (`~348 chaos median (2 divine)`). Other
currencies are left out rather than converted with an invented rate, and the cheapest price stays exactly the listing's
own price and currency, because that is what the player pays.

## Bulk exchange

Currency, fossils, essences and the other stackables are traded by the currency exchange, where a listing says what
the seller pays and what they want in return. `pt_trade::build_exchange_request` returns `None` when the item is not a
stackable and an `ExchangeRequest` when it is: `want` is the item's `trade_tag`, `have` is `divine` for chaos, `chaos`
for divine and both for everything else (the same choice upstream's `pathofexile-bulk.ts` makes), sorted by `have`.
The exchange's own rate-limit budget (5 per 15 s, learned from `X-Rate-Limit-Ip`) is a third `Kind` next to search and
fetch. The answer is split into one `BulkOffer` per paid currency, each sorted by rate (paid ÷ received), and the panel
quotes the best rate per unit of the item in both currencies instead of a listing price. The two buckets are not merged
through the exchange rate: a divine rate and a chaos rate are what a seller actually asks, not one number scaled.

Divination cards are not on the exchange (they have no trade tag), so they are searched as ordinary items by name — the
trade site's `type` is the card name — and an untagged stackable is searched the same way instead of being rejected.

The panel does not send the item as captured. `pt_trade::default_choices` turns every printed modifier line into a
`StatChoice` (which modifier, which stat, the relaxed bounds), the item's own numbers into `PropertyChoice`, and the
lines that add up into a `PseudoChoice` (trade id, printed label, bounds, the lines it sums); the panel edits the three
lists, and `build_query_full` builds the body from them: a switched-off line is dropped, a typed bound replaces the
relaxed one, and two empty bounds ask only that the stat exists. `build_query_with` is `build_query_full` over the
default properties and no totals, and `build_query` is the query a fresh capture sends, totals included. Bounds are written as integers when they are whole numbers, because
the site rejects `6.0` as a link count or gem level.

Searches are paced, because a price check is one keypress away and the site answers bursts with a `429`. The client
keeps a sliding window per endpoint and takes the limits from the site instead of guessing: every response carries
`X-Rate-Limit-Ip` (`5:10:60,…` for search, `12:4:10,…` for fetch, `5:15:60,…` for the exchange, measured
2026-11-29), so a request that would break
a rule sleeps until a slot frees up rather than spending the penalty. The budget lives behind an `Arc<Mutex<_>>`, so
every clone of `Client` — and every worker thread a price check hands one to — queues against the same window.

A `429` that names a wait of at most 30 s parks every request for that long, reports it through `Notice`, and retries
the call once. The panel's footer shows the wait ("rate limited by the trade site: waiting 13 s, then one retry"), so
nothing is retried silently. A second `429`, or a wait longer than a price check may sit out, comes back as
`Error::RateLimited { retry_after }` and the price block says "try again in N s" with `Retry`.

Known gaps:

| Gap | Effect |
|---|---|
| Anointments/oils and the attribute/mana/energy-shield totals are not searched. | The query uses fewer filters than upstream's, so results are broader. |
| The exchange ignores the item's stack size as a minimum and has no seller/stock filter. | Offers smaller than the stack in hand can top the list. |
| A unique stat without a printed range is sent as an exact filter, where upstream hides it. | Harmless for fixed stats; could narrow a variable one. |
| The median converts only chaos and divine listings. | An item listed only in other currencies keeps the single-currency median, or none. |


## Milestones

- **M0 — spike (done)**: layer-shell panel over the game, game window discovery, XTest `Ctrl+C`, X11 clipboard read and
  write, global `Ctrl+F` hotkey (XInput2 raw events), tray icon (show/hide/quit), headless `--status` /
  `--capture-once` entry points, dev probes (`clipboard_probe`, `xtest_probe`, `grab_probe`, `rawkey_probe`,
  `hotkey_probe`).
- **M1 — data and parser (done)**: `cargo data-sync`, `pt-data` (items, stats, client strings), `pt-item` (sections,
  name plate, base type, properties, flags, modifier/stat matching), fixture corpus in `en` and `ru`,
  `--parse <file> [lang]` entry point. Still missing: the remaining item-specific section parsers, and the oracle diff
  against the TypeScript parser.
- **M2 — price check MVP (done)**: `pt-trade` (query body, league picker, search + fetch), the panel shows the price,
  the five cheapest listings and the editable filter list, `--price <file> [lang]` runs the same path headless, `Open
  in browser` hands the search URL to `xdg-open`.
- **M3 — price-check parity**: filters (3274 lines) and the remaining pseudo totals. The resistance and maximum-life
  totals, the influence toggles, advanced mod descriptions, the bulk exchange and the divine rate conversion are
  already in.
- **M4 — locales**: the panel chrome is localized (`en`, `ru`), following the client language or `PT_LANG`, with
  upstream's `app_i18n.json` supplying the shared words; `cmn-Hant` and `ko` still read English chrome. Stat text and
  CLI diagnostics stay as the client printed them.
- **M5 — other widgets**: regex, map mods, chat commands, etc.
- **M6 — packaging**: `packaging/install.sh` (install, `--link`, `--dev`, `--uninstall`) and `.github/workflows/release.yml` tarball releases pinned to `data.lock`.

## Global hotkeys

The implemented approach (`pt_host::hotkey`) is a **hybrid `XGrabKey` (`GrabMode::SYNC`) + XInput2 raw-event fallback**:

| Approach | Result |
|---|---|
| **`XGrabKey` (`GrabMode::SYNC`)** (primary) | Passive root-window grabs (for all 4 `CapsLock`/`NumLock` variants) intercept and *consume* hotkey chords (`Ctrl+F`, `Ctrl+D`, `Shift+Space`, etc.) before Path of Exile sees them in borderless XWayland. When PoE is focused, `AllowEvents(AsyncKeyboard)` swallows the press and keeps the grab active until physical `KeyRelease` so X11 sends `FocusIn(NotifyUngrab)` + `KeymapNotify` with the trigger bit already cleared (preventing Wine/PoE 2 WASD movement on `Ctrl+D`). When another X11 window is focused, `AllowEvents(ReplayKeyboard)` forwards the keystroke transparently. |
| **XInput2 raw key events** (fallback) | Used automatically if `XGrabKey` fails (e.g. `BadAccess` when another overlay holds the chord) or if an exclusive-fullscreen client preempts the passive grab. Observes without consuming. |
| Compositor bindings (niri `binds`, Hyprland `bind`) | Works, but moves the hotkey into the user's config and needs an IPC client. |

Details of the listener:

- Bound combinations come from `config.toml` (`hotkey`, default `Ctrl+D` for quick hold-to-show; `lock_hotkey`,
  default `Ctrl+Alt+D` for pinned mode; `settings_hotkey`, default `Shift+Space`).
  `Ctrl+C` is rejected because it is the key the game copies with; bare `Space`/`Tab` without a modifier are also rejected.
  Standalone keys such as `F1`–`F12`, `` ` `` (`~`/`ё`, physical `TLDE`), and punctuation keys are supported.
- Quick mode tracks `HotkeyEvent::Released` (plus Wayland `WindowKeyReleased` if the overlay took focus) and checks
  `Host::is_combo_held` right after capture so an accidental short tap skips the trade search. Interacting with the
  panel promotes quick mode to pinned.
- `game::focused_game` performs an O(1) focus check (`_NET_ACTIVE_WINDOW`, then up to 8 ancestors of `GetInputFocus`)
  while the keyboard is briefly frozen in `GrabMode::SYNC`.
- Clean shutdown via `HotkeysGuard` wakes `wait_for_event` with a `ClientMessage` and joins the thread so old grabs are
  released immediately when hotkeys change in Settings.
- `clean_state_mask` strips `CapsLock`, `NumLock`, pointer buttons, and XKB layout group bits (e.g. Russian `0x2000`).
- Auto-repeat and duplicate master/slave events are collapsed by a 250 ms guard per combination.
- `MappingNotify` ungrabs, re-resolves physical keycodes (`AB03` = `C`, `AC04` = `F`, `SPCE` = `Space`, `TAB` = `Tab`),
  and re-grabs after a layout switch.
- Before injecting `Ctrl+C` / `Ctrl+Alt+C`, the capture path always waits up to 200 ms for the trigger key to be
  released so X11 terminates any passive `XGrabKey` cleanly (with the trigger bit cleared in `KeymapNotify`) and
  the game never receives `Ctrl+<trigger>+C`.

## Host layer

`crates/pt-host` is the only place that talks to X11. Three things there are deliberate:

- **Nothing blocks the UI thread.** `Host::connect` walks every window of every candidate display and a clipboard write
  waits for the selection owner to answer, so both run on worker threads: the panel starts with a "not connected" state
  and receives `Connected`/`Copied` messages. A capture asked for during the connection waits for it instead of failing.
  The parse of a captured item runs there too (`CaptureResult`): a malformed paste used to panic the parser on the UI
  thread and take the whole overlay down, and loading the game data for a new client language is disk I/O.
- **The connection is a state machine, not a single attempt.** The hotkey listener only needs an X display, not the game
  window, so it starts at launch from `$DISPLAY`/the first X socket; the listener is re-keyed when `Host::connect` finds
  the game on another display. A 3 s watchdog reconnects while the game is absent and checks that the connected window
  still exists, so "overlay first, game later", a restarted game and a restarted `xwayland-satellite` all resolve on
  their own. Reconnect is a fallback, not the only way back.
- **The clipboard is read with cached atoms.** Interning `CLIPBOARD`, `UTF8_STRING`, `TEXT` and the private property
  costs a round trip each, and one capture polls the clipboard up to ten times, so `Host` interns them once.
- **Restoring an empty clipboard releases the selection.** When the clipboard was empty before a capture, the panel
  gives the selection up (`SetSelectionOwner(NONE)`) instead of owning it with an empty string; otherwise every paste
  in the session would come back empty for as long as the app runs. A placeholder is still written before the capture,
  because Proton 10 and KDE's "prevent empty clipboard" can otherwise hand back the previous content.

The three X11 probes (`clipboard_probe --set`, `xtest_probe`, `hotkey_probe`) run in CI under `Xvfb`, so the clipboard
round trip, the injection and the raw-event listener are exercised rather than assumed. Each probe checks its own
preconditions — the injection probe refuses to pass when the physical `C` key and the game path disagree — which is
what keeps a differently behaving server from turning into a green run.

A Russian layout is *not* simulated in CI: `Xvfb` returns success for `xmodmap -e`, `setxkbmap` and `xkbcomp` and
keeps the US keymap, so such a step would pass without testing anything. The layout choice lives in
`input::choose_keycode` with unit tests (the physical key wins, a missing symbol still finds the key, an unnamed key
falls back to its symbol), and the real remap stays a manual check: set keycodes 54 and 40 to `Cyrillic_es` and
`Cyrillic_a`, then rerun `hotkey_probe` and `xtest_probe`.

## Risks

- True fullscreen hides layer surfaces on niri and Hyprland; the game has to run borderless. Documented in the README.
- `xwayland-satellite` can expose the X display on a non-default `DISPLAY`; display discovery tries the usual sockets.
- Proton versions differ in how the clipboard is flushed; the read path polls for up to 500 ms like upstream.
- XTest only reaches the X input focus. While a Wayland surface has keyboard focus, X focus may move to it — the capture
  path re-checks focus and reports it instead of silently failing.
