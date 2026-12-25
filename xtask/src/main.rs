//! Build and data tasks. Run through `cargo xtask <task>` (or the shorter `cargo xt <task>`).
//!
//! Tasks:
//! - `data-sync [--game poe1|poe2|all] [--rev <git-ref>] [--repo <owner/name>] [--lang <lang>] [--update-lock]` —
//!   download the game data files (item base types, stat matchers, translations) into
//!   `data/<game>/<lang>/`. Defaults come from `data.lock`.
//! - `dev [--debug] [-- <app args>...]` — build the overlay, stop the running copy (a second
//!   launch would only toggle its panel) and start the fresh one detached. Extra arguments go to
//!   the app, so `cargo xtask dev -- --preview item.txt ru --game poe2` is the usual way to look
//!   at a layout.
//! - `preview <item.txt> [lang] [--game poe1|poe2] [--debug]` — build and draw the panel for a
//!   saved item in the foreground, so a bad file or a panic lands in the terminal instead of a log
//!   file.
//! - `check` — the gates CI runs, in the same order: `fmt --check`, `clippy --all-targets`, tests
//!   (with `PT_REQUIRE_DATA=1`, so a missing game-data snapshot fails instead of skipping).

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};

/// Where the game data lives upstream. PoE 1 comes from Awakened PoE Trade and PoE 2 comes from
/// Exiled Exchange 2; both ship the same four files per language.
const POE1_REPO: &str = "SnosMe/awakened-poe-trade";
const POE2_REPO: &str = "Kvan7/Exiled-Exchange-2";
const DEFAULT_REV: &str = "master";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GameTarget {
    Poe1,
    Poe2,
}

impl GameTarget {
    fn dir_name(self) -> &'static str {
        match self {
            GameTarget::Poe1 => "poe1",
            GameTarget::Poe2 => "poe2",
        }
    }

    fn default_repo(self) -> &'static str {
        match self {
            GameTarget::Poe1 => POE1_REPO,
            GameTarget::Poe2 => POE2_REPO,
        }
    }
}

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
        Some("dev") => dev(args.collect()),
        Some("preview") => preview(args.collect()),
        Some("check") => check(),
        None => {
            println!("tasks: data-sync, dev, preview, check");
            Ok(())
        }
        Some(other) => bail!("unknown task {other:?}, available: data-sync, dev, preview, check"),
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

