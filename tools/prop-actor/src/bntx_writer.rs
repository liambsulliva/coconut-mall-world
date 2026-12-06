//! Switch 2 (`Ounc`) BNTX v4.1.1 textures: one 2D RGBA8 image with a full mip chain in Orin
//! block-linear layout, and a `_RLT` that both `mkwtrack` and the game load.

use crate::le::{align_up, put, put_u16, put_u32, put_u64, rlt};
use crate::resdic;

#[cfg(test)]
pub const FMT_R8G8B8A8_SRGB: u32 = 0x0B06;

/// Pixel storage: uncompressed, or 8-byte 4x4 blocks (BC1 colour, BC4 single channel), which
/// cut memory eightfold for large upscaled textures, or 16-byte ASTC 4x4 blocks, the only format
/// the shipped layout textures use.
#[derive(Clone, Copy, PartialEq)]
pub enum Format {
    Rgba8,
    Bc1,
    Bc4,
    Astc4x4,
}

impl Format {
    fn code(self, srgb: bool) -> u32 {
        let kind = match self {
            Format::Rgba8 => 0x0B,
            Format::Bc1 => 0x1A,
            Format::Bc4 => 0x1D,
            Format::Astc4x4 => 0x2D,
        };
        kind << 8 | if srgb && self != Format::Bc4 { 0x06 } else { 0x01 }
    }

    /// The surface as tiling sees it: (bytes, bytes per row, rows).
    fn encode(self, rgba: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
        match self {
            Format::Rgba8 => (rgba.to_vec(), w * 4, h),
            Format::Bc1 | Format::Bc4 => (crate::bc::compress(rgba, w, h, self == Format::Bc4), w.div_ceil(4) * 8, h.div_ceil(4)),
            Format::Astc4x4 => (crate::astc::compress(rgba, w, h), w.div_ceil(4) * 16, h.div_ceil(4)),
        }
    }
}

/// Byte offset of (x, y) inside a 64x8-byte Orin GOB.
pub fn gob_offset(x: usize, y: usize) -> usize {
    (x / 32) * 256 + (y / 4) * 128 + ((x % 32) / 16) * 64 + (y % 4) * 16 + (x % 16)
}

/// Block height (log2 GOBs, 0..=4) for a mip 0 surface `rows` tall.
pub fn block_height_log2(rows: usize) -> u32 {
    mip_block_height(4, rows).trailing_zeros()
}

/// The block height in GOBs a mip `rows` tall uses, shrunk from the base level's.
pub fn mip_block_height(base_log2: u32, rows: usize) -> usize {
    let mut bh = 1usize << base_log2;
    while bh > 1 && rows <= (bh / 2) * 8 {
        bh /= 2;
    }
    bh
}

fn block_linear(width_bytes: usize, rows: usize, block_height: usize, mut copy: impl FnMut(usize, usize, usize)) {
    let gobs_wide = width_bytes.div_ceil(64);
    let block_rows = 8 * block_height;
    let block_bytes = 512 * block_height;
    for y in 0..rows {
        let row_base = (y / block_rows) * gobs_wide * block_bytes + ((y % block_rows) / 8) * 512;
        for x in (0..width_bytes).step_by(16) {
            let tiled = row_base + (x / 64) * block_bytes + gob_offset(x & 63, y & 7);
            copy(tiled, y * width_bytes + x, 16.min(width_bytes - x));
        }
    }
}

/// Tile a row-major surface `rows` x `width_bytes` into Orin block-linear layout.
pub fn tile(linear: &[u8], width_bytes: usize, rows: usize, block_height: usize) -> Vec<u8> {
    let blocks_tall = rows.div_ceil(8 * block_height);
    let mut out = vec![0; blocks_tall * width_bytes.div_ceil(64) * 512 * block_height];
    block_linear(width_bytes, rows, block_height, |t, l, n| out[t..t + n].copy_from_slice(&linear[l..l + n]));
    out
}

/// A shipped single-mip ASTC 4x4 sRGB layout BNTX with its image replaced by `rgba`, encoded
/// and tiled the way the file stores it. Every byte outside the image stays as shipped,
/// including the memory pool block.
pub fn replace_image(template: &[u8], rgba: &[u8], w: usize, h: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let tex = mkwtrack::bntx::parse(template)?.remove(0);
    if (tex.width as usize, tex.height as usize, tex.format, tex.mip_count, tex.array_count) != (w, h, 0x2D06, 1, 1) {
        return Err(format!("{}: expected one {w}x{h} ASTC 4x4 sRGB mip, found {}x{} format {:#06x} with {} mips", tex.name, tex.width, tex.height, tex.format, tex.mip_count).into());
    }
    let (bx, by) = (w.div_ceil(4), h.div_ceil(4));
    let tiled = tile(&crate::astc::compress(rgba, w, h), bx * 16, by, mip_block_height(tex.block_height_log2, by));
    let off = tex.mip_offsets[0];
    if off + tiled.len() > template.len() {
        return Err(format!("{}: image runs {} bytes past the file", tex.name, off + tiled.len() - template.len()).into());
    }
    let mut out = template.to_vec();
    out[off..off + tiled.len()].copy_from_slice(&tiled);
    Ok(out)
}

