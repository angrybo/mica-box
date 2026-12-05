//! Production export.
//!
//! ```text
//! <output>/
//!   laser/                     acrylic faces, cut-ready
//!     <face>_cut.svg           mm, 1:1, kerf-compensated, y-down
//!     all_panels.lbrn2         LightBurn project with every cut contour
//!   print_3d/                  printed faces + SVG inlays
//!     <face>.stl               panel as printed (Z = thickness, flat on the bed)
//!     inlay_<face>_<n>.stl     press-fit insert for an SVG cutout
//!     <project>.3mf            all printed objects, laid out on the plate
//!   project_spec.json          the exact BoxSpec that produced the rest
//!   README.txt                 settings + what to check before cutting
//! ```
//!
//! **Kerf direction matters.** A hole is cut with the path offset *outward* by
//! `kerf/2` (the beam eats half a kerf on each side, so the finished hole lands
//! on the drawn line); the part's outer boundary is offset *inward* by `kerf/2`
//! for the same reason. Getting this backwards produces parts that are
//! 0.15 mm oversize everywhere.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use clipper2_rust::{inflate_paths_d, EndType, JoinType, PathsD, Point};

use crate::geometry::{build_inlay_meshes, build_panel_mesh, RawMeshData};
use crate::solver::{SolvedBox, SolvedPanel};
use crate::spec::{BoxSpec, ExportMode, FaceConfig, FaceFeature2D, PanelMaterial};
use crate::svg_pipeline::SvgCache;

pub type Point2D = [f64; 2];
pub type Polygon2D = Vec<Point2D>;

#[derive(Debug, Clone, Default)]
pub struct ExportSummary {
    pub files: usize,
    pub laser_panels: usize,
    pub print_panels: usize,
    pub inlays: usize,
    pub warnings: Vec<String>,
}

impl ExportSummary {
    fn note(&mut self, message: impl Into<String>) {
        self.warnings.push(message.into());
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn export_project(
    spec: &BoxSpec,
    solved: &SolvedBox,
    output_path: &Path,
    mode: ExportMode,
) -> Result<ExportSummary, String> {
    let mut cache = SvgCache::default();
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut summary = ExportSummary::default();

    build_laser_files(spec, solved, &mut cache, &mut files, &mut summary);
    build_print_files(spec, solved, &mut cache, &mut files, &mut summary);

    files.insert(
        "project_spec.json".into(),
        serde_json::to_string_pretty(spec)
            .map_err(|err| err.to_string())?
            .into_bytes(),
    );
    files.insert("README.txt".into(), readme(spec, &summary).into_bytes());

    summary.files = files.len();

    match mode {
        ExportMode::Folder => {
            fs::create_dir_all(output_path).map_err(|err| err.to_string())?;
            for (name, bytes) in &files {
                let path = output_path.join(name);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(|err| err.to_string())?;
                }
                fs::write(&path, bytes).map_err(|err| format!("{}: {err}", path.display()))?;
            }
        }
        ExportMode::Zip => {
            let file = File::create(output_path).map_err(|err| err.to_string())?;
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            for (name, bytes) in &files {
                zip.start_file(name.as_str(), options)
                    .map_err(|err| err.to_string())?;
                zip.write_all(bytes).map_err(|err| err.to_string())?;
            }
            zip.finish().map_err(|err| err.to_string())?;
        }
    }

    Ok(summary)
}

// ---------------------------------------------------------------------------
// 2D laser geometry
// ---------------------------------------------------------------------------

/// Panel outline in local mm, centred, with the four joint reliefs cut out.
/// Counter-clockwise.
fn panel_outline(panel: &SolvedPanel, relief: f64) -> Polygon2D {
    let hw = panel.width * 0.5;
    let hh = panel.height * 0.5;
    let r = relief.clamp(0.0, hw.min(hh) * 0.9);

    vec![
        [-hw + r, -hh],
        [hw - r, -hh],
        [hw - r, -hh + r],
        [hw, -hh + r],
        [hw, hh - r],
        [hw - r, hh - r],
        [hw - r, hh],
        [-hw + r, hh],
        [-hw + r, hh - r],
        [-hw, hh - r],
        [-hw, -hh + r],
        [-hw + r, -hh + r],
    ]
}

fn offset_contours(contours: &[Polygon2D], delta: f64) -> Vec<Polygon2D> {
    if delta.abs() < 1e-9 {
        return contours.to_vec();
    }
    let paths: PathsD = contours
        .iter()
        .filter(|contour| contour.len() >= 3)
        .map(|contour| {
            contour
                .iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect::<Vec<_>>()
        })
        .collect();

    let inflated = inflate_paths_d(
        &paths,
        delta,
        JoinType::Miter,
        EndType::Polygon,
        2.0,
        4,
        0.01,
    );

    inflated
        .iter()
        .filter(|path| path.len() >= 3)
        .map(|path| path.iter().map(|p| [p.x, p.y]).collect())
        .collect()
}

fn circle(cx: f64, cy: f64, radius: f64, segments: usize) -> Polygon2D {
    (0..segments)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / segments as f64;
            [cx + radius * angle.cos(), cy + radius * angle.sin()]
        })
        .collect()
}

