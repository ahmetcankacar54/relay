//! Images in a message, checked by their own bytes: the type by the first bytes, the width and
//! height from the file's own header, without decoding the picture. A name is only a label.
//!
//! Nothing here resizes or re-encodes an image.

use std::io::{self, Read};
use std::path::Path;

use crate::model::Agent;

/// The largest image the engine takes, whatever the agent (10 MiB).
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// The most pixels on either side.
pub const MAX_SIDE: u32 = 8_192;
/// The most pixels in all.
pub const MAX_PIXELS: u64 = 40_000_000;
/// The most characters of an image's name.
pub const MAX_NAME_CHARS: usize = 120;

/// The four image types a message may carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageType {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageType {
    pub const fn mime(self) -> &'static str {
        match self {
            ImageType::Png => "image/png",
            ImageType::Jpeg => "image/jpeg",
            ImageType::Gif => "image/gif",
            ImageType::Webp => "image/webp",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            ImageType::Png => "png",
            ImageType::Jpeg => "jpg",
            ImageType::Gif => "gif",
            ImageType::Webp => "webp",
        }
    }
}

/// What the header of an image says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    pub kind: ImageType,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

/// Why an image is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageRefusal {
    /// Larger than [`MAX_IMAGE_BYTES`].
    Size,
    /// Not a PNG, JPEG, GIF or WebP by its first bytes.
    Type,
    /// Its structure cannot be read whole (see the readers below).
    Header,
    Animated,
    /// More than [`MAX_SIDE`] pixels on a side.
    Side,
    /// More than [`MAX_PIXELS`] pixels in all.
    Pixels,
}

impl ImageRefusal {
    /// A sentence the owner can read.
    pub fn text(self) -> String {
        match self {
            ImageRefusal::Size => {
                format!("An image can be at most {} MB.", megabytes(MAX_IMAGE_BYTES))
            }
            ImageRefusal::Type => "Only PNG, JPEG, GIF and WebP images can be added.".to_owned(),
            ImageRefusal::Header => "The image could not be read.".to_owned(),
            ImageRefusal::Animated => "Animated images cannot be added.".to_owned(),
            ImageRefusal::Side => "An image can be at most 8,192 pixels on a side.".to_owned(),
            ImageRefusal::Pixels => {
                "An image can have at most 40,000,000 pixels in all.".to_owned()
            }
        }
    }
}

/// Reads an image kept on disk, at most `limit` bytes (never more than [`MAX_IMAGE_BYTES`]). A
/// larger file, as one replaced on disk after it was taken, is refused once that much is read,
/// never loaded whole.
pub fn read_stored(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let limit = limit.min(MAX_IMAGE_BYTES);
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("it is larger than {} MB", megabytes(limit)),
        ));
    }
    Ok(bytes)
}

/// The sentence for an image larger than `agent` takes (`limit` bytes).
pub fn agent_size_text(agent: Agent, limit: u64) -> String {
    format!(
        "{} takes images of at most {} MB.",
        agent_name(agent),
        megabytes(limit)
    )
}

/// The sentence for an agent that takes no images.
pub fn no_images_text(agent: Agent) -> String {
    format!("{} does not take images.", agent_name(agent))
}

fn agent_name(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "Claude Code",
        Agent::Codex => "Codex",
        Agent::Antigravity => "Antigravity",
    }
}

/// A byte count as megabytes for a sentence, at most one decimal ("10", "5", "2.5").
fn megabytes(bytes: u64) -> String {
    let tenths = (bytes * 10 + 512 * 1024) / (1024 * 1024);
    if tenths % 10 == 0 {
        (tenths / 10).to_string()
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// The type by the file's first bytes: one of the four, or nothing.
pub fn detect(bytes: &[u8]) -> Option<ImageType> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        Some(ImageType::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(ImageType::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageType::Gif)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(ImageType::Webp)
    } else {
        None
    }
}

/// Every check of one image, in the order the page makes them: its size, its type, its header,
/// animation, then its pixel bounds.
pub fn check(bytes: &[u8]) -> Result<ImageInfo, ImageRefusal> {
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(ImageRefusal::Size);
    }
    let info = read_header(bytes)?;
    if info.animated {
        return Err(ImageRefusal::Animated);
    }
    if info.width > MAX_SIDE || info.height > MAX_SIDE {
        return Err(ImageRefusal::Side);
    }
    if u64::from(info.width) * u64::from(info.height) > MAX_PIXELS {
        return Err(ImageRefusal::Pixels);
    }
    Ok(info)
}