#[cfg(test)]
pub fn untile(tiled: &[u8], width_bytes: usize, rows: usize, block_height: usize) -> Vec<u8> {
    let mut out = vec![0; width_bytes * rows];
    block_linear(width_bytes, rows, block_height, |t, l, n| out[l..l + n].copy_from_slice(&tiled[t..t + n]));
    out
}

/// 2x2 box filter, rounding to nearest.
fn downsample(rgba: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0; nw * nh * 4];
    for y in 0..nh {
        let (y0, y1) = ((y * 2).min(h - 1), (y * 2 + 1).min(h - 1));
        for x in 0..nw {
            let (x0, x1) = ((x * 2).min(w - 1), (x * 2 + 1).min(w - 1));
            let src = [(y0, x0), (y0, x1), (y1, x0), (y1, x1)].map(|(yy, xx)| (yy * w + xx) * 4);
            for c in 0..4 {
                let sum: u32 = src.iter().map(|&i| rgba[i + c] as u32).sum();
                out[(y * nw + x) * 4 + c] = ((sum + 2) >> 2) as u8;
            }
        }
    }
    (out, nw, nh)
}

/// The full BNTX file for one texture.
#[cfg(test)]
pub fn build(name: &str, width: usize, height: usize, rgba: &[u8], srgb: bool, has_alpha: bool) -> Vec<u8> {
    let channels = if has_alpha { [2, 3, 4, 5] } else { [2, 3, 4, 1] };
    build_with_channels(name, width, height, rgba, srgb, channels)
}

/// The full BNTX file for one texture with explicit `BRTI+0x58` channel swizzle
/// (`0=zero, 1=one, 2=R, 3=G, 4=B, 5=A`).
pub fn build_with_channels(name: &str, width: usize, height: usize, rgba: &[u8], srgb: bool, channels: [u8; 4]) -> Vec<u8> {
    build_ex(name, width, height, rgba, srgb, channels, true, 9, Format::Rgba8, false)
}

/// A mipmapped BNTX stored as `format`.
pub fn build_format(name: &str, width: usize, height: usize, rgba: &[u8], srgb: bool, channels: [u8; 4], format: Format) -> Vec<u8> {
    build_ex(name, width, height, rgba, srgb, channels, true, 9, format, false)
}

/// Single-mip layout BNTX laid out like every shipped `Layout/*.bntx.zs`: ASTC 4x4, 4 KiB
/// alignment and the in-file memory pool block the layout loader sets the texture up in.
pub fn build_ui_single_mip(name: &str, width: usize, height: usize, rgba: &[u8], srgb: bool, channels: [u8; 4]) -> Vec<u8> {
    build_ex(name, width, height, rgba, srgb, channels, false, 12, Format::Astc4x4, true)
}

/// Size of the runtime memory pool block shipped layout textures reserve after the `Ounc` header.
const MEMORY_POOL_SIZE: usize = 0x140;

