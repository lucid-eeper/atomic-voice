//! Testing aid: `AV_SCREENSHOT=<file.png>` (with `AV_TEST_PROFILE`) makes the app capture its
//! own window after `AV_SCREENSHOT_AFTER` seconds (default 4), save it as PNG and quit.
//! The capture is of the app's own frame only, never of the screen.

use std::io::Write;

/// Minimal PNG writer for RGBA8 (no extra crate: zlib from flate2, CRC from flate2).
pub fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity((w as usize * 4 + 1) * h as usize);
    for row in rgba.chunks_exact(w as usize * 4) {
        raw.push(0u8);
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut c = flate2::Crc::new();
    c.update(kind);
    c.update(data);
    out.extend_from_slice(&c.sum().to_be_bytes());
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_has_signature_and_chunks() {
        let p = std::env::temp_dir().join(format!("av_png_{}.png", std::process::id()));
        super::write_png(&p, 2, 2, &[255u8; 16]).unwrap();
        let b = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert!(b.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&b[12..16], b"IHDR");
        assert!(b.ends_with(&[0xAE, 0x42, 0x60, 0x82]), "IEND crc");
    }
}
