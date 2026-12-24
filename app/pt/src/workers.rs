//! Background worker tasks, iced subscriptions, and external process helpers.

use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use iced::futures::SinkExt as _;
use pt_data::Game;
use pt_host::hotkey::{Combo, HotkeyEvent, Hotkeys};
use pt_host::{CaptureOptions, Host};
use pt_item::Item;
use pt_trade::{
    BulkOutcome, CancelToken, NinjaQuote, Poe2Rates, PropertyChoice, PseudoChoice, QueryOptions,
    SearchOutcome, StatChoice,
};

use crate::cache::{
    divine_rate, ninja_quote_for, parse_item, poe2_overview_cached, search_cache, search_league,
    unsupported_language_error,
};
use crate::compositor::{CompositorWindow, query_game_window};
use crate::format::error_text;
use crate::lang::Lang;
use crate::{CaptureResult, DEBOUNCE_MS, GAME_TITLE, Message, WATCHDOG_SECS, host_game_to_data};

/// Spawns `xdg-open` detached from stdio and reaps its exit status on a tiny helper thread so
/// repeated browser opens never leave `<defunct>` zombie processes behind.
pub(crate) fn open_url(url: &str) -> std::io::Result<()> {
    let mut child = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let _ = std::thread::Builder::new()
        .name("pt-open-reap".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// Streams the periodic connection check into the application.
///
/// `iced::time::every` is only available for the tokio and smol executors; this build runs on the
/// plain thread pool, so the timer is an `async_io::Timer`, the same way the bound debounce works.
pub(crate) fn watchdog_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(
        4,
        |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            loop {
                async_io::Timer::after(Duration::from_secs(WATCHDOG_SECS)).await;
                if output.send(Message::Watchdog).await.is_err() {
                    break;
                }
            }
        },
    )
}

/// Streams global hotkey presses into the application.
///
/// The signature is dictated by `Subscription::run_with`, which hands the stream builder a reference to
/// the key it was registered with.
pub(crate) fn hotkey_stream(
    key: &(String, Combo, Combo, Combo),
) -> impl iced::futures::Stream<Item = Message> + use<> {
    let (x_display, capture_combo, lock_combo, settings_combo) = key.clone();
    tracing::info!(
        %x_display,
        capture = %capture_combo,
        lock = %lock_combo,
        settings = %settings_combo,
        "starting the hotkey listener"
    );
    iced::stream::channel(
        16,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            let mut combos = vec![capture_combo];
            if !combos.contains(&lock_combo) {
                combos.push(lock_combo);
            }
            if !combos.contains(&settings_combo) {
                combos.push(settings_combo);
            }
            let (guard_tx, guard_rx) = iced::futures::channel::oneshot::channel();
            let mut fwd_out = output.clone();
            std::thread::spawn(move || match Hotkeys::spawn_for_game(&x_display, &combos) {
                Ok(hotkeys) => {
                    let (guard, receiver) = hotkeys.into_parts();
                    if guard_tx.send(guard).is_err() {
                        // Subscription was dropped before spawn completed; dropping `guard`
                        // releases the grabs immediately.
                        return;
                    }
                    let _ = fwd_out.try_send(Message::HotkeyReady);
                    for event in receiver {
                        let message = match event {
                            HotkeyEvent::Pressed(press) => Message::Hotkey(press),
                            HotkeyEvent::Released(combo) => Message::HotkeyReleased(combo),
                        };
                        if fwd_out.try_send(message).is_err() {
                            return;
                        }
                    }
                    let _ = fwd_out.try_send(Message::HotkeyError(String::from(
                        "hotkey listener stopped",
                    )));
                }
                Err(error) => {
                    tracing::error!(
                        %error,
                        capture = %capture_combo,
                        lock = %lock_combo,
                        settings = %settings_combo,
                        "global hotkeys are unavailable"
                    );
                    let _ = output.try_send(Message::HotkeyError(error.to_string()));
                }
            });
            // Keep `HotkeysGuard` alive for the lifetime of this subscription so saving new hotkeys
            // in Settings drops the guard and ungrabs the old keys cleanly.
            let _guard = guard_rx.await.ok();
            std::future::pending::<()>().await;
        },
    )
}

/// Waits out a bound edit before the search runs.
///
/// iced runs `Task::perform` on a plain futures thread pool with no tokio reactor, so
/// `tokio::time::sleep` would panic there and the timer would never fire; `async_io::Timer` works
/// on any executor.
pub(crate) async fn debounce() {
    async_io::Timer::after(Duration::from_millis(DEBOUNCE_MS)).await;
}

