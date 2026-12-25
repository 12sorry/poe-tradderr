//! Shared UI-agnostic overlay core: configuration, caches, formatting, localization, Wayland
//! compositor IPC, single-instance control socket, tray icon, CLI subcommands, and logging.

pub mod cache;
pub mod cli;
pub mod compositor;
pub mod config;
pub mod format;
pub mod instance;
pub mod lang;
pub mod logging;
pub mod tray;