/// Every contour the laser must follow for one acrylic panel, in local mm.
/// Outer boundary first, then holes; all already kerf-compensated.
fn laser_contours(
    face: &FaceConfig,
    panel: &SolvedPanel,
    spec: &BoxSpec,
    cache: &mut SvgCache,
    summary: &mut ExportSummary,
) -> Vec<Polygon2D> {
    let kerf = spec.laser_kerf.max(0.0);
    let relief = spec.slot_depth + spec.fit_clearance;

    // Outer boundary: shrink by kerf/2 so the finished part is nominal size.
    let mut contours = offset_contours(&[panel_outline(panel, relief)], -kerf * 0.5);

    for feature in &face.features {
        match feature {
            FaceFeature2D::CutoutCircle { u, v, diameter } => {
                let radius = diameter * 0.5;
                if radius < 0.25 {
                    continue;
                }
                // Hole: grow by kerf/2 so the finished hole is nominal.
                contours.push(circle(*u, *v, radius + kerf * 0.5, 96));
            }
            FaceFeature2D::CutoutRect {
                u,
                v,
                width,
                height,
                ..
            } => {
                if *width < 0.5 || *height < 0.5 {
                    continue;
                }
                let hw = width * 0.5 + kerf * 0.5;
                let hh = height * 0.5 + kerf * 0.5;
                contours.push(vec![
                    [u - hw, v - hh],
                    [u + hw, v - hh],
                    [u + hw, v + hh],
                    [u - hw, v + hh],
                ]);
            }
            FaceFeature2D::SvgInlay {
                u,
                v,
                scale,
                rotation_deg,
                svg_path,
                ..
            } => match cache.load(svg_path, 0.05, spec.laser_kerf, spec.inlay_clearance) {
                Ok(processed) => {
                    // The pipeline already returns the +kerf/2 hole path.
                    let (sin, cos) = rotation_deg.to_radians().sin_cos();
                    for contour in &processed.laser_cut_paths {
                        contours.push(
                            contour
                                .iter()
                                .map(|p| {
                                    let x = p[0] * scale;
                                    let y = p[1] * scale;
                                    [u + x * cos - y * sin, v + x * sin + y * cos]
                                })
                                .collect(),
                        );
                    }
                }
                Err(err) => summary.note(format!("{:?}: {err}", face.id)),
            },
            FaceFeature2D::HardwareAsset { .. } => {}
        }
    }

    contours
}

fn paths_to_svg(contours: &[Polygon2D], width: f64, height: f64) -> String {
    // Panel-local (centred, y-up) -> SVG (bottom-left origin, y-down).
    let to_svg = |p: &Point2D| [p[0] + width * 0.5, height * 0.5 - p[1]];

    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}mm\" height=\"{height:.3}mm\" viewBox=\"0 0 {width:.3} {height:.3}\">\n"
    ));
    out.push_str("  <g fill=\"none\" stroke=\"#ff0000\" stroke-width=\"0.10\">\n");

    for contour in contours {
        if contour.len() < 3 {
            continue;
        }
        let mut d = String::new();
        for (i, point) in contour.iter().enumerate() {
            let [x, y] = to_svg(point);
            if i == 0 {
                d.push_str(&format!("M {x:.4} {y:.4}"));
            } else {
                d.push_str(&format!(" L {x:.4} {y:.4}"));
            }
        }
        d.push_str(" Z");
        out.push_str(&format!("    <path d=\"{d}\"/>\n"));
    }

    out.push_str("  </g>\n</svg>\n");
    out
}

// ---------------------------------------------------------------------------
// Laser files
// ---------------------------------------------------------------------------

