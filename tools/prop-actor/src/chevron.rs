//! The red chevron barriers on the mall floor, as props that karts knock over.
//!
//! On the Wii each barrier is part of the course model: a long prism of `MATERIAL` faces whose
//! two slopes carry the red chevron of `TEXTURE` and whose ends carry the grey end cap beside it,
//! both in the texture's rows `ROWS`. `find` picks each one out by that band of the texture, and
//! the course model and its collision leave them out.
//!
//! Each barrier with floor under it becomes an actor: a copy of the shipped traffic barricade (`SHIPPED`), renamed
//! to `PART`. Its physics shape is a triangular prism much like a barrier, and karts knock it
//! over (`Obj_CrashFade2_Revival`) until it stands up again. The copy wears a model made from
//! the barrier most of them match, and its shape and bounds stretch to that barrier's size.
//! Each placement scales it on to its own barrier's length.

use crate::bfres_writer::Part;
use crate::brres;
use mkwtrack::byml::{self, Byml};
use std::collections::{BTreeMap, HashMap};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The shipped knock-over barricade, an A-frame of white and orange boards.
pub const SHIPPED: &str = "FenceRailBarricade000";
/// Its copy, which wears the barrier model.
pub const PART: &str = "CMallChevron000";
/// The Wii material and texture the barriers are drawn with.
pub const MATERIAL: &str = "pole_m";
pub const TEXTURE: &str = "sh_pole";
/// The texel rows of `TEXTURE` that hold the chevron and the end cap. Nothing else in the course
/// samples them.
pub const ROWS: [f64; 2] = [380.0, 452.0];
/// The course model beside the KCL and KMP, where the barriers are found.
pub const COURSE_MODEL: &str = "course_model.brres";
/// The shipped barricade's physics shape, in metres: 5.4 long (X), 4.7 tall (Y), 3 deep (Z).
const SHIPPED_SIZE: [f64; 3] = [5.4, 4.7, 3.0];
/// How far past a barrier's faces, in Wii units, the Wii's walls around it reach in plan.
const WALL_REACH: f64 = 80.0;
/// The share of a collision triangle that must lie inside barriers for it to go with them.
/// Below it are the walls along the track's edge that run on past a row of barriers.
const WALL_SHARE: f64 = 0.8;

/// The texel coordinate of `x`, one UV component, in a texture `size` texels across, wrapped the
/// way the material wraps it: 0 clamp, 1 repeat, 2 mirror.
pub fn texel(x: f64, wrap: u32, size: f64) -> f64 {
    let t = match wrap {
        0 => x.clamp(0.0, 1.0),
        2 => {
            let m = x.rem_euclid(2.0);
            if m > 1.0 { 2.0 - m } else { m }
        }
        _ => x.rem_euclid(1.0),
    };
    t * size
}

/// The wrap modes and size of `TEXTURE` as `mat` draws it, if it does.
fn layer(mat: &brres::Material, textures: &BTreeMap<String, brres::Texture>) -> Option<([u32; 2], [f64; 2])> {
    if mat.name != MATERIAL {
        return None;
    }
    let k = mat.textures.iter().position(|t| t == TEXTURE)?;
    let tex = textures.get(TEXTURE)?;
    Some((mat.wraps.get(k).copied().unwrap_or([1, 1]), [tex.width as f64, tex.height as f64]))
}

/// Whether a face with these UVs, drawn by a material with `TEXTURE` wrapped as `wraps` at
/// `size`, is part of a barrier: it samples only the rows `ROWS`.
fn in_band(uvs: &[[f64; 2]; 3], wraps: [u32; 2], size: [f64; 2]) -> bool {
    uvs.iter().all(|uv| (ROWS[0]..=ROWS[1]).contains(&texel(uv[1], wraps[1], size[1])))
}

/// `obj`'s indices without the faces of `barriers`, which `mat` draws.
pub fn without_barriers(mat: &brres::Material, textures: &BTreeMap<String, brres::Texture>, obj: &brres::Object, barriers: &[Barrier]) -> Vec<u32> {
    let Some((wraps, size)) = layer(mat, textures).filter(|_| !obj.uvs.is_empty() && !barriers.is_empty()) else { return obj.indices.clone() };
    let barrier_face = |t: &[u32]| {
        let c = [0, 1, 2].map(|a| t.iter().map(|&i| obj.positions[i as usize][a]).sum::<f64>() / 3.0);
        in_band(&[0, 1, 2].map(|k| obj.uvs[t[k] as usize]), wraps, size) && barriers.iter().any(|b| b.holds(c, 1.0, 1.0, 1.0))
    };
    obj.indices.chunks_exact(3).filter(|t| !barrier_face(t)).flatten().copied().collect()
}