#[allow(clippy::too_many_arguments)]
fn build_ex(
    name: &str,
    width: usize,
    height: usize,
    rgba: &[u8],
    srgb: bool,
    channels: [u8; 4],
    mipmapped: bool,
    align_shift: u8,
    format: Format,
    memory_pool: bool,
) -> Vec<u8> {
    assert_eq!(rgba.len(), width * height * 4, "{name}: RGBA size");
    let fmt = format.code(srgb);
    let mut mips = vec![(rgba.to_vec(), width, height)];
    if mipmapped {
        loop {
            let (last, w, h) = mips.last().unwrap();
            if *w <= 1 && *h <= 1 {
                break;
            }
            let next = downsample(last, *w, *h);
            mips.push(next);
        }
    }
    let bh_log2 = block_height_log2(if format == Format::Rgba8 { height } else { height.div_ceil(4) });
    let data_align = 1usize << align_shift;

    // Mips sit one after another, each 512-byte aligned.
    let mut tiled_mips = vec![];
    let mut mip_rel = vec![];
    let mut cur = 0;
    for (m, w, h) in &mips {
        let (data, row_bytes, rows) = format.encode(m, *w, *h);
        let t = tile(&data, row_bytes, rows, mip_block_height(bh_log2, rows));
        mip_rel.push(cur);
        cur = align_up(cur + t.len(), 512);
        tiled_mips.push(t);
    }
    let image_size = cur;

    // Section 0: header (0x20), Ounc container (0x38), memory pool block (layout textures only),
    // info pointer array (0x08), _STR, _DIC, BRTI (0xA0) with its two 0x100 runtime slots, mip
    // offsets. BRTD then starts so that its data is `data_align`-aligned.
    let pool_off = 0x58;
    let info_arr_off = pool_off + if memory_pool { MEMORY_POOL_SIZE } else { 0 };
    let str_off = info_arr_off + 8;
    let empty_str_off = str_off + 0x14;
    let mut str_payload = vec![0u8; 4];
    let name_str_off = str_off + 0x14 + str_payload.len();
    str_payload.extend((name.len() as u16).to_le_bytes());
    str_payload.extend(name.as_bytes());
    str_payload.push(0);
    if str_payload.len() & 1 == 1 {
        str_payload.push(0);
    }
    let str_size = align_up(0x14 + str_payload.len(), 8);

    let dict_off = str_off + str_size;
    let nodes = resdic::build(&[name]).expect("one name");
    let dict_size = 8 + nodes.len() * 16;
    let brti_off = align_up(dict_off + dict_size, 8);
    let str_span = (brti_off - str_off) as u32;
    let tex_slot_off = brti_off + 0xA0;
    let view_slot_off = tex_slot_off + 0x100;
    let mips_arr_off = view_slot_off + 0x100;
    let sec0_end = align_up(mips_arr_off + mips.len() * 8, 8);
    let brtd_data_off = align_up(sec0_end + 0x10, data_align);
    let brtd_off = brtd_data_off - 0x10;
    let brtd_size = 0x10 + image_size;
    let rlt_off = align_up(brtd_off + brtd_size, data_align);

    let mut sec0_ptrs: Vec<usize> = (0..nodes.len()).map(|i| dict_off + 8 + i * 16 + 8).collect();
    sec0_ptrs.extend([0x28, 0x38, info_arr_off]);
    if memory_pool {
        sec0_ptrs.push(0x40);
    }
    sec0_ptrs.extend([0x60, 0x68, 0x70, 0x80, 0x88].map(|o| brti_off + o));
    let mut sec1_ptrs = vec![0x30];
    sec1_ptrs.extend((0..mips.len()).map(|m| mips_arr_off + 8 * m));
    let rlt_bytes = rlt(rlt_off, &[(0, sec0_end, sec0_ptrs), (brtd_off, brtd_size, sec1_ptrs)]);
    let file_size = rlt_off + rlt_bytes.len();
    let mut buf = vec![0u8; file_size];

    put(&mut buf, 0, b"BNTX\0\0\0\0");
    put_u32(&mut buf, 0x08, 0x0004_0101);
    put_u16(&mut buf, 0x0C, 0xFEFF);
    buf[0x0E] = align_shift; // alignment 1 << align_shift
    buf[0x0F] = 0x40; // 64-bit addresses
    put_u32(&mut buf, 0x10, (name_str_off + 2) as u32);
    put_u16(&mut buf, 0x16, str_off as u16);
    put_u32(&mut buf, 0x18, rlt_off as u32);
    put_u32(&mut buf, 0x1C, file_size as u32);

    put(&mut buf, 0x20, b"Ounc");
    put_u32(&mut buf, 0x24, 1);
    put_u64(&mut buf, 0x28, info_arr_off as u64);
    put_u64(&mut buf, 0x30, brtd_off as u64);
    put_u64(&mut buf, 0x38, dict_off as u64);
    if memory_pool {
        put_u64(&mut buf, 0x40, pool_off as u64);
    }
    put_u64(&mut buf, info_arr_off, brti_off as u64);

    put(&mut buf, str_off, b"_STR");
    put_u32(&mut buf, str_off + 4, str_span);
    put_u32(&mut buf, str_off + 8, str_span);
    put_u32(&mut buf, str_off + 0x10, 1);
    put(&mut buf, str_off + 0x14, &str_payload);

    put(&mut buf, dict_off, b"_DIC");
    put_u32(&mut buf, dict_off + 4, (nodes.len() - 1) as u32);
    for (i, n) in nodes.iter().enumerate() {
        let o = dict_off + 8 + i * 16;
        put_u32(&mut buf, o, n.ref_bit as u32);
        put_u16(&mut buf, o + 4, n.left);
        put_u16(&mut buf, o + 6, n.right);
        put_u64(&mut buf, o + 8, if i == 0 { empty_str_off } else { name_str_off } as u64);
    }

    let b = brti_off;
    let brti_span = (brtd_off - brti_off) as u32;
    put(&mut buf, b, b"BRTI");
    put_u32(&mut buf, b + 4, brti_span);
    put_u64(&mut buf, b + 8, brti_span as u64);
    buf[b + 0x10] = 0x09; // flags, as shipped Ounc BNTX have
    buf[b + 0x11] = 2; // 2D
    put_u16(&mut buf, b + 0x16, mips.len() as u16);
    // Shipped textures all carry 0x000100c9 in the last word; model textures load with 0x00010007.
    let layout_word = if memory_pool { 0x0001_00C9 } else { 0x0001_0007 };
    let words = [1, fmt, 0x21, width as u32, height as u32, 1, 1, bh_log2, layout_word];
    for (i, v) in words.into_iter().enumerate() {
        put_u32(&mut buf, b + 0x18 + 4 * i, v);
    }
    put_u32(&mut buf, b + 0x50, image_size as u32);
    put_u32(&mut buf, b + 0x54, 0x200);
    put(&mut buf, b + 0x58, &channels);
    buf[b + 0x5C] = 1; // image dimension 2D
    put_u64(&mut buf, b + 0x60, name_str_off as u64);
    put_u64(&mut buf, b + 0x68, 0x20);
    put_u64(&mut buf, b + 0x70, mips_arr_off as u64);
    put_u64(&mut buf, b + 0x80, tex_slot_off as u64);
    put_u64(&mut buf, b + 0x88, view_slot_off as u64);

    for (m, rel) in mip_rel.iter().enumerate() {
        put_u64(&mut buf, mips_arr_off + 8 * m, (brtd_data_off + rel) as u64);
    }
    put(&mut buf, brtd_off, b"BRTD");
    put_u64(&mut buf, brtd_off + 8, brtd_size as u64);
    for (rel, t) in mip_rel.iter().zip(&tiled_mips) {
        put(&mut buf, brtd_data_off + rel, t);
    }
    put(&mut buf, rlt_off, &rlt_bytes);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::le::{u16_at, u32_at, u64_at};

    #[test]
    fn gob_covers_every_byte() {
        let seen: std::collections::BTreeSet<_> = (0..8).flat_map(|y| (0..64).map(move |x| gob_offset(x, y))).collect();
        assert_eq!(seen.len(), 512);
    }

    #[test]
    fn tiling_round_trips() {
        for (w, h) in [(1, 1), (4, 4), (32, 16), (64, 64), (128, 96), (256, 128)] {
            let lin: Vec<u8> = (0..w * h * 4).map(|i| (i * 37 + 13) as u8).collect();
            let bh = 1 << block_height_log2(h);
            assert_eq!(untile(&tile(&lin, w * 4, h, bh), w * 4, h, bh), lin, "{w}x{h}");
        }
    }

    #[test]
    fn header_and_rlt() {
        let (w, h) = (64, 32);
        let raw = build("Stage_CoconutMall_test_Alb", w, h, &[200, 100, 50, 255].repeat(w * h), true, false);
        assert_eq!(&raw[..4], b"BNTX");
        assert_eq!(&raw[0x20..0x24], b"Ounc");
        assert_eq!(u32_at(&raw, 0x24), 1);
        let brti = u64_at(&raw, u64_at(&raw, 0x28) as usize) as usize;
        assert_eq!(&raw[brti..brti + 4], b"BRTI");
        assert_eq!(u16_at(&raw, brti + 0x16), 7);
        assert_eq!(u32_at(&raw, brti + 0x1C), FMT_R8G8B8A8_SRGB);
        assert_eq!((u32_at(&raw, brti + 0x24), u32_at(&raw, brti + 0x28)), (w as u32, h as u32));
        let rlt = u32_at(&raw, 0x18) as usize;
        assert_eq!(&raw[rlt..rlt + 4], b"_RLT");
        assert_eq!(u64_at(&raw, brti + 0x80), brti as u64 + 0xA0);
        assert_eq!(u64_at(&raw, brti + 0x88), brti as u64 + 0x1A0);
        assert_eq!(u32_at(&raw, rlt + 0x10 + 0x18 + 0x14), 2);
        assert_eq!(raw.len(), u32_at(&raw, 0x1C) as usize);
    }

    #[test]
    fn mkwtrack_decodes_it() {
        let (w, h) = (16, 8);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 255 - i as u8, 7, 255]).collect();
        let raw = build("T", w, h, &rgba, false, false);
        let tex = mkwtrack::bntx::parse(&raw).expect("parse");
        assert_eq!(tex.len(), 1);
        assert!(tex[0].orin);
        assert_eq!(tex[0].name, "T");
        let img = mkwtrack::bntx::decode(&raw, &tex[0], 4096).expect("decode");
        assert_eq!(img.rgba, rgba);
    }

    #[test]
    fn block_compressed_decode_close() {
        let (w, h) = (96, 40);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 2) as u8, (i / w * 5) as u8, 90, 255]).collect();
        for (format, code) in [(Format::Bc1, 0x1A06), (Format::Bc4, 0x1D01)] {
            let raw = build_format("T", w, h, &rgba, true, [2, 3, 4, 1], format);
            let tex = mkwtrack::bntx::parse(&raw).expect("parse");
            assert_eq!(tex[0].format, code);
            let img = mkwtrack::bntx::decode(&raw, &tex[0], 4096).expect("decode");
            let channels = if format == Format::Bc4 { 1 } else { 3 };
            let err: f64 = img.rgba.chunks(4).zip(rgba.chunks(4)).map(|(a, b)| (0..channels).map(|c| (a[c] as f64 - b[c] as f64).powi(2)).sum::<f64>()).sum::<f64>()
                / (w * h * channels) as f64;
            assert!(err.sqrt() < 6.0, "{code:#x} rms {}", err.sqrt());
        }
    }

    #[test]
    fn mask_channels_replicate_red() {
        let raw = build_with_channels("M", 4, 4, &[128; 4 * 4 * 4], false, [2, 2, 2, 2]);
        let brti = u64_at(&raw, u64_at(&raw, 0x28) as usize) as usize;
        assert_eq!(&raw[brti + 0x58..brti + 0x5C], &[2, 2, 2, 2]);
    }

    #[test]
    fn layout_texture_matches_shipped_layout() {
        // A minimap-like image: clear background, a grey road with a soft dark edge, odd size.
        let (w, h) = (75, 42);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let d = ((i % w) as i32 - 37).abs();
                match d {
                    0..=10 => [226, 226, 226, 255],
                    11..=18 => [0, 0, 0, (110 - (d - 11) * 14) as u8],
                    _ => [0; 4],
                }
            })
            .collect();
        let raw = build_ui_single_mip("MiniMap_T", w, h, &rgba, true, [2, 3, 4, 5]);
        assert_eq!(raw[0x0E], 12);
        assert_eq!(u64_at(&raw, 0x40), 0x58);
        assert_eq!(u64_at(&raw, 0x28), 0x58 + 0x140);
        assert_eq!(u16_at(&raw, 0x16), 0x1A0);
        let brti = u64_at(&raw, u64_at(&raw, 0x28) as usize) as usize;
        assert_eq!(u32_at(&raw, brti + 0x38), 0x0001_00C9);
        let rlt = u32_at(&raw, 0x18) as usize;
        let runs: Vec<(u32, u32)> =
            (0..u32_at(&raw, rlt + 0x10 + 0x14) as usize).map(|e| (u32_at(&raw, rlt + 0x40 + 8 * e), raw[rlt + 0x40 + 8 * e + 6] as u32)).collect();
        assert!(runs.iter().any(|&(at, n)| at <= 0x40 && 0x40 < at + 8 * n), "pool pointer not relocated: {runs:x?}");
        let tex = mkwtrack::bntx::parse(&raw).expect("parse");
        assert_eq!((tex[0].format, tex[0].mip_count, tex[0].width, tex[0].height), (0x2D06, 1, w as u32, h as u32));
        let img = mkwtrack::bntx::decode(&raw, &tex[0], 4096).expect("decode");
        let diffs: Vec<i32> = img.rgba.iter().zip(&rgba).map(|(&a, &b)| (a as i32 - b as i32).abs()).collect();
        let rms = (diffs.iter().map(|&d| (d * d) as f64).sum::<f64>() / diffs.len() as f64).sqrt();
        let worst = *diffs.iter().max().unwrap();
        assert!(rms < 4.0 && worst <= 32, "rms {rms:.2}, worst channel error {worst}");
        // Clear and fully grey areas come back exact.
        assert_eq!(&img.rgba[..4], &[0, 0, 0, 0]);
        assert_eq!(&img.rgba[(10 * w + 37) * 4..][..4], &[226, 226, 226, 255]);
    }
}