fn build_laser_files(
    spec: &BoxSpec,
    solved: &SolvedBox,
    cache: &mut SvgCache,
    files: &mut BTreeMap<String, Vec<u8>>,
    summary: &mut ExportSummary,
) {
    let mut lbrn2_shapes = String::new();
    let mut origin_y = 10.0_f64;

    for face in &spec.faces {
        if face.material != PanelMaterial::AcrylicLaser || !face.visible {
            continue;
        }
        let Some(panel) = solved.panels.iter().find(|p| p.id == face.id) else {
            continue;
        };

        let contours = laser_contours(face, panel, spec, cache, summary);
        if contours.is_empty() {
            summary.note(format!("{:?}: no laser contours", face.id));
            continue;
        }

        files.insert(
            format!("laser/{:?}_cut.svg", face.id).to_lowercase(),
            paths_to_svg(&contours, panel.width, panel.height).into_bytes(),
        );
        summary.laser_panels += 1;

        // LightBurn: one shape per contour, panels stacked down the sheet.
        for contour in &contours {
            if contour.len() < 3 {
                continue;
            }
            lbrn2_shapes.push_str(&format!(
                "  <Shape Type=\"Path\" CutIndex=\"0\" W=\"{:.3}\" H=\"{:.3}\">\n",
                panel.width, panel.height
            ));
            lbrn2_shapes.push_str("    <XForm>1 0 0 1 0 0</XForm>\n");
            lbrn2_shapes.push_str("    <VertList>\n");
            for point in contour {
                let x = point[0] + panel.width * 0.5;
                let y = panel.height * 0.5 - point[1] + origin_y;
                lbrn2_shapes.push_str(&format!("      <V vx=\"{x:.3}\" vy=\"{y:.3}\"/>\n"));
            }
            lbrn2_shapes.push_str("    </VertList>\n  </Shape>\n");
        }

        origin_y += panel.height + 10.0;
        if origin_y > 600.0 {
            origin_y = 10.0;
        }
    }

    if summary.laser_panels == 0 {
        summary.note("no acrylic faces — laser/ is empty");
        return;
    }

    files.insert(
        "laser/all_panels.lbrn2".into(),
        lbrn2_document(spec, &lbrn2_shapes).into_bytes(),
    );
}

fn lbrn2_document(spec: &BoxSpec, shapes: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<LightBurnProject AppVersion="1.6.00" FormatVersion="1" MaterialHeight="0" MirrorX="False" MirrorY="False">
  <CutSetting type="Cut">
    <index Value="0"/>
    <name Value="Acrylic"/>
    <maxPower Value="70"/>
    <speed Value="12"/>
    <priority Value="0"/>
    <kerf Value="{kerf:.3}"/>
  </CutSetting>
{shapes}</LightBurnProject>
"#,
        kerf = spec.laser_kerf
    )
}

// ---------------------------------------------------------------------------
// Print files
// ---------------------------------------------------------------------------

fn build_print_files(
    spec: &BoxSpec,
    solved: &SolvedBox,
    cache: &mut SvgCache,
    files: &mut BTreeMap<String, Vec<u8>>,
    summary: &mut ExportSummary,
) {
    let mut objects: Vec<(String, RawMeshData)> = Vec::new();

    for face in &spec.faces {
        if face.material != PanelMaterial::Print3D || !face.visible {
            continue;
        }
        let Some(panel) = solved.panels.iter().find(|p| p.id == face.id) else {
            continue;
        };

        let mesh = build_panel_mesh(panel, &face.features, spec, cache);
        if mesh.is_empty() {
            summary.note(format!("{:?}: empty print mesh", face.id));
            continue;
        }

        files.insert(
            format!("print_3d/{:?}.stl", face.id).to_lowercase(),
            binary_stl(&mesh),
        );
        summary.print_panels += 1;

        if panel.width > 180.0 || panel.height > 180.0 {
            summary.note(format!(
                "{:?} is {:.0}x{:.0} mm — larger than the A1 mini plate",
                face.id, panel.width, panel.height
            ));
        }

        objects.push((format!("{:?}", face.id), mesh));

        for (name, inlay) in build_inlay_meshes(face, spec, cache) {
            files.insert(format!("print_3d/{name}.stl"), binary_stl(&inlay));
            summary.inlays += 1;
            objects.push((name, inlay));
        }
    }

    if objects.is_empty() {
        summary.note("no printed faces — print_3d/ is empty");
        return;
    }

    files.insert(
        format!("print_3d/{}.3mf", spec.name),
        three_mf(&objects),
    );
}

