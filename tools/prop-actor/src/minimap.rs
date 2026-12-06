//! Draw a Switch 2 `MiniMap_*.Nin_Ounce_NVN2.bntx.zs` from a Mario Kart Wii course's enemy route
//! (`ENPT`/`ENPH` in `course.kmp`) and compute the matching `MiniMapCourseGParam` camera.
//!
//! The style follows the shipped minimaps: a flat light-grey road with soft black shading around
//! it and a checkered start line across it. Floors are drawn from the lowest up, so upper floors
//! and the ramps to them shade the floors they pass over.

use crate::{bntx_writer, convert, kmp};
use std::error::Error;
use std::fs;
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Orthographic top-down minimap parameters for `MiniMapCourseGParam`.
#[derive(Clone, Copy, Debug)]
pub struct MinimapCamera {
    /// World-space center `(x, z)` of the rendered map.
    pub center_x: f32,
    pub center_z: f32,
    /// World-space width corresponding to `tex_w` pixels.
    pub cam_size_x: f32,
    pub tex_w: i32,
    pub tex_h: i32,
}

/// Pixels along the map's longer side.
const LONG_SIDE: usize = 512;
/// Road width in pixels, as on the shipped maps (33 px across a 444 px Moo Moo Meadows map).
const ROAD_WIDTH: f64 = 22.0;
/// Road and shading colours sampled from the shipped maps.
const ROAD_GREY: f64 = 226.0;
const SHADE_ALPHA: f64 = 110.0;
/// How far the shading reaches past the road edge, and its offset down and right, in pixels.
const SHADE_REACH: f64 = 8.0;
const SHADE_OFFSET: [f64; 2] = [1.5, 2.0];
/// Wii heights above this belong to the upper floor (the lower floor is at 1000 to 1400).
const UPPER_FLOOR_Y: f64 = 2000.0;
/// Checker square size of the start line, in pixels.
const CHECKER: f64 = 4.0;

