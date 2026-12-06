//! Build a Switch 2 `.bphsh` Phive mesh collision file (`hknpMeshShape` inside a Havok 2023
//! `TAG0` tagfile) from world-space triangles and material tags, cloning the donor's `Phive`
//! material tables and Havok `TYPE` section.

use crate::le::{align_up, put_u16, put_u32, put_u64};
use mkwtrack::hktag::{ITEM_ARRAY, ITEM_OBJECT, Item, Tagfile};
use mkwtrack::phive::Phive;
use std::collections::{BTreeMap, VecDeque};
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Global 16-bit vertex quantization factor used by shipped and custom Switch 2 course meshes.
const BIT_SCALE_16: f64 = 512.0;
const BIT_SCALE_16_INV: f64 = 1.0 / BIT_SCALE_16;
/// Maximum section span on any axis so quantized `u16` coordinates (`0..=65535`) stay in range.
const MAX_SECTION_SPAN: f64 = 115.0;
/// Maximum single-triangle span on any axis before midpoint subdivision.
const MAX_TRI_SPAN: f64 = 90.0;
/// Maximum 8-bit quantized coordinate inside `hknpAabb8TreeNode` (leaves margin below `0xFF`).
const AABB8_MAX: i32 = 251;

pub const RAIL_TOP_TAG: u16 = 8;
/// A rail top over or beside a boost floor: the rail top's metal road with the dash pad's boost.
pub const RAIL_BOOST_TAG: u16 = 9;
/// The tag of a halfpipe's wall, which launches a kart that rides up it into a trick jump.
pub const HPWALL_TAG: u16 = 10;

/// Whether `tag` is a rail's road top, boosting or not.
pub fn is_rail_top(tag: u16) -> bool {
    matches!(tag, RAIL_TOP_TAG | RAIL_BOOST_TAG)
}

#[derive(Clone, Copy, Debug)]
pub struct CollisionTri {
    pub v: [[f64; 3]; 3],
    /// Material index in Phive `sec[1]` / `sec[2]`: 0 = road, 1 = off-road, 2 = unridable wall, 3 = boost, 4 = pole, 5 = ridable wall, 6 = rescue, 7 = trampoline, 8 = metal rail top, 9 = metal rail top that boosts, 10 = halfpipe wall.
    pub tag: u16,
}

#[derive(Clone, Copy, Debug)]
struct Aabb {
    min: [f32; 3],
    max: [f32; 3],
}

impl Aabb {
    const EMPTY: Aabb = Aabb {
        min: [f32::from_bits(0x7F7F_FFEE); 3],
        max: [f32::from_bits(0xFF7F_FFEE); 3],
    };

    fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }

    fn union(self, o: Aabb) -> Aabb {
        if o.is_empty() {
            self
        } else if self.is_empty() {
            o
        } else {
            Aabb {
                min: [0, 1, 2].map(|a| self.min[a].min(o.min[a])),
                max: [0, 1, 2].map(|a| self.max[a].max(o.max[a])),
            }
        }
    }

    fn from_points(pts: &[[f64; 3]]) -> Aabb {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for p in pts {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        Aabb { min: lo.map(|x| x as f32), max: hi.map(|x| x as f32) }
    }

    fn span(&self) -> [f64; 3] {
        [0, 1, 2].map(|a| (self.max[a] - self.min[a]) as f64)
    }

    fn centroid(&self) -> [f64; 3] {
        [0, 1, 2].map(|a| (self.min[a] as f64 + self.max[a] as f64) * 0.5)
    }
}

fn tri_bounds(t: &CollisionTri) -> Aabb {
    Aabb::from_points(&t.v)
}

/// Recursively subdivide any triangle whose span on any axis exceeds `MAX_TRI_SPAN`.
fn subdivide_large(tris: &[CollisionTri]) -> Vec<CollisionTri> {
    let mut out = Vec::with_capacity(tris.len());
    let mut stack: Vec<CollisionTri> = tris.to_vec();
    while let Some(t) = stack.pop() {
        let b = tri_bounds(&t);
        let span = b.span();
        if span[0] <= MAX_TRI_SPAN && span[1] <= MAX_TRI_SPAN && span[2] <= MAX_TRI_SPAN {
            out.push(t);
            continue;
        }
        let mid = |p: [f64; 3], q: [f64; 3]| [0, 1, 2].map(|a| (p[a] + q[a]) * 0.5);
        let m01 = mid(t.v[0], t.v[1]);
        let m12 = mid(t.v[1], t.v[2]);
        let m20 = mid(t.v[2], t.v[0]);
        stack.push(CollisionTri { v: [t.v[0], m01, m20], tag: t.tag });
        stack.push(CollisionTri { v: [m01, t.v[1], m12], tag: t.tag });
        stack.push(CollisionTri { v: [m20, m12, t.v[2]], tag: t.tag });
        stack.push(CollisionTri { v: [m01, m12, m20], tag: t.tag });
    }
    out
}

