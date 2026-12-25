//! Output selection and window-adaptive `wlr-layer-shell` geometry for Path of Exile 1 & 2.

use cpui_layer_shell::{Anchor, KeyboardInteractivity, Layer, Margin, OutputInfo, SurfaceConfig};
use pt_core::compositor::CompositorWindow;
use pt_core::config::PanelAnchor;
use pt_host::{ScreenSide, WindowGeometry};

pub(crate) const PANEL_WIDTH: i32 = 520;
pub(crate) const PANEL_MARGIN: i32 = 8;
/// Right/left sidebar (Inventory / Stash) width as a fraction of viewport height (`986 / 1600`).
const POE_SIDEBAR_RATIO: f64 = 986.0 / 1600.0;

fn target_panel_width(avail_w: i32, ui_scale: f32) -> i32 {
    let s = if ui_scale.is_finite() {
        ui_scale.clamp(0.85, 1.35)
    } else {
        1.0
    };
    let max_w = (PANEL_WIDTH as f32 * s).round() as i32;
    let min_w = (420.0 * s).round() as i32;
    ((avail_w as f32 * (0.36 * s.max(1.0))).round() as i32)
        .clamp(min_w, max_w)
        .min((avail_w - PANEL_MARGIN * 2).max(360))
}

fn rect_overlap_area(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> i64 {
    let (ax, ay, aw, ah) = a;
    let (bx, by, bw, bh) = b;
    let x0 = i64::from(ax).max(i64::from(bx));
    let y0 = i64::from(ay).max(i64::from(by));
    let x1 = (i64::from(ax) + i64::from(aw)).min(i64::from(bx) + i64::from(bw));
    let y1 = (i64::from(ay) + i64::from(ah)).min(i64::from(by) + i64::from(bh));
    if x1 > x0 && y1 > y0 {
        (x1 - x0) * (y1 - y0)
    } else {
        0
    }
}

pub(crate) fn output_for_game<'a>(
    outputs: &'a [OutputInfo],
    compositor: Option<&CompositorWindow>,
    game: Option<WindowGeometry>,
) -> Option<&'a OutputInfo> {
    if let Some(cw) = compositor
        && let Some(name) = cw.output_name.as_deref()
        && let Some(found) = outputs.iter().find(|o| o.name.as_deref() == Some(name))
    {
        return Some(found);
    }
    if let Some(geom) = game
        && geom.width > 0
        && geom.height > 0
    {
        let game_rect = (
            geom.x,
            geom.y,
            i32::try_from(geom.width).unwrap_or(i32::MAX),
            i32::try_from(geom.height).unwrap_or(i32::MAX),
        );
        if let Some(best) = outputs
            .iter()
            .map(|o| {
                (
                    o,
                    rect_overlap_area(
                        game_rect,
                        (
                            o.logical_x,
                            o.logical_y,
                            o.physical_width,
                            o.physical_height,
                        ),
                    ),
                )
            })
            .filter(|(_, area)| *area > 0)
            .max_by_key(|(_, area)| *area)
            .map(|(o, _)| o)
        {
            return Some(best);
        }
        if let Some(best) = outputs
            .iter()
            .map(|o| {
                (
                    o,
                    rect_overlap_area(
                        game_rect,
                        (o.logical_x, o.logical_y, o.logical_width, o.logical_height),
                    ),
                )
            })
            .filter(|(_, area)| *area > 0)
            .max_by_key(|(_, area)| *area)
            .map(|(o, _)| o)
        {
            return Some(best);
        }
    }
    outputs.first()
}

