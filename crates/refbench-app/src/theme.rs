//! Dark-studio palette matching refbench.app CSS tokens.

use eframe::egui::{self, Color32, FontFamily, FontId, Stroke, Style, Visuals};

pub const BG: Color32 = Color32::from_rgb(0x0B, 0x0C, 0x0F);
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x18, 0x1F);
pub const BORDER: Color32 = Color32::from_rgb(0x34, 0x3B, 0x4B);
pub const ELEV: Color32 = Color32::from_rgb(0x1C, 0x20, 0x29);
pub const TEXT: Color32 = Color32::from_rgb(0xF4, 0xEB, 0xDD);
pub const MUTED: Color32 = Color32::from_rgb(0x9B, 0xA3, 0xB4);
pub const AMBER: Color32 = Color32::from_rgb(0xD4, 0xA0, 0x5A);
pub const CYAN: Color32 = Color32::from_rgb(0x38, 0xBD, 0xF8);
pub const OK: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
pub const CRITICAL: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);
/// Shared button label size. egui's default Button style is 12.5 pt, which reads
/// smaller than the 14 pt segmented toggles.
pub const BUTTON_FONT_SIZE: f32 = 14.0;
/// Website `.btn` uses `border-radius: 8px`.
pub const BUTTON_CORNER_RADIUS: f32 = 8.0;
/// Plan and Sign Out chips stay pill-shaped.
pub const CHIP_CORNER_RADIUS: f32 = 999.0;

const TITLE_FONT: &[u8] = include_bytes!("../assets/LiberationSans-Bold.ttf");
const TITLE_FAMILY: &str = "refbench-title";

pub fn title_font() -> FontId {
    FontId::new(30.0, FontFamily::Name(TITLE_FAMILY.into()))
}

pub fn section_heading_font() -> FontId {
    FontId::new(14.0, FontFamily::Name(TITLE_FAMILY.into()))
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);

    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = ELEV;
    visuals.faint_bg_color = PANEL;
    let button_rounding = egui::Rounding::same(BUTTON_CORNER_RADIUS);
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.rounding = button_rounding;
    visuals.widgets.inactive.bg_fill = ELEV;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.rounding = button_rounding;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x24, 0x2A, 0x36);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, AMBER);
    visuals.widgets.hovered.rounding = button_rounding;
    visuals.widgets.active.bg_fill = AMBER;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::from_rgb(0x14, 0x10, 0x0A));
    visuals.widgets.active.rounding = button_rounding;
    visuals.widgets.open.rounding = button_rounding;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0xD4, 0xA0, 0x5A, 80);
    visuals.hyperlink_color = AMBER;
    visuals.warn_fg_color = AMBER;
    visuals.error_fg_color = CRITICAL;
    ctx.set_visuals(visuals);

    let mut style: Style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style
        .text_styles
        .insert(egui::TextStyle::Heading, FontId::proportional(22.0));
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(14.0));
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::proportional(BUTTON_FONT_SIZE),
    );
    ctx.set_style(style);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        TITLE_FAMILY.to_owned(),
        egui::FontData::from_static(TITLE_FONT),
    );
    let mut title_family = vec![TITLE_FAMILY.to_owned()];
    if let Some(proportional) = fonts.families.get(&FontFamily::Proportional) {
        title_family.extend(proportional.iter().cloned());
    }
    fonts
        .families
        .insert(FontFamily::Name(TITLE_FAMILY.into()), title_family);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_sets_button_text_to_the_shared_larger_size() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let button = ctx
            .style()
            .text_styles
            .get(&egui::TextStyle::Button)
            .cloned()
            .expect("button text style");
        assert_eq!(button.size, BUTTON_FONT_SIZE);
        assert_eq!(BUTTON_FONT_SIZE, 14.0);
        assert!(BUTTON_FONT_SIZE > 12.5);
    }

    #[test]
    fn apply_rounds_buttons_to_the_website_radius() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let visuals = ctx.style().visuals.clone();
        let expected = egui::Rounding::same(BUTTON_CORNER_RADIUS);
        assert_eq!(visuals.widgets.inactive.rounding, expected);
        assert_eq!(visuals.widgets.hovered.rounding, expected);
        assert_eq!(visuals.widgets.active.rounding, expected);
        assert_eq!(BUTTON_CORNER_RADIUS, 8.0);
        assert_eq!(CHIP_CORNER_RADIUS, 999.0);
    }
}
