//! Builds a LayeredFS mod that adds one custom prop actor (a model with its textures) to a
//! course, registered in the 1.8.0 GymlArchive packs and RSDB the way GBA Peach Circuit
//! registers its track parts for 1.0.0. Its entries serve as the template.
//!
//! The `unpack`, `textures`, `model`, `kmp`, `scale` and `inspect` subcommands convert and
//! inspect a Mario Kart Wii course's files for it.

mod bfres_writer;
mod bntx_writer;
mod brres;
mod convert;
mod inspect;
mod kcl;
mod kmp;
mod le;
mod phive_writer;
mod resdic;
mod sarc;
mod wii_szs;

use glam::Vec3;
use mkwtrack::{
    byml::{self, Byml},
    catalog::Catalog,
    doc::Document,
    io::{compress, read_file},
    restbl::ResourceSizeTable,
    workspace::Workspace,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const TEMPLATE_PART: &str = "CTrkPart000";
const PACKS: [&str; 6] = [
    "actor_general_format",
    "actorinfo_general_format",
    "fmdbsummary_general_format",
    "modelinfo_general_format",
    "phive_general_format",
    "phwe_general_format",
];

struct Args {
    romfs: PathBuf,
    template: PathBuf,
    model: PathBuf,
    tex: PathBuf,
    part: String,
    course: String,
    at: Vec3,
    rotate: [f32; 3],
    out: PathBuf,
    place: bool,
    physics: bool,
    strip_race: bool,
    bphsh: Option<PathBuf>,
    kmp_path: Option<PathBuf>,
    vanilla_model: Option<String>,
    model_info_from: Option<String>,
}

fn parse_args() -> Result<Args> {
    let home = PathBuf::from(env::var("HOME")?);
    let mut a = Args {
        romfs: home.join("Games/MKW Dump/updates/917504/romfs"),
        template: home.join("Games/GBAPeachCircuit/romfs"),
        model: PathBuf::new(),
        tex: PathBuf::new(),
        part: "CMallPart000".into(),
        course: "Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs".into(),
        at: Vec3::ZERO,
        rotate: [0.0; 3],
        out: PathBuf::from("tmp/prop-actor/mods/CoconutProp"),
        place: true,
        physics: false,
        strip_race: false,
        bphsh: None,
        kmp_path: None,
        vanilla_model: None,
        model_info_from: None,
    };
    let mut it = env::args().skip(1);
    while let Some(flag) = it.next() {
        if flag == "--no-place" || flag == "--keep-physics" || flag == "--strip-race" {
            a.place &= flag != "--no-place";
            a.physics |= flag == "--keep-physics";
            a.strip_race |= flag == "--strip-race";
            continue;
        }
        let v = it.next().ok_or("missing option value")?;
        match flag.as_str() {
            "--romfs" => a.romfs = v.into(),
            "--template" => a.template = v.into(),
            "--model" => a.model = v.into(),
            "--tex" => a.tex = v.into(),
            "--part" => a.part = v,
            "--course" => a.course = v,
            "--at" => {
                let n: Vec<f32> = v.split(',').map(str::parse).collect::<std::result::Result<_, _>>()?;
                a.at = Vec3::from_slice(n.get(..3).ok_or("--at wants x,y,z")?);
            }
            "--yaw" => a.rotate[1] = v.parse::<f32>()?.to_radians(),
            "--rotate" => {
                let n: Vec<f32> = v.split(',').map(|s| s.parse::<f32>().map(f32::to_radians)).collect::<std::result::Result<_, _>>()?;
                a.rotate = n.get(..3).ok_or("--rotate wants rx,ry,rz (degrees)")?.try_into()?;
            }
            "--out" => a.out = v.into(),
            "--bphsh" => {
                a.bphsh = Some(v.into());
                a.physics = true;
            }
            "--kmp" => a.kmp_path = Some(v.into()),
            "--vanilla-model" => a.vanilla_model = Some(v),
            "--model-info-from" => a.model_info_from = Some(v),
            _ => return Err(format!("unknown option {flag}").into()),
        }
    }
    if a.model.as_os_str().is_empty() || a.tex.as_os_str().is_empty() {
        return Err("usage: prop-actor --model PART.bfres.zs --tex TEXDIR [--at x,y,z] [--yaw deg] [--part NAME] [--course REL] [--out MODDIR]".into());
    }
    Ok(a)
}

fn rename(b: &mut Byml, from: &str, to: &str) {
    match b {
        Byml::Str(s) => *s = s.replace(from, to),
        Byml::Array(v) => v.iter_mut().for_each(|x| rename(x, from, to)),
        Byml::Map(m) => {
            let old = std::mem::take(m);
            for (k, mut v) in old {
                rename(&mut v, from, to);
                m.insert(k.replace(from, to), v);
            }
        }
        _ => {}
    }
}

fn strings<'a>(b: &'a Byml, out: &mut Vec<&'a str>) {
    match b {
        Byml::Str(s) => out.push(s),
        Byml::Array(v) => v.iter().for_each(|x| strings(x, out)),
        Byml::Map(m) => m.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// Overwrite a vector field, keeping its shape: a map of X/Y/Z or an array.
fn set_vec(b: &mut Byml, key: &str, v: [f32; 3]) -> Result<()> {
    let field = b.get_mut(key).ok_or_else(|| format!("template has no {key}"))?;
    match field {
        Byml::Map(m) => {
            for (k, x) in ["X", "Y", "Z"].iter().zip(v) {
                m.insert((*k).into(), Byml::F32(x));
            }
        }
        Byml::Array(a) => *a = v.iter().map(|&x| Byml::F32(x)).collect(),
        _ => return Err(format!("{key} is neither a map nor an array").into()),
    }
    Ok(())
}

fn set_number(b: &mut Byml, key: &str, v: f64) -> Result<()> {
    let field = b.get_mut(key).ok_or_else(|| format!("template has no {key}"))?;
    *field = match field {
        Byml::F32(_) => Byml::F32(v as f32),
        Byml::F64(_) => Byml::F64(v),
        Byml::I32(_) => Byml::I32(v.round() as i32),
        Byml::U32(_) => Byml::U32(v.round() as u32),
        _ => return Err(format!("{key} is not a number").into()),
    };
    Ok(())
}

/// The romfs-relative file a `Work/...gyml` reference names inside the GymlArchive packs.
fn pack_entry(reference: &str) -> Option<String> {
    let rest = reference.strip_prefix("Work/")?;
    let rest = rest.strip_suffix(".gyml")?;
    Some(format!("{rest}.bgyml"))
}

fn find_file(dir: &Path, prefix: &str) -> Result<PathBuf> {
    let mut hits: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix)))
        .collect();
    hits.sort();
    hits.pop().ok_or_else(|| format!("no {prefix}* in {}", dir.display()).into())
}

fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap().to_string_lossy().into_owned()
}

struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
    parts: usize,
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("unpack") => return wii_szs::unpack(&args[1..]),
        Some("textures") => return convert::textures(&args[1..]),
        Some("model") => return convert::model(&args[1..]),
        Some("collision") => return convert::collision(&args[1..]),
        Some("kmp") => return convert::kmp_report(&args[1..]),
        Some("scale") => return convert::scale(&args[1..]),
        Some("inspect") => return inspect::inspect(&args[1..]),
        _ => {}
    }
    let a = parse_args()?;
    let actor = format!("CmnObj_{}_A_00", a.part);
    let template_actor = format!("CmnObj_{TEMPLATE_PART}_A_00");
    let mod_root = a.out.join("romfs");
    fs::create_dir_all(&mod_root)?;
    let mut sizes: BTreeMap<String, (usize, Option<PathBuf>)> = BTreeMap::new();

    // Model and textures.
    let model_rel = format!("Model/CmnObj_{0}.CmnObj_{0}_A.bfres.zs", a.part);
    let raw_model = fs::read(&a.model)?;
    let model_bytes = read_file(&a.model)?.len();
    let model = mkwtrack::bfres::load_model(&read_file(&a.model)?)?;
    let bounds = Bounds { min: model.min, max: model.max, parts: model.parts.len() };
    fs::create_dir_all(mod_root.join("Model"))?;
    fs::write(mod_root.join(&model_rel), &raw_model)?;
    sizes.insert(model_rel.clone(), (model_bytes, None));
    fs::create_dir_all(mod_root.join("Tex"))?;
    for e in fs::read_dir(&a.tex)? {
        let p = e?.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        if !name.ends_with(".bntx.zs") {
            continue;
        }
        let rel = format!("Tex/{name}");
        fs::copy(&p, mod_root.join(&rel))?;
        sizes.insert(rel, (read_file(&p)?.len(), None));
    }
    if a.physics {
        let shape = |part: &str| format!("Phive/Shape/Dcc/CmnObj_{part}_A.Nin_Ounce_NVN2.bphsh.zs");
        let rel = shape(&a.part);
        let src = a.bphsh.clone().unwrap_or_else(|| a.template.join(shape(TEMPLATE_PART)));
        fs::create_dir_all(mod_root.join("Phive/Shape/Dcc"))?;
        fs::copy(&src, mod_root.join(&rel))?;
        sizes.insert(rel.clone(), (read_file(&mod_root.join(&rel))?.len(), None));
    }
    let (min, max) = (Vec3::from(bounds.min), Vec3::from(bounds.max));
    let center = (min + max) / 2.0;
    let radius = (max - min).length() / 2.0;
    println!(
        "model {model_rel}: {} parts, min {min:?}, max {max:?}, radius {radius:.1}",
        bounds.parts
    );

    // GymlArchive entries.
    let gyml_dir = a.romfs.join("System/GymlArchive");
    let template_gyml = a.template.join("System/GymlArchive");
    let mut known: BTreeSet<String> = BTreeSet::new();
    let mut added_refs: Vec<String> = vec![];
    let mut packs_out = vec![];
    let packs = if a.physics { &PACKS[..] } else { &PACKS[..4] };
    for &pack in packs {
        let vanilla_path = find_file(&gyml_dir, &format!("{pack}.Product_"))?;
        let template_path = find_file(&template_gyml, &format!("{pack}.Product_"))?;
        let vanilla_raw = read_file(&vanilla_path)?;
        let mut files = mkwtrack::sarc::read(&vanilla_raw)?;
        let template_files = mkwtrack::sarc::read(&read_file(&template_path)?)?;
        let mut added = 0;
        for (name, data) in &template_files {
            if !name.contains(TEMPLATE_PART) {
                continue;
            }
            let (mut root, version) = byml::from_bytes(data)?;
            rename(&mut root, TEMPLATE_PART, &a.part);
            // Draw a shipped model instead, to test the registry apart from the model file.
            if let (Some(other), "modelinfo_general_format") = (&a.vanilla_model, pack) {
                let twin = name.replace(TEMPLATE_PART, other);
                let data = files.get(&twin).ok_or_else(|| format!("1.8.0 has no {twin}"))?;
                root = byml::from_bytes(data)?.0;
            }
            // Keep a shipped actor's model info, pointed at this part's model.
            if let (Some(other), "modelinfo_general_format") = (&a.model_info_from, pack) {
                let twin = name.replace(TEMPLATE_PART, other);
                let data = files.get(&twin).ok_or_else(|| format!("1.8.0 has no {twin}"))?;
                let fmdb = format!("Work/Model/CmnObj/CmnObj_{0}/output/CmnObj_{0}_A.fmdb", a.part);
                let mut info = byml::from_bytes(data)?.0;
                let first = info
                    .get_mut("ModelResource")
                    .and_then(Byml::as_array_mut)
                    .and_then(|r| r.first_mut())
                    .ok_or("model info has no ModelResource")?;
                first.insert("Fmdb", Byml::Str(fmdb));
                println!("model info from {other}: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(&info))?);
                root = info;
            }
            match pack {
                "actor_general_format" => {
                    if !a.physics {
                        if let Some(Byml::Map(c)) = root.get_mut("Components") {
                            c.remove("PhysicsRef");
                        }
                    }
                }
                "actorinfo_general_format" => {
                    set_vec(&mut root, "ModelAABBMin", bounds.min)?;
                    set_vec(&mut root, "ModelAABBMax", bounds.max)?;
                    set_vec(&mut root, "ModelCenter", center.into())?;
                    set_number(&mut root, "ModelRadius", radius as f64)?;
                    set_number(&mut root, "ActorRadius", radius as f64 + 10.0)?;
                    let reach = (4.0 * radius as f64).max(4000.0);
                    set_number(&mut root, "CalcDist", reach)?;
                    set_number(&mut root, "LoadDist", reach)?;
                    set_number(&mut root, "ModelSubMeshCount", bounds.parts as f64)?;
                    if let Some(heap) = root.get_mut("RenderModelHeapSize") {
                        // Scale the template's model heap upward for larger models, never below the template's floor.
                        let template_model = a.template.join(format!(
                            "Model/CmnObj_{TEMPLATE_PART}.CmnObj_{TEMPLATE_PART}_A.bfres.zs"
                        ));
                        let ratio = model_bytes as f64 / read_file(&template_model)?.len() as f64;
                        let old = heap.get("Default").and_then(Byml::as_f64).unwrap_or(0.0);
                        let bytes = (old * ratio * 1.5).max(old * 1.5).max(262_144.0);
                        set_number(heap, "Default", (bytes / 256.0).ceil() * 256.0)?;
                    }
                }
                "fmdbsummary_general_format" => {
                    set_vec(&mut root, "BoundingMin", bounds.min)?;
                    set_vec(&mut root, "BoundingMax", bounds.max)?;
                    set_vec(&mut root, "SphereBBCenter", center.into())?;
                    set_number(&mut root, "SphereBBRadius", radius as f64)?;
                    set_number(&mut root, "SubmeshNum", bounds.parts as f64)?;
                }
                _ => {}
            }
            let mut refs = vec![];
            strings(&root, &mut refs);
            added_refs.extend(refs.iter().filter(|s| s.starts_with("Work/Gyml") || s.starts_with("Work/Phive")).map(|s| s.to_string()));
            let new_name = name.replace(TEMPLATE_PART, &a.part);
            println!("{pack}: {new_name}");
            files.insert(new_name, byml::to_bytes(&root, version, false)?);
            added += 1;
        }
        if added == 0 {
            return Err(format!("template {pack} has no {TEMPLATE_PART} entry").into());
        }
        known.extend(files.keys().cloned());
        // Paths a shipped actor also names resolve outside the packs (BancGParam does).
        for (name, data) in &files {
            if name.contains("CmnObj_JumpFloor002") {
                let mut refs = vec![];
                let (root, _) = byml::from_bytes(data)?;
                strings(&root, &mut refs);
                known.extend(refs.iter().filter_map(|r| r.strip_prefix("Work/").map(|_| r.to_string())));
            }
        }
        let built = sarc::build(&files, sarc::alignment(&vanilla_raw));
        let rel = format!("System/GymlArchive/{}", vanilla_path.file_name().unwrap().to_string_lossy());
        sizes.insert(rel.clone(), (built.len(), Some(vanilla_path.clone())));
        packs_out.push((rel, built));
    }
    // References may also point into packs this tool leaves alone.
    for e in fs::read_dir(&gyml_dir)? {
        let p = e?.path();
        if packs.iter().any(|k| p.file_name().unwrap().to_string_lossy().starts_with(&format!("{k}."))) {
            continue;
        }
        if let Ok(files) = mkwtrack::sarc::read(&read_file(&p)?) {
            known.extend(files.into_keys());
        }
    }
    let missing: Vec<&String> = added_refs
        .iter()
        .filter(|r| !known.contains(*r) && pack_entry(r).is_some_and(|e| !known.contains(&e)))
        .collect();
    if !missing.is_empty() {
        return Err(format!("the new entries reference files 1.8.0 lacks: {missing:?}").into());
    }
    for (rel, built) in &packs_out {
        fs::create_dir_all(mod_root.join(rel).parent().unwrap())?;
        fs::write(mod_root.join(rel), compress(built)?)?;
    }

    // RSDB actor row.
    let rsdb_path = find_file(&a.romfs.join("RSDB"), "Actor.Product.")?;
    let (mut table, version) = byml::from_bytes(&read_file(&rsdb_path)?)?;
    let (template_table, _) =
        byml::from_bytes(&read_file(&find_file(&a.template.join("RSDB"), "Actor.Product.")?)?)?;
    let row_id = |r: &Byml| r.get("__RowId").and_then(Byml::as_str).unwrap_or("").to_string();
    let mut row = template_table
        .as_array()
        .ok_or("template RSDB Actor is not an array")?
        .iter()
        .find(|r| row_id(r).contains(&template_actor))
        .ok_or("template RSDB Actor has no row for the part")?
        .clone();
    rename(&mut row, TEMPLATE_PART, &a.part);
    let rows = table.as_array_mut().ok_or("RSDB Actor is not an array")?;
    let id = row_id(&row);
    rows.retain(|r| row_id(r) != id);
    let sorted = rows.windows(2).all(|w| row_id(&w[0]) <= row_id(&w[1]));
    if sorted {
        let at = rows.partition_point(|r| row_id(r) < id);
        rows.insert(at, row);
    } else {
        rows.push(row);
    }
    println!("RSDB Actor: {id} ({} rows, {})", rows.len(), if sorted { "sorted by __RowId" } else { "appended" });
    let rsdb_rel = rel_of(&a.romfs, &rsdb_path);
    let rsdb_bytes = byml::to_bytes(&table, version, false)?;
    sizes.insert(rsdb_rel.clone(), (rsdb_bytes.len(), Some(rsdb_path.clone())));
    fs::create_dir_all(mod_root.join("RSDB"))?;
    fs::write(mod_root.join(&rsdb_rel), compress(&rsdb_bytes)?)?;

    // Place the part in the course, from GBA Peach Circuit's placement entry.
    if a.place {
        place(&a, &actor, &template_actor)?;
    }
    write_sizes(&a, &mod_root, &sizes)?;
    println!("{}", a.out.display());
    Ok(())
}

