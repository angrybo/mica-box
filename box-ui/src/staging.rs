//! Preview-only staging models.
//!
//! These are **never** exported and never go through manifold — they exist so
//! you can judge proportions and lighting inside the case.
//!
//! * `.stl` — parsed here (Bevy has no STL loader): binary and ASCII.
//! * `.glb` / `.gltf` — copied into `assets/staging/` and handed to Bevy's glTF
//!   loader.
//!
//! Both are auto-fitted: the subtree's world AABB is measured once the geometry
//! exists, then the root is scaled to fill ~62 % of the case and dropped onto
//! the floor. Without that a glTF exported in metres (0.15 units) would be
//! invisible inside a 200 mm box.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy::render::mesh::{Indices, PrimitiveTopology};
use bevy::render::primitives::Aabb;
use bevy::render::render_asset::RenderAssetUsages;
use bevy::scene::SceneBundle;

use crate::layout::AppState;

#[derive(Component)]
pub struct StagingRoot {
    /// Frames left to keep polling for geometry (scene/mesh load is async).
    pub pending_fit: u32,
}

#[derive(Resource, Default)]
pub struct StagingMaterial(pub Handle<StandardMaterial>);

pub fn setup_staging_material(
    mut commands: Commands,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.insert_resource(StagingMaterial(materials.add(StandardMaterial {
        base_color: Color::srgb(0.64, 0.58, 0.54),
        perceptual_roughness: 0.72,
        metallic: 0.0,
        ..default()
    })));
}

/// Removes every staged model.
pub fn clear_staging(commands: &mut Commands, roots: &Query<Entity, With<StagingRoot>>) {
    for entity in roots {
        commands.entity(entity).despawn_recursive();
    }
}

/// Spawns a staged model under a fresh root. Returns the display name.
pub fn import_model(
    path: &Path,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    staging_material: &StagingMaterial,
    asset_server: &AssetServer,
) -> Result<String, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".into());
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if extension != "stl" && extension != "glb" && extension != "gltf" {
        return Err(format!("{name}: unsupported staging format"));
    }

    let root = commands
        .spawn((SpatialBundle::default(), StagingRoot { pending_fit: 600 }))
        .id();

    match extension.as_str() {
        "stl" => {
            let bytes = std::fs::read(path).map_err(|err| format!("{name}: {err}"))?;
            let mesh = mesh_from_stl(&bytes).map_err(|err| format!("{name}: {err}"))?;
            let handle = meshes.add(mesh);
            commands.entity(root).with_children(|parent| {
                parent.spawn(PbrBundle {
                    mesh: handle,
                    material: staging_material.0.clone(),
                    ..default()
                });
            });
        }
        _ => {
            let relative = copy_into_assets(path)?;
            let scene: Handle<Scene> = asset_server.load(format!("{relative}#Scene0"));
            commands.entity(root).with_children(|parent| {
                parent.spawn(SceneBundle {
                    scene,
                    ..default()
                });
            });
        }
    }

    Ok(name)
}

/// Copies a glTF next to the executable's assets so `AssetServer` can load it.
fn copy_into_assets(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .ok_or_else(|| "model has no file name".to_string())?;
    let dir = PathBuf::from("assets/staging");
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;

    let destination = dir.join(name);
    if path != destination {
        std::fs::copy(path, &destination)
            .map_err(|err| format!("{}: {err}", destination.display()))?;
    }

    Ok(format!("staging/{}", name.to_string_lossy()))
}

/// Scales/positions a staged model once its geometry exists.
pub fn fit_staging(
    mut commands: Commands,
    mut roots: Query<(Entity, &mut Transform, &mut StagingRoot)>,
    children: Query<&Children>,
    bounds: Query<(&Aabb, &GlobalTransform)>,
    state: Res<AppState>,
) {
    if roots.is_empty() {
        return;
    }

    let (inner_w, _inner_d, inner_h) = crate::inner_dims(&state);

    for (entity, mut transform, mut root) in &mut roots {
        if root.pending_fit == 0 {
            continue;
        }
        root.pending_fit -= 1;

        let mut min = Vec3::splat(f32::MAX);
        let mut max = Vec3::splat(f32::MIN);
        let mut found = false;

        let mut stack = vec![entity];
        while let Some(current) = stack.pop() {
            let Ok(children) = children.get(current) else {
                continue;
            };
            for child in children.iter() {
                if let Ok((aabb, global)) = bounds.get(*child) {
                    let (lo, hi) = world_aabb(aabb, global);
                    min = min.min(lo);
                    max = max.max(hi);
                    found = true;
                }
                stack.push(*child);
            }
        }

        if !found {
            continue;
        }

        let size = (max - min).max(Vec3::splat(1e-3));
        let centre = (min + max) * 0.5;

        let target = Vec3::new(inner_w * 0.62, inner_h * 0.62, inner_w * 0.62);
        let fit = (target.x / size.x).min(target.y / size.y).min(target.z / size.z);

        transform.scale = Vec3::splat(fit);
        transform.translation = Vec3::new(
            -centre.x * fit,
            -inner_h * 0.5 - min.y * fit,
            -centre.z * fit,
        );

        // Freeze: the model is fitted, stop polling.
        root.pending_fit = 0;
        commands.entity(entity).remove::<StagingRoot>();
        commands.entity(entity).insert(StagingRoot { pending_fit: 0 });
    }
}

