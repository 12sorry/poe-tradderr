//! Headless CLI subcommands (`--help`, `--version`, `--status`, `--capture-once`, `--parse`,
//! `--price`, `--preview`, `--doctor`, `--ctl`).

use std::sync::Arc;

use pt_data::{Data, Game};
use pt_host::{CaptureOptions, GameKind, Host};
use pt_item::Item;

use crate::cache::{MarketRate, game_data, ninja_quote_for, parse_item, search_league};
use crate::compositor;
use crate::config;
use crate::format::{amount_text, median_text, rate_text};
use crate::instance;
use crate::lang::Lang;

pub const GAME_TITLE: &str = "Path of Exile";
/// A price check shows the cheapest few deduplicated listings; the browser link shows the rest.
pub const LISTINGS_SHOWN: usize = 8;

pub fn host_game_to_data(game: GameKind) -> Game {
    match game {
        GameKind::Poe1 => Game::Poe1,
        GameKind::Poe2 => Game::Poe2,
    }
}

/// Prints CLI usage for the given binary name.
pub fn print_help(bin_name: &str) {
    println!(
        "\
{bin_name} {}
Native Linux Wayland overlay for Path of Exile 1 & 2.

USAGE:
  {bin_name} [OPTIONS]

OPTIONS:
  -h, --help                                 Show this help message
  -V, --version                              Show version information
      --doctor [--offline]                   Run non-intrusive health diagnostics
      --ctl <command...>                     Send a command to the running overlay
      --preview <item.txt> [lang] [--game]   Open overlay with an item from disk
      --parse <item.txt> [lang] [--game]     Parse item text from disk
      --price <item.txt> [lang] [--game]     Parse item text and run a live trade query
      --status                               Print game window info and exit
      --capture-once                         Capture hovered item once and print it

FLAGS:
      --game <poe1|poe2>                     Override game (defaults to PT_GAME or poe1)",
        env!("CARGO_PKG_VERSION")
    );
}

/// Prints version information for the given binary name.
pub fn print_version(bin_name: &str) {
    println!("{bin_name} {}", env!("CARGO_PKG_VERSION"));
}

/// `--preview` hands the panel an item from a file and the language it was written in.
#[derive(Clone)]
pub struct Preview {
    pub game: Game,
    pub data: Arc<Data>,
    pub item: Item,
    pub lang: String,
}

/// Parses optional `--game poe1|poe2` anywhere after the subcommand flag, returning the remaining
/// positional arguments and the selected game (defaulting to `PT_GAME` or PoE 1).
fn parse_game_flag(args: &[String]) -> anyhow::Result<(Game, Vec<String>)> {
    let mut game = match std::env::var("PT_GAME") {
        Ok(value) if !value.trim().is_empty() => Game::parse_str(&value)
            .ok_or_else(|| anyhow::anyhow!("unknown PT_GAME {value:?}; expected poe1 or poe2"))?,
        _ => Game::Poe1,
    };
    let mut rest = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--game" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("--game needs a value (poe1 or poe2)"))?;
            game = Game::parse_str(value).ok_or_else(|| {
                anyhow::anyhow!("unknown --game {value:?}; expected poe1 or poe2")
            })?;
        } else {
            rest.push(arg.clone());
        }
    }
    Ok((game, rest))
}

/// `--preview <file> [lang] [--game poe1|poe2]`: the panel with the item from a file, without the
/// game.
///
/// This is the layout workbench: it shows the filters, the wrapping and the trade listings for a
/// real capture without needing the game focused, and it runs next to a normal copy.
pub fn preview_item(args: &[String]) -> anyhow::Result<Preview> {
    let (game, rest) = parse_game_flag(&args[1..])?;
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr --preview <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let data = game_data(game, lang).map_err(anyhow::Error::msg)?;
    let item = pt_item::parse(&text, &data).map_err(anyhow::Error::msg)?;
    Ok(Preview {
        game,
        data,
        item,
        lang: lang.to_owned(),
    })
}