fn place(a: &Args, actor: &str, template_actor: &str) -> Result<()> {
    let (resident, _) = byml::from_bytes(&read_file(
        &a.template.join("Banc/World_Game03/WorldResident.bcett.byml.zs"),
    )?)?;
    let mut placed = resident
        .array("Actors")
        .iter()
        .find(|x| x.str_or("Name", "") == template_actor)
        .ok_or("template WorldResident does not place the part")?
        .clone();
    rename(&mut placed, TEMPLATE_PART, &a.part);
    let mods_root = a.out.parent().ok_or("--out needs a parent folder")?.to_path_buf();
    let mod_name = a.out.file_name().ok_or("--out needs a name")?.to_string_lossy().into_owned();
    let workspace = Workspace { romfs: a.romfs.clone(), mods_root: mods_root.clone() };
    let catalog = Catalog::load(&a.romfs, &mods_root.join("../catalog-cache"), &|line| eprintln!("{line}"))?;
    let mut document = Document::new(workspace.load(&a.course, None)?);
    if a.strip_race {
        strip_and_relocate_race(a, &mut document, &catalog)?;
    }
    let hash = document
        .add_actor(&catalog, "CmnObj_ItemBox000_A_00", a.at, a.rotate[1])
        .ok_or("item box missing from catalog")?;
    let slot = document
        .actors_mut()
        .iter_mut()
        .find(|x| x.get("Hash").and_then(Byml::as_u64) == Some(hash))
        .ok_or("added actor not found")?;
    for key in ["Hash", "InstanceId"] {
        placed.insert(key, slot.get(key).cloned().ok_or("added actor lacks a field")?);
    }
    // Item boxes lift Translate.Y by BancTransOffset (+1.5 m); place this prop at the exact requested coordinates.
    placed.insert("Translate", Byml::floats(&a.at.to_array()));
    placed.insert("Rotate", Byml::floats(&a.rotate));
    // World files name each actor's area: take it from the nearest actor already there.
    // Race files have none. The template's SRTHash is for its own transform.
    placed.remove("AreaName");
    let near = document
        .actors()
        .iter()
        .filter(|x| x.get("AreaName").is_some())
        .min_by(|p, q| {
            let d = |x: &Byml| Vec3::from(byml::vec3(x.get("Translate"), [0.0; 3])).distance(a.at);
            d(p).total_cmp(&d(q))
        })
        .and_then(|x| x.get("AreaName").cloned());
    if let Some(area) = near {
        println!("AreaName {:?}", area.as_str());
        placed.insert("AreaName", area);
    }
    let slot = document
        .actors_mut()
        .iter_mut()
        .find(|x| x.get("Hash").and_then(Byml::as_u64) == Some(hash))
        .ok_or("added actor not found")?;
    match slot.get("SRTHash").cloned() {
        Some(h) => placed.insert("SRTHash", h),
        None => {
            placed.remove("SRTHash");
        }
    }
    *slot = placed;
    document.reindex();
    let saved = workspace.save(&document.file, &document.root, document.pad.as_ref(), &mod_name, &document.deleted, Some(&catalog));
    for line in saved.notes.iter().chain(&saved.warnings) {
        println!("save: {line}");
    }
    if !saved.ok {
        return Err(saved.errors.join(", ").into());
    }
    println!(
        "{} at {:?}, rotate ({:.3}, {:.3}, {:.3}) deg",
        actor,
        a.at,
        a.rotate[0].to_degrees(),
        a.rotate[1].to_degrees(),
        a.rotate[2].to_degrees()
    );
    Ok(())
}