/// Draw the enemy route of `course.kmp` (placed at world `at` with `yaw_rad`, anchored by its
/// `KTPT[0]`) into an uncompressed BNTX plus its world-space camera parameters.
pub fn build(kmp_path: &Path, tex_name: &str, at: [f32; 3], yaw_rad: f32) -> Result<(Vec<u8>, MinimapCamera)> {
    let parsed = kmp::parse(&fs::read(kmp_path)?)?;
    let origin = parsed.start().ok_or("KMP has no KTPT start point")?;
    let (cy, sy) = ((yaw_rad as f64).cos(), (yaw_rad as f64).sin());
    let to_world = |p: [f64; 3]| -> [f64; 2] {
        let x = (p[0] - origin[0]) * convert::SCALE[0];
        let z = (p[2] - origin[2]) * convert::SCALE[2];
        let (rx, rz) = (cy * x + sy * z, -sy * x + cy * z);
        [at[0] as f64 + rx, at[2] as f64 + rz]
    };

    // Route segments: along each group, then from each group's end to the groups that follow.
    let pts = parsed.rows("ENPT");
    let groups = parsed.rows("ENPH");
    let pos = |i: usize| kmp::vec3(&pts[i], "pos");
    let mut segs: Vec<([f64; 3], [f64; 3])> = vec![];
    for g in groups {
        let (start, len) = (g["start"][0] as usize, g["length"][0] as usize);
        if len == 0 || start + len > pts.len() {
            continue;
        }
        for i in start..start + len - 1 {
            segs.push((pos(i), pos(i + 1)));
        }
        for &n in g["next"].iter().filter(|&&n| n != 255.0) {
            if let Some(next) = groups.get(n as usize) {
                let first = next["start"][0] as usize;
                if first < pts.len() {
                    segs.push((pos(start + len - 1), pos(first)));
                }
            }
        }
    }
    if segs.is_empty() {
        return Err("KMP has no enemy route".into());
    }

    let (mut min, mut max) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in segs.iter().flat_map(|s| [to_world(s.0), to_world(s.1)]) {
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    let span = [(max[0] - min[0]).max(10.0), (max[1] - min[1]).max(10.0)];
    // Room around the route for the road and its shading.
    let margin = (ROAD_WIDTH / 2.0 + SHADE_REACH + 4.0) / LONG_SIDE as f64;
    let world_per_px = span[0].max(span[1]) / (LONG_SIDE as f64 * (1.0 - 2.0 * margin));
    let size = |s: f64| (((s / world_per_px) + 2.0 * margin * LONG_SIDE as f64) / 4.0).ceil() as usize * 4;
    let (tex_w, tex_h) = (size(span[0]).min(LONG_SIDE), size(span[1]).min(LONG_SIDE));
    let (center_x, center_z) = ((min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0);
    let cam_size_x = tex_w as f64 * world_per_px;
    let to_px = |p: [f64; 3]| {
        let w = to_world(p);
        [(w[0] - center_x) / world_per_px + tex_w as f64 / 2.0, (w[1] - center_z) / world_per_px + tex_h as f64 / 2.0]
    };

    // Lower floor first, then the upper floor with the ramps that reach it.
    let upper = |s: &([f64; 3], [f64; 3])| s.0[1].max(s.1[1]) > UPPER_FLOOR_Y;
    let layers = [false, true].map(|layer| segs.iter().filter(|s| upper(s) == layer)
        .map(|s| (to_px(s.0), to_px(s.1), s.0[1], s.1[1])).collect::<Vec<_>>());
    let mut rgba = vec![0f64; tex_w * tex_h * 4];
    for (layer, lines) in layers.iter().enumerate() {
        if lines.is_empty() {
            continue;
        }
        let half = ROAD_WIDTH / 2.0;
        for py in 0..tex_h {
            for px in 0..tex_w {
                let (x, y) = (px as f64 + 0.5, py as f64 + 0.5);
                let (d, _) = nearest(lines, [x, y]);
                if d > half + SHADE_REACH + 3.0 {
                    continue;
                }
                let (ds, top) = nearest(lines, [x - SHADE_OFFSET[0], y - SHADE_OFFSET[1]]);
                let fade = (1.0 - ((ds - half) / SHADE_REACH).clamp(0.0, 1.0)).powi(2);
                let joins_ramp = layer == 1 && {
                    let (distance, bottom) = nearest(&layers[0], [x, y]);
                    distance <= half + 0.5 && top - bottom < 1000.0
                };
                if !joins_ramp {
                    over(&mut rgba[(py * tex_w + px) * 4..][..4], [0.0; 3], SHADE_ALPHA / 255.0 * fade);
                }
                let cover = (half - d + 0.5).clamp(0.0, 1.0);
                over(&mut rgba[(py * tex_w + px) * 4..][..4], [ROAD_GREY; 3], cover);
            }
        }
    }

    // A checkered start line across the road at the start point, square to the route there.
    let grid = to_px(origin);
    let (a, b, start) = layers.iter().flatten().filter(|l| sq(l.0, l.1) > 1e-10)
        .map(|&(a, b, _, _)| (a, b, project(grid, a, b).0))
        .min_by(|p, q| sq(grid, p.2).total_cmp(&sq(grid, q.2))).ok_or("empty start straight")?;
    let len = sq(a, b).sqrt();
    let fwd = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
    let side = [-fwd[1], fwd[0]];
    for py in 0..tex_h {
        for px in 0..tex_w {
            let r = [px as f64 + 0.5 - start[0], py as f64 + 0.5 - start[1]];
            let (along, across) = (r[0] * fwd[0] + r[1] * fwd[1], r[0] * side[0] + r[1] * side[1]);
            if along.abs() > CHECKER || across.abs() > ROAD_WIDTH / 2.0 - 1.0 {
                continue;
            }
            let dark = ((along / CHECKER).floor() as i64 + (across / CHECKER).floor() as i64).rem_euclid(2) == 0;
            over(&mut rgba[(py * tex_w + px) * 4..][..4], if dark { [0.0; 3] } else { [255.0; 3] }, 1.0);
        }
    }

    let bytes: Vec<u8> = rgba.iter().map(|&v| v.round().clamp(0.0, 255.0) as u8).collect();
    let bntx = bntx_writer::build_ui_single_mip(tex_name, tex_w, tex_h, &bytes, true, [2, 3, 4, 5]);
    let cam = MinimapCamera {
        center_x: center_x as f32,
        center_z: center_z as f32,
        cam_size_x: cam_size_x as f32,
        tex_w: tex_w as i32,
        tex_h: tex_h as i32,
    };
    Ok((bntx, cam))
}

fn sq(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

fn project(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> ([f64; 2], f64) {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1]).max(1e-12)).clamp(0.0, 1.0);
    ([a[0] + ab[0] * t, a[1] + ab[1] * t], t)
}

type Line = ([f64; 2], [f64; 2], f64, f64);

fn nearest(lines: &[Line], p: [f64; 2]) -> (f64, f64) {
    let mut best = (f64::INFINITY, 0.0);
    for &(a, b, low, high) in lines {
        let (point, t) = project(p, a, b);
        let d = sq(p, point);
        if d < best.0 {
            best = (d, low + t * (high - low));
        }
    }
    (best.0.sqrt(), best.1)
}

/// Blend `rgb` at `alpha` over a straight-alpha RGBA pixel stored as 0-255 floats.
fn over(px: &mut [f64], rgb: [f64; 3], alpha: f64) {
    if alpha <= 0.0 {
        return;
    }
    let (da, sa) = (px[3] / 255.0, alpha);
    let oa = sa + da * (1.0 - sa);
    for c in 0..3 {
        px[c] = (rgb[c] * sa + px[c] * da * (1.0 - sa)) / oa;
    }
    px[3] = oa * 255.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::le::{u32_at, u64_at};

    #[test]
    fn minimap_is_a_layout_texture() {
        let Some(dir) = convert::wii_course_dir() else { return };
        let (raw, _) = build(&dir.join("course.kmp"), "MiniMap_T", [60.0, 1500.0, -1026.0], 0.0).unwrap();
        let tex = mkwtrack::bntx::parse(&raw).unwrap();
        // ASTC 4x4 sRGB with one mip, the only format shipped layout textures use.
        assert_eq!((tex[0].format, tex[0].mip_count), (0x2D06, 1));
        // The memory pool block straight after the header, and 4 KiB alignment.
        assert_eq!(u64_at(&raw, 0x40), 0x58);
        assert_eq!(raw[0x0E], 12);
        let brti = u64_at(&raw, u64_at(&raw, 0x28) as usize) as usize;
        assert_eq!(u32_at(&raw, brti + 0x38), 0x0001_00C9);
    }
}
