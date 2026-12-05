//! Docked Adobe-dark CAD shell.
//!
//! `AppState` is the single mutable app state of STEP 1 and the only thing
//! `bridge.rs` reads. Every `egui` call lives in this file — `box-core` never
//! sees a widget.

use crate::theme;
use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts};
use box_core::exporter::export_project;
use box_core::solver::{solve_box, SolvedBox};
use box_core::spec::{
    BoxFootprint, BoxSpec, ExportMode, FaceFeature2D, FaceId, JointProfile, PanelMaterial,
};

/// `TEXT_MUTED` from `UI_UX_SPEC.md` (§1). Kept local so `theme.rs` stays the
/// minimal palette module the spec describes.
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(140, 140, 145);
const TOOLBAR_W: f32 = 46.0;
const INSPECTOR_W: f32 = 302.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditorMode {
    #[default]
    Box3D,
    FaceIsolate,
    StagingLight,
}

impl EditorMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Box3D => "3D Box",
            Self::FaceIsolate => "Face Isolate",
            Self::StagingLight => "Staging & Light",
        }
    }
}

/// Result of the last CSG rebuild, surfaced in the status bar.
#[derive(Debug, Clone, Copy, Default)]
pub struct MeshStats {
    pub panels: usize,
    pub joints: usize,
    pub triangles: usize,
    pub build_ms: f32,
}

#[derive(Resource)]
pub struct AppState {
    pub spec: BoxSpec,
    /// Cached solve. Refreshed by `bridge::sync_preview_meshes` in the same
    /// frame an inspector edit sets `dirty`, so preview and readouts agree.
    pub solved: SolvedBox,
    pub mode: EditorMode,
    pub selected_face: FaceId,
    /// Set by any inspector edit; consumed by the mesh bridge in that frame.
    pub dirty: bool,
    /// Central rect left over by the docked panels (the 3D viewport).
    pub viewport_rect: Option<egui::Rect>,
    pub ui_wants_pointer: bool,
    pub pointer_pos: Option<egui::Pos2>,
    /// One-shot request from `View > Frame box`; consumed by the camera system.
    pub frame_request: bool,
    /// Wheel zoom multiplier used by the orthographic Face Isolate view.
    pub isolate_zoom: f32,
    /// MH001 LED bar over the top of the case.
    pub mh001_on: bool,
    pub mh001_power: f32,
    /// Backlight diffuser behind the case.
    pub backlight_on: bool,
    pub backlight_power: f32,
    /// Name of the currently staged preview model, if any.
    pub staging_name: Option<String>,
    pub staging_clear_request: bool,
    pub status: Option<(String, bool)>,
    pub mesh_stats: MeshStats,
}

impl Default for AppState {
    fn default() -> Self {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        Self {
            spec,
            solved,
            mode: EditorMode::Box3D,
            selected_face: FaceId::Front,
            dirty: true,
            viewport_rect: None,
            ui_wants_pointer: false,
            pointer_pos: None,
            frame_request: false,
            isolate_zoom: 1.0,
            mh001_on: true,
            mh001_power: 0.75,
            backlight_on: true,
            backlight_power: 0.45,
            staging_name: None,
            staging_clear_request: false,
            status: Some((
                "Ready · drag in the viewport to orbit, wheel to zoom".into(),
                false,
            )),
            mesh_stats: MeshStats::default(),
        }
    }
}

impl AppState {
    /// True when the cursor sits in the 3D viewport and not on a docked panel.
    pub fn pointer_in_viewport(&self) -> bool {
        match (self.viewport_rect, self.pointer_pos) {
            (Some(rect), Some(pos)) => rect.contains(pos),
            _ => false,
        }
    }
}

