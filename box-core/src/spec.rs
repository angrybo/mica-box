use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FaceId {
    Top,
    Bottom,
    Front,
    Back,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanelMaterial {
    AcrylicLaser,
    Print3D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JointProfile {
    UChannel3Way,
    LBracketBase,
    MagneticLid,
    HingedDoor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportMode {
    Folder,
    Zip,
}

/// Future-proof footprint: v1 uses Rectangle; v2 can unlock RegularPolygon & CustomOrganic
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BoxFootprint {
    Rectangle { width: f64, depth: f64 },
    RegularPolygon { sides: usize, radius: f64 },
    CustomOrganic { contour: Vec<[f64; 2]> },
}

/// Stored in local 2D (u, v) coordinates of the isolated face
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FaceFeature2D {
    CutoutCircle { u: f64, v: f64, diameter: f64 },
    CutoutRect { u: f64, v: f64, width: f64, height: f64, corner_radius: f64 },
    SvgInlay {
        u: f64,
        v: f64,
        scale: f64,
        rotation_deg: f64,
        svg_path: String,
        generate_3d_inlay: bool,
    },
    /// 3-Layer Hardware Asset (e.g., "bambu_mh001", "backlight_panel")
    HardwareAsset {
        asset_id: String,
        u: f64,
        v: f64,
        rotation_deg: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceConfig {
    pub id: FaceId,
    pub material: PanelMaterial,
    pub thickness: f64,
    pub visible: bool,
    pub locked: bool,
    pub is_hinged_door: bool,
    pub features: Vec<FaceFeature2D>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoxSpec {
    pub name: String,
    pub footprint: BoxFootprint,
    pub inner_height: f64,
    pub fit_clearance: f64,     // e.g., 0.25 mm for U-channel slot
    pub laser_kerf: f64,        // e.g., 0.15 mm
    pub inlay_clearance: f64,   // e.g., 0.20 mm for 3D-printed inlay into laser cutout
    pub slot_depth: f64,        // e.g., 9.0 mm
    pub joint_wall: f64,        // e.g., 2.0 mm
    pub joint_profile: JointProfile,
    pub faces: Vec<FaceConfig>,
}

impl Default for BoxSpec {
    fn default() -> Self {
        let make_face = |id, material, thickness| FaceConfig {
            id,
            material,
            thickness,
            visible: true,
            locked: false,
            is_hinged_door: false,
            features: Vec::new(),
        };
        Self {
            name: "display_box_v1".into(),
            footprint: BoxFootprint::Rectangle { width: 200.0, depth: 150.0 },
            inner_height: 180.0,
            fit_clearance: 0.25,
            laser_kerf: 0.15,
            inlay_clearance: 0.20,
            slot_depth: 9.0,
            // 3 mm: three perimeters on a 0.4 mm nozzle, and the corner bracket
            // is a structural part, not a trim ring.
            joint_wall: 3.0,
            joint_profile: JointProfile::UChannel3Way,
            faces: vec![
                make_face(FaceId::Top, PanelMaterial::AcrylicLaser, 3.0),
                make_face(FaceId::Bottom, PanelMaterial::Print3D, 5.0),
                make_face(FaceId::Front, PanelMaterial::AcrylicLaser, 3.0),
                make_face(FaceId::Back, PanelMaterial::Print3D, 4.0),
                make_face(FaceId::Left, PanelMaterial::AcrylicLaser, 3.0),
                make_face(FaceId::Right, PanelMaterial::AcrylicLaser, 3.0),
            ],
        }
    }
}
