//! A small ASTC 4x4 LDR encoder for layout textures, which the game ships only as ASTC 4x4 sRGB.
//! Every block has one partition with 8-bit RGBA endpoints (colour endpoint mode 12) and a 4x4
//! grid of 2-bit weights. The endpoints follow the principal axis of the block's colours and are
//! refined by least squares, and errors are measured the way an sRGB decoder interpolates.

/// Block mode 0x42: a 4x4 weight grid of 2-bit weights, one plane. With one partition and
/// colour endpoint mode 12 that leaves 79 bits for colour, so the eight endpoint values take
/// 8 bits each and nothing needs trits or quints.
const HEADER: u128 = 0x042 | (12 << 13);
/// Weight values 0 to 3 as the decoder expands them, out of 64.
const WEIGHTS: [u32; 4] = [0, 21, 43, 64];

/// Encode `w` x `h` RGBA8 into 16-byte blocks, row by row of blocks. Fully transparent texels
/// take the colour of their block's visible ones, so the colour line follows what shows.
pub fn compress(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w.div_ceil(4) * h.div_ceil(4) * 16);
    for by in 0..h.div_ceil(4) {
        for bx in 0..w.div_ceil(4) {
            let mut px = [[0u8; 4]; 16];
            for (i, p) in px.iter_mut().enumerate() {
                let (x, y) = ((bx * 4 + i % 4).min(w - 1), (by * 4 + i / 4).min(h - 1));
                p.copy_from_slice(&rgba[(y * w + x) * 4..][..4]);
            }
            let (mut acc, mut n) = ([0u32; 3], 0u32);
            for p in px.iter().filter(|p| p[3] > 0) {
                for c in 0..3 {
                    acc[c] += p[c] as u32 * p[3] as u32;
                }
                n += p[3] as u32;
            }
            if n > 0 {
                for p in px.iter_mut().filter(|p| p[3] == 0) {
                    for c in 0..3 {
                        p[c] = (acc[c] / n) as u8;
                    }
                }
            }
            out.extend(block(&px).to_le_bytes());
        }
    }
    out
}

/// One channel as an sRGB ASTC decoder interpolates it.
fn lerp(e0: u8, e1: u8, w: u32) -> u8 {
    let (c0, c1) = (((e0 as u32) << 8) | 0x80, ((e1 as u32) << 8) | 0x80);
    (((c0 * (64 - w) + c1 * w + 32) >> 6) >> 8) as u8
}

fn texel_error(p: [u8; 4], e0: [u8; 4], e1: [u8; 4], w: u32) -> u32 {
    (0..4)
        .map(|c| {
            let d = p[c] as i32 - lerp(e0[c], e1[c], w) as i32;
            (d * d) as u32
        })
        .sum()
}

/// Best weight per texel and the block's total error.
fn assign(px: &[[u8; 4]; 16], e0: [u8; 4], e1: [u8; 4]) -> ([usize; 16], u32) {
    let mut ws = [0; 16];
    let mut total = 0;
    for (k, &p) in px.iter().enumerate() {
        let (best, err) = (0..4).map(|q| (q, texel_error(p, e0, e1, WEIGHTS[q]))).min_by_key(|&(_, e)| e).unwrap();
        ws[k] = best;
        total += err;
    }
    (ws, total)
}

/// Endpoints for `px`: the line along the principal axis of its colours, refined by least
/// squares against the weights it gives.
fn endpoints(px: &[[u8; 4]; 16]) -> ([u8; 4], [u8; 4], [usize; 16]) {
    let f: Vec<[f64; 4]> = px.iter().map(|p| p.map(f64::from)).collect();
    let mean: Vec<f64> = (0..4).map(|c| f.iter().map(|p| p[c]).sum::<f64>() / 16.0).collect();
    let mut cov = [[0f64; 4]; 4];
    for p in &f {
        for i in 0..4 {
            for j in 0..4 {
                cov[i][j] += (p[i] - mean[i]) * (p[j] - mean[j]);
            }
        }
    }
    let mut axis = [1.0, 1.0, 1.0, 1.0];
    for _ in 0..12 {
        let next: Vec<f64> = (0..4).map(|i| (0..4).map(|j| cov[i][j] * axis[j]).sum()).collect();
        let len = next.iter().map(|v| v * v).sum::<f64>().sqrt();
        if len < 1e-9 {
            break;
        }
        axis = [next[0] / len, next[1] / len, next[2] / len, next[3] / len];
    }
    let t: Vec<f64> = f.iter().map(|p| (0..4).map(|c| (p[c] - mean[c]) * axis[c]).sum()).collect();
    let (lo, hi) = t.iter().fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    let q = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    let mut e0 = [0, 1, 2, 3].map(|c| q(mean[c] + axis[c] * lo));
    let mut e1 = [0, 1, 2, 3].map(|c| q(mean[c] + axis[c] * hi));
    let (mut ws, mut err) = assign(px, e0, e1);
    for _ in 0..3 {
        // Least squares for e0 and e1 given each texel's weight fraction.
        let (mut aa, mut ab, mut bb) = (0f64, 0f64, 0f64);
        let (mut ax, mut bx) = ([0f64; 4], [0f64; 4]);
        for (k, p) in f.iter().enumerate() {
            let s = WEIGHTS[ws[k]] as f64 / 64.0;
            let (a, b) = (1.0 - s, s);
            aa += a * a;
            ab += a * b;
            bb += b * b;
            for c in 0..4 {
                ax[c] += a * p[c];
                bx[c] += b * p[c];
            }
        }
        let det = aa * bb - ab * ab;
        if det.abs() < 1e-9 {
            break;
        }
        let n0 = [0, 1, 2, 3].map(|c| q((ax[c] * bb - bx[c] * ab) / det));
        let n1 = [0, 1, 2, 3].map(|c| q((bx[c] * aa - ax[c] * ab) / det));
        let (nws, nerr) = assign(px, n0, n1);
        if nerr >= err {
            break;
        }
        (e0, e1, ws, err) = (n0, n1, nws, nerr);
    }
    (e0, e1, ws)
}

fn block(px: &[[u8; 4]; 16]) -> u128 {
    let (mut e0, mut e1, mut ws) = endpoints(px);
    // Mode 12 swaps the endpoints and blue-contracts them unless the second's RGB sum is at
    // least the first's; swap them here instead, and the weights with them.
    let sum = |e: [u8; 4]| e[..3].iter().map(|&v| v as u32).sum::<u32>();
    if sum(e1) < sum(e0) {
        (e0, e1) = (e1, e0);
        for w in &mut ws {
            *w = 3 - *w;
        }
    }
    let mut bits = HEADER;
    for (k, v) in [e0[0], e1[0], e0[1], e1[1], e0[2], e1[2], e0[3], e1[3]].into_iter().enumerate() {
        bits |= (v as u128) << (17 + 8 * k);
    }
    // Weights are read from the top of the block down, least significant bit first.
    for (i, &w) in ws.iter().enumerate() {
        for j in 0..2 {
            if w >> j & 1 == 1 {
                bits |= 1 << (127 - (2 * i + j));
            }
        }
    }
    bits
}