pub fn draw_studio_ui(
    mut contexts: EguiContexts,
    mut state: ResMut<AppState>,
    mut exit: EventWriter<AppExit>,
) {
    let ctx = contexts.ctx_mut();
    theme::apply_adobe_dark_theme(ctx);

    let state = &mut *state;
    let mut dirty = false;

    // Panel order defines the dock: top/bottom span the full width, the side
    // rails then fill the height between them (matches the UI mockup).
    top_bar(ctx, state, &mut dirty, &mut exit);
    status_bar(ctx, state);
    tool_strip(ctx, state);
    inspector(ctx, state, &mut dirty);
    mode_switcher(ctx, state);

    // Must be read after every panel exists: `available_rect` is what the
    // docked panels left over, i.e. the real 3D viewport. Do NOT add a
    // CentralPanel — it would consume `unused_rect` and make
    // `wants_pointer_input()` permanently true over the viewport.
    let viewport = ctx.available_rect();
    state.viewport_rect = Some(viewport);
    state.ui_wants_pointer = ctx.wants_pointer_input();
    state.pointer_pos = ctx.input(|i| i.pointer.hover_pos());

    viewport_hud(ctx, state, viewport);

    state.dirty |= dirty;
}

// ---------------------------------------------------------------------------
// Top bar
// ---------------------------------------------------------------------------

fn top_bar(
    ctx: &egui::Context,
    state: &mut AppState,
    dirty: &mut bool,
    exit: &mut EventWriter<AppExit>,
) {
    egui::TopBottomPanel::top("top_bar")
        .exact_height(38.0)
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("New box (reset spec)").clicked() {
                        state.spec = BoxSpec::default();
                        state.selected_face = FaceId::Front;
                        *dirty = true;
                        state.status = Some(("Reset to default spec".into(), false));
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Export .zip…").clicked() {
                        export_with_dialog(state, ExportMode::Zip);
                        ui.close_menu();
                    }
                    if ui.button("Export folder…").clicked() {
                        export_with_dialog(state, ExportMode::Folder);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Quit").clicked() {
                        exit.send(AppExit::Success);
                    }
                });

                ui.menu_button("Edit", |ui| {
                    if ui.button("Reset tolerances").clicked() {
                        let defaults = BoxSpec::default();
                        state.spec.fit_clearance = defaults.fit_clearance;
                        state.spec.laser_kerf = defaults.laser_kerf;
                        state.spec.inlay_clearance = defaults.inlay_clearance;
                        *dirty = true;
                        ui.close_menu();
                    }
                });

                ui.menu_button("View", |ui| {
                    if ui.button("Frame box  (F)").clicked() {
                        state.frame_request = true;
                        ui.close_menu();
                    }
                });

                ui.menu_button("Tools", |ui| {
                    ui.add_enabled(false, egui::Button::new("Boolean cutouts — STEP 2"));
                    ui.add_enabled(false, egui::Button::new("SVG inlay — STEP 3"));
                    ui.add_enabled(false, egui::Button::new("MH001 lighting — STEP 4"));
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let export = egui::Button::new(
                        egui::RichText::new("  Export  ")
                            .strong()
                            .color(egui::Color32::WHITE),
                    )
                    .fill(theme::ACCENT_BLUE)
                    .rounding(4.0);
                    if ui.add(export).clicked() {
                        export_with_dialog(state, ExportMode::Zip);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(&state.spec.name)
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
            });
        });
}

// ---------------------------------------------------------------------------
// Left tool strip
// ---------------------------------------------------------------------------

const TOOLS: [(&str, &str); 7] = [
    ("S", "Select / Orbit — drag in the viewport"),
    ("T", "Transform"),
    ("J", "Joint editor (STEP 2)"),
    ("B", "Boolean cutout (STEP 2)"),
    ("V", "SVG inlay import (STEP 3)"),
    ("L", "MH001 LED asset (STEP 4)"),
    ("H", "Hinge / latch (v2)"),
];