pub(crate) fn compute_surface_config(
    panel_anchor: PanelAnchor,
    pointer: Option<ScreenSide>,
    output: Option<(i32, i32, f64)>,
    output_name: Option<String>,
    game: Option<WindowGeometry>,
    compositor: Option<&CompositorWindow>,
    ui_scale: f32,
) -> SurfaceConfig {
    let (out_w, out_h, scale) = output.unwrap_or((1920, 1080, 1.0));
    let scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };

    // Case A: compositor reports exact logical placement (e.g. floating/windowed game under niri, Hyprland, or Sway).
    if let Some(cw) = compositor
        && let (Some(wx), Some(wy)) = (cw.x, cw.y)
        && cw.width >= 320
        && cw.height >= 240
    {
        let left = wx.clamp(0, (out_w - 320).max(0));
        let top = wy.clamp(0, (out_h - 240).max(0));
        let right_edge = (wx + cw.width).clamp(left + 320, out_w);
        let bottom_edge = (wy + cw.height).clamp(top + 240, out_h);
        let vis_w = right_edge - left;
        let vis_h = bottom_edge - top;

        let width = target_panel_width(vis_w, ui_scale);
        let right_gap = (out_w - right_edge).max(0);
        let left_gap = left.max(0);
        let raw_sidebar = (f64::from(vis_h) * POE_SIDEBAR_RATIO).round() as i32;

        let (anchor, margin) = match panel_anchor {
            PanelAnchor::Inventory => (
                Anchor::TOP | Anchor::RIGHT,
                Margin {
                    top,
                    right: (right_gap + raw_sidebar)
                        .clamp(right_gap, (out_w - width - left_gap).max(right_gap)),
                    bottom: 0,
                    left: 0,
                },
            ),
            PanelAnchor::Auto => match pointer {
                Some(ScreenSide::Left) => (
                    Anchor::TOP | Anchor::LEFT,
                    Margin {
                        top,
                        right: 0,
                        bottom: 0,
                        left: (left_gap + raw_sidebar)
                            .clamp(left_gap, (out_w - width - right_gap).max(left_gap)),
                    },
                ),
                Some(ScreenSide::Right) | None => (
                    Anchor::TOP | Anchor::RIGHT,
                    Margin {
                        top,
                        right: (right_gap + raw_sidebar)
                            .clamp(right_gap, (out_w - width - left_gap).max(right_gap)),
                        bottom: 0,
                        left: 0,
                    },
                ),
            },
            PanelAnchor::Left => (
                Anchor::TOP | Anchor::LEFT,
                Margin {
                    top,
                    right: 0,
                    bottom: 0,
                    left: left_gap + PANEL_MARGIN,
                },
            ),
            PanelAnchor::Right => (
                Anchor::TOP | Anchor::RIGHT,
                Margin {
                    top,
                    right: right_gap + PANEL_MARGIN,
                    bottom: 0,
                    left: 0,
                },
            ),
        };

        return SurfaceConfig {
            layer: Layer::Overlay,
            anchor,
            width: width as u32,
            height: vis_h as u32,
            margin,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            output_name,
        };
    }

    // Case B: unpositioned window (tiled/fullscreen or compositor without window-position IPC).
    let (mut avail_w, mut avail_h) = (out_w, out_h);
    let mut game_w = out_w;
    if let Some(cw) = compositor
        && cw.width >= 320
        && cw.height >= 240
    {
        game_w = cw.width;
        avail_w = out_w.min(cw.width).max(360);
        avail_h = out_h.min(cw.height).max(300);
    } else if let Some(geom) = game
        && geom.width >= 320
        && geom.height >= 240
    {
        game_w = (f64::from(geom.width) / scale).round() as i32;
        let game_h = (f64::from(geom.height) / scale).round() as i32;
        avail_w = out_w.min(game_w).max(360);
        avail_h = out_h.min(game_h).max(300);
    }

    let width = target_panel_width(avail_w, ui_scale);
    let raw_sidebar = (f64::from(avail_h) * POE_SIDEBAR_RATIO).round() as i32;
    let edge_inset = if out_w > game_w && out_w - game_w <= 64 {
        (out_w - game_w) / 2
    } else {
        PANEL_MARGIN
    };
    let max_sidebar = (out_w - width - PANEL_MARGIN).max(PANEL_MARGIN);
    let sidebar_margin = (edge_inset + raw_sidebar).clamp(PANEL_MARGIN, max_sidebar);

    let (vert, height, top_margin, bottom_margin) = if avail_h < out_h - 64 {
        (
            Anchor::TOP,
            avail_h as u32,
            ((out_h - avail_h) / 2).max(PANEL_MARGIN),
            0,
        )
    } else {
        (Anchor::TOP | Anchor::BOTTOM, 0, PANEL_MARGIN, PANEL_MARGIN)
    };
    let (anchor, margin) = match panel_anchor {
        PanelAnchor::Inventory => (
            vert | Anchor::RIGHT,
            Margin {
                top: top_margin,
                right: sidebar_margin,
                bottom: bottom_margin,
                left: PANEL_MARGIN,
            },
        ),
        PanelAnchor::Auto => match pointer {
            Some(ScreenSide::Left) => (
                vert | Anchor::LEFT,
                Margin {
                    top: top_margin,
                    right: PANEL_MARGIN,
                    bottom: bottom_margin,
                    left: sidebar_margin,
                },
            ),
            Some(ScreenSide::Right) | None => (
                vert | Anchor::RIGHT,
                Margin {
                    top: top_margin,
                    right: sidebar_margin,
                    bottom: bottom_margin,
                    left: PANEL_MARGIN,
                },
            ),
        },
        PanelAnchor::Left => (
            vert | Anchor::LEFT,
            Margin {
                top: top_margin,
                right: PANEL_MARGIN,
                bottom: bottom_margin,
                left: PANEL_MARGIN,
            },
        ),
        PanelAnchor::Right => (
            vert | Anchor::RIGHT,
            Margin {
                top: top_margin,
                right: PANEL_MARGIN,
                bottom: bottom_margin,
                left: PANEL_MARGIN,
            },
        ),
    };

    SurfaceConfig {
        layer: Layer::Overlay,
        anchor,
        width: width as u32,
        height,
        margin,
        exclusive_zone: 0,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        output_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_floating_compositor_window_exactly() {
        let cw = CompositorWindow {
            output_name: Some(String::from("HDMI-A-2")),
            x: Some(326),
            y: Some(235),
            width: 1280,
            height: 810,
            is_floating: true,
        };
        let cfg = compute_surface_config(
            PanelAnchor::Inventory,
            None,
            Some((1920, 1080, 1.0)),
            Some(String::from("HDMI-A-2")),
            None,
            Some(&cw),
            1.0,
        );
        assert_eq!(cfg.width, 461);
        assert_eq!(cfg.height, 810);
        assert_eq!(cfg.anchor, Anchor::TOP | Anchor::RIGHT);
        assert_eq!(cfg.margin.top, 235);
        assert_eq!(cfg.margin.right, 813);
        assert_eq!(cfg.exclusive_zone, -1);
    }

    #[test]
    fn docks_fullscreen_with_fractional_scale() {
        let full = WindowGeometry {
            x: 0,
            y: 0,
            width: 2541,
            height: 1372,
        };
        let cfg = compute_surface_config(
            PanelAnchor::Inventory,
            None,
            Some((2048, 1152, 1.25)),
            Some(String::from("DP-1")),
            Some(full),
            None,
            1.0,
        );
        assert_eq!(cfg.width, 520);
        assert_eq!(cfg.height, 0);
        assert_eq!(cfg.anchor, Anchor::TOP | Anchor::BOTTOM | Anchor::RIGHT);
        assert_eq!(cfg.margin.top, PANEL_MARGIN);
        assert_eq!(cfg.margin.bottom, PANEL_MARGIN);
        assert_eq!(cfg.margin.right, 684);
        assert_eq!(cfg.exclusive_zone, 0);
    }

    #[test]
    fn ui_scale_widens_panel_without_overflow() {
        let cw = CompositorWindow {
            output_name: Some(String::from("HDMI-A-2")),
            x: Some(326),
            y: Some(235),
            width: 1280,
            height: 810,
            is_floating: true,
        };
        let normal = compute_surface_config(
            PanelAnchor::Inventory,
            None,
            Some((1920, 1080, 1.0)),
            Some(String::from("HDMI-A-2")),
            None,
            Some(&cw),
            1.0,
        );
        let scaled = compute_surface_config(
            PanelAnchor::Inventory,
            None,
            Some((1920, 1080, 1.0)),
            Some(String::from("HDMI-A-2")),
            None,
            Some(&cw),
            1.25,
        );
        assert!(scaled.width > normal.width);
        assert!(scaled.margin.right >= 0);
        assert!(scaled.width as i32 + scaled.margin.right <= 1920);
    }
}
