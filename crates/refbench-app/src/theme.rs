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
/// Sky-blue fill for active toggles and the enabled primary CTA.
pub const SKY: Color32 = Color32::from_rgb(0x60, 0xA5, 0xFA);
/// Lighter sky-blue hover fill for toggles and the primary CTA.
pub const SKY_HOVER: Color32 = Color32::from_rgb(0x93, 0xC5, 0xFD);
/// Pressed sky-blue fill for toggles and the primary CTA.
pub const SKY_ACTIVE: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);
/// Dark label color on sky-blue fills.
pub const SKY_TEXT: Color32 = Color32::from_rgb(0x0B, 0x12, 0x20);
/// Muted cobalt-slate fill for a disabled primary CTA.
pub const CTA_DISABLED_FILL: Color32 = Color32::from_rgb(0x1E, 0x3A, 0x5F);
/// Muted slate label for a disabled primary CTA.
pub const CTA_DISABLED_TEXT: Color32 = Color32::from_rgb(0x94, 0xA3, 0xB8);
/// Deep Cobalt Blue for section headers such as MAIN MIX and BUS STEMS.
pub const SECTION_HEADING: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
/// Signed-in email in the header.
pub const HEADER_EMAIL: Color32 = Color32::from_rgb(0x93, 0xC5, 0xFD);
/// Neutral slate Sign Out chip fill.
pub const SIGN_OUT_FILL: Color32 = Color32::from_rgb(0x1E, 0x29, 0x3B);
/// Neutral slate Sign Out chip border.
pub const SIGN_OUT_STROKE: Color32 = Color32::from_rgb(0x47, 0x55, 0x69);
/// Neutral slate Sign Out chip label.
pub const SIGN_OUT_TEXT: Color32 = Color32::from_rgb(0xE2, 0xE8, 0xF0);
/// Shared button label size. egui's default Button style is 12.5 pt, which reads
/// smaller than the 14 pt segmented toggles.
pub const BUTTON_FONT_SIZE: f32 = 14.0;
/// Website `.btn` uses `border-radius: 8px`.
pub const BUTTON_CORNER_RADIUS: f32 = 8.0;
/// Plan and Sign Out chips stay pill-shaped.
pub const CHIP_CORNER_RADIUS: f32 = 999.0;
/// Horizontal padding that keeps short plan labels (`Pro`, `Free`) pill-shaped.
pub const PLAN_CHIP_PAD_X: f32 = 14.0;
/// Vertical padding for the plan chip.
pub const PLAN_CHIP_PAD_Y: f32 = 4.0;
/// Minimum plan-chip content width so the pill stays wider than it is tall.
pub const PLAN_CHIP_MIN_WIDTH: f32 = 52.0;
/// Plan-chip label size.
pub const PLAN_CHIP_FONT_SIZE: f32 = 12.0;

const TITLE_FONT: &[u8] = include_bytes!("../assets/LiberationSans-Bold.ttf");
const TITLE_FAMILY: &str = "refbench-title";

pub fn title_font() -> FontId {
    FontId::new(30.0, FontFamily::Name(TITLE_FAMILY.into()))
}

pub fn section_heading_font() -> FontId {
    FontId::new(14.0, FontFamily::Name(TITLE_FAMILY.into()))
}

