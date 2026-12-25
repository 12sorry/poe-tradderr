# Архитектура

`poe-tradderr` — нативный Linux-оверлей для проверки цен в **Path of Exile 1 и Path of Exile 2**. Без Electron, без Chromium, без прозрачных X11-окон поверх игры и без GPU/Vulkan (`0 MiB VRAM`).

## Главная асимметрия Linux/Wayland

Path of Exile под Linux — это Windows-сборка под Proton, то есть **X11-клиент внутри XWayland**. Отсюда жёсткое разделение на две половины в одном процессе:

- **Сторона игры (X11, `x11rb`)**: поиск окна игры, геометрия и фокус, глобальные хоткеи, инжект `Ctrl+Alt+C` / `Ctrl+C` через `XTest`, работа с `CLIPBOARD`.
- **Сторона оверлея (Wayland, `cpui 0.4.3` + [`cpui-layer-shell`](https://github.com/12sorry/cpui-layer-shell))**: нативная `zwlr_layer_surface_v1` поверхность, рендер целиком на CPU в `wl_shm` (`Xrgb8888`).

Оверлей не требует XWayland для собственного окна, `--ozone-platform` костылей и fullscreen-прозрачных подложек. На чистой Wayland-сессии всё работает, пока у игры есть XWayland-сервер (`xwayland-satellite` в `niri`, встроенный в Hyprland и Sway).

### Почему ушли с `iced` на `cpui` + `cpui-layer-shell`

Раньше фронтенд жил на `iced 0.14` + `iced_exwlshell` (сохранён в архивной ветке `legacy-iced`). Переход на `cpui` + собственный минимальный крейт [`cpui-layer-shell`](https://github.com/12sorry/cpui-layer-shell) дал:

- **0 MiB VRAM** и отсутствие Vulkan/GPU-зависимостей (в `ldd` всего 4 системные библиотеки: `libxkbcommon`, `libgcc_s`, `libm`, `libc`);
- **372 крейта** в `Cargo.lock` и релизный бинарник **`12.1 MiB`** (с `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`);
- отсутствие `tokio` и `iced`-рантайма — все фоновые задачи живут на обычных `std::thread`;
- полный контроль над жизненным циклом `zwlr_layer_surface_v1`, кэшем шрифтов и `wl_shm`-блитом.

## Жизненный цикл поверхности и рендер

Приложение работает как фоновый процесс с иконкой в трее (`ksni`, StatusNotifierItem) и стартует скрытым (кроме `--preview`):

- **`hide()`** уничтожает `wl_surface` и `zwlr_layer_surface_v1`, чтобы над игрой не висела невидимая поверхность — клики, VRR и direct scanout остаются нетронутыми.
- **`cpui-layer-shell` кэширует `Offscreen` (`FontSystem` + кэш глифов) и `wl_shm`-слоты** между `hide()` и `show()`. Холодное открытие стоит `~9.8 ms`, тёплое повторное — **`~0.19 ms`**.
- **Блит `Xrgb8888`** пишет в `wl_shm` напрямую через `copy_from_slice` / `memcpy` без попиксельной маски альфа-канала (`| 0xff00_0000`).
- **Кэш отображения в `AppState`**: `ItemViewCache` и `TradeViewCache` пересчитываются только при событиях (захват, поиск, смена валюты/настроек, обновление курса), а не на каждый кадр.
- **Один поток для UI, всё тяжёлое — в воркерах**: `Host::connect`, захват буфера, парсинг предмета (под `catch_unwind`), загрузка снапшотов, торговые запросы и запись буфера не блокируют UI.

## Композиторы и стыковка с инвентарём

Модуль [`pt-core::compositor`](../crates/pt-core/src/compositor.rs) общается с композитором напрямую по Unix-сокету (без запуска `niri msg`, `hyprctl`, `swaymsg`), с таймаутом `150 ms` и лимитом ответа `8 MiB`:

| Композитор | Переменная / сокет | Протокол |
| --- | --- | --- |
| `niri` | `$NIRI_SOCKET` | JSON-строки `"Windows"` / `"Workspaces"` |
| `Hyprland` | `$HYPRLAND_INSTANCE_SIGNATURE` (`$XDG_RUNTIME_DIR/hypr/<sig>/.socket.sock`, фолбэк `/tmp/hypr/...`) | `j/clients` + `j/monitors` |
| `Sway` | `$SWAYSOCK` | бинарный `i3-ipc` (`GET_TREE = 4`), исключает `window_rect` рамки/заголовки и `__i3` |

Порядок опроса: `niri` → `Hyprland` → `Sway` (устаревшая переменная окружения не ломает фолбэк). Все координаты приводятся к **логическим координатам относительно своего output** (включая мониторы с отрицательными `x`/`y` в Hyprland). При отсутствии поддерживаемого IPC работает X11-фолбэк.

[`app/pt/src/layout.rs`](../app/pt/src/layout.rs) стыкует оверлей к игре:

- по умолчанию (`anchor = "inventory"`) панель прижата к левой границе инвентаря по формуле `986 / 1600 * height` (как в Awakened PoE Trade / Exiled Exchange 2) и повторяет высоту окна игры;
- режимы `auto` (со стороны, противоположной курсору), `left`, `right`;
- живой масштаб интерфейса `scale_pct` (`85%`–`160%`, `Ctrl++`/`Ctrl+-`/`Ctrl+0`) корректно расширяет панель без выхода за пределы экрана.

На горячем пути захвата `compositor::query_game_window()` пропускается, если геометрия X11-окна не изменилась.

## Слой хоста (`crates/pt-host`)

`pt-host` — единственный крейт, говорящий с X11 (`x11rb`).

### Глобальные хоткеи (`pt_host::hotkey`)

Используется гибрид **`XGrabKey(GrabMode::SYNC)` + XInput2 raw-events fallback**:

- **`XGrabKey(GrabMode::SYNC)`** (основной режим): пассивный захват на root-окне для всех 4 комбинаций `CapsLock`/`NumLock`. Если в фокусе PoE, `AllowEvents(AsyncKeyboard)` поглощает нажатие до физического `KeyRelease`, чтобы игра не видела лишних нажатий (например, переката на `Ctrl+D`). Если в фокусе другое окно, `AllowEvents(ReplayKeyboard)` пропускает клавишу прозрачно.
- **XInput2 raw events** (фолбэк): включается автоматически, если `XGrabKey` не удался (`BadAccess`). Наблюдает без перехвата.
- **Раскладка и одиночные клавиши**: `clean_state_mask` отбрасывает `CapsLock`, `NumLock`, кнопки мыши и биты XKB-группы (`0x2000` для RU). Поддерживаются одиночные клавиши (`F1`–`F12`, `` ` `` / `~` / `ё` на `TLDE`, пунктуация). На `MappingNotify` грабы перерегистрируются.
- **Quick-режим и залипания**: `hotkey` (по умолчанию `Ctrl+D`) удерживает окно, пока клавиша зажата; `lock_hotkey` (`Ctrl+Alt+D`) закрепляет окно; клик по панели переводит quick → pinned. После `Event::SurfaceKeyReleased` в Wayland (включая русскую `ё` / `0x6a3`) вызывается `HotkeysGuard::clear_holds()`, чтобы залипший hold не съедал следующее нажатие.
- **Запрет опасных биндов**: `Ctrl+C`, голый `Space` и голый `Tab` отклоняются.

### Захват буфера и ввод (`clipboard.rs`, `input.rs`)

- **Кэшированные `CopyKeycodes`** и атомы X11 (`CLIPBOARD`, `UTF8_STRING`, `TEXT`, приватное свойство) резолвятся один раз.
- **Перед инжектом `Ctrl+Alt+C` / `Ctrl+C`** хост ждёт физического отпускания триггер-клавиши (до `200 ms`), чтобы игра не получила `Ctrl+<trigger>+C`.
- **Тайминги захвата**: `MODIFIER_STEP_DELAY = 4 ms`, `MODIFIER_SETTLE_DELAY = 14 ms`, `KEY_HOLD_DELAY = 14 ms`, `POLL_DELAY = 2 ms`. На PoE 2 вживую это даёт **`45–50 ms`** (медиана `48 ms`, `attempts=1`).
- **Сохранность буфера**: нетекстовое содержимое (скриншоты/картинки) не перезаписывается и не сбрасывается. Если буфер был пуст, после захвата `SetSelectionOwner(NONE)` освобождает selection. Временные записи несут `x-kde-passwordManagerHint = secret`.
- **Watchdog**: `2 s` при отсутствии игры, `5 s` при подключённой игре. UI-поток пробуждается только при смене состояния или геометрии — в простое **`0` добровольных переключений контекста за 5 с**.

## Данные и парсер (`pt-data`, `pt-item`)

Игровые данные не коммитятся в репозиторий — их скачивает `cargo data-sync` по коммитам из [`data.lock`](../data.lock):

- **PoE 1** (`data/poe1/<lang>/`): `SnosMe/awakened-poe-trade`
- **PoE 2** (`data/poe2/<lang>/`): `Kvan7/Exiled-Exchange-2`
- Поддерживаемые языки клиента: `en`, `ru`, `ko`, `cmn-Hant` (хром интерфейса локализован для `en`/`ru`, остальные подтягивают общие термины из `app_i18n.json` и падают обратно на `en` для собственных строк).

Как устроен парсинг:

- `pt-data` парсит `items.ndjson`, `stats.ndjson` и `client_strings.js` (собственный лёгкий парсер JS-литералов) в заранее выделенные `HashMap` (`with_capacity`). При старте прогревается только активный язык.
- `pt-item` разбирает секции, базовый тип (включая `magicBasetype`), свойства (`Spirit`, `Reload Time`, раздельный стихийный урон, `Runic Ward`, `Waystone Tier`, `Charm Slots`, рун-сокеты), состояния и модификаторы (включая многострочные спаны и группы `filter` / `only-type` / `with-ref`).
- Расширенная копия (`Ctrl+Alt+C`, `copy_mode = "advanced"`) читает заголовки `{ ... }`, вычисляет **счётчик `P/S`**, тиры, типы модов (`IMP`, `CFT`, `FRC`, `DES`, `RUNE`, `ENC`, `PSEUDO`), суффикс `(fractured)` в PoE 2 и нормализацию свойств к `Q20`.

Замеры на реальных снапшотах (release, `i7-8700`): загрузка `poe2/en` — **`10.5 ms`**, `poe2/ru` — **`13.4 ms`**, `poe1/en` — **`20.5 ms`**; парсинг предмета PoE 2 — **`7–82 µs`**.

## Трейд и курсы (`pt-trade`)

Синхронный HTTP-клиент на `ureq` без `tokio`:

- Отдельные бакеты rate-limit на каждую пару `(Game, Kind, rule)` из `X-Rate-Limit-Ip` и `X-Rate-Limit-Account` (длинные окна не отравляют короткие), запас `500 ms`, автоматическое ожидание и один ретрай на `429` (`≤ 30 s`).
- `CancelToken` отменяет устаревшие поиски; `SearchProgress` показывает статус сразу после `POST /search`, не дожидаясь `GET /fetch`.
- Кэш одинаковых запросов в памяти (`60 s`, кнопка `Refresh` обходит его), дебаунс правок фильтров (`350 ms`).
- По умолчанию `trade_filters.collapse = true` (одно объявление от продавца против прайсфиксинга).
- Фильтры состояния: `Corrupted` (`Uncorrupted`/`Any`/`Corrupted`), `Sanctified`, PoE 2 `Instant buyout` (`available`/`securable`), возраст листинга, `Category`/`Exact base`, `Allocates`, псевдо-тоталы (резисты, жизнь, мана, ES, атрибуты, скорость).
- Опциональный `POESESSID` отправляется только на домены GGG.
- PoE 1 поддерживает bulk exchange (`/api/trade/exchange`), PoE 2 использует публичный обзор `poe.ninja` для курсов и стаков. Курсы кэшируются на диск в `$XDG_CACHE_HOME/poe-tradderr/rates.json` (TTL `6 h`), чтобы первый поиск после перезапуска сразу пересчитывал цены в целевую валюту (`chaos`/`exalted`/`divine`).

## Управление, логи и CI

- **Single-instance Unix socket** (`$XDG_RUNTIME_DIR/poe-tradderr.sock`): повторный запуск переключает видимость панели; `poetradderr --ctl <cmd>` управляет запущенным процессом (`toggle`, `show`, `hide`, `settings`, `close-settings`, `filters-open`, `filters-close`, `feed`, `feed-offline`, `state`, `quit`).
- **Логи**: `~/.local/state/poe-tradderr/poetradderr.log` (ротация до 3 файлов по 5 MiB; `PT_LOG=<path|off>`, `RUST_LOG`).
- **Workspace**:
  - `app/pt` — бинарник `poetradderr` (`cpui` + `cpui-layer-shell`, тема Tuff Mono);
  - `crates/pt-core` — конфиг, кэш, CLI (`--doctor`, `--status`, `--parse`, `--price`, `--preview`, `--ctl`), `compositor`, форматирование, i18n, трей, логи, сокет;
  - `crates/pt-data` — загрузка снапшотов `poe1`/`poe2`;
  - `crates/pt-host` — X11, буфер, XTest, гибридные хоткеи;
  - `crates/pt-item` — парсер предметов и сопоставление статов;
  - `crates/pt-trade` — запросы к торговому API, rate-limit, псевдо-статы, `poe.ninja`;
  - `xtask` — `cargo data-sync`, `cargo xt dev|check|preview`.
- **CI (`.github/workflows/ci.yml`)**: `fmt`, `clippy -D warnings`, тесты с `PT_REQUIRE_DATA=1`, X11-пробы под `Xvfb` (`clipboard_probe`, `xtest_probe`, `hotkey_probe`), nightly-прогон против `master` апстримов, релизная сборка + smoke-тест `install.sh --no-build`.

## Известные ограничения

- Истинный fullscreen скрывает `wlr-layer-shell` поверхности на `niri`, Hyprland и Sway — нужна игра в режиме **borderless / windowed**.
- В `Xvfb` нельзя честно симулировать русскую раскладку (`xmodmap`/`setxkbmap` возвращают `0`, но оставляют US-карту) — выбор физического keycode покрыт юнит-тестами в `pt_host::input`, живая проверка делается вручную.
- Живые сокеты Hyprland и Sway покрыты тестами на mock-сокетах и JSON-фикстурах; основная обкатка идёт на `niri`.
- Простой текст (`Ctrl+C`) не содержит меток `crafted`/`fractured` и тиров — для них нужен `copy_mode = "advanced"`.
- Медианный пересчёт работает по валютам с известным курсом (`chaos`, `exalted`, `divine`).
