use std::cmp::{max, min};
use std::collections::BTreeSet;
use std::sync::Arc;

use niri_config::CornerRadius;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes};

/// Surface-local connected pill/card component extracted from a Wayland blur region.
#[derive(Debug, Clone)]
pub struct SurfacePill {
    /// Bounding box in surface-local integer coordinates.
    pub bounds: Rectangle<i32, Logical>,
    /// Analytically recovered 4-corner radii in surface-local logical pixels.
    pub corner_radius: CornerRadius,
    /// True when the component's strips closely match a convex rounded rectangle.
    pub convex: bool,
    /// Original surface-local integer rects belonging to this component (used when `!convex`).
    pub rects: Vec<Rectangle<i32, Logical>>,
}

/// Transformed pill/card component in `TransformedRegion::iter()` coordinate space.
#[derive(Debug, Clone, Copy)]
pub struct PillComponent<'a> {
    /// Bounding box in the same coordinate space as `TransformedRegion::iter()`.
    pub rect: Rectangle<f64, Logical>,
    /// Scaled 4-corner radii fitted to `rect.size`.
    pub corner_radius: CornerRadius,
    /// True when the component's strips closely match a convex rounded rectangle.
    pub convex: bool,
    /// Original surface-local integer rects belonging to this component (used when `!convex`).
    pub rects: &'a [Rectangle<i32, Logical>],
}

fn rects_touch(a: Rectangle<i32, Logical>, b: Rectangle<i32, Logical>) -> bool {
    let ax1 = a.loc.x;
    let ay1 = a.loc.y;
    let ax2 = ax1 + a.size.w;
    let ay2 = ay1 + a.size.h;
    let bx1 = b.loc.x;
    let by1 = b.loc.y;
    let bx2 = bx1 + b.size.w;
    let by2 = by1 + b.size.h;
    (ax1 < bx2 && bx1 < ax2 && ay1 <= by2 && by1 <= ay2)
        || (ay1 < by2 && by1 < ay2 && ax1 <= bx2 && bx1 <= ax2)
}

/// Analytically recovers a corner radius from rasterized Y-band strips in one quadrant.
///
/// Rasterized rounded regions (Qt `QRegion::Ellipse`, Cairo/Pixman) touch the outer box edge
/// roughly `sqrt(R)` rows before the true tangent point. Fitting the quarter-circle equation
/// `R = x + y + sqrt(2 * x * y)` across indented corner rows recovers the true radius to within
/// ~1 px across toolkits.
fn estimate_corner_radius(
    comp_rects: &[Rectangle<i32, Logical>],
    bounds: Rectangle<i32, Logical>,
    max_r: i32,
    is_right: bool,
    is_bottom: bool,
) -> f32 {
    if max_r <= 0 {
        return 0.0;
    }

    let min_x = bounds.loc.x;
    let min_y = bounds.loc.y;
    let max_x = min_x + bounds.size.w;
    let max_y = min_y + bounds.size.h;

    let mut touch_y = if is_bottom { min_y } else { max_y };
    for r in comp_rects {
        let x1 = r.loc.x;
        let y1 = r.loc.y;
        let x2 = x1 + r.size.w;
        let y2 = y1 + r.size.h;
        if (!is_right && x1 == min_x) || (is_right && x2 == max_x) {
            if is_bottom {
                touch_y = max(touch_y, y2);
            } else {
                touch_y = min(touch_y, y1);
            }
        }
    }

    let naive = if is_bottom {
        max_y - touch_y
    } else {
        touch_y - min_y
    }
    .clamp(0, max_r);

    if naive == 0 {
        return 0.0;
    }

    let band_limit = min(naive, max_r);
    let mut strong_samples = Vec::new();
    let mut weak_samples = Vec::new();

    for r in comp_rects {
        let x1 = r.loc.x;
        let y1 = r.loc.y;
        let x2 = x1 + r.size.w;
        let y2 = y1 + r.size.h;

        let dx = if is_right { max_x - x2 } else { x1 - min_x };
        if dx <= 0 || dx > max_r {
            continue;
        }

        let (row_lo, row_hi) = if is_bottom {
            (max(y1, max_y - band_limit), min(y2, max_y))
        } else {
            (max(y1, min_y), min(y2, min_y + band_limit))
        };

        for row in row_lo..row_hi {
            let dy_edge = if is_bottom {
                max_y - 1 - row
            } else {
                row - min_y
            };
            let x = dx as f64;
            let y = dy_edge as f64 + 0.5;
            let r_est = x + y + (2.0 * x * y).sqrt();
            if dx >= 2 {
                strong_samples.push(r_est);
            } else {
                weak_samples.push(r_est);
            }
        }
    }

    let pool = if !strong_samples.is_empty() {
        &mut strong_samples
    } else if !weak_samples.is_empty() {
        &mut weak_samples
    } else {
        return naive as f32;
    };

    pool.sort_by(|a, b| a.total_cmp(b));
    let mid = pool.len() / 2;
    let median = if pool.len() % 2 == 1 {
        pool[mid]
    } else {
        0.5 * (pool[mid - 1] + pool[mid])
    };

    median.round().clamp(0.0, max_r as f64) as f32
}