/// The type, width and height from the file's own header.
pub fn read_header(bytes: &[u8]) -> Result<ImageInfo, ImageRefusal> {
    let kind = detect(bytes).ok_or(ImageRefusal::Type)?;
    let size = match kind {
        ImageType::Png => png_size(bytes),
        ImageType::Jpeg => jpeg_size(bytes),
        ImageType::Gif => gif_size(bytes),
        ImageType::Webp => webp_size(bytes),
    }
    .ok_or(ImageRefusal::Header)?;
    if size.width == 0 || size.height == 0 {
        return Err(ImageRefusal::Header);
    }
    Ok(ImageInfo {
        kind,
        width: size.width,
        height: size.height,
        animated: size.animated,
    })
}

struct Size {
    width: u32,
    height: u32,
    animated: bool,
}

fn u16_be(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 2)?;
    Some(u32::from(u16::from_be_bytes([s[0], s[1]])))
}

fn u16_le(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 2)?;
    Some(u32::from(u16::from_le_bytes([s[0], s[1]])))
}

fn u24_le(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 3)?;
    Some(u32::from(s[0]) | (u32::from(s[1]) << 8) | (u32::from(s[2]) << 16))
}

fn u32_be(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn u32_le(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

// Each reader walks the file's own structure (its chunks, segments or blocks, by their lengths,
// never decoding the picture) all the way to where every decoder stops, and answers nothing when
// that walk breaks, ends early or leaves something it cannot place: what a more forgiving reader
// might make of the rest could differ from what the owner's thumbnail showed.

/// PNG: the signature, then a chain of chunks (length, type, data, CRC), each whole within the
/// file: IHDR first (13 bytes, the width and the height), at least one IDAT, and IEND last with
/// nothing after it. An `acTL` chunk anywhere makes it an animated PNG. CRCs are not checked.
fn png_size(b: &[u8]) -> Option<Size> {
    let mut at = PNG_SIGNATURE.len();
    let mut size: Option<(u32, u32)> = None;
    let mut animated = false;
    let mut data_chunks = 0u32;
    loop {
        let length = u32_be(b, at)?;
        if length > 0x7fff_ffff {
            return None;
        }
        let kind = b.get(at + 4..at + 8)?;
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        let end = (at + 12).checked_add(length as usize)?;
        if end > b.len() {
            return None;
        }
        let first = at == PNG_SIGNATURE.len();
        match kind {
            b"IHDR" => {
                if !first || length != 13 {
                    return None;
                }
                size = Some((u32_be(b, at + 8)?, u32_be(b, at + 12)?));
            }
            _ if first => return None,
            b"acTL" => animated = true,
            b"IDAT" => data_chunks += 1,
            b"IEND" => {
                if length != 0 || end != b.len() || data_chunks == 0 {
                    return None;
                }
                let (width, height) = size?;
                return Some(Size {
                    width,
                    height,
                    animated,
                });
            }
            _ => {}
        }
        at = end;
    }
}

/// SOF0 to SOF15, except DHT (C4), JPG (C8) and DAC (CC).
fn is_frame_marker(marker: u8) -> bool {
    (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc)
}

/// JPEG: from the start of image, every marker segment by its length, each whole within the file;
/// exactly one frame header (SOF, the width and the height); after each start of scan, its
/// entropy-coded data up to the next marker that is not a stuffed byte or a restart; at least one
/// scan; then the end of image. Bytes after the end of image are not read: every decoder stops
/// there, and phones append data of their own (a motion photo's video) after it.
fn jpeg_size(b: &[u8]) -> Option<Size> {
    let mut at = 2;
    let mut frame: Option<(u32, u32)> = None;
    let mut scans = 0u32;
    loop {
        if *b.get(at)? != 0xff {
            return None;
        }
        while b.get(at) == Some(&0xff) {
            at += 1;
        }
        let marker = *b.get(at)?;
        at += 1;
        match marker {
            // A second start of image.
            0xd8 => return None,
            // Markers that stand alone, without a length.
            0x01 | 0xd0..=0xd7 => continue,
            0xd9 => {
                let (width, height) = frame?;
                if scans == 0 {
                    return None;
                }
                return Some(Size {
                    width,
                    height,
                    animated: false,
                });
            }
            _ => {}
        }
        let length = u16_be(b, at)? as usize;
        if length < 2 || at + length > b.len() {
            return None;
        }
        if is_frame_marker(marker) {
            if frame.is_some() || length < 8 {
                return None;
            }
            frame = Some((u16_be(b, at + 5)?, u16_be(b, at + 3)?));
        }
        at += length;
        if marker == 0xda {
            // A scan before the frame header.
            frame?;
            scans += 1;
            loop {
                let next = at + b.get(at..)?.iter().position(|&x| x == 0xff)?;
                match *b.get(next + 1)? {
                    // A stuffed byte or a restart marker belongs to the data.
                    0x00 | 0xd0..=0xd7 => at = next + 2,
                    // A fill byte before a marker.
                    0xff => at = next + 1,
                    _ => {
                        at = next;
                        break;
                    }
                }
            }
        }
    }
}

/// Skips a chain of GIF data sub-blocks; the offset after its terminator, or nothing when the
/// chain runs past the end of the file.
fn skip_sub_blocks(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let size = *b.get(at)? as usize;
        at += 1;
        if size == 0 {
            return Some(at);
        }
        at += size;
    }
}

/// GIF: the screen descriptor (the width and the height) and its colour table, then every block to
/// the trailer: extensions (a label, then sub-blocks) and pictures (a descriptor whose picture lies
/// within the screen, a colour table, an LZW code size of at most 11, then sub-blocks), each whole
/// within the file. The picture's data is not decoded, as no PNG's is (nor its checksums). Anything else
/// where a block should start, a file that ends before the trailer, or bytes after it, and it is
/// not read. Exactly one picture is a still image; more is an animation.
fn gif_size(b: &[u8]) -> Option<Size> {
    // The signature (6 bytes) and the screen descriptor (7 bytes).
    b.get(..13)?;
    let width = u16_le(b, 6)?;
    let height = u16_le(b, 8)?;
    let flags = b[10];
    let mut at = 13;
    if flags & 0x80 != 0 {
        at += 3 * (1 << ((flags & 0x07) + 1));
    }
    let mut pictures = 0u32;
    loop {
        match *b.get(at)? {
            0x3b => {
                if at + 1 != b.len() {
                    return None;
                }
                break;
            }
            0x21 => {
                b.get(at + 1)?;
                at = skip_sub_blocks(b, at + 2)?;
            }
            0x2c => {
                // The picture lies within the screen: its offset and its own size, from the
                // descriptor, never reach past the width and height read above.
                let (left, top) = (u16_le(b, at + 1)?, u16_le(b, at + 3)?);
                let (own_width, own_height) = (u16_le(b, at + 5)?, u16_le(b, at + 7)?);
                if own_width == 0
                    || own_height == 0
                    || left + own_width > width
                    || top + own_height > height
                {
                    return None;
                }
                let local = *b.get(at + 9)?;
                at += 10;
                if local & 0x80 != 0 {
                    at += 3 * (1 << ((local & 0x07) + 1));
                }
                if *b.get(at)? > 11 {
                    return None;
                }
                at = skip_sub_blocks(b, at + 1)?;
                pictures += 1;
            }
            _ => return None,
        }
    }
    if pictures == 0 {
        return None;
    }
    Some(Size {
        width,
        height,
        animated: pictures > 1,
    })
}

/// A lossy `VP8 ` bitstream: a key frame, the start code 9D 01 2A, then 14-bit width and height.
fn vp8_size(d: &[u8]) -> Option<(u32, u32)> {
    if d.first()? & 0x01 != 0 || d.get(3..6)? != [0x9d, 0x01, 0x2a] {
        return None;
    }
    Some((u16_le(d, 6)? & 0x3fff, u16_le(d, 8)? & 0x3fff))
}

/// A lossless `VP8L` bitstream: the signature 2F, 14-bit width and height less one, version 0.
fn vp8l_size(d: &[u8]) -> Option<(u32, u32)> {
    if *d.first()? != 0x2f {
        return None;
    }
    let bits = u32_le(d, 1)?;
    if bits >> 29 != 0 {
        return None;
    }
    Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
}

/// WebP: the RIFF size must cover the file exactly; then every chunk (type, length, data, a pad
/// byte when the length is odd), each whole within it. The first chunk is `VP8 `, `VP8L` or
/// `VP8X`; there is exactly one picture (`VP8 ` or `VP8L`, read as above), and with `VP8X` its
/// size must be the canvas's. The animation flag of `VP8X`, or an `ANIM` or `ANMF` chunk, makes it
/// an animation.
fn webp_size(b: &[u8]) -> Option<Size> {
    let riff = u32_le(b, 4)? as usize;
    if riff < 4 || riff.checked_add(8)? != b.len() {
        return None;
    }
    let mut at = 12;
    let mut canvas: Option<(u32, u32)> = None;
    let mut picture: Option<(u32, u32)> = None;
    let mut animated = false;
    while at < b.len() {
        let kind = b.get(at..at + 4)?;
        let length = u32_le(b, at + 4)? as usize;
        let data = at + 8;
        let end = data.checked_add(length)?.checked_add(length & 1)?;
        if end > b.len() {
            return None;
        }
        let body = &b[data..data + length];
        let first = at == 12;
        match kind {
            b"VP8X" => {
                if !first || length < 10 {
                    return None;
                }
                animated |= body[0] & 0x02 != 0;
                canvas = Some((u24_le(body, 4)? + 1, u24_le(body, 7)? + 1));
            }
            b"VP8 " | b"VP8L" => {
                if picture.is_some() {
                    return None;
                }
                picture = Some(if kind == b"VP8 " {
                    vp8_size(body)?
                } else {
                    vp8l_size(body)?
                });
            }
            _ if first => return None,
            b"ANIM" | b"ANMF" => animated = true,
            _ => {}
        }
        at = end;
    }
    if animated {
        let (width, height) = canvas?;
        return Some(Size {
            width,
            height,
            animated: true,
        });
    }
    let (width, height) = picture?;
    if canvas.is_some_and(|c| c != (width, height)) {
        return None;
    }
    Some(Size {
        width,
        height,
        animated: false,
    })
}

/// A file name as a label: its last path part, without control characters or the marks that turn
/// text around, at most [`MAX_NAME_CHARS`] characters; "image" with the type's extension when
/// nothing is left.
pub fn label(name: &str, kind: ImageType) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !is_unsafe_name_char(*c)).collect();
    let clean: String = clean.trim().chars().take(MAX_NAME_CHARS).collect();
    let clean = clean.trim_end().to_owned();
    if clean.is_empty() {
        format!("image.{}", kind.extension())
    } else {
        clean
    }
}

fn is_unsafe_name_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn megabytes_reads_well() {
        assert_eq!(megabytes(MAX_IMAGE_BYTES), "10");
        assert_eq!(megabytes(5 * 1024 * 1024), "5");
        assert_eq!(megabytes(5 * 1024 * 1024 / 2), "2.5");
    }

    #[test]
    fn label_strips_paths_controls_and_direction_marks() {
        assert_eq!(label("/etc/secret/cat.png", ImageType::Png), "cat.png");
        assert_eq!(label("C:\\Users\\me\\dog.jpg", ImageType::Jpeg), "dog.jpg");
        assert_eq!(label("a\nb\u{202e}gnp.exe", ImageType::Png), "abgnp.exe");
        assert_eq!(label("  \u{200f} ", ImageType::Gif), "image.gif");
        assert_eq!(label("folder/", ImageType::Webp), "image.webp");
        let long = "é".repeat(300);
        assert_eq!(label(&long, ImageType::Png).chars().count(), MAX_NAME_CHARS);
    }
}
