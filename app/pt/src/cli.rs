//! Headless CLI subcommands (`--status`, `--capture-once`, `--parse`, `--price`, `--preview`).

use std::sync::Arc;

use pt_data::{Data, Game};
use pt_host::{CaptureOptions, Host};
use pt_item::Item;

use crate::cache::{MarketRate, game_data, ninja_quote_for, parse_item, search_league};
use crate::config;
use crate::format::{amount_text, median_text, rate_text};
use crate::lang::Lang;
use crate::{GAME_TITLE, LISTINGS_SHOWN, host_game_to_data};

/// `--preview` hands the panel an item from a file and the language it was written in.
#[derive(Clone)]
pub(crate) struct Preview {
    pub(crate) game: Game,
    pub(crate) data: Arc<Data>,
    pub(crate) item: Item,
    pub(crate) lang: String,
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
pub(crate) fn preview_item(args: &[String]) -> anyhow::Result<Preview> {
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

/// Command line entry points that exercise the host without starting the overlay.
pub(crate) fn run_headless(args: &[String]) -> anyhow::Result<()> {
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
pub(crate) fn run_parse(args: &[String]) -> anyhow::Result<()> {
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
pub(crate) fn run_price(args: &[String], config: &config::Config) -> anyhow::Result<()> {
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
                println!("rate       {} chaos per divine", amount_text(rate));
                println!(
                    "median     {}",
                    median_text(
                        &Lang::english(),
                        &outcome,
                        Some(MarketRate::Poe1(rate)),
                        target,
                    )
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
        match client.poe2_rates(&league) {
            Ok(rates) => {
                println!(
                    "rate       {} exalted / {} chaos per divine",
                    amount_text(rates.exalted_per_divine),
                    amount_text(rates.chaos_per_divine)
                );
                println!(
                    "median     {}",
                    median_text(
                        &Lang::english(),
                        &outcome,
                        Some(MarketRate::Poe2(rates)),
                        target,
                    )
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
