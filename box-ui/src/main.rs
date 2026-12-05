//! Acrylic Box Studio — desktop shell (STEP 1).
//!
//! * Bevy 0.14 PBR viewport: translucent acrylic / matte 3D-print preview
//! * `bridge::sync_preview_meshes` rebuilds 6 panels + 8 joints on `dirty`
//! * orbit / pan / zoom camera that yields to `bevy_egui`

mod bridge;
mod layout;
mod staging;
mod theme;

use bevy::core_pipeline::bloom::BloomSettings;
use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use bevy::window::FileDragAndDrop;
use bevy_egui::EguiPlugin;
use box_core::spec::{BoxFootprint, FaceFeature2D, PanelMaterial};

use bridge::{GroundPlane, PreviewJoint, PreviewPanel};
use layout::{draw_studio_ui, AppState, EditorMode};

const ORBIT_SPEED: f32 = 0.0075;
const PITCH_LIMIT: f32 = 1.45;
const MIN_RADIUS: f32 = 40.0;
const MAX_RADIUS: f32 = 4_000.0;
const SMOOTHING: f32 = 14.0;
const START_YAW: f32 = 0.62;
const START_PITCH: f32 = 0.44;

fn main() -> AppExit {
    App::new()
        // #141416 viewport background from UI_UX_SPEC.md
        .insert_resource(ClearColor(Color::srgb(0.078, 0.078, 0.086)))
        .insert_resource(AmbientLight {
            color: Color::srgb(0.72, 0.78, 0.92),
            brightness: 150.0,
        })
        .init_resource::<AppState>()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Acrylic Box Studio (v1.0)".into(),
                resolution: (1440.0_f32, 900.0_f32).into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(EguiPlugin)
        .add_systems(
            Startup,
            (
                setup_scene,
                bridge::setup_preview_materials,
                staging::setup_staging_material,
                configure_gizmos,
            ),
        )
        // Order matters: UI writes `AppState::dirty` -> bridge solves + rebuilds
        // -> camera reads the fresh viewport rect -> HUD.
        .add_systems(
            Update,
            (
                draw_studio_ui,
                bridge::sync_preview_meshes,
                update_orbit_camera,
                update_isolate_camera,
                sync_lighting,
                apply_isolation,
                consume_staging_clear,
                staging::fit_staging,
                draw_ground_grid,
                handle_file_drop,
            )
                .chain(),
        )
        .run()
}

// ---------------------------------------------------------------------------
// Camera
// ---------------------------------------------------------------------------

#[derive(Component)]
struct OrbitCamera {
    focus: Vec3,
    target_focus: Vec3,
    yaw: f32,
    target_yaw: f32,
    pitch: f32,
    target_pitch: f32,
    radius: f32,
    target_radius: f32,
    /// True while an orbit drag that started inside the viewport is in flight.
    dragging: bool,
}

impl OrbitCamera {
    fn new(radius: f32) -> Self {
        Self {
            focus: Vec3::ZERO,
            target_focus: Vec3::ZERO,
            yaw: START_YAW,
            target_yaw: START_YAW,
            pitch: START_PITCH,
            target_pitch: START_PITCH,
            radius,
            target_radius: radius,
            dragging: false,
        }
    }

    /// Unit vector from the focus point towards the camera.
    fn direction(&self) -> Vec3 {
        Vec3::new(
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
            self.pitch.cos() * self.yaw.cos(),
        )
    }
}

#[derive(Component)]
struct Mh001Bar;

#[derive(Component)]
struct Mh001Light;

#[derive(Component)]
struct BacklightPanel;

#[derive(Component)]
struct BacklightLight;

/// Lighting props are managed by `sync_lighting`, never by isolation.
#[derive(Component)]
struct LightingProp;

pub(crate) fn inner_dims(state: &AppState) -> (f32, f32, f32) {
    let (width, depth) = match &state.spec.footprint {
        BoxFootprint::Rectangle { width, depth } => (*width, *depth),
        _ => (180.0, 180.0),
    };
    (
        width as f32,
        depth as f32,
        state.spec.inner_height as f32,
    )
}

