//! Mario Kart Wii KCL collision mesh parser.
//!
//! Reads the big-endian vertex, normal and prism tables and reconstructs each triangle with its
//! outward normal and KCL surface flag.

use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// One reconstructed KCL triangle in Mario Kart Wii world units.
#[derive(Clone, Copy, Debug)]
pub struct Triangle {
    pub v: [[f64; 3]; 3],
    pub flag: u16,
}

/// High-level surface class mapped to Switch 2 Phive material tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Road,
    OffRoad,
    Wall,
    Boost,
}

/// Map a Mario Kart Wii KCL flag to a solid Switch 2 surface class, or `None` for non-solid
/// triggers and item-only barriers.
pub fn classify(flag: u16) -> Option<Surface> {
    match flag & 0x1F {
        // Boost pads and boost ramps trigger Mario Kart World's dash surface flag.
        6 | 7 => Some(Surface::Boost),
        // Road, slippery road, jump pad, item road, solid fall, moving water,
        // half-pipe ramp, moving/sticky/road2/rotating road.
        0 | 1 | 8 | 9 | 10 | 11 | 19 | 21 | 22 | 23 | 29 => Some(Surface::Road),
        // Weak, normal, heavy and slippery off-road.
        2 | 3 | 4 | 5 => Some(Surface::OffRoad),
        // Walls, invisible walls, player-only walls, weak/half-pipe/special walls.
        12 | 13 | 15 | 20 | 25 | 28 | 30 | 31 => Some(Surface::Wall),
        // Item-only wall (14), fall boundary (16), cannon/recalc/sound/effect triggers.
        _ => None,
    }
}

fn be_u16(d: &[u8], o: usize) -> u16 {
    u16::from_be_bytes(d[o..o + 2].try_into().unwrap())
}

fn be_u32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(d[o..o + 4].try_into().unwrap())
}

fn be_f32(d: &[u8], o: usize) -> f32 {
    f32::from_bits(be_u32(d, o))
}

