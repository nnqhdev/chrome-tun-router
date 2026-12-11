use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle};

pub fn accent(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(59, 130, 246)
    } else {
        Color32::from_rgb(37, 99, 235)
    }
}

pub fn apply_theme(ctx: &egui::Context) {
    ctx.all_styles_mut(configure_spacing_and_fonts);
    ctx.style_mut_of(egui::Theme::Light, |style| configure_visuals(style, false));
    ctx.style_mut_of(egui::Theme::Dark, |style| configure_visuals(style, true));
}

fn configure_spacing_and_fonts(style: &mut egui::Style) {
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(40.0, 28.0);
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.window_margin = Margin::same(16);

    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(17.5, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );
}

fn configure_visuals(style: &mut egui::Style, dark: bool) {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    let primary = accent(dark);
    let r7 = CornerRadius::same(7);

    if dark {
        visuals.panel_fill = Color32::from_rgb(17, 24, 39);
        visuals.window_fill = Color32::from_rgb(31, 41, 55);
        visuals.faint_bg_color = Color32::from_rgb(24, 32, 46);
        visuals.extreme_bg_color = Color32::from_rgb(15, 23, 42);
        visuals.code_bg_color = Color32::from_rgb(30, 41, 59);
        visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(55, 65, 81));

        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(31, 41, 55);
        visuals.widgets.noninteractive.weak_bg_fill = Color32::from_rgb(31, 41, 55);
        visuals.widgets.noninteractive.bg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(55, 65, 81));
        visuals.widgets.noninteractive.fg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(229, 231, 235));

        visuals.widgets.inactive.bg_fill = Color32::from_rgb(31, 41, 55);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(39, 49, 64);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(75, 85, 99));
        visuals.widgets.inactive.fg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(229, 231, 235));

        visuals.widgets.hovered.bg_fill = Color32::from_rgb(55, 65, 81);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(55, 65, 81);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(107, 114, 128));
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

        visuals.widgets.active.bg_fill = Color32::from_rgb(75, 85, 99);
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(75, 85, 99);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, primary);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(59, 130, 246, 56);
    } else {
        visuals.panel_fill = Color32::from_rgb(245, 247, 250);
        visuals.window_fill = Color32::WHITE;
        visuals.faint_bg_color = Color32::from_rgb(249, 250, 251);
        visuals.extreme_bg_color = Color32::WHITE;
        visuals.code_bg_color = Color32::from_rgb(241, 245, 249);
        visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(226, 232, 240));

        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(241, 245, 249);
        visuals.widgets.noninteractive.weak_bg_fill = Color32::from_rgb(248, 250, 252);
        visuals.widgets.noninteractive.bg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(226, 232, 240));
        visuals.widgets.noninteractive.fg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(30, 41, 59));

        visuals.widgets.inactive.bg_fill = Color32::WHITE;
        visuals.widgets.inactive.weak_bg_fill = Color32::WHITE;
        visuals.widgets.inactive.bg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(203, 213, 225));
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(30, 41, 59));

        visuals.widgets.hovered.bg_fill = Color32::from_rgb(241, 245, 249);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(241, 245, 249);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(148, 163, 184));
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(15, 23, 42));

        visuals.widgets.active.bg_fill = Color32::from_rgb(226, 232, 240);
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(226, 232, 240);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, primary);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(15, 23, 42));

        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(37, 99, 235, 38);
    }

    visuals.widgets.noninteractive.corner_radius = r7;
    visuals.widgets.inactive.corner_radius = r7;
    visuals.widgets.hovered.corner_radius = r7;
    visuals.widgets.active.corner_radius = r7;
    visuals.widgets.open.corner_radius = r7;

    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.selection.stroke = Stroke::new(1.5_f32, primary);
    visuals.hyperlink_color = primary;

    style.visuals = visuals;
}
