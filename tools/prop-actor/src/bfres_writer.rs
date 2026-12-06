//! Mario Kart World BFRES v10.2.1 models (`Model/*.bfres.zs`).
//!
//! Materials are copied from a shipped model (the donor), because the game hangs on a material
//! that lacks the DriveRefreshUber render info and shader parameters its own models carry.

use crate::le::{align_up, put, put_f32, put_u16, put_u32, put_u64, rlt, u16_at, u32_at, u64_at};
use crate::resdic;
use std::collections::{BTreeMap, HashMap, HashSet};

type Result<T> = std::result::Result<T, String>;

/// A float as IEEE 754 binary16, rounding half to even. Out-of-range values become infinity.
pub fn half(x: f64) -> u16 {
    let sign = (x.is_sign_negative() as u16) << 15;
    if x == 0.0 {
        return sign;
    }
    if x.is_infinite() {
        return sign | 0x7C00;
    }
    if x.is_nan() {
        return sign | 0x7E00;
    }
    let overflow = if x > 0.0 { 0x7C00 } else { 0xFC00 };
    let a = x.abs();
    let mut e = a.log2().floor() as i32;
    // log2 can land one off near powers of two; settle e so that 1 <= a / 2^e < 2.
    while 2f64.powi(e) > a {
        e -= 1;
    }
    while 2f64.powi(e + 1) <= a {
        e += 1;
    }
    let mut f = a / 2f64.powi(e);
    if e >= 16 {
        return overflow;
    } else if e < -25 {
        f = 0.0;
        e = 0;
    } else if e < -14 {
        f *= 2f64.powi(14 + e);
        e = 0;
    } else {
        e += 15;
        f -= 1.0;
    }
    f *= 1024.0;
    let mut bits = f as u16;
    let rem = f - bits as f64;
    if rem > 0.5 || (rem == 0.5 && bits % 2 == 1) {
        bits += 1;
        if bits == 1024 {
            bits = 0;
            e += 1;
            if e == 31 {
                return overflow;
            }
        }
    }
    sign | ((e as u16) << 10) | bits
}

/// (x, y, z, w) in [-1, 1] as R10G10B10A2_SNORM (nn::gfx 0x0e02).
pub fn snorm_10_10_10_2(x: f64, y: f64, z: f64, w: f64) -> u32 {
    let q = |v: f64, scale: f64, mask: i64| ((v.min(1.0).max(-1.0) * scale).round_ties_even() as i64 & mask) as u32;
    q(x, 511.0, 0x3FF) | q(y, 511.0, 0x3FF) << 10 | q(z, 511.0, 0x3FF) << 20 | q(w, 1.0, 0x3) << 30
}

/// Per-vertex unit tangents, orthogonal to the normals.
pub fn tangents(positions: &[[f64; 3]], normals: &[[f64; 3]], uvs: &[[f64; 2]], indices: &[u32]) -> Vec<[f64; 3]> {
    let mut tan = vec![[0.0f64; 3]; positions.len()];
    for t in indices.chunks_exact(3) {
        let [i0, i1, i2] = [t[0], t[1], t[2]].map(|i| i as usize);
        let (p0, p1, p2) = (positions[i0], positions[i1], positions[i2]);
        let (u0, u1, u2) = (uvs[i0], uvs[i1], uvs[i2]);
        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let (du1, dv1) = (u1[0] - u0[0], u1[1] - u0[1]);
        let (du2, dv2) = (u2[0] - u0[0], u2[1] - u0[1]);
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() < 1e-8 {
            continue;
        }
        let inv = 1.0 / det;
        let tv = [0, 1, 2].map(|k| (dv2 * e1[k] - dv1 * e2[k]) * inv);
        for i in [i0, i1, i2] {
            for k in 0..3 {
                tan[i][k] += tv[k];
            }
        }
    }
    tan.iter()
        .zip(normals)
        .map(|(&[mut tx, mut ty, mut tz], &[nx, ny, nz])| {
            let dot = nx * tx + ny * ty + nz * tz;
            tx -= nx * dot;
            ty -= ny * dot;
            tz -= nz * dot;
            let mut mag = (tx * tx + ty * ty + tz * tz).sqrt();
            if mag < 1e-6 {
                (tx, ty, tz) = if ny.abs() < 0.9 { (nz, 0.0, -nx) } else { (1.0, 0.0, 0.0) };
                mag = (tx * tx + ty * ty + tz * tz).sqrt();
                if mag == 0.0 {
                    mag = 1.0;
                }
            }
            [tx / mag, ty / mag, tz / mag]
        })
        .collect()
}

/// Append-only buffer that tracks u64 pointer sites for `_RLT` and pending string pointers.
#[derive(Default)]
struct Builder {
    buf: Vec<u8>,
    ptrs: Vec<usize>,
    strings: HashMap<String, usize>,
    order: Vec<String>,
    interned: HashSet<String>,
    str_fixups: Vec<(usize, String)>,
    /// The donor's model-level ShaderAssign: (donor offset, offset of its copy).
    assign: Option<(usize, usize)>,
}