/// Splits non-overlapping Y-band strips into surface-local connected pill/card components
/// with analytically recovered bounding boxes and 4-corner radii.
pub fn extract_surface_pills(rects: &[Rectangle<i32, Logical>]) -> Vec<SurfacePill> {
    let n = rects.len();
    if n == 0 {
        return Vec::new();
    }

    let mut visited = vec![false; n];
    let mut stack = Vec::new();
    let mut pills = Vec::new();

    for start in 0..n {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        stack.clear();
        stack.push(start);

        let mut comp_rects = Vec::new();
        while let Some(idx) = stack.pop() {
            let r = rects[idx];
            comp_rects.push(r);
            for other in 0..n {
                if !visited[other] && rects_touch(r, rects[other]) {
                    visited[other] = true;
                    stack.push(other);
                }
            }
        }

        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut actual_area: i64 = 0;

        for r in &comp_rects {
            min_x = min(min_x, r.loc.x);
            min_y = min(min_y, r.loc.y);
            max_x = max(max_x, r.loc.x + r.size.w);
            max_y = max(max_y, r.loc.y + r.size.h);
            actual_area += (r.size.w as i64) * (r.size.h as i64);
        }

        let w = max_x - min_x;
        let h = max_y - min_y;
        if w <= 0 || h <= 0 {
            continue;
        }
        let max_r = min(w, h) / 2;

        let bounds = Rectangle::from_extremities((min_x, min_y), (max_x, max_y));
        let tl = estimate_corner_radius(&comp_rects, bounds, max_r, false, false);
        let tr = estimate_corner_radius(&comp_rects, bounds, max_r, true, false);
        let br = estimate_corner_radius(&comp_rects, bounds, max_r, true, true);
        let bl = estimate_corner_radius(&comp_rects, bounds, max_r, false, true);

        let bbox_area = (w as f64) * (h as f64);
        let corner_cut =
            (1.0 - std::f64::consts::FRAC_PI_4) * ((tl * tl + tr * tr + br * br + bl * bl) as f64);
        let expected_area = (bbox_area - corner_cut).max(1.0);
        let convex = (actual_area as f64) >= expected_area * 0.86;

        let corner_radius = CornerRadius {
            top_left: tl,
            top_right: tr,
            bottom_right: br,
            bottom_left: bl,
        }
        .fit_to(w as f32, h as f32);

        pills.push(SurfacePill {
            bounds,
            corner_radius,
            convex,
            rects: comp_rects,
        });
    }

    pills
}

/// Helper for fractionally transforming an i32 region while preserving adjacent rects.
///
/// Naively applying floating point transforms may cause adjacent rects to go misaligned due to
/// rounding differences. This struct helps apply the transforms in such a way as to preserve
/// alignment.
#[derive(Debug, Clone)]
pub struct TransformedRegion {
    /// Non-overlapping rects (usually in surface-local coordinates).
    pub rects: Arc<Vec<Rectangle<i32, Logical>>>,
    /// Pre-extracted connected pill/card components in surface-local coordinates.
    pub pills: Arc<Vec<SurfacePill>>,
    /// Scale to apply to each rect.
    pub scale: Scale<f64>,
    /// Translation to apply to each rect after scaling.
    pub offset: Point<f64, Logical>,
}