/// One barrier face: its corners and Wii UVs, and the texel column of each corner.
type Face = ([[f64; 3]; 3], [[f64; 2]; 3], [f64; 3]);

/// One barrier, in Wii units.
#[derive(Clone, Debug)]
pub struct Barrier {
    /// The middle of its base.
    pub base: [f64; 3],
    /// Its long axis in plan as a unit (x, z) vector, pointing the way its chevrons do.
    pub along: [f64; 2],
    /// Length along `along`, height, and depth across it.
    pub size: [f64; 3],
    /// Its faces, as the Wii draws them.
    pub faces: Vec<Face>,
}

impl Barrier {
    /// A point in the barrier's own frame, from the middle of its base: X along it, Y up, and Z
    /// across, to the left of X seen from above.
    pub fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let (dx, dz) = (p[0] - self.base[0], p[2] - self.base[2]);
        let [ax, az] = self.along;
        [dx * ax + dz * az, p[1] - self.base[1], -dx * az + dz * ax]
    }

    /// The turn around Y, in radians, that lays an actor's +X along the barrier. A turn by `t`
    /// takes +X to (cos t, -sin t) in plan, as the KMP's does.
    pub fn yaw(&self) -> f64 {
        (-self.along[1]).atan2(self.along[0])
    }

    /// The middle of the barrier, halfway up.
    pub fn centre(&self) -> [f64; 3] {
        [self.base[0], self.base[1] + self.size[1] / 2.0, self.base[2]]
    }

    /// Whether `p` lies over the barrier's footprint grown by `reach`, from `below` under its
    /// base to `above` over its top.
    fn holds(&self, p: [f64; 3], reach: f64, below: f64, above: f64) -> bool {
        let [x, y, z] = self.local(p);
        x.abs() <= self.size[0] / 2.0 + reach && z.abs() <= self.size[2] / 2.0 + reach && y >= -below && y <= self.size[1] + above
    }
}