/// `--ctl <command...>`: sends a control command to the running overlay over its Unix socket.
pub fn run_ctl(args: &[String]) -> anyhow::Result<()> {
    if args.len() < 2 {
        anyhow::bail!(
            "usage: poetradderr --ctl <toggle|show|hide|settings|close-settings|filters-open|filters-close|feed|feed-offline|state|quit> [args...]"
        );
    }
    let command = args[1..].join(" ");
    let reply = instance::send_control(&command)?;
    println!("{reply}");
    Ok(())
}

/// `--doctor [--offline]`: non-intrusive health check across config, data snapshots, fonts,
/// Wayland/X11 host, XKB keycodes, clipboard, and live trade APIs.
pub fn run_doctor(
    args: &[String],
    config: &config::Config,
    config_warnings: &[String],
) -> anyhow::Result<()> {
    let offline = args.iter().skip(1).any(|a| a == "--offline");
    let mut passed = 0usize;
    let mut warnings = 0usize;
    let mut failed = 0usize;

    let mut report = |status: &str, label: &str, detail: String| {
        println!("[{status}] {label}: {detail}");
        match status {
            "PASS" => passed += 1,
            "WARN" => warnings += 1,
            _ => failed += 1,
        }
    };

    // 1. Config
    let cfg_path = config::config_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| String::from("<none>"));
    if config_warnings.is_empty() {
        report(
            "PASS",
            "config",
            format!(
                "{cfg_path} (hotkey={}, lock={}, settings={}, copy={:?}, anchor={:?}, output={:?}, poe1_currency={:?}, poe2_currency={:?}, poesessid={})",
                config.hotkey,
                config.lock_hotkey,
                config.settings_hotkey,
                config.copy_mode,
                config.panel.anchor,
                config.panel.output,
                config.poe1_currency,
                config.poe2_currency,
                if config.effective_poesessid().is_some() {
                    "set"
                } else {
                    "unset"
                }
            ),
        );
    } else {
        report(
            "WARN",
            "config",
            format!("{cfg_path}: {}", config_warnings.join("; ")),
        );
    }

    // 2. Game data snapshots
    let mut ok_snaps = Vec::new();
    let mut bad_snaps = Vec::new();
    for game in [Game::Poe1, Game::Poe2] {
        for lang in ["en", "ru", "ko", "cmn-Hant"] {
            match game_data(game, lang) {
                Ok(_) => ok_snaps.push(format!("{}/{lang}", game.dir_name())),
                Err(error) => bad_snaps.push(format!("{}/{lang}: {error}", game.dir_name())),
            }
        }
    }
    if bad_snaps.is_empty() {
        report(
            "PASS",
            "snapshots",
            format!("{}/8 loaded ({})", ok_snaps.len(), ok_snaps.join(", ")),
        );
    } else {
        report(
            "FAIL",
            "snapshots",
            format!(
                "{}/8 loaded; errors: {}",
                ok_snaps.len(),
                bad_snaps.join("; ")
            ),
        );
    }

    // 3. Wayland env & socket
    let wl_display = std::env::var("WAYLAND_DISPLAY").ok();
    let sock = instance::socket_path();
    match (&wl_display, &sock) {
        (Some(d), Some(s)) => report(
            "PASS",
            "wayland",
            format!(
                "WAYLAND_DISPLAY={d}, socket={} (exists={})",
                s.display(),
                s.exists()
            ),
        ),
        _ => report(
            "WARN",
            "wayland",
            format!(
                "WAYLAND_DISPLAY={wl_display:?}, socket={}",
                sock.as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| String::from("<none>"))
            ),
        ),
    }

    // 3b. Compositor window-geometry IPC (niri / Hyprland / Sway)
    match compositor::detect_compositor() {
        Some(kind) => {
            let detail = match compositor::query_game_window() {
                Some(cw) => format!(
                    "{} (output={:?}, geom={}x{}, pos={:?},{:?}, floating={})",
                    kind.label(),
                    cw.output_name,
                    cw.width,
                    cw.height,
                    cw.x,
                    cw.y,
                    cw.is_floating
                ),
                None => format!("{} (no PoE window reported)", kind.label()),
            };
            report("PASS", "compositor", detail);
        }
        None => report(
            "WARN",
            "compositor",
            String::from("no supported IPC detected (niri/Hyprland/Sway); using X11 fallback"),
        ),
    }

    // 4. Font check
    match std::process::Command::new("fc-match")
        .args(["-f", "%{family}\n", "JetBrains Mono"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let family = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if family.to_ascii_lowercase().contains("jetbrains") {
                report("PASS", "font", format!("JetBrains Mono -> {family}"));
            } else {
                report(
                    "WARN",
                    "font",
                    format!("JetBrains Mono fallback -> {family}"),
                );
            }
        }
        Ok(out) => report("WARN", "font", format!("fc-match exited {}", out.status)),
        Err(error) => report("WARN", "font", format!("fc-match unavailable: {error}")),
    }

    // 5. X11 host, live game window, XKB keycodes, non-destructive clipboard probe
    let mut detected_game = Game::Poe2;
    match Host::connect(GAME_TITLE) {
        Ok(mut host) => {
            let display = host.display().to_owned();
            match host.game().cloned() {
                Ok(game) => {
                    detected_game = host_game_to_data(game.game);
                    let focused = host.is_game_focused().unwrap_or(false);
                    report(
                        "PASS",
                        "game_window",
                        format!(
                            "display {display} {:#x} {:?} class={:?} game={} geom={}x{}+{}+{} focused={focused}",
                            game.id,
                            game.title,
                            game.class,
                            detected_game.label(),
                            game.geometry.width,
                            game.geometry.height,
                            game.geometry.x,
                            game.geometry.y,
                        ),
                    );
                }
                Err(error) => report("FAIL", "game_window", error.to_string()),
            }

            let mut key_details = Vec::new();
            let mut key_failed = false;
            for (name, keysym) in [
                ("hotkey", config.hotkey.keysym),
                ("lock_hotkey", config.lock_hotkey.keysym),
                ("settings_hotkey", config.settings_hotkey.keysym),
                ("copy_C", 0x0063),
            ] {
                match host.resolve_keysym(keysym) {
                    Ok(code) => key_details.push(format!("{name}={code}")),
                    Err(error) => {
                        key_failed = true;
                        key_details.push(format!("{name}=ERR({error})"));
                    }
                }
            }
            report(
                if key_failed { "FAIL" } else { "PASS" },
                "xkb_keycodes",
                key_details.join(", "),
            );

            match host.read_clipboard() {
                Ok(Some(text)) => report(
                    "PASS",
                    "clipboard",
                    format!("readable ({} bytes, untouched)", text.len()),
                ),
                Ok(None) => report(
                    "PASS",
                    "clipboard",
                    String::from("empty / non-text (untouched)"),
                ),
                Err(error) => report("WARN", "clipboard", format!("read error: {error}")),
            }
        }
        Err(error) => {
            report("WARN", "game_window", format!("not found: {error}"));
        }
    }

    // 6. Live trade API & currency rate
    if !offline {
        let client = pt_trade::Client::new();
        client.set_poesessid(config.effective_poesessid());
        match search_league(
            &client,
            detected_game,
            config.league_override(detected_game),
        ) {
            Ok(league) => {
                report(
                    "PASS",
                    "league",
                    format!("{} -> {league}", detected_game.label()),
                );
                if detected_game == Game::Poe2 {
                    match client.poe2_rates(&league) {
                        Ok(rates) => report(
                            "PASS",
                            "rates",
                            format!(
                                "poe.ninja {league}: {} ex/div, {} c/div",
                                amount_text(rates.exalted_per_divine),
                                amount_text(rates.chaos_per_divine)
                            ),
                        ),
                        Err(error) => report("WARN", "rates", format!("poe.ninja: {error}")),
                    }
                } else {
                    match client.chaos_per_divine(&league) {
                        Ok(rate) => report(
                            "PASS",
                            "rates",
                            format!("poe.ninja {league}: {} c/div", amount_text(rate)),
                        ),
                        Err(error) => report("WARN", "rates", format!("poe.ninja: {error}")),
                    }
                }
            }
            Err(error) => report("FAIL", "league", error),
        }
    }

    println!("summary: {passed} passed, {warnings} warnings, {failed} failed");
    if failed > 0 {
        anyhow::bail!("doctor reported {failed} failure(s)");
    }
    Ok(())
}