/// Partition triangles into spatially coherent groups of `1..=4` primitives, each spanning at most
/// `MAX_SECTION_SPAN` per axis so 16-bit vertex quantization never overflows.
fn cluster_sections(tris: &[CollisionTri]) -> Vec<Vec<CollisionTri>> {
    let mut work: Vec<(CollisionTri, Aabb)> = tris.iter().map(|&t| (t, tri_bounds(&t))).collect();
    let mut groups = Vec::new();
    fn split(slice: &mut [(CollisionTri, Aabb)], out: &mut Vec<Vec<CollisionTri>>) {
        if slice.is_empty() {
            return;
        }
        let box_all = slice.iter().fold(Aabb::EMPTY, |acc, (_, b)| acc.union(*b));
        let span = box_all.span();
        let fits = span[0] <= MAX_SECTION_SPAN && span[1] <= MAX_SECTION_SPAN && span[2] <= MAX_SECTION_SPAN;
        if slice.len() <= 4 && (fits || slice.len() == 1) {
            out.push(slice.iter().map(|(t, _)| *t).collect());
            return;
        }
        let axis = if span[0] >= span[1] && span[0] >= span[2] {
            0
        } else if span[1] >= span[2] {
            1
        } else {
            2
        };
        slice.sort_by(|a, b| a.1.centroid()[axis].total_cmp(&b.1.centroid()[axis]));
        let mid = slice.len() / 2;
        let (left, right) = slice.split_at_mut(mid);
        split(left, out);
        split(right, out);
    }
    split(&mut work, &mut groups);
    groups
}

struct BuiltSection {
    bvh: [[u8; 28]; 2],
    primitives: Vec<[u8; 4]>,
    tags: Vec<u16>,
    vertex_bytes: Vec<u8>,
    interior_bits: Vec<u8>,
    section_offset: [i32; 3],
    bit_scale8_inv: [f32; 3],
    bit_offset: [i16; 3],
    aabb: Aabb,
}

fn encode_aabb8_node(boxes: [([u8; 3], [u8; 3]); 4], data: [u8; 4]) -> [u8; 28] {
    let mut out = [0u8; 28];
    for slot in 0..4 {
        let (lo, hi) = boxes[slot];
        out[slot] = lo[0];
        out[4 + slot] = hi[0];
        out[8 + slot] = lo[1];
        out[12 + slot] = hi[1];
        out[16 + slot] = lo[2];
        out[20 + slot] = hi[2];
    }
    out[24..28].copy_from_slice(&data);
    out
}

