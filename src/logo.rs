//! Atomic Voice Concept 01 ("Atomic Hex + Voice Bars") procedural logo renderer
//! and Windows `.ico` encoder, ensuring identical crisp branding across the
//! `.exe` icon, Task Manager, Taskbar, System Tray, and in-app titlebar.

#[inline]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

#[inline]
fn sd_hexagon_pointy(px: f32, py: f32, r: f32) -> f32 {
    // Pointy-top regular hexagon SDF (Inigo Quilez)
    const KX: f32 = -0.866_025_4;
    const KY: f32 = 0.5;
    const KZ: f32 = 0.577_350_26;
    let mut x = px.abs();
    let mut y = py.abs();
    let dot = KX * x + KY * y;
    if dot < 0.0 {
        x -= 2.0 * dot * KX;
        y -= 2.0 * dot * KY;
    }
    x -= x.clamp(-KZ * r, KZ * r);
    y -= r;
    (x * x + y * y).sqrt() * y.signum()
}

#[inline]
fn sd_capsule_y(px: f32, py: f32, cx: f32, cy: f32, half_w: f32, half_h: f32) -> f32 {
    sd_rounded_box(px - cx, py - cy, half_w, half_h, half_w)
}

#[inline]
fn sample_pixel(u: f32, v: f32) -> [f32; 4] {
    // Normalized coordinates in [-0.5, 0.5]
    let x = u - 0.5;
    let y = v - 0.5;

    // 1. Matte-black rounded-square tile (#0B0C0E)
    let tile_d = sd_rounded_box(x, y, 0.47, 0.47, 0.11);
    if tile_d > 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // 2. Signal-orange nucleus dot (#FF521A)
    let core_d = (x * x + y * y).sqrt() - 0.068;
    if core_d <= 0.0 {
        return [1.0, 82.0 / 255.0, 26.0 / 255.0, 1.0];
    }

    // 3. Negative-space voice bars inside hexagon (#0B0C0E)
    let bar_l = sd_capsule_y(x, y, -0.155, 0.0, 0.044, 0.145);
    let bar_r = sd_capsule_y(x, y, 0.155, 0.0, 0.044, 0.145);
    let bar_t = sd_capsule_y(x, y, 0.0, -0.155, 0.044, 0.075);
    let bar_b = sd_capsule_y(x, y, 0.0, 0.155, 0.044, 0.075);
    let cutout = bar_l.min(bar_r).min(bar_t).min(bar_b);

    // 4. Chunky off-white pointy-top hexagon (#F4F4F0)
    let hex_d = sd_hexagon_pointy(x, y, 0.34) - 0.032;
    if hex_d <= 0.0 && cutout > 0.0 {
        return [244.0 / 255.0, 244.0 / 255.0, 240.0 / 255.0, 1.0];
    }

    [11.0 / 255.0, 12.0 / 255.0, 14.0 / 255.0, 1.0]
}

/// Render Concept 01 ("Atomic Hex + Voice Bars") to `size x size` straight RGBA bytes
/// with 4x4 supersampling for crisp edges at any resolution (16..256 px).
pub fn render_rgba(size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let inv = 1.0 / size.max(1) as f32;
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (px as f32 + (sx as f32 + 0.5) * 0.25) * inv;
                    let v = (py as f32 + (sy as f32 + 0.5) * 0.25) * inv;
                    let s = sample_pixel(u, v);
                    acc[0] += s[0] * s[3];
                    acc[1] += s[1] * s[3];
                    acc[2] += s[2] * s[3];
                    acc[3] += s[3];
                }
            }
            let a = acc[3] / 16.0;
            let idx = ((py * size + px) * 4) as usize;
            if a > 1e-4 {
                let inv_a = 1.0 / acc[3];
                out[idx] = ((acc[0] * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 1] = ((acc[1] * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 2] = ((acc[2] * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
    out
}

/// Encode a multi-resolution Windows `.ico` file from `render_rgba`.
pub fn encode_ico(sizes: &[u32]) -> Vec<u8> {
    let count = sizes.len() as u16;
    let mut images = Vec::with_capacity(sizes.len());
    for &sz in sizes {
        let rgba = render_rgba(sz);
        let mask_stride = sz.div_ceil(32) * 4;
        let bmp_size = 40 + (sz * sz * 4) + (mask_stride * sz);
        let mut bmp = Vec::with_capacity(bmp_size as usize);
        // BITMAPINFOHEADER
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(sz as i32).to_le_bytes());
        bmp.extend_from_slice(&((sz * 2) as i32).to_le_bytes()); // color + AND mask
        bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
        bmp.extend_from_slice(&32u16.to_le_bytes()); // bpp
        bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        bmp.extend_from_slice(&(sz * sz * 4).to_le_bytes());
        bmp.extend_from_slice(&[0u8; 16]);
        // Bottom-up BGRA pixels
        for y in (0..sz).rev() {
            for x in 0..sz {
                let i = ((y * sz + x) * 4) as usize;
                bmp.push(rgba[i + 2]);
                bmp.push(rgba[i + 1]);
                bmp.push(rgba[i]);
                bmp.push(rgba[i + 3]);
            }
        }
        // AND mask (0 = use alpha channel)
        bmp.extend(std::iter::repeat_n(0u8, (mask_stride * sz) as usize));
        images.push((sz, bmp));
    }

    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    ico.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + (sizes.len() * 16) as u32;
    for (sz, bmp) in &images {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0); // color count
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(bmp.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += bmp.len() as u32;
    }
    for (_, bmp) in images {
        ico.extend_from_slice(&bmp);
    }
    ico
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concept_01_renders_valid_rgba_and_ico() {
        let rgba = render_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Corner pixel (0, 0) is transparent
        assert_eq!(rgba[3], 0);
        // Center pixel (16, 16) is signal orange (#FF521A)
        let mid = ((16 * 32 + 16) * 4) as usize;
        assert!(rgba[mid] > 230 && rgba[mid + 1] < 100 && rgba[mid + 3] == 255);

        let ico = encode_ico(&[16, 32, 48, 256]);
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 4, 0]);
        assert!(ico.len() > 1000);
    }
}