pub(crate) fn lock(host: &Arc<Mutex<Host>>) -> MutexGuard<'_, Host> {
    host.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Finds the game on a worker thread.
pub(crate) async fn connect_host() -> Result<(Arc<Host>, Option<CompositorWindow>), String> {
    run_blocking(|| {
        Host::connect(GAME_TITLE)
            .map(|host| (Arc::new(host), query_game_window()))
            .map_err(|error| error.to_string())
    })
    .await
    .and_then(|result| result)
}

/// Hands the captured text back to the clipboard on a worker thread.
pub(crate) async fn copy_text(host: Arc<Mutex<Host>>, text: String) {
    let _ = run_blocking(move || lock(&host).write_clipboard(text)).await;
}

/// Runs the whole capture off the UI thread: the clipboard round trip and the parse.
///
/// The parse needs the game data, which may have to be read from disk the first time the client
/// speaks a new language; that is I/O the UI thread must not do.
pub(crate) async fn capture(
    host: Arc<Mutex<Host>>,
    options: CaptureOptions,
    hold_combo: Option<Combo>,
    ui_lang: Lang,
) -> Result<CaptureResult, String> {
    run_blocking(move || {
        let started = Instant::now();
        let (item, hold_still_down) = {
            let mut host = lock(&host);
            let item = host.capture_item_text(&options).map_err(|error| {
                tracing::warn!(
                    capture_ms = started.elapsed().as_millis() as u64,
                    %error,
                    "item capture failed"
                );
                error.to_string()
            })?;
            // Sample physical hold state after `send_copy`'s `InjectGuard` finishes so a quick
            // tap that already released before the panel opened skips the trade query.
            let hold_still_down = hold_combo.is_none_or(|combo| host.is_combo_held(combo));
            (item, hold_still_down)
        };
        let capture_ms = started.elapsed().as_millis() as u64;
        let game = host_game_to_data(item.game);
        let parse_started = Instant::now();
        let parsed = if pt_data::is_supported_language(item.language) {
            parse_item_caught(game, &item.text, item.language)
        } else {
            Err(unsupported_language_error(item.language, Some(&ui_lang)))
        };
        let parse_ms = parse_started.elapsed().as_millis() as u64;
        tracing::info!(
            capture_ms,
            parse_ms,
            hold_still_down,
            game = %game.label(),
            language = item.language,
            "item captured"
        );
        let compositor_window = query_game_window();
        Ok(CaptureResult {
            item,
            parsed,
            hold_still_down,
            compositor_window,
        })
    })
    .await
    .and_then(|result| result)
}

/// Parses captured text, turning a parser panic into an error.
///
/// The parser reads a string that came from the outside world, so it must not panic (and its tests
/// cover that). `catch_unwind` is the cheap second line: a panic here kills the whole overlay,
/// while an error only shows as "could not parse" in the panel.
fn parse_item_caught(game: Game, text: &str, lang: &str) -> Result<Item, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        parse_item(game, text, lang)
    }))
    .unwrap_or_else(|_| Err(String::from("the item text could not be parsed")))
}

/// Reports the current game window geometry off the UI thread, or `None` if it disappeared.
pub(crate) async fn host_alive(
    host: Arc<Mutex<Host>>,
) -> (Option<pt_host::WindowGeometry>, Option<CompositorWindow>) {
    run_blocking(move || {
        let geom = lock(&host).game().ok().map(|game| game.geometry);
        let compositor = geom.and_then(|_| query_game_window());
        (geom, compositor)
    })
    .await
    .unwrap_or((None, None))
}

