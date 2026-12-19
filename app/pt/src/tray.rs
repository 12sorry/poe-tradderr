//! Tray icon (StatusNotifierItem) for the overlay daemon.

use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use iced::Subscription;
use iced::futures::channel::mpsc::Sender;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use pt_data::Game;

use crate::Message;

/// Connection/hotkey status shown as a disabled label at the top of the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Waiting,
    Connected(Game),
    HotkeyError,
}

fn status_cell() -> &'static Mutex<TrayStatus> {
    static STATUS: OnceLock<Mutex<TrayStatus>> = OnceLock::new();
    STATUS.get_or_init(|| Mutex::new(TrayStatus::Waiting))
}

pub fn set_status(status: TrayStatus) {
    *status_cell().lock().unwrap_or_else(PoisonError::into_inner) = status;
}

fn current_status() -> TrayStatus {
    *status_cell().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Streams tray menu actions into the application.
pub fn subscription() -> Subscription<Message> {
    Subscription::run(stream)
}

fn stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(16, |output: Sender<Message>| async move {
        std::thread::spawn(move || {
            if let Err(error) = run(output) {
                tracing::error!(%error, "tray icon failed");
            }
        });
        // The tray lives in its own thread; this stream only forwards its messages.
        std::future::pending::<()>().await;
    })
}

fn run(output: Sender<Message>) -> Result<(), ksni::Error> {
    let _handle = Tray { output }.spawn()?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

struct Tray {
    output: Sender<Message>,
}

impl Tray {
    fn send(&mut self, message: Message) {
        if self.output.try_send(message).is_err() {
            tracing::warn!("the ui is not keeping up with the tray");
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        String::from("poetradderr")
    }

    fn title(&self) -> String {
        String::from("Poe Traderr")
    }

    fn icon_name(&self) -> String {
        String::from("applications-games")
    }

    /// Left click on the icon toggles the panel.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Message::TogglePanel);
    }

    /// The tray is a launcher fallback for the panel, so it speaks the panel's language. It is
    /// built from a DBus callback with no panel in reach, hence the process-wide current language.
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let lang = crate::lang::current();
        let status_label = match current_status() {
            TrayStatus::Waiting => lang.text("pt.tray_waiting"),
            TrayStatus::Connected(game) => lang.f1("pt.tray_connected", game.label()),
            TrayStatus::HotkeyError => lang.text("pt.tray_hotkey_error"),
        };
        vec![
            StandardItem {
                label: status_label,
                enabled: false,
                ..StandardItem::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: lang.text("pt.show_panel"),
                icon_name: String::from("view-visible"),
                activate: Box::new(|tray: &mut Self| tray.send(Message::ShowPanel)),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: lang.text("pt.hide_panel"),
                icon_name: String::from("view-hidden"),
                activate: Box::new(|tray: &mut Self| tray.send(Message::HidePanel)),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: lang.text("pt.settings"),
                icon_name: String::from("preferences-system"),
                activate: Box::new(|tray: &mut Self| tray.send(Message::OpenSettings)),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: lang.text("pt.reload_config"),
                icon_name: String::from("view-refresh"),
                activate: Box::new(|tray: &mut Self| tray.send(Message::ReloadConfig)),
                ..StandardItem::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: lang.text("app.quit"),
                icon_name: String::from("application-exit"),
                activate: Box::new(|tray: &mut Self| tray.send(Message::Quit)),
                ..StandardItem::default()
            }
            .into(),
        ]
    }
}