fn data_lock_path() -> PathBuf {
    repo_root().join("data.lock")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DataPin {
    repo: String,
    rev: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DataLock {
    poe1: DataPin,
    poe2: DataPin,
}

impl DataLock {
    fn pin(&self, game: GameTarget) -> &DataPin {
        match game {
            GameTarget::Poe1 => &self.poe1,
            GameTarget::Poe2 => &self.poe2,
        }
    }

    fn set_pin(&mut self, game: GameTarget, pin: DataPin) {
        match game {
            GameTarget::Poe1 => self.poe1 = pin,
            GameTarget::Poe2 => self.poe2 = pin,
        }
    }
}

fn parse_data_lock(text: &str) -> anyhow::Result<DataLock> {
    let mut section: Option<GameTarget> = None;
    let mut poe1_repo = None;
    let mut poe1_rev = None;
    let mut poe2_repo = None;
    let mut poe2_rev = None;

    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        match line {
            "[poe1]" => {
                section = Some(GameTarget::Poe1);
                continue;
            }
            "[poe2]" => {
                section = Some(GameTarget::Poe2);
                continue;
            }
            _ if line.starts_with('[') && line.ends_with(']') => {
                bail!("data.lock:{}: unknown section {line}", line_no + 1);
            }
            _ => {}
        }
        let Some((key, value)) = line.split_once('=') else {
            bail!("data.lock:{}: expected key = \"value\"", line_no + 1);
        };
        let key = key.trim();
        let value = value.trim();
        let Some(unquoted) = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        else {
            bail!(
                "data.lock:{}: value for {key:?} must be double-quoted",
                line_no + 1
            );
        };
        if unquoted.is_empty() {
            bail!("data.lock:{}: value for {key:?} is empty", line_no + 1);
        }
        match (section, key) {
            (Some(GameTarget::Poe1), "repo") => poe1_repo = Some(unquoted.to_owned()),
            (Some(GameTarget::Poe1), "rev") => poe1_rev = Some(unquoted.to_owned()),
            (Some(GameTarget::Poe2), "repo") => poe2_repo = Some(unquoted.to_owned()),
            (Some(GameTarget::Poe2), "rev") => poe2_rev = Some(unquoted.to_owned()),
            (Some(_), other) => bail!("data.lock:{}: unknown key {other:?}", line_no + 1),
            (None, other) => bail!("data.lock:{}: key {other:?} outside section", line_no + 1),
        }
    }

    Ok(DataLock {
        poe1: DataPin {
            repo: poe1_repo.context("data.lock: missing [poe1] repo")?,
            rev: poe1_rev.context("data.lock: missing [poe1] rev")?,
        },
        poe2: DataPin {
            repo: poe2_repo.context("data.lock: missing [poe2] repo")?,
            rev: poe2_rev.context("data.lock: missing [poe2] rev")?,
        },
    })
}

fn render_data_lock(lock: &DataLock) -> String {
    format!(
        "# Pinned upstream game-data snapshots used by `cargo data-sync` and CI.\n\
         # Run `cargo data-sync --game poe1 --rev <sha> --update-lock` to bump a pin.\n\
         \n\
         [poe1]\n\
         repo = \"{}\"\n\
         rev = \"{}\"\n\
         \n\
         [poe2]\n\
         repo = \"{}\"\n\
         rev = \"{}\"\n",
        lock.poe1.repo, lock.poe1.rev, lock.poe2.repo, lock.poe2.rev
    )
}

fn read_data_lock() -> anyhow::Result<Option<DataLock>> {
    let path = data_lock_path();
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    parse_data_lock(&text).map(Some)
}

struct SyncOptions {
    games: Vec<GameTarget>,
    repo: Option<String>,
    rev: Option<String>,
    languages: Vec<&'static str>,
    update_lock: bool,
}

impl SyncOptions {
    fn parse(args: Vec<String>) -> anyhow::Result<Self> {
        let mut options = Self {
            games: Vec::new(),
            repo: None,
            rev: None,
            languages: Vec::new(),
            update_lock: false,
        };

        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--game" => {
                    let game = args.next().context("--game needs a value")?;
                    match game.trim().to_ascii_lowercase().as_str() {
                        "poe1" | "1" => options.games.push(GameTarget::Poe1),
                        "poe2" | "2" => options.games.push(GameTarget::Poe2),
                        "all" => options.games.extend([GameTarget::Poe1, GameTarget::Poe2]),
                        other => bail!("unknown game {other:?}, expected: poe1, poe2, all"),
                    }
                }
                "--repo" => options.repo = Some(args.next().context("--repo needs a value")?),
                "--rev" => options.rev = Some(args.next().context("--rev needs a value")?),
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
                "--update-lock" => options.update_lock = true,
                other => bail!("unknown flag {other:?}"),
            }
        }

        if options.games.is_empty() {
            options.games.extend([GameTarget::Poe1, GameTarget::Poe2]);
        }
        if options.games.len() > 1 && (options.repo.is_some() || options.rev.is_some()) {
            bail!("--repo and --rev require a single --game (poe1 or poe2)");
        }

        if options.languages.is_empty() {
            options.languages.extend(LANGUAGES);
        }

        Ok(options)
    }
}

/// Pinned `repo` and `rev` of the last successful sync for `game`, if any.
fn read_pin(game: GameTarget) -> Option<(String, String)> {
    let contents = fs::read_to_string(data_dir().join(game.dir_name()).join("UPSTREAM")).ok()?;
    let mut lines = contents.lines();
    let repo = lines.next()?.trim().to_owned();
    let rev = lines.next()?.trim().to_owned();
    Some((repo, rev))
}