fn tool_strip(ctx: &egui::Context, state: &mut AppState) {
    egui::SidePanel::left("tool_strip")
        .exact_width(TOOLBAR_W)
        .resizable(false)
        .show(ctx, |ui| {
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                for (icon, tooltip) in TOOLS {
                    let button = egui::Button::new(egui::RichText::new(icon).size(13.0))
                        .rounding(4.0)
                        .min_size(egui::vec2(32.0, 32.0));
                    if ui.add(button).on_hover_text(tooltip).clicked() {
                        state.status = Some((tooltip.to_string(), false));
                    }
                    ui.add_space(4.0);
                }
            });
        });
}

// ---------------------------------------------------------------------------
// Right inspector
// ---------------------------------------------------------------------------

fn inspector(ctx: &egui::Context, state: &mut AppState, dirty: &mut bool) {
    egui::SidePanel::right("inspector")
        .exact_width(INSPECTOR_W)
        .resizable(true)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    ui.spacing_mut().interact_size.x = 88.0;

                    faces_section(ui, state, dirty);
                    dimensions_section(ui, state, dirty);
                    selected_face_section(ui, state, dirty);
                    cutouts_section(ui, state, dirty);
                    joint_section(ui, state, dirty);
                    lighting_section(ui, state);
                    staging_section(ui, state);
                    export_section(ui, state);
                    ui.add_space(16.0);
                });
        });
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(text).size(10.0).strong().color(TEXT_MUTED));
    ui.separator();
}

fn faces_section(ui: &mut egui::Ui, state: &mut AppState, dirty: &mut bool) {
    section_title(ui, "OUTLINER / 6 FACES");

    let current = state.selected_face;
    let mut picked = current;

    for face in &mut state.spec.faces {
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut face.visible, "")
                .on_hover_text("Show / hide this panel")
                .changed()
            {
                *dirty = true;
            }

            let (badge, color) = match face.material {
                PanelMaterial::AcrylicLaser => ("ACR", theme::ACCENT_BLUE),
                PanelMaterial::Print3D => ("3DP", theme::ACCENT_ORANGE),
            };

            if ui
                .selectable_label(current == face.id, face_name(face.id))
                .clicked()
            {
                picked = face.id;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(badge)
                        .size(9.5)
                        .strong()
                        .color(color),
                );
                ui.label(
                    egui::RichText::new(format!("{:.1} mm", face.thickness))
                        .size(9.5)
                        .color(TEXT_MUTED),
                );
            });
        });
    }

    state.selected_face = picked;
}

fn dimensions_section(ui: &mut egui::Ui, state: &mut AppState, dirty: &mut bool) {
    section_title(ui, "DIMENSIONS / INNER mm");

    if let BoxFootprint::Rectangle { width, depth } = &mut state.spec.footprint {
        ui.horizontal(|ui| {
            ui.label("W");
            if ui
                .add(
                    egui::DragValue::new(width)
                        .speed(0.5)
                        .range(20.0..=600.0)
                        .suffix(" mm"),
                )
                .changed()
            {
                *dirty = true;
            }
            ui.label("D");
            if ui
                .add(
                    egui::DragValue::new(depth)
                        .speed(0.5)
                        .range(20.0..=600.0)
                        .suffix(" mm"),
                )
                .changed()
            {
                *dirty = true;
            }
        });
    }

    ui.horizontal(|ui| {
        ui.label("H");
        if ui
            .add(
                egui::DragValue::new(&mut state.spec.inner_height)
                    .speed(0.5)
                    .range(20.0..=600.0)
                    .suffix(" mm"),
            )
            .changed()
        {
            *dirty = true;
        }
    });
}

