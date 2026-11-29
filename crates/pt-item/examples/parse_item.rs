//! Parses one item text file and prints what the parser made of it.
//!
//! ```shell
//! cargo run -p pt-item --example parse_item -- tests/items/rare_ring.txt
//! ```

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: parse_item <item.txt> [lang]");
        std::process::exit(2);
    };
    let lang = std::env::args()
        .nth(2)
        .unwrap_or_else(|| String::from("en"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data");

    let data = pt_data::Data::load(root, &lang)?;
    let text = std::fs::read_to_string(&path)?;
    let item = pt_item::parse(&text, &data)?;

    println!("name       {}", item.name);
    println!("base       {}", item.base_type.as_deref().unwrap_or("-"));
    println!("rarity     {:?}", item.rarity);
    println!("category   {}", item.category.as_deref().unwrap_or("-"));
    println!("ref        {}", item.info.ref_name);
    println!("item level {:?}", item.item_level);
    println!("quality    {:?}", item.quality);
    println!("gem level  {:?}", item.gem_level);
    println!("stack      {:?}", item.stack_size);
    println!("sockets    {:?}", item.sockets);
    println!("influences {:?}", item.influences);
    println!(
        "unidentified {} corrupted {:?} mirrored {} split {} synthesised {}",
        item.is_unidentified, item.corruption, item.is_mirrored, item.is_split, item.is_synthesised
    );

    for modifier in &item.mods {
        println!("{:?}:", modifier.kind);
        for stat in &modifier.stats {
            println!(
                "  {:<48} {:?}",
                stat.display(),
                stat.trade
                    .ids
                    .get(modifier.kind.as_str())
                    .unwrap_or(&Vec::new())
            );
        }
        for line in &modifier.unknown {
            println!("  ? {line}");
        }
    }

    for (index, section) in item.leftover_sections.iter().enumerate() {
        println!("section {index}:");
        for line in section {
            println!("  {line}");
        }
    }

    Ok(())
}