fn build_section(tris: &[CollisionTri]) -> Result<BuiltSection> {
    assert!(!tris.is_empty() && tris.len() <= 4);

    // Quantize vertices to global 1/512 m grid and deduplicate inside the section.
    let mut q_pts: Vec<[i32; 3]> = Vec::new();
    let mut map: BTreeMap<[i32; 3], u8> = BTreeMap::new();
    let mut primitives = Vec::with_capacity(tris.len());
    let mut tags = Vec::with_capacity(tris.len());

    let mut intern = |p: [f64; 3]| -> Result<u8> {
        let q = [0, 1, 2].map(|a| (p[a] * BIT_SCALE_16).round() as i32);
        if let Some(&id) = map.get(&q) {
            return Ok(id);
        }
        let id = u8::try_from(q_pts.len()).map_err(|_| "section has > 255 vertices")?;
        q_pts.push(q);
        map.insert(q, id);
        Ok(id)
    };

    for t in tris {
        let a = intern(t.v[0])?;
        let b = intern(t.v[1])?;
        let c = intern(t.v[2])?;
        primitives.push([a, b, c, c]);
        tags.push(t.tag);
    }

    let mut section_offset = [i32::MAX; 3];
    for q in &q_pts {
        for a in 0..3 {
            section_offset[a] = section_offset[a].min(q[a]);
        }
    }

    let mut vertex_bytes = Vec::with_capacity(q_pts.len() * 6);
    let mut decoded = Vec::with_capacity(q_pts.len());
    for q in &q_pts {
        let mut w = [0.0f64; 3];
        for a in 0..3 {
            let rel = q[a] - section_offset[a];
            let u = u16::try_from(rel)
                .map_err(|_| format!("section quantized coord {rel} out of u16 range on axis {a}"))?;
            vertex_bytes.extend_from_slice(&u.to_le_bytes());
            w[a] = (section_offset[a] as f64 + u as f64) * BIT_SCALE_16_INV;
        }
        decoded.push(w);
    }

    let mut s_min = [f64::INFINITY; 3];
    let mut s_max = [f64::NEG_INFINITY; 3];
    for w in &decoded {
        for a in 0..3 {
            s_min[a] = s_min[a].min(w[a]);
            s_max[a] = s_max[a].max(w[a]);
        }
    }

    let mut bit_scale8_inv = [0.0f32; 3];
    let mut bit_offset = [0i16; 3];
    for a in 0..3 {
        let span = (s_max[a] - s_min[a]).max(0.0);
        let max_abs = s_min[a].abs().max(s_max[a].abs());
        // Keep `bit_offset` well inside `i16` and quantized extent inside `0..=251`.
        let scale = (span / 248.0).max(0.004).max(max_abs / 30_000.0);
        let bo = ((s_min[a] / scale).floor() as i32 - 1).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        bit_scale8_inv[a] = scale as f32;
        bit_offset[a] = bo;
    }

    let quant_box = |p_min: [f64; 3], p_max: [f64; 3]| -> ([u8; 3], [u8; 3]) {
        let mut lo = [0u8; 3];
        let mut hi = [0u8; 3];
        for a in 0..3 {
            let s = bit_scale8_inv[a] as f64;
            let bo = bit_offset[a] as i32;
            let qlo = ((p_min[a] / s).floor() as i32 - bo - 1).clamp(0, AABB8_MAX);
            let qhi = ((p_max[a] / s).ceil() as i32 - bo + 1).clamp(qlo, AABB8_MAX);
            lo[a] = qlo as u8;
            hi[a] = qhi as u8;
        }
        (lo, hi)
    };

    let empty_slot = ([0xFFu8; 3], [0x00u8; 3]);
    let mut prim_boxes = Vec::with_capacity(primitives.len());
    let mut union_lo = [0xFFu8; 3];
    let mut union_hi = [0x00u8; 3];
    for p in &primitives {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for &vi in &p[..3] {
            let w = decoded[vi as usize];
            for a in 0..3 {
                lo[a] = lo[a].min(w[a]);
                hi[a] = hi[a].max(w[a]);
            }
        }
        let qb = quant_box(lo, hi);
        for a in 0..3 {
            union_lo[a] = union_lo[a].min(qb.0[a]);
            union_hi[a] = union_hi[a].max(qb.1[a]);
        }
        prim_boxes.push(qb);
    }

    let root_node = encode_aabb8_node([(union_lo, union_hi), empty_slot, empty_slot, empty_slot], [1, 1, 1, 1]);

    // Havok `hknpAabb8TreeNode` marks leaves with `data[2] > data[3]`.
    let (leaf_boxes, leaf_data) = match primitives.len() {
        1 => ([prim_boxes[0], empty_slot, empty_slot, empty_slot], [0, 0, 1, 0]),
        2 => ([prim_boxes[0], prim_boxes[1], empty_slot, empty_slot], [0, 1, 1, 0]),
        3 => ([prim_boxes[0], prim_boxes[1], prim_boxes[2], empty_slot], [0, 1, 2, 0]),
        4 => ([prim_boxes[0], prim_boxes[1], prim_boxes[3], prim_boxes[2]], [0, 1, 3, 2]),
        _ => unreachable!(),
    };
    let leaf_node = encode_aabb8_node(leaf_boxes, leaf_data);

    // Top-level AABB covers the quantized 8-bit section box so queries never clip a section edge.
    let mut tl_min = [0.0f32; 3];
    let mut tl_max = [0.0f32; 3];
    for a in 0..3 {
        let s = bit_scale8_inv[a] as f64;
        let bo = bit_offset[a] as f64;
        tl_min[a] = ((bo + union_lo[a] as f64) * s).min(s_min[a] - 0.01) as f32;
        tl_max[a] = ((bo + union_hi[a] as f64) * s).max(s_max[a] + 0.01) as f32;
    }

    Ok(BuiltSection {
        bvh: [root_node, leaf_node],
        primitives,
        tags,
        vertex_bytes,
        interior_bits: vec![0u8; 1],
        section_offset,
        bit_scale8_inv,
        bit_offset,
        aabb: Aabb { min: tl_min, max: tl_max },
    })
}

