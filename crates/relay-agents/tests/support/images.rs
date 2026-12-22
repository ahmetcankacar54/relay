//! Small images built byte by byte for tests. Their structure is whole (every chunk, segment or
//! block where it belongs) as the engine walks it; the picture data itself is filler, as the
//! engine never decodes it.

#![allow(dead_code)]

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&[0, 0, 0, 0]); // CRC, not checked
}

fn png_with(width: u32, height: u32, idat: usize) -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut b, b"IHDR", &ihdr);
    png_chunk(&mut b, b"IDAT", &vec![0x78; idat]);
    png_chunk(&mut b, b"IEND", &[]);
    b
}

/// A PNG of `width` x `height`.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    png_with(width, height, 8)
}

/// A PNG of `width` x `height` that is exactly `len` bytes long (its IDAT holds the rest).
pub fn png_len(width: u32, height: u32, len: usize) -> Vec<u8> {
    let base = png_with(width, height, 0).len();
    png_with(width, height, len - base)
}

/// An animated PNG: an `acTL` chunk before its data.
pub fn apng(width: u32, height: u32) -> Vec<u8> {
    let mut b = png(width, height);
    let mut actl = Vec::new();
    png_chunk(&mut actl, b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]);
    // After IHDR: the signature (8) and IHDR (12 + 13).
    let at = 8 + 25;
    b.splice(at..at, actl);
    b
}

pub fn jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut b = vec![0xff, 0xd8];
    // APP0 (JFIF), skipped by its length.
    b.extend_from_slice(&[0xff, 0xe0, 0x00, 0x10]);
    b.extend_from_slice(b"JFIF\0");
    b.extend_from_slice(&[1, 1, 0, 0, 1, 0, 1, 0, 0]);
    // SOF0: length 17, precision 8, height, width, 3 components.
    b.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08]);
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    // SOS: length 12, 3 components, then entropy-coded data with a stuffed byte and a restart.
    b.extend_from_slice(&[
        0xff, 0xda, 0x00, 0x0c, 3, 1, 0, 2, 0x11, 3, 0x11, 0, 0x3f, 0,
    ]);
    b.extend_from_slice(&[0x12, 0x34, 0xff, 0x00, 0x56, 0xff, 0xd0, 0x78]);
    b.extend_from_slice(&[0xff, 0xd9]);
    b
}

/// A GIF with `frames` pictures.
pub fn gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
    let mut b = b"GIF89a".to_vec();
    b.extend_from_slice(&width.to_le_bytes());
    b.extend_from_slice(&height.to_le_bytes());
    b.extend_from_slice(&[0x00, 0, 0]); // no global colour table
    // A graphic control extension, as an animation has.
    b.extend_from_slice(&[0x21, 0xf9, 0x04, 0x00, 0x0a, 0x00, 0x00, 0x00]);
    for _ in 0..frames {
        b.push(0x2c);
        b.extend_from_slice(&[0, 0, 0, 0]);
        b.extend_from_slice(&width.to_le_bytes());
        b.extend_from_slice(&height.to_le_bytes());
        b.push(0x00); // no local colour table
        b.push(0x02); // LZW minimum code size
        b.extend_from_slice(&[0x02, 0x4c, 0x01, 0x00]); // one data sub-block, then the end
    }
    b.push(0x3b);
    b
}

fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (kind, data) in chunks {
        body.extend_from_slice(*kind);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        if data.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut b = b"RIFF".to_vec();
    b.extend_from_slice(&(body.len() as u32).to_le_bytes());
    b.extend_from_slice(&body);
    b
}

fn vp8l(width: u32, height: u32) -> Vec<u8> {
    let mut d = vec![0x2f];
    let bits = (width - 1) | ((height - 1) << 14);
    d.extend_from_slice(&bits.to_le_bytes());
    d.extend_from_slice(&[0, 0]);
    d
}

fn vp8x(width: u32, height: u32, animated: bool) -> Vec<u8> {
    let mut d = vec![if animated { 0x02 } else { 0x00 }, 0, 0, 0];
    d.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    d.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    d
}

/// A WebP with an extended header (`VP8X`): a still one holds one lossless picture; an animated
/// one holds `ANIM` and two `ANMF` frames.
pub fn webp(width: u32, height: u32, animated: bool) -> Vec<u8> {
    if animated {
        riff(&[
            (b"VP8X", vp8x(width, height, true)),
            (b"ANIM", vec![0; 6]),
            (b"ANMF", vec![0; 16]),
            (b"ANMF", vec![0; 16]),
        ])
    } else {
        riff(&[
            (b"VP8X", vp8x(width, height, false)),
            (b"VP8L", vp8l(width, height)),
        ])
    }
}

/// A simple lossless WebP (`VP8L` alone).
pub fn webp_lossless(width: u32, height: u32) -> Vec<u8> {
    riff(&[(b"VP8L", vp8l(width, height))])
}

/// A simple lossy WebP (`VP8 ` alone): a key frame tag, the start code, width and height.
pub fn webp_lossy(width: u16, height: u16) -> Vec<u8> {
    let mut d = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
    d.extend_from_slice(&width.to_le_bytes());
    d.extend_from_slice(&height.to_le_bytes());
    d.extend_from_slice(&[0; 3]);
    riff(&[(b"VP8 ", d)])
}

pub const PDF: &[u8] = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n";
pub const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>";
pub const TEXT: &[u8] = b"just some text, named like a picture\n";