/// Paint selected toggles and the enabled primary CTA in sky blue,
/// with a lighter hover fill, a pressed shade, and the shared amber hover outline.
pub fn apply_sky_button_visuals(visuals: &mut Visuals) {
    visuals.widgets.inactive.bg_fill = SKY;
    visuals.widgets.inactive.weak_bg_fill = SKY;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, SKY_TEXT);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, SKY);
    visuals.widgets.hovered.bg_fill = SKY_HOVER;
    visuals.widgets.hovered.weak_bg_fill = SKY_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, SKY_TEXT);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, AMBER);
    visuals.widgets.active.bg_fill = SKY_ACTIVE;
    visuals.widgets.active.weak_bg_fill = SKY_ACTIVE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, SKY_TEXT);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, AMBER);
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

    #[test]
    fn flipped_blues_palette_matches_the_v1_0_7_tokens() {
        assert_eq!(SKY, Color32::from_rgb(0x60, 0xA5, 0xFA));
        assert_eq!(SKY_HOVER, Color32::from_rgb(0x93, 0xC5, 0xFD));
        assert_eq!(SKY_ACTIVE, Color32::from_rgb(0x3B, 0x82, 0xF6));
        assert_eq!(SKY_TEXT, Color32::from_rgb(0x0B, 0x12, 0x20));
        assert_eq!(CTA_DISABLED_FILL, Color32::from_rgb(0x1E, 0x3A, 0x5F));
        assert_eq!(CTA_DISABLED_TEXT, Color32::from_rgb(0x94, 0xA3, 0xB8));
        assert_eq!(SECTION_HEADING, Color32::from_rgb(0x25, 0x63, 0xEB));
        assert_eq!(HEADER_EMAIL, Color32::from_rgb(0x93, 0xC5, 0xFD));
        assert_eq!(SIGN_OUT_FILL, Color32::from_rgb(0x1E, 0x29, 0x3B));
        assert_eq!(SIGN_OUT_STROKE, Color32::from_rgb(0x47, 0x55, 0x69));
        assert_eq!(SIGN_OUT_TEXT, Color32::from_rgb(0xE2, 0xE8, 0xF0));
        assert_eq!(AMBER, Color32::from_rgb(0xD4, 0xA0, 0x5A));
        assert_ne!(HEADER_EMAIL, OK);
        assert_ne!(SECTION_HEADING, CYAN);
        assert_ne!(SECTION_HEADING, SKY);
        assert_ne!(CTA_DISABLED_FILL, SKY);
        assert_ne!(CTA_DISABLED_TEXT, SKY_TEXT);
        assert_ne!(HEADER_EMAIL, SIGN_OUT_TEXT);
    }

    #[test]
    fn apply_keeps_the_amber_hover_outline_on_buttons_and_inputs() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let visuals = ctx.style().visuals.clone();
        assert_eq!(visuals.widgets.hovered.bg_stroke, Stroke::new(1.0, AMBER));
        assert_eq!(
            visuals.selection.bg_fill,
            Color32::from_rgba_unmultiplied(0xD4, 0xA0, 0x5A, 80)
        );
        assert_eq!(visuals.hyperlink_color, AMBER);
    }

    #[test]
    fn sky_button_visuals_use_dark_text_and_keep_the_amber_hover_outline() {
        let mut visuals = Visuals::dark();
        apply_sky_button_visuals(&mut visuals);
        assert_eq!(visuals.widgets.inactive.bg_fill, SKY);
        assert_eq!(visuals.widgets.inactive.weak_bg_fill, SKY);
        assert_eq!(visuals.widgets.inactive.fg_stroke.color, SKY_TEXT);
        assert_eq!(visuals.widgets.hovered.bg_fill, SKY_HOVER);
        assert_eq!(visuals.widgets.hovered.weak_bg_fill, SKY_HOVER);
        assert_eq!(visuals.widgets.hovered.fg_stroke.color, SKY_TEXT);
        assert_eq!(visuals.widgets.hovered.bg_stroke, Stroke::new(1.0, AMBER));
        assert_eq!(visuals.widgets.active.bg_fill, SKY_ACTIVE);
        assert_eq!(visuals.widgets.active.weak_bg_fill, SKY_ACTIVE);
        assert_eq!(visuals.widgets.active.fg_stroke.color, SKY_TEXT);
        assert_eq!(visuals.widgets.active.bg_stroke, Stroke::new(1.0, AMBER));
    }

    #[test]
    fn plan_chip_padding_keeps_short_labels_wider_than_they_are_tall() {
        assert_eq!(PLAN_CHIP_PAD_X, 14.0);
        assert_eq!(PLAN_CHIP_PAD_Y, 4.0);
        assert_eq!(PLAN_CHIP_MIN_WIDTH, 52.0);
        let estimated_height = PLAN_CHIP_FONT_SIZE + PLAN_CHIP_PAD_Y * 2.0;
        let estimated_min_width = PLAN_CHIP_MIN_WIDTH + PLAN_CHIP_PAD_X * 2.0;
        assert!(
            estimated_min_width > estimated_height,
            "plan chip min width {estimated_min_width} must exceed height {estimated_height}"
        );
        assert!(PLAN_CHIP_PAD_X > PLAN_CHIP_PAD_Y);
    }
}
