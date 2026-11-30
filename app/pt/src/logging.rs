//! Where the log goes.
//!
//! A launch from the desktop has no terminal: stdin and stderr are `/dev/null`, so everything the
//! app says about a missing game window or a hotkey that never arrived is thrown away exactly when
//! somebody needs it. Every run therefore writes a file as well, and the previous run is kept next
//! to it so a report can be read after the fact.
//!
//! `RUST_LOG` still chooses the level. `PT_LOG` moves the file (`PT_LOG=/some/file`) or turns it off
//! (`PT_LOG=off`); stderr is written whenever it is a terminal, and left alone otherwise.

use std::fs::File;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Starts logging and returns the file that is being written, if any.
pub fn init() -> Option<PathBuf> {
    let filter = filter();

    let stderr = tracing_subscriber::fmt::layer()
        .with_ansi(io::stderr().is_terminal())
        .with_writer(io::stderr);

    let file = log_path().and_then(|path| match open(&path) {
        Ok(file) => Some((path, file)),
        Err(error) => {
            // Losing the log must not stop the price check.
            tracing::warn!(%error, path = %path.display(), "cannot open the log file");
            None
        }
    });

    let file_layer = file.as_ref().map(|(_, file)| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(Mutex::new(file.try_clone().expect("the log file is open")))
    });

    tracing_subscriber::registry()
        .with(filter)
        .with(stderr)
        .with(file_layer)
        .init();

    file.map(|(path, _)| path)
}

/// Starts logging to stderr only.
///
/// The preview workbench uses this: its output belongs in the terminal, and opening the shared log
/// file would rotate the log of the overlay that is already running.
pub fn init_terminal() {
    tracing_subscriber::registry()
        .with(filter())
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(io::stderr().is_terminal())
                .with_writer(io::stderr),
        )
        .init();
}

fn filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
}

/// The file to write: `PT_LOG` when it names one, `off`/`none` to skip logging to disk, otherwise
/// `$XDG_STATE_HOME/poe-tradderr/poetradderr.log`.
fn log_path() -> Option<PathBuf> {
    match std::env::var_os("PT_LOG") {
        Some(value) if value == "off" || value == "none" => return None,
        Some(value) if !value.is_empty() => return Some(PathBuf::from(value)),
        _ => {}
    }

    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })?;

    Some(base.join("poe-tradderr/poetradderr.log"))
}

fn open(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Keep one previous run: the interesting launch is usually the one that just died.
    let previous = path.with_extension("log.1");
    if path.exists() {
        let _ = std::fs::rename(path, previous);
    }

    File::create(path)
}