impl TransformedRegion {
    /// Returns an iterator over the top-left and bottom-right corners of transformed rects.
    pub fn iter(&self) -> impl Iterator<Item = (Point<f64, Logical>, Point<f64, Logical>)> + '_ {
        self.rects.iter().map(|r| {
            // Here we start in a happy i32 world where everything lines up, and rectangle loc +
            // size is exactly equal to the adjacent rectangle's loc.
            //
            // Unfortunately, we're about to descend to the floating point hell. And we *really*
            // want adjacent rects to remain adjacent no matter what. So we'll convert our rects to
            // their extremities (rather than loc and size), and operate on those. Coordinates from
            // adjacent rects will undergo exactly the same floating point operations, so when
            // they're ultimately rounded to physical pixels, they will remain adjacent.
            let r = r.to_f64();

            let mut a = r.loc;
            // f64 is enough to represent this i32 addition exactly.
            let mut b = r.loc + r.size.to_point();

            a = a.upscale(self.scale);
            b = b.upscale(self.scale);

            a += self.offset;
            b += self.offset;

            (a, b)
        })
    }

    /// Intersects damage with this subregion.
    pub fn filter_damage(
        &self,
        // Same coordinate space as self.iter().
        crop: Rectangle<f64, Logical>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        filtered: &mut Vec<Rectangle<i32, Physical>>,
    ) {
        let scale = dst.size.to_f64() / crop.size;

        let cs = crop.size.to_point();

        for (mut a, mut b) in self.iter() {
            // Convert to dst-relative.
            a -= crop.loc;
            b -= crop.loc;

            // Intersect with crop.
            let ia = Point::new(f64::max(a.x, 0.), f64::max(a.y, 0.));
            let ib = Point::new(f64::min(b.x, cs.x), f64::min(b.y, cs.y));
            if ib.x <= ia.x || ib.y <= ia.y {
                // No intersection.
                continue;
            }

            // Round extremities to physical pixels, ensuring that adjacent rectangles stay adjacent
            // at fractional scales.
            let ia = ia.to_physical_precise_round(scale);
            let ib = ib.to_physical_precise_round(scale);

            let r = Rectangle::from_extremities(ia, ib);

            // Intersect with each damage rect.
            for d in damage {
                if let Some(intersection) = r.intersection(*d) {
                    filtered.push(intersection);
                }
            }
        }
    }

    /// Iterates over cached pill/card components transformed into `self.iter()` coordinate space.
    pub fn iter_pills(&self) -> impl Iterator<Item = PillComponent<'_>> + '_ {
        let avg_scale = ((self.scale.x + self.scale.y) * 0.5) as f32;
        self.pills.iter().map(move |pill| {
            let r = pill.bounds.to_f64();
            let a = r.loc.upscale(self.scale) + self.offset;
            let b = (r.loc + r.size.to_point()).upscale(self.scale) + self.offset;
            let rect = Rectangle::from_extremities(a, b);
            let corner_radius = CornerRadius {
                top_left: pill.corner_radius.top_left * avg_scale,
                top_right: pill.corner_radius.top_right * avg_scale,
                bottom_right: pill.corner_radius.bottom_right * avg_scale,
                bottom_left: pill.corner_radius.bottom_left * avg_scale,
            }
            .fit_to(rect.size.w as f32, rect.size.h as f32);

            PillComponent {
                rect,
                corner_radius,
                convex: pill.convex,
                rects: &pill.rects,
            }
        })
    }

    /// Filters damage for a single pill component.
    pub fn filter_damage_for_pill(
        &self,
        pill: &PillComponent<'_>,
        crop: Rectangle<f64, Logical>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        filtered: &mut Vec<Rectangle<i32, Physical>>,
    ) {
        let scale = dst.size.to_f64() / crop.size;
        let cs = crop.size.to_point();

        if pill.convex {
            let a = pill.rect.loc - crop.loc;
            let b = pill.rect.loc + pill.rect.size.to_point() - crop.loc;
            let ia = Point::new(f64::max(a.x, 0.), f64::max(a.y, 0.));
            let ib = Point::new(f64::min(b.x, cs.x), f64::min(b.y, cs.y));
            if ib.x <= ia.x || ib.y <= ia.y {
                return;
            }
            let r = Rectangle::from_extremities(
                ia.to_physical_precise_round(scale),
                ib.to_physical_precise_round(scale),
            );
            for d in damage {
                if let Some(intersection) = r.intersection(*d) {
                    filtered.push(intersection);
                }
            }
        } else {
            for rect in pill.rects {
                let rf = rect.to_f64();
                let a = rf.loc.upscale(self.scale) + self.offset - crop.loc;
                let b = (rf.loc + rf.size.to_point()).upscale(self.scale) + self.offset - crop.loc;
                let ia = Point::new(f64::max(a.x, 0.), f64::max(a.y, 0.));
                let ib = Point::new(f64::min(b.x, cs.x), f64::min(b.y, cs.y));
                if ib.x <= ia.x || ib.y <= ia.y {
                    continue;
                }
                let r = Rectangle::from_extremities(
                    ia.to_physical_precise_round(scale),
                    ib.to_physical_precise_round(scale),
                );
                for d in damage {
                    if let Some(intersection) = r.intersection(*d) {
                        filtered.push(intersection);
                    }
                }
            }
        }
    }
}

