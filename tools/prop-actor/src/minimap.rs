//! Rasterize a Mario Kart Wii `map_model.brres` into a Switch 2 `MiniMap_*.Nin_Ounce_NVN2.bntx.zs`
//! texture and compute the matching `MiniMapCourseGParam` orthographic camera.

use crate::{bntx_writer, brres, convert, kmp};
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

fn edge(ax: f64, ay: f64, bx: f64, by: f64, px: f64, py: f64) -> f64 {
    (px - ax) * (by - ay) - (py - ay) * (bx - ax)
}

/// Render `map_model.brres` (anchored by `course.kmp` `KTPT[0]` and placed at world `at` with
/// `yaw_rad`) into an uncompressed Switch 2 BNTX buffer plus its world-space camera parameters.
pub fn build(
    map_brres_path: &Path,
    kmp_path: &Path,
    tex_name: &str,
    at: [f32; 3],
    yaw_rad: f32,
) -> Result<(Vec<u8>, MinimapCamera)> {
    let map = brres::load(&fs::read(map_brres_path)?)?;
    let parsed_kmp = kmp::parse(&fs::read(kmp_path)?)?;
    let origin = parsed_kmp.start().ok_or("KMP has no KTPT start point")?;

    let (cy, sy) = ((yaw_rad as f64).cos(), (yaw_rad as f64).sin());
    let to_world = |p: [f64; 3]| -> [f64; 2] {
        let x = (p[0] - origin[0]) * convert::SCALE[0];
        let z = (p[2] - origin[2]) * convert::SCALE[2];
        let (rx, rz) = (cy * x + sy * z, -sy * x + cy * z);
        [at[0] as f64 + rx, at[2] as f64 + rz]
    };

    let mut tris: Vec<[[f64; 2]; 3]> = Vec::new();
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;

    for m in &map.models {
        for obj in &m.objects {
            for t in obj.indices.chunks_exact(3) {
                let p = [
                    to_world(obj.positions[t[0] as usize]),
                    to_world(obj.positions[t[1] as usize]),
                    to_world(obj.positions[t[2] as usize]),
                ];
                for q in &p {
                    min_x = min_x.min(q[0]);
                    max_x = max_x.max(q[0]);
                    min_z = min_z.min(q[1]);
                    max_z = max_z.max(q[1]);
                }
                tris.push(p);
            }
        }
    }
    if tris.is_empty() {
        return Err("map_model.brres contains no triangles".into());
    }

    let (tex_w, tex_h) = (384usize, 512usize);
    let center_x = (min_x + max_x) * 0.5;
    let center_z = (min_z + max_z) * 0.5;
    let span_x = (max_x - min_x).max(10.0) * 1.15;
    let span_z = (max_z - min_z).max(10.0) * 1.15;
    let aspect = tex_h as f64 / tex_w as f64;
    let cam_size_x = span_x.max(span_z / aspect);
    let cam_size_z = cam_size_x * aspect;

    let world_to_px = |p: [f64; 2]| -> [f64; 2] {
        let u = (p[0] - center_x) / cam_size_x + 0.5;
        let v = (p[1] - center_z) / cam_size_z + 0.5;
        [u * tex_w as f64, v * tex_h as f64]
    };

    // Rasterize filled road mask.
    let mut mask = vec![0u8; tex_w * tex_h];
    for t in &tris {
        let p0 = world_to_px(t[0]);
        let p1 = world_to_px(t[1]);
        let p2 = world_to_px(t[2]);
        let area = edge(p0[0], p0[1], p1[0], p1[1], p2[0], p2[1]);
        if area.abs() < 1e-6 {
            continue;
        }
        let sign = if area > 0.0 { 1.0 } else { -1.0 };
        let x0 = p0[0].min(p1[0]).min(p2[0]).floor().max(0.0) as usize;
        let x1 = p0[0].max(p1[0]).max(p2[0]).ceil().min((tex_w - 1) as f64) as usize;
        let y0 = p0[1].min(p1[1]).min(p2[1]).floor().max(0.0) as usize;
        let y1 = p0[1].max(p1[1]).max(p2[1]).ceil().min((tex_h - 1) as f64) as usize;
        for y in y0..=y1 {
            let py = y as f64 + 0.5;
            for x in x0..=x1 {
                let px = x as f64 + 0.5;
                let e0 = edge(p0[0], p0[1], p1[0], p1[1], px, py) * sign;
                let e1 = edge(p1[0], p1[1], p2[0], p2[1], px, py) * sign;
                let e2 = edge(p2[0], p2[1], p0[0], p0[1], px, py) * sign;
                if e0 >= -0.25 && e1 >= -0.25 && e2 >= -0.25 {
                    mask[y * tex_w + x] = 1;
                }
            }
        }
    }

    // Add a crisp white outline + dark outer contour around the road silhouette so it reads
    // clearly over both bright sunlit ground and darker indoor floors.
    let mut rgba = vec![0u8; tex_w * tex_h * 4];
    for y in 0..tex_h {
        for x in 0..tex_w {
            let i = (y * tex_w + x) * 4;
            if mask[y * tex_w + x] != 0 {
                rgba[i..i + 4].copy_from_slice(&[190, 195, 205, 215]);
                continue;
            }
            let mut min_d2 = 999isize;
            for dy in -5isize..=5 {
                let ny = y as isize + dy;
                if ny < 0 || ny >= tex_h as isize {
                    continue;
                }
                for dx in -5isize..=5 {
                    let d2 = dx * dx + dy * dy;
                    if d2 > 25 || d2 >= min_d2 {
                        continue;
                    }
                    let nx = x as isize + dx;
                    if nx >= 0 && nx < tex_w as isize && mask[ny as usize * tex_w + nx as usize] != 0 {
                        min_d2 = d2;
                    }
                }
            }
            if min_d2 <= 10 {
                rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 245]);
            } else if min_d2 <= 20 {
                rgba[i..i + 4].copy_from_slice(&[28, 32, 42, 190]);
            }
        }
    }

    // Draw a subtle start/finish bar at `at`.
    let sp = world_to_px([at[0] as f64, at[2] as f64]);
    let sx = sp[0].round() as isize;
    let sy = sp[1].round() as isize;
    for dy in -2isize..=2 {
        for dx in -10isize..=10 {
            let (px, py) = (sx + dx, sy + dy);
            if px >= 0 && px < tex_w as isize && py >= 0 && py < tex_h as isize {
                let i = (py as usize * tex_w + px as usize) * 4;
                let check = ((dx + 10) / 3 + (dy + 2) / 2) & 1 == 0;
                rgba[i..i + 4].copy_from_slice(if check { &[255, 255, 255, 255] } else { &[40, 40, 48, 255] });
            }
        }
    }

    let bntx = bntx_writer::build_ui_single_mip(tex_name, tex_w, tex_h, &rgba, true, [2, 3, 4, 5]);
    let cam = MinimapCamera {
        center_x: center_x as f32,
        center_z: center_z as f32,
        cam_size_x: cam_size_x as f32,
        tex_w: tex_w as i32,
        tex_h: tex_h as i32,
    };
    Ok((bntx, cam))
}
