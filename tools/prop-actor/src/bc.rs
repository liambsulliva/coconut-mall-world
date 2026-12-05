//! BC1 (colour) and BC4 (single channel) block compression, row-major by 4x4 block.

fn block(rgba: &[u8], w: usize, h: usize, bx: usize, by: usize) -> [[u8; 4]; 16] {
    let mut px = [[0u8; 4]; 16];
    for (i, p) in px.iter_mut().enumerate() {
        let (x, y) = ((bx * 4 + i % 4).min(w - 1), (by * 4 + i / 4).min(h - 1));
        p.copy_from_slice(&rgba[(y * w + x) * 4..(y * w + x) * 4 + 4]);
    }
    px
}

fn to565(c: [f32; 3]) -> u16 {
    let q = |v: f32, max: f32| (v.clamp(0.0, 255.0) * max / 255.0).round() as u16;
    (q(c[0], 31.0) << 11) | (q(c[1], 63.0) << 5) | q(c[2], 31.0)
}

fn from565(c: u16) -> [f32; 3] {
    let (r, g, b) = ((c >> 11) & 31, (c >> 5) & 63, c & 31);
    [(r << 3 | r >> 2) as f32, (g << 2 | g >> 4) as f32, (b << 3 | b >> 2) as f32]
}

fn bc1_block(px: &[[u8; 4]; 16]) -> [u8; 8] {
    let col: Vec<[f32; 3]> = px.iter().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
    let mean = col.iter().fold([0f32; 3], |a, c| [a[0] + c[0] / 16.0, a[1] + c[1] / 16.0, a[2] + c[2] / 16.0]);
    // Principal axis by power iteration on the covariance.
    let mut cov = [[0f32; 3]; 3];
    for c in &col {
        let d = [c[0] - mean[0], c[1] - mean[1], c[2] - mean[2]];
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += d[i] * d[j];
            }
        }
    }
    let mut axis = [1f32, 1.0, 1.0];
    for _ in 0..8 {
        let n = [0, 1, 2].map(|i| cov[i][0] * axis[0] + cov[i][1] * axis[1] + cov[i][2] * axis[2]);
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len < 1e-6 {
            break;
        }
        axis = n.map(|v| v / len);
    }
    let proj: Vec<f32> = col.iter().map(|c| (c[0] - mean[0]) * axis[0] + (c[1] - mean[1]) * axis[1] + (c[2] - mean[2]) * axis[2]).collect();
    let (lo, hi) = proj.iter().fold((f32::MAX, f32::MIN), |(a, b), &p| (a.min(p), b.max(p)));
    // Inset the endpoints slightly, as the interpolated colours cover the middle of the range.
    let inset = (hi - lo) / 32.0;
    let end = |t: f32| [0, 1, 2].map(|i| mean[i] + axis[i] * t);
    let (mut c0, mut c1) = (to565(end(hi - inset)), to565(end(lo + inset)));
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let mut out = [0u8; 8];
    out[..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    if c0 == c1 {
        return out;
    }
    let (a, b) = (from565(c0), from565(c1));
    let pal = [a, b, [0, 1, 2].map(|i| (2.0 * a[i] + b[i]) / 3.0), [0, 1, 2].map(|i| (a[i] + 2.0 * b[i]) / 3.0)];
    let mut idx = 0u32;
    for (i, c) in col.iter().enumerate() {
        let k = (0..4)
            .min_by(|&x, &y| {
                let d = |p: [f32; 3]| (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2);
                d(pal[x]).partial_cmp(&d(pal[y])).unwrap()
            })
            .unwrap();
        idx |= (k as u32) << (2 * i);
    }
    out[4..].copy_from_slice(&idx.to_le_bytes());
    out
}

fn bc4_block(px: &[[u8; 4]; 16]) -> [u8; 8] {
    let v: Vec<u8> = px.iter().map(|p| p[0]).collect();
    let (lo, hi) = (*v.iter().min().unwrap(), *v.iter().max().unwrap());
    let mut out = [0u8; 8];
    out[0] = hi;
    out[1] = lo;
    if hi == lo {
        return out;
    }
    let pal: Vec<f32> = (0..8)
        .map(|k| match k {
            0 => hi as f32,
            1 => lo as f32,
            k => ((8 - k) as f32 * hi as f32 + (k - 1) as f32 * lo as f32) / 7.0,
        })
        .collect();
    let mut bits = 0u64;
    for (i, &x) in v.iter().enumerate() {
        let k = (0..8).min_by(|&a, &b| (pal[a] - x as f32).abs().partial_cmp(&(pal[b] - x as f32).abs()).unwrap()).unwrap();
        bits |= (k as u64) << (3 * i);
    }
    out[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
    out
}

/// Compress RGBA8 to 8-byte blocks: BC1 from RGB, or BC4 from R.
pub fn compress(rgba: &[u8], w: usize, h: usize, bc4: bool) -> Vec<u8> {
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = Vec::with_capacity(bw * bh * 8);
    for by in 0..bh {
        for bx in 0..bw {
            let px = block(rgba, w, h, bx, by);
            out.extend_from_slice(&if bc4 { bc4_block(&px) } else { bc1_block(&px) });
        }
    }
    out
}
