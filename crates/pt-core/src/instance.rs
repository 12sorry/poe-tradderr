//! One overlay per session, plus a lightweight Unix-socket control interface (`--ctl`).
//!
//! Clicking the launcher twice, or clicking it while the tray copy is already running, used to start
//! a second overlay: two panels, two tray icons, and two processes that each take the clipboard and
//! inject `Ctrl+C` for the same hotkey. Neither of them ends up showing a price, which looks exactly
//! like "the hotkey does not work".
//!
//! So the first copy claims a socket in the runtime directory and every later one is turned into a
//! "show the panel" message for it. The same socket accepts line-based `--ctl` commands for
//! headless inspection and automated visual testing (`PT_SOCKET` overrides the path for isolated
//! test instances).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use pt_data::Game;

/// How a launch ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    /// No other copy is running; this process owns the overlay.
    Primary,
    /// Another copy answered and has been asked to toggle its panel.
    Secondary,
}

/// RAII guard that removes the control socket file when the owning overlay exits.
pub struct SocketGuard;

impl Drop for SocketGuard {
    fn drop(&mut self) {
        cleanup();
    }
}

/// One line command received over the Unix control socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommand {
    Toggle,
    Show,
    Hide,
    OpenSettings,
    CloseSettings,
    SetFiltersOpen(bool),
    Feed {
        game: Game,
        lang: String,
        path: String,
        search: bool,
    },
    State,
    Quit,
}

impl ControlCommand {
    fn parse(line: &str) -> Result<Self, String> {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "toggle" {
            return Ok(Self::Toggle);
        }
        let mut parts = trimmed.split_whitespace();
        let verb = parts.next().unwrap_or_default();
        match verb {
            "show" => Ok(Self::Show),
            "hide" => Ok(Self::Hide),
            "settings" => Ok(Self::OpenSettings),
            "close-settings" => Ok(Self::CloseSettings),
            "filters-open" => Ok(Self::SetFiltersOpen(true)),
            "filters-close" => Ok(Self::SetFiltersOpen(false)),
            "state" => Ok(Self::State),
            "quit" => Ok(Self::Quit),
            "feed" | "feed-offline" => {
                let search = verb == "feed";
                let first = parts
                    .next()
                    .ok_or_else(|| format!("usage: {verb} <poe1|poe2> <lang> <path>"))?;
                let second = parts
                    .next()
                    .ok_or_else(|| format!("usage: {verb} <poe1|poe2> <lang> <path>"))?;
                let path = parts.collect::<Vec<_>>().join(" ");
                if path.is_empty() {
                    return Err(format!("usage: {verb} <poe1|poe2> <lang> <path>"));
                }
                // Accept either `<game> <lang> <path>` or `<lang> <game> <path>`.
                let (game, lang) = if let Some(g) = Game::parse_str(first) {
                    (g, second.to_owned())
                } else if let Some(g) = Game::parse_str(second) {
                    (g, first.to_owned())
                } else {
                    return Err(format!(
                        "invalid game in {verb:?}: expected poe1 or poe2, got {first:?} / {second:?}"
                    ));
                };
                Ok(Self::Feed {
                    game,
                    lang,
                    path,
                    search,
                })
            }
            other => Err(format!("unknown control command {other:?}")),
        }
    }
}

/// One-shot reply channel handed to the UI loop for each control command.
#[derive(Clone)]
pub struct ControlReply(Arc<Mutex<Option<mpsc::SyncSender<String>>>>);

impl std::fmt::Debug for ControlReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ControlReply")
    }
}

impl ControlReply {
    fn new() -> (Self, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::sync_channel(1);
        (Self(Arc::new(Mutex::new(Some(tx)))), rx)
    }

    pub fn send(&self, body: impl Into<String>) {
        if let Ok(mut guard) = self.0.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(body.into());
        }
    }
}

/// The socket this process listens on, once it owns the overlay.
static LISTENER: OnceLock<UnixListener> = OnceLock::new();

