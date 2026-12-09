//! Surface geometry for tests: GPUI exposes quads, but not painted paths.

use gpui::{
    App, Background, Bounds, ContentMask, Corners, Global, PaintedPath, Path, PathCurve, Pixels,
    Quad, Window, WindowId, black, point, px, size,
};
use std::collections::HashMap;

#[derive(Default)]
struct Surfaces(HashMap<WindowId, Vec<Quad>>);
impl Global for Surfaces {}

pub(super) fn path_curves(path: Path) -> Vec<PathCurve> {
    let mask = ContentMask {
        bounds: Bounds::new(
            point(px(-1000.0), px(-1000.0)),
            size(px(2000.0), px(2000.0)),
        ),
    };
    let mut curves = Vec::new();
    PaintedPath::new(path, 1.0, mask, black().into()).append_to(
        &mut Vec::new(),
        &mut curves,
        &mut Vec::new(),
    );
    // A curve can belong to several tiles.
    let mut unique = Vec::new();
    for curve in curves {
        if !unique.contains(&curve) {
            unique.push(curve);
        }
    }
    unique
}

pub(super) fn assert_path_bounds(curves: &[PathCurve], bounds: Bounds<Pixels>) {
    // GPUI approximates cubic curves with monotone quadratics to 0.25 px.
    let bounds = bounds.dilate(px(0.25));
    assert!(!curves.is_empty());
    for endpoint in curves.iter().flat_map(|curve| [curve.p0, curve.p1]) {
        let endpoint = point(px(endpoint.x), px(endpoint.y));
        assert!(
            bounds.contains(&endpoint),
            "{endpoint:?} exceeds {bounds:?}"
        );
    }
}

pub(crate) fn clear(window: &Window, cx: &mut App) {
    if !cx.has_global::<Surfaces>() {
        cx.set_global(Surfaces::default());
    }
    cx.global_mut::<Surfaces>()
        .0
        .entry(window.window_handle().window_id())
        .or_default()
        .clear();
}

pub(super) fn record(
    window: &Window,
    cx: &mut App,
    bounds: Bounds<Pixels>,
    radii: Corners<Pixels>,
    background: Background,
) {
    if !cx.has_global::<Surfaces>() {
        return;
    }
    let scale = window.scale_factor();
    cx.global_mut::<Surfaces>()
        .0
        .entry(window.window_handle().window_id())
        .or_default()
        .push(Quad {
            order: 0,
            bounds: bounds.scale(scale),
            content_mask: gpui::ContentMask {
                bounds: window.content_mask().bounds.scale(scale),
            },
            background,
            border_color: gpui::transparent_black(),
            corner_radii: radii.scale(scale),
            border_widths: Default::default(),
            border_style: Default::default(),
        });
}

pub(crate) fn painted_surfaces(window: &Window, cx: &App) -> Vec<Quad> {
    let mut quads = window.painted_quads();
    if let Some(surfaces) = cx.try_global::<Surfaces>() {
        quads.extend(
            surfaces
                .0
                .get(&window.window_handle().window_id())
                .into_iter()
                .flatten()
                .cloned(),
        );
    }
    quads
}