impl Builder {
    fn pos(&self) -> usize {
        self.buf.len()
    }

    fn align(&mut self, n: usize) {
        self.buf.resize(align_up(self.buf.len(), n), 0);
    }

    fn reserve(&mut self, size: usize, align: usize) -> usize {
        self.align(align);
        let off = self.pos();
        self.buf.resize(off + size, 0);
        off
    }

    fn write_ptr(&mut self, off: usize, target: usize) {
        put_u64(&mut self.buf, off, target as u64);
        if target != 0 {
            self.ptrs.push(off);
        }
    }

    fn intern(&mut self, s: &str) {
        if self.interned.insert(s.to_owned()) {
            self.order.push(s.to_owned());
        }
    }

    /// Point `off` at `text` in the string pool once the pool is laid out.
    fn fix_str(&mut self, off: usize, text: &str) {
        self.intern(text);
        self.str_fixups.push((off, text.to_owned()));
    }

    /// A `_DIC` with a zero magic, as shipped models have, and its name pointers queued.
    fn dict<S: AsRef<str>>(&mut self, names: &[S]) -> Result<usize> {
        self.align(8);
        let off = self.pos();
        let nodes = resdic::build(names)?;
        self.buf.extend([0; 4]);
        self.buf.extend(((nodes.len() - 1) as u32).to_le_bytes());
        for n in nodes {
            let node = self.pos();
            self.buf.extend(n.ref_bit.to_le_bytes());
            self.buf.extend(n.left.to_le_bytes());
            self.buf.extend(n.right.to_le_bytes());
            self.buf.extend([0; 8]);
            self.fix_str(node + 8, &n.name);
        }
        Ok(off)
    }

    /// The `_STR` block, empty string first. Returns its offset and the offset past the last string.
    fn string_pool(&mut self) -> (usize, usize) {
        self.align(8);
        let pool = self.pos();
        // Magic, next block, block size (patched once the file is laid out), padding, count.
        self.buf.extend([0; 0x14]);
        self.order.retain(|s| !s.is_empty());
        self.order.insert(0, String::new());
        for s in std::mem::take(&mut self.order) {
            self.align(2);
            self.strings.insert(s.clone(), self.pos());
            self.buf.extend((s.len() as u16).to_le_bytes());
            self.buf.extend(s.as_bytes());
            self.buf.push(0);
            self.order.push(s);
        }
        let end = self.pos();
        put(&mut self.buf, pool, b"_STR");
        put_u32(&mut self.buf, pool + 0x10, (self.order.len() - 1) as u32);
        (pool, end)
    }
}

fn str_at(d: &[u8], o: usize) -> String {
    let n = u16_at(d, o) as usize;
    String::from_utf8_lossy(&d[o + 2..o + 2 + n]).into_owned()
}

/// The names in a `_DIC`, in entry order.
fn dict_names(d: &[u8], o: usize) -> Vec<String> {
    if o == 0 {
        return vec![];
    }
    (1..=u32_at(d, o + 4) as usize).map(|i| str_at(d, u64_at(d, o + 8 + 16 * i + 8) as usize)).collect()
}

#[derive(Clone)]
enum Cloned {
    Str(String),
    Off(usize),
}

/// Materials of a shipped BFRES, copied with everything they point to.
///
/// The `_RLT` lists every pointer in the file, so a block runs from one pointer target to the
/// next. Strings go into the new file's string pool and every other block is copied byte for
/// byte, so each new material gets its own copy of the donor's render info, shader options and
/// parameters, samplers and runtime slots.
pub struct Donor {
    d: Vec<u8>,
    ptrs: HashSet<usize>,
    targets: Vec<usize>,
    pool: (usize, usize),
    sec0_end: usize,
    pub materials: BTreeMap<String, usize>,
    /// Further models to copy materials from. Their materials must use the same shader and
    /// option lists as this one's, because every material shares this model's ShaderAssign.
    pub extra: Vec<Donor>,
    /// Shader parameters to overwrite in copies of a donor material: material name to
    /// (byte offset in its parameter block, value).
    pub params: HashMap<String, Vec<(usize, f32)>>,
    /// String render info to overwrite in copies of a donor material: material name to (render
    /// info name, value), such as ("gsys_dynamic_depth_shadow", "0").
    pub render_infos: HashMap<String, Vec<(String, String)>>,
    /// GPU motion for every vertex of the model built from this donor.
    pub motion: Option<Motion>,
}

/// GPU motion: the vertex shader moves each vertex by the bone its `_c4` names, at the weight in
/// `_c5`, reading the bone transforms from the motion texture the actor's model info plays. The
/// model takes the bone names and rest poses from `rig`'s `Vp_Motion_*` user data, so the motion
/// must be one made for `rig`. The donor's materials must enable GPU motion.
pub struct Motion {
    pub rig: Box<Donor>,
    pub bone: u8,
}

