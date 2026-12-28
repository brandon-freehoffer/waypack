//! Applies the appearance settings to the window.

use eframe::egui::{Color32, Context, Stroke, Theme, ThemePreference};
use waypack::settings::{Accent, Appearance, ThemeChoice};

pub fn apply(ctx: &Context, appearance: &Appearance) {
    ctx.set_theme(match appearance.theme {
        ThemeChoice::Dark => ThemePreference::Dark,
        ThemeChoice::Light => ThemePreference::Light,
        ThemeChoice::System => ThemePreference::System,
    });
    ctx.set_zoom_factor(appearance.zoom());

    let accent = color(appearance.accent);
    ctx.style_mut_of(Theme::Dark, |style| {
        let visuals = &mut style.visuals;
        // The default body text and error red are hard to read on dark gray.
        visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(215);
        visuals.error_fg_color = Color32::from_rgb(255, 125, 115);
        visuals.warn_fg_color = Color32::from_rgb(255, 180, 80);
        visuals.selection.bg_fill = accent.lerp_to_gamma(Color32::BLACK, 0.5);
        visuals.selection.stroke.color = Color32::WHITE;
        visuals.hyperlink_color = accent.lerp_to_gamma(Color32::WHITE, 0.3);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, accent);
    });
    ctx.style_mut_of(Theme::Light, |style| {
        let visuals = &mut style.visuals;
        visuals.selection.bg_fill = accent.lerp_to_gamma(Color32::WHITE, 0.65);
        visuals.selection.stroke.color = Color32::from_gray(20);
        visuals.hyperlink_color = accent.lerp_to_gamma(Color32::BLACK, 0.35);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, accent);
    });
}

pub fn color(accent: Accent) -> Color32 {
    match accent {
        Accent::Blue => Color32::from_rgb(70, 140, 240),
        Accent::Teal => Color32::from_rgb(20, 165, 160),
        Accent::Green => Color32::from_rgb(70, 165, 85),
        Accent::Amber => Color32::from_rgb(215, 140, 25),
        Accent::Rose => Color32::from_rgb(225, 80, 115),
        Accent::Violet => Color32::from_rgb(145, 105, 235),
    }
}
