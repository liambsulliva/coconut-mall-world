//! Mario Kart Wii BRRES archives: MDL0 (v11) models and TEX0 textures, decoded to RGBA8.

use std::collections::{BTreeMap, HashMap};

type Result<T> = std::result::Result<T, String>;

struct Be<'a>(&'a [u8]);

impl Be<'_> {
    fn bytes<const N: usize>(&self, o: usize) -> Result<[u8; N]> {
        self.0.get(o..o + N).map(|s| s.try_into().unwrap()).ok_or_else(|| format!("BRRES: read past the end at {o:#x}"))
    }
    fn u8(&self, o: usize) -> Result<u8> {
        Ok(self.bytes::<1>(o)?[0])
    }
    fn u16(&self, o: usize) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(o)?))
    }
    fn i16(&self, o: usize) -> Result<i16> {
        Ok(i16::from_be_bytes(self.bytes(o)?))
    }
    fn u32(&self, o: usize) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(o)?))
    }
    fn i32(&self, o: usize) -> Result<i32> {
        Ok(i32::from_be_bytes(self.bytes(o)?))
    }
    fn f32(&self, o: usize) -> Result<f32> {
        Ok(f32::from_be_bytes(self.bytes(o)?))
    }
}

/// Bytes as ASCII, each other byte as U+FFFD.
fn ascii(b: &[u8]) -> String {
    b.iter().map(|&c| if c.is_ascii() { c as char } else { '\u{FFFD}' }).collect()
}