fn vec3_at(d: &[u8], base: usize, idx: usize) -> Option<[f64; 3]> {
    let o = base.checked_add(idx.checked_mul(12)?)?;
    if o + 12 > d.len() {
        return None;
    }
    Some([be_f32(d, o) as f64, be_f32(d, o + 4) as f64, be_f32(d, o + 8) as f64])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_scaled(a: [f64; 3], b: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}

pub fn parse(d: &[u8]) -> Result<Vec<Triangle>> {
    if d.len() < 0x3C {
        return Err("KCL header truncated".into());
    }
    let pos_off = be_u32(d, 0x00) as usize;
    let nrm_off = be_u32(d, 0x04) as usize;
    let tri_off = be_u32(d, 0x08) as usize;
    let oct_off = be_u32(d, 0x0C) as usize;
    if tri_off + 0x10 > oct_off || oct_off > d.len() {
        return Err(format!("invalid KCL section offsets: tri={tri_off:#x} oct={oct_off:#x} len={:#x}", d.len()).into());
    }

    // MKWii KCL prisms are 1-indexed from `tri_off`, so prism 1 starts at `tri_off + 0x10`.
    let start = tri_off + 0x10;
    let count = (oct_off - start) / 16;
    let mut tris = Vec::with_capacity(count);
    for i in 0..count {
        let o = start + i * 16;
        let length = be_f32(d, o) as f64;
        if !length.is_finite() || length.abs() < 1e-6 {
            continue;
        }
        let pos_i = be_u16(d, o + 4) as usize;
        let fnrm_i = be_u16(d, o + 6) as usize;
        let e1_i = be_u16(d, o + 8) as usize;
        let e2_i = be_u16(d, o + 10) as usize;
        let e3_i = be_u16(d, o + 12) as usize;
        let flag = be_u16(d, o + 14);

        let (Some(p0), Some(fnrm), Some(e1), Some(e2), Some(e3)) = (
            vec3_at(d, pos_off, pos_i),
            vec3_at(d, nrm_off, fnrm_i),
            vec3_at(d, nrm_off, e1_i),
            vec3_at(d, nrm_off, e2_i),
            vec3_at(d, nrm_off, e3_i),
        ) else {
            continue;
        };

        let cross_a = cross(e1, fnrm);
        let cross_b = cross(e2, fnrm);
        let denom_a = dot(cross_a, e3);
        let denom_b = dot(cross_b, e3);
        if denom_a.abs() < 1e-9 || denom_b.abs() < 1e-9 {
            continue;
        }
        let mut p1 = add_scaled(p0, cross_b, length / denom_b);
        let mut p2 = add_scaled(p0, cross_a, length / denom_a);
        if ![p0, p1, p2].iter().flatten().all(|x| x.is_finite()) {
            continue;
        }
        let n = cross(sub(p1, p0), sub(p2, p0));
        let area2 = dot(n, n).sqrt();
        if area2 < 1e-6 {
            continue;
        }
        // Align winding so `(p1 - p0) x (p2 - p0)` points along the KCL face normal.
        if dot(n, fnrm) < 0.0 {
            std::mem::swap(&mut p1, &mut p2);
        }
        tris.push(Triangle { v: [p0, p1, p2], flag });
    }
    Ok(tris)
}

/// Height where a vertical line at (x, z) crosses any of `tris`, whatever their facing or flag.
pub fn floor_at_any(tris: &[Triangle], x: f64, z: f64) -> Option<f64> {
    tris.iter().find_map(|t| {
        let [a, b, c] = t.v;
        let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
        if d.abs() < 1e-9 {
            return None;
        }
        let w0 = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / d;
        let w1 = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / d;
        let w2 = 1.0 - w0 - w1;
        (w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0).then(|| w0 * a[1] + w1 * b[1] + w2 * c[1])
    })
}

/// Height of the solid floor at (x, z) closest to `y_hint`, searching `reach` units up and down.
pub fn floor_at(tris: &[Triangle], x: f64, z: f64, y_hint: f64, reach: f64) -> Option<f64> {
    let mut best: Option<f64> = None;
    for t in tris {
        if !matches!(classify(t.flag), Some(Surface::Road | Surface::OffRoad | Surface::Boost)) {
            continue;
        }
        let [a, b, c] = t.v;
        let n = cross(sub(b, a), sub(c, a));
        if n[1] <= 0.5 * dot(n, n).sqrt() {
            continue;
        }
        // Barycentric weights in the XZ plane.
        let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
        if d.abs() < 1e-9 {
            continue;
        }
        let w0 = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / d;
        let w1 = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / d;
        let w2 = 1.0 - w0 - w1;
        if w0 < -1e-6 || w1 < -1e-6 || w2 < -1e-6 {
            continue;
        }
        let y = w0 * a[1] + w1 * b[1] + w2 * c[1];
        if (y - y_hint).abs() <= reach && best.is_none_or(|cur| (y - y_hint).abs() < (cur - y_hint).abs()) {
            best = Some(y);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_prism() {
        // Right triangle in the XZ plane: (0,0,0), (10,0,0), (0,0,10), normal +Y.
        let mut buf = vec![0u8; 0x3C];
        let pos_off = 0x40u32;
        let nrm_off = 0x50u32;
        let tri_off = 0x80u32;
        let oct_off = 0xA0u32;
        buf[0..4].copy_from_slice(&pos_off.to_be_bytes());
        buf[4..8].copy_from_slice(&nrm_off.to_be_bytes());
        buf[8..12].copy_from_slice(&tri_off.to_be_bytes());
        buf[12..16].copy_from_slice(&oct_off.to_be_bytes());
        buf.resize(oct_off as usize, 0);

        let put_v = |b: &mut [u8], o: usize, v: [f32; 3]| {
            for i in 0..3 {
                b[o + 4 * i..o + 4 * i + 4].copy_from_slice(&v[i].to_be_bytes());
            }
        };
        put_v(&mut buf, pos_off as usize, [0.0, 0.0, 0.0]);
        let inv_s2 = std::f32::consts::FRAC_1_SQRT_2;
        put_v(&mut buf, nrm_off as usize, [0.0, 1.0, 0.0]); // fnrm (+Y)
        put_v(&mut buf, nrm_off as usize + 12, [-1.0, 0.0, 0.0]); // e1 (normal to Z edge, points -X)
        put_v(&mut buf, nrm_off as usize + 24, [0.0, 0.0, -1.0]); // e2 (normal to X edge, points -Z)
        put_v(&mut buf, nrm_off as usize + 36, [inv_s2, 0.0, inv_s2]); // e3 (hypotenuse outward)

        let p = tri_off as usize + 0x10;
        let h = 10.0 * inv_s2;
        buf[p..p + 4].copy_from_slice(&h.to_be_bytes());
        buf[p + 4..p + 6].copy_from_slice(&0u16.to_be_bytes());
        buf[p + 6..p + 8].copy_from_slice(&0u16.to_be_bytes());
        buf[p + 8..p + 10].copy_from_slice(&1u16.to_be_bytes());
        buf[p + 10..p + 12].copy_from_slice(&2u16.to_be_bytes());
        buf[p + 12..p + 14].copy_from_slice(&3u16.to_be_bytes());
        buf[p + 14..p + 16].copy_from_slice(&0u16.to_be_bytes());

        let tris = parse(&buf).unwrap();
        assert_eq!(tris.len(), 1);
        let t = tris[0];
        let n = cross(sub(t.v[1], t.v[0]), sub(t.v[2], t.v[0]));
        assert!(n[1] > 99.0 && n[1] < 101.0, "expected area2 ~ 100 along +Y, got {n:?}");
    }
}