/// Binary STL, Z = up. Panel meshes are already built flat on the bed.
pub fn binary_stl(mesh: &RawMeshData) -> Vec<u8> {
    let mut out = Vec::with_capacity(84 + mesh.triangle_count() * 50);
    let mut header = [0u8; 80];
    let text = b"Acrylic Box Studio - mm";
    header[..text.len()].copy_from_slice(text);
    out.extend_from_slice(&header);
    out.extend_from_slice(&(mesh.triangle_count() as u32).to_le_bytes());

    for tri in mesh.indices.chunks_exact(3) {
        let a = mesh.positions[tri[0] as usize];
        let b = mesh.positions[tri[1] as usize];
        let c = mesh.positions[tri[2] as usize];
        let n = mesh.normals[tri[0] as usize];

        for value in [n[0], n[1], n[2]] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for vertex in [a, b, c] {
            for value in vertex {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }

    out
}

/// Minimal but valid 3MF: millimetre units, one object per part, parts laid out
/// left-to-right on the plate so the slicer does not stack them.
pub fn three_mf(objects: &[(String, RawMeshData)]) -> Vec<u8> {
    let mut resources = String::new();
    let mut build = String::new();

    let mut cursor_x = 10.0_f64;
    let mut cursor_y = 10.0_f64;
    let mut row_depth = 0.0_f64;

    for (index, (name, mesh)) in objects.iter().enumerate() {
        let id = index + 1;
        resources.push_str(&format!(
            "    <object id=\"{id}\" type=\"model\" name=\"{}\">\n      <mesh>\n        <vertices>\n",
            escape_xml(name)
        ));

        for p in &mesh.positions {
            resources.push_str(&format!(
                "          <vertex x=\"{:.4}\" y=\"{:.4}\" z=\"{:.4}\"/>\n",
                p[0], p[1], p[2]
            ));
        }
        resources.push_str("        </vertices>\n        <triangles>\n");
        for tri in mesh.indices.chunks_exact(3) {
            resources.push_str(&format!(
                "          <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>\n",
                tri[0], tri[1], tri[2]
            ));
        }
        resources.push_str("        </triangles>\n      </mesh>\n    </object>\n");

        // Shelf layout: parts are width x height in XY, thickness along Z.
        let (min, max) = mesh_bounds(mesh);
        let width = (max[0] - min[0]) as f64;
        let depth = (max[1] - min[1]) as f64;

        if cursor_x + width > 190.0 {
            cursor_x = 10.0;
            cursor_y += row_depth + 10.0;
            row_depth = 0.0;
        }

        let tx = cursor_x - min[0] as f64;
        let ty = cursor_y - min[1] as f64;
        build.push_str(&format!(
            "    <item objectid=\"{id}\" transform=\"1 0 0 0 1 0 0 0 1 {tx:.3} {ty:.3} 0\"/>\n"
        ));

        cursor_x += width + 10.0;
        row_depth = row_depth.max(depth);
    }

    let model = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n\
         \x20 <resources>\n{resources}  </resources>\n  <build>\n{build}  </build>\n</model>\n"
    );

    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
\x20 <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
\x20 <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\n\
</Types>\n";

    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
\x20 <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n\
</Relationships>\n";

    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            ("[Content_Types].xml", content_types.as_bytes()),
            ("_rels/.rels", rels.as_bytes()),
            ("3D/3dmodel.model", model.as_bytes()),
        ] {
            zip.start_file(name, options).expect("zip entry");
            zip.write_all(data).expect("zip write");
        }
        zip.finish().expect("zip finish");
    }

    buffer.into_inner()
}

