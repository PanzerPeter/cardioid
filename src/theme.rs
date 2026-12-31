//! Colours, fonts and widget style. Both palettes carry the same roles.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, vec2};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub hover: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub warn: Color32,
    pub meter_ok: Color32,
    pub meter_hot: Color32,
    pub meter_clip: Color32,
    /// One cap colour per stage, like the coloured knobs on a console strip.
    pub caps: [Color32; 7],
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

static DARK: Palette = Palette {
    bg: rgb(0x1B2028),
    panel: rgb(0x232934),
    hover: rgb(0x29303C),
    raised: rgb(0x2E3643),
    line: rgb(0x3D4757),
    text: rgb(0xE8ECF2),
    muted: rgb(0xA3AEBD),
    warn: rgb(0xF2B13C),
    meter_ok: rgb(0x4FC78B),
    meter_hot: rgb(0xF2B13C),
    meter_clip: rgb(0xFF6B5E),
    caps: [
        rgb(0xA896FF),
        rgb(0x5AA9FF),
        rgb(0x38C6B4),
        rgb(0xF2B13C),
        rgb(0xFF8FB1),
        rgb(0x7FD46B),
        rgb(0xFF6B5E),
    ],
};

/// The caps are darker here, to keep contrast against white and carry light text.
static BRIGHT: Palette = Palette {
    bg: rgb(0xF3F5F8),
    panel: rgb(0xFFFFFF),
    hover: rgb(0xF0F3F7),
    raised: rgb(0xE3E8EF),
    line: rgb(0xC5CEDA),
    text: rgb(0x1B2028),
    muted: rgb(0x55606F),
    warn: rgb(0x9A5B00),
    meter_ok: rgb(0x1F9D61),
    meter_hot: rgb(0xD08A00),
    meter_clip: rgb(0xC5352A),
    caps: [
        rgb(0x6A50DC),
        rgb(0x1C6FCB),
        rgb(0x0B7D70),
        rgb(0x9A5B00),
        rgb(0xC03A67),
        rgb(0x3A7F27),
        rgb(0xC5352A),
    ],
};

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn pal() -> &'static Palette {
    if LIGHT.load(Ordering::Relaxed) {
        &BRIGHT
    } else {
        &DARK
    }
}

const FONT_MEDIUM: &str = "medium";

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_MEDIUM.into()))
}

pub fn load_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let medium = FontFamily::Name(FONT_MEDIUM.into());
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (name, bytes, family) in [
        (
            "fira",
            &include_bytes!("../assets/fonts/FiraSans-Regular.ttf")[..],
            FontFamily::Proportional,
        ),
        (
            FONT_MEDIUM,
            &include_bytes!("../assets/fonts/FiraSans-Medium.ttf")[..],
            medium.clone(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, name.into());
    }
    fonts.families.entry(medium).or_default().extend(fallback);
    ctx.set_fonts(fonts);
}

/// Switches every colour, egui's own widgets included.
pub fn apply(ctx: &egui::Context, light: bool) {
    LIGHT.store(light, Ordering::Relaxed);
    ctx.set_theme(if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.global_style_mut(|style| {
        let v = &mut style.visuals;
        v.panel_fill = pal().bg;
        v.window_fill = pal().panel;
        v.extreme_bg_color = pal().raised;
        v.override_text_color = Some(pal().text);
        v.selection.bg_fill = pal().line;
        v.selection.stroke = Stroke::new(1.0, pal().text);
        v.window_stroke = Stroke::new(1.0, pal().line);
        for w in [&mut v.widgets.inactive, &mut v.widgets.noninteractive] {
            w.bg_fill = pal().raised;
            w.weak_bg_fill = pal().raised;
            w.bg_stroke = Stroke::NONE;
        }
        // Separators, checkboxes and slider rails need to stand out from panels.
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal().line);
        v.widgets.inactive.bg_fill = pal().line;
        v.widgets.hovered.weak_bg_fill = pal().line;
        v.widgets.hovered.bg_fill = pal().line;
        v.widgets.active.weak_bg_fill = pal().line;
        v.widgets.active.bg_fill = pal().line;
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.item_spacing = vec2(8.0, 8.0);
        for (text, size) in [
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 14.0),
            (egui::TextStyle::Small, 12.0),
        ] {
            style.text_styles.insert(text, FontId::proportional(size));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |c: Color32| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (luminance(a), luminance(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for p in [&DARK, &BRIGHT] {
            for back in [p.bg, p.panel, p.raised] {
                assert!(contrast(p.text, back) >= 4.5);
                assert!(contrast(p.muted, back) >= 4.5);
            }
            assert!(contrast(p.warn, p.bg) >= 4.5);
            for cap in p.caps {
                assert!(contrast(p.bg, cap) >= 4.5, "{cap:?}");
            }
        }
    }
}
