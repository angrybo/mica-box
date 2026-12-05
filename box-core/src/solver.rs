use crate::spec::{BoxFootprint, BoxSpec, FaceId, PanelMaterial};

#[derive(Debug, Clone)]
pub struct SolvedPanel {
    pub id: FaceId,
    pub material: PanelMaterial,
    pub width: f64,
    pub height: f64,
    pub thickness: f64,
    pub required_slot_width: f64,
    pub center_3d: [f64; 3],
    pub euler_xyz_rad: [f64; 3],
}

#[derive(Debug, Clone)]
pub struct SolvedJoint {
    pub name: String,
    pub position_3d: [f64; 3],
    /// Corner angle in radians (PI/2 for v1 Rectangle; arbitrary for v2 Polygon)
    pub corner_angle_rad: f64,
    pub slot_widths: [f64; 3],
}

#[derive(Debug, Clone)]
pub struct SolvedBox {
    pub panels: Vec<SolvedPanel>,
    pub joints: Vec<SolvedJoint>,
    pub outer_dims: [f64; 3],
    pub fits_a1_mini: bool,
}

/// Core Parametric Solver: Inner Volume is the fixed datum; thickness grows outward.
pub fn solve_box(spec: &BoxSpec) -> SolvedBox {
    let (w, d) = match &spec.footprint {
        BoxFootprint::Rectangle { width, depth } => (*width, *depth),
        BoxFootprint::RegularPolygon { radius, .. } => (*radius * 2.0, *radius * 2.0),
        BoxFootprint::CustomOrganic { .. } => (180.0, 180.0),
    };
    let h = spec.inner_height;

    let get_t = |id: FaceId| -> f64 {
        spec.faces.iter().find(|f| f.id == id).map(|f| f.thickness).unwrap_or(3.0)
    };

    let t_left = get_t(FaceId::Left);
    let t_right = get_t(FaceId::Right);
    let t_front = get_t(FaceId::Front);
    let t_back = get_t(FaceId::Back);
    let t_top = get_t(FaceId::Top);
    let t_bottom = get_t(FaceId::Bottom);

    let expansion_gap = 0.5;
    let door_gap = 1.2;
    let mut panels = Vec::with_capacity(spec.faces.len());

    for face in &spec.faces {
        let gap = if face.is_hinged_door { door_gap * 2.0 } else { expansion_gap * 2.0 };
        let (pw, ph, center, rot) = match face.id {
            FaceId::Front => (
                w - gap,
                h - gap,
                [0.0, 0.0, d / 2.0 + face.thickness / 2.0],
                [0.0, 0.0, 0.0],
            ),
            FaceId::Back => (
                w - gap,
                h - gap,
                [0.0, 0.0, -(d / 2.0 + face.thickness / 2.0)],
                [0.0, std::f64::consts::PI, 0.0],
            ),
            FaceId::Left => (
                d - gap,
                h - gap,
                [-(w / 2.0 + face.thickness / 2.0), 0.0, 0.0],
                [0.0, -std::f64::consts::FRAC_PI_2, 0.0],
            ),
            FaceId::Right => (
                d - gap,
                h - gap,
                [w / 2.0 + face.thickness / 2.0, 0.0, 0.0],
                [0.0, std::f64::consts::FRAC_PI_2, 0.0],
            ),
            FaceId::Top => (
                w - gap,
                d - gap,
                [0.0, h / 2.0 + face.thickness / 2.0, 0.0],
                [-std::f64::consts::FRAC_PI_2, 0.0, 0.0],
            ),
            FaceId::Bottom => (
                w - gap,
                d - gap,
                [0.0, -(h / 2.0 + face.thickness / 2.0), 0.0],
                [std::f64::consts::FRAC_PI_2, 0.0, 0.0],
            ),
        };

        panels.push(SolvedPanel {
            id: face.id,
            material: face.material,
            width: pw.max(10.0),
            height: ph.max(10.0),
            thickness: face.thickness,
            required_slot_width: face.thickness + spec.fit_clearance,
            center_3d: center,
            euler_xyz_rad: rot,
        });
    }

    // Generate 8 parametric corner joints for v1 Rectangle
    let mut joints = Vec::with_capacity(8);
    for (sx, tx) in [(-1.0, t_left), (1.0, t_right)] {
        for (sy, ty) in [(-1.0, t_bottom), (1.0, t_top)] {
            for (sz, tz) in [(-1.0, t_back), (1.0, t_front)] {
                joints.push(SolvedJoint {
                    name: format!("joint_{}_{}_{}", sx as i32, sy as i32, sz as i32),
                    position_3d: [sx * (w / 2.0), sy * (h / 2.0), sz * (d / 2.0)],
                    corner_angle_rad: std::f64::consts::FRAC_PI_2,
                    slot_widths: [
                        tx + spec.fit_clearance,
                        ty + spec.fit_clearance,
                        tz + spec.fit_clearance,
                    ],
                });
            }
        }
    }

    let outer_w = w + t_left + t_right + spec.joint_wall * 2.0;
    let outer_d = d + t_front + t_back + spec.joint_wall * 2.0;
    let outer_h = h + t_top + t_bottom + spec.joint_wall * 2.0;

    // Check if any 3D-printed panel exceeds Bambu Lab A1 mini bed (180x180 mm)
    let fits_a1_mini = panels
        .iter()
        .filter(|p| p.material == PanelMaterial::Print3D)
        .all(|p| p.width <= 180.0 && p.height <= 180.0);

    SolvedBox {
        panels,
        joints,
        outer_dims: [outer_w, outer_d, outer_h],
        fits_a1_mini,
    }
}