fn mesh_bounds(mesh: &RawMeshData) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for p in &mesh.positions {
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    (min, max)
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// README
// ---------------------------------------------------------------------------

fn readme(spec: &BoxSpec, summary: &ExportSummary) -> String {
    let mut out = String::new();
    out.push_str(&format!("{} — export\n\n", spec.name));
    out.push_str(&format!(
        "Laser kerf {:.2} mm · fit clearance {:.2} mm · inlay clearance {:.2} mm · slot depth {:.1} mm\n\n",
        spec.laser_kerf, spec.fit_clearance, spec.inlay_clearance, spec.slot_depth
    ));
    out.push_str(&format!(
        "{} laser panels · {} printed panels · {} inlays\n\n",
        summary.laser_panels, summary.print_panels, summary.inlays
    ));
    out.push_str("laser/*.svg     mm, 1:1. Outer contour shrunk by kerf/2, holes grown by kerf/2.\n");
    out.push_str("laser/*.lbrn2   LightBurn project (best-effort schema: open once and verify).\n");
    out.push_str("print_3d/*.stl  Z = panel thickness, already flat on the bed.\n");
    out.push_str("print_3d/*.3mf  all printed parts on one plate, millimetre units.\n\n");

    if summary.warnings.is_empty() {
        out.push_str("No warnings.\n");
    } else {
        out.push_str("Warnings:\n");
        for warning in &summary.warnings {
            out.push_str(&format!("  - {warning}\n"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Kept for callers that only want the LightBurn document
// ---------------------------------------------------------------------------

pub fn generate_lbrn2_xml(solved: &SolvedBox) -> String {
    let shapes: String = solved
        .panels
        .iter()
        .filter(|p| p.material == PanelMaterial::AcrylicLaser)
        .map(|p| {
            format!(
                "  <Shape Type=\"Rect\" CutIndex=\"0\" W=\"{:.3}\" H=\"{:.3}\" Cr=\"0\">\n    <XForm>1 0 0 1 0 0</XForm>\n  </Shape>\n",
                p.width, p.height
            )
        })
        .collect();
    lbrn2_document(&BoxSpec::default(), &shapes)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solver::solve_box;

    #[test]
    fn panel_outline_has_four_reliefs() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let panel = &solved.panels[0];
        let outline = panel_outline(panel, 9.25);
        assert_eq!(outline.len(), 12);
        for p in &outline {
            assert!(p[0].abs() <= panel.width * 0.5 + 1e-6);
            assert!(p[1].abs() <= panel.height * 0.5 + 1e-6);
        }
    }

    #[test]
    fn laser_outer_contour_is_kerf_compensated_inward() {
        let mut spec = BoxSpec::default();
        spec.laser_kerf = 0.2;
        let solved = solve_box(&spec);
        let face = spec
            .faces
            .iter()
            .find(|f| f.id == solved.panels[0].id)
            .unwrap();
        let panel = &solved.panels[0];

        let mut cache = SvgCache::default();
        let mut summary = ExportSummary::default();
        let contours = laser_contours(face, panel, &spec, &mut cache, &mut summary);

        let outer_area: f64 = crate::svg_pipeline::signed_area(&contours[..1]).abs();
        let nominal = panel.width * panel.height;
        assert!(outer_area < nominal, "outer {outer_area} vs {nominal}");
    }

    #[test]
    fn stl_is_binary_and_self_consistent() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let panel = &solved.panels[0];
        let mut cache = SvgCache::default();
        let mesh = build_panel_mesh(panel, &[], &spec, &mut cache);
        let stl = binary_stl(&mesh);

        assert_eq!(stl.len(), 84 + mesh.triangle_count() * 50);
        let count = u32::from_le_bytes([stl[80], stl[81], stl[82], stl[83]]);
        assert_eq!(count as usize, mesh.triangle_count());
    }

    #[test]
    fn three_mf_is_a_readable_zip_with_millimetre_units() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let panel = &solved.panels[0];
        let mut cache = SvgCache::default();
        let mesh = build_panel_mesh(panel, &[], &spec, &mut cache);

        let bytes = three_mf(&[("Bottom".to_string(), mesh)]);
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
        let mut model = String::new();
        {
            let mut entry = archive.by_name("3D/3dmodel.model").expect("model entry");
            std::io::Read::read_to_string(&mut entry, &mut model).expect("read model");
        }
        assert!(model.contains("unit=\"millimeter\""));
        assert!(model.contains("<triangle "));
        assert!(model.contains("<item objectid=\"1\""));
    }

    #[test]
    fn folder_export_writes_every_advertised_file() {
        let spec = BoxSpec::default();
        let solved = solve_box(&spec);
        let dir = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../target/export-test-"
        ))
        .with_file_name(format!(
            "export-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let summary = export_project(&spec, &solved, &dir, ExportMode::Folder).unwrap();
        assert!(summary.laser_panels >= 1);
        assert!(summary.print_panels >= 1);

        for file in [
            "laser/front_cut.svg",
            "laser/all_panels.lbrn2",
            "print_3d/bottom.stl",
            "print_3d/display_box_v1.3mf",
            "project_spec.json",
            "README.txt",
        ] {
            assert!(dir.join(file).exists(), "missing {file}");
        }

        let svg = std::fs::read_to_string(dir.join("laser/front_cut.svg")).unwrap();
        assert!(svg.contains("<path d=\"M "));
        assert!(svg.contains("mm\""));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