/// Trace the primary closed enemy loop (`ENPH` -> `ENPT`) in a Wii KMP and resample it uniformly
/// by arc length into `count` positions starting at the point closest to `start`.
fn resample_loop(pts: &[[f32; 3]], count: usize, start: Vec3) -> Vec<[f32; 3]> {
    if pts.is_empty() || count == 0 {
        return vec![];
    }
    let best = pts
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| Vec3::from(**a).distance_squared(start).total_cmp(&Vec3::from(**b).distance_squared(start)))
        .map_or(0, |(i, _)| i);
    let mut ordered: Vec<Vec3> = pts[best..].iter().chain(&pts[..best]).map(|&p| Vec3::from(p)).collect();
    let mut cum = vec![0.0f32; ordered.len() + 1];
    for i in 0..ordered.len() {
        let next = ordered[(i + 1) % ordered.len()];
        cum[i + 1] = cum[i] + ordered[i].distance(next);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if total <= 1e-4 {
        return vec![ordered[0].to_array(); count];
    }
    ordered.push(ordered[0]);
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let d = total * (k as f32) / (count as f32);
        let idx = cum.partition_point(|&c| c <= d).saturating_sub(1).min(ordered.len() - 2);
        let seg = (cum[idx + 1] - cum[idx]).max(1e-6);
        let t = ((d - cum[idx]) / seg).clamp(0.0, 1.0);
        out.push(ordered[idx].lerp(ordered[idx + 1], t).to_array());
    }
    out
}