fn data_sync(args: Vec<String>) -> anyhow::Result<()> {
    let options = SyncOptions::parse(args)?;
    let root = data_dir();
    fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    let mut lock = read_data_lock()?;

    for &game in &options.games {
        let locked = lock
            .as_ref()
            .map(|l| l.pin(game))
            .map(|pin| (pin.repo.clone(), pin.rev.clone()));
        let (pinned_repo, pinned_rev) = locked
            .or_else(|| read_pin(game))
            .unwrap_or_else(|| (game.default_repo().to_owned(), DEFAULT_REV.to_owned()));
        let repo = options.repo.as_deref().unwrap_or(&pinned_repo);
        let rev = options.rev.as_deref().unwrap_or(&pinned_rev);
        sync_one_game(&root, game, repo, rev, &options.languages)?;
        if options.update_lock {
            let entry = DataPin {
                repo: repo.to_owned(),
                rev: rev.to_owned(),
            };
            if let Some(existing) = &mut lock {
                existing.set_pin(game, entry);
            }
        }
    }

    if options.update_lock
        && let Some(existing) = &lock
    {
        let path = data_lock_path();
        fs::write(&path, render_data_lock(existing))
            .with_context(|| format!("write {}", path.display()))?;
        println!("updated {}", path.display());
    }

    Ok(())
}

fn sync_one_game(
    root: &Path,
    game: GameTarget,
    repo: &str,
    rev: &str,
    languages: &[&str],
) -> anyhow::Result<()> {
    let game_dir = root.join(game.dir_name());
    fs::create_dir_all(&game_dir).with_context(|| format!("create {}", game_dir.display()))?;

    let mut checksums = String::new();

    for lang in languages {
        let dir = game_dir.join(lang);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

        for file in DATA_FILES {
            let url = format!(
                "https://raw.githubusercontent.com/{repo}/{rev}/renderer/public/data/{lang}/{file}"
            );
            let bytes = download(&url)?;
            let path = dir.join(file);
            fs::write(&path, &bytes).with_context(|| format!("write {}", path.display()))?;
            checksums.push_str(&format!("{}  {lang}/{file}\n", hex_digest(&bytes)));
            println!(
                "{:<46} {:>9} B",
                format!("{}/{lang}/{file}", game.dir_name()),
                bytes.len()
            );
        }
    }

    fs::write(game_dir.join("SHA256SUMS"), &checksums)
        .with_context(|| format!("write {}/SHA256SUMS", game.dir_name()))?;
    fs::write(game_dir.join("UPSTREAM"), format!("{repo}\n{rev}\n"))
        .with_context(|| format!("write {}/UPSTREAM", game.dir_name()))?;

    println!(
        "\nsynced {} language(s) for {} from {repo}/{rev}\n",
        languages.len(),
        game.dir_name()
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

/// `dev [--debug] [-- app args...]`: rebuild, replace the running overlay with the new build and
/// leave it running.
///
/// The instance socket turns a second launch into "toggle the panel" for the copy that is already
/// there, which means a rebuild followed by a launcher click keeps showing the old code. Dev runs
/// therefore stop the running copy first, and the build target matches what the launcher runs
/// unless `--debug` asks for the faster compile.
fn dev(args: Vec<String>) -> anyhow::Result<()> {
    let mut debug = false;
    let mut app_args = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--debug" => debug = true,
            // A separator is how the argument would be written for `cargo run`; accept it so the
            // muscle memory does not produce a file named `--`.
            "--" => {}
            _ => app_args.push(arg),
        }
    }

    let binary = build(debug)?;

    stop_running();

    let (mut child, stderr) = spawn_detached(&binary, &app_args)?;
    // A bad `--preview` file or a missing display kills the app before its log is open, and a
    // detached process that dies silently looks like a successful launch. Give startup a moment and
    // report what it printed instead.
    let deadline = Instant::now() + Duration::from_millis(2_000);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            let text = fs::read_to_string(&stderr).unwrap_or_default();
            let _ = fs::remove_file(&stderr);
            if text.trim().is_empty() {
                bail!("{} exited during startup ({status})", binary.display());
            }
            bail!(
                "{} exited during startup ({status}):\n{}",
                binary.display(),
                text.trim_end()
            );
        }
        sleep(Duration::from_millis(50));
    }
    // The app logs to its own file; this one only existed to explain a failed startup. Removing
    // the path now (the child keeps its descriptor) means no leftover file per run.
    let _ = fs::remove_file(&stderr);
    println!("started {} (pid {})", binary.display(), child.id());
    launcher(&binary);
    println!(
        "log: {}",
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
            })
            .join("poe-tradderr/poetradderr.log")
            .display()
    );
    Ok(())
}

