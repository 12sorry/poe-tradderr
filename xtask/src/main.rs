//! Build and data tasks. Run through `cargo xtask <task>` (or the shorter `cargo xt <task>`).
//!
//! Tasks:
//! - `data-sync [--rev <git-ref>] [--repo <owner/name>] [--lang <lang>]` — download the game data
//!   files (item base types, stat matchers, translations) into `data/<lang>/`.
//! - `dev [--debug] [-- <app args>...]` — build the overlay, stop the running copy (a second
//!   launch would only toggle its panel) and start the fresh one detached. Extra arguments go to
//!   the app, so `cargo xtask dev -- --preview item.txt ru` is the usual way to look at a layout.
//! - `preview <item.txt> [lang] [--debug]` — build and draw the panel for a saved item in the
//!   foreground, so a bad file or a panic lands in the terminal instead of a log file.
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
    for arg in args {
        match arg.as_str() {
            "--debug" => debug = true,
            "--" => {}
            _ => item_args.push(arg),
        }
    }
    if item_args.len() == 1 {
        bail!("usage: cargo xt preview <item.txt> [lang] [--debug]");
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
    build.args(["build", "-p", "poetradderr"]);
    if !debug {
        build.arg("--release");
    }
    status(&mut build, "the build")?;
    Ok(repo_root().join("target").join(profile).join("poetradderr"))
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
    // SIGTERM by name: `-x` matches the executable, not the shell that happens to mention it.
    let _ = Command::new("pkill").args(["-x", "poetradderr"]).status();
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
    Command::new("pgrep")
        .args(["-x", "poetradderr"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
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