impl Donor {
    pub fn new(d: Vec<u8>) -> Result<Self> {
        if d.len() < 0xE0 || &d[..4] != b"FRES" {
            return Err("donor is not a BFRES".into());
        }
        let rlt_off = u32_at(&d, 0x18) as usize;
        let nsec = u32_at(&d, rlt_off + 8) as usize;
        let sec = |i: usize| rlt_off + 0x10 + 0x18 * i;
        let sec0_end = u32_at(&d, sec(0) + 0x0C) as usize;
        let total: usize = (0..nsec).map(|i| u32_at(&d, sec(i) + 0x14) as usize).sum();
        let entries = sec(nsec);
        let mut ptrs = HashSet::new();
        for i in 0..total {
            let e = entries + 8 * i;
            let (pos, structs, offsets, pad) = (u32_at(&d, e) as usize, u16_at(&d, e + 4) as usize, d[e + 6] as usize, d[e + 7] as usize);
            for k in 0..structs {
                for j in 0..offsets {
                    ptrs.insert(pos + k * (offsets + pad) * 8 + 8 * j);
                }
            }
        }
        let mut targets: Vec<usize> = ptrs.iter().map(|&p| u64_at(&d, p) as usize).collect();
        targets.sort_unstable();
        targets.dedup();
        // Header +0xD0 points at the first string, 0x14 bytes into _STR; +0xD8 is the block's size.
        let pool = u64_at(&d, 0xD0) as usize - 0x14;
        let pool = (pool, pool + u32_at(&d, 0xD8) as usize);
        let fmdl = u64_at(&d, 0x28) as usize;
        let fmat = u64_at(&d, fmdl + 0x38) as usize;
        let count = u16_at(&d, fmdl + 0x6C) as usize;
        let materials = (0..count).map(|i| fmat + 0xB0 * i).map(|o| (str_at(&d, u64_at(&d, o + 8) as usize), o)).collect();
        Ok(Donor { d, ptrs, targets, pool, sec0_end, materials, extra: vec![], params: HashMap::new(), render_infos: HashMap::new(), motion: None })
    }