fn strip_and_relocate_race(a: &Args, document: &mut Document, catalog: &Catalog) -> Result<()> {
    let yaw = a.rotate[1];
    let (cy, sy) = (yaw.cos(), yaw.sin());
    let rot_y = |x: f32, z: f32| (cy * x + sy * z, -sy * x + cy * z);

    // 1. Strip all non-StartPosition actors from the donor race file.
    let before = document.actors().len();
    document.actors_mut().retain(|x| x.str_or("Name", "") == "StartPosition");
    let stripped = before - document.actors().len();

    // 2. Relocate the 25 StartPosition actors into a flat grid behind `a.at` facing `-Z` (+ yaw).
    let mut max_x = f32::NEG_INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    for sp in document.actors() {
        let t = byml::vec3(sp.get("Translate"), [0.0; 3]);
        max_x = max_x.max(t[0]);
        min_z = min_z.min(t[2]);
        max_z = max_z.max(t[2]);
    }
    let mid_z = (min_z + max_z) * 0.5;
    let target_yaw = std::f32::consts::PI + yaw;
    for sp in document.actors_mut() {
        let t = byml::vec3(sp.get("Translate"), [0.0; 3]);
        let fwd = t[0] - max_x; // <= 0 behind front row
        let lat = t[2] - mid_z; // centered laterally
        let (rx, rz) = rot_y(-lat, -fwd + 10.0);
        sp.insert("Translate", Byml::floats(&[a.at.x + rx, a.at.y + 0.05, a.at.z + rz]));
        sp.insert("Rotate", Byml::floats(&[0.0, target_yaw, 0.0]));
        sp.remove("SRTHash");
    }

    // 3. Parse KMP once (if supplied) for the enemy loop and item boxes.
    let mut kmp_loop: Vec<[f32; 3]> = vec![];
    let mut item_boxes: Vec<Vec3> = vec![];
    if let Some(kp) = &a.kmp_path {
        let parsed = kmp::parse(&fs::read(kp)?)?;
        let origin = parsed.start().ok_or("KMP has no KTPT start point")?;
        let to_world = |p: [f64; 3]| -> [f32; 3] {
            let x = ((p[0] - origin[0]) * convert::SCALE[0]) as f32;
            let y = ((p[1] - origin[1]) * convert::SCALE[1]) as f32;
            let z = ((p[2] - origin[2]) * convert::SCALE[2]) as f32;
            let (rx, rz) = rot_y(x, z);
            [a.at.x + rx, a.at.y + y, a.at.z + rz]
        };
        let enpt = parsed.rows("ENPT");
        let enph = parsed.rows("ENPH");
        if !enpt.is_empty() && !enph.is_empty() {
            let mut visited = BTreeSet::new();
            let mut group = 0usize;
            while group < enph.len() && visited.insert(group) {
                let start = enph[group]["start"][0] as usize;
                let len = enph[group]["length"][0] as usize;
                for i in start..(start + len).min(enpt.len()) {
                    kmp_loop.push(to_world(kmp::vec3(&enpt[i], "pos")));
                }
                let next = enph[group]["next"].iter().map(|&v| v as usize).find(|&n| n < enph.len() && n != 255);
                match next {
                    Some(n) => group = n,
                    None => break,
                }
            }
        }
        // Standard MKWii item box GOBJ id is 101 (0x0065).
        for row in parsed.rows("GOBJ") {
            if row["id"][0] as u16 == 101 {
                let p = to_world(kmp::vec3(row, "pos"));
                item_boxes.push(Vec3::new(p[0], p[1] + 0.6, p[2]));
            }
        }
    }

    // 4. Keep only the primary LapPathGraph and primary RoutePathGraph; clean PathAdditionalData.
    let mut kept_lap = false;
    let mut kept_route = false;
    let mut kept_rails = vec![];
    let mut dropped_hashes = vec![];
    for r in document.root.array("Rails") {
        let name = r.str_or("Name", "");
        let keep = match name {
            "LapPathGraph" if !kept_lap => {
                kept_lap = true;
                true
            }
            "RoutePathGraph" if !kept_route => {
                kept_route = true;
                true
            }
            _ => false,
        };
        if keep {
            kept_rails.push(r.clone());
        } else {
            for p in r.array("Points") {
                if let Some(h) = p.u64_of("Hash") {
                    dropped_hashes.push(h);
                }
            }
        }
    }
    for h in dropped_hashes {
        document.deleted.insert(h);
    }

    let kept_hashes: BTreeSet<u64> = kept_rails
        .iter()
        .flat_map(|r| r.array("Points").iter().filter_map(|p| p.u64_of("Hash")))
        .collect();

    for r in &mut kept_rails {
        let is_lap = r.str_or("Name", "") == "LapPathGraph";
        let pts = r.array_mut("Points");
        let n = pts.len();
        let sampled = if !kmp_loop.is_empty() {
            resample_loop(&kmp_loop, n, a.at)
        } else {
            // Rigid fallback if no KMP was passed.
            pts.iter()
                .map(|p| {
                    let t = byml::vec3(p.get("Translation"), [0.0; 3]);
                    let (rx, rz) = rot_y(-(t[2] - mid_z), -(t[0] - max_x));
                    [a.at.x + rx, a.at.y + (t[1] - 330.0), a.at.z + rz]
                })
                .collect()
        };
        let first_hash = pts.first().and_then(|p| p.u64_of("Hash"));
        for (i, p) in pts.iter_mut().enumerate() {
            let cur = sampled[i];
            let next = sampled[(i + 1) % n];
            let dir_yaw = (next[0] - cur[0]).atan2(next[2] - cur[2]);
            p.insert("Translation", Byml::floats(&cur));
            p.insert("Rotate", Byml::floats(&[0.0, dir_yaw, 0.0]));
            if is_lap {
                p.insert("RectSize", Byml::floats(&[120.0, 100.0]));
                p.insert("RectOffset", Byml::floats(&[0.0, 0.0]));
            }
            let is_last = i + 1 == n;
            if let Some(Byml::Array(links)) = p.get_mut("Links") {
                let template_link = links.first().cloned();
                links.retain(|l| l.u64_of("Dst").is_some_and(|d| kept_hashes.contains(&d)));
                // Ensure the last point closes the loop back to point 0 (e.g. RoutePathGraph after dropping branches).
                if is_last && links.is_empty() {
                    if let (Some(mut link), Some(dst)) = (template_link, first_hash) {
                        link.insert("Dst", Byml::U64(dst));
                        links.push(link);
                    }
                }
            }
        }
    }
    document.root.insert("Rails", Byml::Array(kept_rails));

    // 5. Place Coconut Mall's KMP item boxes.
    let mut placed_boxes = 0usize;
    for pos in item_boxes {
        if let Some(h) = document.add_actor(catalog, "CmnObj_ItemBox000_A_00", pos, 0.0) {
            if let Some(slot) = document.actors_mut().iter_mut().find(|x| x.u64_of("Hash") == Some(h)) {
                slot.insert("Translate", Byml::floats(&pos.to_array()));
                placed_boxes += 1;
            }
        }
    }

    // 6. Reset course AABB around the sky course so it no longer wraps Moo Moo Meadows.
    if let Some(aabb) = document.root.get_mut("AABB") {
        aabb.insert("Min", Byml::floats(&[a.at.x - 600.0, a.at.y - 100.0, a.at.z - 1300.0]));
        aabb.insert("Max", Byml::floats(&[a.at.x + 800.0, a.at.y + 300.0, a.at.z + 300.0]));
    }

    println!(
        "strip-race: removed {stripped} donor actors, relocated {} StartPositions, placed {placed_boxes} KMP item boxes, {} KMP loop pts",
        document.actors().iter().filter(|x| x.str_or("Name", "") == "StartPosition").count(),
        kmp_loop.len(),
    );
    Ok(())
}