fn selected_face_section(ui: &mut egui::Ui, state: &mut AppState, dirty: &mut bool) {
    section_title(ui, "SELECTED FACE");
    let id = state.selected_face;

    if let Some(panel) = state.solved.panels.iter().find(|p| p.id == id) {
        ui.label(
            egui::RichText::new(format!(
                "{} · {:.2} × {:.2} mm · slot {:.2} mm",
                face_name(id),
                panel.width,
                panel.height,
                panel.required_slot_width
            ))
            .size(9.5)
            .color(TEXT_MUTED),
        );
    }

    if let Some(face) = state.spec.faces.iter_mut().find(|f| f.id == id) {
        ui.horizontal(|ui| {
            let acrylic = face.material == PanelMaterial::AcrylicLaser;
            if ui.selectable_label(acrylic, "Acrylic (laser)").clicked() {
                face.material = PanelMaterial::AcrylicLaser;
                *dirty = true;
            }
            if ui.selectable_label(!acrylic, "3D print").clicked() {
                face.material = PanelMaterial::Print3D;
                *dirty = true;
            }
        });

        ui.horizontal(|ui| {
            ui.label("Thickness");
            if ui
                .add(
                    egui::DragValue::new(&mut face.thickness)
                        .speed(0.1)
                        .range(0.8..=20.0)
                        .suffix(" mm"),
                )
                .changed()
            {
                *dirty = true;
            }
        });

        if ui
            .checkbox(&mut face.is_hinged_door, "Hinged door (extra door gap)")
            .changed()
        {
            *dirty = true;
        }
    }
}

fn cutouts_section(ui: &mut egui::Ui, state: &mut AppState, dirty: &mut bool) {
    section_title(ui, "CUTOUTS / LOCAL u,v");

    let id = state.selected_face;
    // Copy the cut parameters before borrowing `faces`; the importer below
    // validates the file against the same settings the mesher will use.
    let kerf = state.spec.laser_kerf;
    let inlay_clearance = state.spec.inlay_clearance;
    let Some(face) = state.spec.faces.iter_mut().find(|f| f.id == id) else {
        return;
    };

    ui.horizontal(|ui| {
        if ui.button("+ circle").clicked() {
            face.features.push(FaceFeature2D::CutoutCircle {
                u: 0.0,
                v: 0.0,
                diameter: 20.0,
            });
            *dirty = true;
        }
        if ui.button("+ rect").clicked() {
            face.features.push(FaceFeature2D::CutoutRect {
                u: 0.0,
                v: 0.0,
                width: 40.0,
                height: 24.0,
                corner_radius: 0.0,
            });
            *dirty = true;
        }
        if ui.button("+ svg…").clicked() {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("SVG", &["svg"])
                .pick_file()
            {
                let svg_path = path.to_string_lossy().into_owned();
                match box_core::svg_pipeline::process_svg_file(
                    &svg_path,
                    0.05,
                    kerf,
                    inlay_clearance,
                ) {
                    Ok(art) => {
                        face.features.push(FaceFeature2D::SvgInlay {
                            u: 0.0,
                            v: 0.0,
                            scale: 1.0,
                            rotation_deg: 0.0,
                            svg_path,
                            generate_3d_inlay: true,
                        });
                        *dirty = true;
                        state.status = Some((
                            format!(
                                "SVG imported · {:.1} × {:.1} mm · kerf {:.2} · inlay {:.2}",
                                art.width_mm(),
                                art.height_mm(),
                                kerf,
                                inlay_clearance
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        state.status = Some((err, true));
                    }
                }
            }
        }
    });

    if face.features.is_empty() {
        ui.label(
            egui::RichText::new("none · u,v are mm from the panel centre")
                .size(9.5)
                .color(TEXT_MUTED),
        );
    }

    let mut remove = None;
    for (index, feature) in face.features.iter_mut().enumerate() {
        let mut remove_here = false;

        match feature {
            FaceFeature2D::CutoutCircle { u, v, diameter } => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.x = 54.0;
                    ui.label(
                        egui::RichText::new("circle")
                            .size(9.0)
                            .color(theme::ACCENT_ORANGE),
                    );
                    cutout_param(ui, "u", u, dirty);
                    cutout_param(ui, "v", v, dirty);
                    cutout_param(ui, "d", diameter, dirty);
                    remove_here = ui.small_button("x").on_hover_text("Remove feature").clicked();
                });
            }
            FaceFeature2D::CutoutRect {
                u,
                v,
                width,
                height,
                ..
            } => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.x = 44.0;
                    ui.label(
                        egui::RichText::new("rect")
                            .size(9.0)
                            .color(theme::ACCENT_ORANGE),
                    );
                    cutout_param(ui, "u", u, dirty);
                    cutout_param(ui, "v", v, dirty);
                    cutout_param(ui, "w", width, dirty);
                    cutout_param(ui, "h", height, dirty);
                    remove_here = ui.small_button("x").on_hover_text("Remove feature").clicked();
                });
            }
            FaceFeature2D::SvgInlay {
                u,
                v,
                scale,
                rotation_deg,
                svg_path,
                ..
            } => {
                let full = std::path::Path::new(svg_path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| svg_path.clone());
                let shown: String = if full.chars().count() > 18 {
                    format!("{}…", full.chars().take(17).collect::<String>())
                } else {
                    full
                };

                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(shown).size(9.0).color(theme::ACCENT_BLUE));
                    remove_here = ui.small_button("x").on_hover_text("Remove feature").clicked();
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.x = 42.0;
                    cutout_param(ui, "u", u, dirty);
                    cutout_param(ui, "v", v, dirty);
                    cutout_param(ui, "s", scale, dirty);
                    cutout_param(ui, "r", rotation_deg, dirty);
                });
            }
            FaceFeature2D::HardwareAsset { asset_id, .. } => {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(asset_id.as_str())
                            .size(9.0)
                            .color(theme::ACCENT_BLUE),
                    );
                    remove_here = ui.small_button("x").on_hover_text("Remove feature").clicked();
                });
            }
        }

        if remove_here {
            remove = Some(index);
        }
    }

    if let Some(index) = remove {
        face.features.remove(index);
        *dirty = true;
    }
}

