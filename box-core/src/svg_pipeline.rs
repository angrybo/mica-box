//! SVG -> laser + inlay polygons.
//!
//! `usvg` parses the document, `lyon_geom` flattens every Bézier to a polyline
//! at a chord tolerance, and Clipper2 resolves the contours and applies the two
//! offsets this product needs:
//!
//! * **laser** — the cut path is offset **outward by `kerf / 2`**, so the beam's
//!   own half-width lands the finished hole on the drawn line.
//! * **inlay** — the 3D-printed insert is offset **inward by
//!   `inlay_clearance`**, so it press-fits the hole instead of jamming.
//!
//! `nominal` is what the user drew (kerf-free); it is the shape the 3D preview
//! cuts out of the panel. Laser and inlay paths are export products.
//!
//! Coordinate handling: usvg flattens in CSS px at 96 dpi, so every point is
//! scaled by 25.4/96 to millimetres, Y is flipped (SVG is down-positive, CAD is
//! up-positive), and the result is centred on its own bounding box so a feature
//! at `(u, v) = (0, 0)` lands mid-panel.
//!
//! Only **filled** paths are consumed: a laser cut needs a region, not a line.
//! Stroke-only SVGs are rejected with an explanatory error.

use std::collections::HashMap;

use clipper2_rust::{
    inflate_paths_d, union_subjects_d, EndType, FillRule, JoinType, PathsD, Point,
};
use usvg::tiny_skia_path::{PathSegment, Transform};
use usvg::{Node, Options, Tree};

pub type Point2D = [f64; 2];
pub type Polygon2D = Vec<Point2D>;

/// CSS px at 96 dpi -> millimetres.
const PX_TO_MM: f64 = 25.4 / 96.0;
/// Clipper works in fixed point; 4 decimals is 0.1 µm, far below kerf scale.
const CLIPPER_PRECISION: i32 = 4;

#[derive(Debug, Clone, Default)]
pub struct SvgProcessed {
    /// What was drawn, centred on the art bbox (millimetres).
    pub nominal: Vec<Polygon2D>,
    /// Nominal offset outward by `kerf / 2`.
    pub laser_cut_paths: Vec<Polygon2D>,
    /// Nominal offset inward by `inlay_clearance`.
    pub print_inlay_paths: Vec<Polygon2D>,
    /// `[min_x, min_y, max_x, max_y]` of `nominal`, after centring.
    pub bounds_mm: [f64; 4],
}

impl SvgProcessed {
    pub fn is_empty(&self) -> bool {
        self.nominal.is_empty()
    }

    pub fn width_mm(&self) -> f64 {
        self.bounds_mm[2] - self.bounds_mm[0]
    }

