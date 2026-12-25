//! Thin Iced subscription adapter over [`pt_core::instance`].

use iced::Subscription;
use iced::futures::channel::mpsc::Sender;
pub(crate) use pt_core::instance::{ControlCommand, ControlReply, Startup, claim, cleanup};

use crate::Message;

/// Turns socket connections into panel toggle / control messages.
pub fn subscription() -> Subscription<Message> {
    if !pt_core::instance::has_listener() {
        return Subscription::none();
    }

    Subscription::run(stream)
}

fn stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(16, |output: Sender<Message>| async move {
        pt_core::instance::spawn_listener(move |command, reply| {
            output
                .clone()
                .try_send(Message::Control(command, reply))
                .is_ok()
        });
        // The socket lives in its own thread; this stream only forwards its messages.
        std::future::pending::<()>().await;
    })
}
