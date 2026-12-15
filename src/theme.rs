//! Colors, fonts (Windows system fonts) and egui style.

use egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Theme,
};
use std::path::PathBuf;
use std::sync::Arc;

/// Segoe Fluent Icons / Segoe MDL2 Assets code points (ship with Windows).
pub mod icon {
    pub const SETTINGS: &str = "\u{E713}";
    pub const MIC: &str = "\u{E720}";
    pub const MIC_OFF: &str = "\u{EC54}";
    pub const SEND: &str = "\u{E724}";
    pub const EYE: &str = "\u{E7B3}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const BACK: &str = "\u{E72B}";
    pub const STOP: &str = "\u{E71A}";
    pub const PIN: &str = "\u{E718}";
    pub const UNPIN: &str = "\u{E77A}";
    pub const PERSON: &str = "\u{E77B}";
    pub const CHAT: &str = "\u{E8BD}";
}

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub bg: Color32,
    pub side: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub accent_soft: Color32,
    pub hover: Color32,
    /// the companion's bubble
    pub bubble: Color32,
    pub danger: Color32,
    pub listen: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub fn pal(dark: bool) -> Pal {
    if dark {
        Pal {
            dark,
            bg: hex(0x1b1c1f),
            side: hex(0x141518),
            line: hex(0x34363b),
            text: hex(0xe8e6e3),
            dim: hex(0x9a9ca3),
            accent: hex(0xb69cff),
            on_accent: hex(0x22124d),
            accent_soft: hex(0x3b2f63),
            hover: hex(0x2a2c31),
            bubble: hex(0x26282d),
            danger: hex(0xf28b82),
            listen: hex(0xff7a8a),
        }
    } else {
        Pal {
            dark,
            bg: hex(0xffffff),
            side: hex(0xf6f5fa),
            line: hex(0xe2e0ea),
            text: hex(0x1d1b22),
            dim: hex(0x65626e),
            accent: hex(0x6a4ce0),
            on_accent: hex(0xffffff),
            accent_soft: hex(0xe7e0ff),
            hover: hex(0xefedf5),
            bubble: hex(0xf1eff7),
            danger: hex(0xb3261e),
            listen: hex(0xe0445a),
        }
    }
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

fn fonts_dir() -> PathBuf {
    let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    win.join("Fonts")
}

fn read_first(names: &[&str]) -> Option<Vec<u8>> {
    let dir = fonts_dir();
    names.iter().find_map(|n| std::fs::read(dir.join(n)).ok())
}

/// Uses the fonts Windows already has (Segoe UI + Segoe Fluent Icons) instead of bundling any.
pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let regular = read_first(&["segoeui.ttf", "arial.ttf", "tahoma.ttf"]);
    let semibold = read_first(&["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"]);
    let icons = read_first(&["SegoeIcons.ttf", "segmdl2.ttf"]);
    let symbols = read_first(&["seguisym.ttf"]);

    let mut prop = vec![];
    let mut boldf = vec![];
    if let Some(b) = regular {
        fonts.font_data.insert("ui".into(), Arc::new(FontData::from_owned(b)));
        prop.push("ui".to_string());
    }
    if let Some(b) = semibold {
        fonts.font_data.insert("ui-bold".into(), Arc::new(FontData::from_owned(b)));
        boldf.push("ui-bold".to_string());
    } else {
        boldf.extend(prop.clone());
    }
    for (name, data) in [("icons", icons), ("symbols", symbols)] {
        if let Some(b) = data {
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(b)));
            prop.push(name.into());
            boldf.push(name.into());
        }
    }
    fonts.families.insert(FontFamily::Proportional, prop.clone());
    fonts.families.insert(FontFamily::Monospace, prop);
    fonts.families.insert(FontFamily::Name("bold".into()), boldf);
    ctx.set_fonts(fonts);
}

pub fn setup_style(ctx: &egui::Context) {
    for theme in [Theme::Light, Theme::Dark] {
        let p = pal(theme == Theme::Dark);
        ctx.style_mut_of(theme, |s| {
            s.text_styles = [
                (TextStyle::Small, font(11.0)),
                (TextStyle::Body, font(14.0)),
                (TextStyle::Button, font(14.0)),
                (TextStyle::Heading, font(22.0)),
                (TextStyle::Monospace, font(13.0)),
            ]
            .into();
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(12.0, 6.0);
            s.spacing.interact_size.y = 30.0;
            s.spacing.scroll = egui::style::ScrollStyle::floating();
            s.spacing.combo_height = 320.0;
            let v = &mut s.visuals;
            v.panel_fill = p.side;
            v.window_fill = p.bg;
            v.extreme_bg_color = if p.dark { hex(0x28292a) } else { hex(0xf0f4f9) };
            v.faint_bg_color = p.hover;
            v.hyperlink_color = p.accent;
            v.selection.bg_fill = p.accent_soft;
            v.selection.stroke = Stroke::new(1.0, p.accent);
            v.window_corner_radius = CornerRadius::same(14);
            v.menu_corner_radius = CornerRadius::same(10);
            v.window_stroke = Stroke::new(1.0, p.line);
            v.override_text_color = None;
            for w in [
                &mut v.widgets.noninteractive,
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                w.corner_radius = CornerRadius::same(8);
            }
            v.widgets.noninteractive.fg_stroke.color = p.text;
            v.widgets.noninteractive.bg_stroke.color = p.line;
            v.widgets.inactive.fg_stroke.color = p.text;
            v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            v.widgets.inactive.bg_fill = p.hover;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.line);
            v.widgets.hovered.weak_bg_fill = p.hover;
            v.widgets.hovered.bg_fill = p.hover;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.line);
            v.widgets.hovered.fg_stroke.color = p.text;
            v.widgets.active.weak_bg_fill = p.accent_soft;
            v.widgets.active.bg_fill = p.accent_soft;
            v.widgets.active.fg_stroke.color = p.text;
            v.widgets.open.weak_bg_fill = p.hover;
            v.widgets.open.fg_stroke.color = p.text;
        });
    }
}