fn cstr(d: &[u8], off: i64) -> String {
    if off <= 0 || off as usize >= d.len() {
        return String::new();
    }
    let s = &d[off as usize..];
    ascii(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

fn rel(base: usize, off: i32) -> i64 {
    base as i64 + off as i64
}

/// A BRRES index group: (name, absolute offset) for each entry.
fn group(d: &[u8], off: usize) -> Result<Vec<(String, usize)>> {
    let r = Be(d);
    let count = r.u32(off + 4)? as usize;
    (1..=count)
        .map(|i| {
            let e = off + 8 + i * 16;
            let n = off + r.u32(e + 8)? as usize;
            let len = r.u32(n - 4)? as usize;
            let name = d.get(n..n + len).ok_or("BRRES: group name past the end")?;
            Ok((ascii(name), off + r.u32(e + 12)? as usize))
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub has_alpha: bool,
}

fn rgb565(v: u16) -> [u8; 3] {
    let v = v as u32;
    [((v >> 11) & 0x1F) * 255 / 31, ((v >> 5) & 0x3F) * 255 / 63, (v & 0x1F) * 255 / 31].map(|c| c as u8)
}

struct Image {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
    has_alpha: bool,
}

impl Image {
    fn put(&mut self, x: usize, y: usize, [r, g, b, a]: [u8; 4]) {
        if x < self.w && y < self.h {
            let i = (y * self.w + x) * 4;
            self.rgba[i..i + 4].copy_from_slice(&[r, g, b, a]);
            self.has_alpha |= a < 255;
        }
    }

    /// Texel coordinates in file order, for tiles `tw` x `th` texels.
    fn tiles(&self, tw: usize, th: usize) -> Vec<(usize, usize)> {
        let mut out = vec![];
        for ty in (0..self.h).step_by(th) {
            for tx in (0..self.w).step_by(tw) {
                for y in 0..th {
                    out.extend((0..tw).map(|x| (tx + x, ty + y)));
                }
            }
        }
        out
    }
}

/// Decode a TEX0 at `off` to RGBA8.
pub fn decode_tex0(d: &[u8], off: usize, name: &str) -> Result<Texture> {
    let r = Be(d);
    if d.get(off..off + 4) != Some(b"TEX0") {
        return Err(format!("{name}: not a TEX0"));
    }
    let src = (rel(off, r.i32(off + 0x10)?)) as usize;
    let (w, h, fmt) = (r.u16(off + 0x1C)? as usize, r.u16(off + 0x1E)? as usize, r.u32(off + 0x20)?);
    let mut img = Image { w, h, rgba: vec![0; w * h * 4], has_alpha: false };
    let mut p = src;
    match fmt {
        0 => {
            // I4: two texels per byte, 8x8 tiles.
            let coords = img.tiles(8, 8);
            for pair in coords.chunks(2) {
                let b = r.u8(p)?;
                p += 1;
                let (v0, v1) = ((b >> 4) * 17, (b & 0xF) * 17);
                img.put(pair[0].0, pair[0].1, [v0, v0, v0, 255]);
                img.put(pair[1].0, pair[1].1, [v1, v1, v1, 255]);
            }
        }
        1 | 2 => {
            for (x, y) in img.tiles(8, 4) {
                let b = r.u8(p)?;
                p += 1;
                let px = if fmt == 1 {
                    [b, b, b, 255]
                } else {
                    let v = (b & 0xF) * 17;
                    [v, v, v, (b >> 4) * 17]
                };
                img.put(x, y, px);
            }
        }
        3 | 4 | 5 => {
            for (x, y) in img.tiles(4, 4) {
                let px = match fmt {
                    3 => {
                        let (a, v) = (r.u8(p)?, r.u8(p + 1)?);
                        [v, v, v, a]
                    }
                    4 => {
                        let [red, g, b] = rgb565(r.u16(p)?);
                        [red, g, b, 255]
                    }
                    _ => {
                        let v = r.u16(p)? as u32;
                        if v & 0x8000 != 0 {
                            let c = |s: u32| (((v >> s) & 0x1F) * 255 / 31) as u8;
                            [c(10), c(5), c(0), 255]
                        } else {
                            let c = |s: u32| (((v >> s) & 0xF) * 17) as u8;
                            [c(8), c(4), c(0), (((v >> 12) & 0x7) * 255 / 7) as u8]
                        }
                    }
                };
                p += 2;
                img.put(x, y, px);
            }
        }
        6 => {
            // RGBA8: each 4x4 tile is 32 bytes of AR pairs, then 32 of GB pairs.
            for ty in (0..h).step_by(4) {
                for tx in (0..w).step_by(4) {
                    for y in 0..4 {
                        for x in 0..4 {
                            let i = (y * 4 + x) * 2;
                            let (a, red) = (r.u8(p + i)?, r.u8(p + i + 1)?);
                            let (g, b) = (r.u8(p + 32 + i)?, r.u8(p + 32 + i + 1)?);
                            img.put(tx + x, ty + y, [red, g, b, a]);
                        }
                    }
                    p += 64;
                }
            }
        }
        14 => {
            // CMPR: 8x8 tiles of four 4x4 DXT1 blocks.
            for ty in (0..h).step_by(8) {
                for tx in (0..w).step_by(8) {
                    for sy in [0, 4] {
                        for sx in [0, 4] {
                            let (c0, c1) = (r.u16(p)?, r.u16(p + 2)?);
                            let (a, b) = (rgb565(c0).map(u32::from), rgb565(c1).map(u32::from));
                            let mix = |f: &dyn Fn(u32, u32) -> u32| [0, 1, 2].map(|i| f(a[i], b[i]) as u8);
                            let to4 = |c: [u32; 3]| [c[0] as u8, c[1] as u8, c[2] as u8, 255];
                            let pal: [[u8; 4]; 4] = if c0 > c1 {
                                let m0 = mix(&|x, y| (2 * x + y) / 3);
                                let m1 = mix(&|x, y| (x + 2 * y) / 3);
                                [to4(a), to4(b), [m0[0], m0[1], m0[2], 255], [m1[0], m1[1], m1[2], 255]]
                            } else {
                                let m = mix(&|x, y| (x + y) / 2);
                                [to4(a), to4(b), [m[0], m[1], m[2], 255], [0, 0, 0, 0]]
                            };
                            for row in 0..4 {
                                let bits = r.u8(p + 4 + row)?;
                                for col in 0..4 {
                                    let idx = (bits >> (6 - 2 * col)) & 3;
                                    img.put(tx + sx + col, ty + sy + row, pal[idx as usize]);
                                }
                            }
                            p += 8;
                        }
                    }
                }
            }
        }
        _ => return Err(format!("{name}: unsupported Wii TEX0 format {fmt}")),
    }
    Ok(Texture { width: w as u32, height: h as u32, rgba: img.rgba, has_alpha: img.has_alpha })
}

fn vec_array(d: &[u8], off: usize, comps_if_0: usize, comps_if_1: usize) -> Result<Vec<Vec<f64>>> {
    let r = Be(d);
    let data_off = r.i32(off + 0x08)?;
    let (is_full, comp_type) = (r.u32(off + 0x14)?, r.u32(off + 0x18)?);
    let (divisor, stride, count) = (r.u8(off + 0x1C)?, r.u8(off + 0x1D)? as usize, r.u16(off + 0x1E)? as usize);
    let comps = if is_full != 0 { comps_if_1 } else { comps_if_0 };
    let scale = if comp_type == 4 { 1.0 } else { 1.0 / (1u64 << divisor) as f64 };
    let size = match comp_type {
        0 | 1 => 1,
        2 | 3 => 2,
        4 => 4,
        _ => return Err(format!("BRRES: unknown vertex component type {comp_type}")),
    };
    let base = rel(off, data_off) as usize;
    (0..count)
        .map(|i| {
            (0..comps)
                .map(|c| {
                    let o = base + i * stride + c * size;
                    Ok(match comp_type {
                        0 => r.u8(o)? as f64 * scale,
                        1 => r.u8(o)? as i8 as f64 * scale,
                        2 => r.u16(o)? as f64 * scale,
                        3 => r.i16(o)? as f64 * scale,
                        _ => r.f32(o)? as f64,
                    })
                })
                .collect()
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw {
    pub mat_id: u16,
    pub obj_id: u16,
    pub xlu: bool,
}

/// DrawOpa / DrawXlu bytecode: one (material, object, node) per draw.
fn draw_list(d: &[u8], mut p: usize, xlu: bool) -> Result<Vec<Draw>> {
    let r = Be(d);
    let mut draws = vec![];
    while p < d.len() {
        match d[p] {
            0x00 => p += 1,
            0x02 | 0x05 | 0x06 => p += 5,
            0x03 => p += 4 + r.u8(p + 3)? as usize * 6,
            0x04 => {
                draws.push(Draw { mat_id: r.u16(p + 1)?, obj_id: r.u16(p + 3)?, xlu });
                p += 8;
            }
            _ => break,
        }
    }
    Ok(draws)
}

#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    /// Drawn from both sides (cull mode 0).
    pub double_sided: bool,
    /// Alpha-tested: depth is tested after texturing rather than before.
    pub cutout: bool,
    /// Texture names, one per layer.
    pub textures: Vec<String>,
    /// Each layer's S and T wrap mode: 0 clamp, 1 repeat, 2 mirror.
    pub wraps: Vec<[u32; 2]>,
    /// Each layer's static texture SRT: scale x, scale y, rotation in degrees, translation x, y.
    pub srts: Vec<[f32; 5]>,
}

fn material(d: &[u8], off: usize) -> Result<Material> {
    let r = Be(d);
    let num_layers = r.u32(off + 0x2C)? as usize;
    let layer_off = r.i32(off + 0x30)?;
    let mut textures = vec![];
    let mut wraps = vec![];
    let mut srts = vec![];
    if (1..=16).contains(&num_layers) && layer_off > 0 && off + layer_off as usize + num_layers * 0x34 <= d.len() {
        for i in 0..num_layers {
            let lo = off + layer_off as usize + i * 0x34;
            textures.push(cstr(d, rel(lo, r.i32(lo)?)));
            wraps.push([r.u32(lo + 0x18)?, r.u32(lo + 0x1C)?]);
        }
        for i in 0..num_layers.min(8) {
            let so = off + 0x1B0 + i * 0x14;
            let f = |k: usize| r.u32(so + k * 4).map(f32::from_bits);
            srts.push([f(0)?, f(1)?, f(2)?, f(3)?, f(4)?]);
        }
    }
    Ok(Material {
        name: cstr(d, rel(off, r.i32(off + 0x08)?)),
        double_sided: r.u32(off + 0x18)? == 0,
        cutout: r.u8(off + 0x1C)? == 0,
        textures,
        wraps,
        srts,
    })
}

#[derive(Debug, Clone)]
pub struct Object {
    pub name: String,
    pub positions: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub uvs: Vec<[f64; 2]>,
    pub uv1: Vec<[f64; 2]>,
    pub has_uv1: bool,
    pub indices: Vec<u32>,
}

fn array_at<'a>(arrays: &'a [Vec<Vec<f64>>], id: i16, what: &str) -> Result<Option<&'a [Vec<f64>]>> {
    if id < 0 {
        return Ok(None);
    }
    arrays.get(id as usize).map(|a| Some(&a[..])).ok_or_else(|| format!("BRRES: no {what} array {id}"))
}

fn entry<'a>(arr: &'a [Vec<f64>], i: usize) -> Result<&'a [f64]> {
    arr.get(i).map(|v| &v[..]).ok_or_else(|| format!("BRRES: vertex index {i} past the array"))
}

fn object(d: &[u8], off: usize, verts: &[Vec<Vec<f64>>], norms: &[Vec<Vec<f64>>], uvs_in: &[Vec<Vec<f64>>]) -> Result<Object> {
    let r = Be(d);
    let (cp_lo, cp_hi) = (r.u32(off + 0x0C)?, r.u32(off + 0x10)?);
    let (prim_cmd, prim_rel) = (r.u32(off + 0x28)? as usize, r.i32(off + 0x2C)?);
    let name = cstr(d, rel(off, r.i32(off + 0x38)?));
    let pos_arr = array_at(verts, r.i16(off + 0x48)?, "position")?;
    let nrm_arr = array_at(norms, r.i16(off + 0x4A)?, "normal")?;
    let uv0_arr = array_at(uvs_in, r.i16(off + 0x50)?, "UV0")?;
    let uv1_arr = array_at(uvs_in, r.i16(off + 0x52)?, "UV1")?;

    let has_pnmtx = cp_lo & 1 != 0;
    let tex_mtx_count = (1..9).filter(|b| (cp_lo >> b) & 1 != 0).count();
    let modes = [(cp_lo >> 9) & 3, (cp_lo >> 11) & 3, (cp_lo >> 13) & 3, (cp_lo >> 15) & 3];
    let uv_modes: Vec<u32> = (0..8).map(|i| (cp_hi >> (2 * i)) & 3).collect();

    let read_idx = |p: &mut usize, mode: u32| -> Result<Option<u16>> {
        match mode {
            0 => Ok(None),
            2 => {
                *p += 1;
                Ok(Some(r.u8(*p - 1)? as u16))
            }
            3 => {
                *p += 2;
                Ok(Some(r.u16(*p - 2)?))
            }
            _ => Err(format!("direct GX vertex mode ({mode}) not supported in object {name:?}")),
        }
    };

    let has_uv1 = uv1_arr.is_some() && uv_modes[1] != 0;
    let mut o = Object {
        name: name.clone(),
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        uv1: vec![],
        has_uv1,
        indices: vec![],
    };
    let mut vert_map: HashMap<(Option<u16>, Option<u16>, Option<u16>, Option<u16>), u32> = HashMap::new();
    let mut p = rel(off + 0x24, prim_rel) as usize;
    let end = p + prim_cmd;
    while p < end {
        let cmd = r.u8(p)?;
        p += 1;
        if cmd == 0 {
            continue;
        }
        let prim = cmd & 0xF8;
        if ![0x80, 0x90, 0x98, 0xA0].contains(&prim) {
            break;
        }
        let vcount = r.u16(p)?;
        p += 2;
        let mut verts = vec![];
        for _ in 0..vcount {
            p += has_pnmtx as usize + tex_mtx_count;
            let pi = read_idx(&mut p, modes[0])?;
            let ni = read_idx(&mut p, modes[1])?;
            read_idx(&mut p, modes[2])?;
            read_idx(&mut p, modes[3])?;
            let (mut u0, mut u1) = (None, None);
            for (k, &m) in uv_modes.iter().enumerate() {
                let v = read_idx(&mut p, m)?;
                if k == 0 {
                    u0 = v;
                } else if k == 1 {
                    u1 = v;
                }
            }
            let key = (pi, ni, u0, u1);
            if let Some(&idx) = vert_map.get(&key) {
                verts.push(idx);
                continue;
            }
            let idx = o.positions.len() as u32;
            vert_map.insert(key, idx);
            o.positions.push(match (pos_arr, pi) {
                (Some(a), Some(i)) => {
                    let v = entry(a, i as usize)?;
                    [v[0], v[1], v.get(2).copied().unwrap_or(0.0)]
                }
                _ => [0.0; 3],
            });
            o.normals.push(match (nrm_arr, ni) {
                (Some(a), Some(i)) => {
                    let v = entry(a, i as usize)?;
                    [v[0], v[1], v[2]]
                }
                _ => [0.0, 1.0, 0.0],
            });
            o.uvs.push(match (uv0_arr, u0) {
                (Some(a), Some(i)) => {
                    let v = entry(a, i as usize)?;
                    [v[0], v.get(1).copied().unwrap_or(0.0)]
                }
                _ => [0.0; 2],
            });
            o.uv1.push(match (uv1_arr, u1) {
                (Some(a), Some(i)) => {
                    let v = entry(a, i as usize)?;
                    [v[0], v.get(1).copied().unwrap_or(0.0)]
                }
                _ => [0.0; 2],
            });
            verts.push(idx);
        }

        // GX front faces are clockwise; Switch faces are counter-clockwise.
        let n = verts.len();
        let ix = &mut o.indices;
        match prim {
            0x90 => {
                let mut i = 0;
                while i + 2 < n {
                    ix.extend([verts[i], verts[i + 2], verts[i + 1]]);
                    i += 3;
                }
            }
            0x98 => {
                for i in 0..n.saturating_sub(2) {
                    let (a, b, c) = (verts[i], verts[i + 1], verts[i + 2]);
                    if a == b || b == c || a == c {
                        continue;
                    }
                    ix.extend(if i & 1 == 1 { [a, b, c] } else { [a, c, b] });
                }
            }
            0xA0 => {
                for i in 1..n.saturating_sub(1) {
                    ix.extend([verts[0], verts[i + 1], verts[i]]);
                }
            }
            _ => {
                let mut i = 0;
                while i + 3 < n {
                    let (a, b, c, e) = (verts[i], verts[i + 1], verts[i + 2], verts[i + 3]);
                    ix.extend([a, c, b, a, e, c]);
                    i += 4;
                }
            }
        }
    }

    // Most Wii course meshes omit vertex normals and rely on baked vertex colors. Compute
    // area-weighted geometric normals from the triangulated faces so Switch 2 lighting shades
    // walls, ceilings and ramps properly instead of pointing every normal straight up.
    if nrm_arr.is_none() && !o.indices.is_empty() {
        let mut accum = vec![[0.0f64; 3]; o.positions.len()];
        for tri in o.indices.chunks_exact(3) {
            let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            let (p0, p1, p2) = (o.positions[i0], o.positions[i1], o.positions[i2]);
            let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
            let fnrm = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            for idx in [i0, i1, i2] {
                for a in 0..3 {
                    accum[idx][a] += fnrm[a];
                }
            }
        }
        for (dst, n) in o.normals.iter_mut().zip(accum) {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            *dst = if len > 1e-9 { [n[0] / len, n[1] / len, n[2] / len] } else { [0.0, 1.0, 0.0] };
        }
    }
    Ok(o)
}

#[derive(Debug, Clone)]
pub struct Model {
    pub name: String,
    pub materials: Vec<Material>,
    /// Offset of each material in the file, parallel to `materials`.
    pub material_offsets: Vec<usize>,
    pub objects: Vec<Object>,
    pub draws: Vec<Draw>,
}

#[derive(Debug, Clone, Default)]
pub struct Brres {
    pub models: Vec<Model>,
    pub textures: BTreeMap<String, Texture>,
    /// Texture scrolls from the SRT0 animations: for each material, the layers they move and how
    /// far each moves its texture coordinates (S, T) per frame.
    pub scrolls: BTreeMap<String, BTreeMap<usize, [f64; 2]>>,
}

fn folders(d: &[u8]) -> Result<BTreeMap<String, usize>> {
    if d.get(..4) != Some(b"bres") {
        return Err("not a BRRES file".into());
    }
    Ok(group(d, Be(d).u16(0x0C)? as usize + 8)?.into_iter().collect())
}

fn textures(d: &[u8], folders: &BTreeMap<String, usize>) -> Result<BTreeMap<String, Texture>> {
    let Some(&off) = folders.get("Textures(NW4R)") else { return Ok(BTreeMap::new()) };
    group(d, off)?.into_iter().map(|(n, o)| Ok((n.clone(), decode_tex0(d, o, &n)?))).collect()
}

/// The axes (S, T) each texture is mirror-wrapped on by any material layer, for the textures
/// that have one.
pub fn mirror_axes(models: &[Model]) -> BTreeMap<String, [bool; 2]> {
    let mut out: BTreeMap<String, [bool; 2]> = BTreeMap::new();
    for mat in models.iter().flat_map(|m| &m.materials) {
        for (name, wrap) in mat.textures.iter().zip(&mat.wraps) {
            if wrap.contains(&2) {
                let axes = out.entry(name.clone()).or_default();
                axes[0] |= wrap[0] == 2;
                axes[1] |= wrap[1] == 2;
            }
        }
    }
    out
}

/// Decoded TEX0 textures only, by name.
pub fn load_textures(d: &[u8]) -> Result<BTreeMap<String, Texture>> {
    textures(d, &folders(d)?)
}

/// The translation speed of each texture layer an SRT0 animation scrolls, from its first and
/// last keyframes. Scale and rotation tracks are left out, and a fixed translation moves nothing.
fn scrolls(d: &[u8], folders: &BTreeMap<String, usize>) -> Result<BTreeMap<String, BTreeMap<usize, [f64; 2]>>> {
    let r = Be(d);
    let mut out: BTreeMap<String, BTreeMap<usize, [f64; 2]>> = BTreeMap::new();
    let Some(&off) = folders.get("AnmTexSrt(NW4R)") else { return Ok(out) };
    for (name, s) in group(d, off)? {
        if d.get(s..s + 4) != Some(b"SRT0") {
            return Err(format!("{name}: not an SRT0"));
        }
        for (mat, m) in group(d, s + r.u32(s + 0x10)? as usize)? {
            let used = r.u32(m + 4)?;
            let mut slot = m + 0x0C;
            for layer in 0..8 {
                if used & (1 << layer) == 0 {
                    continue;
                }
                let t = m + r.u32(slot)? as usize;
                slot += 4;
                // Flags: 2 no scale, 4 no rotation, 8 no translation, 0x10 one scale for both
                // axes, 0x100 and 0x200 a fixed translation in S and T. Each track that is there
                // takes one word, a value when fixed and an offset to its keyframes otherwise.
                let code = r.u32(t)?;
                if code & 8 != 0 {
                    continue;
                }
                let mut p = t + 4;
                if code & 2 == 0 {
                    p += if code & 0x10 == 0 { 8 } else { 4 };
                }
                if code & 4 == 0 {
                    p += 4;
                }
                let mut speed = [0.0; 2];
                for (k, fixed) in [(0, code & 0x100 != 0), (1, code & 0x200 != 0)] {
                    let at = p + 4 * k;
                    if !fixed {
                        speed[k] = key_speed(d, at + r.u32(at)? as usize)?;
                    }
                }
                if speed != [0.0; 2] {
                    out.entry(mat.clone()).or_default().insert(layer, speed);
                }
            }
        }
    }
    Ok(out)
}

/// The mean change per frame of an SRT0 keyframe track (a u16 count, padding, an f32 frame
/// scale, then frame, value and tangent for each key) from its first key to its last.
fn key_speed(d: &[u8], o: usize) -> Result<f64> {
    let r = Be(d);
    let n = r.u16(o)? as usize;
    if n < 2 {
        return Ok(0.0);
    }
    let key = |i: usize| -> Result<(f64, f64)> { Ok((r.f32(o + 8 + 12 * i)? as f64, r.f32(o + 12 + 12 * i)? as f64)) };
    let ((f0, v0), (f1, v1)) = (key(0)?, key(n - 1)?);
    Ok(if f1 > f0 { (v1 - v0) / (f1 - f0) } else { 0.0 })
}
/// Every model, decoded texture and texture scroll.
pub fn load(d: &[u8]) -> Result<Brres> {
    let r = Be(d);
    let folders = folders(d)?;
    let mut out = Brres { models: vec![], textures: textures(d, &folders)?, scrolls: scrolls(d, &folders)? };
    let Some(&models) = folders.get("3DModels(NW4R)") else { return Ok(out) };
    for (name, moff) in group(d, models)? {
        if d.get(moff..moff + 4) != Some(b"MDL0") {
            return Err(format!("{name}: not an MDL0"));
        }
        let ver = r.u32(moff + 8)?;
        if ver != 11 {
            return Err(format!("{name}: expected MDL0 v11, got v{ver}"));
        }
        let secs: Vec<i32> = (0..14).map(|i| r.i32(moff + 0x10 + 4 * i)).collect::<Result<_>>()?;
        let sec = |k: usize| -> Result<Vec<(String, usize)>> {
            if secs[k] > 0 { group(d, moff + secs[k] as usize) } else { Ok(vec![]) }
        };
        let arrays = |k, c0, c1| -> Result<Vec<Vec<Vec<f64>>>> { sec(k)?.into_iter().map(|(_, o)| vec_array(d, o, c0, c1)).collect() };
        let verts = arrays(2, 2, 3)?;
        let norms = arrays(3, 3, 9)?;
        let uvs = arrays(5, 1, 2)?;
        let material_offsets: Vec<usize> = sec(8)?.into_iter().map(|(_, o)| o).collect();
        let materials = material_offsets.iter().map(|&o| material(d, o)).collect::<Result<_>>()?;
        let objects = sec(10)?.into_iter().map(|(_, o)| object(d, o, &verts, &norms, &uvs)).collect::<Result<_>>()?;
        let defs: BTreeMap<_, _> = sec(0)?.into_iter().collect();
        let mut draws = vec![];
        for (list, xlu) in [("DrawOpa", false), ("DrawXlu", true)] {
            if let Some(&o) = defs.get(list) {
                draws.extend(draw_list(d, o, xlu)?);
            }
        }
        out.models.push(Model { name, materials, material_offsets, objects, draws });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex0(fmt: u32, w: u16, h: u16, data: &[u8]) -> Vec<u8> {
        let mut d = vec![0u8; 0x40];
        d[..4].copy_from_slice(b"TEX0");
        d[0x10..0x14].copy_from_slice(&0x40i32.to_be_bytes());
        d[0x1C..0x1E].copy_from_slice(&w.to_be_bytes());
        d[0x1E..0x20].copy_from_slice(&h.to_be_bytes());
        d[0x20..0x24].copy_from_slice(&fmt.to_be_bytes());
        d.extend(data);
        d
    }

    #[test]
    fn reads_srt0_scroll_speeds() {
        // One SRT0 that scrolls layer 0 of `water_m` by one repeat along T every 64 frames, with
        // a fixed S translation, as Coconut Mall's fountain water does.
        let mut d = vec![0u8; 0x3A0];
        let put = |d: &mut Vec<u8>, o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_be_bytes());
        let name = |d: &mut Vec<u8>, o: usize, s: &str| {
            d[o - 4..o].copy_from_slice(&(s.len() as u32).to_be_bytes());
            d[o..o + s.len()].copy_from_slice(s.as_bytes());
        };
        // Index groups: count at +4, then a root entry and one entry whose name and data
        // offsets (+8 and +12) count from the group's start.
        put(&mut d, 0x04, 1);
        put(&mut d, 0x20, 0x100);
        put(&mut d, 0x24, 0x200);
        name(&mut d, 0x100, "course3");
        d[0x200..0x204].copy_from_slice(b"SRT0");
        put(&mut d, 0x210, 0x40);
        put(&mut d, 0x244, 1);
        put(&mut d, 0x260, 0xC0);
        put(&mut d, 0x264, 0x100);
        name(&mut d, 0x300, "water_m");
        put(&mut d, 0x344, 1);
        put(&mut d, 0x34C, 0x20);
        put(&mut d, 0x360, 0x1F7);
        put(&mut d, 0x368, 0x18);
        put(&mut d, 0x380, 2 << 16);
        for (i, (frame, value)) in [(0.0f32, 0.0f32), (64.0, 1.0)].into_iter().enumerate() {
            put(&mut d, 0x388 + 12 * i, frame.to_bits());
            put(&mut d, 0x38C + 12 * i, value.to_bits());
        }
        let folders = BTreeMap::from([("AnmTexSrt(NW4R)".to_string(), 0)]);
        let scrolls = scrolls(&d, &folders).unwrap();
        assert_eq!(scrolls["water_m"][&0], [0.0, 1.0 / 64.0]);
        assert_eq!(scrolls.len(), 1);
    }

    #[test]
    fn decodes_gx_formats() {
        // I8: one 8x4 tile, texel (x, y) = y * 8 + x.
        let t = decode_tex0(&tex0(1, 8, 4, &(0..32).collect::<Vec<u8>>()), 0, "i8").unwrap();
        assert_eq!(&t.rgba[(9 * 4)..(9 * 4 + 4)], [9, 9, 9, 255]);
        assert!(!t.has_alpha);

        // IA4 with alpha 0x8 in the high nibble.
        let t = decode_tex0(&tex0(2, 8, 4, &[0x8F; 32]), 0, "ia4").unwrap();
        assert_eq!(&t.rgba[..4], [255, 255, 255, 136]);
        assert!(t.has_alpha);

        // RGB565 pure red, RGB5A3 opaque blue and translucent green.
        let t = decode_tex0(&tex0(4, 4, 4, &[0xF8, 0x00].repeat(16)), 0, "565").unwrap();
        assert_eq!(&t.rgba[..4], [255, 0, 0, 255]);
        let mut px = [0x80, 0x1F].repeat(8);
        px.extend([0x30, 0xF0].repeat(8));
        let t = decode_tex0(&tex0(5, 4, 4, &px), 0, "5a3").unwrap();
        assert_eq!(&t.rgba[..4], [0, 0, 255, 255]);
        assert_eq!(&t.rgba[8 * 4..8 * 4 + 4], [0, 255, 0, 109]);

        // RGBA8: AR block then GB block.
        let mut px = [0x40, 0x10].repeat(16);
        px.extend([0x20, 0x30].repeat(16));
        let t = decode_tex0(&tex0(6, 4, 4, &px), 0, "rgba8").unwrap();
        assert_eq!(&t.rgba[..4], [0x10, 0x20, 0x30, 0x40]);

        // CMPR with c0 <= c1: index 3 is transparent black. A 4x4 texture reads only the first block.
        let mut px = vec![0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00];
        px.extend([0u8; 24]);
        let t = decode_tex0(&tex0(14, 4, 4, &px), 0, "cmpr").unwrap();
        assert_eq!(&t.rgba[..4], [0, 0, 0, 0]);
        assert_eq!(&t.rgba[4 * 4..4 * 4 + 4], [0, 0, 0, 255]);
        assert!(t.has_alpha);

        assert!(decode_tex0(&tex0(9, 4, 4, &[0; 32]), 0, "ci8").is_err());
    }

    #[test]
    fn reads_draw_lists() {
        let d = [0x00, 0x04, 0, 2, 0, 5, 0, 1, 0, 0x02, 0, 0, 0, 0, 0x01, 0x04];
        assert_eq!(draw_list(&d, 0, false).unwrap(), [Draw { mat_id: 2, obj_id: 5, xlu: false }]);
    }

    #[test]
    fn rejects_other_files() {
        assert!(load(b"RKMD....").is_err());
    }
}
