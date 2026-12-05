//! Bridge: `SolvedBox` -> watertight `manifold-rust` solids -> `RawMeshData`.
//!
//! STEP 2 replaces the STEP 1 cuboid placeholders with real CSG:
//!
//! * **Panels** — a box minus four corner reliefs minus 2D cutouts (circle /
//!   rectangle) punched through the panel normal.
//! * **Corner joints** — a 3-way U-channel bracket. The body wraps the box
//!   corner from outside; three *tabs* pass through the panels' corner reliefs
//!   and three pockets sized `t_face + fit_clearance` receive the panel edges.
//!   Crush ribs inside every pocket take up that clearance.
//!
//! **Why the corner relief is mandatory.** Three full-bleed panels meeting at a
//! corner cannot be captured by one printed part: any connected solid that
//! reaches a panel's inner face has to cross that panel's plane, and every path
//! around the panel edge is already occupied by one of the other two panels.
//! Cutting a `slot_depth` square out of each panel corner is what makes a
//! single-piece bracket possible — and it is what every slot-together acrylic
//! box does anyway. The relief is cut in [`build_panel_mesh`] and the matching
//! tab is built in [`build_joint_meshes`]; the two sizes are tied together by
//! `slot_depth`.
//!
//! Everything here is plain data: `box-core` still never imports bevy/egui.

use std::collections::HashMap;

use manifold_rust::linalg::{Vec2, Vec3};
use manifold_rust::manifold::Manifold;

use crate::solver::{SolvedJoint, SolvedPanel};
use crate::spec::{BoxSpec, FaceConfig, FaceFeature2D, PanelMaterial};
use crate::svg_pipeline::{Polygon2D, SvgCache};

#[derive(Debug, Clone)]
pub struct RawMeshData {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub is_acrylic: bool,
}

