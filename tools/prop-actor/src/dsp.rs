//! Nintendo DSP-ADPCM coding, 48 kHz resampling and ITU-R BS.1770 loudness for BGM streams.

/// Samples per 8-byte DSP-ADPCM frame.
pub const FRAME_SAMPLES: usize = 14;

/// A channel encoded as DSP-ADPCM, with the decoder state at the loop start.
pub struct Encoded {
    pub coefs: [i16; 16],
    pub data: Vec<u8>,
    pub loop_ps: u16,
    pub loop_yn1: i16,
    pub loop_yn2: i16,
}

fn clamp16(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn decode_sample(nib: i32, scale: u32, c1: i32, c2: i32, h1: i32, h2: i32) -> i16 {
    clamp16((((nib << scale) << 11) + 1024 + c1 * h1 + c2 * h2) >> 11)
}

pub fn decode(data: &[u8], coefs: &[i16; 16], samples: usize) -> Vec<i16> {
    let (mut h1, mut h2) = (0i32, 0i32);
    let mut out = Vec::with_capacity(samples);
    for frame in data.chunks(8) {
        let ps = frame[0];
        let p = (ps >> 4 & 7) as usize;
        let (c1, c2) = (coefs[2 * p] as i32, coefs[2 * p + 1] as i32);
        for i in 0..FRAME_SAMPLES {
            if out.len() == samples {
                return out;
            }
            let Some(&b) = frame.get(1 + i / 2) else { break };
            let nib = if i % 2 == 0 { (b as i8 >> 4) as i32 } else { (((b << 4) as i8) >> 4) as i32 };
            let s = decode_sample(nib, (ps & 0xF) as u32, c1, c2, h1, h2);
            out.push(s);
            (h2, h1) = (h1, s as i32);
        }
    }
    out
}

/// Eight predictor pairs fitted to `pcm` by weighted k-means over per-frame least-squares fits.
fn fit_coefs(pcm: &[i16]) -> [i16; 16] {
    let mut fits: Vec<([f64; 2], f64)> = vec![];
    for start in (0..pcm.len()).step_by(FRAME_SAMPLES) {
        let (mut r11, mut r12, mut r22, mut b1, mut b2) = (0f64, 0f64, 0f64, 0f64, 0f64);
        for n in start..(start + FRAME_SAMPLES).min(pcm.len()) {
            let x = pcm[n] as f64;
            let x1 = if n >= 1 { pcm[n - 1] as f64 } else { 0.0 };
            let x2 = if n >= 2 { pcm[n - 2] as f64 } else { 0.0 };
            r11 += x1 * x1;
            r12 += x1 * x2;
            r22 += x2 * x2;
            b1 += x * x1;
            b2 += x * x2;
        }
        let det = r11 * r22 - r12 * r12;
        if r11 < 1.0 || det.abs() < 1e-6 * r11 * r22.max(1.0) {
            continue;
        }
        let a = ((b1 * r22 - b2 * r12) / det).clamp(-1.99, 1.99);
        let b = ((b2 * r11 - b1 * r12) / det).clamp(-0.99, 0.99);
        fits.push(([a, b], r11.sqrt()));
    }
    // Always offer the zero predictor and a first-order one, for silence and transients.
    let mut centers: Vec<[f64; 2]> = vec![[0.0, 0.0], [1.0, 0.0]];
    let mut rng = 0x2545F491u32;
    while centers.len() < 8 {
        if fits.is_empty() {
            centers.push([0.0, 0.0]);
            continue;
        }
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        centers.push(fits[rng as usize % fits.len()].0);
    }
    for _ in 0..24 {
        let mut sum = [[0f64; 3]; 8];
        for (p, w) in &fits {
            let k = (2..8)
                .min_by(|&i, &j| dist(p, &centers[i]).partial_cmp(&dist(p, &centers[j])).unwrap())
                .unwrap();
            sum[k][0] += p[0] * w;
            sum[k][1] += p[1] * w;
            sum[k][2] += w;
        }
        for k in 2..8 {
            if sum[k][2] > 0.0 {
                centers[k] = [sum[k][0] / sum[k][2], sum[k][1] / sum[k][2]];
            }
        }
    }
    let mut coefs = [0i16; 16];
    for (k, c) in centers.iter().enumerate() {
        coefs[2 * k] = (c[0] * 2048.0).round().clamp(-32768.0, 32767.0) as i16;
        coefs[2 * k + 1] = (c[1] * 2048.0).round().clamp(-32768.0, 32767.0) as i16;
    }
    coefs
}

fn dist(a: &[f64; 2], b: &[f64; 2]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

/// Encode one frame from history (h1, h2) with every predictor and scale, keeping the least error.
fn encode_frame(x: &[i16], coefs: &[i16; 16], h1: i32, h2: i32) -> ([u8; 8], i32, i32) {
    let mut best = (f64::MAX, [0u8; 8], h1, h2);
    for p in 0..8 {
        let (c1, c2) = (coefs[2 * p] as i32, coefs[2 * p + 1] as i32);
        for scale in 0..12u32 {
            let (mut a1, mut a2) = (h1, h2);
            let mut err = 0f64;
            let mut nibs = [0i32; FRAME_SAMPLES];
            for (i, &s) in x.iter().enumerate() {
                let pred = (1024 + c1 * a1 + c2 * a2) >> 11;
                let guess = ((s as i32 - pred) as f64 / (1 << scale) as f64).round() as i32;
                let mut pick = (i64::MAX, 0, 0i16);
                for nib in [guess - 1, guess, guess + 1] {
                    let nib = nib.clamp(-8, 7);
                    let d = decode_sample(nib, scale, c1, c2, a1, a2);
                    let e = (d as i64 - s as i64).abs();
                    if e < pick.0 {
                        pick = (e, nib, d);
                    }
                }
                err += (pick.0 * pick.0) as f64;
                if err >= best.0 {
                    break;
                }
                nibs[i] = pick.1;
                (a2, a1) = (a1, pick.2 as i32);
            }
            if err < best.0 {
                let mut f = [0u8; 8];
                f[0] = ((p as u8) << 4) | scale as u8;
                for (i, n) in nibs.iter().enumerate() {
                    f[1 + i / 2] |= ((*n as u8) & 0xF) << if i % 2 == 0 { 4 } else { 0 };
                }
                best = (err, f, a1, a2);
            }
        }
    }
    (best.1, best.2, best.3)
}

pub fn encode(pcm: &[i16], loop_start: usize) -> Encoded {
    let coefs = fit_coefs(pcm);
    let mut data = Vec::with_capacity(pcm.len().div_ceil(FRAME_SAMPLES) * 8);
    let (mut h1, mut h2) = (0i32, 0i32);
    for chunk in pcm.chunks(FRAME_SAMPLES) {
        let mut x = [0i16; FRAME_SAMPLES];
        x[..chunk.len()].copy_from_slice(chunk);
        let frame;
        (frame, h1, h2) = encode_frame(&x, &coefs, h1, h2);
        data.extend_from_slice(&frame);
    }
    // The decoder state at the loop start: that frame's header and the two samples before it.
    let decoded = decode(&data, &coefs, pcm.len());
    let at = |i: usize| if i < loop_start { decoded[loop_start - 1 - i] } else { 0 };
    let loop_ps = data.get(loop_start / FRAME_SAMPLES * 8).copied().unwrap_or(0) as u16;
    Encoded { coefs, data, loop_ps, loop_yn1: at(0), loop_yn2: at(1) }
}

/// Windowed-sinc resampling; samples past the end wrap to `loop_start` so the loop stays seamless.
pub fn resample(x: &[f32], from: u32, to: u32, loop_start: Option<usize>) -> Vec<f32> {
    if from == to {
        return x.to_vec();
    }
    const HALF: isize = 24;
    let ratio = from as f64 / to as f64;
    let cutoff = (1.0f64).min(1.0 / ratio) * 0.97;
    let n_out = (x.len() as f64 / ratio).round() as usize;
    let at = |k: isize| -> f32 {
        if k < 0 {
            return 0.0;
        }
        let k = k as usize;
        if k < x.len() {
            return x[k];
        }
        match loop_start {
            Some(ls) if ls < x.len() => x[ls + (k - x.len()) % (x.len() - ls)],
            _ => 0.0,
        }
    };
    (0..n_out)
        .map(|n| {
            let t = n as f64 * ratio;
            let base = t.floor() as isize;
            let mut acc = 0f64;
            for k in base - HALF + 1..=base + HALF {
                let d = t - k as f64;
                let w = 0.42 + 0.5 * (std::f64::consts::PI * d / HALF as f64).cos() + 0.08 * (2.0 * std::f64::consts::PI * d / HALF as f64).cos();
                let s = if d.abs() < 1e-9 { cutoff } else { (std::f64::consts::PI * d * cutoff).sin() / (std::f64::consts::PI * d) };
                acc += at(k) as f64 * s * w.max(0.0);
            }
            acc as f32
        })
        .collect()
}

/// Integrated loudness (LUFS) of 48 kHz channels, per ITU-R BS.1770 with gating.
pub fn loudness(chs: &[Vec<f32>]) -> f64 {
    let filt = |x: &[f32]| -> Vec<f64> {
        let biquad = |x: &[f64], b: [f64; 3], a: [f64; 3]| -> Vec<f64> {
            let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
            x.iter()
                .map(|&v| {
                    let y = b[0] * v + b[1] * x1 + b[2] * x2 - a[1] * y1 - a[2] * y2;
                    (x2, x1, y2, y1) = (x1, v, y1, y);
                    y
                })
                .collect()
        };
        let x: Vec<f64> = x.iter().map(|&v| v as f64 / 32768.0).collect();
        let s1 = biquad(&x, [1.53512485958697, -2.69169618940638, 1.19839281085285], [1.0, -1.69065929318241, 0.73248077421585]);
        biquad(&s1, [1.0, -2.0, 1.0], [1.0, -1.99004745483398, 0.99007225036621])
    };
    let k: Vec<Vec<f64>> = chs.iter().map(|c| filt(c)).collect();
    let len = k.iter().map(Vec::len).min().unwrap_or(0);
    let (block, hop) = (19200, 4800);
    let mut blocks = vec![];
    let mut s = 0;
    while s + block <= len {
        let z: f64 = k.iter().map(|c| c[s..s + block].iter().map(|v| v * v).sum::<f64>() / block as f64).sum();
        blocks.push(z);
        s += hop;
    }
    let lufs = |z: f64| -0.691 + 10.0 * z.max(1e-12).log10();
    let gated: Vec<f64> = blocks.iter().copied().filter(|&z| lufs(z) > -70.0).collect();
    if gated.is_empty() {
        return -70.0;
    }
    let rel = lufs(gated.iter().sum::<f64>() / gated.len() as f64) - 10.0;
    let kept: Vec<f64> = gated.into_iter().filter(|&z| lufs(z) > rel).collect();
    lufs(kept.iter().sum::<f64>() / kept.len().max(1) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_round_trips_a_tone() {
        let pcm: Vec<i16> = (0..4000).map(|i| ((i as f64 * 0.05).sin() * 12000.0) as i16).collect();
        let enc = encode(&pcm, 1000);
        let dec = decode(&enc.data, &enc.coefs, pcm.len());
        let err: f64 = pcm.iter().zip(&dec).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>() / pcm.len() as f64;
        assert!(err.sqrt() < 60.0, "rms error {}", err.sqrt());
        assert_eq!(enc.loop_yn1, dec[999]);
        assert_eq!(enc.loop_yn2, dec[998]);
    }

    #[test]
    fn resample_keeps_length_ratio() {
        let x = vec![0.5f32; 3200];
        let y = resample(&x, 32000, 48000, None);
        assert_eq!(y.len(), 4800);
        assert!((y[2400] - 0.5).abs() < 0.02);
    }
}
