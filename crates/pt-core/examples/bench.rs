//! Zero-dependency micro-benchmarks for `poetradderr` core hot paths.
//!
//! Run with: `cargo run --release -p pt-core --example bench`

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use pt_core::cache::MarketRate;
use pt_core::format::{headline_price, item_summary_badges, median_with_sellers_text};
use pt_core::lang::Lang;
use pt_data::{Data, Game};
use pt_trade::{
    AccountStatus, CorruptedFilter, ListingAge, ListingStatus, Poe2Rates, PriceCurrency, Pricing,
    QueryOptions, SanctifiedFilter, SearchOutcome, build_query_with_options, default_choices,
    property_choices,
};

const WARMUP: usize = 3;
const RUNS: usize = 21;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn bench(name: &str, mut f: impl FnMut()) {
    for _ in 0..WARMUP {
        f();
    }
    let mut samples: Vec<Duration> = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed());
    }
    samples.sort_unstable();
    let med = samples[RUNS / 2].as_secs_f64() * 1000.0;
    let min = samples[0].as_secs_f64() * 1000.0;
    let max = samples[RUNS - 1].as_secs_f64() * 1000.0;
    println!("{name:28}: median={med:7.3} ms  min={min:7.3}  max={max:7.3}");
}

fn file_hash(path: &Path) -> (usize, u64) {
    let bytes = std::fs::read(path).expect("fixture readable");
    (bytes.len(), fnv1a64(&bytes))
}

fn main() {
    let root = Path::new("data");
    let f_ring_adv = Path::new("crates/pt-item/tests/items/poe2/en/rare_ring_advanced.txt");
    let f_armour = Path::new("crates/pt-item/tests/items/poe2/en/rare_armour.txt");
    let f_crossbow = Path::new("crates/pt-item/tests/items/poe2/en/rare_crossbow.txt");
    let f_ru_ring = Path::new("crates/pt-item/tests/items/poe2/ru/rare_ring.txt");

    for (label, path) in [
        (
            "poe2/en/items.ndjson",
            Path::new("data/poe2/en/items.ndjson"),
        ),
        (
            "poe2/en/stats.ndjson",
            Path::new("data/poe2/en/stats.ndjson"),
        ),
        (
            "poe2/ru/items.ndjson",
            Path::new("data/poe2/ru/items.ndjson"),
        ),
        (
            "poe1/en/items.ndjson",
            Path::new("data/poe1/en/items.ndjson"),
        ),
        ("ring_adv", f_ring_adv),
        ("armour", f_armour),
        ("crossbow", f_crossbow),
        ("ru_ring", f_ru_ring),
    ] {
        let (sz, h) = file_hash(path);
        println!("fixture {label:22}: {sz:>9} B  fnv1a64={h:#018x}");
    }

    bench("data_load_poe2_en", || {
        let data = Data::load_for(root, Game::Poe2, "en").expect("poe2 en");
        black_box(data.items().len());
    });
    bench("data_load_poe2_ru", || {
        let data = Data::load_for(root, Game::Poe2, "ru").expect("poe2 ru");
        black_box(data.items().len());
    });
    bench("data_load_poe1_en", || {
        let data = Data::load_for(root, Game::Poe1, "en").expect("poe1 en");
        black_box(data.items().len());
    });

    let poe2_en = Data::load_for(root, Game::Poe2, "en").expect("poe2 en");
    let poe2_ru = Data::load_for(root, Game::Poe2, "ru").expect("poe2 ru");
    let t_ring_adv = std::fs::read_to_string(f_ring_adv).expect("ring_adv");
    let t_armour = std::fs::read_to_string(f_armour).expect("armour");
    let t_crossbow = std::fs::read_to_string(f_crossbow).expect("crossbow");
    let t_ru_ring = std::fs::read_to_string(f_ru_ring).expect("ru_ring");

    bench("parse_poe2_ring_adv", || {
        let item = pt_item::parse(&t_ring_adv, &poe2_en).expect("parse");
        black_box(item.mods.len());
    });
    bench("parse_poe2_armour", || {
        let item = pt_item::parse(&t_armour, &poe2_en).expect("parse");
        black_box(item.mods.len());
    });
    bench("parse_poe2_crossbow", || {
        let item = pt_item::parse(&t_crossbow, &poe2_en).expect("parse");
        black_box(item.mods.len());
    });
    bench("parse_poe2_ru_ring", || {
        let item = pt_item::parse(&t_ru_ring, &poe2_ru).expect("parse");
        black_box(item.mods.len());
    });

    let armour = pt_item::parse(&t_armour, &poe2_en).expect("armour");
    bench("query_build_poe2_armour", || {
        let (stats, pseudo) = default_choices(&armour, &poe2_en);
        let props = property_choices(&armour);
        let req = build_query_with_options(
            &armour,
            "Standard",
            &stats,
            &props,
            &pseudo,
            QueryOptions {
                status: ListingStatus::Securable,
                max_age: ListingAge::Any,
                price_currency: Some(PriceCurrency::ExaltedDivine),
                exact_base: false,
                corrupted: CorruptedFilter::Uncorrupted,
                sanctified: SanctifiedFilter::Auto,
            },
        );
        black_box(req.query.stats.len());
    });

    let lang = Lang::english();
    let rate = MarketRate::Poe2(Poe2Rates {
        exalted_per_divine: 290.0,
        chaos_per_divine: 24.0,
    });
    let listings: Vec<Pricing> = (0..10)
        .map(|i| Pricing {
            amount: Some(if i % 3 == 0 { 1.0 } else { 10.0 + i as f64 }),
            currency: Some(if i % 3 == 0 {
                String::from("divine")
            } else {
                String::from("exalted")
            }),
            account: format!("seller_{i}"),
            character: None,
            status: AccountStatus::Online,
            is_instant_buyout: i % 2 == 0,
            gone: false,
            in_demand: false,
            item_level: Some(78 + (i % 5)),
            stack_size: None,
            corrupted: i == 4,
            indexed: String::from("2026-12-25T12:00:00Z"),
        })
        .collect();
    let outcome = SearchOutcome {
        league: String::from("Conquerors of Wraeclast"),
        query_id: String::from("abc123"),
        total: 345,
        listings,
        url: String::from("https://www.pathofexile.com/trade2/search/poe2/Conquerors/abc123"),
    };
    bench("format_frame_work", || {
        let b = item_summary_badges(&armour, &lang);
        let h = headline_price(
            &lang,
            &outcome,
            Some(&rate),
            PriceCurrency::ExaltedDivine,
            Game::Poe2,
        );
        let m = median_with_sellers_text(&lang, &outcome, Some(&rate), "exalted");
        let g = outcome.grouped_listings();
        black_box((b.len(), h.is_some(), m.len(), g.len()));
    });
}
