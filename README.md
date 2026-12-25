# poe-tradderr

**Русский** | [English](./README.en.md)

Лёгкий нативный Linux/Wayland оверлей для проверки цен в **Path of Exile 1 и Path of Exile 2**. Рендерится целиком на CPU (`0 MiB VRAM`) через [cpui](https://github.com/DEEIX-AI/cpui) и [`cpui-layer-shell`](https://github.com/12sorry/cpui-layer-shell) (`wlr-layer-shell` + `wl_shm`) в бруталистском стиле Tuff Mono (`1px` границы, `radius = 0`, `motion = 0`, `JetBrains Mono`).

> **Дисклеймер.** Сделано для себя при активном участии нейросетей. Без претензий на чистую архитектуру, без обещанной поддержки и без попыток продать это кому-то за деньги. Юзайте на свой страх и риск; если у вас горит от AI-кода, просто закройте вкладку.
>
> По духу это **WTFPL — Do What The Fuck You Want To Public License**: делайте с этим что хотите, претензии не принимаются. Формально в репозитории лежит [MIT](./LICENSE).

![Оверлей poe-tradderr в теме Tuff Mono: прайсчек и детектор прайсфикса](./docs/screens/showcase.png)

Один бинарник `poetradderr` автоматически определяет, какое окно запущено — **Path of Exile 1** (`steam_app_238960`) или **Path of Exile 2** (`steam_app_2694490`). Старый фронтенд на `iced` сохранён в архивной ветке `legacy-iced`.

## Замеры

Снято на одной машине (`i7-8700`, `15 GiB RAM`, Linux Wayland / `niri`, релизная сборка с `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`):

| Метрика | Значение |
| --- | ---: |
| Размер бинарника (`poetradderr`) | **`12.1 MiB`** (`12 687 720 B`, stripped) |
| Динамические библиотеки (`ldd`) | **`4`** (`libxkbcommon`, `libgcc_s`, `libm`, `libc`) / **`0 MiB VRAM`** |
| Крейтов в `Cargo.lock` | **`372`** |
| RAM в простое / после серии открытий | **`22.3 MiB`** / **`46.2 MiB`** |
| Пробуждений в idle (5 с) | **`0`** (`voluntary_ctxt_switches`) |
| Повторное открытие (`cpui-layer-shell`) | **`0.19 ms`** (холодное `9.80 ms`) |
| Живой захват предмета PoE 2 (`capture_ms`, 8/8 `attempts=1`) | **`45–50 ms`** (медиана `48 ms`) |
| Загрузка данных (`poe2/en` / `poe2/ru` / `poe1/en`) | **`10.5 ms`** / **`13.4 ms`** / **`20.5 ms`** |
| Парсинг предмета (`pt-item`, PoE 2) | **`7–82 µs`** |
| Сборка запроса и форматирование кадра | **`4–5 µs`** |

## Что умеет

- **PoE 1 и PoE 2 в одном оверлее**: автоопределение игры, отдельные снапшоты из `data.lock` (`awakened-poe-trade` и `Exiled-Exchange-2`), маршрутизация в `/api/trade` и `/api/trade2`, языки клиента `en`, `ru`, `ko`, `cmn-Hant` (интерфейс: `en` / `ru` + общие слова из апстрима).
- **Нативный Wayland без XWayland для UI**: `zwlr_layer_surface_v1` поверх игры. Пока панель скрыта, поверхности нет вообще — клики, VRR и direct scanout не затронуты. Кэш шрифтов и `wl_shm`-слоты при этом сохраняются, поэтому повторное открытие занимает `< 0.2 ms`.
- **Прямая стыковка с композиторами**: Unix-сокеты без запуска `niri msg` / `hyprctl` / `swaymsg` (`$NIRI_SOCKET`, `$HYPRLAND_INSTANCE_SIGNATURE`, `$SWAYSOCK`) + X11-фолбэк. По умолчанию панель прижата к краю инвентаря (`986 / 1600 * height`, как в Exiled Exchange 2) и подстраивается под ресайз окна.
- **Глобальные хоткеи с перехватом**: гибрид `XGrabKey(GrabMode::SYNC)` + XInput2 fallback. `Ctrl+D` работает в quick-режиме (держишь — видно, отпустил — скрылось), `Ctrl+Alt+D` — закреплённое окно. Поддержка русской раскладки, одиночных клавиш (`F1`–`F12`, `` ` `` / `~` / `ё`) и кнопки записи `Rec` в настройках.
- **Цены и фильтры уровня EE2**: пересчёт в одну валюту по курсам `poe.ninja` с дисковым кэшем (`rates.json`, TTL 6 ч), счётчик `P/S` аффиксов, метки типов модов (`IMP`, `CFT`, `FRC`, `DES`, `RUNE`, `ENC`, `PSEUDO`), нормализация `(Q20)`, фильтры `Corrupted` / `Sanctified` / `Instant buyout` / возраст листинга, псевдо-тоталы, дедупликация продавцов (`collapse = true`), `Allocates`, `Retry` с обратным отсчётом на `429`.
- **Буфер без сюрпризов**: нетекстовое содержимое (скриншоты/картинки) не затирается, пустой буфер корректно освобождается, временные записи помечаются `x-kde-passwordManagerHint = secret`.
- **Настройки и масштаб**: `Shift+Space` открывает встроенные настройки (хоткеи, язык, лиги PoE 1/PoE 2, валюта, режим копирования, `POESESSID`, сторона/монитор, масштаб `85%`–`160%`). Всё пишется в `~/.config/poe-tradderr/config.toml` атомарно.

![Настройки poe-tradderr](./docs/screens/overlay-settings.png)

- **CLI для диагностики и разработки**: `--doctor`, `--status`, `--capture-once`, `--parse`, `--price`, `--preview`, `--ctl`.

## Установка и запуск

### Зависимости

- Wayland-композитор с `wlr-layer-shell`: `niri`, `Hyprland` или `Sway`.
- Path of Exile в режиме **borderless / windowed** (истинный fullscreen скрывает layer-shell поверхности).
- В системе: `libxkbcommon`, шрифт `JetBrains Mono` (рекомендуется), `xdg-utils` (для ссылок в браузер/Wiki/PoEDB/CoE).
- Для сборки из исходников: Rust `1.99.1` (зафиксирован в `rust-toolchain.toml`), `libwayland-dev` / `libxkbcommon-dev`.

### Из готового релиза (Linux x86_64)

```sh
curl -fsSL https://github.com/12sorry/poe-tradderr/releases/latest/download/install-release.sh | sh
```

Или вручную: скачать `poetradderr-v0.1.0-linux-x86_64.tar.gz` и `SHA256SUMS` из Releases, распаковать и выполнить:

```sh
./packaging/install.sh --no-build
```

Опции `install-release.sh`: `--version v0.1.0`, `--prefix /usr/local`, `--uninstall`.

### Arch Linux (`PKGBUILD`)

```sh
cd packaging
makepkg -si
```

### Из исходников

```sh
cargo data-sync                  # скачать data/poe1 и data/poe2 по data.lock
./packaging/install.sh           # собрать release и поставить в ~/.local
```

Полезные флаги `packaging/install.sh`:
- `--link` — симлинк на `data/` вместо копирования;
- `--dev` — симлинк и на `target/release/poetradderr`, и на `data/`;
- `--no-build` — не запускать `cargo build`;
- `--uninstall` — удалить бинарник, данные, иконку и `.desktop`;
- `PREFIX=/usr/local` — системная установка (сначала соберите от обычного пользователя, затем `sudo PREFIX=/usr/local ./packaging/install.sh --no-build`).

### Проверка, CLI и разработка

```sh
poetradderr --doctor                               # проверка конфига, снапшотов, X11/Wayland, композитора и API
poetradderr --status                               # окно игры и ответ композитора
poetradderr --capture-once                         # разовый захват предмета под курсором
poetradderr --parse item.txt ru --game poe2        # разбор предмета с диска
poetradderr --price item.txt en --game poe2        # живой прайсчек в терминале
poetradderr --preview item.txt ru --game poe2      # предпросмотр панели без игры
poetradderr --ctl state                            # JSON-состояние запущенного оверлея

cargo xt dev                                       # пересобрать и перезапустить оверлей
cargo xt check                                     # fmt --check, clippy -D warnings, тесты
cargo run --release -p pt-core --example bench     # бенчмарки загрузки, парсинга и запросов
```

## Горячие клавиши

| Клавиши | Действие |
| --- | --- |
| `Ctrl+D` (глобально, удержание) | Быстрый прайсчек: открыт, пока зажата клавиша (клик по панели закрепляет) |
| `Ctrl+Alt+D` (глобально) | Закреплённый прайсчек: остаётся открытым до `Esc` |
| `Shift+Space` (глобально) | Открыть / закрыть настройки |
| `Esc` (в фокусе панели) | Скрыть панель или закрыть настройки |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` (в фокусе панели) | Масштаб UI (`85%`–`160%`) |
| `Ctrl+Q` (в фокусе панели) | Выход |

Повторный запуск бинарника не открывает вторую копию, а переключает видимость уже запущенной панели. Лог пишется в `~/.local/state/poe-tradderr/poetradderr.log` (ротация до 3 файлов по 5 MiB; `PT_LOG=<path|off>`, `RUST_LOG`).

## Конфигурация

Опциональный `~/.config/poe-tradderr/config.toml` (путь переопределяется `PT_CONFIG`):

```toml
hotkey = "Ctrl+D"
lock_hotkey = "Ctrl+Alt+D"
settings_hotkey = "Shift+Space"
copy_mode = "advanced"           # "advanced" (Ctrl+Alt+C) или "plain" (Ctrl+C)
listing_age = "any"              # "any", "1hour", "3hours", "12hours", "1day", "3days", "1week"
league = "auto"
poe1_league = "auto"
poe2_league = "auto"
poe1_currency = "chaos_divine"   # "chaos_divine", "chaos", "divine", "any"
poe2_currency = "exalted_divine" # "exalted_divine", "exalted", "chaos", "divine", "any"
language = "auto"                # "auto", "en", "ru", "ko", "cmn-Hant"
poe2_status = "available"        # "available" или "securable" (instant buyout)
# poesessid = ""                 # опционально; уходит только на домены GGG

[panel]
anchor = "inventory"             # "inventory", "auto", "left", "right"
output = "active"                # "active" или имя Wayland output, напр. "DP-1"
scale_pct = 100                  # 85..160

[clipboard]
restore = true
```

Переменные `PT_LEAGUE`, `PT_LANG`, `PT_CONFIG`, `PT_DATA_DIR`, `PT_GAME` имеют приоритет над файлом. Изменения подхватываются через **Reload config** в трее или сохранение настроек.

## Структура проекта

```text
Cargo.toml              workspace, unsafe_code = "forbid", profile.release (thin LTO + strip)
data.lock               зафиксированные коммиты снапшотов poe1 и poe2
app/pt/                 бинарник poetradderr (CPUI + cpui-layer-shell, тема Tuff Mono)
crates/pt-core/         config, cache, cli, compositor (niri/Hyprland/Sway), format, i18n, tray, log
crates/pt-data/         загрузчик items.ndjson / stats.ndjson / client_strings.js
crates/pt-host/         X11-слой: поиск окна, буфер, XTest, гибридные хоткеи + примеры-пробы
crates/pt-item/         парсер предметов и сопоставление статов
crates/pt-trade/        торговый API, rate-limit, псевдо-статы, bulk, poe.ninja
xtask/                  cargo data-sync и cargo xt dev|check|preview
packaging/              install.sh, install-release.sh, PKGBUILD, .desktop, .svg
docs/architecture.md    подробное описание архитектуры
docs/screens/           актуальные скриншоты оверлея
.github/workflows/      ci.yml (fmt/clippy/test/Xvfb/package) и release.yml
```

## Ограничения

- **Только borderless / windowed** — в настоящем fullscreen `niri`, Hyprland и Sway прячут `wlr-layer-shell` поверхности.
- **Простой `Ctrl+C`** не содержит меток `crafted`/`fractured` и тиров; для полного парсинга нужен `copy_mode = "advanced"`.
- **Hyprland и Sway** проверены на mock-сокетах и JSON-фикстурах; живая обкатка идёт на `niri`.
- **Английский хром** используется как фолбэк для `ko` и `cmn-Hant` (общие слова берутся из апстрима).
- Игровые данные не включены в git — для сборки из исходников сначала нужен `cargo data-sync`.

## Лицензия

Формально — [MIT](./LICENSE) (см. также [Awakened PoE Trade](https://github.com/SnosMe/awakened-poe-trade), MIT, Copyright (c) 2020 Alexander Drozdov, и [Exiled Exchange 2](https://github.com/Kvan7/Exiled-Exchange-2)). По духу — WTFPL, см. дисклеймер выше.
