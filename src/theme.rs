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
    // rose, to match the icon (ffa69e -> e02f6b); listening is green so it never blends in
    if dark {
        Pal {
            dark,
            bg: hex(0x1d1a1c),
            side: hex(0x161315),
            line: hex(0x3a3237),
            text: hex(0xece6e8),
            dim: hex(0xa39aa0),
            accent: hex(0xff8098),
            on_accent: hex(0x40101f),
            accent_soft: hex(0x4d2533),
            hover: hex(0x2d272b),
            bubble: hex(0x2a2428),
            danger: hex(0xf28b82),
            listen: hex(0x4cd982),
        }
    } else {
        Pal {
            dark,
            bg: hex(0xffffff),
            side: hex(0xfcf6f7),
            line: hex(0xefdfe3),
            text: hex(0x231b1f),
            dim: hex(0x6e636a),
            accent: hex(0xd8336a),
            on_accent: hex(0xffffff),
            accent_soft: hex(0xfde1ea),
            hover: hex(0xf8edf0),
            bubble: hex(0xf9eff2),
            danger: hex(0xb3261e),
            listen: hex(0x1f9d55),
        }
    }
}

/// The icon's gradient, top and bottom.
pub const ICON_TOP: Color32 = hex(0xffa69e);
pub const ICON_BOTTOM: Color32 = hex(0xe02f6b);

/// A circle filled with a top-to-bottom gradient (the default face, like the icon).
pub fn gradient_circle(p: &egui::Painter, center: egui::Pos2, r: f32, top: Color32, bottom: Color32) {
    let lerp = |y: f32| {
        let t = ((y - (center.y - r)) / (2.0 * r)).clamp(0.0, 1.0);
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Color32::from_rgb(m(top.r(), bottom.r()), m(top.g(), bottom.g()), m(top.b(), bottom.b()))
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, lerp(center.y));
    let n = ((r * 0.8) as usize).clamp(24, 128);
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let pt = center + egui::vec2(a.cos(), a.sin()) * r;
        mesh.colored_vertex(pt, lerp(pt.y));
        if i > 0 {
            mesh.add_triangle(0, i as u32, i as u32 + 1);
        }
    }
    p.add(mesh);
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