fn framing_radius(state: &AppState) -> f32 {
    let [w, h, d] = state.solved.outer_dims;
    // Frame the bounding sphere, not the longest edge: with a perspective
    // camera the nearest corner is what actually clips, and it sits ~half a
    // diagonal closer than the centre.
    let bound = ((w * w + h * h + d * d).sqrt() * 0.5) as f32;
    let half_fov = 40.0_f32.to_radians() * 0.5;
    (bound / half_fov.sin() * 1.12).clamp(MIN_RADIUS, MAX_RADIUS)
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    state: Res<AppState>,
) {
    let radius = framing_radius(&state);
    let camera = OrbitCamera::new(radius);

    commands.spawn((
        Camera3dBundle {
            camera: Camera {
                hdr: true,
                ..default()
            },
            transform: Transform::from_translation(camera.direction() * radius)
                .looking_at(Vec3::ZERO, Vec3::Y),
            projection: Projection::Perspective(PerspectiveProjection {
                fov: 40.0_f32.to_radians(),
                near: 1.0,
                far: 20_000.0,
                ..default()
            }),
            ..default()
        },
        camera,
        BloomSettings {
            intensity: 0.035,
            ..default()
        },
    ));

    // Key light (warm, casts the contact shadow).
    commands.spawn(DirectionalLightBundle {
        directional_light: DirectionalLight {
            color: Color::srgb(1.0, 0.97, 0.93),
            illuminance: 15_000.0,
            shadows_enabled: true,
            ..default()
        },
        transform: Transform::from_xyz(600.0, 900.0, 700.0).looking_at(Vec3::ZERO, Vec3::Y),
        ..default()
    });

    // Cool rim/fill so the acrylic edges read against the dark background.
    commands.spawn(DirectionalLightBundle {
        directional_light: DirectionalLight {
            color: Color::srgb(0.62, 0.72, 1.0),
            illuminance: 2_000.0,
            shadows_enabled: false,
            ..default()
        },
        transform: Transform::from_xyz(-700.0, 420.0, -520.0).looking_at(Vec3::ZERO, Vec3::Y),
        ..default()
    });

    let ground_y = -(state.solved.outer_dims[1] as f32) * 0.5 - 6.0;
    commands.spawn((
        PbrBundle {
            mesh: meshes.add(Plane3d::default().mesh().size(4_000.0, 4_000.0)),
            material: materials.add(StandardMaterial {
                base_color: Color::srgb(0.018, 0.019, 0.022),
                perceptual_roughness: 0.95,
                metallic: 0.0,
                ..default()
            }),
            transform: Transform::from_xyz(0.0, ground_y, 0.0),
            ..default()
        },
        GroundPlane,
    ));

    // --- MH001 LED bar + backlight diffuser (preview only) ---
    let (inner_w, inner_d, inner_h) = inner_dims(&state);

    let led_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.95, 0.90, 0.80),
        // Emissive above 1.0 so the HDR pipeline + bloom make it glow, but not
        // so far above that tone mapping clips it to flat white.
        emissive: LinearRgba::rgb(3.2, 2.7, 2.1),
        ..default()
    });
    let diffuser_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.90, 0.94, 1.0),
        emissive: LinearRgba::rgb(0.95, 1.05, 1.30),
        ..default()
    });

    commands.spawn((
        PbrBundle {
            mesh: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
            material: led_material,
            transform: Transform::from_xyz(0.0, inner_h * 0.5 - 5.0, 0.0).with_scale(
                Vec3::new((inner_w * 0.55).max(20.0), 7.0, 9.0),
            ),
            ..default()
        },
        Mh001Bar,
        LightingProp,
    ));

    commands.spawn((
        PointLightBundle {
            point_light: PointLight {
                color: Color::srgb(1.0, 0.93, 0.80),
                intensity: 300_000.0,
                range: 500.0,
                shadows_enabled: false,
                ..default()
            },
            transform: Transform::from_xyz(0.0, inner_h * 0.5 - 22.0, 0.0),
            ..default()
        },
        Mh001Light,
        LightingProp,
    ));

    commands.spawn((
        PbrBundle {
            mesh: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
            material: diffuser_material,
            transform: Transform::from_xyz(0.0, 0.0, -inner_d * 0.5 + 3.0).with_scale(Vec3::new(
                (inner_w * 0.8).max(20.0),
                (inner_h * 0.8).max(20.0),
                1.5,
            )),
            ..default()
        },
        BacklightPanel,
        LightingProp,
    ));

    commands.spawn((
        PointLightBundle {
            point_light: PointLight {
                color: Color::srgb(0.85, 0.92, 1.0),
                intensity: 120_000.0,
                range: 600.0,
                shadows_enabled: false,
                ..default()
            },
            transform: Transform::from_xyz(0.0, 0.0, -inner_d * 0.5 + 40.0),
            ..default()
        },
        BacklightLight,
        LightingProp,
    ));
}

