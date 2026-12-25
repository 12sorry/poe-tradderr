//! The X11 clipboard: reading the selection on demand, and serving our own content.
//!
//! The game copies item text into the X11 `CLIPBOARD` selection. Because the game is an X11 client
//! and so are we, the exchange never goes through the Wayland compositor.
//!
//! Reading is a `ConvertSelection` request that the current owner answers with a `SelectionNotify`.
//! Writing means owning the selection, which requires answering `SelectionRequest` events for as
//! long as we want the content to stay available — hence the background thread.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::{Error, Result};

/// How long to wait for the selection owner to answer.
const READ_TIMEOUT: Duration = Duration::from_millis(300);
/// Property we ask the owner to put the text into.
const PROPERTY_NAME: &str = "PT_CLIPBOARD";
const ATOM_CLIPBOARD: &str = "CLIPBOARD";
const ATOM_UTF8_STRING: &str = "UTF8_STRING";
const ATOM_TARGETS: &str = "TARGETS";
const ATOM_TEXT: &str = "TEXT";
const ATOM_KDE_PASSWORD_HINT: &str = "x-kde-passwordManagerHint";
const KDE_PASSWORD_HINT_VALUE: &[u8] = b"secret";
const TIMESTAMP_TIMEOUT: Duration = Duration::from_millis(50);

/// Creates a 1x1 override-redirect window used as the requestor of clipboard conversions.
pub fn create_helper_window(conn: &RustConnection, root: Window) -> Result<Window> {
    create_helper_window_with_mask(conn, root, EventMask::NO_EVENT)
}

fn create_helper_window_with_mask(
    conn: &RustConnection,
    root: Window,
    event_mask: EventMask,
) -> Result<Window> {
    let window = conn.generate_id()?;
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .override_redirect(1)
            .event_mask(event_mask),
    )?
    .check()?;
    Ok(window)
}

fn atom(conn: &RustConnection, name: &str) -> Result<Atom> {
    Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

/// The atoms the clipboard bridge uses.
///
/// Interning is a round trip each, and a capture polls the clipboard up to ten times, so the
/// connection keeps one set instead of looking them up again per read.
#[derive(Debug, Clone, Copy)]
pub struct Atoms {
    pub(crate) clipboard: Atom,
    targets: Atom,
    utf8: Atom,
    text: Atom,
    string: Atom,
    property: Atom,
    kde_password_hint: Atom,
}

impl Atoms {
    /// Looks the atoms up on `conn`.
    pub fn load(conn: &RustConnection) -> Result<Self> {
        Ok(Self {
            clipboard: atom(conn, ATOM_CLIPBOARD)?,
            targets: atom(conn, ATOM_TARGETS)?,
            utf8: atom(conn, ATOM_UTF8_STRING)?,
            text: atom(conn, ATOM_TEXT)?,
            string: Atom::from(AtomEnum::STRING),
            property: atom(conn, PROPERTY_NAME)?,
            kde_password_hint: atom(conn, ATOM_KDE_PASSWORD_HINT)?,
        })
    }
}

/// Snapshot of what the `CLIPBOARD` selection currently holds before a capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardState {
    Empty,
    Text(String),
    NonText { owner: Window },
}

/// Inspects `CLIPBOARD` so a capture never overwrites or clears an image/rich selection.
pub fn inspect(conn: &RustConnection, window: Window, atoms: &Atoms) -> Result<ClipboardState> {
    let owner = conn.get_selection_owner(atoms.clipboard)?.reply()?.owner;
    if owner == x11rb::NONE {
        return Ok(ClipboardState::Empty);
    }
    if let Some(text) = read_with_owner(conn, window, atoms, owner)? {
        return Ok(ClipboardState::Text(text));
    }
    let owner_after = conn.get_selection_owner(atoms.clipboard)?.reply()?.owner;
    if owner_after != x11rb::NONE {
        Ok(ClipboardState::NonText { owner: owner_after })
    } else {
        Ok(ClipboardState::Empty)
    }
}