fn world_aabb(aabb: &Aabb, global: &GlobalTransform) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);

    let centre = Vec3::from(aabb.center);
    let half = Vec3::from(aabb.half_extents);

    for sx in [-1.0_f32, 1.0] {
        for sy in [-1.0_f32, 1.0] {
            for sz in [-1.0_f32, 1.0] {
                let corner = centre + half * Vec3::new(sx, sy, sz);
                let world = global.transform_point(corner);
                min = min.min(world);
                max = max.max(world);
            }
        }
    }

    (min, max)
}

// ---------------------------------------------------------------------------
// STL
// ---------------------------------------------------------------------------

fn mesh_from_stl(bytes: &[u8]) -> Result<Mesh, String> {
    let (positions, normals) = if is_binary_stl(bytes) {
        parse_binary_stl(bytes)
    } else {
        parse_ascii_stl(bytes)?
    };

    if positions.is_empty() {
        return Err("STL contains no triangles".into());
    }

    let indices: Vec<u32> = (0..positions.len() as u32).collect();
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(Indices::U32(indices));
    Ok(mesh)
}

fn is_binary_stl(bytes: &[u8]) -> bool {
    if bytes.len() < 84 {
        return false;
    }
    let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
    bytes.len() == 84 + count * 50
}

fn parse_binary_stl(bytes: &[u8]) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
    let mut positions = Vec::with_capacity(count * 3);
    let mut normals = Vec::with_capacity(count * 3);

    for tri in 0..count {
        let base = 84 + tri * 50;
        let mut values = [0.0_f32; 12];
        for (i, value) in values.iter_mut().enumerate() {
            let offset = base + i * 4;
            *value = f32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]);
        }

        let normal = [values[0], values[1], values[2]];
        for vertex in 0..3 {
            let o = 3 + vertex * 3;
            positions.push([values[o], values[o + 1], values[o + 2]]);
            normals.push(normal);
        }
    }

    (positions, normals)
}

fn parse_ascii_stl(bytes: &[u8]) -> Result<(Vec<[f32; 3]>, Vec<[f32; 3]>), String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "not a binary or ASCII STL")?;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut normal = [0.0_f32, 0.0, 1.0];

    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("facet normal") {
            let mut parts = rest.split_whitespace();
            normal = [
                parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0),
                parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0),
                parts.next().and_then(|v| v.parse().ok()).unwrap_or(1.0),
            ];
        } else if let Some(rest) = line.strip_prefix("vertex") {
            let mut parts = rest.split_whitespace();
            let x = parts.next().and_then(|v| v.parse().ok());
            let y = parts.next().and_then(|v| v.parse().ok());
            let z = parts.next().and_then(|v| v.parse().ok());
            if let (Some(x), Some(y), Some(z)) = (x, y, z) {
                positions.push([x, y, z]);
                normals.push(normal);
            }
        }
    }

    Ok((positions, normals))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_stl_round_trips() {
        // One triangle.
        let mut bytes = vec![0u8; 80];
        bytes.extend_from_slice(&1u32.to_le_bytes());
        for value in [0.0_f32, 0.0, 1.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for vertex in [[0.0_f32, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]] {
            for value in vertex {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());

        assert!(is_binary_stl(&bytes));
        let mesh = mesh_from_stl(&bytes).unwrap();
        let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap();
        assert_eq!(positions.len(), 3);
    }

    #[test]
    fn ascii_stl_parses() {
        let text = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 5 0 0\nvertex 0 5 0\nendloop\nendfacet\nendsolid\n";
        let (positions, normals) = parse_ascii_stl(text.as_bytes()).unwrap();
        assert_eq!(positions.len(), 3);
        assert_eq!(normals.len(), 3);
        assert_eq!(positions[1], [5.0, 0.0, 0.0]);
    }
}
