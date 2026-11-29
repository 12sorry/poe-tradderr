//! One overlay per session.
//!
//! Clicking the launcher twice, or clicking it while the tray copy is already running, used to start
//! a second overlay: two panels, two tray icons, and two processes that each take the clipboard and
//! inject `Ctrl+C` for the same hotkey. Neither of them ends up showing a price, which looks exactly
//! like "the hotkey does not work".
//!
//! So the first copy claims a socket in the runtime directory and every later one is turned into a
//! "show the panel" message for it. The socket also distinguishes a live copy from the left-over
//! socket of one that crashed, because only the live one answers.

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::OnceLock;

use iced::Subscription;
use iced::futures::channel::mpsc::Sender;

use crate::Message;

/// How a launch ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    /// No other copy is running; this process owns the overlay.
    Primary,
    /// Another copy answered and has been asked to toggle its panel.
    Secondary,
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

/// Turns a launch of the running copy into a panel toggle.
pub fn subscription() -> Subscription<Message> {
    if LISTENER.get().is_none() {
        return Subscription::none();
    }

    Subscription::run(stream)
}

fn stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(4, |output: Sender<Message>| async move {
        std::thread::spawn(move || {
            let Some(listener) = LISTENER.get() else {
                return;
            };
            for connection in listener.incoming() {
                if connection.is_err() {
                    continue;
                }
                tracing::info!("another launch was handed to this copy");
                if output.clone().try_send(Message::TogglePanel).is_err() {
                    return;
                }
            }
        });
        // The socket lives in its own thread; this stream only forwards its messages.
        std::future::pending::<()>().await;
    })
}

fn socket_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)?;
    Some(dir.join("poe-tradderr.sock"))
}
