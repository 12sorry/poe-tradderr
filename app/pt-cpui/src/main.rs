//! Native Linux CPU-rendered Wayland `wlr-layer-shell` overlay for Path of Exile 1 & 2.

mod layout;
mod state;
mod theme;
mod ui;

use std::sync::mpsc;

use cpui_layer_shell::{KeyboardInteractivity, Layer, LayerShellOptions};
use pt_core::config::Config;
use pt_core::{cli, compositor, instance, logging};

use crate::layout::compute_surface_config;
use crate::state::{AppState, Event};
use crate::theme::{mono_fonts, tuff_mono_theme};
use crate::ui::OverlayApp;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (config, warnings) = Config::load();
    let preview = match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            cli::print_help("poetradderr-cpui");
            return Ok(());
        }
        Some("-V" | "--version") => {
            cli::print_version("poetradderr-cpui");
            return Ok(());
        }
        Some("--status" | "--capture-once") => return cli::run_headless(&args),
        Some("--parse") => return cli::run_parse(&args),
        Some("--price") => return cli::run_price(&args, &config),
        Some("--doctor") => return cli::run_doctor(&args, &config, &warnings),
        Some("--ctl") => return cli::run_ctl(&args),
        Some("--preview") => Some(cli::preview_item(&args)?),
        Some(other) => anyhow::bail!("unknown argument {other:?}; pass --help for usage"),
        None => None,
    };

    // Claim single-instance ownership before initializing rotating logs so a secondary launch
    // does not rotate logs out from under the running overlay.
    if preview.is_none() && instance::claim() == instance::Startup::Secondary {
        return Ok(());
    }
    let _socket_guard = preview.is_none().then_some(instance::SocketGuard);

    let log = if preview.is_some() {
        logging::init_terminal();
        None
    } else {
        logging::init()
    };
    if let Some(path) = &log {
        tracing::info!(log = %path.display(), "poe traderr (cpui) started");
    }
    for warning in &warnings {
        tracing::warn!("{warning}");
    }

    let (tx, rx) = mpsc::channel();
    let cw = compositor::query_game_window();
    let output_name = match &config.panel.output {
        pt_core::config::PanelOutput::Named(name) => Some(name.clone()),
        pt_core::config::PanelOutput::Active => cw.as_ref().and_then(|w| w.output_name.clone()),
    };
    let initial_scale = config.panel.effective_scale();
    let initial = compute_surface_config(
        config.panel.anchor,
        None,
        None,
        output_name,
        None,
        cw.as_ref(),
        initial_scale,
    );

    let press_tx = tx.clone();
    let release_tx = tx.clone();
    let options = LayerShellOptions {
        namespace: String::from("poetradderr-cpui"),
        layer: Layer::Overlay,
        anchor: initial.anchor,
        width: initial.width,
        height: initial.height,
        margin: initial.margin,
        exclusive_zone: initial.exclusive_zone,
        keyboard_interactivity: if std::env::var_os("PT_KEYBOARD_NONE").is_some() {
            KeyboardInteractivity::None
        } else {
            initial.keyboard_interactivity
        },
        output_name: initial.output_name,
        transparent: false,
        start_hidden: preview.is_none(),
        exit_on_close: preview.is_some(),
        on_key_press: Some(std::sync::Arc::new(move |ev| {
            let _ = press_tx.send(Event::SurfaceKeyPressed(ev));
        })),
        on_key_release: Some(std::sync::Arc::new(move |ev| {
            let _ = release_tx.send(Event::SurfaceKeyReleased(ev));
        })),
        theme: tuff_mono_theme(initial_scale),
        fonts: Some(mono_fonts()),
    };

    cpui_layer_shell::run_with_tick(
        options,
        move |handle| {
            let state = AppState::new(handle, tx, rx, config, warnings, preview);
            OverlayApp { state }
        },
        |app| app.state.drain_events(),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