/// Reads the `CLIPBOARD` selection as text.
///
/// Returns `Ok(None)` when the clipboard is empty, holds no text, or the owner did not answer in
/// time. Large contents transferred with `INCR` are not supported yet; item text is far below the
/// size where X11 switches to `INCR`.
pub fn read(conn: &RustConnection, window: Window, atoms: &Atoms) -> Result<Option<String>> {
    let owner = conn.get_selection_owner(atoms.clipboard)?.reply()?.owner;
    if owner == x11rb::NONE {
        return Ok(None);
    }
    read_with_owner(conn, window, atoms, owner)
}

fn read_with_owner(
    conn: &RustConnection,
    window: Window,
    atoms: &Atoms,
    owner: Window,
) -> Result<Option<String>> {
    let clipboard = atoms.clipboard;
    tracing::debug!(owner, requestor = window, "reading the clipboard");

    conn.convert_selection(
        window,
        clipboard,
        atoms.utf8,
        atoms.property,
        x11rb::CURRENT_TIME,
    )?
    .check()?;
    conn.flush()?;

    let deadline = Instant::now() + READ_TIMEOUT;
    loop {
        while let Some(event) = conn.poll_for_event()? {
            let Event::SelectionNotify(event) = event else {
                tracing::debug!(?event, "ignored event while reading the clipboard");
                continue;
            };
            tracing::debug!(
                requestor = event.requestor,
                selection = event.selection,
                property = event.property,
                "selection notify"
            );
            if event.requestor != window || event.selection != clipboard {
                continue;
            }
            if event.property == x11rb::NONE {
                return Ok(None);
            }

            let reply = conn
                .get_property(true, window, event.property, AtomEnum::ANY, 0, u32::MAX / 4)?
                .reply()?;
            if reply.format != 8 {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&reply.value).into_owned()));
        }

        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(2));
    }
}

enum Command {
    /// Take the selection and serve `text`; `None` releases the selection instead, which is how an
    /// empty clipboard stays empty without this process holding it. When `secret` is true, the
    /// bridge advertises `x-kde-passwordManagerHint = secret` so clipboard managers skip transient
    /// capture placeholders and restores.
    Set {
        text: Option<String>,
        secret: bool,
        done: mpsc::SyncSender<bool>,
    },
    Stop,
}

/// Owns the `CLIPBOARD` selection and keeps it available in a background thread.
pub struct Owner {
    commands: mpsc::Sender<Command>,
    window: Window,
}

impl Owner {
    /// Starts the clipboard server on `display`.
    pub fn start(display: &str) -> Result<Self> {
        let (commands, incoming) = mpsc::channel();
        let (ready, ready_rx) = mpsc::channel();

        thread::Builder::new()
            .name("pt-clipboard".to_owned())
            .spawn({
                let display = display.to_owned();
                move || serve(display, incoming, ready)
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(window)) => Ok(Self { commands, window }),
            Ok(Err(message)) => Err(Error::ClipboardOwner(message)),
            Err(_) => Err(Error::ClipboardOwner(
                "timed out while connecting".to_owned(),
            )),
        }
    }

    /// The X11 window owned by this clipboard server.
    pub fn window(&self) -> Window {
        self.window
    }

    /// Makes `text` the clipboard content and waits until the selection is actually ours.
    pub fn set(&self, text: String) {
        self.send(Some(text), false);
    }

    /// Makes transient `text` the clipboard content while hinting clipboard managers not to record
    /// it in history (`x-kde-passwordManagerHint = secret`).
    pub fn set_secret(&self, text: String) {
        self.send(Some(text), true);
    }

    /// Empties the clipboard by giving up the selection.
    pub fn clear(&self) {
        self.send(None, false);
    }

