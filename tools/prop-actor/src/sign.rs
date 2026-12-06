//! "ESCALATORS OUT OF SERVICE" signs at the foot of each escalator, whose steps stand still in
//! Mario Kart World. Each sign is the diamond road-works board of a shipped model, wearing a
//! texture drawn here.
//!
//! Each sign is an actor of its own: a copy of the shipped road-works sign (`SHIPPED`), which
//! karts knock over, renamed to `PART` with this model. The shipped sign keeps its own look on
//! other courses.

use crate::bfres_writer::Part;
use crate::{bntx_writer, kmp};
use mkwtrack::byml::{self, Byml};
use std::collections::BTreeMap;
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The shipped knock-over road-works sign: an `Obj_CrashFade2` with a dynamic rigid body.
pub const SHIPPED: &str = "ConstructionSign000";
/// Its copy, which wears this model.
pub const PART: &str = "CMallSign000";

/// A stand holding a diamond board 2.2 m across that faces +Z, 2.5 m tall in all.
pub const GEOMETRY: &str = "Model/CmnObj_ConstructionSign000.CmnObj_ConstructionSign000_A.bfres.zs";
pub const TEXTURE: &str = "Stage_CoconutMall_sign_escalator_Alb";
pub const MASK: &str = "Stage_CoconutMall_sign_escalator_Msk";
/// The shipped sign scaled up so its lettering reads from a kart: 4.4 m tall.
pub const SIZE: f64 = 1.8;
pub const TEX_SIZE: usize = 512;
/// A board face lies within this many metres of its plane. The stand's clamp, the nearest
/// other part facing the same way, lies 0.026 m off it.
const PLANE_TOL: f64 = 0.015;
/// Where the stand samples the texture: a corner, outside the diamond, painted the stand's grey.
const STAND_UV: [f64; 2] = [0.03, 0.03];

const AMBER: [u8; 4] = [250, 172, 20, 255];
const INK: [u8; 4] = [22, 22, 24, 255];
const STAND: [u8; 4] = [92, 94, 98, 255];
/// The diamond's black band, as a fraction of the way from its centre to its edge.
const BAND: [f64; 2] = [0.905, 0.965];
/// Each line with the size of its font's pixels, in texels.
const LINES: [(&str, usize); 3] = [("ESCALATORS", 5), ("OUT OF", 8), ("SERVICE", 6)];
const LINE_GAP: usize = 8;