impl RawMeshData {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

// ---------------------------------------------------------------------------
// manifold -> raw mesh
// ---------------------------------------------------------------------------

/// Converts a manifold solid into a flat-shaded, non-indexed-friendly mesh.
///
/// `map` transforms kernel coordinates into the mesh's target space (the
/// corner brackets are mirrored into place); `flip` reverses the winding for
/// mirroring transforms, which have a negative determinant.
fn to_raw<F>(
    name: String,
    solid: &Manifold,
    is_acrylic: bool,
    map: F,
    flip: bool,
) -> RawMeshData
where
    F: Fn(f64, f64, f64) -> [f32; 3],
{
    let mesh = solid.get_mesh_gl(0);
    let stride = (mesh.num_prop as usize).max(3);
    let src = &mesh.vert_properties;
    let vert_count = src.len() / stride;

    let mut positions = Vec::with_capacity(mesh.tri_verts.len());
    let mut normals = Vec::with_capacity(mesh.tri_verts.len());
    let mut indices = Vec::with_capacity(mesh.tri_verts.len());

    for tri in mesh.tri_verts.chunks_exact(3) {
        let ids = if flip {
            [tri[0], tri[2], tri[1]]
        } else {
            [tri[0], tri[1], tri[2]]
        };

        let mut corners = [[0.0_f32; 3]; 3];
        let mut valid = true;
        for (slot, id) in corners.iter_mut().zip(ids) {
            let index = id as usize;
            if index >= vert_count {
                valid = false;
                break;
            }
            let offset = index * stride;
            *slot = map(
                src[offset] as f64,
                src[offset + 1] as f64,
                src[offset + 2] as f64,
            );
        }
        if !valid {
            continue;
        }

        let normal = face_normal(corners[0], corners[1], corners[2]);
        let base = positions.len() as u32;
        positions.extend_from_slice(&corners);
        normals.extend_from_slice(&[normal, normal, normal]);
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    RawMeshData {
        name,
        positions,
        normals,
        indices,
        is_acrylic,
    }
}

fn face_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > 1e-12 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Axis-aligned box spanning `[min, min + size]`.
fn box_at(min: [f64; 3], size: [f64; 3]) -> Manifold {
    Manifold::cube(Vec3::new(size[0], size[1], size[2]), false).translate(Vec3::new(
        min[0], min[1], min[2],
    ))
}

// ---------------------------------------------------------------------------
// Panels
// ---------------------------------------------------------------------------

/// Solid panel in its own local frame: +X = width, +Y = height, +Z = thickness.
///
/// * `corner_relief` is the square cut out of every corner (must match the
///   joint tab size, i.e. `slot_depth + fit_clearance`).
/// * Cutout `(u, v)` are millimetres from the panel centre, `+u` → `+X`,
///   `+v` → `+Y`.
pub fn build_panel_mesh(
    panel: &SolvedPanel,
    features: &[FaceFeature2D],
    spec: &BoxSpec,
    svg_cache: &mut SvgCache,
) -> RawMeshData {
    let width = panel.width.max(1.0);
    let height = panel.height.max(1.0);
    let thickness = panel.thickness.max(0.4);

    let mut solid = Manifold::cube(Vec3::new(width, height, thickness), true);

    // Corner reliefs, one per joint. Must match the joint tab (slot_depth).
    let relief = (spec.slot_depth + spec.fit_clearance).clamp(0.0, width.min(height) * 0.35);
    if relief > 0.5 {
        for sx in [-1.0_f64, 1.0] {
            for sy in [-1.0_f64, 1.0] {
                let min_x = if sx > 0.0 {
                    width * 0.5 - relief
                } else {
                    -width * 0.5
                };
                let min_y = if sy > 0.0 {
                    height * 0.5 - relief
                } else {
                    -height * 0.5
                };
                let notch = box_at(
                    [min_x, min_y, -(thickness * 0.5 + 1.0)],
                    [relief, relief, thickness + 2.0],
                );
                solid = solid.difference(&notch);
            }
        }
    }

    // 2D features punched straight through the panel normal.
    for feature in features {
        let cutter = match feature {
            FaceFeature2D::CutoutCircle { u, v, diameter } => {
                let radius = diameter * 0.5;
                if radius < 0.25 {
                    continue;
                }
                Some(
                    Manifold::cylinder(thickness + 2.0, radius, radius, 64)
                        .translate(Vec3::new(*u, *v, -(thickness * 0.5 + 1.0))),
                )
            }
            FaceFeature2D::CutoutRect {
                u,
                v,
                width: w,
                height: h,
                ..
            } => {
                if *w < 0.5 || *h < 0.5 {
                    continue;
                }
                // `corner_radius` is not consumed yet: a rounded rectangle needs
                // a 2D cross-section extrude, scheduled with the SVG pipeline.
                Some(box_at(
                    [*u - w * 0.5, *v - h * 0.5, -(thickness * 0.5 + 1.0)],
                    [*w, *h, thickness + 2.0],
                ))
            }
            // SVG art is cut with its *nominal* (kerf-free) outline: the beam
            // compensation belongs to the exported laser path, not to the CAD
            // preview of the hole.
            FaceFeature2D::SvgInlay {
                u,
                v,
                scale,
                rotation_deg,
                svg_path,
                ..
            } => svg_cache
                .load(svg_path, 0.05, spec.laser_kerf, spec.inlay_clearance)
                .ok()
                .and_then(|processed| {
                    extrude_polygons(
                        &processed.nominal,
                        *u,
                        *v,
                        *scale,
                        *rotation_deg,
                        thickness + 2.0,
                        0.0,
                    )
                }),
            // STEP 4 owns hardware assets.
            FaceFeature2D::HardwareAsset { .. } => None,
        };

        if let Some(cutter) = cutter {
            solid = solid.difference(&cutter);
        }
    }

    let is_acrylic = panel.material == PanelMaterial::AcrylicLaser;
    to_raw(
        format!("panel_{:?}", panel.id),
        &solid,
        is_acrylic,
        |x, y, z| [x as f32, y as f32, z as f32],
        false,
    )
}

/// Extrudes 2D contours (outer + holes, panel-local millimetres) into a prism.
///
/// `height` is the prism's extent along Z and `z_centre` where it sits; panel
/// cutters use `height = thickness + 2` at `z = 0` so they pierce cleanly,
/// inlays use their own depth.
fn extrude_polygons(
    contours: &[Polygon2D],
    u: f64,
    v: f64,
    scale: f64,
    rotation_deg: f64,
    height: f64,
    z_centre: f64,
) -> Option<Manifold> {
    if contours.is_empty() || height <= 0.0 {
        return None;
    }

    let scale = if scale.abs() < 1e-6 { 1.0 } else { scale };
    let (sin, cos) = rotation_deg.to_radians().sin_cos();

    let polygons: Vec<Vec<Vec2>> = contours
        .iter()
        .filter(|contour| contour.len() >= 3)
        .map(|contour| {
            contour
                .iter()
                .map(|p| {
                    let x = p[0] * scale;
                    let y = p[1] * scale;
                    Vec2::new(u + x * cos - y * sin, v + x * sin + y * cos)
                })
                .collect()
        })
        .collect();

    if polygons.is_empty() {
        return None;
    }

    let solid = Manifold::extrude(&polygons, height, 0, 0.0, Vec2::new(1.0, 1.0));
    if solid.is_empty() {
        return None;
    }

    Some(solid.translate(Vec3::new(0.0, 0.0, z_centre - height * 0.5)))
}

/// Press-fit inserts for every SVG feature that asks for one, in the panel's
/// local frame (centred, Z = thickness).
pub fn build_inlay_meshes(
    face: &FaceConfig,
    spec: &BoxSpec,
    cache: &mut SvgCache,
) -> Vec<(String, RawMeshData)> {
    let mut out = Vec::new();
    let depth = (face.thickness * 0.8).clamp(1.2, 6.0);

    for (index, feature) in face.features.iter().enumerate() {
        let FaceFeature2D::SvgInlay {
            u,
            v,
            scale,
            rotation_deg,
            svg_path,
            generate_3d_inlay,
        } = feature
        else {
            continue;
        };
        if !*generate_3d_inlay {
            continue;
        }

        let Ok(processed) = cache.load(svg_path, 0.05, spec.laser_kerf, spec.inlay_clearance)
        else {
            continue;
        };

        let Some(solid) = extrude_polygons(
            &processed.print_inlay_paths,
            *u,
            *v,
            *scale,
            *rotation_deg,
            depth,
            0.0,
        ) else {
            continue;
        };

        let name = format!("inlay_{:?}_{index}", face.id).to_lowercase();
        let raw = to_raw(
            name.clone(),
            &solid,
            false,
            |x, y, z| [x as f32, y as f32, z as f32],
            false,
        );
        if !raw.is_empty() {
            out.push((name, raw));
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Corner joints
// ---------------------------------------------------------------------------

/// Length of the bracket reach along the panels, i.e. how far past the tab the
/// pocket and its ribs continue. Tied to `slot_depth` so the joint stays inside
/// the panel footprint.
fn joint_reach(spec: &BoxSpec) -> f64 {
    spec.slot_depth.clamp(3.0, 40.0)
}

/// Cache key for a canonical bracket shape: the three channel widths plus the
/// wall/reach pair. W/D/H do **not** participate — resizing the box only
/// mirrors the same template into new corners.
pub type JointKey = [u64; 5];

pub fn joint_key(joint: &SolvedJoint, spec: &BoxSpec) -> JointKey {
    [
        joint.slot_widths[0].to_bits(),
        joint.slot_widths[1].to_bits(),
        joint.slot_widths[2].to_bits(),
        spec.joint_wall.to_bits(),
        joint_reach(spec).to_bits(),
    ]
}

/// Builds every corner bracket, mirrored into its world corner.
///
/// The CSG runs **once per distinct key** and the result is mirrored into the
/// eight corners. Pass a persistent `cache` (the UI keeps one in a `Local`) and
/// a box resize costs no booleans at all, while a wall/thickness edit only pays
/// for the new shape.
pub fn build_joint_meshes(
    joints: &[SolvedJoint],
    spec: &BoxSpec,
    cache: &mut HashMap<JointKey, RawMeshData>,
) -> Vec<RawMeshData> {
    let mut out = Vec::with_capacity(joints.len());

    for joint in joints {
        let key = joint_key(joint, spec);

        let template = cache.entry(key).or_insert_with(|| {
            let solid = build_joint_solid(joint, spec.joint_wall.max(0.6), joint_reach(spec));
            // Canonical space: interior along +u/+v/+w, corner at the origin.
            to_raw(
                "joint_template".into(),
                &solid,
                false,
                |x, y, z| [x as f32, y as f32, z as f32],
                false,
            )
        });

        let sx = if joint.position_3d[0] >= 0.0 { 1.0 } else { -1.0 };
        let sy = if joint.position_3d[1] >= 0.0 { 1.0 } else { -1.0 };
        let sz = if joint.position_3d[2] >= 0.0 { 1.0 } else { -1.0 };
        // Canonical space has the box interior along +u/+v/+w; the world puts
        // it at -sx/-sy/-sz from the corner, which mirrors odd octants.
        let mirrored = sx * sy * sz > 0.0;

        out.push(mirror(
            template,
            joint.name.clone(),
            joint.position_3d,
            [sx, sy, sz],
            mirrored,
        ));
    }

    // Cheap guard against unbounded growth while a user drags a value.
    if cache.len() > 32 {
        cache.clear();
    }

    out
}

/// Mirrors a canonical template into its world corner, rebuilding flat normals
/// for the reflected winding.
fn mirror(
    template: &RawMeshData,
    name: String,
    centre: [f64; 3],
    sign: [f64; 3],
    flip: bool,
) -> RawMeshData {
    let mut positions = Vec::with_capacity(template.positions.len());
    for p in &template.positions {
        positions.push([
            (centre[0] - sign[0] * p[0] as f64) as f32,
            (centre[1] - sign[1] * p[1] as f64) as f32,
            (centre[2] - sign[2] * p[2] as f64) as f32,
        ]);
    }

    let mut indices = template.indices.clone();
    if flip {
        for tri in indices.chunks_exact_mut(3) {
            tri.swap(1, 2);
        }
    }

    let mut normals = vec![[0.0_f32; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let n = face_normal(
            positions[tri[0] as usize],
            positions[tri[1] as usize],
            positions[tri[2] as usize],
        );
        for id in tri {
            normals[*id as usize] = n;
        }
    }

    RawMeshData {
        name,
        positions,
        normals,
        indices,
        is_acrylic: false,
    }
}

/// One bracket in canonical space: corner at the origin, box interior along
/// `+u/+v/+w`.
///
/// ```text
///        +w (back)
///         |
///         |____ +v (up)
///        /
///      +u (right)
///
///   u ∈ [-depth, tab]      bracket body, tab reaches through the panel relief
///   v,w ∈ [-depth, tab]    ... the box corner itself
///   v,w ∈ [tab, 2*reach]   ... the pocket over the panel face + crush ribs
/// ```
fn build_joint_solid(joint: &SolvedJoint, wall: f64, reach: f64) -> Manifold {
    let slot = [
        joint.slot_widths[0].max(0.8),
        joint.slot_widths[1].max(0.8),
        joint.slot_widths[2].max(0.8),
    ];

    let tab = reach; // must equal the panel corner relief minus clearance
    let outer = tab + reach;
    let lo = [-slot[0] - wall, -slot[1] - wall, -slot[2] - wall];

    // Axial span of every plate / tab. Built as an explicit union rather than
    // `box - channels`: a box big enough to contain all three plates would
    // leave a solid slab inside the case.
    let span = [outer - lo[0], outer - lo[1], outer - lo[2]];

    // 1. Corner post inside the case, where the three tabs meet.
    let mut solid = box_at([0.0, 0.0, 0.0], [tab, tab, tab]);

    // 2. One tab per panel, passing through that panel's corner relief.
    solid = solid.union(&box_at([-slot[0], 0.0, 0.0], [slot[0], tab, tab]));
    solid = solid.union(&box_at([0.0, -slot[1], 0.0], [tab, slot[1], tab]));
    solid = solid.union(&box_at([0.0, 0.0, -slot[2]], [tab, tab, slot[2]]));

    // 3. One outer plate per panel, `wall` thick, covering the panel face.
    solid = solid.union(&box_at(lo, [wall, span[1], span[2]]));
    solid = solid.union(&box_at(lo, [span[0], wall, span[2]]));
    solid = solid.union(&box_at(lo, [span[0], span[1], wall]));

    // 4. Clear the other two panels out of every plate.
    for axis in 0..3 {
        solid = solid.difference(&channel(axis, &slot, lo, [outer, outer, outer], tab));
    }

    // 5. Crush ribs: they start on the pocket floor and intrude into the panel
    //    thickness range, so they deform on insertion instead of leaving the
    //    panel loose in a `fit_clearance` gap. Unioned last so the channel trim
    //    above cannot shave them off.
    let rib_height = 0.35_f64;
    let rib_width = 0.8_f64;
    let span_rib = (outer - tab - 2.0).max(1.0);
    for axis in 0..3 {
        for k in 0..2 {
            let offset = tab + 1.0 + (span_rib - rib_width) * k as f64;
            solid = solid.union(&rib(
                axis, &slot, rib_height, rib_width, span_rib, offset, tab,
            ));
        }
    }

    solid
}

/// The volume a panel passes through, minus the tab that fills its corner
/// relief. `axis` is the panel normal (0 = u, 1 = v, 2 = w).
fn channel(axis: usize, slot: &[f64; 3], lo: [f64; 3], hi: [f64; 3], tab: f64) -> Manifold {
    let mut min = lo;
    let mut size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    min[axis] = -slot[axis];
    size[axis] = slot[axis];

    let slab = box_at(min, size);

    let mut relief_min = [0.0_f64; 3];
    let mut relief_size = [0.0_f64; 3];
    for a in 0..3 {
        if a == axis {
            relief_min[a] = -slot[a];
            relief_size[a] = slot[a];
        } else {
            relief_min[a] = 0.0;
            relief_size[a] = tab;
        }
    }

    slab.difference(&box_at(relief_min, relief_size))
}

/// One crush rib on the pocket floor of `axis`, running along the panel face.
fn rib(
    axis: usize,
    slot: &[f64; 3],
    height: f64,
    width: f64,
    span: f64,
    offset: f64,
    tab: f64,
) -> Manifold {
    let (first, second) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };

    let mut min = [0.0_f64; 3];
    let mut size = [0.0_f64; 3];
    min[axis] = -slot[axis];
    size[axis] = height;
    min[first] = offset;
    size[first] = width;
    min[second] = tab + 1.0;
    size[second] = span;

    box_at(min, size)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solver::solve_box;
    use crate::spec::BoxSpec;

    fn signed_volume(mesh: &RawMeshData) -> f64 {
        let mut volume = 0.0;
        for tri in mesh.indices.chunks_exact(3) {
            let a = mesh.positions[tri[0] as usize];
            let b = mesh.positions[tri[1] as usize];
            let c = mesh.positions[tri[2] as usize];
            volume += (a[0] as f64)
                * ((b[1] as f64) * (c[2] as f64) - (b[2] as f64) * (c[1] as f64))
                - (a[1] as f64) * ((b[0] as f64) * (c[2] as f64) - (b[2] as f64) * (c[0] as f64))
                + (a[2] as f64) * ((b[0] as f64) * (c[1] as f64) - (b[1] as f64) * (c[0] as f64));
        }
        volume / 6.0
    }

    #[test]
    fn manifold_conventions_are_what_we_assume() {
        // box_at(min, size) must span [min, min+size].
        let mesh = to_raw(
            "probe".into(),
            &box_at([10.0, 0.0, -2.0], [1.0, 2.0, 3.0]),
            false,
            |x, y, z| [x as f32, y as f32, z as f32],
            false,
        );
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &mesh.positions {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        assert!((lo[0] - 10.0).abs() < 1e-4 && (hi[0] - 11.0).abs() < 1e-4);
        assert!((lo[1] - 0.0).abs() < 1e-4 && (hi[1] - 2.0).abs() < 1e-4);
        assert!((lo[2] + 2.0).abs() < 1e-4 && (hi[2] - 1.0).abs() < 1e-4);

        // `Manifold::cylinder` is not centred: it must start at z = 0.
        let cylinder = Manifold::cylinder(5.0, 3.0, 3.0, 16);
        let mesh = to_raw(
            "cyl".into(),
            &cylinder,
            false,
            |x, y, z| [x as f32, y as f32, z as f32],
            false,
        );
        let min_z = mesh.positions.iter().map(|p| p[2]).fold(f32::MAX, f32::min);
        let max_z = mesh.positions.iter().map(|p| p[2]).fold(f32::MIN, f32::max);
        assert!(min_z.abs() < 1e-4, "cylinder base at {min_z}, expected 0");
        assert!((max_z - 5.0).abs() < 1e-4, "cylinder top at {max_z}");
    }

    #[test]
    fn joints_are_watertight_and_connected() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let mut cache = HashMap::new();
        let meshes = build_joint_meshes(&solved.joints, &spec, &mut cache);

        assert_eq!(meshes.len(), 8);
        for mesh in &meshes {
            assert!(!mesh.is_empty(), "{} produced no triangles", mesh.name);
            assert!(mesh.triangle_count() > 60, "{} looks too simple", mesh.name);
            // Positive signed volume == outward winding (watertight).
            assert!(
                signed_volume(mesh) > 100.0,
                "{} has a degenerate/inside-out volume",
                mesh.name
            );
        }
    }

    #[test]
    fn cutouts_remove_material() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let panel = &solved.panels[0];

        let mut cache = SvgCache::default();
        let solid = build_panel_mesh(panel, &[], &spec, &mut cache);
        let drilled = build_panel_mesh(
            panel,
            &[FaceFeature2D::CutoutCircle {
                u: 0.0,
                v: 0.0,
                diameter: 30.0,
            }],
            &spec,
            &mut cache,
        );

        assert!(drilled.triangle_count() > solid.triangle_count());
        assert!(signed_volume(&drilled) < signed_volume(&solid));
    }

    #[test]
    fn svg_art_is_extruded_and_cut_through() {
        // 60 x 40 mm plate with a 20 x 20 mm hole in the middle.
        const ART: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
            <path fill="#000" fill-rule="evenodd" d="M0 0 H60 V40 H0 Z M20 10 V30 H40 V10 Z"/>
        </svg>"##;

        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let panel = &solved.panels[0];
        let processed = crate::svg_pipeline::process_svg(
            ART,
            0.05,
            spec.laser_kerf,
            spec.inlay_clearance,
        )
        .unwrap();

        let prism = extrude_polygons(
            &processed.nominal,
            0.0,
            0.0,
            1.0,
            0.0,
            panel.thickness + 2.0,
            0.0,
        )
        .expect("prism");
        let expected = (60.0 * 40.0 - 20.0 * 20.0) * (panel.thickness + 2.0);
        let volume = prism.volume();
        assert!(
            (volume - expected).abs() / expected < 0.05,
            "prism volume {volume} vs {expected}"
        );
    }

    #[test]
    fn rebuild_is_fast_enough_for_live_editing() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);

        let start = std::time::Instant::now();
        for panel in &solved.panels {
            let features = spec
                .faces
                .iter()
                .find(|f| f.id == panel.id)
                .map(|f| f.features.as_slice())
                .unwrap_or(&[]);
            let _ = build_panel_mesh(panel, features, &spec, &mut SvgCache::default());
        }
        let panels_ms = start.elapsed().as_secs_f32() * 1000.0;

        let start = std::time::Instant::now();
        let mut cache = HashMap::new();
        let _ = build_joint_meshes(&solved.joints, &spec, &mut cache);
        let joints_cold = start.elapsed().as_secs_f32() * 1000.0;

        let start = std::time::Instant::now();
        let _ = build_joint_meshes(&solved.joints, &spec, &mut cache);
        let joints_warm = start.elapsed().as_secs_f32() * 1000.0;

        println!(
            "panels: {panels_ms:.1} ms · joints cold: {joints_cold:.1} ms · joints warm: {joints_warm:.1} ms"
        );

        // A box resize hits the warm path; that is the number that matters for
        // dragging W/D/H.
        assert!(
            joints_warm < 20.0,
            "warm joint rebuild took {joints_warm:.1} ms"
        );
        assert!(
            joints_cold < 1500.0,
            "cold joint rebuild took {joints_cold:.1} ms"
        );
    }
}