fn cutout_param(ui: &mut egui::Ui, label: &str, value: &mut f64, dirty: &mut bool) {
    ui.label(egui::RichText::new(label).size(9.0).color(TEXT_MUTED));
    if ui
        .add(egui::DragValue::new(value).speed(0.5).max_decimals(1))
        .changed()
    {
        *dirty = true;
    }
}

fn joint_section(ui: &mut egui::Ui, state: &mut AppState, dirty: &mut bool) {
    section_title(ui, "JOINT & TOLERANCE");

    ui.horizontal(|ui| {
        ui.label("Profile");
        egui::ComboBox::from_id_source("joint_profile")
            .selected_text(joint_label(state.spec.joint_profile))
            .show_ui(ui, |ui| {
                for profile in [
                    JointProfile::UChannel3Way,
                    JointProfile::LBracketBase,
                    JointProfile::MagneticLid,
                    JointProfile::HingedDoor,
                ] {
                    if ui
                        .selectable_value(
                            &mut state.spec.joint_profile,
                            profile,
                            joint_label(profile),
                        )
                        .changed()
                    {
                        *dirty = true;
                    }
                }
            });
    });

    param_row(
        ui,
        "Fit clearance",
        &mut state.spec.fit_clearance,
        0.01,
        0.0..=2.0,
        dirty,
    );
    param_row(
        ui,
        "Laser kerf",
        &mut state.spec.laser_kerf,
        0.01,
        0.0..=1.0,
        dirty,
    );
    param_row(
        ui,
        "Inlay clearance",
        &mut state.spec.inlay_clearance,
        0.01,
        0.0..=1.0,
        dirty,
    );
    param_row(
        ui,
        "Slot depth",
        &mut state.spec.slot_depth,
        0.25,
        2.0..=30.0,
        dirty,
    );
    param_row(
        ui,
        "Joint wall",
        &mut state.spec.joint_wall,
        0.1,
        0.8..=8.0,
        dirty,
    );
}

fn param_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f64,
    speed: f64,
    range: std::ops::RangeInclusive<f64>,
    dirty: &mut bool,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::DragValue::new(value)
                        .speed(speed)
                        .range(range)
                        .suffix(" mm"),
                )
                .changed()
            {
                *dirty = true;
            }
        });
    });
}

