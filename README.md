# Acrylic Box Studio — Master Architecture & Implementation Plan (v1.0)

**Acrylic Box Studio** là ứng dụng desktop độc lập viết bằng **100% Rust** chuyên thiết kế hộp trưng bày lai ghép (**Hybrid Laser-Cut Acrylic + 3D Printed Joints/Panels**) tối ưu cho **Bambu Lab A1 mini (180×180×180 mm, AMS)** và máy cắt laser (**LightBurn `.lbrn2` / `SVG` / `DXF`**).

---

## 1. End-to-End Workflow (5 Giai đoạn)
1. **Global Parametric Setup:** Nhập kích thước lọt lòng (`Inner W × D × H`), chọn kiểu ngàm mặc định (`U-Channel 3-Way`, `L-Bracket`, `Magnetic Lid 8×3mm`, `Hinged Door`), khe hở lắp ghép (`fit_clearance`) và mạch cắt laser (`kerf`).
2. **Per-Face Material & Auto-Adjustment:** Click chọn từng mặt trong 6 mặt (`Top`, `Bottom`, `Front`, `Back`, `Left`, `Right`) để đổi qua lại giữa **Acrylic (Laser)** và **3D Print (AMS)**. Khi tăng/giảm độ dày 1 mặt, `solver.rs` tự động tính lại kích thước các mặt còn lại và độ rộng 3 rãnh độc lập trên từng khối góc.
3. **Face Isolate Mode (2D/2.5D):** Tách riêng 1 mặt ra mặt phẳng tọa độ cục bộ `(u, v)` để:
   - Đục lỗ cơ bản (tròn, vuông, lỗ ốc M3).
   - Import `.svg` (qua `usvg` + `lyon_geom`) tạo lỗ cắt laser trên mica và sinh tự động chi tiết in 3D lắp ngược khớp vào (`inlay_clearance` qua `i_overlay`).
   - Gắn **Hardware Assets 3 lớp** (vd: Bambu Lab `MH001` LED Kit trên trần, hoặc khung `Backlight + Diffuser` phía sau).
4. **Staging & Lighting Preview (Bevy PBR):** Import 3D model (`.glb`, `.stl`, `.obj`) thả vào bên trong hộp (không đi qua `manifold-rust` để giữ 60+ FPS), bật mô phỏng ánh sáng đèn trên & đèn nền sau để kiểm tra tỷ lệ và thẩm mỹ.
5. **Production Export (Folder hoặc `.zip`):** Xuất đồng bộ 2 thư mục `laser/` (`.lbrn2`, `.svg`, `.dxf`) và `print_3d/` (`.3mf` tách object/màu cho AMS, `.stl`, `test_coupon.3mf`), kèm `project_spec.json`.

---

## 2. Tech Stack & Official Links

| Layer | Engine / Crate | Role | Official Link |
| :--- | :--- | :--- | :--- |
| **3D Viewport & Lighting** | `bevy` | PBR rendering, acrylic glass shader, staging `.glb`, lights | https://github.com/bevyengine/bevy |
| **Desktop Studio UI** | `bevy_egui` + `egui_extras` | Adobe-style dark matte docked UI, SVG icons | https://github.com/vladbat00/bevy_egui |
| **Native File Dialogs** | `rfd` | Native Windows/macOS Open/Save/Folder dialogs | https://github.com/PolyMeilex/rfd |
| **3D Solid & Boolean** | `manifold-rust` | Watertight 3D CSG, U/L joints, extrude, asset cutouts | https://github.com/pca006132/manifold-rust |
| **2D Boolean & Offset** | `i_overlay` | 2D polygon clipping, laser kerf, 3D inlay clearance | https://github.com/iShape-Rust/iOverlay |
| **SVG Parser & Flattener** | `usvg` + `lyon_geom` | Industry-standard SVG parsing & Bézier flattening | https://github.com/linebender/resvg |
| **3D Import (Staging)** | `gltf` / `stl_io` / `tobj` | Load external `.glb`, `.stl`, `.obj` into Bevy scene | https://crates.io/crates/gltf |
| **3D Export (AMS)** | `lib3mf-core` / `stl_io` | Multi-object/multi-color `.3mf` for Bambu Studio & `.stl` | https://crates.io/crates/lib3mf-core |
| **Laser & Zip Export** | `quick-xml`, `svg`, `dxf`, `zip` | LightBurn `.lbrn2`, `.svg`, `.dxf`, and `.zip` packaging | https://crates.io/crates/quick-xml |

---

## 3. Data Flow Architecture

```text
[User Input / bevy_egui]
        │  (Mutates BoxSpec Resource)
        ▼
[box-core::solver::solve_box]  ──► Outputs Vec<SolvedPanel> & Vec<SolvedJoint>
        │                          (Future-proof: v1 Rectangle, v2 Polygon/Organic)
        ├───────────────────────────────────────┐
        ▼                                       ▼
[box-core::svg_pipeline]                [box-core::geometry]
(usvg -> lyon_geom -> i_overlay)        (manifold-rust 3D CSG)
  • Kerf offset (+0.15mm)                 • 3-way U/L Corner Joints
  • Inlay offset (-0.20mm)                • 3D Printed Panels + MH001 Cutout/Mount
        │                                       │
        ├───────────────────┬───────────────────┤
        ▼                   ▼                   ▼
[box-ui::bridge]    [box-core::exporter]  [box-core::exporter]
(Mesh -> Bevy PBR)  (laser/*.lbrn2, svg)  (print_3d/*.3mf, stl)
                            │                   │
                            └─────────┬─────────┘
                                      ▼
                            [Folder or .zip Archive]
```

---

## 4. Future-Proofing for v2 (N-gon Polygons & Organic Shapes)
- `BoxFootprint` is already modeled as an `enum` (`Rectangle`, `RegularPolygon`, `CustomOrganic`).
- `solver.rs` outputs dynamic `Vec<SolvedPanel>` and `Vec<SolvedJoint>` with explicit `angle_rad` (v1 = `90°`, v2 = arbitrary `θ`) instead of hardcoded 6-face structs.
- All face decorations (`FaceFeature2D`) are stored in local 2D `(u, v)` coordinates so SVG/Text/Assets work identically on any polygon face.
