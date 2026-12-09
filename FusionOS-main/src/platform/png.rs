//! Minimal no_std PNG writer: 8-bit RGB with stored (uncompressed) deflate
//! blocks. Enough to dump a framebuffer from a test path; no compressor.
//! The caller supplies the file bytes to whatever medium it has (host FS, SD,
//! serial) — this module only owns the container format.

use alloc::vec::Vec;

fn be32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    be32(out, data.len() as u32);
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    be32(out, crc32(kind, data));
}

/// Zlib stream of stored blocks; bfinal marks the last one.
fn deflate_stored(out: &mut Vec<u8>, raw: &[u8]) {
    out.extend_from_slice(&[0x78, 0x01]);
    let mut rest = raw;
    loop {
        let n = rest.len().min(65_535);
        out.push(if n == rest.len() { 1 } else { 0 });
        out.extend_from_slice(&(n as u16).to_le_bytes());
        out.extend_from_slice(&(!(n as u16)).to_le_bytes());
        out.extend_from_slice(&rest[..n]);
        rest = &rest[n..];
        if rest.is_empty() {
            break;
        }
    }
    be32(out, adler32(raw));
}

/// 0xAARRGGBB rows (stride in pixels) to complete PNG file bytes.
pub fn encode_argb(width: usize, height: usize, stride: usize, argb: &[u32]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(height * (1 + width * 3));
    for y in 0..height {
        raw.push(0);
        for p in &argb[y * stride..y * stride + width] {
            raw.push((*p >> 16) as u8);
            raw.push((*p >> 8) as u8);
            raw.push(*p as u8);
        }
    }
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 65_535 * 5 + 128);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    be32(&mut ihdr, width as u32);
    be32(&mut ihdr, height as u32);
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let mut idat = Vec::with_capacity(raw.len() + raw.len() / 65_535 * 5 + 16);
    deflate_stored(&mut idat, &raw);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}