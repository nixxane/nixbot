//! The game's NTX1 textures (asset schema 6, release protocol 28: every archive image, item icons
//! included) as PNG, for what only takes PNG: the fleet page's item icons and Telegram's alert
//! photos. The window decodes map tiles itself (app/ui/index.html ntxDecode); this is the same
//! decoding, the first mip only.
//!
//! NTX1: a 20-byte header (magic "NTX1", width, height, format, mip count, little-endian u32 each),
//! then the pixels: format 21 is BGRA, 8 bits each; else a DXT1, DXT3 or DXT5 four-cc and 4x4 blocks.

use anyhow::{bail, Result};

const MAGIC: u32 = 0x3158_544e; // "NTX1"
const BGRA: u32 = 21;
const DXT1: u32 = 0x3154_5844;
const DXT3: u32 = 0x3354_5844;
const DXT5: u32 = 0x3554_5844;
/// Larger is not an icon or a tile: refused rather than allocated.
const MAX_SIDE: u32 = 2048;

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// The first mip as RGBA: (width, height, pixels).
pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    if bytes.len() < 20 || u32_at(bytes, 0) != MAGIC {
        bail!("not an NTX1 texture");
    }
    let (w, h, code) = (u32_at(bytes, 4), u32_at(bytes, 8), u32_at(bytes, 12));
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        bail!("bad texture size {w}x{h}");
    }
    let (wu, hu) = (w as usize, h as usize);
    let mut px = vec![0u8; wu * hu * 4];
    if code == BGRA {
        if bytes.len() < 20 + wu * hu * 4 {
            bail!("truncated texture");
        }
        for (o, s) in px.chunks_exact_mut(4).zip(bytes[20..].chunks_exact(4)) {
            o.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }
        return Ok((w, h, px));
    }
    let block = match code {
        DXT1 => 8,
        DXT3 | DXT5 => 16,
        _ => bail!("unsupported texture format {code:#x}"),
    };
    let (cols, rows) = (wu.div_ceil(4), hu.div_ceil(4));
    if bytes.len() < 20 + cols * rows * block {
        bail!("truncated texture");
    }
    for by in 0..rows {
        for bx in 0..cols {
            let at = 20 + (by * cols + bx) * block;
            let color = at + if block == 16 { 8 } else { 0 };
            let (c0, c1) = (u16_at(bytes, color), u16_at(bytes, color + 2));
            let three = code == DXT1 && c0 <= c1;
            let mut pal = [[0u8; 4]; 4];
            for (k, c) in [c0, c1].into_iter().enumerate() {
                let (r, g, b) = ((c >> 11) as u8, ((c >> 5) & 63) as u8, (c & 31) as u8);
                pal[k] = [(r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2), 255];
            }
            for ch in 0..3 {
                let (a, b) = (pal[0][ch] as u32, pal[1][ch] as u32);
                pal[2][ch] = if three { (a + b) / 2 } else { (2 * a + b) / 3 } as u8;
                pal[3][ch] = if three { 0 } else { ((a + 2 * b) / 3) as u8 };
            }
            pal[2][3] = 255;
            pal[3][3] = if three { 0 } else { 255 };
            let sel = u32_at(bytes, color + 4);
            for p in 0..16usize {
                let (x, y) = (bx * 4 + (p & 3), by * 4 + (p >> 2));
                if x >= wu || y >= hu {
                    continue;
                }
                let o = (y * wu + x) * 4;
                px[o..o + 4].copy_from_slice(&pal[((sel >> (p * 2)) & 3) as usize]);
                if code == DXT3 {
                    px[o + 3] = ((bytes[at + (p >> 1)] >> ((p & 1) * 4)) & 15) * 17;
                } else if code == DXT5 {
                    px[o + 3] = dxt5_alpha(bytes, at, p);
                }
            }
        }
    }
    Ok((w, h, px))
}

fn dxt5_alpha(b: &[u8], at: usize, p: usize) -> u8 {
    let (a0, a1) = (b[at] as u32, b[at + 1] as u32);
    let bit = p * 3;
    let byte = at + 2 + (bit >> 3);
    let pair = b[byte] as u32 | (b.get(byte + 1).copied().unwrap_or(0) as u32) << 8;
    let s = (pair >> (bit & 7)) & 7;
    (match s {
        0 => a0,
        1 => a1,
        _ if a0 > a1 => ((8 - s) * a0 + (s - 1) * a1) / 7,
        6 => 0,
        7 => 255,
        _ => ((6 - s) * a0 + (s - 1) * a1) / 5,
    }) as u8
}

/// RGBA pixels as a PNG file.
pub fn png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header()?;
        writer.write_image_data(rgba)?;
    }
    Ok(out)
}

/// An NTX1 texture as a PNG file.
pub fn to_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let (w, h, rgba) = decode(bytes)?;
    png(w, h, &rgba)
}
