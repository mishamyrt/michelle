//! Corner geometry adapted from figma_squircle 0.1.0 (MIT; see LICENSE).
//!
//! Build GPUI paths directly instead of formatting and reparsing SVG per paint.

use gpui::{Bounds, CornersRefinement, PathBuilder, Pixels, Point, point, px};

#[derive(Clone, Copy, Default)]
struct Corner {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    p: f32,
    radius: f32,
    arc: f32,
}

impl Corner {
    fn new(radius: f32, mut smoothing: f32, preserve: bool, budget: f32) -> Self {
        if radius == 0.0 {
            return Self::default();
        }

        // Figma's smoothing construction: cubic, circular arc, cubic.
        let mut p = (1.0 + smoothing) * radius;
        if !preserve {
            smoothing = smoothing.min(budget / radius - 1.0);
            p = p.min(budget);
        }

        let arc_measure = 90.0 * (1.0 - smoothing);
        let arc = (arc_measure / 2.0).to_radians().sin() * radius * std::f32::consts::SQRT_2;
        let alpha = (90.0 - arc_measure) / 2.0;
        let p3_to_p4 = radius * (alpha / 2.0).to_radians().tan();
        let beta = (45.0 * smoothing).to_radians();
        let c = p3_to_p4 * beta.cos();
        let d = c * beta.tan();
        let mut b = (p - arc - c - d) / 3.0;
        let mut a = 2.0 * b;

        if preserve && p > budget {
            let max_distance = budget - d - arc - c;
            let min_a = max_distance / 6.0;
            b = b.min(max_distance - min_a);
            a = max_distance - b;
            p = p.min(budget);
        }

        Self {
            a,
            b,
            c,
            d,
            p,
            radius,
            arc,
        }
    }

    /// Horizontal distance from the side at a given depth below the top edge.
    /// The two cubics mirror one another across the corner diagonal.
    fn inset(self, depth: f32) -> f32 {
        if depth >= self.p {
            return 0.0;
        }
        let cubic_x = |t: f32| {
            let u = 1.0 - t;
            self.p
                - t * (3.0 * u * u * self.a
                    + 3.0 * u * t * (self.a + self.b)
                    + t * t * (self.a + self.b + self.c))
        };
        if depth < self.d {
            return cubic_x((depth.max(0.0) / self.d).cbrt());
        }
        if depth <= self.d + self.arc {
            return self.radius - (depth * (2.0 * self.radius - depth)).sqrt();
        }
        // On the side cubic, solve x(t) = depth, then read y(t).
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..10 {
            let t = (lo + hi) / 2.0;
            if cubic_x(t) > depth {
                lo = t;
            } else {
                hi = t;
            }
        }
        self.d * hi * hi * hi
    }
}

/// Inner edge of a scroll surface around a horizontally inset, symmetric row.
#[derive(Clone, Copy)]
pub(crate) struct BottomClip {
    pub radius: Pixels,
    pub inset: Pixels,
    pub border: Pixels,
}

impl BottomClip {
    pub(super) fn intersect(
        self,
        bounds: Bounds<Pixels>,
        radius: Pixels,
        bottom: Pixels,
    ) -> Option<gpui::Path> {
        let bottom = bottom - self.border;
        if bounds.bottom() <= bottom - self.inset || bounds.top() >= bottom {
            return None;
        }
        let height = bounds.size.height.as_f32();
        let depth = (bottom - bounds.top()).as_f32();
        let visible = height.min(depth);
        let row = Corner::new(radius.as_f32(), 0.6, true, height / 2.0);
        let panel = Corner::new(self.radius.as_f32(), 0.6, true, f32::INFINITY);

        // GPUI only clips rectangles. Intersect the two convex outlines at
        // each depth, concentrating samples where the tangents go horizontal.
        // Only a highlighted row touching the bottom needs this path.
        const STEPS: usize = 32;
        let edge: [_; STEPS + 1] = std::array::from_fn(|i| {
            let t = i as f32 / STEPS as f32;
            let y = visible * (t * t * (3.0 - 2.0 * t));
            let x = row
                .inset(y.min(height - y))
                .max(panel.inset(depth - y) - self.inset.as_f32());
            (px(x), bounds.top() + px(y))
        });
        let mut builder = PathBuilder::fill();
        let (x, y) = edge[0];
        builder.move_to(point(bounds.left() + x, y));
        for &(x, y) in &edge {
            builder.line_to(point(bounds.right() - x, y));
        }
        for &(x, y) in edge[1..].iter().rev() {
            builder.line_to(point(bounds.left() + x, y));
        }
        builder.close();
        builder.build().ok()
    }
}

