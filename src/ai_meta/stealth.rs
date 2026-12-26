//! Stealth PNG metadata decoder supporting Alpha and RGB LSB modes, both
//! uncompressed (`*info`) and gzip-compressed (`*comp`).

use std::io::Read as _;
use std::path::Path;

use super::{INFLATE_MAX, plain};

pub(super) const SIG_ALPHA_INFO: &[u8; 15] = b"stealth_pnginfo";
pub(super) const SIG_ALPHA_COMP: &[u8; 15] = b"stealth_pngcomp";
pub(super) const SIG_RGB_INFO: &[u8; 15] = b"stealth_rgbinfo";
pub(super) const SIG_RGB_COMP: &[u8; 15] = b"stealth_rgbcomp";

const SIG_BITS: usize = 15 * 8;

#[derive(Clone, Copy)]
enum Mode {
    Alpha { compressed: bool },
    Rgb { compressed: bool },
}

/// Reads stealth metadata embedded in the lowest bits of a PNG's pixels.
/// Early-exits after reading the first 40 rows (RGB) / 120 rows (Alpha) when
/// no known signature matches.
pub(super) fn read(path: &Path) -> Option<Vec<(String, String)>> {
    let text = read_raw_text(path)?;
    parse_payload(&text)
}

pub(super) fn read_raw_text(path: &Path) -> Option<String> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut reader = png::Decoder::new(file).read_info().ok()?;
    let info = reader.info();
    let (w, h) = (info.width as usize, info.height as usize);
    let channels = match info.color_type {
        png::ColorType::Rgba => 4usize,
        png::ColorType::Rgb => 3usize,
        _ => return None,
    };
    if info.bit_depth != png::BitDepth::Eight || info.interlaced || w.checked_mul(h)? > 200_000_000 {
        return None;
    }
    let has_alpha = channels == 4;
    let total_rgb_bits = w.checked_mul(h)?.checked_mul(3)?;
    let total_alpha_bits = if has_alpha { w.checked_mul(h)? } else { 0 };
    if total_rgb_bits < SIG_BITS + 32 && total_alpha_bits < SIG_BITS + 32 {
        return None;
    }

    let mut sig_alpha = [0u8; 15];
    let mut sig_rgb = [0u8; 15];
    let mut bit_alpha = 0usize;
    let mut bit_rgb = 0usize;
    let mut mode: Option<Mode> = None;

    // Collect packed column-major bitstreams only if signature checking needs more rows.
    let mut rgb_bits: Vec<u8> = Vec::new();
    let mut alpha_bits: Vec<u8> = Vec::new();
    let rgb_stride = (w * 3).div_ceil(8);
    let alpha_stride = w.div_ceil(8);
    let mut rows_read = 0usize;

    while let Some(row) = reader.next_row().ok()? {
        let data = row.data();
        if mode.is_none() {
            if has_alpha && bit_alpha < SIG_BITS {
                push_bit(&mut sig_alpha, bit_alpha, data[3] & 1);
                bit_alpha += 1;
            }
            if bit_rgb < SIG_BITS {
                for &val in data.iter().take(3) {
                    if bit_rgb < SIG_BITS {
                        push_bit(&mut sig_rgb, bit_rgb, val & 1);
                        bit_rgb += 1;
                    }
                }
                if bit_rgb == SIG_BITS {
                    if &sig_rgb == SIG_RGB_INFO {
                        mode = Some(Mode::Rgb { compressed: false });
                    } else if &sig_rgb == SIG_RGB_COMP {
                        mode = Some(Mode::Rgb { compressed: true });
                    } else if !has_alpha {
                        return None;
                    }
                }
            }
            if mode.is_none() && has_alpha && bit_alpha == SIG_BITS {
                if &sig_alpha == SIG_ALPHA_INFO {
                    mode = Some(Mode::Alpha { compressed: false });
                } else if &sig_alpha == SIG_ALPHA_COMP {
                    mode = Some(Mode::Alpha { compressed: true });
                } else {
                    return None;
                }
            }
        }

        if has_alpha && !matches!(mode, Some(Mode::Rgb { .. })) {
            let at = alpha_bits.len();
            alpha_bits.resize(at + alpha_stride, 0);
            for (x, p) in data.as_chunks::<4>().0.iter().enumerate() {
                alpha_bits[at + x / 8] |= (p[3] & 1) << (7 - x % 8);
            }
        }
        if !matches!(mode, Some(Mode::Alpha { .. })) {
            let at = rgb_bits.len();
            rgb_bits.resize(at + rgb_stride, 0);
            for (x, p) in data.chunks_exact(channels).enumerate() {
                for (c, &val) in p.iter().enumerate().take(3) {
                    let bit_x = x * 3 + c;
                    rgb_bits[at + bit_x / 8] |= (val & 1) << (7 - bit_x % 8);
                }
            }
        }
        rows_read += 1;
    }

    if rows_read != h {
        return None;
    }

    let (mode, compressed) = match mode? {
        Mode::Alpha { compressed } => (false, compressed),
        Mode::Rgb { compressed } => (true, compressed),
    };

    let read_bit = |k: usize| -> u8 {
        if mode {
            let pixel_idx = k / 3;
            let ch = k % 3;
            let x = pixel_idx / h;
            let y = pixel_idx % h;
            let bit_x = x * 3 + ch;
            rgb_bits.get(y * rgb_stride + bit_x / 8).map_or(0, |b| (b >> (7 - bit_x % 8)) & 1)
        } else {
            let x = k / h;
            let y = k % h;
            alpha_bits.get(y * alpha_stride + x / 8).map_or(0, |b| (b >> (7 - x % 8)) & 1)
        }
    };
    let read_byte = |byte_idx: usize| -> u8 { (0..8).fold(0u8, |acc, bit| (acc << 1) | read_bit(byte_idx * 8 + bit)) };

    let start = 15usize;
    let bit_len = u32::from_be_bytes(std::array::from_fn(|k| read_byte(start + k))) as usize;
    let byte_len = bit_len / 8;
    let max_bytes = (if mode { total_rgb_bits } else { total_alpha_bits } - SIG_BITS - 32) / 8;
    if byte_len == 0 || byte_len > INFLATE_MAX || byte_len > max_bytes {
        return None;
    }
    let packed: Vec<u8> = (0..byte_len).map(|k| read_byte(start + 4 + k)).collect();
    if compressed {
        let mut text = Vec::new();
        flate2::read::GzDecoder::new(&packed[..]).take(INFLATE_MAX as u64).read_to_end(&mut text).ok()?;
        String::from_utf8(text).ok()
    } else {
        String::from_utf8(packed).ok()
    }
}

fn push_bit(buf: &mut [u8; 15], bit_index: usize, bit: u8) {
    let byte_index = bit_index >> 3;
    let shift = 7 - (bit_index & 7);
    buf[byte_index] |= (bit & 1) << shift;
}

fn parse_payload(text: &str) -> Option<Vec<(String, String)>> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(trimmed).ok()?;
        let mut out: Vec<(String, String)> = map.iter().map(|(k, v)| (k.clone(), plain(v))).collect();
        if map.contains_key("Description") || map.contains_key("Comment") {
            out.retain(|(k, _)| k != "Software");
            out.push(("Software".into(), "NovelAI".into()));
        } else if map.contains_key("sui_image_params") {
            return Some(vec![("parameters".into(), trimmed.to_string())]);
        } else {
            return Some(vec![("prompt".into(), trimmed.to_string())]);
        }
        return Some(out);
    }
    (!trimmed.is_empty()).then(|| vec![("parameters".into(), trimmed.to_string())])
}
