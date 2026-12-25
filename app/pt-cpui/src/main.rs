//! Native Linux CPU-rendered Wayland `wlr-layer-shell` overlay for Path of Exile 1 & 2.

mod layout;
mod state;
mod theme;
mod ui;

use std::sync::mpsc;

use cpui_layer_shell::{KeyboardInteractivity, Layer, LayerShellOptions};
use pt_core::cache::game_data;
use pt_core::compositor;
use pt_core::config::Config;
use pt_core::logging;
use pt_data::Game;

use crate::layout::compute_surface_config;
use crate::state::{AppState, Event, PreviewItem};
use crate::theme::{mono_fonts, tuff_mono_theme};
use crate::ui::OverlayApp;

fn parse_preview(args: &[String]) -> anyhow::Result<Option<PreviewItem>> {
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(None);
    };
    if first != "--preview" {
        anyhow::bail!(
            "unknown argument {first:?}; expected --preview <item.txt> [lang] [--game poe1|poe2]"
        );
    }
    let mut game = Game::Poe1;
    let mut rest = Vec::new();
    let mut iter = args[1..].iter();
    while let Some(arg) = iter.next() {
        if arg == "--game" {
            let val = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("missing value for --game"))?;
            game = match val.as_str() {
                "poe1" => Game::Poe1,
                "poe2" => Game::Poe2,
                other => anyhow::bail!("unknown game {other:?}; expected poe1 or poe2"),
            };
        } else {
            rest.push(arg.clone());
        }
    }
    let Some(path) = rest.first() else {
        anyhow::bail!("usage: poetradderr-cpui --preview <item.txt> [lang] [--game poe1|poe2]");
    };
    let lang = rest.get(1).map(String::as_str).unwrap_or("en");
    let text = std::fs::read_to_string(path)?;
    let data = game_data(game, lang).map_err(anyhow::Error::msg)?;
    let item = pt_item::parse(&text, &data).map_err(anyhow::Error::msg)?;
    Ok(Some(PreviewItem {
        game,
        item,
        data,
        lang: lang.to_owned(),
    }))
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let preview = parse_preview(&args)?;
    let (config, warnings) = Config::load();
    if preview.is_none() {
        let _ = logging::init();
    }

    let (tx, rx) = mpsc::channel();
    let cw = compositor::query_game_window();
    let output_name = match &config.panel.output {
        pt_core::config::PanelOutput::Named(name) => Some(name.clone()),
        pt_core::config::PanelOutput::Active => cw.as_ref().and_then(|w| w.output_name.clone()),
    };
    let initial = compute_surface_config(
        config.panel.anchor,
        None,
        None,
        output_name,
        None,
        cw.as_ref(),
    );

    let key_tx = tx.clone();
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
        on_key_release: Some(std::sync::Arc::new(move |ev| {
            let _ = key_tx.send(Event::SurfaceKeyReleased(ev));
        })),
        theme: tuff_mono_theme(),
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
