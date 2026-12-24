//! The app icon, drawn in code: a bold rose-pink speech bubble with a smile.
//! (`png` is used by build.rs to embed it in the exe.)
#![allow(dead_code)]

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// RGBA pixels of a `size`x`size` icon: a big, bold rose-pink speech bubble with a smiling face,
/// in the same chunky style as the other apps' icons (fills the square, saturated colors,
/// round dot eyes, a thick smile).
pub fn rgba(size: usize) -> (Vec<u8>, u32, u32) {
    let k = 64.0 / size as f32; // 64-unit design coordinates
    let aa = k * 0.7; // about one pixel of edge smoothing
    let mut px = vec![0u8; size * size * 4];
    let top = [0xff as f32, 0xa6 as f32, 0x9e as f32];
    let bot = [0xe0 as f32, 0x2f as f32, 0x6b as f32];
    // distance from p to the segment a-b
    let seg = |p: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
    };
    // the smile: a quadratic curve from (19, 36) through control point (32, 50) to (45, 36)
    let smile: Vec<(f32, f32)> = (0..=24)
        .map(|i| {
            let t = i as f32 / 24.0;
            let u = 1.0 - t;
            (u * u * 19.0 + 2.0 * u * t * 32.0 + t * t * 45.0, u * u * 36.0 + 2.0 * u * t * 50.0 + t * t * 36.0)
        })
        .collect();
    for y in 0..size {
        for x in 0..size {
            let p = ((x as f32 + 0.5) * k, (y as f32 + 0.5) * k);
            let dist = |c: (f32, f32)| ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt();
            // bubble: a big circle plus a tail at the bottom left
            let d = dist((33.0, 29.0)) - 28.5;
            let tail = {
                let s = |ax: f32, ay: f32, bx: f32, by: f32| (bx - ax) * (p.1 - ay) - (by - ay) * (p.0 - ax);
                let (a, b, c) = (s(3.0, 62.0, 12.0, 42.0), s(12.0, 42.0, 27.0, 53.0), s(27.0, 53.0, 3.0, 62.0));
                (a >= 0.0 && b >= 0.0 && c >= 0.0) || (a <= 0.0 && b <= 0.0 && c <= 0.0)
            };
            let cov = (1.0 - smoothstep(-aa, aa, d)).max(if tail { 1.0 } else { 0.0 });
            if cov <= 0.0 {
                continue;
            }
            let t = (p.1 / 64.0).clamp(0.0, 1.0);
            let mut c = [0, 1, 2].map(|i| top[i] + (bot[i] - top[i]) * t);
            // round dot eyes and a thick smile, in white
            let eye = (dist((22.5, 24.0)) - 5.0).min(dist((43.5, 24.0)) - 5.0);
            let mouth = smile.windows(2).map(|w| seg(p, w[0], w[1])).fold(f32::MAX, f32::min) - 3.0;
            let w = 1.0 - smoothstep(-aa, aa, eye.min(mouth));
            for v in &mut c {
                *v += (255.0 - *v) * w;
            }
            let i = (y * size + x) * 4;
            px[i..i + 3].copy_from_slice(&c.map(|v| v.round() as u8));
            px[i + 3] = (cov * 255.0) as u8;
        }
    }
    (px, size as u32, size as u32)
}

// ------------------------------------------------------------------ tiny PNG encoder

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Uncompressed ("stored" deflate) RGBA PNG.
pub fn png(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * 4 + 1) as usize * h as usize);
    for row in rgba.chunks_exact(w as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push((i + 1 == chunks.len()) as u8);
        let n = c.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = vec![];
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc() {
        assert_eq!(super::crc32(b"IEND"), 0xae42_6082);
    }
    /// `build.ps1 "test icon_preview -- --ignored"` writes the icon at a few sizes to %TEMP%.
    #[test]
    #[ignore]
    fn icon_preview() {
        for size in [16, 32, 48, 256] {
            let (px, w, h) = super::rgba(size);
            std::fs::write(std::env::temp_dir().join(format!("companion-icon-{size}.png")), super::png(&px, w, h)).unwrap();
        }
    }
}