/// Every barrier in the course model, each a connected piece of barrier faces, in a fixed order.
pub fn find(course: &brres::Brres) -> Vec<Barrier> {
    let mut faces: Vec<Face> = vec![];
    for m in &course.models {
        for d in &m.draws {
            let (Some(mat), Some(obj)) = (m.materials.get(d.mat_id as usize), m.objects.get(d.obj_id as usize)) else { continue };
            let Some((wraps, size)) = layer(mat, &course.textures).filter(|_| !obj.uvs.is_empty()) else { continue };
            for t in obj.indices.chunks_exact(3) {
                let uvs = [0, 1, 2].map(|k| obj.uvs[t[k] as usize]);
                if in_band(&uvs, wraps, size) {
                    faces.push(([0, 1, 2].map(|k| obj.positions[t[k] as usize]), uvs, uvs.map(|uv| texel(uv[0], wraps[0], size[0]))));
                }
            }
        }
    }
    // Faces that share a corner belong to one barrier.
    fn root(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let key = |p: [f64; 3]| p.map(|v| v.round() as i64);
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    let mut owner: HashMap<[i64; 3], usize> = HashMap::new();
    for (f, (c, _, _)) in faces.iter().enumerate() {
        for p in c {
            if let Some(&g) = owner.get(&key(*p)) {
                let (a, b) = (root(&mut parent, f), root(&mut parent, g));
                parent[a] = b;
            } else {
                owner.insert(key(*p), f);
            }
        }
    }
    let mut pieces: BTreeMap<usize, Vec<Face>> = BTreeMap::new();
    for f in 0..faces.len() {
        let r = root(&mut parent, f);
        pieces.entry(r).or_default().push(faces[f]);
    }
    let mut out: Vec<Barrier> = pieces.into_values().map(barrier).collect();
    out.sort_by(|a, b| [a.base[0], a.base[2], a.base[1]].partial_cmp(&[b.base[0], b.base[2], b.base[1]]).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// The frame and size of one barrier's faces. Its long axis is the way its corners spread most
/// in plan, turned so the texture's columns run along it the way they do on most barriers.
fn barrier(faces: Vec<Face>) -> Barrier {
    let pts: Vec<[f64; 3]> = faces.iter().flat_map(|f| f.0).collect();
    let n = pts.len() as f64;
    let mean = [0, 2].map(|k| pts.iter().map(|p| p[k]).sum::<f64>() / n);
    let (mut xx, mut xz, mut zz) = (0.0, 0.0, 0.0);
    for p in &pts {
        let (dx, dz) = (p[0] - mean[0], p[2] - mean[1]);
        xx += dx * dx;
        xz += dx * dz;
        zz += dz * dz;
    }
    let angle = 0.5 * (2.0 * xz).atan2(xx - zz);
    let mut along = [angle.cos(), angle.sin()];
    // How the texture's columns change along the barrier, summed over its sloped faces.
    let mut run = 0.0;
    for (c, _, col) in &faces {
        let x = c.map(|p| (p[0] - mean[0]) * along[0] + (p[2] - mean[1]) * along[1]);
        let (mx, mc) = (x.iter().sum::<f64>() / 3.0, col.iter().sum::<f64>() / 3.0);
        let sxx: f64 = x.iter().map(|v| (v - mx).powi(2)).sum();
        if sxx > 1.0 {
            run += (0..3).map(|k| (x[k] - mx) * (col[k] - mc)).sum::<f64>() / sxx;
        }
    }
    if run < 0.0 {
        along = along.map(|v| -v);
    }
    let span = |f: &dyn Fn(&[f64; 3]) -> f64| pts.iter().map(f).fold([f64::MAX, f64::MIN], |[lo, hi], v| [lo.min(v), hi.max(v)]);
    let s = span(&|p| (p[0] - mean[0]) * along[0] + (p[2] - mean[1]) * along[1]);
    let t = span(&|p| -(p[0] - mean[0]) * along[1] + (p[2] - mean[1]) * along[0]);
    let y = span(&|p| p[1]);
    let (sm, tm) = ((s[0] + s[1]) / 2.0, (t[0] + t[1]) / 2.0);
    let base = [mean[0] + sm * along[0] - tm * along[1], y[0], mean[1] + sm * along[1] + tm * along[0]];
    Barrier { base, along, size: [s[1] - s[0], y[1] - y[0], t[1] - t[0]], faces }
}

/// The barrier the model is made from: the first of the size most barriers share.
pub fn typical(barriers: &[Barrier]) -> Option<&Barrier> {
    let near = |a: &Barrier, b: &Barrier| (0..3).all(|k| (a.size[k] - b.size[k]).abs() < 5.0);
    let count = |a: &Barrier| barriers.iter().filter(|b| near(a, b)).count();
    let most = barriers.iter().map(count).max()?;
    barriers.iter().find(|a| count(a) == most)
}

/// The scale that stretches the model, made from `model`, to barrier `b`, per axis.
pub fn scale_to(b: &Barrier, model: &Barrier) -> [f64; 3] {
    [0, 1, 2].map(|k| b.size[k] / model.size[k])
}

/// The barrier model: barrier `b` in metres in its own frame (`Barrier::local`), each face
/// with its own corners so the edges stay hard. `scale` turns Wii units into metres, and
/// `mirror` halves the UVs on the axes the course's textures mirror, as the course does.
pub fn part(b: &Barrier, scale: f64, mirror: [bool; 2], donor_material: &str, textures: BTreeMap<String, String>) -> Part {
    let (mut positions, mut normals, mut uvs) = (vec![], vec![], vec![]);
    for (c, uv, _) in &b.faces {
        let l = c.map(|q| b.local(q).map(|v| v * scale));
        let e1 = [0, 1, 2].map(|k| l[1][k] - l[0][k]);
        let e2 = [0, 1, 2].map(|k| l[2][k] - l[0][k]);
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
        for k in 0..3 {
            positions.push(l[k]);
            normals.push(n.map(|v| v / len));
            uvs.push([0, 1].map(|a| if mirror[a] { uv[k][a] * 0.5 } else { uv[k][a] }));
        }
    }
    let indices = (0..positions.len() as u32).collect();
    Part {
        name: "chevron_barrier".to_string(),
        material: "chevron_barrier".to_string(),
        donor_material: donor_material.to_string(),
        textures,
        positions,
        normals,
        uvs,
        uv1: vec![],
        indices,
    }
}

/// How much of a triangle lies inside one barrier or another, as the share of points spread
/// over it that do, and the barrier holding the most of them.
fn share_inside(barriers: &[Barrier], v: [[f64; 3]; 3]) -> (f64, Option<usize>) {
    let (lo, hi) = (v.iter().fold([f64::MAX; 3], |a, p| [0, 1, 2].map(|k| a[k].min(p[k]))), v.iter().fold([f64::MIN; 3], |a, p| [0, 1, 2].map(|k| a[k].max(p[k]))));
    let near: Vec<usize> = (0..barriers.len())
        .filter(|&i| {
            let b = &barriers[i];
            let r = b.size[0].max(b.size[2]) / 2.0 + WALL_REACH;
            b.base[0] + r >= lo[0] && b.base[0] - r <= hi[0] && b.base[2] + r >= lo[2] && b.base[2] - r <= hi[2]
        })
        .collect();
    if near.is_empty() {
        return (0.0, None);
    }
    const STEPS: usize = 10;
    let (mut total, mut inside) = (0usize, 0usize);
    let mut votes = vec![0usize; barriers.len()];
    for a in 0..=STEPS {
        for b in 0..=STEPS - a {
            let (wa, wb) = (a as f64 / STEPS as f64, b as f64 / STEPS as f64);
            let p = [0, 1, 2].map(|k| v[0][k] * wa + v[1][k] * wb + v[2][k] * (1.0 - wa - wb));
            total += 1;
            // The Wii's walls sink well below the floor and rise past the barrier's top.
            if let Some(&i) = near.iter().find(|&&i| barriers[i].holds(p, WALL_REACH, 600.0, 200.0)) {
                inside += 1;
                votes[i] += 1;
            }
        }
    }
    let best = (0..barriers.len()).filter(|&i| votes[i] > 0).max_by_key(|&i| votes[i]);
    (inside as f64 / total as f64, best)
}

/// Whether a collision triangle goes with the barriers: it lies mostly inside them and stands
/// up from the floor, as their walls and tops do, rather than being the floor they stand on.
pub fn is_barrier_collision(barriers: &[Barrier], v: [[f64; 3]; 3]) -> bool {
    let (share, best) = share_inside(barriers, v);
    let Some(b) = best.filter(|_| share >= WALL_SHARE).map(|i| &barriers[i]) else { return false };
    let e1 = [0, 1, 2].map(|k| v[1][k] - v[0][k]);
    let e2 = [0, 1, 2].map(|k| v[2][k] - v[0][k]);
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let upright = n[1].abs() < 0.7 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    let height = v.iter().map(|p| b.local(*p)[1]).sum::<f64>() / 3.0;
    upright || height > b.size[1] / 4.0
}

/// The barriers that stand on the course's floor. A few stand past the mall's edge wall over
/// the drop, where a body that karts can knock over would only fall.
pub fn standing(barriers: Vec<Barrier>, tris: &[crate::kcl::Triangle]) -> Vec<Barrier> {
    barriers.into_iter().filter(|b| crate::kcl::floor_at(tris, b.base[0], b.base[2], b.base[1], 60.0).is_some()).collect()
}

/// The standing barriers of the Wii course whose files sit beside `path` (the course model,
/// its KCL or its KMP), or none when the model or the KCL is missing.
pub fn beside(path: &std::path::Path) -> Result<Vec<Barrier>> {
    let (model, kcl) = (path.with_file_name(COURSE_MODEL), path.with_file_name("course.kcl"));
    if !model.is_file() || !kcl.is_file() {
        return Ok(vec![]);
    }
    let course = brres::load(&std::fs::read(&model)?).map_err(|e| format!("{}: {e}", model.display()))?;
    let tris = crate::kcl::parse(&std::fs::read(&kcl)?)?;
    Ok(standing(find(&course), &tris))
}

/// The shipped GymlArchive and RSDB names of an actor take `CmnObj_{part}`.
pub fn actor(part: &str) -> String {
    format!("CmnObj_{part}_A_00")
}

/// The barrier actor's model file, under `Model/` in the mod and beside the course model.
pub fn model_file() -> String {
    format!("CmnObj_{PART}.CmnObj_{PART}_A.bfres.zs")
}

/// How far the shipped barricade's shape stretches along each axis to fit a model that spans
/// `min` to `max`, in metres.
pub fn stretch(min: [f32; 3], max: [f32; 3]) -> [f64; 3] {
    [0, 1, 2].map(|k| (max[k] - min[k]) as f64 / SHIPPED_SIZE[k])
}

fn mul(v: &mut Byml, s: f64) {
    match v {
        Byml::F32(x) => *x = (*x as f64 * s) as f32,
        Byml::F64(x) => *x *= s,
        _ => {}
    }
}

/// Multiply each axis of every `{X, Y, Z}` map under `b` by `s`.
fn scale_xyz(b: &mut Byml, s: [f64; 3]) {
    match b {
        Byml::Map(m) if ["X", "Y", "Z"].iter().all(|k| m.contains_key(*k)) => {
            for (k, axis) in [("X", 0), ("Y", 1), ("Z", 2)] {
                if let Some(v) = m.get_mut(k) {
                    mul(v, s[axis]);
                }
            }
        }
        Byml::Array(a) => a.iter_mut().for_each(|x| scale_xyz(x, s)),
        Byml::Map(m) => m.values_mut().for_each(|x| scale_xyz(x, s)),
        _ => {}
    }
}

/// Stretch a shape's precomputed sizes by `s` per axis: lengths per axis, the volume by their
/// product, and the inertia per unit mass. Each of its diagonal (X, Y, Z) is the sum of the
/// second moments along the other two axes, so the moments come apart, each scales by its
/// axis squared, and they sum again.
fn stretch_auto_calc(calc: &mut Byml, s: [f64; 3]) {
    for key in ["Center", "Min", "Max"] {
        if let Some(v) = calc.get_mut(key) {
            scale_xyz(v, s);
        }
    }
    if let Some(v) = calc.get_mut("Volume") {
        mul(v, s[0] * s[1] * s[2]);
    }
    if let Some(t) = calc.get_mut("Tensor") {
        let get = |t: &Byml, k: &str| t.get(k).and_then(Byml::as_f64).unwrap_or(0.0);
        let [ix, iy, iz] = [get(t, "X"), get(t, "Y"), get(t, "Z")];
        let m = [(iy + iz - ix) / 2.0, (ix + iz - iy) / 2.0, (ix + iy - iz) / 2.0].map(|v| v.max(0.0));
        let m = [0, 1, 2].map(|k| m[k] * s[k] * s[k]);
        for (k, v) in [("X", m[1] + m[2]), ("Y", m[0] + m[2]), ("Z", m[0] + m[1])] {
            t.insert(k, Byml::F32(v as f32));
        }
    }
}

/// Stretch a `ShapeParam` by `s` per axis: each shape's vertices and the sizes precomputed from
/// them.
fn stretch_shape(root: &mut Byml, s: [f64; 3]) {
    if let Some(calc) = root.get_mut("AutoCalc") {
        stretch_auto_calc(calc, s);
    }
    let Byml::Map(m) = root else { return };
    for shapes in m.values_mut().filter_map(Byml::as_array_mut) {
        for shape in shapes.iter_mut() {
            let Byml::Map(fields) = shape else { continue };
            for (key, v) in fields.iter_mut() {
                match key.as_str() {
                    "AutoCalc" => stretch_auto_calc(v, s),
                    "MaterialPresets" => {}
                    _ => scale_xyz(v, s),
                }
            }
        }
    }
}

/// A copy of a 1.8.0 GymlArchive entry named after the shipped barricade, renamed to `PART`, or
/// `None` for other entries. It keeps the barricade's knock-over object and dynamic body. Its
/// shape and the bounds the game culls and loads it by stretch by `s` per axis, its render
/// heap fits `model_bytes`, and it draws all `placed` barriers.
pub fn actor_entry(name: &str, data: &[u8], model_bytes: usize, s: [f64; 3], placed: usize) -> Result<Option<(String, Vec<u8>)>> {
    if !name.contains(&format!("CmnObj_{SHIPPED}")) {
        return Ok(None);
    }
    let (mut root, version) = byml::from_bytes(data)?;
    crate::rename(&mut root, SHIPPED, PART);
    let most = s.iter().copied().fold(0.0, f64::max);
    let (boxes, radii): (&[&str], &[&str]) = match name.split('/').nth(1).unwrap_or("") {
        "ShapeParam" => {
            stretch_shape(&mut root, s);
            (&[], &[])
        }
        "ActorInfoGParam" => (&["ModelAABBMin", "ModelAABBMax", "ModelCenter"], &["ModelRadius", "ActorRadius"]),
        "FmdbExSummaryGParam" => (&["BoundingMin", "BoundingMax", "SphereBBCenter"], &["SphereBBRadius"]),
        _ => (&[], &[]),
    };
    for key in boxes {
        scale_xyz(root.get_mut(key).ok_or_else(|| format!("{name} has no {key}"))?, s);
    }
    for key in radii {
        mul(root.get_mut(key).ok_or_else(|| format!("{name} has no {key}"))?, most);
    }
    if let Some(heap) = root.get_mut("RenderModelHeapSize").and_then(|h| h.get_mut("Default")) {
        let shipped = heap.as_f64().unwrap_or(0.0);
        *heap = Byml::I32(((model_bytes as f64 * 1.5).max(shipped) / 256.0).ceil() as i32 * 256);
    }
    crate::fit_draw_array(&mut root, placed);
    Ok(Some((name.replace(SHIPPED, PART), byml::to_bytes(&root, version, false)?)))
}

/// A copy of the shipped barricade's RSDB Actor row, renamed to `PART`.
pub fn rsdb_row(rows: &[Byml]) -> Option<Byml> {
    let shipped = format!("/{}.", actor(SHIPPED));
    let mut row = rows.iter().find(|r| r.get("__RowId").and_then(Byml::as_str).is_some_and(|id| id.contains(&shipped)))?.clone();
    crate::rename(&mut row, SHIPPED, PART);
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kcl;

    #[test]
    fn mirrored_texels_fold_back() {
        assert!((texel(2.342, 2, 128.0) - 0.342 * 128.0).abs() < 1e-9);
        assert!((texel(1.25, 2, 512.0) - 0.75 * 512.0).abs() < 1e-9);
        assert!((texel(-0.25, 2, 512.0) - 0.25 * 512.0).abs() < 1e-9);
        assert!((texel(1.25, 1, 512.0) - 0.25 * 512.0).abs() < 1e-9);
    }

    fn map(pairs: Vec<(&str, Byml)>) -> Byml {
        Byml::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn xyz(v: [f64; 3]) -> Byml {
        map(vec![("X", Byml::F32(v[0] as f32)), ("Y", Byml::F32(v[1] as f32)), ("Z", Byml::F32(v[2] as f32))])
    }

    fn get3(b: &Byml) -> [f64; 3] {
        ["X", "Y", "Z"].map(|k| b.get(k).and_then(Byml::as_f64).unwrap())
    }

    /// A box's inertia per unit mass, stretched per axis, is the stretched box's.
    #[test]
    fn shape_stretches_per_axis() {
        let inertia = |d: [f64; 3]| [(d[1] * d[1] + d[2] * d[2]) / 12.0, (d[0] * d[0] + d[2] * d[2]) / 12.0, (d[0] * d[0] + d[1] * d[1]) / 12.0];
        let (dims, s) = ([2.0, 3.0, 4.0], [2.2, 0.9, 1.5]);
        let calc = || map(vec![("Center", xyz([0.0, 1.5, 0.0])), ("Volume", Byml::F32(24.0)), ("Tensor", xyz(inertia(dims)))]);
        let shape = map(vec![
            ("AutoCalc", calc()),
            (
                "Polytope",
                Byml::Array(vec![map(vec![
                    ("AutoCalc", calc()),
                    ("MaterialPresets", Byml::Array(vec![Byml::Str("Object_Wood".into())])),
                    ("Vertices", Byml::Array(vec![xyz([1.0, 3.0, -2.0])])),
                ])]),
            ),
        ]);
        let data = byml::to_bytes(&shape, 7, false).unwrap();
        let name = format!("Phive/ShapeParam/{}.phive__ShapeParam.bgyml", actor(SHIPPED));
        let (new_name, out) = actor_entry(&name, &data, 0, s, 0).unwrap().unwrap();
        assert_eq!(new_name, format!("Phive/ShapeParam/{}.phive__ShapeParam.bgyml", actor(PART)));
        let (root, _) = byml::from_bytes(&out).unwrap();
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-3, "{a} != {b}");
        let poly = &root.get("Polytope").and_then(Byml::as_array).unwrap()[0];
        let v = get3(&poly.get("Vertices").and_then(Byml::as_array).unwrap()[0]);
        for k in 0..3 {
            close(v[k], [1.0, 3.0, -2.0][k] * s[k]);
        }
        let want = inertia([0, 1, 2].map(|k| dims[k] * s[k]));
        for calc in [root.get("AutoCalc").unwrap(), poly.get("AutoCalc").unwrap()] {
            close(get3(calc.get("Center").unwrap())[1], 1.5 * s[1]);
            close(calc.get("Volume").and_then(Byml::as_f64).unwrap(), 24.0 * s[0] * s[1] * s[2]);
            let t = get3(calc.get("Tensor").unwrap());
            for k in 0..3 {
                close(t[k], want[k]);
            }
        }
        assert_eq!(poly.get("MaterialPresets").and_then(Byml::as_array).unwrap()[0], Byml::Str("Object_Wood".into()));
    }

    #[test]
    fn copy_keeps_the_knock_over_object_and_names_its_own_model() {
        let gparam = map(vec![
            ("ModelInfoRef", Byml::Str(format!("Work/Gyml/Component/ModelInfoGParam/{}.gear__ModelInfoGParam.gyml", actor(SHIPPED)))),
            ("ObjectRef", Byml::Str("Work/Gyml/Component/ObjectGParam/Obj_CrashFade2_Revival.game__ObjectGParam.gyml".into())),
        ]);
        let data = byml::to_bytes(&gparam, 7, false).unwrap();
        let (_, out) = actor_entry(&format!("Gyml/ActorGParam/{}.gear__ActorGParam.bgyml", actor(SHIPPED)), &data, 0, [1.0; 3], 0).unwrap().unwrap();
        let (root, _) = byml::from_bytes(&out).unwrap();
        assert!(root.get("ModelInfoRef").and_then(Byml::as_str).unwrap().contains(&actor(PART)));
        assert!(root.get("ObjectRef").and_then(Byml::as_str).unwrap().contains("Obj_CrashFade2_Revival"));
        let sign = format!("Gyml/ActorGParam/{}.gear__ActorGParam.bgyml", crate::sign::actor(crate::sign::SHIPPED));
        assert!(actor_entry(&sign, &data, 0, [1.0; 3], 0).unwrap().is_none());
    }

    #[test]
    fn bounds_stretch_and_heap_fits_the_model() {
        let info = map(vec![
            ("ActorRadius", Byml::F32(5.0)),
            ("ModelAABBMax", xyz([3.0, 5.0, 1.5])),
            ("ModelAABBMin", xyz([-3.0, 0.0, -1.5])),
            ("ModelCenter", xyz([0.0, 2.0, 0.0])),
            ("ModelRadius", Byml::F32(3.5)),
            ("RenderModelHeapSize", map(vec![("Default", Byml::I32(1000))])),
            ("DrawArraySize", Byml::U32(16)),
            ("RenderInstanceHeapSize", Byml::U32(6864)),
        ]);
        let data = byml::to_bytes(&info, 7, false).unwrap();
        let name = format!("Gyml/ActorInfoGParam/{}.game__ActorInfoGParam.bgyml", actor(SHIPPED));
        let (_, out) = actor_entry(&name, &data, 100_000, [2.0, 1.0, 1.5], 87).unwrap().unwrap();
        let (root, _) = byml::from_bytes(&out).unwrap();
        assert_eq!(root.get("DrawArraySize"), Some(&Byml::U32(87)));
        assert!(root.get("RenderInstanceHeapSize").and_then(Byml::as_u64).unwrap() >= 6864 + 300 * (87 - 16));
        assert_eq!(root.get("RenderModelHeapSize").and_then(|h| h.get("Default")), Some(&Byml::I32(150_016)));
        assert_eq!(get3(root.get("ModelAABBMax").unwrap()).map(|v| v as f32), [6.0, 5.0, 2.25]);
        assert_eq!(root.get("ActorRadius").and_then(Byml::as_f64), Some(10.0));
    }

    #[test]
    fn rsdb_row_is_renamed() {
        let row = |id: String| map(vec![("Category", Byml::Str("PropObj".into())), ("__RowId", Byml::Str(id))]);
        let rows = vec![
            row("Work/Gyml/ActorGParam/CmnObj_TableChair000_A_00.gear__ActorGParam.gyml".into()),
            row(format!("Work/Gyml/ActorGParam/{}.gear__ActorGParam.gyml", actor(SHIPPED))),
        ];
        let copy = rsdb_row(&rows).unwrap();
        assert_eq!(copy.get("__RowId").and_then(Byml::as_str), Some(format!("Work/Gyml/ActorGParam/{}.gear__ActorGParam.gyml", actor(PART)).as_str()));
    }

    fn course() -> Option<(std::path::PathBuf, brres::Brres, Vec<Barrier>)> {
        let dir = crate::convert::wii_course_dir()?;
        let course = brres::load(&std::fs::read(dir.join(COURSE_MODEL)).unwrap()).unwrap();
        let barriers = find(&course);
        Some((dir, course, barriers))
    }

    /// Every barrier is one whole prism (two slopes, a top and two end caps, each two
    /// triangles) on a level base, and they are the only faces the texture band holds. All but
    /// the three over the drop past the mall's edge wall stand on floor.
    #[test]
    fn the_course_has_ninety_whole_barriers() {
        let Some((dir, course, barriers)) = course() else { return };
        assert_eq!(barriers.len(), 90);
        let standing = beside(&dir.join(COURSE_MODEL)).unwrap();
        assert_eq!(standing.len(), 87);
        for b in &barriers {
            assert_eq!(b.faces.len(), 10, "barrier at {:.0?}", b.base);
            assert!((700.0..1300.0).contains(&b.size[0]) && (250.0..360.0).contains(&b.size[1]) && (300.0..400.0).contains(&b.size[2]), "barrier at {:.0?} is {:.0?}", b.base, b.size);
        }
        for (i, a) in barriers.iter().enumerate() {
            for b in &barriers[i + 1..] {
                let d = [0, 1, 2].map(|k| a.base[k] - b.base[k]);
                assert!(d[0].hypot(d[2]) > 300.0 || d[1].abs() > 300.0, "two barriers at {:.0?}", a.base);
            }
        }
        let t = typical(&barriers).unwrap();
        assert!((t.size[0] - 992.0).abs() < 5.0 && (t.size[1] - 346.0).abs() < 5.0, "{:.0?}", t.size);
        let kept: usize = course
            .models
            .iter()
            .flat_map(|m| m.draws.iter().map(move |d| (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize])))
            .filter(|(mat, _)| mat.name == MATERIAL)
            .map(|(mat, obj)| obj.indices.len() - without_barriers(mat, &course.textures, obj, &standing).len())
            .sum();
        assert_eq!(kept, 3 * 10 * standing.len(), "the model cut is the standing barriers' faces");
    }

    /// After the cut, no wall is left inside a standing barrier, and karts still have the floor
    /// under each one.
    #[test]
    fn collision_keeps_the_floor_and_drops_the_barriers() {
        let Some((dir, _, _)) = course() else { return };
        let barriers = beside(&dir.join(COURSE_MODEL)).unwrap();
        let tris = kcl::parse(&std::fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let (cut, kept): (Vec<&kcl::Triangle>, Vec<&kcl::Triangle>) = tris.iter().partition(|t| is_barrier_collision(&barriers, t.v));
        assert!(cut.len() >= barriers.len(), "only {} triangles cut", cut.len());
        assert!(cut.iter().all(|t| !matches!(kcl::classify(t.flag), Some(kcl::Surface::Boost))), "a boost pad was cut");
        let kept: Vec<kcl::Triangle> = kept.into_iter().copied().collect();
        for t in &kept {
            if t.flag & 0x1f == 0x10 {
                continue;
            }
            let (share, best) = share_inside(&barriers, t.v);
            if share < 1.0 {
                continue;
            }
            let b = &barriers[best.unwrap()];
            let top = t.v.iter().map(|p| b.local(*p)[1]).fold(f64::MIN, f64::max);
            assert!(top < 20.0, "triangle {:.0?} (flag {:#06x}) left inside the barrier at {:.0?}", t.v, t.flag, b.base);
        }
        for b in &barriers {
            let y = kcl::floor_at(&kept, b.base[0], b.base[2], b.base[1], 60.0);
            assert!(y.is_some(), "no floor left under the barrier at {:.0?}", b.base);
        }
    }

    /// The model is the typical barrier in metres on its own origin, its UVs halved on the
    /// course's mirrored axes.
    #[test]
    fn model_stands_on_its_origin() {
        let Some((_, course, barriers)) = course() else { return };
        let t = typical(&barriers).unwrap();
        let mirror = brres::mirror_axes(&course.models).get(TEXTURE).copied().unwrap_or([false; 2]);
        let p = part(t, 0.012, mirror, "donor", BTreeMap::new());
        assert_eq!(p.positions.len(), 30);
        let lo = p.positions.iter().fold([f64::MAX; 3], |a, q| [0, 1, 2].map(|k| a[k].min(q[k])));
        let hi = p.positions.iter().fold([f64::MIN; 3], |a, q| [0, 1, 2].map(|k| a[k].max(q[k])));
        for k in 0..3 {
            assert!((lo[k] + hi[k] - if k == 1 { t.size[1] * 0.012 } else { 0.0 }).abs() < 0.01, "axis {k}: {lo:?}..{hi:?}");
        }
        assert!(lo[1].abs() < 1e-6);
        let (_, uv, _) = t.faces[0];
        let want = [0, 1].map(|a| if mirror[a] { uv[0][a] * 0.5 } else { uv[0][a] });
        assert_eq!(p.uvs[0], want);
    }
}