fn write_sizes(a: &Args, mod_root: &Path, sizes: &BTreeMap<String, (usize, Option<PathBuf>)>) -> Result<()> {
    // Size table: new files get GBA Peach Circuit's margin, grown files keep vanilla's.
    let table_path = find_file(&a.romfs.join("System/Resource"), "ResourceSizeTable.")?;
    let table_rel = rel_of(&a.romfs, &table_path);
    let mod_table = mod_root.join(&table_rel);
    let source = if mod_table.is_file() { mod_table.clone() } else { table_path.clone() };
    let mut rst = ResourceSizeTable::parse(&read_file(&source)?)?;
    let vanilla_rst = ResourceSizeTable::parse(&read_file(&table_path)?)?;
    for (rel, (bytes, vanilla)) in sizes {
        let entry = match vanilla {
            Some(p) => {
                let old = vanilla_rst.get(rel).ok_or_else(|| format!("vanilla size table lacks {rel}"))? as usize;
                old + bytes.saturating_sub(read_file(p)?.len()) + 4096
            }
            None => bytes * 5 / 4 + 16416,
        };
        rst.set(rel, (entry.div_ceil(32) * 32) as u32);
    }
    fs::create_dir_all(mod_table.parent().unwrap())?;
    fs::write(&mod_table, compress(&rst.to_bytes())?)?;
    println!("size table: {} entries set", sizes.len());
    Ok(())
}