fn configure_gizmos(mut store: ResMut<GizmoConfigStore>) {
    let (config, _) = store.config_mut::<DefaultGizmoConfigGroup>();
    config.line_width = 1.0;
}

// ---------------------------------------------------------------------------
// Orbit / pan / zoom
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn update_orbit_camera(
    time: Res<Time>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut motion: EventReader<MouseMotion>,
    mut wheel: EventReader<MouseWheel>,
    mut state: ResMut<AppState>,
    mut query: Query<(&mut OrbitCamera, &mut Transform)>,
) {
    let Ok((mut camera, mut transform)) = query.get_single_mut() else {
        return;
    };

    let dt = time.delta_seconds().min(0.1);

    // Always drain the event streams so stale deltas never leak into a drag.
    let mut pointer_delta = Vec2::ZERO;
    for event in motion.read() {
        pointer_delta += event.delta;
    }
    let mut scroll = 0.0;
    for event in wheel.read() {
        scroll += match event.unit {
            MouseScrollUnit::Line => event.y,
            MouseScrollUnit::Pixel => event.y / 40.0,
        };
    }

    // The single gate between egui and the 3D viewport: the cursor must be
    // inside the leftover central rect and egui must not own it.
    let hovering = state.pointer_in_viewport() && !state.ui_wants_pointer;

    // Face Isolate owns the camera; the orbit rig must not fight it.
    if state.mode != EditorMode::Box3D {
        return;
    }

    if mouse.just_pressed(MouseButton::Left) && hovering {
        camera.dragging = true;
    }
    if !mouse.pressed(MouseButton::Left) {
        camera.dragging = false;
    }

    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let panning = mouse.pressed(MouseButton::Middle)
        || mouse.pressed(MouseButton::Right)
        || (mouse.pressed(MouseButton::Left) && shift);

    // Orbiting keeps working even if the drag leaves the viewport.
    if camera.dragging && !panning {
        camera.target_yaw -= pointer_delta.x * ORBIT_SPEED;
        camera.target_pitch =
            (camera.target_pitch + pointer_delta.y * ORBIT_SPEED).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    if panning && (hovering || camera.dragging) {
        let speed = camera.radius * 0.0016;
        let rotation = Quat::from_euler(EulerRot::YXZ, camera.yaw, camera.pitch, 0.0);
        camera.target_focus +=
            (-rotation * Vec3::X * pointer_delta.x + rotation * Vec3::Y * pointer_delta.y) * speed;
    }

    if hovering && scroll.abs() > f32::EPSILON {
        camera.target_radius =
            (camera.target_radius * 0.85_f32.powf(scroll)).clamp(MIN_RADIUS, MAX_RADIUS);
    }

    if state.frame_request || (hovering && keys.just_pressed(KeyCode::KeyF)) {
        state.frame_request = false;
        camera.target_radius = framing_radius(&state);
        camera.target_focus = Vec3::ZERO;
        camera.target_yaw = START_YAW;
        camera.target_pitch = START_PITCH;
    }

    // Frame-rate independent exponential smoothing ("smooth orbit/zoom").
    // Values are computed into locals first: `Mut<T>` field assignment through
    // `+=` would hold a mutable borrow while reading the same field.
    let blend = 1.0 - (-SMOOTHING * dt).exp();
    let next_yaw = camera.yaw + (camera.target_yaw - camera.yaw) * blend;
    let next_pitch = camera.pitch + (camera.target_pitch - camera.pitch) * blend;
    let next_radius = camera.radius + (camera.target_radius - camera.radius) * blend;
    let next_focus = camera.focus + (camera.target_focus - camera.focus) * blend;

    camera.yaw = next_yaw;
    camera.pitch = next_pitch;
    camera.radius = next_radius;
    camera.focus = next_focus;

    transform.translation = camera.focus + camera.direction() * camera.radius;
    transform.look_at(camera.focus, Vec3::Y);
}

// ---------------------------------------------------------------------------
// Face Isolate: orthographic, one panel
// ---------------------------------------------------------------------------

fn update_isolate_camera(
    mut state: ResMut<AppState>,
    mut wheel: EventReader<MouseWheel>,
    mut query: Query<(&mut Transform, &mut Projection, &Camera)>,
) {
    if state.mode != EditorMode::FaceIsolate {
        // Drain so switching back does not replay stale scroll.
        wheel.clear();
        if let Ok((_, mut projection, _)) = query.get_single_mut() {
            if !matches!(*projection, Projection::Perspective(_)) {
                *projection = Projection::Perspective(PerspectiveProjection {
                    fov: 40.0_f32.to_radians(),
                    near: 1.0,
                    far: 20_000.0,
                    ..default()
                });
            }
        }
        return;
    }

    let mut scroll = 0.0;
    for event in wheel.read() {
        scroll += match event.unit {
            MouseScrollUnit::Line => event.y,
            MouseScrollUnit::Pixel => event.y / 40.0,
        };
    }
    if scroll.abs() > f32::EPSILON {
        state.isolate_zoom = (state.isolate_zoom * 0.9_f32.powf(scroll)).clamp(0.25, 4.0);
    }

    let Ok((mut transform, mut projection, camera)) = query.get_single_mut() else {
        return;
    };

    let selected = state.selected_face;
    let Some(panel) = state.solved.panels.iter().find(|p| p.id == selected) else {
        return;
    };

    let centre = Vec3::new(
        panel.center_3d[0] as f32,
        panel.center_3d[1] as f32,
        panel.center_3d[2] as f32,
    );
    let rotation = Quat::from_euler(
        EulerRot::XYZ,
        panel.euler_xyz_rad[0] as f32,
        panel.euler_xyz_rad[1] as f32,
        panel.euler_xyz_rad[2] as f32,
    );

    // Straight down the panel normal, at a distance inside the ortho depth
    // range (`default_3d` is -1000..1000).
    transform.translation = centre + rotation * Vec3::Z * 600.0;
    transform.look_at(centre, rotation * Vec3::Y);

    let viewport = camera
        .physical_viewport_size()
        .unwrap_or(UVec2::new(1280, 900));
    let scale_x = panel.width as f32 / (viewport.x as f32 * 0.80);
    let scale_y = panel.height as f32 / (viewport.y as f32 * 0.80);
    let scale = scale_x.max(scale_y).max(0.001) * state.isolate_zoom;

    *projection = Projection::Orthographic(OrthographicProjection {
        scale,
        // Wide depth range: the isolated panel sits 600 units in front.
        near: -1_000.0,
        far: 2_000.0,
        ..OrthographicProjection::default()
    });
}

/// Keeps the MH001 bar and backlight diffuser sized to the current box and
/// switches them with the inspector toggles.
fn sync_lighting(
    state: Res<AppState>,
    mut query: Query<
        (
            &mut Transform,
            &mut Visibility,
            Option<&Mh001Bar>,
            Option<&Mh001Light>,
            Option<&BacklightPanel>,
            Option<&BacklightLight>,
            Option<&mut PointLight>,
        ),
        With<LightingProp>,
    >,
) {
    let (inner_w, inner_d, inner_h) = inner_dims(&state);

    for (mut transform, mut visibility, bar, bar_light, panel, panel_light, light) in &mut query {
        if bar.is_some() {
            transform.translation = Vec3::new(0.0, inner_h * 0.5 - 5.0, 0.0);
            transform.scale = Vec3::new((inner_w * 0.55).max(20.0), 7.0, 9.0);
            *visibility = toggle(state.mh001_on);
        } else if panel.is_some() {
            transform.translation = Vec3::new(0.0, 0.0, -inner_d * 0.5 + 3.0);
            transform.scale = Vec3::new(
                (inner_w * 0.8).max(20.0),
                (inner_h * 0.8).max(20.0),
                1.5,
            );
            *visibility = toggle(state.backlight_on);
        } else if bar_light.is_some() {
            transform.translation = Vec3::new(0.0, inner_h * 0.5 - 22.0, 0.0);
            if let Some(mut light) = light {
                light.intensity = state.mh001_power.max(0.0) * 500_000.0;
            }
            *visibility = toggle(state.mh001_on);
        } else if panel_light.is_some() {
            transform.translation = Vec3::new(0.0, 0.0, -inner_d * 0.5 + 40.0);
            if let Some(mut light) = light {
                light.intensity = state.backlight_power.max(0.0) * 400_000.0;
            }
            *visibility = toggle(state.backlight_on);
        }
    }
}

fn toggle(on: bool) -> Visibility {
    if on {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    }
}

/// Hides everything but the selected panel while Face Isolate is active, and
/// swaps it to the opaque sheet material.
fn apply_isolation(
    state: Res<AppState>,
    materials: Res<bridge::PreviewMaterials>,
    mut query: Query<
        (
            &mut Visibility,
            &mut Handle<StandardMaterial>,
            Option<&PreviewPanel>,
            Option<&PreviewJoint>,
            Option<&GroundPlane>,
        ),
        Without<LightingProp>,
    >,
) {
    let isolate = state.mode == EditorMode::FaceIsolate;

    for (mut visibility, mut material, panel, _joint, _ground) in &mut query {
        let Some(panel) = panel else {
            *visibility = if isolate {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            };
            continue;
        };

        let face = state.spec.faces.iter().find(|f| f.id == panel.0);
        let is_acrylic = face
            .map(|f| f.material == PanelMaterial::AcrylicLaser)
            .unwrap_or(true);

        *material = if isolate {
            materials.isolate.clone()
        } else if is_acrylic {
            materials.acrylic.clone()
        } else {
            materials.print.clone()
        };

        *visibility = if !isolate || panel.0 == state.selected_face {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

// ---------------------------------------------------------------------------
// Ground grid + file drops
// ---------------------------------------------------------------------------

fn draw_ground_grid(mut gizmos: Gizmos, state: Res<AppState>) {
    if state.mode == EditorMode::FaceIsolate {
        return;
    }
    let floor = -(state.solved.outer_dims[1] as f32) * 0.5 - 6.0 + 0.05;
    let max_dim = state
        .solved
        .outer_dims
        .iter()
        .copied()
        .fold(0.0_f64, f64::max) as f32;

    let step = 20.0;
    let extent = ((max_dim * 1.6) / step).ceil() * step;
    let steps = (extent / step) as i32;

    let minor = Color::srgba(1.0, 1.0, 1.0, 0.035);
    let axis = Color::srgba(1.0, 1.0, 1.0, 0.075);

    for i in -steps..=steps {
        let offset = i as f32 * step;
        let color = if i == 0 { axis } else { minor };
        gizmos.line(
            Vec3::new(offset, floor, -extent),
            Vec3::new(offset, floor, extent),
            color,
        );
        gizmos.line(
            Vec3::new(-extent, floor, offset),
            Vec3::new(extent, floor, offset),
            color,
        );
    }
}

fn consume_staging_clear(
    mut commands: Commands,
    mut state: ResMut<AppState>,
    roots: Query<Entity, With<staging::StagingRoot>>,
) {
    if state.staging_clear_request {
        state.staging_clear_request = false;
        staging::clear_staging(&mut commands, &roots);
    }
}

fn handle_file_drop(
    mut events: EventReader<FileDragAndDrop>,
    mut commands: Commands,
    mut state: ResMut<AppState>,
    mut meshes: ResMut<Assets<Mesh>>,
    asset_server: Res<AssetServer>,
    staging_material: Res<staging::StagingMaterial>,
    roots: Query<Entity, With<staging::StagingRoot>>,
) {
    for event in events.read() {
        let FileDragAndDrop::DroppedFile { path_buf, .. } = event else {
            continue;
        };

        let name = path_buf
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path_buf.display().to_string());
        let extension = path_buf
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        info!("Dropped file: {name}");
        let (message, is_error) = match extension.as_str() {
            "svg" => {
                let selected = state.selected_face;
                let svg_path = path_buf.to_string_lossy().into_owned();
                let kerf = state.spec.laser_kerf;
                let clearance = state.spec.inlay_clearance;

                // Validate at import time so a broken file is reported now
                // instead of silently producing an un-cut panel.
                match box_core::svg_pipeline::process_svg_file(&svg_path, 0.05, kerf, clearance) {
                    Ok(art) => {
                        let mut added = false;
                        if let Some(face) =
                            state.spec.faces.iter_mut().find(|f| f.id == selected)
                        {
                            face.features.push(FaceFeature2D::SvgInlay {
                                u: 0.0,
                                v: 0.0,
                                scale: 1.0,
                                rotation_deg: 0.0,
                                svg_path,
                                generate_3d_inlay: true,
                            });
                            added = true;
                        }

                        if added {
                            state.dirty = true;
                            (
                                format!(
                                    "{name} → {selected:?} · {:.1} × {:.1} mm",
                                    art.width_mm(),
                                    art.height_mm()
                                ),
                                false,
                            )
                        } else {
                            (format!("No face selected for {name}"), true)
                        }
                    }
                    Err(err) => (err, true),
                }
            }
            "glb" | "gltf" | "stl" => {
                staging::clear_staging(&mut commands, &roots);
                match staging::import_model(
                    path_buf,
                    &mut commands,
                    &mut meshes,
                    &staging_material,
                    &asset_server,
                ) {
                    Ok(model) => {
                        state.staging_name = Some(model.clone());
                        (format!("Staged {model}"), false)
                    }
                    Err(err) => (err, true),
                }
            }
            _ => (format!("Unsupported file: {name}"), true),
        };
        state.status = Some((message, is_error));
    }
}