/// Runs game-data preload and league / currency overview warm-up off the UI thread.
pub(crate) async fn warm_caches(
    client: pt_trade::Client,
    game: Game,
    league_override: Option<String>,
    preferred_lang: Option<String>,
) {
    let _ = run_blocking(move || {
        // Warm local item/stat snapshots first so the very first capture parses without disk lag.
        let _ = crate::cache::game_data(game, "en");
        if let Some(tag) = preferred_lang.as_deref()
            && tag != "en"
            && pt_data::is_supported_language(tag)
        {
            let _ = crate::cache::game_data(game, tag);
        }
        if preferred_lang.as_deref() != Some("ru")
            && pt_data::snapshot_dir(&crate::cache::data_root(), game, "ru")
                .join("items.ndjson")
                .exists()
        {
            let _ = crate::cache::game_data(game, "ru");
        }
        let Ok(league) = search_league(&client, game, league_override.as_deref()) else {
            return;
        };
        if game == Game::Poe2 {
            let _ = poe2_overview_cached(&client, &league, "Currency");
        }
    })
    .await;
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn price_check(
    client: pt_trade::Client,
    item: Item,
    choices: Vec<StatChoice>,
    properties: Vec<PropertyChoice>,
    pseudo: Vec<PseudoChoice>,
    options: QueryOptions,
    league_override: Option<String>,
    bypass_cache: bool,
    cancel: CancelToken,
    lang: Lang,
    mut on_search: impl FnMut(pt_trade::SearchProgress) + Send + 'static,
    mut notice: impl FnMut(pt_trade::Notice) + Send + 'static,
) -> Result<SearchOutcome, String> {
    run_blocking(move || {
        let game = item.game;
        let league = search_league(&client, game, league_override.as_deref())?;
        let request = pt_trade::build_query_with_options(
            &item,
            &league,
            &choices,
            &properties,
            &pseudo,
            options,
        );
        let cache_key = serde_json::to_string(&request)
            .ok()
            .map(|body| (game, league.clone(), body));
        if !bypass_cache
            && let Some(key) = &cache_key
            && let Some(cached) = search_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(key, Instant::now())
        {
            return Ok(cached);
        }
        let outcome = client
            .price_check_progressive(
                game,
                &league,
                &request,
                &cancel,
                &mut on_search,
                &mut notice,
            )
            .map_err(|error| error_text(&error, &lang))?;
        if let Some(key) = cache_key {
            search_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, outcome.clone(), Instant::now());
        }
        Ok(outcome)
    })
    .await
    .and_then(|result| result)
}

/// Runs the bulk exchange off the UI thread, with the same league and notice handling as a search.
pub(crate) async fn bulk_check(
    client: pt_trade::Client,
    request: pt_trade::ExchangeRequest,
    league_override: Option<String>,
    cancel: CancelToken,
    lang: Lang,
    mut notice: impl FnMut(pt_trade::Notice) + Send + 'static,
) -> Result<BulkOutcome, String> {
    run_blocking(move || {
        let league = search_league(&client, Game::Poe1, league_override.as_deref())?;
        client
            .exchange_cancellable(&league, &request, &cancel, &mut notice)
            .map_err(|error| error_text(&error, &lang))
    })
    .await
    .and_then(|result| result)
}

/// Refreshes the divine rate off the UI thread, after the answer is already on screen. A failure is
/// only logged by [`divine_rate`]: the panel has the search result and the median falls back to the
/// currency the listing is priced in.
pub(crate) async fn rate_check(client: pt_trade::Client, league: String) -> Option<f64> {
    run_blocking(move || divine_rate(&client, &league, &mut |_| {}))
        .await
        .ok()
        .flatten()
}

pub(crate) async fn poe2_rate_check(client: pt_trade::Client, league: String) -> Option<Poe2Rates> {
    run_blocking(move || {
        poe2_overview_cached(&client, &league, "Currency")
            .ok()
            .map(|overview| overview.rates)
            .filter(Poe2Rates::is_valid)
    })
    .await
    .ok()
    .flatten()
}

pub(crate) async fn ninja_check(
    client: pt_trade::Client,
    item: Item,
    overview_type: &'static str,
    league_override: Option<String>,
) -> Result<NinjaQuote, String> {
    run_blocking(move || {
        let league = search_league(&client, Game::Poe2, league_override.as_deref())?;
        ninja_quote_for(&client, &league, overview_type, &item)
    })
    .await
    .and_then(|result| result)
}

async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (sender, receiver) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
        .await
        .map_err(|_| String::from("the worker thread died"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the debounce used to be `tokio::time::sleep`, which panics on the futures
    /// thread pool iced uses ("there is no reactor running") — a bound edit then killed a worker
    /// and never started the search. Running the real debounce on a runtime-less executor proves
    /// the replacement timer resolves there.
    #[test]
    fn the_debounce_timer_runs_without_a_runtime() {
        let started = Instant::now();
        iced::futures::executor::block_on(debounce());
        assert!(started.elapsed() >= Duration::from_millis(DEBOUNCE_MS - 10));
    }
}
