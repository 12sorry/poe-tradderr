//! Thin Iced subscription adapter over [`pt_core::tray`].

use iced::Subscription;
use iced::futures::channel::mpsc::Sender;
use pt_core::tray::TrayAction;
pub(crate) use pt_core::tray::{TrayStatus, set_status};

use crate::Message;

/// Streams tray menu actions into the application.
pub fn subscription() -> Subscription<Message> {
    Subscription::run(stream)
}

fn stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(16, |output: Sender<Message>| async move {
        pt_core::tray::spawn(move |action| {
            let message = match action {
                TrayAction::TogglePanel => Message::TogglePanel,
                TrayAction::ShowPanel => Message::ShowPanel,
                TrayAction::HidePanel => Message::HidePanel,
                TrayAction::OpenSettings => Message::OpenSettings,
                TrayAction::ReloadConfig => Message::ReloadConfig,
                TrayAction::Quit => Message::Quit,
            };
            if output.clone().try_send(message).is_err() {
                tracing::warn!("the ui is not keeping up with the tray");
            }
        });
        // The tray lives in its own thread; this stream only forwards its messages.
        std::future::pending::<()>().await;
    })
}