    pub fn load(path: &std::path::Path) -> Result<Self> {
        Self::new(mkwtrack::io::read_file(path).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The material's sampler names, in order.
    /// The donor (this one or one of `extra`) that has the material.
    fn owner(&self, material: &str) -> Option<&Donor> {
        if self.materials.contains_key(material) {
            return Some(self);
        }
        self.extra.iter().find(|e| e.materials.contains_key(material))
    }

    pub fn samplers(&self, name: &str) -> Vec<String> {
        let o = self.owner(name).unwrap_or(self);
        let off = u64_at(&o.d, o.materials[name] + 0x38) as usize;
        let n = u32_at(&o.d, off + 4) as usize;
        (1..=n).map(|i| str_at(&o.d, u64_at(&o.d, off + 8 + 16 * i + 8) as usize)).collect()
    }

    /// A shader option of the material, such as `drive_billboard_type`; a boolean option reads
    /// "0" or "1". None where its model's ShaderAssign has no such option.
    pub fn option(&self, material: &str, name: &str) -> Option<String> {
        let o = self.owner(material)?;
        let d = &o.d;
        let assign = u64_at(d, u64_at(d, 0x28) as usize + 0x48) as usize;
        let j = dict_names(d, u64_at(d, assign + 0x40) as usize).iter().position(|n| n == name)?;
        let info = u64_at(d, o.materials[material] + 0x10) as usize;
        let bools = d[info + 0x46] as usize;
        Some(if j < bools {
            let bits = u64_at(d, info + 0x28) as usize;
            ((u32_at(d, bits + 4 * (j / 32)) >> (j % 32)) & 1).to_string()
        } else {
            str_at(d, u64_at(d, u64_at(d, info + 0x30) as usize + 8 * (j - bools)) as usize)
        })
    }

    /// A string render info value of the material, such as `gsys_render_state_mode`, or None
    /// where the material leaves it unset.
    pub fn render_info(&self, material: &str, name: &str) -> Option<String> {
        let o = self.owner(material)?;
        let d = &o.d;
        let assign = u64_at(d, u64_at(d, 0x28) as usize + 0x48) as usize;
        let k = dict_names(d, u64_at(d, assign + 0x18) as usize).iter().position(|n| n == name)?;
        let m = o.materials[material];
        let (vals, counts, offs) = (u64_at(d, m + 0x40) as usize, u64_at(d, m + 0x48) as usize, u64_at(d, m + 0x50) as usize);
        // Each render info's type: 2 is a string.
        let types = u64_at(d, assign + 0x10) as usize;
        if vals == 0 || counts == 0 || offs == 0 || d[types + 16 * k + 8] != 2 || u16_at(d, counts + 4 * k) == 0 {
            return None;
        }
        Some(str_at(d, u64_at(d, vals + u16_at(d, offs + 2 * k) as usize) as usize))
    }

    /// The material's texture names, in sampler order.
    pub fn textures(&self, name: &str) -> Vec<String> {
        let m = self.materials[name];
        let arr = u64_at(&self.d, m + 0x20) as usize;
        (0..self.d[m + 0xA3] as usize).map(|k| str_at(&self.d, u64_at(&self.d, arr + 8 * k) as usize)).collect()
    }

    /// The first vertex buffer's attribute names.
    pub fn vertex_attrs(&self) -> Vec<String> {
        let fvtx = u64_at(&self.d, u64_at(&self.d, 0x28) as usize + 0x20) as usize;
        let arr = u64_at(&self.d, fvtx + 8) as usize;
        (0..self.d[fvtx + 0x4C] as usize).map(|i| str_at(&self.d, u64_at(&self.d, arr + 16 * i) as usize)).collect()
    }

    fn block_end(&self, t: usize) -> usize {
        let i = self.targets.partition_point(|&x| x <= t);
        let mut end = self.targets.get(i).copied().unwrap_or(self.sec0_end);
        if t < self.pool.0 {
            end = end.min(self.pool.0);
        }
        end.min(self.sec0_end)
    }

    fn clone_block(&self, b: &mut Builder, t: usize, memo: &mut HashMap<usize, Cloned>) -> Cloned {
        if (self.pool.0..self.pool.1).contains(&t) {
            return Cloned::Str(str_at(&self.d, t));
        }
        if let Some(c) = memo.get(&t) {
            return c.clone();
        }
        let size = self.block_end(t) - t;
        let new = b.reserve(size + t % 8, 8) + t % 8;
        put(&mut b.buf, new, &self.d[t..t + size]);
        memo.insert(t, Cloned::Off(new));
        self.fix_ptrs(b, t, new, size, memo);
        Cloned::Off(new)
    }

    fn fix_ptrs(&self, b: &mut Builder, t: usize, new: usize, size: usize, memo: &mut HashMap<usize, Cloned>) {
        for p in (align_up(t, 8)..t + size).step_by(8) {
            if !self.ptrs.contains(&p) {
                continue;
            }
            let target = u64_at(&self.d, p) as usize;
            let site = new + p - t;
            put_u64(&mut b.buf, site, 0);
            if target == 0 {
                continue;
            }
            match self.clone_block(b, target, memo) {
                Cloned::Str(s) => b.fix_str(site, &s),
                Cloned::Off(o) => b.write_ptr(site, o),
            }
        }
    }

    /// A copy of this model's user data: the array (FMDL +0x50), its dictionary (+0x58) and the
    /// count (+0x70), or `None` when it has none.
    fn model_user_data(&self, b: &mut Builder) -> Option<(usize, usize, u16)> {
        let fmdl = u64_at(&self.d, 0x28) as usize;
        let n = u16_at(&self.d, fmdl + 0x70);
        let (arr, dict) = (u64_at(&self.d, fmdl + 0x50) as usize, u64_at(&self.d, fmdl + 0x58) as usize);
        if n == 0 || arr == 0 || dict == 0 {
            return None;
        }
        let mut memo = HashMap::new();
        let (Cloned::Off(arr), Cloned::Off(dict)) = (self.clone_block(b, arr, &mut memo), self.clone_block(b, dict, &mut memo)) else { return None };
        Some((arr, dict, n))
    }

    /// The model-level ShaderAssign (FMDL +0x48), which every material's ShaderInfo shares.
    fn shared_assign(&self, b: &mut Builder) -> (usize, usize) {
        if let Some(a) = b.assign {
            return a;
        }
        let src = u64_at(&self.d, u64_at(&self.d, 0x28) as usize + 0x48) as usize;
        let Cloned::Off(new) = self.clone_block(b, src, &mut HashMap::new()) else { unreachable!("ShaderAssign is not a string") };
        b.assign = Some((src, new));
        (src, new)
    }

    fn clone_material(&self, b: &mut Builder, fmat_off: usize, part: &Part, index: u16) -> Result<()> {
        let donor = &part.donor_material;
        let owner = self.owner(donor).ok_or_else(|| format!("donor has no material {donor}"))?;
        let src = owner.materials[donor];
        let (_, assign) = self.shared_assign(b);
        // The material's ShaderInfo points at its own model's ShaderAssign; point it at this one's.
        let owner_assign = u64_at(&owner.d, u64_at(&owner.d, 0x28) as usize + 0x48) as usize;
        put(&mut b.buf, fmat_off, &owner.d[src..src + 0xB0]);
        owner.fix_ptrs(b, src, fmat_off, 0xB0, &mut HashMap::from([(owner_assign, Cloned::Off(assign))]));
        b.fix_str(fmat_off + 0x08, &part.material);
        let samplers = owner.samplers(donor);
        let unknown: Vec<_> = part.textures.keys().filter(|k| !samplers.contains(k)).collect();
        if !unknown.is_empty() {
            return Err(format!("{donor} has no sampler {unknown:?}"));
        }
        // Texture names follow sampler order, as in the shipped models.
        let tex_arr = u64_at(&b.buf, fmat_off + 0x20) as usize;
        for (k, s) in samplers.iter().enumerate() {
            if let Some(t) = part.textures.get(s) {
                b.fix_str(tex_arr + 8 * k, t);
            }
        }
        // Every copy has its own parameter block (FMAT +0x58, size at +0xA8). Overrides for this
        // material by name win over those for the donor material.
        if let Some(over) = self.params.get(&part.material).or_else(|| self.params.get(donor)) {
            let (block, size) = (u64_at(&b.buf, fmat_off + 0x58) as usize, u64_at(&b.buf, fmat_off + 0xA8) as usize);
            for &(off, v) in over {
                if off + 4 > size {
                    return Err(format!("{donor} has no parameter at {off:#x}"));
                }
                put(&mut b.buf, block + off, &v.to_le_bytes());
            }
        }
        // Each copy has its own render info values (FMAT +0x40, each name's slot at +0x50), whose
        // strings are queued for the pool; an override swaps the queued string.
        if let Some(over) = self.render_infos.get(&part.material).or_else(|| self.render_infos.get(donor)) {
            let keys = dict_names(&owner.d, u64_at(&owner.d, owner_assign + 0x18) as usize);
            let types = u64_at(&owner.d, owner_assign + 0x10) as usize;
            let (vals, offs) = (u64_at(&b.buf, fmat_off + 0x40) as usize, u64_at(&b.buf, fmat_off + 0x50) as usize);
            for (name, value) in over {
                let k = keys.iter().position(|n| n == name).ok_or_else(|| format!("{donor} has no render info {name}"))?;
                if owner.d[types + 16 * k + 8] != 2 {
                    return Err(format!("render info {name} of {donor} is not a string"));
                }
                let site = vals + u16_at(&b.buf, offs + 2 * k) as usize;
                let queued = b.str_fixups.iter_mut().find(|(o, _)| *o == site).ok_or_else(|| format!("{donor} leaves render info {name} unset"))?;
                queued.1 = value.clone();
                b.intern(value);
            }
        }
        put_u16(&mut b.buf, fmat_off + 0xA0, index);
        Ok(())
    }
}

/// One shape with its own material.
pub struct Part {
    pub name: String,
    pub material: String,
    /// The donor material this one copies.
    pub donor_material: String,
    /// Sampler name to texture name, replacing the donor's.
    pub textures: BTreeMap<String, String>,
    pub positions: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub uvs: Vec<[f64; 2]>,
    /// Second UV set (`_u1`), which the donors' occlusion map (`_occ0`) reads; empty puts every
    /// vertex at the middle of the map.
    pub uv1: Vec<[f64; 2]>,
    pub indices: Vec<u32>,
}

fn bounds(positions: &[[f64; 3]]) -> ([f64; 3], [f64; 3], f64) {
    if positions.is_empty() {
        return ([0.0; 3], [0.0; 3], 0.0);
    }
    let lo = [0, 1, 2].map(|k| positions.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min));
    let hi = [0, 1, 2].map(|k| positions.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max));
    let c = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    let e = [0, 1, 2].map(|k| 0.5 * (hi[k] - lo[k]));
    (c, e, (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt())
}

/// Vertex attributes shared with CmnObj_BridgeRailroadWL000 and GBA Peach Circuit, 28 bytes a
/// vertex: position R32G32B32_FLOAT, normal and tangent R10G10B10A2_SNORM, two R16G16_FLOAT UVs.
const ATTRS: [(&str, u32, u16); 5] = [("_p0", 0x1805, 0), ("_n0", 0x0E02, 12), ("_t0", 0x0E02, 16), ("_u0", 0x1205, 20), ("_u1", 0x1205, 24)];
const STRIDE: usize = 28;
/// The same with GPU motion, 36 bytes a vertex as the DK elevator's: the bone index
/// (R8G8B8A8_UINT `_c4`) and its weight (R8G8B8A8_UNORM `_c5`) after the tangent.
const MOTION_ATTRS: [(&str, u32, u16); 7] =
    [("_p0", 0x1805, 0), ("_n0", 0x0E02, 12), ("_t0", 0x0E02, 16), ("_c4", 0x0B03, 20), ("_c5", 0x0B01, 24), ("_u0", 0x1205, 28), ("_u1", 0x1205, 32)];
const MOTION_STRIDE: usize = 36;

/// The vertex attributes and stride of a model with GPU motion or without.
fn layout(motion: bool) -> (&'static [(&'static str, u32, u16)], usize) {
    if motion {
        (&MOTION_ATTRS, MOTION_STRIDE)
    } else {
        (&ATTRS, STRIDE)
    }
}
const LODS: usize = 4;