struct SimdNode {
    boxes: [Aabb; 4],
    data: [u32; 4],
    leaf: bool,
    depth: u8,
    parent: u32,
    leaves: u32,
}

const NO_LEAF: u32 = u32::MAX;

/// Build a 4-way `hkcdSimdTree` over section AABBs, matching `mkwtrack::phive`'s layout.
fn build_top_level_tree(boxes: &[Aabb]) -> Vec<SimdNode> {
    let blank = |leaf: bool, parent: u32| SimdNode {
        boxes: [Aabb::EMPTY; 4],
        data: if leaf { [NO_LEAF; 4] } else { [0; 4] },
        leaf,
        depth: 0,
        parent,
        leaves: 0,
    };
    let mut nodes = vec![blank(false, 0), blank(true, 0)];
    let mut todo = VecDeque::from([(1usize, (0..boxes.len()).collect::<Vec<usize>>())]);

    let cut = |mut ids: Vec<usize>, first: usize| -> (Vec<usize>, Vec<usize>) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for &i in &ids {
            let c = boxes[i].centroid();
            for a in 0..3 {
                lo[a] = lo[a].min(c[a]);
                hi[a] = hi[a].max(c[a]);
            }
        }
        let span = [0, 1, 2].map(|a| hi[a] - lo[a]);
        let axis = if span[0] >= span[1] && span[0] >= span[2] {
            0
        } else if span[1] >= span[2] {
            1
        } else {
            2
        };
        ids.sort_by(|&a, &b| boxes[a].centroid()[axis].total_cmp(&boxes[b].centroid()[axis]).then(a.cmp(&b)));
        let back = ids.split_off(first);
        (ids, back)
    };

    while let Some((at, ids)) = todo.pop_front() {
        if ids.len() <= 4 {
            nodes[at].leaf = true;
            nodes[at].data = [NO_LEAF; 4];
            for (slot, &i) in ids.iter().enumerate() {
                nodes[at].data[slot] = i as u32;
                nodes[at].boxes[slot] = boxes[i];
            }
            continue;
        }
        let mut full = 4;
        while full * 4 < ids.len() {
            full *= 4;
        }
        let mut groups = vec![(ids, 0)];
        groups[0].1 = groups[0].0.len().div_ceil(full);
        while let Some(i) = groups.iter().position(|g| g.1 > 1) {
            let (ids, children) = groups.remove(i);
            let first = children.div_ceil(2);
            let (a, b) = cut(ids, first * full);
            groups.insert(i, (b, children - first));
            groups.insert(i, (a, first));
        }
        nodes[at].leaf = false;
        nodes[at].data = [0; 4];
        for (slot, (group, _)) in groups.into_iter().enumerate() {
            let child = nodes.len();
            nodes.push(blank(true, at as u32));
            nodes[at].data[slot] = child as u32;
            todo.push_back((child, group));
        }
    }

    for at in (1..nodes.len()).rev() {
        if nodes[at].leaf {
            nodes[at].depth = 1;
            nodes[at].leaves = nodes[at].data.iter().filter(|&&d| d != NO_LEAF).count() as u32;
        } else {
            for slot in 0..4 {
                let child = nodes[at].data[slot] as usize;
                if child != 0 {
                    nodes[at].boxes[slot] = nodes[child].boxes.iter().fold(Aabb::EMPTY, |a, b| a.union(*b));
                    nodes[at].depth = nodes[at].depth.max(nodes[child].depth + 1);
                    nodes[at].leaves += nodes[child].leaves;
                }
            }
        }
    }
    nodes
}

