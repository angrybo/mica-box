//! Bridge: `box-core` CSG -> Bevy meshes + materials, and the system that keeps
//! the 3D preview in sync with `AppState::dirty`.
//!
//! `box-core` stays 100% UI-free: it hands over plain `RawMeshData`, this file
//! turns that into `Mesh` / `StandardMaterial` / `PbrBundle`.

use std::collections::HashMap;

use bevy::pbr::NotShadowCaster;
use bevy::prelude::*;
use bevy::render::mesh::{Indices, PrimitiveTopology};
use bevy::render::render_asset::RenderAssetUsages;

use box_core::geometry::{build_joint_meshes, build_panel_mesh, JointKey, RawMeshData};
use box_core::solver::solve_box;
use box_core::spec::FaceId;
use box_core::svg_pipeline::SvgCache;

use crate::layout::{AppState, MeshStats};

/// Parent of every panel + joint entity. Despawned and rebuilt as a unit.
#[derive(Component)]
pub struct PreviewRoot;

/// Stable per-panel handle (selection / isolate mode in STEP 3).
#[derive(Component)]
#[allow(dead_code)]
pub struct PreviewPanel(pub FaceId);

/// Index into `SolvedBox::joints`.
#[derive(Component)]
#[allow(dead_code)]
pub struct PreviewJoint(pub usize);

#[derive(Component)]
pub struct GroundPlane;

/// Shared materials. Created once so a rebuild never churns the asset server.
#[derive(Resource)]
pub struct PreviewMaterials {
    pub acrylic: Handle<StandardMaterial>,
    pub print: Handle<StandardMaterial>,
    pub joint: Handle<StandardMaterial>,
    /// Opaque stand-in used by Face Isolate: a single 7%-alpha pane is
    /// invisible on its own, so the isolated face is shown as a solid sheet.
    pub isolate: Handle<StandardMaterial>,
}

pub fn setup_preview_materials(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // Translucent cast acrylic: alpha-blended (cheap + predictable) rather than
    // screen-space transmission, so a 6-pane box stays readable at 60 FPS.
    // Keep the alpha low: 6 panes × 2 faces stack up fast, and anything above
    // ~0.10 turns the whole case into frosted glass.
    let acrylic = materials.add(StandardMaterial {
        base_color: Color::srgba(0.72, 0.86, 0.96, 0.07),
        perceptual_roughness: 0.04,
        metallic: 0.0,
        reflectance: 0.6,
        double_sided: true,
        cull_mode: None,
        alpha_mode: AlphaMode::Blend,
        ..default()
    });

    // Matte filament (Bambu PLA/PETG look): dark, rough, no specular punch.
    let print = materials.add(StandardMaterial {
        base_color: Color::srgb(0.155, 0.160, 0.175),
        perceptual_roughness: 0.84,
        metallic: 0.0,
        ..default()
    });

    // Joints get the accent orange so the printed hardware reads instantly.
    let joint = materials.add(StandardMaterial {
        base_color: Color::srgb(0.78, 0.32, 0.12),
        perceptual_roughness: 0.62,
        metallic: 0.0,
        ..default()
    });

    commands.insert_resource(PreviewMaterials {
        acrylic,
        print,
        joint,
        isolate: materials.add(StandardMaterial {
            base_color: Color::srgb(0.38, 0.41, 0.46),
            perceptual_roughness: 0.92,
            metallic: 0.0,
            ..default()
        }),
    });
}

pub fn raw_to_bevy(raw: &RawMeshData) -> Mesh {
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, raw.positions.clone());
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, raw.normals.clone());
    mesh.insert_indices(Indices::U32(raw.indices.clone()));
    mesh
}