/// Says whether a launcher click will run this build.
///
/// A launcher entry points at `<prefix>/bin/poetradderr`, and a normal install copies the binary
/// there: the dev build and the icon then drift apart silently, which is exactly how a fixed bug
/// keeps showing up in a screenshot. `packaging/install.sh --dev` installs a symlink instead, and
/// this line makes the difference visible on every run.
fn launcher(binary: &Path) {
    let prefix = std::env::var_os("PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local")
        });
    let installed = prefix.join("bin/poetradderr");
    if !installed.exists() {
        return;
    }
    let points_here = fs::canonicalize(&installed)
        .ok()
        .zip(fs::canonicalize(binary).ok())
        .is_some_and(|(installed, binary)| installed == binary);
    if points_here {
        println!("launcher: {}", installed.display());
    } else if let Ok(target) = fs::read_link(&installed) {
        // A dev install, but this run is another profile (usually `--debug`): the launcher is
        // fine, the build under test is just not the one it starts.
        println!(
            "launcher: {} -> {} (this run is {})",
            installed.display(),
            target.display(),
            binary.display()
        );
    } else {
        println!(
            "note: {} is a copied binary, so the launcher still starts the old build",
            installed.display()
        );
        println!("      run packaging/install.sh --dev once to link it to target/release");
    }
}

/// `preview <item.txt> [lang] [--debug]`: build and draw the panel for a saved item, attached to
/// the terminal.
///
/// `dev -- --preview` is the same panel but detached, which is right for the tray app and wrong
/// for looking at a layout: a file in the wrong language, a missing data snapshot or a panic would
/// end up in the log instead of on screen. Closing the panel (or `Ctrl+C`) ends the command.
fn preview(args: Vec<String>) -> anyhow::Result<()> {
    let mut debug = false;
    let mut item_args = vec!["--preview".to_owned()];
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--debug" => debug = true,
            "--game" => {
                let game = args.next().context("--game needs a value")?;
                item_args.push("--game".to_owned());
                item_args.push(game);
            }
            "--" => {}
            _ => item_args.push(arg),
        }
    }
    if item_args.len() == 1 {
        bail!("usage: cargo xt preview <item.txt> [lang] [--game poe1|poe2] [--debug]");
    }

    let binary = build(debug)?;
    let status = Command::new(&binary)
        .args(&item_args)
        .status()
        .with_context(|| format!("run {}", binary.display()))?;
    if !status.success() {
        bail!("{} exited with {status}", binary.display());
    }
    Ok(())
}

/// Builds the overlay binary and returns its path.
fn build(debug: bool) -> anyhow::Result<PathBuf> {
    let profile = if debug { "debug" } else { "release" };
    let mut build = cargo();
    build.args(["build", "-p", "poetradderr-cpui"]);
    if !debug {
        build.arg("--release");
    }
    status(&mut build, "the build")?;
    Ok(repo_root()
        .join("target")
        .join(profile)
        .join("poetradderr-cpui"))
}

