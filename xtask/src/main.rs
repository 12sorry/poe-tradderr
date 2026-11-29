//! Build and data tasks. Run through `cargo xtask <task>`.
//!
//! Tasks:
//! - `data-sync [--rev <git-ref>] [--repo <owner/name>] [--lang <lang>]` — download the game data
//!   files (item base types, stat matchers, translations) into `data/<lang>/`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};

/// Where the game data lives upstream. The files are maintained in the Awakened PoE Trade
/// repository and are released together with the game data.
const DEFAULT_REPO: &str = "SnosMe/awakened-poe-trade";
const DEFAULT_REV: &str = "master";

const LANGUAGES: [&str; 4] = ["en", "ru", "cmn-Hant", "ko"];
const DATA_FILES: [&str; 4] = [
    "items.ndjson",
    "stats.ndjson",
    "app_i18n.json",
    "client_strings.js",
];

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("data-sync") => data_sync(args.collect()),
        None => {
            println!("tasks: data-sync");
            Ok(())
        }
        Some(other) => bail!("unknown task {other:?}, available: data-sync"),
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is not at the repo root")
        .to_owned()
}

fn data_dir() -> PathBuf {
    repo_root().join("data")
}

struct SyncOptions {
    repo: String,
    rev: String,
    languages: Vec<&'static str>,
}

impl SyncOptions {
    fn parse(args: Vec<String>) -> anyhow::Result<Self> {
        let (repo, rev) =
            read_pin().unwrap_or_else(|| (DEFAULT_REPO.to_owned(), DEFAULT_REV.to_owned()));
        let mut options = Self {
            repo,
            rev,
            languages: Vec::new(),
        };

        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--repo" => options.repo = args.next().context("--repo needs a value")?,
                "--rev" => options.rev = args.next().context("--rev needs a value")?,
                "--lang" => {
                    let lang = args.next().context("--lang needs a value")?;
                    let known = LANGUAGES
                        .iter()
                        .find(|known| **known == lang)
                        .with_context(|| {
                            format!("unknown language {lang:?}, known: {LANGUAGES:?}")
                        })?;
                    options.languages.push(known);
                }
                other => bail!("unknown flag {other:?}"),
            }
        }

        if options.languages.is_empty() {
            options.languages.extend(LANGUAGES);
        }

        Ok(options)
    }
}

/// Pinned `repo` and `rev` of the last successful sync, if any.
fn read_pin() -> Option<(String, String)> {
    let contents = fs::read_to_string(data_dir().join("UPSTREAM")).ok()?;
    let mut lines = contents.lines();
    let repo = lines.next()?.trim().to_owned();
    let rev = lines.next()?.trim().to_owned();
    Some((repo, rev))
}

fn data_sync(args: Vec<String>) -> anyhow::Result<()> {
    let options = SyncOptions::parse(args)?;
    let data_dir = data_dir();
    fs::create_dir_all(&data_dir).with_context(|| format!("create {}", data_dir.display()))?;

    let mut checksums = String::new();

    for lang in &options.languages {
        let dir = data_dir.join(lang);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

        for file in DATA_FILES {
            let url = format!(
                "https://raw.githubusercontent.com/{}/{}/renderer/public/data/{}/{}",
                options.repo, options.rev, lang, file,
            );
            let bytes = download(&url)?;
            let path = dir.join(file);
            fs::write(&path, &bytes).with_context(|| format!("write {}", path.display()))?;
            checksums.push_str(&format!("{}  {lang}/{file}\n", hex_digest(&bytes)));
            println!("{:<40} {:>9} B", format!("{lang}/{file}"), bytes.len());
        }
    }

    fs::write(data_dir.join("SHA256SUMS"), &checksums).context("write data/SHA256SUMS")?;
    fs::write(
        data_dir.join("UPSTREAM"),
        format!("{}\n{}\n", options.repo, options.rev),
    )
    .context("write data/UPSTREAM")?;

    println!(
        "\nsynced {} language(s) from {}/{}",
        options.languages.len(),
        options.repo,
        options.rev
    );

    Ok(())
}

fn download(url: &str) -> anyhow::Result<Vec<u8>> {
    let mut response = ureq::get(url)
        .call()
        .with_context(|| format!("GET {url}"))?;
    let bytes = response
        .body_mut()
        .read_to_vec()
        .with_context(|| format!("read body of {url}"))?;
    Ok(bytes)
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