    fn send(&self, text: Option<String>, secret: bool) {
        let (done, wait) = mpsc::sync_channel(1);
        if self
            .commands
            .send(Command::Set { text, secret, done })
            .is_ok()
        {
            let _ = wait.recv_timeout(Duration::from_millis(200));
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}

fn serve(
    display: String,
    incoming: mpsc::Receiver<Command>,
    ready: mpsc::Sender<std::result::Result<Window, String>>,
) {
    let (conn, window, atoms) = match init(&display) {
        Ok(parts) => parts,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };
    tracing::debug!(window, "clipboard server ready");
    let _ = ready.send(Ok(window));

    let mut current = String::new();
    let mut secret = false;
    let mut owns_selection = false;

    loop {
        let wait = if owns_selection {
            Duration::from_millis(2)
        } else {
            Duration::from_millis(20)
        };
        match incoming.recv_timeout(wait) {
            Ok(Command::Set {
                text,
                secret: next_secret,
                done,
            }) => {
                // Drain pending SelectionClear/SelectionRequest events first so ownership state is
                // up to date before deciding how to answer this command (P1-5).
                if !drain_events(&conn, &atoms, &current, secret, &mut owns_selection) {
                    return;
                }
                match text {
                    Some(text) => {
                        current = text;
                        secret = next_secret;
                        let time = server_timestamp(
                            &conn,
                            window,
                            &atoms,
                            &current,
                            secret,
                            &mut owns_selection,
                        );
                        let set_ok = conn
                            .set_selection_owner(window, atoms.clipboard, time)
                            .and_then(|_| conn.flush())
                            .is_ok();
                        owns_selection = set_ok
                            && conn
                                .get_selection_owner(atoms.clipboard)
                                .ok()
                                .and_then(|cookie| cookie.reply().ok())
                                .is_some_and(|reply| reply.owner == window);
                        let _ = done.send(owns_selection);
                    }
                    None => {
                        current.clear();
                        secret = false;
                        if owns_selection {
                            let time = server_timestamp(
                                &conn,
                                window,
                                &atoms,
                                &current,
                                secret,
                                &mut owns_selection,
                            );
                            let _ = conn.set_selection_owner(x11rb::NONE, atoms.clipboard, time);
                            let _ = conn.flush();
                            owns_selection = false;
                        }
                        let _ = done.send(false);
                    }
                }
            }
            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                tracing::debug!("clipboard server stopping");
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        if !drain_events(&conn, &atoms, &current, secret, &mut owns_selection) {
            return;
        }
    }
}

fn drain_events(
    conn: &RustConnection,
    atoms: &Atoms,
    current: &str,
    secret: bool,
    owns_selection: &mut bool,
) -> bool {
    loop {
        match conn.poll_for_event() {
            Ok(Some(event)) => match event {
                Event::SelectionRequest(request) => {
                    answer(conn, atoms, current, secret, &request);
                }
                Event::SelectionClear(_) => {
                    tracing::debug!("selection lost");
                    *owns_selection = false;
                }
                Event::PropertyNotify(_) => {}
                Event::Error(error) => {
                    tracing::warn!(?error, "X11 error in the clipboard server")
                }
                other => tracing::debug!(?other, "clipboard server event"),
            },
            Ok(None) => return true,
            Err(error) => {
                tracing::warn!(%error, "clipboard server connection failed");
                return false;
            }
        }
    }
}

/// Obtains a fresh X server timestamp for ICCCM-compliant `SetSelectionOwner` calls by issuing a
/// zero-length property append on our owner window and waiting for `PropertyNotify`.
fn server_timestamp(
    conn: &RustConnection,
    window: Window,
    atoms: &Atoms,
    current: &str,
    secret: bool,
    owns_selection: &mut bool,
) -> u32 {
    let ok = conn
        .change_property8(
            PropMode::APPEND,
            window,
            atoms.property,
            AtomEnum::STRING,
            &[],
        )
        .and_then(|_| conn.flush())
        .is_ok();
    if !ok {
        return x11rb::CURRENT_TIME;
    }

    let deadline = Instant::now() + TIMESTAMP_TIMEOUT;
    loop {
        match conn.poll_for_event() {
            Ok(Some(Event::PropertyNotify(event)))
                if event.window == window && event.atom == atoms.property =>
            {
                return event.time;
            }
            Ok(Some(Event::SelectionRequest(request))) => {
                answer(conn, atoms, current, secret, &request);
            }
            Ok(Some(Event::SelectionClear(_))) => {
                tracing::debug!("selection lost");
                *owns_selection = false;
            }
            Ok(Some(Event::Error(error))) => {
                tracing::warn!(?error, "X11 error while fetching clipboard timestamp");
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                if Instant::now() >= deadline {
                    return x11rb::CURRENT_TIME;
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => {
                tracing::warn!(%error, "failed waiting for clipboard timestamp");
                return x11rb::CURRENT_TIME;
            }
        }
    }
}

fn init(display: &str) -> std::result::Result<(RustConnection, Window, Atoms), String> {
    let (conn, screen_num) =
        RustConnection::connect(Some(display)).map_err(|error| error.to_string())?;
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or_else(|| "the X display has no screen".to_owned())?
        .root;
    let window = create_helper_window_with_mask(&conn, root, EventMask::PROPERTY_CHANGE)
        .map_err(|error| error.to_string())?;

    let atoms = Atoms::load(&conn).map_err(|error| error.to_string())?;

    Ok((conn, window, atoms))
}

fn targets_for(atoms: &Atoms, secret: bool) -> Vec<Atom> {
    let mut targets = vec![atoms.targets, atoms.utf8, atoms.string, atoms.text];
    if secret {
        targets.push(atoms.kde_password_hint);
    }
    targets
}

fn answer(
    conn: &RustConnection,
    atoms: &Atoms,
    current: &str,
    secret: bool,
    request: &x11rb::protocol::xproto::SelectionRequestEvent,
) {
    let mut property = x11rb::NONE;
    tracing::debug!(
        requestor = request.requestor,
        target = request.target,
        property = request.property,
        "selection request"
    );

    let written = if request.target == atoms.targets {
        let targets = targets_for(atoms, secret);
        conn.change_property32(
            PropMode::REPLACE,
            request.requestor,
            request.property,
            AtomEnum::ATOM,
            &targets,
        )
        .is_ok()
    } else if secret && request.target == atoms.kde_password_hint {
        conn.change_property8(
            PropMode::REPLACE,
            request.requestor,
            request.property,
            atoms.utf8,
            KDE_PASSWORD_HINT_VALUE,
        )
        .is_ok()
    } else if request.target == atoms.utf8
        || request.target == atoms.string
        || request.target == atoms.text
    {
        conn.change_property8(
            PropMode::REPLACE,
            request.requestor,
            request.property,
            request.target,
            current.as_bytes(),
        )
        .is_ok()
    } else {
        false
    };

    if written {
        property = request.property;
    } else {
        // Clipboard managers ask for targets this bridge does not serve (`TIMESTAMP` is the usual
        // one). Refusing is a normal answer — the requester falls back to the targets below — and
        // logging it at `warn` on every capture would only train the reader to ignore warnings.
        tracing::debug!(
            target = request.target,
            "refusing an unsupported selection target"
        );
    }

    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: request.target,
        property,
    };
    let _ = conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify);
    let _ = conn.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_atoms() -> Atoms {
        Atoms {
            clipboard: 1,
            targets: 2,
            utf8: 3,
            text: 4,
            string: 5,
            property: 6,
            kde_password_hint: 7,
        }
    }

    #[test]
    fn targets_include_password_hint_only_for_secret_writes() {
        let atoms = fake_atoms();
        assert_eq!(targets_for(&atoms, false), vec![2, 3, 5, 4]);
        assert_eq!(targets_for(&atoms, true), vec![2, 3, 5, 4, 7]);
    }
}