    pub fn height_mm(&self) -> f64 {
        self.bounds_mm[3] - self.bounds_mm[1]
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Flattens every filled path of an SVG into closed contours (millimetres,
/// CAD-oriented, not yet fill-resolved or offset).
pub fn parse_svg_to_polygons(svg_data: &str, tolerance_mm: f64) -> Result<Vec<Polygon2D>, String> {
    let tree = Tree::from_str(svg_data, &Options::default())
        .map_err(|err| format!("SVG parse error: {err}"))?;

    let tolerance = tolerance_mm.max(0.01) as f32;
    let mut grouped = Vec::new();
    collect(&tree.root(), tolerance, &mut grouped);

    let mut contours = Vec::new();
    for (paths, _) in grouped {
        contours.extend(paths);
    }

    if contours.is_empty() {
        return Err(
            "SVG has no filled paths — convert strokes to fills (Path ▸ Stroke to Path) first"
                .into(),
        );
    }
    Ok(contours)
}

/// Full pipeline: parse -> fill-rule resolve -> centre -> laser/inlay offsets.
pub fn process_svg(
    svg_data: &str,
    tolerance_mm: f64,
    kerf_mm: f64,
    inlay_clearance_mm: f64,
) -> Result<SvgProcessed, String> {
    let tree = Tree::from_str(svg_data, &Options::default())
        .map_err(|err| format!("SVG parse error: {err}"))?;

    let tolerance = tolerance_mm.max(0.01) as f32;
    let mut grouped = Vec::new();
    collect(&tree.root(), tolerance, &mut grouped);

    if grouped.is_empty() {
        return Err(
            "SVG has no filled paths — convert strokes to fills (Path ▸ Stroke to Path) first"
                .into(),
        );
    }

    // Each path is resolved with its own fill rule (a `fill-rule="evenodd"`
    // glyph and a `nonzero` logo can live in the same document).
    let mut merged: PathsD = PathsD::new();
    for (contours, rule) in &grouped {
        let paths = to_paths(contours);
        if paths.is_empty() {
            continue;
        }
        merged.extend(union_subjects_d(&paths, *rule, CLIPPER_PRECISION));
    }

    // Then everything is unioned under nonzero so overlapping paths merge and
    // reversed holes punch through.
    let mut resolved = union_subjects_d(&merged, FillRule::NonZero, CLIPPER_PRECISION);
    if resolved.is_empty() {
        return Err("SVG resolved to an empty shape".into());
    }

    // Centre on the art bbox: a feature at (u, v) = (0, 0) lands mid-panel.
    let (min, max) = bounds(&resolved);
    let cx = (min[0] + max[0]) * 0.5;
    let cy = (min[1] + max[1]) * 0.5;
    for path in &mut resolved {
        for point in path.iter_mut() {
            point.x -= cx;
            point.y -= cy;
        }
    }

    let half_w = (max[0] - min[0]) * 0.5;
    let half_h = (max[1] - min[1]) * 0.5;

    // Sharp corners for the beam; rounded corners for a printed part.
    let laser = inflate_paths_d(
        &resolved,
        kerf_mm.max(0.0) * 0.5,
        JoinType::Miter,
        EndType::Polygon,
        2.0,
        CLIPPER_PRECISION,
        0.01,
    );
    let inlay = inflate_paths_d(
        &resolved,
        -inlay_clearance_mm.abs(),
        JoinType::Round,
        EndType::Polygon,
        2.0,
        CLIPPER_PRECISION,
        0.01,
    );

    Ok(SvgProcessed {
        nominal: to_polygons(&resolved),
        laser_cut_paths: to_polygons(&laser),
        print_inlay_paths: to_polygons(&inlay),
        bounds_mm: [-half_w, -half_h, half_w, half_h],
    })
}

/// Reads and processes a file.
pub fn process_svg_file(
    path: &str,
    tolerance_mm: f64,
    kerf_mm: f64,
    inlay_clearance_mm: f64,
) -> Result<SvgProcessed, String> {
    let data = std::fs::read_to_string(path).map_err(|err| format!("cannot read {path}: {err}"))?;
    process_svg(&data, tolerance_mm, kerf_mm, inlay_clearance_mm)
}

// ---------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SvgKey {
    pub path: String,
    pub tolerance: u64,
    pub kerf: u64,
    pub clearance: u64,
}

/// Memoises parsed SVG by `(path, tolerance, kerf, clearance)`. Errors are
/// cached too, so a broken file is reported once instead of every frame.
#[derive(Default)]
pub struct SvgCache {
    entries: HashMap<SvgKey, Result<SvgProcessed, String>>,
}

impl SvgCache {
    pub fn load(
        &mut self,
        path: &str,
        tolerance_mm: f64,
        kerf_mm: f64,
        inlay_clearance_mm: f64,
    ) -> Result<&SvgProcessed, String> {
        let key = SvgKey {
            path: path.to_owned(),
            tolerance: tolerance_mm.to_bits(),
            kerf: kerf_mm.to_bits(),
            clearance: inlay_clearance_mm.to_bits(),
        };

        if !self.entries.contains_key(&key) {
            let result = process_svg_file(path, tolerance_mm, kerf_mm, inlay_clearance_mm);
            self.entries.insert(key.clone(), result);
        }

        match self.entries.get(&key).expect("just inserted") {
            Ok(processed) => Ok(processed),
            Err(err) => Err(err.clone()),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// Walks the tree, keeping the SVG fill rule for each path.
fn collect(group: &usvg::Group, tolerance: f32, out: &mut Vec<(Vec<Polygon2D>, FillRule)>) {
    for node in group.children() {
        match node {
            Node::Group(inner) => collect(inner, tolerance, out),
            Node::Path(path) => {
                let Some(fill) = path.fill() else { continue };
                let mut contours = Vec::new();
                flatten(path, tolerance, &mut contours);
                if contours.is_empty() {
                    continue;
                }
                let rule = match fill.rule() {
                    usvg::FillRule::NonZero => FillRule::NonZero,
                    usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                };
                out.push((contours, rule));
            }
            _ => {}
        }
    }
}

fn flatten(path: &usvg::Path, tolerance: f32, out: &mut Vec<Polygon2D>) {
    let transform = path.abs_transform();
    let mut current: Polygon2D = Vec::new();

    for segment in path.data().segments() {
        match segment {
            PathSegment::MoveTo(point) => {
                flush_contour(out, &mut current);
                current.push(map_point(point, &transform));
            }
            PathSegment::LineTo(point) => {
                current.push(map_point(point, &transform));
            }
            PathSegment::QuadTo(ctrl, to) => {
                let from = current
                    .last()
                    .copied()
                    .unwrap_or_else(|| map_point(to, &transform));
                let quad = lyon_geom::QuadraticBezierSegment {
                    from: lyon_point(from),
                    ctrl: lyon_point(map_point(ctrl, &transform)),
                    to: lyon_point(map_point(to, &transform)),
                };
                let mut first = true;
                for point in quad.flattened(tolerance) {
                    if first {
                        first = false;
                        continue;
                    }
                    current.push([point.x as f64, point.y as f64]);
                }
            }
            PathSegment::CubicTo(ctrl1, ctrl2, to) => {
                let from = current
                    .last()
                    .copied()
                    .unwrap_or_else(|| map_point(to, &transform));
                let cubic = lyon_geom::CubicBezierSegment {
                    from: lyon_point(from),
                    ctrl1: lyon_point(map_point(ctrl1, &transform)),
                    ctrl2: lyon_point(map_point(ctrl2, &transform)),
                    to: lyon_point(map_point(to, &transform)),
                };
                let mut first = true;
                for point in cubic.flattened(tolerance) {
                    if first {
                        first = false;
                        continue;
                    }
                    current.push([point.x as f64, point.y as f64]);
                }
            }
            PathSegment::Close => flush_contour(out, &mut current),
        }
    }

    flush_contour(out, &mut current);
}

fn lyon_point(p: Point2D) -> lyon_geom::Point<f32> {
    lyon_geom::Point::new(p[0] as f32, p[1] as f32)
}

fn flush_contour(out: &mut Vec<Polygon2D>, current: &mut Polygon2D) {
    if current.len() >= 3 {
        // Close explicitly so exported paths read cleanly.
        let first = current[0];
        let last = *current.last().expect("non-empty");
        if (first[0] - last[0]).abs() > 1e-6 || (first[1] - last[1]).abs() > 1e-6 {
            current.push(first);
        }
        out.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

/// px -> mm, and SVG's y-down to CAD's y-up.
fn map_point(point: usvg::tiny_skia_path::Point, transform: &Transform) -> Point2D {
    let mut out = point;
    transform.map_point(&mut out);
    [out.x as f64 * PX_TO_MM, -(out.y as f64) * PX_TO_MM]
}

fn to_paths(contours: &[Polygon2D]) -> PathsD {
    contours
        .iter()
        .filter(|contour| contour.len() >= 3)
        .map(|contour| {
            contour
                .iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn to_polygons(paths: &PathsD) -> Vec<Polygon2D> {
    paths
        .iter()
        .filter(|path| path.len() >= 3)
        .map(|path| path.iter().map(|p| [p.x, p.y]).collect())
        .collect()
}

fn bounds(paths: &PathsD) -> (Point2D, Point2D) {
    let mut min = [f64::MAX, f64::MAX];
    let mut max = [f64::MIN, f64::MIN];
    for path in paths {
        for point in path {
            min[0] = min[0].min(point.x);
            min[1] = min[1].min(point.y);
            max[0] = max[0].max(point.x);
            max[1] = max[1].max(point.y);
        }
    }
    (min, max)
}

/// Shoelace area of a contour list (holes come out negative).
pub fn signed_area(polygons: &[Polygon2D]) -> f64 {
    polygons
        .iter()
        .map(|contour| {
            let mut sum = 0.0;
            for i in 0..contour.len() {
                let a = contour[i];
                let b = contour[(i + 1) % contour.len()];
                sum += a[0] * b[1] - b[0] * a[1];
            }
            sum * 0.5
        })
        .sum()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE_MM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
        <rect x="0" y="0" width="100" height="100" fill="#000"/>
    </svg>"##;

    const SQUARE_WITH_HOLE_MM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
        <path fill="#000" fill-rule="evenodd" d="M0 0 H100 V100 H0 Z M30 30 V70 H70 V30 Z"/>
    </svg>"##;

    const CURVE_MM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
        <circle cx="50" cy="50" r="40" fill="#000"/>
    </svg>"##;

    #[test]
    fn millimetre_units_are_honoured() {
        let processed = process_svg(SQUARE_MM, 0.05, 0.15, 0.2).unwrap();
        assert_eq!(processed.nominal.len(), 1);
        assert!(
            (processed.width_mm() - 100.0).abs() < 0.5,
            "width was {}",
            processed.width_mm()
        );
        assert!((processed.height_mm() - 100.0).abs() < 0.5);
        // Centred on the art bbox: a 100 mm square spans -50..+50.
        assert!(
            (processed.bounds_mm[0] + 50.0).abs() < 0.5,
            "min x was {}",
            processed.bounds_mm[0]
        );
        assert!((processed.bounds_mm[3] - 50.0).abs() < 0.5);
    }

    #[test]
    fn kerf_grows_the_hole_and_clearance_shrinks_the_inlay() {
        let processed = process_svg(SQUARE_MM, 0.05, 0.20, 0.30).unwrap();

        let nominal = signed_area(&processed.nominal).abs();
        let laser = signed_area(&processed.laser_cut_paths).abs();
        let inlay = signed_area(&processed.print_inlay_paths).abs();

        assert!(laser > nominal, "laser {laser} should exceed {nominal}");
        assert!(inlay < nominal, "inlay {inlay} should be under {nominal}");
        // Offset area = perimeter x delta: 400 mm x 0.1 mm = 40 mm^2.
        assert!(
            (laser - nominal - 40.0).abs() < 2.0,
            "laser delta {}",
            laser - nominal
        );
        // -0.3 mm all round: 400 x 0.3 = 120 mm^2.
        assert!(
            (nominal - inlay - 120.0).abs() < 8.0,
            "inlay delta {}",
            nominal - inlay
        );
    }

    #[test]
    fn even_odd_holes_survive() {
        let processed = process_svg(SQUARE_WITH_HOLE_MM, 0.05, 0.15, 0.2).unwrap();
        let area = signed_area(&processed.nominal).abs();
        // 100x100 minus 40x40 = 8400 mm^2.
        assert!((area - 8400.0).abs() < 20.0, "area was {area}");
    }

    #[test]
    fn curves_are_flattened_close_to_the_true_area() {
        let processed = process_svg(CURVE_MM, 0.02, 0.15, 0.2).unwrap();
        let area = signed_area(&processed.nominal).abs();
        let expected = std::f64::consts::PI * 40.0 * 40.0;
        assert!(
            (area - expected).abs() / expected < 0.02,
            "circle area {area} vs {expected}"
        );
        assert!(processed.nominal[0].len() > 32);
    }

    #[test]
    fn sample_svg_parses_and_has_a_hole() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/star_inlay.svg");
        let data = std::fs::read_to_string(path).expect("sample svg should exist");
        let processed = process_svg(&data, 0.05, 0.15, 0.2).unwrap();

        assert_eq!(processed.nominal.len(), 2, "expected outline + hole");
        let area = signed_area(&processed.nominal).abs();
        assert!(area > 300.0 && area < 3000.0, "star area {area}");
        assert!(processed.width_mm() > 70.0 && processed.width_mm() < 85.0);
    }

    #[test]
    fn stroke_only_svg_is_rejected_with_advice() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50">
            <path d="M10 10 H40 V40 H10 Z" fill="none" stroke="#f00" stroke-width="1"/>
        </svg>"##;
        let err = process_svg(svg, 0.05, 0.15, 0.2).unwrap_err();
        assert!(err.contains("Stroke to Path"), "unexpected error: {err}");
    }
}
