//! Where the log goes.
//!
//! A launch from the desktop has no terminal: stdin and stderr are `/dev/null`, so everything the
//! app says about a missing game window or a hotkey that never arrived is thrown away exactly when
//! somebody needs it. Every run therefore writes a file as well, and recent runs / rotated chunks
//! are kept next to it so a report can be read after the fact without growing without bound.
//!
//! `RUST_LOG` still chooses the level. `PT_LOG` moves the file (`PT_LOG=/some/file`) or turns it off
//! (`PT_LOG=off`); stderr is written whenever it is a terminal, and left alone otherwise.

use std::fs::{self, File};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Rotate the active log file once it would exceed 5 MiB.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
/// Keep at most 3 rotated backups (`.1`, `.2`, `.3`).
const MAX_LOG_BACKUPS: usize = 3;

/// Starts logging and returns the file that is being written, if any.
pub fn init() -> Option<PathBuf> {
    let filter = filter();

    let stderr = tracing_subscriber::fmt::layer()
        .with_ansi(io::stderr().is_terminal())
        .with_writer(io::stderr);

    let file = log_path().and_then(|path| {
        match RotatingLog::open(&path, MAX_LOG_BYTES, MAX_LOG_BACKUPS) {
            Ok(writer) => Some((path, writer)),
            Err(error) => {
                // Losing the log must not stop the price check. The subscriber is not initialized yet,
                // so report directly to stderr.
                eprintln!("warning: cannot open log file {}: {error}", path.display());
                None
            }
        }
    });

    let path = file.as_ref().map(|(path, _)| path.clone());
    let file_layer = file.map(|(_, writer)| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(Mutex::new(writer))
    });

    tracing_subscriber::registry()
        .with(filter)
        .with(stderr)
        .with(file_layer)
        .init();

    path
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

/// Appends `.{index}` to `path` so both `poetradderr.log` and extensionless `PT_LOG` paths rotate
/// cleanly.
fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let mut os = path.as_os_str().to_owned();
    os.push(format!(".{index}"));
    PathBuf::from(os)
}

/// Shifts backups `.1`..`.{max_backups}` and moves the active log file to `.1`.
fn rotate_files(path: &Path, max_backups: usize) {
    if max_backups == 0 {
        return;
    }
    let oldest = rotated_path(path, max_backups);
    if oldest.exists() {
        let _ = fs::remove_file(&oldest);
    }
    for index in (1..max_backups).rev() {
        let src = rotated_path(path, index);
        if src.exists() {
            let _ = fs::rename(&src, rotated_path(path, index + 1));
        }
    }
    if path.exists() {
        let _ = fs::rename(path, rotated_path(path, 1));
    }
}

struct RotatingLog {
    path: PathBuf,
    file: File,
    written: u64,
    max_bytes: u64,
    max_backups: usize,
}

impl RotatingLog {
    fn open(path: &Path, max_bytes: u64, max_backups: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        rotate_files(path, max_backups);
        let file = File::create(path)?;
        Ok(Self {
            path: path.to_owned(),
            file,
            written: 0,
            max_bytes,
            max_backups,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        let _ = self.file.flush();
        rotate_files(&self.path, self.max_backups);
        let next = File::create(&self.path)?;
        self.file = next;
        self.written = 0;
        Ok(())
    }
}

impl Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written > 0 && self.written.saturating_add(buf.len() as u64) > self.max_bytes {
            // If rotation or reopen fails, keep writing to the current handle rather than panicking.
            let _ = self.rotate();
        }
        let n = self.file.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "poe-tradderr-log-test-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp log dir");
        dir
    }

    #[test]
    fn startup_rotation_keeps_configured_backups_and_drops_oldest() {
        let dir = temp_dir("startup");
        let path = dir.join("app.log");
        fs::write(&path, "run0").unwrap();
        fs::write(rotated_path(&path, 1), "old1").unwrap();
        fs::write(rotated_path(&path, 2), "old2").unwrap();
        fs::write(rotated_path(&path, 3), "old3").unwrap();

        let _log = RotatingLog::open(&path, 1024, 3).unwrap();

        assert_eq!(fs::read_to_string(rotated_path(&path, 1)).unwrap(), "run0");
        assert_eq!(fs::read_to_string(rotated_path(&path, 2)).unwrap(), "old1");
        assert_eq!(fs::read_to_string(rotated_path(&path, 3)).unwrap(), "old2");
        assert!(!rotated_path(&path, 4).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn size_rotation_splits_writes_mid_session() {
        let dir = temp_dir("size");
        let path = dir.join("session");
        let mut log = RotatingLog::open(&path, 10, 3).unwrap();

        log.write_all(b"123456").unwrap();
        log.write_all(b"abcdef").unwrap();
        log.write_all(b"xyz").unwrap();
        log.flush().unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "abcdefxyz");
        assert_eq!(
            fs::read_to_string(rotated_path(&path, 1)).unwrap(),
            "123456"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