/// Rebuilds the 6 panels + 8 corner brackets whenever the spec is edited.
///
/// Runs right after `layout::draw_studio_ui`, so an inspector edit is visible
/// in the viewport on the very same frame. A full CSG rebuild measures ~35 ms
/// in the dev profile (see `box-core` tests), which is smooth enough for live
/// dragging; the joint cache in `box-core` already collapses the 8 brackets
/// into 1–3 boolean sessions.
pub fn sync_preview_meshes(
    mut commands: Commands,
    mut state: ResMut<AppState>,
    materials: Res<PreviewMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut joint_cache: Local<HashMap<JointKey, RawMeshData>>,
    mut svg_cache: Local<SvgCache>,
    roots: Query<Entity, With<PreviewRoot>>,
    mut ground: Query<&mut Transform, (With<GroundPlane>, Without<PreviewRoot>)>,
) {
    if !state.dirty {
        return;
    }
    state.dirty = false;

    let started = std::time::Instant::now();

    // Single source of truth: solve once, cache it for the inspector/status bar.
    let solved = solve_box(&state.spec);
    state.solved = solved.clone();
    let spec = state.spec.clone();

    for entity in &roots {
        commands.entity(entity).despawn_recursive();
    }

    // Built before the entity closure so the closure only touches ECS.
    // `joint_cache` lives across frames: resizing W/D/H reuses the bracket
    // templates and costs no booleans at all.
    let joints = build_joint_meshes(&solved.joints, &spec, &mut joint_cache);

    let mut panel_count = 0_usize;
    let mut triangles = 0_usize;

    let root = commands
        .spawn((PreviewRoot, SpatialBundle::default(), Name::new("box_preview")))
        .id();

    commands.entity(root).with_children(|parent| {
        for panel in &solved.panels {
            let face = spec.faces.iter().find(|f| f.id == panel.id);
            if !face.map(|f| f.visible).unwrap_or(true) {
                continue;
            }

            let features = face.map(|f| f.features.as_slice()).unwrap_or(&[]);
            let raw = build_panel_mesh(panel, features, &spec, &mut svg_cache);
            if raw.is_empty() {
                continue;
            }
            panel_count += 1;
            triangles += raw.triangle_count();

            let mesh = meshes.add(raw_to_bevy(&raw));
            let material = if raw.is_acrylic {
                materials.acrylic.clone()
            } else {
                materials.print.clone()
            };

            let transform = Transform::from_translation(Vec3::new(
                panel.center_3d[0] as f32,
                panel.center_3d[1] as f32,
                panel.center_3d[2] as f32,
            ))
            .with_rotation(Quat::from_euler(
                EulerRot::XYZ,
                panel.euler_xyz_rad[0] as f32,
                panel.euler_xyz_rad[1] as f32,
                panel.euler_xyz_rad[2] as f32,
            ));

            let mut entity = parent.spawn((
                PbrBundle {
                    mesh,
                    material,
                    transform,
                    ..default()
                },
                PreviewPanel(panel.id),
                Name::new(raw.name),
            ));
            // A hollow acrylic box casts ugly solid shadows; skip them.
            if raw.is_acrylic {
                entity.insert(NotShadowCaster);
            }
        }

        // Joint meshes are already in world space (mirrored into their corner),
        // so the entity transform stays identity.
        for (index, raw) in joints.into_iter().enumerate() {
            if raw.is_empty() {
                continue;
            }
            triangles += raw.triangle_count();

            parent.spawn((
                PbrBundle {
                    mesh: meshes.add(raw_to_bevy(&raw)),
                    material: materials.joint.clone(),
                    ..default()
                },
                PreviewJoint(index),
                Name::new(raw.name),
            ));
        }
    });

    // Keep the ground plane glued to the bottom of the box as H changes.
    for mut transform in &mut ground {
        transform.translation.y = -(solved.outer_dims[1] as f32) * 0.5 - 6.0;
    }

    state.mesh_stats = MeshStats {
        panels: panel_count,
        joints: solved.joints.len(),
        triangles,
        build_ms: started.elapsed().as_secs_f32() * 1000.0,
    };
}