/// The full BFRES file.
pub fn build(file_name: &str, model_name: &str, parts: &[Part], donor: &Donor) -> Result<Vec<u8>> {
    let mut b = Builder::default();
    let hdr = b.reserve(0xF0, 8);
    debug_assert_eq!(hdr, 0);
    b.fix_str(0x20, file_name);

    let fmdl = b.reserve(0x78, 8);
    let fmdl_dict = b.dict(&[model_name])?;
    let buf_info = b.reserve(0x20, 8);
    b.write_ptr(0x28, fmdl);
    b.write_ptr(0x30, fmdl_dict);
    b.write_ptr(0xB0, buf_info);
    put_u16(&mut b.buf, 0xDC, 1);

    // FSKL with one identity root bone.
    let fskl = b.reserve(0x40, 8);
    let bones = b.reserve(0x58, 8);
    let bone_dict = b.dict(&["Root"])?;
    put(&mut b.buf, fskl, b"FSKL");
    put_u32(&mut b.buf, fskl + 4, 0x1100);
    b.write_ptr(fskl + 0x08, bone_dict);
    b.write_ptr(fskl + 0x10, bones);
    put_u16(&mut b.buf, fskl + 0x38, 1);
    b.fix_str(bones, "Root");
    // Index 0, no parent, smooth or rigid matrix, billboard or user data.
    for (i, v) in [0u16, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, 0].into_iter().enumerate() {
        put_u16(&mut b.buf, bones + 0x20 + 2 * i, v);
    }
    put_u32(&mut b.buf, bones + 0x2C, 0x0F00_1001); // visible, Euler XYZ, identity
    for (i, v) in [1.0f32, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0].into_iter().enumerate() {
        put_f32(&mut b.buf, bones + 0x30 + 4 * i, v);
    }

    let n = parts.len();
    let fvtx_arr = b.reserve(n * 0x58, 8);
    let fshp_arr = b.reserve(n * 0x60, 8);
    let fshp_dict = b.dict(&parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>())?;
    let fmat_arr = b.reserve(n * 0xB0, 8);
    let fmat_dict = b.dict(&parts.iter().map(|p| p.material.as_str()).collect::<Vec<_>>())?;

    // Pointers to the memory pool, which follows the GPU buffer; patched once that is placed.
    let mut mempool_sites = vec![0xA8];

    // The GPU buffer holds every index buffer, then every vertex buffer, as shipped models do.
    let mut gpu: Vec<u8> = vec![];
    let mut idx_rels = vec![];
    let mut idx_sizes = vec![];
    for p in parts {
        gpu.resize(align_up(gpu.len(), 8), 0);
        idx_rels.push(gpu.len());
        let start = gpu.len();
        for &i in &p.indices {
            if p.positions.len() > 65535 {
                gpu.extend(i.to_le_bytes());
            } else {
                gpu.extend((i as u16).to_le_bytes());
            }
        }
        idx_sizes.push(gpu.len() - start);
    }
    gpu.resize(align_up(gpu.len(), 8), 0);
    let idx_total = gpu.len();
    let (attrs, stride) = layout(donor.motion.is_some());
    for (idx, part) in parts.iter().enumerate() {
        let nverts = part.positions.len();
        let ninds = part.indices.len();
        let tans = tangents(&part.positions, &part.normals, &part.uvs, &part.indices);

        gpu.resize(align_up(gpu.len(), 8), 0);
        let vtx_rel = gpu.len();
        for v in 0..nverts {
            let [px, py, pz] = part.positions[v];
            let [nx, ny, nz] = part.normals[v];
            let [tx, ty, tz] = tans[v];
            let [u, vv] = part.uvs[v];
            let [u1, v1] = part.uv1.get(v).copied().unwrap_or([0.5, 0.5]);
            for f in [px, py, pz] {
                gpu.extend((f as f32).to_le_bytes());
            }
            gpu.extend(snorm_10_10_10_2(nx, ny, nz, 0.0).to_le_bytes());
            gpu.extend(snorm_10_10_10_2(tx, ty, tz, 1.0).to_le_bytes());
            if let Some(m) = &donor.motion {
                gpu.extend([m.bone, 0, 0, 0, 255, 0, 0, 0]);
            }
            for h in [half(u), half(vv), half(u1), half(v1)] {
                gpu.extend(h.to_le_bytes());
            }
        }
        let vtx_size = nverts * stride;
        let idx_fmt = if nverts > 65535 { 2 } else { 1 };

        // FVTX
        let fvtx = fvtx_arr + idx * 0x58;
        let attr_arr = b.reserve(attrs.len() * 0x10, 8);
        let attr_dict = b.dict(&attrs.iter().map(|a| a.0).collect::<Vec<_>>())?;
        let buf_size = b.reserve(0x10, 8);
        let buf_stride = b.reserve(0x10, 8);
        let gfx_buffer = b.reserve(0x48, 8);
        let user_buffer = b.reserve(0x08, 8);
        for (i, &(name, fmt, off)) in attrs.iter().enumerate() {
            let ao = attr_arr + i * 0x10;
            b.fix_str(ao, name);
            put_u32(&mut b.buf, ao + 8, fmt);
            put_u16(&mut b.buf, ao + 12, off);
        }
        put_u32(&mut b.buf, buf_size, vtx_size as u32);
        put_u32(&mut b.buf, buf_stride, stride as u32);
        put(&mut b.buf, fvtx, b"FVTX");
        b.write_ptr(fvtx + 0x08, attr_arr);
        b.write_ptr(fvtx + 0x10, attr_dict);
        mempool_sites.push(fvtx + 0x18);
        b.write_ptr(fvtx + 0x20, gfx_buffer);
        b.write_ptr(fvtx + 0x28, user_buffer);
        b.write_ptr(fvtx + 0x30, buf_size);
        b.write_ptr(fvtx + 0x38, buf_stride);
        put_u32(&mut b.buf, fvtx + 0x48, vtx_rel as u32);
        b.buf[fvtx + 0x4C] = attrs.len() as u8;
        b.buf[fvtx + 0x4D] = 1; // one buffer
        put_u16(&mut b.buf, fvtx + 0x4E, idx as u16);
        put_u32(&mut b.buf, fvtx + 0x50, nverts as u32);
        put_u32(&mut b.buf, fvtx + 0x54, 0x0008_0000); // no skin weights; +0x56 is 8 in every shipped model

        // FSHP: four LODs sharing LOD 0's index data, as CmnObj models have.
        let fshp = fshp_arr + idx * 0x60;
        let mesh_arr = b.reserve(LODS * 0x38, 8);
        let mesh_gfx_arr = b.reserve(LODS * 0x48, 8);
        let submesh_arr = b.reserve(LODS * 0x08, 8);
        let idx_size_arr = b.reserve(LODS * 0x10, 8);
        let bbox = b.reserve(24 * 2 * LODS, 8);
        // One bounding sphere for the shape: centre and radius.
        let bsphere = b.reserve(16, 8);
        let (center, extent, radius) = bounds(&part.positions);
        for (j, v) in center.iter().chain([&radius]).enumerate() {
            put_f32(&mut b.buf, bsphere + 4 * j, *v as f32);
        }
        for lod in 0..LODS {
            let mesh = mesh_arr + lod * 0x38;
            let submesh = submesh_arr + lod * 0x08;
            let idx_size_info = idx_size_arr + lod * 0x10;
            put_u32(&mut b.buf, submesh + 4, ninds as u32);
            put_u32(&mut b.buf, idx_size_info, idx_sizes[idx] as u32);
            for k in 0..2 {
                for (j, v) in center.iter().chain(&extent).enumerate() {
                    put_f32(&mut b.buf, bbox + (lod * 2 + k) * 24 + 4 * j, *v as f32);
                }
            }
            b.write_ptr(mesh, submesh);
            mempool_sites.push(mesh + 0x08);
            b.write_ptr(mesh + 0x10, mesh_gfx_arr + lod * 0x48);
            b.write_ptr(mesh + 0x18, idx_size_info);
            for (i, v) in [idx_rels[idx] as u32, 3, idx_fmt, ninds as u32, 0].into_iter().enumerate() {
                put_u32(&mut b.buf, mesh + 0x20 + 4 * i, v); // index offset, triangles, format, count, base vertex
            }
            put_u16(&mut b.buf, mesh + 0x34, 1); // one submesh
        }
        put(&mut b.buf, fshp, b"FSHP");
        put_u32(&mut b.buf, fshp + 4, 2);
        b.fix_str(fshp + 0x08, &part.name);
        b.write_ptr(fshp + 0x10, fvtx);
        b.write_ptr(fshp + 0x18, mesh_arr);
        b.write_ptr(fshp + 0x38, bbox);
        b.write_ptr(fshp + 0x40, bsphere);
        // Section, material and vertex buffer index; bone 0; no skinning.
        for (i, v) in [idx as u16, idx as u16, 0, idx as u16, 0].into_iter().enumerate() {
            put_u16(&mut b.buf, fshp + 0x50 + 2 * i, v);
        }
        b.buf[fshp + 0x5B] = LODS as u8;

        // FMAT: a copy of the part's donor material.
        donor.clone_material(&mut b, fmat_arr + idx * 0xB0, part, idx as u16)?;
    }

    put(&mut b.buf, fmdl, b"FMDL");
    b.fix_str(fmdl + 0x08, model_name);
    b.fix_str(fmdl + 0x10, "");
    b.write_ptr(fmdl + 0x18, fskl);
    b.write_ptr(fmdl + 0x20, fvtx_arr);
    b.write_ptr(fmdl + 0x28, fshp_arr);
    b.write_ptr(fmdl + 0x30, fshp_dict);
    b.write_ptr(fmdl + 0x38, fmat_arr);
    b.write_ptr(fmdl + 0x40, fmat_dict);
    let assign = donor.shared_assign(&mut b).1;
    b.write_ptr(fmdl + 0x48, assign);
    for (i, v) in [n, n, n, 1].into_iter().enumerate() {
        put_u16(&mut b.buf, fmdl + 0x68 + 2 * i, v as u16);
    }
    if let Some((arr, dict, count)) = donor.motion.as_ref().and_then(|m| m.rig.model_user_data(&mut b)) {
        b.write_ptr(fmdl + 0x50, arr);
        b.write_ptr(fmdl + 0x58, dict);
        put_u16(&mut b.buf, fmdl + 0x70, count);
    }

    let (pool, sec0_end) = b.string_pool();
    b.write_ptr(0xD0, pool + 0x14);
    put_u32(&mut b.buf, 0xD8, (sec0_end - pool) as u32);
    for (off, text) in std::mem::take(&mut b.str_fixups) {
        let target = b.strings[&text];
        b.write_ptr(off, target);
    }

    // GPU buffer aligned to 4096 bytes, then the memory pool the game builds at load.
    b.align(4096);
    let buf_data = b.pos();
    let buf_size = align_up(gpu.len(), 4096);
    b.buf.extend(&gpu);
    b.buf.resize(buf_data + buf_size, 0);
    let mempool = b.reserve(0x120, 8);
    for site in mempool_sites {
        b.write_ptr(site, mempool);
    }
    put_u32(&mut b.buf, buf_info, 0x24);
    put_u32(&mut b.buf, buf_info + 4, buf_size as u32);
    b.write_ptr(buf_info + 8, buf_data);

    b.align(8);
    let rlt_off = b.pos();
    put_u32(&mut b.buf, pool + 8, (rlt_off - pool) as u32);
    // Each section lists the pointers into it; a pointer belongs to the last section it reaches.
    let spans = [(0, sec0_end), (buf_data, idx_total), (buf_data + idx_total, buf_size - idx_total), (mempool, 0), (mempool, 0x120), (rlt_off, 0)];
    let mut sites = vec![vec![]; spans.len()];
    let mut seen = HashSet::new();
    for &p in &b.ptrs {
        if seen.insert(p) {
            let target = u64_at(&b.buf, p) as usize;
            let k = spans.iter().rposition(|&(start, _)| start <= target).unwrap();
            sites[k].push(p);
        }
    }
    let sections: Vec<_> = spans.iter().zip(sites).map(|(&(s, z), p)| (s, z, p)).collect();
    let rlt_bytes = rlt(rlt_off, &sections);
    b.buf.extend(rlt_bytes);
    let file_size = b.buf.len();

    let name_off = b.strings[file_name];
    put(&mut b.buf, 0, b"FRES    ");
    put_u32(&mut b.buf, 0x08, 0x000A_0201);
    put_u16(&mut b.buf, 0x0C, 0xFEFF);
    b.buf[0x0E] = 12; // alignment 1 << 12
    put_u32(&mut b.buf, 0x10, (name_off + 2) as u32);
    put_u16(&mut b.buf, 0x16, pool as u16); // shipped tools keep only the low 16 bits
    put_u32(&mut b.buf, 0x18, rlt_off as u32);
    put_u32(&mut b.buf, 0x1C, file_size as u32);
    Ok(b.buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_matches_ieee() {
        let cases = [
            (0.0, 0x0000),
            (-0.0, 0x8000),
            (0.5, 0x3800),
            (1.0, 0x3C00),
            (-2.0, 0xC000),
            (65504.0, 0x7BFF),
            (65520.0, 0x7C00),
            (1e9, 0x7C00),
            (-1e9, 0xFC00),
            (1.0 / 3.0, 0x3555),
            (5.960_464_477_539_063e-8, 0x0001),
            (2.0f64.powi(-14), 0x0400),
            (1.0 + 2.0f64.powi(-11), 0x3C00),
            (1.0 + 3.0 * 2.0f64.powi(-11), 0x3C02),
        ];
        for (x, want) in cases {
            assert_eq!(half(x), want, "{x}");
        }
        for b in 0..0x7C00u16 {
            let x = mkwtrack::bfres::half(b) as f64;
            assert_eq!(half(x), b, "{b:#x}");
        }
    }

    #[test]
    fn motion_layout_packs_bone_and_weight_after_the_tangent() {
        for motion in [false, true] {
            let (attrs, stride) = layout(motion);
            let names: Vec<&str> = attrs.iter().map(|a| a.0).collect();
            assert_eq!(names.contains(&"_c4"), motion);
            // Every attribute starts where the one before it ends: 12-byte position, 4-byte rest.
            for w in attrs.windows(2) {
                assert_eq!(w[1].2, w[0].2 + if w[0].0 == "_p0" { 12 } else { 4 }, "{names:?}");
            }
            assert_eq!(attrs.last().unwrap().2 as usize + 4, stride);
        }
    }

    #[test]
    fn packs_snorm() {
        assert_eq!(snorm_10_10_10_2(0.0, 0.0, 0.0, 0.0), 0);
        assert_eq!(snorm_10_10_10_2(1.0, 0.0, 0.0, 1.0), 0x1FF | 1 << 30);
        assert_eq!(snorm_10_10_10_2(-1.0, 2.0, 0.0, -1.0), 0x201 | 0x1FF << 10 | 3 << 30);
    }

    #[test]
    fn tangents_follow_u() {
        let p = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let n = [[0.0, 1.0, 0.0]; 3];
        let uv = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        for t in tangents(&p, &n, &uv, &[0, 1, 2]) {
            assert!((t[0] - 1.0).abs() < 1e-9 && t[1].abs() < 1e-9 && t[2].abs() < 1e-9, "{t:?}");
        }
        assert_eq!(tangents(&p, &n, &uv, &[]), [[1.0, 0.0, 0.0]; 3]);
    }
}