/// Claims the overlay, or hands the click to the copy that already has it.
pub fn claim() -> Startup {
    let Some(path) = socket_path() else {
        // No runtime directory: there is nothing to coordinate through, so run anyway.
        return Startup::Primary;
    };

    match UnixListener::bind(&path) {
        Ok(listener) => {
            let _ = LISTENER.set(listener);
            Startup::Primary
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            match UnixStream::connect(&path) {
                Ok(mut stream) => {
                    let _ = stream.write_all(b"toggle\n");
                    let _ = stream.flush();
                    Startup::Secondary
                }
                // The socket is there but nobody is behind it: the previous copy crashed.
                Err(_) => {
                    let _ = std::fs::remove_file(&path);
                    match UnixListener::bind(&path) {
                        Ok(listener) => {
                            let _ = LISTENER.set(listener);
                            Startup::Primary
                        }
                        Err(error) => {
                            tracing::warn!(%error, "cannot claim the overlay socket, starting anyway");
                            Startup::Primary
                        }
                    }
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot claim the overlay socket, starting anyway");
            Startup::Primary
        }
    }
}

/// Returns whether this process currently owns the control socket listener.
pub fn has_listener() -> bool {
    LISTENER.get().is_some()
}

/// Removes the socket file when the owning overlay shuts down cleanly.
pub fn cleanup() {
    if LISTENER.get().is_none() {
        return;
    }
    if let Some(path) = socket_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// Sends a `--ctl` command to the running overlay and returns its reply line(s).
pub fn send_control(command: &str) -> anyhow::Result<String> {
    let path = socket_path()
        .ok_or_else(|| anyhow::anyhow!("neither PT_SOCKET nor XDG_RUNTIME_DIR is set"))?;
    let mut stream = UnixStream::connect(&path)
        .map_err(|error| anyhow::anyhow!("cannot connect to {}: {error}", path.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    stream.write_all(command.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response.trim_end().to_owned())
}

/// Spawns the background `"pt-ctl"` thread forwarding parsed socket commands to `on_command`.
///
/// Returns `false` if this process did not claim a listener socket. Returning `false` from
/// `on_command` stops the listener thread cleanly.
pub fn spawn_listener<F>(mut on_command: F) -> bool
where
    F: FnMut(ControlCommand, ControlReply) -> bool + Send + 'static,
{
    if LISTENER.get().is_none() {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name(String::from("pt-ctl"))
        .spawn(move || {
            let Some(listener) = LISTENER.get() else {
                return;
            };
            for connection in listener.incoming() {
                let Ok(mut conn) = connection else {
                    continue;
                };
                let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = conn.set_write_timeout(Some(Duration::from_secs(2)));

                let mut line = String::new();
                let read_result = BufReader::new(&conn).read_line(&mut line);
                if read_result.is_err() {
                    line.clear();
                }

                let command = match ControlCommand::parse(&line) {
                    Ok(cmd) => cmd,
                    Err(error) => {
                        let _ = conn.write_all(format!("error: {error}\n").as_bytes());
                        let _ = conn.flush();
                        continue;
                    }
                };
                tracing::debug!(?command, "control socket command");

                let (reply, rx) = ControlReply::new();
                if !on_command(command, reply) {
                    return;
                }
                let body = rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|_| String::from("error: timed out waiting for UI"));
                let _ = conn.write_all(body.as_bytes());
                if !body.ends_with('\n') {
                    let _ = conn.write_all(b"\n");
                }
                let _ = conn.flush();
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "cannot spawn control socket thread");
        return false;
    }
    true
}

pub fn socket_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PT_SOCKET")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)?;
    Some(dir.join("poe-tradderr.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_control_commands() {
        assert_eq!(ControlCommand::parse("").unwrap(), ControlCommand::Toggle);
        assert_eq!(
            ControlCommand::parse("toggle\n").unwrap(),
            ControlCommand::Toggle
        );
        assert_eq!(ControlCommand::parse("show").unwrap(), ControlCommand::Show);
        assert_eq!(ControlCommand::parse("hide").unwrap(), ControlCommand::Hide);
        assert_eq!(
            ControlCommand::parse("settings").unwrap(),
            ControlCommand::OpenSettings
        );
        assert_eq!(
            ControlCommand::parse("close-settings").unwrap(),
            ControlCommand::CloseSettings
        );
        assert_eq!(
            ControlCommand::parse("filters-open").unwrap(),
            ControlCommand::SetFiltersOpen(true)
        );
        assert_eq!(
            ControlCommand::parse("filters-close").unwrap(),
            ControlCommand::SetFiltersOpen(false)
        );
        assert_eq!(
            ControlCommand::parse("state").unwrap(),
            ControlCommand::State
        );
        assert_eq!(ControlCommand::parse("quit").unwrap(), ControlCommand::Quit);
        assert_eq!(
            ControlCommand::parse("feed poe2 ru /tmp/my item.txt").unwrap(),
            ControlCommand::Feed {
                game: Game::Poe2,
                lang: String::from("ru"),
                path: String::from("/tmp/my item.txt"),
                search: true,
            }
        );
        assert_eq!(
            ControlCommand::parse("feed-offline ru poe2 /tmp/item.txt").unwrap(),
            ControlCommand::Feed {
                game: Game::Poe2,
                lang: String::from("ru"),
                path: String::from("/tmp/item.txt"),
                search: false,
            }
        );
        assert!(ControlCommand::parse("bogus").is_err());
        assert!(ControlCommand::parse("feed poe2 ru").is_err());
    }
}