/// Command line entry points that exercise the host without starting the overlay.
pub fn run_headless(args: &[String]) -> anyhow::Result<()> {
    let mut host = Host::connect(GAME_TITLE)?;
    let display = host.display().to_owned();
    {
        let game = host.game()?;
        println!(
            "display {display} window {:#x} {:?} class {:?} geometry {}x{} at {},{}",
            game.id,
            game.title,
            game.class,
            game.geometry.width,
            game.geometry.height,
            game.geometry.x,
            game.geometry.y,
        );
    }
    println!("focused: {}", host.is_game_focused()?);
    if let Some(cw) = compositor::query_game_window() {
        let kind = compositor::detect_compositor()
            .map(compositor::CompositorKind::label)
            .unwrap_or("unknown");
        let output = cw.output_name.as_deref().unwrap_or("-");
        let pos = match (cw.x, cw.y) {
            (Some(x), Some(y)) => format!("{x},{y}"),
            _ => String::from("-"),
        };
        println!(
            "compositor: {kind} output={output} geom={}x{} pos={pos} floating={}",
            cw.width, cw.height, cw.is_floating
        );
    }

    if args[0] == "--status" {
        return Ok(());
    }

    let captured = host.capture_item_text(&CaptureOptions::default())?;
    let game = host_game_to_data(captured.game);
    println!(
        "captured {} bytes, game {}, client language {}",
        captured.text.len(),
        game.label(),
        captured.language
    );
    match parse_item(game, &captured.text, captured.language) {
        Ok(item) => print_item(&item),
        Err(error) => println!("parsed: {error}"),
    }
    println!("--- item text ---");
    println!("{}", captured.text);
    Ok(())
}