/// 5x7 capitals, one row per byte, the high bit of five on the left.
const GLYPHS: [(char, [u8; 7]); 13] = [
    (' ', [0; 7]),
    ('A', [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('C', [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110]),
    ('E', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111]),
    ('F', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('I', [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('L', [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
    ('O', [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('R', [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
    ('S', [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('T', [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('U', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('V', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100]),
];

/// How far a texel is from the centre of the diamond inscribed in the texture: 0 at the
/// centre, 1 on its edge.
fn diamond(x: usize, y: usize) -> f64 {
    let c = TEX_SIZE as f64 / 2.0;
    ((x as f64 + 0.5 - c).abs() + (y as f64 + 0.5 - c).abs()) / c
}

/// The texels the lettering covers, row by row from the top, each line centred.
fn lettering() -> Vec<(usize, usize)> {
    let height: usize = LINES.iter().map(|(_, px)| 7 * px).sum::<usize>() + LINE_GAP * (LINES.len() - 1);
    let mut top = (TEX_SIZE - height) / 2;
    let mut out = vec![];
    for (text, px) in LINES {
        let width = (6 * text.len() - 1) * px;
        let left = (TEX_SIZE - width) / 2;
        for (i, ch) in text.chars().enumerate() {
            let rows = GLYPHS.iter().find(|(c, _)| *c == ch).map_or([0; 7], |(_, r)| *r);
            for (gy, bits) in rows.iter().enumerate() {
                for gx in (0..5).filter(|gx| bits >> (4 - gx) & 1 == 1) {
                    for dy in 0..px {
                        for dx in 0..px {
                            out.push((left + (6 * i + gx) * px + dx, top + gy * px + dy));
                        }
                    }
                }
            }
        }
        top += 7 * px + LINE_GAP;
    }
    out
}

/// The sign's RGBA texels, `TEX_SIZE` square: an amber diamond with a black band inside its
/// edge and black lettering, on the stand's grey. V = 0 is the top row.
pub fn draw() -> Vec<u8> {
    let mut rgba = Vec::with_capacity(TEX_SIZE * TEX_SIZE * 4);
    for y in 0..TEX_SIZE {
        for x in 0..TEX_SIZE {
            let s = diamond(x, y);
            rgba.extend(if s > 1.0 { STAND } else if s > BAND[0] && s < BAND[1] { INK } else { AMBER });
        }
    }
    for (x, y) in lettering() {
        rgba[(y * TEX_SIZE + x) * 4..][..4].copy_from_slice(&INK);
    }
    rgba
}

/// Write the sign's albedo and its opaque cutout mask to `tex_dir`, returning their raw size.
pub fn write_textures(tex_dir: &Path) -> Result<usize> {
    let alb = bntx_writer::build_format(TEXTURE, TEX_SIZE, TEX_SIZE, &draw(), true, [2, 3, 4, 1], bntx_writer::Format::Rgba8);
    // Shipped masks replicate R across all four channels.
    let mask = bntx_writer::build_format(MASK, 16, 16, &[255u8; 16 * 16 * 4], false, [2, 2, 2, 2], bntx_writer::Format::Rgba8);
    for (name, raw) in [(TEXTURE, &alb), (MASK, &mask)] {
        crate::convert::write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), raw)?;
    }
    Ok(alb.len() + mask.len())
}

/// Where a sign stands in an escalator GOBJ's frame, in Wii units: on the lower floor, which
/// is 60 above the GOBJ, past the foot of the belts (+Z). A single belt (`0x025e`) has it
/// beside the belt; a pair (`0x0260`) has walls close outside both belts, so it stands in front
/// of the centre divider, far enough out to clear the divider's end.
fn spot(id: u16) -> Option<[f64; 3]> {
    match id {
        0x025E => Some([1750.0, 60.0, 1000.0]),
        0x0260 => Some([0.0, 60.0, 1150.0]),
        _ => None,
    }
}

/// Each sign's position in Wii units and its turn around Y in radians, one per escalator GOBJ.
/// The board faces down the escalator's approach to its foot.
pub fn spots(k: &kmp::Kmp) -> Vec<([f64; 3], f64)> {
    k.rows("GOBJ")
        .iter()
        .filter_map(|row| {
            let local = spot(row["id"][0] as u16)?;
            let (pos, scale) = (kmp::vec3(row, "pos"), kmp::vec3(row, "scale"));
            let yaw = kmp::vec3(row, "rot")[1].to_radians();
            let (c, s) = (yaw.cos(), yaw.sin());
            let [x, y, z] = [0, 1, 2].map(|i| local[i] * scale[i]);
            Some(([pos[0] + c * x + s * z, pos[1] + y, pos[2] - s * x + c * z], yaw))
        })
        .collect()
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = dot(a, a).sqrt();
    if l > 0.0 { a.map(|v| v / l) } else { a }
}

/// The sign's mesh in metres, one vertex per triangle corner, as (positions, normals, UVs,
/// indices), and how many triangles each face of the board has. Both faces of the board map
/// the whole texture, the back one mirrored so it reads the right way round from behind; the
/// stand takes `STAND_UV`.
pub fn mesh(model: &mkwtrack::model::Model) -> (Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<[f64; 2]>, Vec<u32>, [usize; 2]) {
    let (mut positions, mut normals) = (vec![], vec![]);
    for p in &model.parts {
        for t in p.indices.chunks_exact(3) {
            for &i in t {
                positions.push(p.positions[i as usize].map(f64::from));
                normals.push(p.normals[i as usize].map(f64::from));
            }
        }
    }
    let tris = positions.len() / 3;
    let corners = |t: usize| [0, 1, 2].map(|k| positions[3 * t + k]);
    let facing: Vec<([f64; 3], f64)> = (0..tris)
        .map(|t| {
            let [a, b, c] = corners(t);
            let n = cross(sub(b, a), sub(c, a));
            (unit(n), dot(n, n).sqrt() / 2.0)
        })
        .collect();
    let mut front = [0.0; 3];
    for (n, area) in facing.iter().filter(|(n, _)| n[2] > 0.8) {
        front = [0, 1, 2].map(|k| front[k] + n[k] * area);
    }
    let front = unit(front);
    let mut uvs = vec![STAND_UV; positions.len()];
    let mut board = [0; 2];
    for (side, dir) in [front, front.map(|v| -v)].into_iter().enumerate() {
        let offset = |t: usize| dot(dir, corners(t).iter().fold([0.0; 3], |s, p| [0, 1, 2].map(|k| s[k] + p[k] / 3.0)));
        let facing_tris: Vec<usize> = (0..tris).filter(|&t| dot(facing[t].0, dir) > 0.95).collect();
        // The board is the plane that holds the most area facing this way.
        let area_near = |d: f64| facing_tris.iter().filter(|&&t| (offset(t) - d).abs() <= PLANE_TOL).map(|&t| facing[t].1).sum::<f64>();
        let Some(plane) = facing_tris.iter().map(|&t| offset(t)).max_by(|a, b| area_near(*a).total_cmp(&area_near(*b))) else { continue };
        let face: Vec<usize> = facing_tris.into_iter().filter(|&t| (offset(t) - plane).abs() <= PLANE_TOL).collect();
        let right = unit(cross([0.0, 1.0, 0.0], dir));
        let up = cross(dir, right);
        let span = |axis: [f64; 3]| {
            let vals = face.iter().flat_map(|&t| corners(t)).map(|p| dot(p, axis));
            vals.fold([f64::MAX, f64::MIN], |[lo, hi], v| [lo.min(v), hi.max(v)])
        };
        let ([r0, r1], [u0, u1]) = (span(right), span(up));
        for &t in &face {
            for k in 0..3 {
                let p = positions[3 * t + k];
                uvs[3 * t + k] = [(dot(p, right) - r0) / (r1 - r0), (u1 - dot(p, up)) / (u1 - u0)];
            }
        }
        board[side] = face.len();
    }
    let indices = (0..positions.len() as u32).collect();
    (positions, normals, uvs, indices, board)
}

/// The sign's model: one sign standing on the origin facing +Z, in metres. `textures` gives
/// the samplers besides the albedo and mask.
pub fn actor_part(romfs: &Path, material: &str, mut textures: BTreeMap<String, String>) -> Result<Part> {
    let model = mkwtrack::bfres::load(romfs, GEOMETRY)?;
    let (positions, normals, uvs, indices, board) = mesh(&model);
    if board.contains(&0) {
        return Err(format!("{GEOMETRY}: no board faces found ({board:?} front/back triangles)").into());
    }
    textures.insert("_a0".to_string(), TEXTURE.to_string());
    textures.insert("_msk0".to_string(), MASK.to_string());
    Ok(Part {
        name: "sign_escalator".to_string(),
        material: "sign_escalator".to_string(),
        donor_material: material.to_string(),
        textures,
        positions: positions.iter().map(|p| p.map(|v| v * SIZE)).collect(),
        normals,
        uvs,
        uv1: vec![],
        indices,
    })
}

/// The shipped GymlArchive and RSDB names of an actor and its model take `CmnObj_{part}`.
pub fn actor(part: &str) -> String {
    format!("CmnObj_{part}_A_00")
}

/// The sign actor's model file, under `Model/` in the mod and beside the course model `model`
/// writes.
pub fn model_file() -> String {
    format!("CmnObj_{PART}.CmnObj_{PART}_A.bfres.zs")
}

/// Multiply every float under `b` by `s`.
fn scale_floats(b: &mut Byml, s: f64) {
    match b {
        Byml::F32(v) => *v = (*v as f64 * s) as f32,
        Byml::F64(v) => *v *= s,
        Byml::Array(a) => a.iter_mut().for_each(|x| scale_floats(x, s)),
        Byml::Map(m) => m.values_mut().for_each(|x| scale_floats(x, s)),
        _ => {}
    }
}

/// Grow a phive shape's precomputed sizes by `s`: lengths by `s`, its volume by `s`³ and its
/// inertia per unit mass by `s`².
fn scale_auto_calc(calc: &mut Byml, s: f64) {
    for (key, power) in [("Center", 1), ("Min", 1), ("Max", 1), ("Volume", 3), ("Tensor", 2)] {
        if let Some(v) = calc.get_mut(key) {
            scale_floats(v, s.powi(power));
        }
    }
}

/// Grow a `ShapeParam` by `s`: each polytope's vertices or sphere's centre and radius, and the
/// sizes precomputed from them.
fn scale_shape(root: &mut Byml, s: f64) {
    if let Some(calc) = root.get_mut("AutoCalc") {
        scale_auto_calc(calc, s);
    }
    let Byml::Map(m) = root else { return };
    for shapes in m.values_mut().filter_map(Byml::as_array_mut) {
        for shape in shapes.iter_mut() {
            let Byml::Map(fields) = shape else { continue };
            for (key, v) in fields.iter_mut() {
                match key.as_str() {
                    "AutoCalc" => scale_auto_calc(v, s),
                    "MaterialPresets" => {}
                    _ => scale_floats(v, s),
                }
            }
        }
    }
}

/// A copy of a 1.8.0 GymlArchive entry named after the shipped sign, renamed to `PART`, or
/// `None` for other entries. The copy keeps the shipped sign's knock-over object, reaction and
/// dynamic rigid body. Its shape, and the bounds the game culls and loads it by, grow by `SIZE`
/// to fit this model, and its render heap fits `model_bytes`.
pub fn actor_entry(name: &str, data: &[u8], model_bytes: usize) -> Result<Option<(String, Vec<u8>)>> {
    if !name.contains(&format!("CmnObj_{SHIPPED}")) {
        return Ok(None);
    }
    let (mut root, version) = byml::from_bytes(data)?;
    crate::rename(&mut root, SHIPPED, PART);
    let kind = name.split('/').nth(1).unwrap_or("");
    let scaled: &[&str] = match kind {
        "ShapeParam" => {
            scale_shape(&mut root, SIZE);
            &[]
        }
        "ActorInfoGParam" => &["ModelAABBMin", "ModelAABBMax", "ModelCenter", "ModelRadius", "ActorRadius"],
        "FmdbExSummaryGParam" => &["BoundingMin", "BoundingMax", "SphereBBCenter", "SphereBBRadius"],
        _ => &[],
    };
    for key in scaled {
        scale_floats(root.get_mut(key).ok_or_else(|| format!("{name} has no {key}"))?, SIZE);
    }
    if let Some(heap) = root.get_mut("RenderModelHeapSize").and_then(|h| h.get_mut("Default")) {
        let shipped = heap.as_f64().unwrap_or(0.0);
        *heap = Byml::I32(((model_bytes as f64 * 1.5).max(shipped) / 256.0).ceil() as i32 * 256);
    }
    Ok(Some((name.replace(SHIPPED, PART), byml::to_bytes(&root, version, false)?)))
}

/// A copy of the shipped sign's RSDB Actor row, renamed to `PART`.
pub fn rsdb_row(rows: &[Byml]) -> Option<Byml> {
    let shipped = format!("/{}.", actor(SHIPPED));
    let mut row = rows.iter().find(|r| r.get("__RowId").and_then(Byml::as_str).is_some_and(|id| id.contains(&shipped)))?.clone();
    crate::rename(&mut row, SHIPPED, PART);
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_has_a_glyph() {
        for (text, _) in LINES {
            for ch in text.chars() {
                assert!(GLYPHS.iter().any(|(c, _)| *c == ch), "no glyph for {ch:?}");
            }
        }
    }

    #[test]
    fn lettering_fits_inside_the_band() {
        // A few texels clear of the band's inner edge.
        let worst = lettering().into_iter().map(|(x, y)| diamond(x, y)).fold(0.0, f64::max);
        assert!(worst < 0.88, "lettering reaches {worst:.3} of the way to the edge");
    }

    #[test]
    fn stand_uv_is_outside_the_diamond() {
        let [u, v] = STAND_UV.map(|t| (t * TEX_SIZE as f64) as usize);
        assert!(diamond(u, v) > 1.0);
        assert_eq!(draw()[(v * TEX_SIZE + u) * 4..][..4], STAND);
    }

    fn map(pairs: Vec<(&str, Byml)>) -> Byml {
        Byml::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn xyz(v: [f32; 3]) -> Byml {
        map(vec![("X", Byml::F32(v[0])), ("Y", Byml::F32(v[1])), ("Z", Byml::F32(v[2]))])
    }

    fn f(b: Option<&Byml>) -> f64 {
        b.and_then(Byml::as_f64).unwrap()
    }

    #[test]
    fn shape_grows_by_size() {
        let calc = || map(vec![("Center", xyz([0.0, 1.0, 0.0])), ("Volume", Byml::F32(2.0)), ("Tensor", xyz([0.5, 0.5, 0.5]))]);
        let shape = map(vec![
            ("AutoCalc", calc()),
            (
                "Polytope",
                Byml::Array(vec![map(vec![
                    ("AutoCalc", calc()),
                    ("MaterialPresets", Byml::Array(vec![Byml::Str("Object_Iron".into())])),
                    ("Vertices", Byml::Array(vec![xyz([1.0, 2.0, -1.0])])),
                ])]),
            ),
        ]);
        let data = byml::to_bytes(&shape, 7, false).unwrap();
        let name = format!("Phive/ShapeParam/{}.phive__ShapeParam.bgyml", actor(SHIPPED));
        let (new_name, out) = actor_entry(&name, &data, 0).unwrap().unwrap();
        assert_eq!(new_name, format!("Phive/ShapeParam/{}.phive__ShapeParam.bgyml", actor(PART)));
        let (root, _) = byml::from_bytes(&out).unwrap();
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-4, "{a} != {b}");
        let poly = &root.get("Polytope").and_then(Byml::as_array).unwrap()[0];
        close(f(poly.get("Vertices").and_then(Byml::as_array).unwrap()[0].get("Y")), 2.0 * SIZE);
        for calc in [root.get("AutoCalc").unwrap(), poly.get("AutoCalc").unwrap()] {
            close(f(calc.get("Center").and_then(|c| c.get("Y"))), SIZE);
            close(f(calc.get("Volume")), 2.0 * SIZE.powi(3));
            close(f(calc.get("Tensor").and_then(|c| c.get("X"))), 0.5 * SIZE.powi(2));
        }
        assert_eq!(poly.get("MaterialPresets").and_then(Byml::as_array).unwrap()[0], Byml::Str("Object_Iron".into()));
    }

    #[test]
    fn copy_keeps_the_knock_over_object_and_names_its_own_model() {
        let gparam = map(vec![
            ("ModelInfoRef", Byml::Str(format!("Work/Gyml/Component/ModelInfoGParam/{}.gear__ModelInfoGParam.gyml", actor(SHIPPED)))),
            ("ObjectRef", Byml::Str("Work/Gyml/Component/ObjectGParam/Obj_CrashFade2.game__ObjectGParam.gyml".into())),
        ]);
        let data = byml::to_bytes(&gparam, 7, false).unwrap();
        let (_, out) = actor_entry(&format!("Gyml/ActorGParam/{}.gear__ActorGParam.bgyml", actor(SHIPPED)), &data, 0).unwrap().unwrap();
        let (root, _) = byml::from_bytes(&out).unwrap();
        assert!(root.get("ModelInfoRef").and_then(Byml::as_str).unwrap().contains(&actor(PART)));
        assert!(root.get("ObjectRef").and_then(Byml::as_str).unwrap().contains("Obj_CrashFade2"));
        assert!(actor_entry("Gyml/ActorGParam/CmnObj_TableChair000_A_00.gear__ActorGParam.bgyml", &data, 0).unwrap().is_none());
    }

    #[test]
    fn render_heap_fits_the_model() {
        let info = map(vec![
            ("ActorRadius", Byml::F32(2.0)),
            ("ModelAABBMax", xyz([1.0, 2.0, 1.0])),
            ("ModelAABBMin", xyz([-1.0, 0.0, -1.0])),
            ("ModelCenter", xyz([0.0, 1.0, 0.0])),
            ("ModelRadius", Byml::F32(1.5)),
            ("RenderModelHeapSize", map(vec![("Default", Byml::I32(1000))])),
        ]);
        let data = byml::to_bytes(&info, 7, false).unwrap();
        let name = format!("Gyml/ActorInfoGParam/{}.game__ActorInfoGParam.bgyml", actor(SHIPPED));
        let (_, out) = actor_entry(&name, &data, 100_000).unwrap().unwrap();
        let (root, _) = byml::from_bytes(&out).unwrap();
        assert_eq!(root.get("RenderModelHeapSize").and_then(|h| h.get("Default")), Some(&Byml::I32(150_016)));
        assert!((f(root.get("ModelAABBMax").and_then(|v| v.get("Y"))) - 2.0 * SIZE).abs() < 1e-4);
        assert!((f(root.get("ActorRadius")) - 2.0 * SIZE).abs() < 1e-4);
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

    #[test]
    fn a_sign_stands_at_each_of_the_four_escalators() {
        let Some(dir) = crate::convert::wii_course_dir() else { return };
        let k = kmp::parse(&std::fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let escalators: Vec<[f64; 3]> = k.rows("GOBJ").iter().filter(|r| spot(r["id"][0] as u16).is_some()).map(|r| kmp::vec3(r, "pos")).collect();
        let signs = spots(&k);
        assert_eq!((escalators.len(), signs.len()), (4, 4));
        // Each beside its own escalator: the offsets reach about 2,000 units at the Wii's scale.
        for (e, (s, _)) in escalators.iter().zip(&signs) {
            assert!((s[0] - e[0]).hypot(s[2] - e[2]) < 3000.0, "sign at {s:.0?} far from escalator at {e:.0?}");
        }
        for (i, a) in signs.iter().enumerate() {
            assert!(signs[i + 1..].iter().all(|b| (a.0[0] - b.0[0]).hypot(a.0[2] - b.0[2]) > 500.0), "two signs at one spot");
        }
    }
}
