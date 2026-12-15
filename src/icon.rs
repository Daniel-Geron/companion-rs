//! The app icon, drawn in code: a friendly purple speech bubble with a smile.
//! (`png` is used by build.rs to embed it in the exe.)
#![allow(dead_code)]

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// RGBA pixels of a `size`x`size` icon.
pub fn rgba(size: usize) -> (Vec<u8>, u32, u32) {
    let k = 64.0 / size as f32; // 64-unit design coordinates
    let aa = k.max(0.6);
    let mut px = vec![0u8; size * size * 4];
    let top = [0x8b, 0x6c, 0xff];
    let bot = [0x5a, 0x3c, 0xd8];
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = ((x as f32 + 0.5) * k, (y as f32 + 0.5) * k);
            // bubble: circle + a little tail at the bottom left
            let d = ((fx - 32.0).powi(2) + (fy - 29.0).powi(2)).sqrt() - 26.0;
            let tail = {
                // triangle (10,58) (18,44) (28,52)
                let s = |ax: f32, ay: f32, bx: f32, by: f32| (bx - ax) * (fy - ay) - (by - ay) * (fx - ax);
                let (a, b, c) = (s(10.0, 58.0, 18.0, 44.0), s(18.0, 44.0, 28.0, 52.0), s(28.0, 52.0, 10.0, 58.0));
                if (a >= 0.0 && b >= 0.0 && c >= 0.0) || (a <= 0.0 && b <= 0.0 && c <= 0.0) { -1.0 } else { 1.0 }
            };
            let cov = (1.0 - smoothstep(-aa, aa, d)).max(if tail < 0.0 { 1.0 } else { 0.0 });
            if cov <= 0.0 {
                continue;
            }
            let t = (fy / 64.0).clamp(0.0, 1.0);
            let mut c = [0f32; 3];
            for i in 0..3 {
                c[i] = top[i] as f32 + (bot[i] as f32 - top[i] as f32) * t;
            }
            // eyes
            let eye = |cx: f32| ((fx - cx).powi(2) / 9.0 + (fy - 24.0).powi(2) / 20.0).sqrt();
            let e = eye(23.0).min(eye(41.0));
            let ew = 1.0 - smoothstep(1.0 - aa / 3.0, 1.0 + aa / 3.0, e);
            // smile: lower arc of a circle
            let r = ((fx - 32.0).powi(2) + (fy - 30.0).powi(2)).sqrt();
            let arc = (r - 12.0).abs();
            let sw = if fy > 33.0 { 1.0 - smoothstep(2.0 - aa / 2.0, 2.0 + aa / 2.0, arc) } else { 0.0 };
            let w = ew.max(sw);
            for i in 0..3 {
                c[i] += (255.0 - c[i]) * w;
            }
            let i = (y * size + x) * 4;
            px[i] = c[0] as u8;
            px[i + 1] = c[1] as u8;
            px[i + 2] = c[2] as u8;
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
}
