use bevy_egui::egui::{self, Color32, Rounding, Stroke, Visuals};

pub const UI_PANEL_BG: Color32 = Color32::from_rgb(30, 30, 32);     // #1E1E20
pub const BORDER_COLOR: Color32 = Color32::from_rgb(46, 46, 50);    // #2E2E32
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 230, 235); // #E6E6EB
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(38, 128, 235);   // #2680EB
pub const ACCENT_ORANGE: Color32 = Color32::from_rgb(226, 88, 34);  // #E25822
pub const STATUS_OK: Color32 = Color32::from_rgb(40, 167, 69);      // #28A745

pub fn apply_adobe_dark_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = UI_PANEL_BG;
    visuals.window_fill = UI_PANEL_BG;
    visuals.window_rounding = Rounding::same(4.0);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_COLOR);
    visuals.selection.bg_fill = ACCENT_BLUE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_COLOR);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    ctx.set_visuals(visuals);
}
