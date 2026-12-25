//! Tray icon (StatusNotifierItem) for the overlay daemon.

use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use pt_data::Game;

/// Connection/hotkey status shown as a disabled label at the top of the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Waiting,
    Connected(Game),
    HotkeyError,
}

/// Actions emitted by clicking the tray icon or selecting a menu item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    TogglePanel,
    ShowPanel,
    HidePanel,
    OpenSettings,
    ReloadConfig,
    Quit,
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

/// Spawns the tray icon on a dedicated `"pt-tray"` thread and delivers clicks to `on_action`.
pub fn spawn<F>(on_action: F)
where
    F: FnMut(TrayAction) + Send + 'static,
{
    let spawned = std::thread::Builder::new()
        .name(String::from("pt-tray"))
        .spawn(move || {
            if let Err(error) = run(on_action) {
                tracing::error!(%error, "tray icon failed");
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "cannot spawn tray thread");
    }
}

fn run<F>(on_action: F) -> Result<(), ksni::Error>
where
    F: FnMut(TrayAction) + Send + 'static,
{
    let _handle = Tray { on_action }.spawn()?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

struct Tray<F> {
    on_action: F,
}

impl<F: FnMut(TrayAction) + Send + 'static> Tray<F> {
    fn send(&mut self, action: TrayAction) {
        (self.on_action)(action);
    }
}

impl<F: FnMut(TrayAction) + Send + 'static> ksni::Tray for Tray<F> {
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
        self.send(TrayAction::TogglePanel);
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
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::ShowPanel)),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: lang.text("pt.hide_panel"),
                icon_name: String::from("view-hidden"),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::HidePanel)),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: lang.text("pt.settings"),
                icon_name: String::from("preferences-system"),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::OpenSettings)),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: lang.text("pt.reload_config"),
                icon_name: String::from("view-refresh"),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::ReloadConfig)),
                ..StandardItem::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: lang.text("app.quit"),
                icon_name: String::from("application-exit"),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Quit)),
                ..StandardItem::default()
            }
            .into(),
        ]
    }
}