/// Grow the donor's material rows `mats` and their collision filters `filters` (Phive sections 1
/// and 2, 16 bytes a row) from road, off-road and wall to the tags `CollisionTri` uses.
/// Fails unless every tag ends up with its material, so a donor laid out another way can't drop a
/// row without anyone noticing.
fn add_materials(mats: &mut Vec<u8>, filters: &mut Vec<u8>) -> Result<()> {
    let row = |s: &str| (0..16).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect::<Vec<u8>>();
    // Tag 3 is the dash boost pad, as in CmnObj_DashBoard000_A.bphsh.
    if mats.len() == 48 && filters.len() == 48 {
        mats.extend(row("04000000000000000001000000000000"));
        filters.extend(row("ffffff1f00000000ffffff0700000000"));
    }
    // The donor's tag 2 is material 0x1c, which Phive/Config/PhiveConfig.byml names Fall, not a
    // wall. Shipped courses make an unridable wall from Wall (0x0a) with user shape tag 7,
    // WallRideOff, as Stage_Cinema_A does.
    if mats.len() >= 48 && mats[32] == 0x1c {
        mats[32..48].copy_from_slice(&row("0a000000050000008000000000000000"));
    }
    // Tag 4 is type 0x1e, the pole material that shipped light poles, goal poles and pillars use,
    // which bounces a kart off with a trick. Tag 5 is type 0x0a, the shipped wall a kart can ride
    // along after a jump; tag 2 can't be ridden, so invisible walls keep it.
    if mats.len() == 64 && filters.len() == 64 {
        mats.extend(row("1e000000050000000000000000000000"));
        filters.extend(row("fefff71f00000000ffffffffffffffff"));
        mats.extend(row("0a000000050000000000000000000000"));
        filters.extend(row("ffffffffffffffffffffffffffffffff"));
    }
    // Tag 6 is type 0x0f, Rescue on grass (sub-material 0x08): Lakitu picks up a kart that touches
    // it. Shipped courses put it on out-of-bounds floors, such as the clouds under Rainbow Road and
    // the middle of the quicksand pits.
    if mats.len() == 96 && filters.len() == 96 {
        mats.extend(row("0f000000080000000000000000000000"));
        filters.extend(row("ffffffffffffffffffffffffffffffff"));
    }
    // Tag 7 is type 0x13, Trampoline, which the tops of shipped bounce pads, mushrooms and clouds
    // use, with JumpFloor000's sub-material: an actor running `game::Obj_Trampoline_Controller`,
    // as the course part does, bounces a kart that lands on it.
    if mats.len() == 112 && filters.len() == 112 {
        mats.extend(row("13000000020000000000000000000000"));
        filters.extend(row("ffffffffffffffffffffffffffffffff"));
    }
    // Toad's Factory pipes and the Coaster spiral use Road with the metal sub-material.
    if mats.len() == 128 && filters.len() == 128 {
        mats.extend(row("040000000d0000000000000000000000"));
        filters.extend(row("ffffffffffffffffffffffffffffffff"));
    }
    // A rail top that boosts keeps the pipes' metal road row and takes the dash flag (0x0100 at byte
    // 8) of tag 3, the dash pad's row.
    if mats.len() == 144 && filters.len() == 144 {
        mats.extend(row("040000000d0000000001000000000000"));
        filters.extend(row("ffffffffffffffffffffffffffffffff"));
    }
    // The halfpipe wall is type 0x22, HPWall, with the row and filter DK Pass, Desert Hills, Dino
    // Dino Jungle, DK Jungle, Koopa Troopa Beach and Dino Bones all ship.
    if mats.len() == 160 && filters.len() == 160 {
        mats.extend(row("22000000130000000000000000000000"));
        filters.extend(row("0a00000000000000ffffffffffffffff"));
    }
    let types: Vec<u8> = mats.chunks(16).map(|r| r[0]).collect();
    if types.len() != 11 || types[2..] != [0x0a, 0x04, 0x1e, 0x0a, 0x0f, 0x13, 0x04, 0x04, 0x22] || filters.len() != mats.len() {
        return Err(format!("donor material rows end up as types {types:02x?}, not the 11 collision tags").into());
    }
    Ok(())
}

