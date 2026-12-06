//! A small ASTC 4x4 LDR encoder for layout textures, which the game ships only as ASTC 4x4 sRGB.
//! A block of one colour becomes a void-extent block; any other block gets one partition with
//! 8-bit RGBA endpoints (colour endpoint mode 12) and a 4x4 grid of 2-bit weights.

/// Weight values 0 to 3 as the decoder expands them, out of 64.
const WEIGHTS: [i32; 4] = [0, 21, 43, 64];
/// Block mode 0x042: 4x4 weight grid, one plane, weight range 0 to 3. One partition, CEM 12.
const HEADER: u128 = 0x042 | (12 << 13);
/// Void-extent marker with LDR colour and no extent coordinates.
const VOID_EXTENT: u128 = 0xFFFF_FFFF_FFFF_FDFC;

/// Encode `w` x `h` RGBA8 into 16-byte blocks, row by row of blocks.
pub fn compress(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w.div_ceil(4) * h.div_ceil(4) * 16);
    for by in 0..h.div_ceil(4) {
        for bx in 0..w.div_ceil(4) {
            let mut px = [[0u8; 4]; 16];
            for (i, p) in px.iter_mut().enumerate() {
                let (x, y) = ((bx * 4 + i % 4).min(w - 1), (by * 4 + i / 4).min(h - 1));
                p.copy_from_slice(&rgba[(y * w + x) * 4..][..4]);
            }
            out.extend(block(&px).to_le_bytes());
        }
    }
    out
}

fn dist(a: [u8; 4], b: [u8; 4]) -> i32 {
    (0..4).map(|c| (a[c] as i32 - b[c] as i32).pow(2)).sum()
}

fn lerp(e0: [u8; 4], e1: [u8; 4], w: i32) -> [u8; 4] {
    [0, 1, 2, 3].map(|c| ((e0[c] as i32 * (64 - w) + e1[c] as i32 * w + 32) >> 6) as u8)
}

fn block(px: &[[u8; 4]; 16]) -> u128 {
    if px.iter().all(|&p| p == px[0]) {
        let c = px[0].iter().enumerate().fold(0u128, |acc, (k, &v)| acc | (v as u128 * 257) << (64 + 16 * k));
        return VOID_EXTENT | c;
    }
    // Endpoints: the pair of texels whose 4-step ramp fits the block best.
    let fit = |e0: [u8; 4], e1: [u8; 4], p: [u8; 4]| WEIGHTS.iter().map(|&w| dist(p, lerp(e0, e1, w))).min().unwrap();
    let (mut e0, mut e1, mut best) = (px[0], px[0], i32::MAX);
    for i in 0..16 {
        for j in i + 1..16 {
            let err = px.iter().map(|&p| fit(px[i], px[j], p)).sum();
            if err < best {
                (e0, e1, best) = (px[i], px[j], err);
            }
        }
    }
    // CEM 12 swaps the endpoints and contracts blue when the second's RGB sum is the smaller.
    let sum = |e: [u8; 4]| e[..3].iter().map(|&v| v as u32).sum::<u32>();
    if sum(e1) < sum(e0) {
        (e0, e1) = (e1, e0);
    }
    let mut bits = HEADER;
    for (k, v) in [e0[0], e1[0], e0[1], e1[1], e0[2], e1[2], e0[3], e1[3]].into_iter().enumerate() {
        bits |= (v as u128) << (17 + 8 * k);
    }
    // Weights are read from the top of the block down, least significant bit first.
    for (i, &p) in px.iter().enumerate() {
        let w = (0..4).min_by_key(|&q| dist(p, lerp(e0, e1, WEIGHTS[q]))).unwrap();
        for j in 0..2 {
            if w >> j & 1 == 1 {
                bits |= 1 << (127 - (2 * i + j));
            }
        }
    }
    bits
}