pub(super) struct SquirclePath {
    bounds: Bounds<Pixels>,
    shape: Shape,
}

enum Shape {
    Pill(Corner),
    Corners([Corner; 4]),
}

impl SquirclePath {
    pub(super) fn new(
        bounds: Bounds<Pixels>,
        radii: &CornersRefinement<Pixels>,
        radius_offset: f32,
        smoothing: f32,
        preserve: bool,
    ) -> Option<Self> {
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return None;
        }
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ]
        .map(|radius| (f32::from(radius.unwrap_or_default()) + radius_offset).max(0.0));
        let (radii, budgets) = normalize(width, height, radii);
        let smoothing = smoothing.clamp(0.0, 1.0);
        // A pill has no vertical edges. Give the smoothing curves room along
        // the long edges and join them with one uninterrupted arc at each end.
        let shape = if width > height && radii == [height / 2.0; 4] {
            Shape::Pill(Corner::new(height / 2.0, smoothing, false, width / 2.0))
        } else {
            Shape::Corners(std::array::from_fn(|i| {
                Corner::new(radii[i], smoothing, preserve, budgets[i])
            }))
        };
        Some(Self { bounds, shape })
    }

    pub(super) fn append_to(&self, builder: &mut PathBuilder) {
        let width = f32::from(self.bounds.size.width);
        let height = f32::from(self.bounds.size.height);
        let [tl, tr, br, bl] = match self.shape {
            Shape::Pill(cap) => return self.append_pill(builder, cap),
            Shape::Corners(corners) => corners,
        };
        let starts = [
            (width - tr.p, 0.0),
            (width, height - br.p),
            (bl.p, height),
            (0.0, tl.p),
        ];
        for (i, (corner, (x, y))) in [tr, br, bl, tl].into_iter().zip(starts).enumerate() {
            let start = self.bounds.origin + point(px(x), px(y));
            if i == 0 {
                builder.move_to(start);
            } else {
                builder.line_to(start);
            }
            if corner.radius == 0.0 {
                continue;
            }

            // Rotate the same top-right construction for the other three corners.
            let at = |x: f32, y: f32| -> Point<Pixels> {
                let (x, y) = match i {
                    0 => (x, y),
                    1 => (-y, x),
                    2 => (-x, -y),
                    _ => (y, -x),
                };
                start + point(px(x), px(y))
            };
            let Corner {
                a, b, c, d, arc, ..
            } = corner;
            let first_x = a + b + c;
            builder.cubic_bezier_to(at(first_x, d), at(a, 0.0), at(a + b, 0.0));
            if arc > 0.0 {
                builder.arc_to(
                    point(px(corner.radius), px(corner.radius)),
                    px(0.0),
                    false,
                    true,
                    at(first_x + arc, d + arc),
                );
            }
            builder.cubic_bezier_to(
                at(first_x + arc + d, d + arc + a + b + c),
                at(first_x + arc + d, d + arc + c),
                at(first_x + arc + d, d + arc + b + c),
            );
        }
        builder.close();
    }

    fn append_pill(&self, builder: &mut PathBuilder, cap: Corner) {
        let Corner {
            a,
            b,
            c,
            d,
            p,
            radius,
            ..
        } = cap;
        let width = self.bounds.size.width.as_f32();
        let height = self.bounds.size.height.as_f32();
        let join = a + b + c;
        for right in [true, false] {
            let at = |x: f32, y: f32| {
                let (x, y) = if right {
                    (width - p + x, y)
                } else {
                    (p - x, height - y)
                };
                self.bounds.origin + point(px(x), px(y))
            };
            if right {
                builder.move_to(at(0.0, 0.0));
            } else {
                builder.line_to(at(0.0, 0.0));
            }
            builder.cubic_bezier_to(at(join, d), at(a, 0.0), at(a + b, 0.0));
            builder.arc_to(
                point(px(radius), px(radius)),
                px(0.0),
                false,
                true,
                at(join, height - d),
            );
            builder.cubic_bezier_to(at(0.0, height), at(a + b, height), at(a, height));
        }
        builder.close();
    }
}