/// `--parse <file> [lang] [--game poe1|poe2]`: parses item text from disk, no game and no X11
/// needed.
pub fn run_parse(args: &[String]) -> anyhow::Result<()> {
    let (game, rest) = parse_game_flag(&args[1..])?;
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr --parse <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let item = parse_item(game, &text, lang).map_err(anyhow::Error::msg)?;
    print_item(&item);
    Ok(())
}

/// `--price <file> [lang] [--game poe1|poe2]`: parses item text from disk and runs a real trade
/// search.
///
/// This is the whole price check without the overlay, which makes it the fastest way to see the
/// query the panel would send and what the trade site answers.
pub fn run_price(args: &[String], config: &config::Config) -> anyhow::Result<()> {
    let (game, rest) = parse_game_flag(&args[1..])?;
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr --price <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let item = parse_item(game, &text, lang).map_err(anyhow::Error::msg)?;
    print_item(&item);

    let client = pt_trade::Client::new();
    client.set_poesessid(config.effective_poesessid());
    let league =
        search_league(&client, game, config.league_override(game)).map_err(anyhow::Error::msg)?;

    // A stackable is answered by the exchange, where a listing has two sides instead of a price.
    if let Some(exchange) = pt_trade::build_exchange_request(&item) {
        println!("--- exchange ---");
        println!("{}", exchange.to_pretty_json()?);
        let outcome = client
            .exchange(&league, &exchange)
            .map_err(anyhow::Error::msg)?;
        println!("--- {} ---", outcome.league);
        for offer in &outcome.offers {
            for listing in offer.listings.iter().take(LISTINGS_SHOWN) {
                println!(
                    "{:>10} {:<8} {:>6} / {:<6} stock {:<6} {}",
                    format!("{:.4}", listing.rate()),
                    offer.have,
                    listing.pay,
                    listing.receive,
                    listing.stock,
                    listing.listed().unwrap_or_default(),
                );
            }
        }
        println!("{} offers of {}", outcome.total, item.info.ref_name);
        println!("{}", outcome.url);
        return Ok(());
    }

    // In PoE 2, currency/stackables are quoted from poe.ninja (the in-game exchange leaves
    // `/api/trade2/exchange` empty).
    if game == Game::Poe2
        && let Some(overview_type) = pt_trade::ninja::overview_type_for(&item)
        && let Ok(quote) = ninja_quote_for(&client, &league, overview_type, &item)
    {
        println!("--- poe.ninja ({}) ---", quote.league);
        println!("divine     {}", rate_text(quote.divine));
        println!("exalted    {}", rate_text(quote.exalted));
        println!("chaos      {}", rate_text(quote.chaos));
        if quote.volume_divine > 0.0 {
            println!("24h vol    {} div", amount_text(quote.volume_divine));
        }
        println!("{}", quote.url);
        return Ok(());
    }

    let data = game_data(game, lang).map_err(anyhow::Error::msg)?;
    let (stats, pseudo) = pt_trade::default_choices(&item, &data);
    let props = pt_trade::property_choices(&item);
    let status = if game == Game::Poe2 && config.poe2_instant_buyout {
        pt_trade::ListingStatus::Securable
    } else {
        pt_trade::ListingStatus::Available
    };
    let currency = config.currency_for(game);
    let target = currency.primary_unit(game);
    let request = pt_trade::build_query_with_options(
        &item,
        &league,
        &stats,
        &props,
        &pseudo,
        pt_trade::QueryOptions {
            status,
            max_age: config.listing_age,
            price_currency: Some(currency),
            exact_base: false,
            corrupted: pt_trade::CorruptedFilter::Auto,
            sanctified: pt_trade::SanctifiedFilter::Auto,
        },
    );
    println!("--- query ---");
    println!("{}", request.to_pretty_json()?);

    let outcome = client
        .price_check_for(game, &league, &request)
        .map_err(anyhow::Error::msg)?;
    println!("--- {} ({}) ---", outcome.league, game.label());
    for (index, listing) in outcome.listings.iter().enumerate() {
        println!(
            "{:>2}. {:<16} {}",
            index + 1,
            listing.price().unwrap_or_else(|| String::from("no price")),
            listing.listed().unwrap_or_default(),
        );
    }
    println!("{} listings of {}", outcome.listings.len(), outcome.total);
    if game == Game::Poe1 {
        match client.chaos_per_divine(&league) {
            Ok(rate) => {
                let mr = MarketRate::Poe1(rate);
                println!("rate       {} chaos per divine", amount_text(rate));
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, Some(&mr), target)
                );
            }
            Err(error) => {
                println!("rate       unavailable: {error}");
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, None, target)
                );
            }
        }
    } else {
        match client.poe2_overview(&league, "Currency") {
            Ok(overview) => {
                let mr = MarketRate::Poe2Overview(std::sync::Arc::new(overview.clone()));
                println!(
                    "rate       {} exalted / {} chaos per divine",
                    amount_text(overview.rates.exalted_per_divine),
                    amount_text(overview.rates.chaos_per_divine)
                );
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, Some(&mr), target)
                );
            }
            Err(error) => {
                println!("rate       unavailable: {error}");
                println!(
                    "median     {}",
                    median_text(&Lang::english(), &outcome, None, target)
                );
            }
        }
    }
    println!("{}", outcome.url);
    Ok(())
}

fn print_item(item: &Item) {
    println!("game       {}", item.game.label());
    println!("name       {}", item.name);
    println!("base       {}", item.base_type.as_deref().unwrap_or("-"));
    println!("rarity     {:?}", item.rarity);
    println!("category   {}", item.category.as_deref().unwrap_or("-"));
    println!("ref        {}", item.info.ref_name);
    println!("item level {:?}", item.item_level);
    println!("quality    {:?}", item.quality);
    println!("stack      {:?}", item.stack_size);
    println!("sockets    {:?}", item.sockets);
    println!("props      {:?}", item.properties);
    println!("influences {:?}", item.influences);
    for modifier in &item.mods {
        println!("{:?} modifiers:", modifier.kind);
        for stat in &modifier.stats {
            let roll = stat.roll.map(|roll| roll.value);
            println!(
                "  {:<45} {:<10} {:?}",
                stat.display(),
                format!("{roll:?}"),
                stat.trade
                    .ids
                    .get(modifier.kind.as_str())
                    .map(|ids| ids.join(","))
                    .unwrap_or_default()
            );
        }
        for line in &modifier.unknown {
            println!("  ? {line}");
        }
    }
}