fn lighting_section(ui: &mut egui::Ui, state: &mut AppState) {
    section_title(ui, "LIGHTING");

    ui.checkbox(&mut state.mh001_on, "MH001 LED bar (overhead)");
    if state.mh001_on {
        ui.add(
            egui::Slider::new(&mut state.mh001_power, 0.0..=1.0)
                .show_value(false)
                .text("power"),
        );
    }

    ui.checkbox(&mut state.backlight_on, "Backlight diffuser");
    if state.backlight_on {
        ui.add(
            egui::Slider::new(&mut state.backlight_power, 0.0..=1.0)
                .show_value(false)
                .text("power"),
        );
    }

    ui.label(
        egui::RichText::new("preview only · hardware is not exported")
            .size(9.0)
            .color(TEXT_MUTED),
    );
}

fn staging_section(ui: &mut egui::Ui, state: &mut AppState) {
    section_title(ui, "STAGING MODEL");

    let staged = state.staging_name.clone();
    match staged {
        Some(name) => {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(name.as_str())
                        .size(9.5)
                        .color(theme::ACCENT_BLUE),
                );
                if ui.small_button("clear").clicked() {
                    state.staging_clear_request = true;
                    state.staging_name = None;
                }
            });
        }
        None => {
            ui.label(
                egui::RichText::new("drop a .glb / .stl into the window")
                    .size(9.5)
                    .color(TEXT_MUTED),
            );
        }
    }
}

fn export_section(ui: &mut egui::Ui, state: &mut AppState) {
    section_title(ui, "EXPORT");
    ui.horizontal(|ui| {
        if ui.button("Folder…").clicked() {
            export_with_dialog(state, ExportMode::Folder);
        }
        if ui.button("Zip…").clicked() {
            export_with_dialog(state, ExportMode::Zip);
        }
    });
    ui.label(
        egui::RichText::new("laser/*.lbrn2 + print_3d/*.3mf + project_spec.json")
            .size(9.0)
            .color(TEXT_MUTED),
    );
}

fn export_with_dialog(state: &mut AppState, mode: ExportMode) {
    let dialog = rfd::FileDialog::new();
    let picked = match mode {
        ExportMode::Zip => dialog
            .set_file_name(format!("{}.zip", state.spec.name))
            .add_filter("Zip archive", &["zip"])
            .save_file(),
        ExportMode::Folder => dialog.pick_folder(),
    };

    let Some(path) = picked else {
        state.status = Some(("Export cancelled".into(), false));
        return;
    };

    let result = export_project(&state.spec, &state.solved, &path, mode);
    state.status = Some(match result {
        Ok(summary) => {
            let warn = if summary.warnings.is_empty() {
                String::new()
            } else {
                format!(" · {} warning(s), see README", summary.warnings.len())
            };
            (
                format!(
                    "{} files · {} laser · {} print · {} inlays{}",
                    summary.files,
                    summary.laser_panels,
                    summary.print_panels,
                    summary.inlays,
                    warn
                ),
                false,
            )
        }
        Err(err) => (format!("Export failed: {err}"), true),
    });
}

// ---------------------------------------------------------------------------
// Status bar, mode switcher, viewport HUD
// ---------------------------------------------------------------------------

