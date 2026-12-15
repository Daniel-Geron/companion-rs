//! Buddy's face: an optional profile picture (or its initial), drawn as a circle.

use crate::config;
use egui::{Color32, ColorImage, Pos2, TextureHandle, TextureOptions, epaint::Mesh, pos2};
use std::path::{Path, PathBuf};

/// Where the chosen picture is kept (a copy, so moving the original doesn't break it).
pub fn stored_path(file: &str) -> PathBuf {
    config::data_dir().join(file)
}

/// Copies a picture into the data folder; returns the stored file name.
pub fn import(src: &Path) -> Result<String, String> {
    // decode first, so a broken file is refused right away
    decode(src).ok_or("That file isn't a picture I can read (try PNG or JPG).")?;
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("png").to_lowercase();
    // a new name each time, so the old texture isn't reused
    let name = format!("avatar-{}.{ext}", chrono::Local::now().timestamp());
    let dest = stored_path(&name);
    std::fs::copy(src, &dest).map_err(|e| format!("Couldn't copy the picture: {e}"))?;
    remove_old(&name);
    Ok(name)
}

/// Deletes stored pictures other than `keep`.
pub fn remove_old(keep: &str) {
    if let Ok(rd) = std::fs::read_dir(config::data_dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("avatar-") && n != keep {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn decode(path: &Path) -> Option<image::DynamicImage> {
    image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()
}

/// The part of the picture that's used: `[center x, center y]` as fractions of the width and
/// height, and the side of the square as a fraction of the shorter edge.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Crop {
    pub cx: f32,
    pub cy: f32,
    pub side: f32,
}

impl Default for Crop {
    fn default() -> Crop {
        Crop { cx: 0.5, cy: 0.5, side: 1.0 }
    }
}

impl Crop {
    /// Keeps the square inside a `w`x`h` picture.
    pub fn clamp(self, w: f32, h: f32) -> Crop {
        let side = self.side.clamp(0.1, 1.0);
        let px = side * w.min(h);
        let (hx, hy) = (px / 2.0 / w, px / 2.0 / h);
        Crop { cx: self.cx.clamp(hx, 1.0 - hx), cy: self.cy.clamp(hy, 1.0 - hy), side }
    }
    /// (left, top, side) in pixels.
    pub fn pixels(self, w: u32, h: u32) -> (u32, u32, u32) {
        let c = self.clamp(w as f32, h as f32);
        let side = ((c.side * w.min(h) as f32).round() as u32).clamp(1, w.min(h));
        let left = ((c.cx * w as f32 - side as f32 / 2.0).round().max(0.0) as u32).min(w - side);
        let top = ((c.cy * h as f32 - side as f32 / 2.0).round().max(0.0) as u32).min(h - side);
        (left, top, side)
    }
}

/// The whole picture, at most 1024 px on its longer edge (for the crop editor).
pub fn load_full(path: &Path) -> Option<ColorImage> {
    let img = decode(path)?;
    let img = if img.width().max(img.height()) > 1024 { img.resize(1024, 1024, image::imageops::FilterType::Triangle) } else { img };
    let rgba = img.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

/// Decodes a picture, cuts out the cropped square and scales it to 384x384.
pub fn load_image(path: &Path, crop: Crop) -> Option<ColorImage> {
    let img = decode(path)?;
    let (left, top, side) = crop.pixels(img.width(), img.height());
    let sq = img.crop_imm(left, top, side, side);
    let sq = sq.resize_exact(384, 384, image::imageops::FilterType::Lanczos3).to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([384, 384], sq.as_raw()))
}

pub fn texture(ctx: &egui::Context, file: &str, crop: Crop) -> Option<TextureHandle> {
    let img = load_image(&stored_path(file), crop)?;
    Some(ctx.load_texture(format!("avatar:{file}"), img, TextureOptions::LINEAR))
}

/// The picture as a filled circle.
pub fn paint_circle(painter: &egui::Painter, center: Pos2, r: f32, tex: &TextureHandle) {
    paint_circle_uv(painter, center, r, tex.id(), egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
}

/// A circle showing the `uv` part of a texture.
pub fn paint_circle_uv(painter: &egui::Painter, center: Pos2, r: f32, tex: egui::TextureId, uv: egui::Rect) {
    let mut mesh = Mesh::with_texture(tex);
    let n = ((r * 0.6) as usize).clamp(24, 160);
    mesh.colored_vertex(center, Color32::WHITE);
    mesh.vertices[0].uv = uv.center();
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        let idx = mesh.vertices.len() as u32;
        mesh.vertices.push(egui::epaint::Vertex {
            pos: pos2(center.x + c * r, center.y + s * r),
            uv: pos2(uv.center().x + c * uv.width() / 2.0, uv.center().y + s * uv.height() / 2.0),
            color: Color32::WHITE,
        });
        if i > 0 {
            mesh.add_triangle(0, idx - 1, idx);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Windows' Open dialog for pictures. Blocks, so call it off the UI thread.
pub fn pick_file() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW};
    let filter: Vec<u16> = "Pictures\0*.png;*.jpg;*.jpeg;*.webp;*.gif;*.bmp\0All files\0*.*\0\0".encode_utf16().collect();
    let title: Vec<u16> = "Choose a picture for your companion\0".encode_utf16().collect();
    let mut buf = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = crate::context::OWN_HWND.load(std::sync::atomic::Ordering::Relaxed) as _;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

#[cfg(test)]
mod tests {
    #[test]
    fn crops_to_square() {
        let p = std::env::temp_dir().join("companion-avatar-test.png");
        image::RgbaImage::from_pixel(300, 120, image::Rgba([10, 20, 30, 255])).save(&p).unwrap();
        let img = super::load_image(&p, super::Crop::default()).unwrap();
        assert_eq!(img.resolution(), [384, 384]);
        assert_eq!(img[(0, 0)], egui::Color32::from_rgb(10, 20, 30));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn crop_stays_inside() {
        use super::Crop;
        // centered full square of a 300x120 picture
        assert_eq!(Crop::default().pixels(300, 120), (90, 0, 120));
        // pushed past the right edge: slides back in
        assert_eq!(Crop { cx: 1.0, cy: 0.0, side: 0.5 }.pixels(300, 120), (240, 0, 60));
        // too big: shrinks to the short edge
        assert_eq!(Crop { cx: 0.5, cy: 0.5, side: 3.0 }.pixels(100, 200), (0, 50, 100));
    }
}