pub fn region_to_non_overlapping_rects(
    region: &RegionAttributes,
    output: &mut Vec<Rectangle<i32, Logical>>,
) {
    let _span = tracy_client::span!("region_to_non_overlapping_rects");

    output.clear();

    // Collect all unique Y coordinates.
    let ys = BTreeSet::from_iter(
        region
            .rects
            .iter()
            .flat_map(|(_, r)| [r.loc.y, r.loc.y + r.size.h]),
    );

    let mut ys = ys.into_iter();
    let Some(mut lo) = ys.next() else {
        // The region was empty.
        return;
    };

    // Sorted list of non-overlapping [start, end) tuples.
    let mut spans = Vec::<(i32, i32)>::new();

    // Iterate over Y bands.
    for hi in ys {
        spans.clear();

        'region: for (kind, r) in &region.rects {
            // Skip rects that don't overlap with the Y band.
            if hi <= r.loc.y || r.loc.y + r.size.h <= lo {
                continue;
            }

            let mut x1 = r.loc.x;
            let mut x2 = r.loc.x + r.size.w;
            if x1 == x2 {
                // Empty rect.
                continue;
            }

            match *kind {
                RectangleKind::Add => {
                    // Iterate over existing spans backwards.
                    for i in (0..spans.len()).rev() {
                        let (start, end) = spans[i];

                        // New span is to the right.
                        if end < x1 {
                            spans.insert(i + 1, (x1, x2));
                            continue 'region;
                        }

                        // New span is to the left.
                        if x2 < start {
                            continue;
                        }

                        // New span overlaps this span; merge them.
                        spans.remove(i);
                        x1 = min(x1, start);
                        x2 = max(x2, end);
                    }

                    spans.insert(0, (x1, x2));
                }
                RectangleKind::Subtract => {
                    // Iterate over existing spans backwards.
                    for i in (0..spans.len()).rev() {
                        let (start, end) = spans[i];

                        // Subtract span is to the right.
                        if end <= x1 {
                            continue 'region;
                        }

                        // Subtract span is to the left.
                        if x2 <= start {
                            continue;
                        }

                        // Subtract span overlaps this span.
                        spans.remove(i);
                        if x2 < end {
                            spans.insert(i, (x2, end));
                        }
                        if start < x1 {
                            spans.insert(i, (start, x1));
                        }
                    }
                }
            }
        }

        for (x1, x2) in spans.drain(..) {
            output.push(Rectangle::from_extremities((x1, lo), (x2, hi)));
        }

        lo = hi;
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use insta::assert_snapshot;
    use proptest::prelude::*;
    use smithay::utils::{Logical, Point, Rectangle, Size};
    use smithay::wayland::compositor::{RectangleKind, RegionAttributes};

    use super::{extract_surface_pills, region_to_non_overlapping_rects};

    #[allow(clippy::type_complexity)]
    fn check(rects: &[(RectangleKind, (i32, i32, i32, i32))]) -> String {
        let region = RegionAttributes {
            rects: rects
                .iter()
                .map(|(kind, (x1, y1, x2, y2))| {
                    (*kind, Rectangle::from_extremities((*x1, *y1), (*x2, *y2)))
                })
                .collect(),
        };
        let mut output = Vec::new();
        region_to_non_overlapping_rects(&region, &mut output);
        let mut s = String::new();
        for r in &output {
            let x1 = r.loc.x;
            let y1 = r.loc.y;
            let x2 = x1 + r.size.w;
            let y2 = y1 + r.size.h;
            writeln!(s, "{x1:2} {y1:2} - {x2:2} {y2:2}").unwrap();
        }
        s
    }

    #[test]
    fn test_region_to_non_overlapping_rects() {
        use RectangleKind::*;

        // empty_region
        assert_snapshot!(check(&[]), @"");

        // single_rectangle
        assert_snapshot!(check(&[(Add, (0, 0, 10, 10))]), @" 0  0 - 10 10");

        // empty_rectangle
        assert_snapshot!(check(&[(Add, (0, 0, 0, 1))]), @"");
        assert_snapshot!(check(&[(Add, (0, 0, 1, 0))]), @"");

        // two_non_overlapping
        assert_snapshot!(
            check(&[(Add, (0, 0, 5, 10)), (Add, (7, 0, 12, 10))]),
            @"
        0  0 -  5 10
        7  0 - 12 10
        "
        );

        // two_overlapping
        assert_snapshot!(
            check(&[(Add, (0, 0, 10, 10)), (Add, (5, 5, 15, 15))]),
            @"
        0  0 - 10  5
        0  5 - 15 10
        5 10 - 15 15
        "
        );

        // subtraction
        assert_snapshot!(
            check(&[(Add, (0, 0, 20, 20)), (Subtract, (5, 5, 15, 15))]),
            @"
         0  0 - 20  5
         0  5 -  5 15
        15  5 - 20 15
         0 15 - 20 20
        "
        );

        // adjacent_rectangles
        assert_snapshot!(
            check(&[(Add, (0, 0, 10, 10)), (Add, (10, 0, 20, 10))]),
            @" 0  0 - 20 10"
        );
    }

    fn rasterize_rounded_box(
        ox: i32,
        oy: i32,
        w: i32,
        h: i32,
        radii: [i32; 4],
        qt_floor_bias: f64,
    ) -> Vec<Rectangle<i32, Logical>> {
        let [r_tl, r_tr, r_br, r_bl] = radii.map(|r| r as f64);
        let mut raw = Vec::new();
        for y in 0..h {
            let cy = y as f64 + 0.5;
            let lx = if cy < r_tl {
                let dy = r_tl - cy;
                (r_tl - (r_tl * r_tl - dy * dy).max(0.0).sqrt() + qt_floor_bias).floor() as i32
            } else if cy > h as f64 - r_bl {
                let dy = cy - (h as f64 - r_bl);
                (r_bl - (r_bl * r_bl - dy * dy).max(0.0).sqrt() + qt_floor_bias).floor() as i32
            } else {
                0
            };
            let rx = if cy < r_tr {
                let dy = r_tr - cy;
                w - (r_tr - (r_tr * r_tr - dy * dy).max(0.0).sqrt() + qt_floor_bias).floor() as i32
            } else if cy > h as f64 - r_br {
                let dy = cy - (h as f64 - r_br);
                w - (r_br - (r_br * r_br - dy * dy).max(0.0).sqrt() + qt_floor_bias).floor() as i32
            } else {
                w
            };
            if rx > lx {
                raw.push((
                    RectangleKind::Add,
                    Rectangle::from_extremities((ox + lx, oy + y), (ox + rx, oy + y + 1)),
                ));
            }
        }
        let region = RegionAttributes { rects: raw };
        let mut out = Vec::new();
        region_to_non_overlapping_rects(&region, &mut out);
        out
    }

    #[test]
    fn test_extract_surface_pills_corner_recovery() {
        // Sharp rectangle
        let sharp = rasterize_rounded_box(10, 20, 200, 100, [0, 0, 0, 0], 0.5);
        let pills = extract_surface_pills(&sharp);
        assert_eq!(pills.len(), 1);
        assert!(pills[0].convex);
        assert_eq!(
            pills[0].bounds,
            Rectangle::new(Point::from((10, 20)), Size::from((200, 100)))
        );
        assert_eq!(pills[0].corner_radius, niri_config::CornerRadius::from(0.0));

        // Pixman/Cairo pixel-center rounded cards & capsules (exact recovery)
        for (w, h, radii) in [
            (200, 200, [26, 26, 26, 26]),
            (440, 600, [18, 18, 18, 18]),
            (160, 32, [16, 16, 16, 16]),
            (300, 120, [20, 20, 0, 0]),
            (120, 30, [15, 4, 4, 15]),
        ] {
            let rects = rasterize_rounded_box(0, 0, w, h, radii, 0.5);
            let pills = extract_surface_pills(&rects);
            assert_eq!(pills.len(), 1);
            assert!(pills[0].convex);
            let cr = pills[0].corner_radius;
            let got = [cr.top_left, cr.top_right, cr.bottom_right, cr.bottom_left];
            for (g, expected) in got.iter().zip(radii.iter()) {
                assert!(
                    (*g - *expected as f32).abs() <= 1.0,
                    "pixman {w}x{h} expected {radii:?}, got {got:?}"
                );
            }
        }

        // Qt QRegion::Ellipse-style floored circles (within <= 1px instead of 5-7px underestimate)
        for (w, h, radii) in [
            (200, 200, [26, 26, 26, 26]),
            (340, 38, [19, 19, 19, 19]),
            (120, 30, [15, 4, 4, 15]),
        ] {
            let rects = rasterize_rounded_box(0, 0, w, h, radii, 0.0);
            let pills = extract_surface_pills(&rects);
            assert_eq!(pills.len(), 1);
            assert!(pills[0].convex);
            let cr = pills[0].corner_radius;
            let got = [cr.top_left, cr.top_right, cr.bottom_right, cr.bottom_left];
            for (g, expected) in got.iter().zip(radii.iter()) {
                assert!(
                    (*g - *expected as f32).abs() <= 1.0,
                    "qt {w}x{h} expected {radii:?}, got {got:?}"
                );
            }
        }

        // Multi-pill bar separates cleanly into independent components
        let mut bar_rects = rasterize_rounded_box(8, 4, 120, 32, [16, 16, 16, 16], 0.5);
        bar_rects.extend(rasterize_rounded_box(
            140,
            4,
            180,
            32,
            [16, 16, 16, 16],
            0.5,
        ));
        let pills = extract_surface_pills(&bar_rects);
        assert_eq!(pills.len(), 2);

        // Non-convex L-shaped region is flagged convex == false
        let l_region = RegionAttributes {
            rects: vec![
                (
                    RectangleKind::Add,
                    Rectangle::from_extremities((0, 0), (200, 32)),
                ),
                (
                    RectangleKind::Add,
                    Rectangle::from_extremities((0, 32), (40, 200)),
                ),
            ],
        };
        let mut l_rects = Vec::new();
        region_to_non_overlapping_rects(&l_region, &mut l_rects);
        let pills = extract_surface_pills(&l_rects);
        assert_eq!(pills.len(), 1);
        assert!(!pills[0].convex);
    }

    proptest! {
        #[test]
        fn non_overlapping_output(
            rects in proptest::collection::vec(
                (
                    prop_oneof![Just(RectangleKind::Add), Just(RectangleKind::Subtract)],
                    (0..20i32, 0..20i32, 0..20i32, 0..20i32),
                ),
                1..10,
            )
        ) {
            let region = RegionAttributes {
                rects: rects
                    .into_iter()
                    .map(|(kind, (x, y, w, h))| {
                        (kind, Rectangle::new(Point::new(x, y), Size::new(w, h)))
                    })
                    .collect(),
            };

            let mut output: Vec<Rectangle<i32, Logical>> = Vec::new();
            region_to_non_overlapping_rects(&region, &mut output);

            for i in 0..output.len() {
                prop_assert!(!output[i].is_empty());

                // Verify no pair of output rectangles overlaps.
                for j in (i + 1)..output.len() {
                    prop_assert!(
                        !output[i].overlaps(output[j]),
                        "rectangles overlap: {:?} and {:?}",
                        output[i],
                        output[j],
                    );
                }
            }
        }
    }
}