fn status_bar(ctx: &egui::Context, state: &AppState) {
    egui::TopBottomPanel::bottom("status_bar")
        .exact_height(24.0)
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                let (fit_text, fit_color) = if state.solved.fits_a1_mini {
                    ("Bambu A1 mini 180×180: OK", theme::STATUS_OK)
                } else {
                    ("Bambu A1 mini: SPLIT NEEDED", theme::ACCENT_ORANGE)
                };
                ui.label(egui::RichText::new(fit_text).size(10.5).color(fit_color));
                ui.separator();
                ui.label(
                    egui::RichText::new(format!(
                        "Outer {:.1} × {:.1} × {:.1} mm",
                        state.solved.outer_dims[0],
                        state.solved.outer_dims[1],
                        state.solved.outer_dims[2]
                    ))
                    .size(10.5)
                    .color(TEXT_MUTED),
                );
                ui.separator();
                ui.label(
                    egui::RichText::new(format!("Kerf {:.2} mm", state.spec.laser_kerf))
                        .size(10.5)
                        .color(TEXT_MUTED),
                );
                ui.separator();
                ui.label(
                    egui::RichText::new(format!(
                        "Mesh: {} panels · {} joints · {} tris · {:.0} ms",
                        state.mesh_stats.panels,
                        state.mesh_stats.joints,
                        state.mesh_stats.triangles,
                        state.mesh_stats.build_ms
                    ))
                    .size(10.5)
                    .color(TEXT_MUTED),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some((message, is_error)) = &state.status {
                        let color = if *is_error {
                            theme::ACCENT_ORANGE
                        } else {
                            TEXT_MUTED
                        };
                        ui.label(egui::RichText::new(message).size(10.5).color(color));
                    }
                });
            });
        });
}

fn mode_switcher(ctx: &egui::Context, state: &mut AppState) {
    egui::Area::new(egui::Id::new("mode_switcher"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 6.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(24, 24, 26))
                .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_COLOR))
                .rounding(5.0)
                .inner_margin(egui::Margin::symmetric(3.0, 2.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for mode in [
                            EditorMode::Box3D,
                            EditorMode::FaceIsolate,
                            EditorMode::StagingLight,
                        ] {
                            let selected = state.mode == mode;
                            let text = egui::RichText::new(mode.label()).size(11.0);
                            if ui.add(egui::SelectableLabel::new(selected, text)).clicked() {
                                state.mode = mode;
                                state.status = Some(match mode {
                                    EditorMode::FaceIsolate => {
                                        state.isolate_zoom = 1.0;
                                        (
                                            format!(
                                                "Face Isolate · {} · orthographic",
                                                face_name(state.selected_face)
                                            ),
                                            false,
                                        )
                                    }
                                    EditorMode::Box3D => ("3D Box · perspective".to_string(), false),
                                    EditorMode::StagingLight => (
                                        "Staging & Light lands in STEP 4".to_string(),
                                        false,
                                    ),
                                });
                            }
                        }
                    });
                });
        });
}

fn viewport_hud(ctx: &egui::Context, state: &AppState, rect: egui::Rect) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("viewport_hud"),
    ));
    let dim = egui::Color32::from_rgb(92, 92, 98);

    painter.text(
        rect.left_top() + egui::vec2(14.0, 12.0),
        egui::Align2::LEFT_TOP,
        state.mode.label().to_uppercase(),
        egui::FontId::proportional(10.5),
        dim,
    );
    painter.text(
        rect.left_bottom() + egui::vec2(14.0, -10.0),
        egui::Align2::LEFT_BOTTOM,
        if state.mode == EditorMode::FaceIsolate {
            "wheel zoom · orthographic · pick a face in the outliner"
        } else {
            "LMB orbit · MMB / Shift+LMB pan · wheel zoom · F frame"
        },
        egui::FontId::proportional(10.5),
        dim,
    );
}

// ---------------------------------------------------------------------------
// Labels
// ---------------------------------------------------------------------------

fn face_name(id: FaceId) -> &'static str {
    match id {
        FaceId::Top => "Top",
        FaceId::Bottom => "Bottom",
        FaceId::Front => "Front",
        FaceId::Back => "Back",
        FaceId::Left => "Left",
        FaceId::Right => "Right",
    }
}

fn joint_label(profile: JointProfile) -> &'static str {
    match profile {
        JointProfile::UChannel3Way => "U-Channel 3-Way",
        JointProfile::LBracketBase => "L-Bracket Base",
        JointProfile::MagneticLid => "Magnetic Lid 8×3",
        JointProfile::HingedDoor => "Hinged Door",
    }
}