/// Starts the overlay in its own session, so it outlives the shell that ran `xtask dev` — the
/// overlay is a tray app, not a foreground command.
///
/// Its stderr goes to a temporary file rather than to this terminal: the overlay outlives the
/// command, and an inherited terminal would keep printing price-check lines into the shell (and
/// keep a shell pipeline open forever). The file is read back only when the app dies during
/// startup, which is the case its early errors are about.
fn spawn_detached(binary: &Path, args: &[String]) -> anyhow::Result<(Child, PathBuf)> {
    let stderr_path =
        std::env::temp_dir().join(format!("poetradderr-dev-{}.log", std::process::id()));
    let stderr = fs::File::create(&stderr_path)
        .with_context(|| format!("create {}", stderr_path.display()))?;

    let mut command = Command::new("setsid");
    command
        .arg(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr));
    let child = match command.spawn() {
        Ok(child) => child,
        // `setsid` is util-linux, present on every desktop Linux; without it the overlay still
        // starts, it just shares the terminal's session.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Command::new(binary)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                fs::File::create(&stderr_path)
                    .with_context(|| format!("create {}", stderr_path.display()))?,
            ))
            .process_group(0)
            .spawn()
            .with_context(|| format!("start {}", binary.display()))?,
        Err(error) => return Err(error).with_context(|| format!("start {}", binary.display())),
    };
    Ok((child, stderr_path))
}

/// Stops the copy that owns the overlay, so the new build can claim it.
fn stop_running() {
    if !running() {
        return;
    }
    // SIGTERM by name: `-x` matches the executable comm name. Linux truncates `/proc/<pid>/comm`
    // to 15 chars, so `poetradderr-cpui` appears as `poetradderr-cpu`.
    for name in ["poetradderr", "poetradderr-cpu"] {
        let _ = Command::new("pkill").args(["-x", name]).status();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while running() && Instant::now() < deadline {
        sleep(Duration::from_millis(50));
    }
    if running() {
        // The socket would still be owned by the old process, and the new one would turn into a
        // toggle for the code that is being replaced.
        eprintln!(
            "warning: a poetradderr copy ignored SIGTERM; stop it by hand if the panel stays old"
        );
    } else {
        println!("stopped the running copy");
    }
}

fn running() -> bool {
    ["poetradderr", "poetradderr-cpu"].iter().any(|name| {
        Command::new("pgrep")
            .args(["-x", name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    })
}

/// `check`: the gates CI runs, in the order that fails fastest.
fn check() -> anyhow::Result<()> {
    println!("== fmt");
    let mut fmt = cargo();
    status(fmt.args(["fmt", "--all", "--check"]), "cargo fmt --check")?;

    println!("== clippy");
    let mut clippy = cargo();
    status(
        clippy.args(["clippy", "-q", "--all-targets"]),
        "cargo clippy",
    )?;

    println!("== test");
    let mut test = cargo();
    // CI treats a missing data snapshot as a failure (the tests would otherwise pass without
    // testing anything), and this task runs the same gates as CI.
    status(
        test.env("PT_REQUIRE_DATA", "1")
            .args(["test", "-q", "--workspace"]),
        "cargo test",
    )?;

    println!("all gates passed");
    Ok(())
}

fn cargo() -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(repo_root());
    command
}

fn status(command: &mut Command, what: &str) -> anyhow::Result<()> {
    let status = command.status().with_context(|| format!("run {what}"))?;
    if status.success() {
        Ok(())
    } else {
        bail!("{what} failed ({status})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_data_lock_parses_and_round_trips() {
        let raw = include_str!("../../data.lock");
        let lock = parse_data_lock(raw).expect("committed data.lock is valid");
        assert_eq!(lock.poe1.repo, POE1_REPO);
        assert_eq!(lock.poe2.repo, POE2_REPO);
        assert!(!lock.poe1.rev.is_empty());
        assert!(!lock.poe2.rev.is_empty());

        let rendered = render_data_lock(&lock);
        assert_eq!(parse_data_lock(&rendered).unwrap(), lock);
    }

    #[test]
    fn data_lock_rejects_malformed_input() {
        assert!(parse_data_lock("[poe1]\nrepo = \"a/b\"\n").is_err());
        assert!(parse_data_lock("[unknown]\nrepo = \"a/b\"\n").is_err());
        assert!(parse_data_lock("[poe1]\nrepo = a/b\nrev = \"c\"\n").is_err());
    }
}