/// Build an uncompressed `.bphsh` Phive mesh collision file from `tris`, borrowing the Phive
/// container, material tables and Havok type definitions from `donor_bphsh`.
pub fn build_bphsh(donor_bphsh: &[u8], tris: &[CollisionTri]) -> Result<Vec<u8>> {
    if tris.is_empty() {
        return Err("cannot build a Phive mesh with zero triangles".into());
    }
    let mut phive = Phive::parse(donor_bphsh)?;
    if phive.sections.len() < 3 {
        return Err("donor .bphsh has fewer than 3 Phive sections".into());
    }
    let [_, mats, filters, ..] = &mut phive.sections[..] else { unreachable!() };
    add_materials(mats, filters)?;
    let mut tag = Tagfile::parse(&phive.sections[0])?;

    let ty_named = |name: &str| -> Result<usize> {
        tag.type_named(name).ok_or_else(|| format!("donor tagfile lacks type {name}").into())
    };
    let ty_mesh = ty_named("hknpMeshShape")?;
    let ty_tag_entry = ty_named("hknpMeshShape::ShapeTagTableEntry")?;
    let ty_geom_sec = ty_named("hknpMeshShape::GeometrySection")?;
    let ty_aabb8 = ty_named("hknpAabb8TreeNode")?;
    let ty_prim = ty_named("hknpMeshShape::GeometrySection::Primitive")?;
    let ty_u8 = ty_named("hkUint8")?;
    let ty_simd_node = ty_named("hkcdSimdTreeNamespace::Node")?;

    let root = tag.items.get(1).ok_or("donor tagfile has no root item")?;
    if root.ty != ty_mesh || tag.size_of(ty_mesh) != 160 {
        return Err("donor root item is not a 160-byte hknpMeshShape".into());
    }
    let donor_header = tag.data[root.offset..root.offset + 0x70].to_vec();

    let clean = subdivide_large(tris);
    let groups = cluster_sections(&clean);
    let mut sections = Vec::with_capacity(groups.len());
    for g in &groups {
        sections.push(build_section(g)?);
    }

    // Build run-length-encoded shapeTagTable.
    let mut tag_entries: Vec<(u32, u16)> = Vec::new();
    let mut last_tag: Option<u16> = None;
    for (si, sec) in sections.iter().enumerate() {
        for (pi, &t) in sec.tags.iter().enumerate() {
            if last_tag != Some(t) {
                let key = ((si as u32) << 9) | ((pi as u32) << 1);
                tag_entries.push((key, t));
                last_tag = Some(t);
            }
        }
    }
    let sentinel_key = ((sections.len() as u32) << 9) | 0x1FE;
    tag_entries.push((sentinel_key, 0xFFFF));

    let sec_boxes: Vec<Aabb> = sections.iter().map(|s| s.aabb).collect();
    let tl_nodes = build_top_level_tree(&sec_boxes);

    // Lay out DATA buffer and ITEM list.
    let mut data = vec![0u8; 160];
    data[..0x70].copy_from_slice(&donor_header);
    let mut items = vec![
        Item { ty: 0, kind: 0, offset: 0, count: 0 },
        Item { ty: ty_mesh, kind: ITEM_OBJECT, offset: 0, count: 1 },
    ];

    let st_off = data.len();
    for &(key, stag) in &tag_entries {
        data.extend_from_slice(&key.to_le_bytes());
        data.extend_from_slice(&stag.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
    }
    items.push(Item { ty: ty_tag_entry, kind: ITEM_ARRAY, offset: st_off, count: tag_entries.len() });

    let gs_off = align_up(data.len(), 16);
    data.resize(gs_off + sections.len() * 64, 0);
    items.push(Item { ty: ty_geom_sec, kind: ITEM_ARRAY, offset: gs_off, count: sections.len() });

    for (si, sec) in sections.iter().enumerate() {
        let gs = gs_off + si * 64;

        let bvh_off = align_up(data.len(), 4);
        data.resize(bvh_off, 0);
        for n in &sec.bvh {
            data.extend_from_slice(n);
        }
        items.push(Item { ty: ty_aabb8, kind: ITEM_ARRAY, offset: bvh_off, count: sec.bvh.len() });

        let prim_off = align_up(data.len(), 4);
        data.resize(prim_off, 0);
        for p in &sec.primitives {
            data.extend_from_slice(p);
        }
        items.push(Item { ty: ty_prim, kind: ITEM_ARRAY, offset: prim_off, count: sec.primitives.len() });

        let vb_off = align_up(data.len(), 2);
        data.resize(vb_off, 0);
        data.extend_from_slice(&sec.vertex_bytes);
        items.push(Item { ty: ty_u8, kind: ITEM_ARRAY, offset: vb_off, count: sec.vertex_bytes.len() });

        let ib_off = data.len();
        data.extend_from_slice(&sec.interior_bits);
        items.push(Item { ty: ty_u8, kind: ITEM_ARRAY, offset: ib_off, count: sec.interior_bits.len() });

        // Fill GeometrySection fields.
        put_u32(&mut data, gs + 0x00, (bvh_off as i32 - (gs + 0x00) as i32) as u32);
        put_u32(&mut data, gs + 0x04, sec.bvh.len() as u32);
        put_u32(&mut data, gs + 0x08, (prim_off as i32 - (gs + 0x08) as i32) as u32);
        put_u32(&mut data, gs + 0x0C, sec.primitives.len() as u32);
        put_u32(&mut data, gs + 0x10, (vb_off as i32 - (gs + 0x10) as i32) as u32);
        put_u32(&mut data, gs + 0x14, sec.vertex_bytes.len() as u32);
        put_u32(&mut data, gs + 0x18, (ib_off as i32 - (gs + 0x18) as i32) as u32);
        put_u32(&mut data, gs + 0x1C, sec.interior_bits.len() as u32);
        for a in 0..3 {
            put_u32(&mut data, gs + 0x20 + 4 * a, sec.section_offset[a] as u32);
            put_u32(&mut data, gs + 0x2C + 4 * a, sec.bit_scale8_inv[a].to_bits());
            put_u16(&mut data, gs + 0x38 + 2 * a, sec.bit_offset[a] as u16);
        }
    }

    let tl_off = align_up(data.len(), 16);
    data.resize(tl_off + tl_nodes.len() * 128, 0);
    for (i, node) in tl_nodes.iter().enumerate() {
        let o = tl_off + i * 128;
        for slot in 0..4 {
            put_u32(&mut data, o + 0x00 + 4 * slot, node.boxes[slot].min[0].to_bits());
            put_u32(&mut data, o + 0x10 + 4 * slot, node.boxes[slot].max[0].to_bits());
            put_u32(&mut data, o + 0x20 + 4 * slot, node.boxes[slot].min[1].to_bits());
            put_u32(&mut data, o + 0x30 + 4 * slot, node.boxes[slot].max[1].to_bits());
            put_u32(&mut data, o + 0x40 + 4 * slot, node.boxes[slot].min[2].to_bits());
            put_u32(&mut data, o + 0x50 + 4 * slot, node.boxes[slot].max[2].to_bits());
            put_u32(&mut data, o + 0x60 + 4 * slot, node.data[slot]);
        }
        data[o + 0x74] = node.leaf as u8;
        data[o + 0x75] = node.depth;
        put_u32(&mut data, o + 0x78, node.parent);
        put_u32(&mut data, o + 0x7C, node.leaves);
    }
    items.push(Item { ty: ty_simd_node, kind: ITEM_ARRAY, offset: tl_off, count: tl_nodes.len() });

    let final_len = align_up(data.len(), 16);
    data.resize(final_len, 0);

    // Fill hknpMeshShape root fields.
    let sec_bits = usize::BITS - sections.len().saturating_sub(1).max(1).leading_zeros();
    let num_key_bits = (9 + sec_bits).min(31) as u8;
    data[0x1C] = num_key_bits;
    // vertexConversionUtil
    for a in 0..3 {
        put_u32(&mut data, 0x50 + 4 * a, (BIT_SCALE_16 as f32).to_bits());
        put_u32(&mut data, 0x60 + 4 * a, (BIT_SCALE_16_INV as f32).to_bits());
    }
    // shapeTagTable hkRelArrayView at +0x70
    put_u32(&mut data, 0x70, (st_off as i32 - 0x70) as u32);
    put_u32(&mut data, 0x74, tag_entries.len() as u32);
    // topLevelTree.nodes hkRelArray at +0x78
    put_u64(&mut data, 0x78, (tl_off as i64 - 0x78) as u64);
    put_u32(&mut data, 0x80, tl_nodes.len() as u32);
    put_u32(&mut data, 0x84, 0);
    // firstFreeIndex (+0x88) = 0, isCompact (+0x8C) = 1
    put_u32(&mut data, 0x88, 0);
    data[0x8C] = 1;
    // geometrySections hkRelArrayView at +0x90
    put_u32(&mut data, 0x90, (gs_off as i32 - 0x90) as u32);
    put_u32(&mut data, 0x94, sections.len() as u32);
    // primitiveMapping hkRelPtr at +0x98 = null
    put_u64(&mut data, 0x98, 0);

    tag.data = data;
    tag.items = items;
    let tag_bytes = tag.to_bytes();

    // Verify our tagfile round-trips cleanly and every item is reachable from root.
    let check = Tagfile::parse(&tag_bytes)?;
    let reach = check.reachable(1)?;
    if reach.len() + 1 != check.items.len() {
        return Err(format!("phive tagfile has unreachable items: {} of {}", reach.len(), check.items.len() - 1).into());
    }

    phive.sections[0] = tag_bytes;
    let out = phive.to_bytes();
    let _ = Phive::parse(&out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tri(x: f64, z: f64, tag: u16) -> CollisionTri {
        CollisionTri {
            v: [[x, 0.0, z], [x + 4.0, 0.0, z], [x, 0.0, z + 4.0]],
            tag,
        }
    }

    #[test]
    fn leaf_encoding_marks_all_prim_counts() {
        for n in 1..=4 {
            let tris: Vec<_> = (0..n).map(|i| sample_tri(i as f64 * 5.0, 0.0, 0)).collect();
            let sec = build_section(&tris).unwrap();
            assert_eq!(sec.primitives.len(), n);
            assert_eq!(sec.bvh[0][24..28], [1, 1, 1, 1]);
            // Havok marks aabb8 leaf nodes with data[2] > data[3].
            assert!(sec.bvh[1][26] > sec.bvh[1][27], "n={n}: {:?}", &sec.bvh[1][24..28]);
        }
    }

    #[test]
    fn subdivides_large_triangles_and_clusters_within_span() {
        let huge = CollisionTri {
            v: [[0.0, 0.0, 0.0], [250.0, 0.0, 0.0], [0.0, 0.0, 250.0]],
            tag: 0,
        };
        let parts = subdivide_large(&[huge]);
        assert!(parts.len() >= 16);
        let groups = cluster_sections(&parts);
        assert!(!groups.is_empty());
        for g in &groups {
            assert!((1..=4).contains(&g.len()));
            let sec = build_section(g).unwrap();
            assert!(sec.aabb.min[0] <= sec.aabb.max[0]);
        }
        let boxes: Vec<Aabb> = groups.iter().map(|g| build_section(g).unwrap().aabb).collect();
        let tree = build_top_level_tree(&boxes);
        assert!(tree.len() >= 2);
        assert_eq!(tree[1].leaves as usize, boxes.len());
    }

    fn hex_rows(rows: &[&str]) -> Vec<u8> {
        rows.concat().as_bytes().chunks(2).map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap()).collect()
    }

    #[test]
    fn material_rows_cover_every_tag() {
        // The GBA Peach Circuit donor's road, off-road and Fall rows, with their filters.
        let mut mats = hex_rows(&["04000000040000000000000000000000", "06000000080000000000000000000000", "1c000000000000000000000000000000"]);
        let mut filters = hex_rows(&["ffffff1f00000000ffffff0700000000"; 3]);
        add_materials(&mut mats, &mut filters).unwrap();
        let rows: Vec<&[u8]> = mats.chunks(16).collect();
        assert_eq!(rows.len(), 11);
        assert_eq!(rows[RAIL_TOP_TAG as usize], hex_rows(&["040000000d0000000000000000000000"]));
        // The boosting rail top is the rail top with the dash pad's boost flag.
        assert_eq!(rows[RAIL_BOOST_TAG as usize], hex_rows(&["040000000d0000000001000000000000"]));
        assert_eq!(rows[RAIL_BOOST_TAG as usize][8..12], rows[3][8..12]);
        assert_eq!(&filters[144..160], &[0xff; 16]);
        assert_eq!(&filters[128..144], &[0xff; 16]);
        // Tag 2 is Wall with WallRideOff, never Fall, which calls Lakitu mid-air.
        assert_eq!(rows[2], hex_rows(&["0a000000050000008000000000000000"]));
        assert_eq!(rows[3], hex_rows(&["04000000000000000001000000000000"]));
        // Tag 4 is the pole that palms and pillars bounce karts off with a trick.
        assert_eq!(rows[4], hex_rows(&["1e000000050000000000000000000000"]));
        assert_eq!(&filters[64..80], hex_rows(&["fefff71f00000000ffffffffffffffff"]));
        assert_eq!(rows[5], hex_rows(&["0a000000050000000000000000000000"]));
        assert_eq!(rows[6], hex_rows(&["0f000000080000000000000000000000"]));
        assert_eq!(rows[7], hex_rows(&["13000000020000000000000000000000"]));
        // The halfpipe wall is the shipped HPWall row.
        assert_eq!(rows[HPWALL_TAG as usize], hex_rows(&["22000000130000000000000000000000"]));
        assert_eq!(&filters[160..176], hex_rows(&["0a00000000000000ffffffffffffffff"]));
        // A donor with another number of rows gets no pole row, so it fails instead.
        let mut mats = hex_rows(&["04000000040000000000000000000000"; 2]);
        let mut filters = hex_rows(&["ffffff1f00000000ffffff0700000000"; 2]);
        assert!(add_materials(&mut mats, &mut filters).is_err());
    }
}