/// Distribute each side between adjacent corners, largest radii first.
/// Fixed arrays replace the upstream HashMap and phf adjacency map.
fn normalize(width: f32, height: f32, mut radii: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    if radii.iter().all(|radius| *radius == radii[0]) {
        let budget = width.min(height) / 2.0;
        return ([radii[0].min(budget); 4], [budget; 4]);
    }
    let mut order = [0, 1, 3, 2]; // Preserve the upstream tie order.
    order.sort_by(|a, b| radii[*b].total_cmp(&radii[*a]));
    let mut budgets = [-1.0; 4];
    let adjacents = [
        [(1, width), (3, height)],
        [(0, width), (2, height)],
        [(3, width), (1, height)],
        [(2, width), (0, height)],
    ];
    for i in order {
        let radius = radii[i];
        let budget = adjacents[i]
            .map(|(other, side)| {
                if radius == 0.0 && radii[other] == 0.0 {
                    0.0
                } else if budgets[other] >= 0.0 {
                    side - budgets[other]
                } else {
                    radius / (radius + radii[other]) * side
                }
            })
            .into_iter()
            .fold(f32::INFINITY, f32::min)
            .max(0.0);
        budgets[i] = budget;
        radii[i] = radius.min(budget);
    }
    (radii, budgets)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{assert_path_bounds, path_curves};
    use super::*;
    use gpui::size;

    #[test]
    fn clipped_row_tracks_both_lower_corners_and_stops_inside_the_stroke() {
        let clip = BottomClip {
            radius: px(15.5),
            inset: px(4.5),
            border: px(0.5),
        };
        let bounds = Bounds::new(point(px(5.0), px(60.0)), size(px(320.0), px(28.0)));
        assert!(clip.intersect(bounds, px(11.0), px(93.0)).is_none());
        for visible in [1.0, 7.5, 19.0, 28.0] {
            let bottom = bounds.top() + px(visible);
            let path = clip.intersect(bounds, px(11.0), bottom).unwrap();
            let curves = path_curves(path);
            let edge = (bottom - clip.border).as_f32();
            let mut left = false;
            let mut right = false;
            for p in curves.iter().flat_map(|curve| [curve.p0, curve.p1]) {
                assert!(p.y <= edge + 0.001);
                if (p.y - edge).abs() < 0.001 {
                    // The flat part begins where the smoothed corner ends.
                    let start = 0.5 + 15.5 * 1.6;
                    left |= (p.x - start).abs() < 0.01;
                    right |= (p.x - (330.0 - start)).abs() < 0.01;
                }
            }
            assert!(left && right);
        }
    }

    #[test]
    fn smoothing_matches_upstream_corner_geometry() {
        let round = Corner::new(20.0, 0.0, false, 100.0);
        assert!((round.arc - 20.0).abs() < 0.0001);
        assert!((round.a + round.b + round.c + round.d).abs() < 0.0001);

        // Reference values from figma_squircle 0.1.0 for a 20px, fully smooth corner.
        let smooth = Corner::new(20.0, 1.0, true, 100.0);
        for (actual, expected) in [
            (smooth.p, 40.0),
            (smooth.arc, 0.0),
            (smooth.a, 18.856182),
            (smooth.b, 9.428091),
            (smooth.c, 5.8578644),
            (smooth.d, 5.8578644),
        ] {
            assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
        }
        assert_eq!(Corner::new(20.0, 1.0, true, 20.0).p, 20.0);
    }

    #[test]
    fn direct_paths_stay_within_bounds_for_all_corners() {
        let bounds = Bounds {
            origin: point(px(13.0), px(27.0)),
            size: size(px(120.0), px(90.0)),
        };
        for radii in [
            [0.0; 4],
            [20.0; 4],
            [500.0; 4],
            [0.0, 75.0, 10.0, 150.0],
            [-5.0, 15.0, 35.0, 0.0],
        ] {
            let radii = CornersRefinement {
                top_left: Some(px(radii[0])),
                top_right: Some(px(radii[1])),
                bottom_right: Some(px(radii[2])),
                bottom_left: Some(px(radii[3])),
            };
            for smoothing in [0.0, 0.6, 1.0] {
                for preserve in [false, true] {
                    let shape =
                        SquirclePath::new(bounds, &radii, 0.0, smoothing, preserve).unwrap();
                    let mut builder = PathBuilder::fill();
                    shape.append_to(&mut builder);
                    assert_path_bounds(&path_curves(builder.build().unwrap()), bounds);
                }
            }
        }
        for width in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(
                SquirclePath::new(
                    Bounds {
                        size: size(px(width), px(90.0)),
                        ..bounds
                    },
                    &CornersRefinement::default(),
                    0.0,
                    1.0,
                    true
                )
                .is_none()
            );
        }
    }
}
