# UI/UX Technical Specification — Adobe Dark Matte CAD Style

## 1. Color Palette (`box-ui/src/theme.rs`)
- `UI_PANEL_BG`: `#1E1E20` (`rgb(30, 30, 32)`) — Docked panels & menus
- `VIEWPORT_BG`: `#141416` (`rgb(20, 20, 22)`) — 3D / 2D Canvas background
- `BORDER_COLOR`: `#2E2E32` (`rgb(46, 46, 50)`) — 1px hairline dividers
- `TEXT_PRIMARY`: `#E6E6EB` (`rgb(230, 230, 235)`)
- `TEXT_MUTED`: `#8C8C91` (`rgb(140, 140, 145)`)
- `ACCENT_BLUE`: `#2680EB` (`rgb(38, 128, 235)`) — Active mode, selected face, primary CTA
- `ACCENT_ORANGE`: `#E25822` (`rgb(226, 88, 34)`) — Kerf/inlay highlight, active boolean/joint tool
- `STATUS_OK`: `#28A745` (`rgb(40, 167, 69)`) — Bambu A1 mini fit OK

## 2. Docked Studio Layout (`box-ui/src/layout.rs`)
1. **Top Bar (`36px`):** Menu (`File | Edit | View | Tools | Export`), Center Mode Switcher (`3D Box | Face Isolate | Staging & Light`), Right `Export` button.
2. **Left Toolbar (`44px`):** Vertical monochrome icon strip with tooltips (Select, Transform, Joint, Cutout, SVG Import, MH001 Asset, Hinge/Latch).
3. **Right Inspector (`300px`):**
   - *Outliner / 6 Faces:* Tree with Eye (Visibility), Lock, and `ACR`/`3DP` badge.
   - *Transform & Dimensions:* `W`, `D`, `H`, `Thickness` drag-values (mm).
   - *Joint & Tolerance:* Joint preset dropdown, `Kerf Offset`, `Inlay Clearance`, `Fit Clearance`.
4. **Bottom Status Bar (`24px`):** `Bambu A1 mini (180x180): OK/WARN`, `Kerf: 0.15mm`, `Mesh: Manifold`, `XYZ`.
