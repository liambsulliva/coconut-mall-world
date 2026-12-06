//! Builds a LayeredFS mod that adds one custom prop actor (a model with its textures) to a
//! course, registered in the 1.8.0 GymlArchive packs and RSDB the way GBA Peach Circuit
//! registers its track parts for 1.0.0. Its entries serve as the template.
//!
//! The `unpack`, `textures`, `model`, `kmp`, `scale` and `inspect` subcommands convert and
//! inspect a Mario Kart Wii course's files for it.

mod astc;
mod bars;
mod bc;
mod bfres_writer;
mod bntx_writer;
mod brres;
mod bwav;
mod convert;
mod dsp;
mod inspect;
mod kcl;
mod kmp;
mod le;
mod mals;
mod minimap;
mod offtrack;
mod phive_writer;
mod resdic;
mod sarc;
mod sign;
mod stage_ui;
mod upscale;
mod wbfs;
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

/// The narrowest gate on a lap side rail, in metres.
const LAP_SIDE_RAIL_MIN_WIDTH: f32 = 60.0;

/// How far a dash panel sits above the Wii pad under it, in metres: far enough that the two don't
/// fight for depth seen from afar.
const DASH_PANEL_LIFT: f32 = 0.06;

/// How far the scrolling materials' UV0 moves each frame along V, in texture repeats: one tread
/// on the escalators, and the Wii textures that scroll at about that speed.
const TREAD_SCROLL_PER_FRAME: f32 = convert::UV_SCROLL_PER_FRAME as f32;

/// Scroll UV0 of the materials whose `drive_texcoord0_srt` is 7 (the escalator treads and the
/// Wii's opaque scrolling textures, all copied from one shipped scrolling material) with a
/// ShapeUVAnim extension. Other materials keep still UVs.
fn add_tread_scroll(root: &mut Byml) {
    let map = |pairs: Vec<(&str, Byml)>| Byml::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
    let ext = map(vec![
        ("$type", Byml::Str("game__GameModelInfoExtensionShapeUVAnimGParam".into())),
        // As the shipped DK elevator: `Amplitude` is the speed and `Translate` the direction.
        ("FrameAnim", map(vec![("Amplitude", Byml::F32(TREAD_SCROLL_PER_FRAME))])),
        ("Translate", map(vec![("X", Byml::F32(0.0)), ("Y", Byml::F32(1.0))])),
    ]);
    if root.get("GameModelInfo").is_none() {
        root.insert("GameModelInfo", map(vec![("$type", Byml::Str("game__GameModelInfoGParam".into()))]));
    }
    let Some(game) = root.get_mut("GameModelInfo") else { return };
    match game.get_mut("ModelInfoExtension").and_then(Byml::as_array_mut) {
        Some(list) => list.push(ext),
        None => game.insert("ModelInfoExtension", Byml::Array(vec![ext])),
    }
}
/// Make the model cast and take the live sun shadow, as the shipped trees and palms do: those are
/// `ImmovableDynamic` with no bake. The template part is `RemovableStatic`, which the game shades
/// from a bake, and names the bake of another object (`ProvisionalPartsCentral000`), so the course
/// and its props drew almost no shadow.
fn cast_live_shadows(root: &mut Byml) {
    root.insert("ModelExistenceDefinition", Byml::Str("ImmovableDynamic".into()));
    if let Byml::Map(m) = root {
        m.remove("BakeLightInfo");
        m.remove("SingleActorBakeInfo");
    }
}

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
    wii_brres: Option<PathBuf>,
    bgm_normal: Option<PathBuf>,
    bgm_fast: Option<PathBuf>,
    vanilla_model: Option<String>,
    model_info_from: Option<String>,
    /// Hour of day the race runs at, from 0 to 24.
    race_time: f32,
    /// Map diorama art and its shadow, popup photo and course name for the menus (`stage_ui`).
    diorama: Option<PathBuf>,
    diorama_shadow: Option<PathBuf>,
    popup: Option<PathBuf>,
    course_name: Option<String>,
}

impl Args {
    fn defaults() -> Result<Args> {
        let home = PathBuf::from(env::var("HOME")?);
        Ok(Args {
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
            wii_brres: None,
            bgm_normal: None,
            bgm_fast: None,
            vanilla_model: None,
            model_info_from: None,
            race_time: 12.0,
            diorama: None,
            diorama_shadow: None,
            popup: None,
            course_name: None,
        })
    }
}

fn parse_args() -> Result<Args> {
    let mut a = Args::defaults()?;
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
            "--wii-brres" => a.wii_brres = Some(v.into()),
            "--bgm-normal" => a.bgm_normal = Some(v.into()),
            "--bgm-fast" => a.bgm_fast = Some(v.into()),
            "--vanilla-model" => a.vanilla_model = Some(v),
            "--model-info-from" => a.model_info_from = Some(v),
            "--race-time" => a.race_time = v.parse()?,
            "--diorama" => a.diorama = Some(v.into()),
            "--diorama-shadow" => a.diorama_shadow = Some(v.into()),
            "--popup" => a.popup = Some(v.into()),
            "--course-name" => a.course_name = Some(v),
            _ => return Err(format!("unknown option {flag}").into()),
        }
    }
    if a.model.as_os_str().is_empty() || a.tex.as_os_str().is_empty() {
        return Err("usage: prop-actor --model PART.bfres.zs --tex TEXDIR [--at x,y,z] [--yaw deg] [--part NAME] [--course REL] [--out MODDIR]".into());
    }
    if a.diorama.is_some() != a.diorama_shadow.is_some() {
        return Err("--diorama and --diorama-shadow go together".into());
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
        Some("bwav") => {
            let [src, dst] = &args[1..] else {
                return Err("usage: prop-actor bwav IN.brstm OUT.bwav".into());
            };
            let out = bwav::brstm_to_bwav(&fs::read(src)?)?;
            if let Some(p) = Path::new(dst).parent() {
                fs::create_dir_all(p)?;
            }
            fs::write(dst, &out)?;
            println!("wrote {dst}: {} bytes", out.len());
            return Ok(());
        }
        Some("wbfs-extract") => {
            let [wbfs_path, filter, out_dir] = &args[1..] else {
                return Err("usage: MKW_WII_COMMON_KEY=<32hex> prop-actor wbfs-extract DISC.wbfs SUBSTR OUT_DIR".into());
            };
            let key_hex = env::var("MKW_WII_COMMON_KEY")
                .map_err(|_| "set MKW_WII_COMMON_KEY (32 hex chars) to decrypt Wii DATA partition")?;
            let key = wbfs::parse_hex_key(&key_hex)?;
            let mut disc = wbfs::WbfsDisc::open(Path::new(wbfs_path), &key)?;
            let files = disc.list_files()?;
            fs::create_dir_all(out_dir)?;
            let flt = filter.to_lowercase();
            let mut count = 0usize;
            for f in &files {
                if f.path.to_lowercase().contains(&flt) {
                    let data = disc.read_file(f)?;
                    let base = Path::new(&f.path).file_name().unwrap().to_string_lossy();
                    let dst = Path::new(out_dir).join(base.as_ref());
                    fs::write(&dst, &data)?;
                    println!("extracted {} ({} bytes) -> {}", f.path, data.len(), dst.display());
                    count += 1;
                }
            }
            println!("matched {count} of {} files", files.len());
            return Ok(());
        }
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
    // The escalator signs' model, which `model` writes beside the course's when there are any.
    let sign_model = match a.model.with_file_name(sign::model_file()) {
        src if src.is_file() => {
            let rel = format!("Model/{}", sign::model_file());
            let bytes = read_file(&src)?.len();
            fs::copy(&src, mod_root.join(&rel))?;
            sizes.insert(rel.clone(), (bytes, None));
            println!("sign model {rel}: {bytes} bytes");
            Some(bytes)
        }
        _ => None,
    };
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
                "modelinfo_general_format" => {
                    cast_live_shadows(&mut root);
                    add_tread_scroll(&mut root);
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
        // The escalator sign: a copy of each of the shipped road-works sign's entries.
        if let Some(model_bytes) = sign_model {
            let copies: Vec<(String, Vec<u8>)> =
                files.iter().filter_map(|(name, data)| sign::actor_entry(name, data, model_bytes).transpose()).collect::<Result<_>>()?;
            if copies.is_empty() {
                return Err(format!("1.8.0 {pack} has no {} entry", sign::actor(sign::SHIPPED)).into());
            }
            for (name, data) in copies {
                let mut refs = vec![];
                let (root, _) = byml::from_bytes(&data)?;
                strings(&root, &mut refs);
                added_refs.extend(refs.iter().filter(|s| s.starts_with("Work/Gyml") || s.starts_with("Work/Phive")).map(|s| s.to_string()));
                println!("{pack}: {name}");
                files.insert(name, data);
            }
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
    let mut new_rows = vec![row];
    if sign_model.is_some() {
        new_rows.push(sign::rsdb_row(rows).ok_or("1.8.0 RSDB Actor has no row for the road-works sign")?);
    }
    let sorted = rows.windows(2).all(|w| row_id(&w[0]) <= row_id(&w[1]));
    for row in new_rows {
        let id = row_id(&row);
        rows.retain(|r| row_id(r) != id);
        if sorted {
            let at = rows.partition_point(|r| row_id(r) < id);
            rows.insert(at, row);
        } else {
            rows.push(row);
        }
        println!("RSDB Actor: {id} ({} rows, {})", rows.len(), if sorted { "sorted by __RowId" } else { "appended" });
    }
    let rsdb_rel = rel_of(&a.romfs, &rsdb_path);
    let rsdb_bytes = byml::to_bytes(&table, version, false)?;
    sizes.insert(rsdb_rel.clone(), (rsdb_bytes.len(), Some(rsdb_path.clone())));
    fs::create_dir_all(mod_root.join("RSDB"))?;
    fs::write(mod_root.join(&rsdb_rel), compress(&rsdb_bytes)?)?;

    // Place the part in the course, from GBA Peach Circuit's placement entry.
    if a.place {
        place(&a, &actor, &template_actor)?;
    }
    if a.strip_race {
        patch_general_format(&a, &mod_root, &mut sizes)?;
    }
    install_bgm(&a, &mod_root, &mut sizes)?;
    install_stage_ui(&a, &mod_root, &mut sizes)?;
    write_sizes(&a, &mod_root, &sizes)?;
    println!("{}", a.out.display());
    Ok(())
}

/// The course's map diorama, popup photo and name in place of the replaced course's, from the
/// `--diorama`, `--diorama-shadow`, `--popup` and `--course-name` options.
fn install_stage_ui(a: &Args, mod_root: &Path, sizes: &mut BTreeMap<String, (usize, Option<PathBuf>)>) -> Result<()> {
    let race = mkwtrack::banc::course_base(&a.course);
    let stage = stage_ui::stage_of(&race);
    let mut images = vec![];
    if let (Some(art), Some(shadow)) = (&a.diorama, &a.diorama_shadow) {
        images.extend(stage_ui::dioramas(&stage_ui::load_png(art)?, &stage_ui::load_png(shadow)?)?);
    }
    if let Some(photo) = &a.popup {
        images.extend(stage_ui::popups(&a.romfs, &stage, &stage_ui::load_png(photo)?)?);
    }
    if !images.is_empty() {
        stage_ui::write_layouts(&a.romfs, mod_root, &stage, &images, sizes)?;
    }
    if let Some(name) = &a.course_name {
        stage_ui::write_names(&a.romfs, mod_root, &race, &stage, name, sizes)?;
    }
    Ok(())
}

/// Replace the course's BGM streams. The game streams BGM at 48 kHz, normalizes it by the
/// loudness its `M_Bgm.bars` metadata records, and starts each stream from a prefetch copy held
/// in that archive, so each stream is resampled, matched to the vanilla stream's loudness and
/// patched into the archive with its own prefetch and rescaled music info. `Bridge`, a short
/// transition from the intro into the main loop, becomes silence of the same length.
fn install_bgm(a: &Args, mod_root: &Path, sizes: &mut BTreeMap<String, (usize, Option<PathBuf>)>) -> Result<()> {
    if a.bgm_normal.is_none() && a.bgm_fast.is_none() {
        return Ok(());
    }
    let stage = mkwtrack::banc::course_base(&a.course);
    let stage = stage.strip_prefix("Race_").unwrap_or(&stage);
    let stage = stage.split('_').next().unwrap_or(stage);
    fs::create_dir_all(mod_root.join("Sound/Resource/Stream"))?;
    let bars_rel = "Sound/Resource/M_Bgm.bars.zs";
    let bars_path = a.romfs.join(bars_rel);
    let mut bars = read_file(&bars_path)?;

    let read = |src: &Path| -> Result<bwav::Stream> {
        let raw = fs::read(src)?;
        let s = if src.extension().is_some_and(|e| e == "bwav") { bwav::read_bwav(&raw)? } else { bwav::read_brstm(&raw)? };
        Ok(s.convert(48000))
    };
    let install = |s: &bwav::Stream, name: &str, bars: &mut Vec<u8>| -> Result<()> {
        let rel = format!("Sound/Resource/Stream/{name}.bwav");
        let vanilla = bwav::read_bwav(&fs::read(a.romfs.join(&rel))?)?;
        let (want, have) = (vanilla.loudness(), s.loudness());
        let gained = s.gained(want - have);
        let data = bwav::build(&gained);
        let back = bwav::read_bwav(&data)?;
        let (mut sig, mut noise) = (0f64, 0f64);
        for (a, b) in gained.channels.iter().zip(&back.channels) {
            for (x, y) in a.iter().zip(b) {
                sig += (*x as f64).powi(2);
                noise += (*x as f64 - *y as f64).powi(2);
            }
        }
        let prefetch_samples = le::u32_at(bars::prefetch_of(bars, name)?, 0x10 + 0x0C) as usize;
        bars::patch_stream(bars, name, s.samples() as u32, s.loop_start.map(|l| l as u32), &bwav::prefetch(&data, prefetch_samples))?;
        fs::write(mod_root.join(&rel), &data)?;
        println!("bgm {rel}: {} bytes, {have:.1} -> {want:.1} LUFS, {:.1} dB SNR", data.len(), 10.0 * (sig / noise.max(1.0)).log10());
        Ok(())
    };
    if let Some(normal) = &a.bgm_normal {
        let s = read(normal)?;
        for suffix in ["", "_Pre", "_Pre_Short"] {
            install(&s, &format!("BGM_Stage_{stage}{suffix}"), &mut bars)?;
        }
        let name = format!("BGM_Stage_{stage}_Bridge");
        let rel = format!("Sound/Resource/Stream/{name}.bwav");
        fs::write(mod_root.join(&rel), bwav::silence(&fs::read(a.romfs.join(&rel))?))?;
        let quiet = bwav::silence(bars::prefetch_of(&bars, &name)?);
        bars::replace_prefetch(&mut bars, &name, &quiet)?;
        println!("bgm {rel}: silent");
    }
    if let Some(fast) = &a.bgm_fast {
        install(&read(fast)?, &format!("BGM_Stage_{stage}_Fast"), &mut bars)?;
    }
    fs::write(mod_root.join(bars_rel), compress(&bars)?)?;
    sizes.insert(bars_rel.to_string(), (bars.len(), Some(bars_path)));
    Ok(())
}

fn patch_general_format(a: &Args, mod_root: &Path, sizes: &mut BTreeMap<String, (usize, Option<PathBuf>)>) -> Result<()> {
    let course_base = mkwtrack::banc::course_base(&a.course);
    let mut cam = None;
    if let Some(kmp_p) = &a.kmp_path {
        let tex_name = format!("MiniMap_{course_base}");
        let (bntx, built_cam) = minimap::build(kmp_p, &tex_name, a.at.to_array(), a.rotate[1])?;
        let rel = format!("Layout/{tex_name}.Nin_Ounce_NVN2.bntx.zs");
        fs::create_dir_all(mod_root.join("Layout"))?;
        fs::write(mod_root.join(&rel), compress(&bntx)?)?;
        let vanilla = a.romfs.join(&rel);
        sizes.insert(rel.clone(), (bntx.len(), vanilla.is_file().then_some(vanilla)));
        println!(
            "minimap {rel}: {}x{}, center=({:.1}, {:.1}), cam_size_x={:.1}",
            built_cam.tex_w, built_cam.tex_h, built_cam.center_x, built_cam.center_z, built_cam.cam_size_x
        );
        cam = Some(built_cam);
    }

    let gyml_dir = a.romfs.join("System/GymlArchive");
    let vanilla_path = find_file(&gyml_dir, "general_format.Product_")?;
    let vanilla_raw = read_file(&vanilla_path)?;
    let mut files = mkwtrack::sarc::read(&vanilla_raw)?;

    // Lock midday sun and disable rain / dynamic weather on the relocated course.
    let cg_key = format!("Gyml/CourseGParam/{course_base}.game__CourseGParam.bgyml");
    if let Some(data) = files.get(&cg_key) {
        let (mut root, ver) = byml::from_bytes(data)?;
        root.insert("DefaultRaceTime", Byml::F32(a.race_time));
        root.insert("DefaultTimeAttackTime", Byml::F32(a.race_time));
        root.insert("ForceUseTime", Byml::Bool(true));
        // Hold that hour for the whole race; with day-time change on, the light drifts between laps.
        root.insert("IsEnableDayTimeChange", Byml::Bool(false));
        root.insert("DayTimeChangeRange", Byml::I32(0));
        root.insert("IsForbidEnvirionmentalEffect", Byml::Bool(true));
        files.insert(cg_key.clone(), byml::to_bytes(&root, ver, false)?);
        println!("general_format: patched {cg_key} (hour {}, no weather)", a.race_time);
    }

    // Midday sky highlights clip on the open atrium and parking lot, so let the noon auto exposure
    // start correcting overexposure sooner (vanilla corrects once 15% of the frame is blown out).
    let ae_key = "Gyml/WorldEnvParamAutoExposureContextGParam/Noon_Reality.game__WorldEnvParamAutoExposureContextGParam.bgyml";
    if let Some(data) = files.get(ae_key) {
        let (mut root, ver) = byml::from_bytes(data)?;
        root.insert("OverExposureThreshold", Byml::F32(0.10));
        files.insert(ae_key.to_string(), byml::to_bytes(&root, ver, false)?);
        println!("general_format: patched {ae_key} (overexposure threshold 0.10)");
    }

    // Point PreloadCourseGParam at our relocated sky coordinates.
    let pre_key = format!("Gyml/PreloadCourseGParam/{course_base}.game__PreloadCourseGParam.bgyml");
    if let Some(data) = files.get(&pre_key) {
        let (mut root, ver) = byml::from_bytes(data)?;
        set_vec(&mut root, "Position", a.at.to_array())?;
        files.insert(pre_key.clone(), byml::to_bytes(&root, ver, false)?);
    }

    // Update MiniMapCourseGParam camera to match the rasterized Coconut Mall minimap.
    if let Some(cam) = cam {
        let mm_key = format!("Gyml/MiniMapCourseGParam/MiniMap_{course_base}.game__MiniMapCourseGParam.bgyml");
        if let Some(data) = files.get(&mm_key) {
            let (mut root, ver) = byml::from_bytes(data)?;
            // MooMooFarm_00's WorldTransformParentFile origin sits at (0, 310, -1235).
            let stage_origin = if course_base.contains("MooMooFarm") { [0.0f32, 310.0, -1235.0] } else { [0.0; 3] };
            set_vec(&mut root, "CamPos", [cam.center_x - stage_origin[0], 5000.0, cam.center_z - stage_origin[2]])?;
            set_vec(&mut root, "CamRot", [-90.0, 0.0, 0.0])?;
            set_number(&mut root, "CamSizeX", cam.cam_size_x as f64)?;
            root.insert("PaneRot", Byml::F32(0.0));
            root.insert("PaneScale", Byml::F32(0.65));
            let mut tex_sz = BTreeMap::new();
            tex_sz.insert("X".to_string(), Byml::I32(cam.tex_w));
            tex_sz.insert("Y".to_string(), Byml::I32(cam.tex_h));
            root.insert("TexSize", Byml::Map(tex_sz));
            files.insert(mm_key.clone(), byml::to_bytes(&root, ver, false)?);
            println!("general_format: patched {mm_key}");
        }
    }

    let built = sarc::build(&files, sarc::alignment(&vanilla_raw));
    let rel = format!("System/GymlArchive/{}", vanilla_path.file_name().unwrap().to_string_lossy());
    fs::create_dir_all(mod_root.join(&rel).parent().unwrap())?;
    fs::write(mod_root.join(&rel), compress(&built)?)?;
    sizes.insert(rel, (built.len(), Some(vanilla_path)));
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

    // 3. Parse KMP once (if supplied) for enemy route, full-width CKPT lap loop, item boxes, fountains and cars.
    let mut kmp_enpt_loop: Vec<[f32; 3]> = vec![];
    let mut kmp_ckpt_loop: Vec<[f32; 3]> = vec![];
    // Every CKPT as a lap gate: position, gate width in metres, the gates it leads to, and the
    // checkpoint line from its left end to its right end in world X and Z.
    let mut lap_gates: Vec<([f32; 3], f32, Vec<usize>, [f32; 2])> = vec![];
    // CKPH groups: first CKPT, length, and the groups that follow.
    let mut lap_groups: Vec<(usize, usize, Vec<usize>)> = vec![];
    let mut item_boxes: Vec<Vec3> = vec![];
    let mut fountains: Vec<Vec3> = vec![];
    // Escalator signs, each with its turn around Y, when `model` wrote their model.
    let mut signs: Vec<(Vec3, f32)> = vec![];
    let has_signs = a.model.with_file_name(sign::model_file()).is_file();
    let mut parking_cars: Vec<(Vec3, f32, Option<Vec<Vec3>>)> = vec![];
    let mut kmp_origin = [0.0f64; 3];
    if let Some(kp) = &a.kmp_path {
        let kmp_bytes = fs::read(kp)?;
        let parsed = kmp::parse(&kmp_bytes)?;
        let potis = kmp::parse_poti(&kmp_bytes)?;
        let origin = parsed.start().ok_or("KMP has no KTPT start point")?;
        kmp_origin = origin;
        let to_world = |p: [f64; 3]| -> [f32; 3] {
            let x = ((p[0] - origin[0]) * convert::SCALE[0]) as f32;
            let y = ((p[1] - origin[1]) * convert::SCALE[1]) as f32;
            let z = ((p[2] - origin[2]) * convert::SCALE[2]) as f32;
            let (rx, rz) = rot_y(x, z);
            [a.at.x + rx, a.at.y + y, a.at.z + rz]
        };
        if has_signs {
            signs = sign::spots(&parsed).into_iter().map(|(p, turn)| (Vec3::from(to_world(p)), turn as f32 + yaw)).collect();
        }
        let enpt = parsed.rows("ENPT");
        let enph = parsed.rows("ENPH");
        let all_enpt_world: Vec<[f32; 3]> = enpt.iter().map(|r| to_world(kmp::vec3(r, "pos"))).collect();
        if !enpt.is_empty() && !enph.is_empty() {
            let mut visited = BTreeSet::new();
            let mut group = 0usize;
            while group < enph.len() && visited.insert(group) {
                let start = enph[group]["start"][0] as usize;
                let len = enph[group]["length"][0] as usize;
                for i in start..(start + len).min(enpt.len()) {
                    kmp_enpt_loop.push(all_enpt_world[i]);
                }
                let next = enph[group]["next"].iter().map(|&v| v as usize).find(|&n| n < enph.len() && n != 255);
                match next {
                    Some(n) => group = n,
                    None => break,
                }
            }
        }
        // Trace CKPH -> CKPT midpoints for LapPathGraph so both left and right branches stay in bounds.
        let ckpt = parsed.rows("CKPT");
        let ckph = parsed.rows("CKPH");
        let course_kcl = match fs::read(kp.with_file_name("course.kcl")) {
            Ok(d) => kcl::parse(&d)?,
            Err(_) => vec![],
        };
        let mut gate_mid: Vec<[f64; 2]> = vec![[0.0; 2]; ckpt.len()];
        lap_gates = vec![([0.0; 3], 0.0, vec![], [0.0; 2]); ckpt.len()];
        for (g, h) in ckph.iter().enumerate() {
            let (start, len) = (h["start"][0] as usize, h["length"][0] as usize);
            lap_groups.push((start, len, h["next"].iter().map(|&v| v as usize).filter(|&n| n < ckph.len() && n != g).collect()));
            for i in start..(start + len).min(ckpt.len()) {
                let (l, r) = (&ckpt[i]["left"], &ckpt[i]["right"]);
                let (mx, mz) = ((l[0] + r[0]) * 0.5, (l[1] + r[1]) * 0.5);
                let p = to_world([mx, origin[1], mz]);
                let width = ((l[0] - r[0]).hypot(l[1] - r[1]) * convert::SCALE[0]) as f32 + 24.0;
                let next = if i + 1 < start + len {
                    vec![i + 1]
                } else {
                    h["next"].iter().map(|&v| v as usize).filter(|&n| n < ckph.len() && n != g).map(|n| ckph[n]["start"][0] as usize).collect()
                };
                let (wl, wr) = (to_world([l[0], origin[1], l[1]]), to_world([r[0], origin[1], r[1]]));
                lap_gates[i] = ([p[0], 0.0, p[2]], width, next, [wr[0] - wl[0], wr[2] - wl[2]]);
                gate_mid[i] = [mx, mz];
            }
        }
        // The course crosses over itself, so the enemy-route point nearest a gate in plan can be on
        // another floor. Walking the gates in route order, each takes the route point that is close
        // both in plan and in height to the gate before it, then snaps to the floor nearest that.
        let enpt_wii: Vec<[f64; 3]> = enpt.iter().map(|r| kmp::vec3(r, "pos")).collect();
        let mut gate_wii_y: Vec<Option<f64>> = vec![None; ckpt.len()];
        for i in 0..ckpt.len() {
            let prev_y = if i == 0 {
                origin[1]
            } else {
                (0..ckpt.len()).find(|&j| lap_gates[j].2.contains(&i) && gate_wii_y[j].is_some()).and_then(|j| gate_wii_y[j]).unwrap_or(origin[1])
            };
            let [mx, mz] = gate_mid[i];
            let score = |q: &[f64; 3]| (q[0] - mx).powi(2) + (q[2] - mz).powi(2) + (2.0 * (q[1] - prev_y)).powi(2);
            let route_y = enpt_wii.iter().min_by(|a_, b_| score(a_).total_cmp(&score(b_))).map_or(prev_y, |q| q[1]);
            let y = kcl::floor_at(&course_kcl, mx, mz, route_y, 150.0).unwrap_or(route_y);
            gate_wii_y[i] = Some(y);
            lap_gates[i].0[1] = to_world([mx, y, mz])[1];
        }
        if !ckpt.is_empty() && !ckph.is_empty() {
            let mut visited = BTreeSet::new();
            let mut group = 0usize;
            while group < ckph.len() && visited.insert(group) {
                let start = ckph[group]["start"][0] as usize;
                let len = ckph[group]["length"][0] as usize;
                for i in start..(start + len).min(ckpt.len()) {
                    let l = &ckpt[i]["left"];
                    let r = &ckpt[i]["right"];
                    let mx = (l[0] + r[0]) * 0.5;
                    let mz = (l[1] + r[1]) * 0.5;
                    let p_xz = to_world([mx, origin[1], mz]);
                    // Pick elevation from nearest ENPT in XZ so multi-level floors match.
                    let y = all_enpt_world
                        .iter()
                        .min_by(|a_pt, b_pt| {
                            let da = (a_pt[0] - p_xz[0]).powi(2) + (a_pt[2] - p_xz[2]).powi(2);
                            let db = (b_pt[0] - p_xz[0]).powi(2) + (b_pt[2] - p_xz[2]).powi(2);
                            da.total_cmp(&db)
                        })
                        .map_or(a.at.y, |p| p[1]);
                    kmp_ckpt_loop.push([p_xz[0], y, p_xz[2]]);
                }
                let next = ckph[group]["next"].iter().map(|&v| v as usize).find(|&n| n < ckph.len() && n != 255);
                match next {
                    Some(n) => group = n,
                    None => break,
                }
            }
        }
        // Item boxes sit on the course floor: KMP heights are only roughly at ground level, and the
        // box model is centred on its origin, so it is lifted by its half height plus a gap.
        // Standard MKWii item box GOBJ id is 101 (0x0065); fountains are 0x000b; parking-lot cars are 0x00cc, 0x00e7, 0x00e8.
        for row in parsed.rows("GOBJ") {
            let id = row["id"][0] as u16;
            if id == 101 {
                // Boxes the Wii hangs in the air (over ramps) keep their height; only boxes that
                // would sink into the floor are lifted clear of it.
                let q = kmp::vec3(row, "pos");
                let p = to_world(q);
                let mut y = p[1] + 0.95;
                if let Some(f) = kcl::floor_at(&course_kcl, q[0], q[2], q[1], 400.0) {
                    y = y.max(to_world([q[0], f, q[2]])[1] + 1.4);
                }
                item_boxes.push(Vec3::new(p[0], y, p[2]));
            } else if id == 0x000B {
                let p = to_world(kmp::vec3(row, "pos"));
                fountains.push(Vec3::new(p[0], p[1], p[2]));
            } else if matches!(id, 0x00CC | 0x00E7 | 0x00E8) {
                let p = to_world(kmp::vec3(row, "pos"));
                let r = kmp::vec3(row, "rot");
                let route_id = row["route"][0] as usize;
                let route_pts = potis
                    .get(route_id)
                    .filter(|pts| pts.len() >= 2)
                    .map(|pts| pts.iter().map(|&q| Vec3::from(to_world(q))).collect());
                parking_cars.push((Vec3::new(p[0], p[1], p[2]), (r[1] as f32).to_radians() + yaw, route_pts));
            }
        }
    }

    // 4. Keep primary LapPathGraph, primary RoutePathGraph, and up to 3 GuideGraphRails for moving cars.
    let mut kept_lap = false;
    let mut kept_route = false;
    let mut kept_guide = 0usize;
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
            "GuideGraphRail" if kept_guide < parking_cars.len() => {
                kept_guide += 1;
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

    let mut car_rail_starts: Vec<u64> = vec![];
    let mut guide_idx = 0usize;
    let mut lap_branches = vec![];
    for r in &mut kept_rails {
        let rname = r.str_or("Name", "").to_string();
        if rname == "GuideGraphRail" {
            let pts = r.array_mut("Points");
            let n = pts.len();
            if let Some((car_pos, _, route_opt)) = parking_cars.get(guide_idx) {
                let (p0, p1) = match route_opt {
                    Some(rp) if rp.len() >= 2 => (rp[0], rp[1]),
                    _ => (*car_pos, *car_pos + Vec3::new(0.0, 0.0, 18.0)),
                };
                // Build a narrow oval shuttle loop between p0 and p1 so the car drives back and forth smoothly.
                let mid = (p0 + p1) * 0.5;
                let half = (p1 - p0) * 0.5;
                let dir = half.normalize_or_zero();
                let side = Vec3::new(dir.z, 0.0, -dir.x) * 2.5;
                let loop_pts: Vec<Vec3> = (0..n)
                    .map(|k| {
                        let ang = std::f32::consts::TAU * (k as f32) / (n as f32);
                        mid + half * ang.cos() + side * ang.sin()
                    })
                    .collect();
                for (i, pt) in pts.iter_mut().enumerate() {
                    let cur = loop_pts[i];
                    let prev = loop_pts[(i + n - 1) % n];
                    let next = loop_pts[(i + 1) % n];
                    let tang = (next - prev) * 0.16;
                    let dir_yaw = (next.x - cur.x).atan2(next.z - cur.z);
                    pt.insert("Translation", Byml::floats(&cur.to_array()));
                    pt.insert("Control0", Byml::floats(&(cur - tang).to_array()));
                    pt.insert("Control1", Byml::floats(&(cur + tang).to_array()));
                    pt.insert("Rotate", Byml::floats(&[0.0, dir_yaw, 0.0]));
                }
                if let Some(h0) = pts.first().and_then(|p| p.u64_of("Hash")) {
                    car_rail_starts.push(h0);
                }
            }
            guide_idx += 1;
            continue;
        }
        let is_lap = rname == "LapPathGraph";
        if is_lap && !lap_gates.is_empty() && std::env::var_os("MKW_EXPERIMENTAL_LAP_BRANCHES").is_some() {
            for p in r.array("Points") {
                if let Some(h) = p.u64_of("Hash") {
                    document.deleted.insert(h);
                }
            }
            let mut rails = build_lap_rails(r, &lap_gates, &lap_groups);
            for p in rails.iter().flat_map(|x| x.array("Points")) {
                if let Some(h) = p.u64_of("Hash") {
                    document.deleted.remove(&h);
                }
            }
            *r = rails.remove(0);
            lap_branches.extend(rails);
            continue;
        }
        let pts = r.array_mut("Points");
        let n = pts.len();
        let src_loop = if is_lap && !kmp_ckpt_loop.is_empty() {
            &kmp_ckpt_loop
        } else {
            &kmp_enpt_loop
        };
        let sampled = if !src_loop.is_empty() {
            resample_loop(src_loop, n, a.at)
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
                // Wide full-track checkpoint gate covering both split paths and multi-level ramps.
                p.insert("RectSize", Byml::floats(&[240.0, 160.0]));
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
        if is_lap && !lap_gates.is_empty() {
            lap_branches.extend(lap_side_rails(r, &lap_gates, &lap_groups));
        }
    }
    kept_rails.extend(lap_branches);
    document.root.insert("Rails", Byml::Array(kept_rails));

    // 5. Place Coconut Mall's KMP item boxes and live fountain water effects.
    let mut placed_boxes = 0usize;
    for pos in item_boxes {
        if let Some(h) = document.add_actor(catalog, "CmnObj_ItemBox000_A_00", pos, 0.0) {
            if let Some(slot) = document.actors_mut().iter_mut().find(|x| x.u64_of("Hash") == Some(h)) {
                slot.insert("Translate", Byml::floats(&pos.to_array()));
                placed_boxes += 1;
            }
        }
    }
    let mut placed_fountains = 0usize;
    for pos in fountains {
        document.add_actor(catalog, "EffectObj_StraightFountain_00", pos, 0.0).ok_or("missing straight fountain actor")?;
        if let Some(h) = document.add_actor(catalog, "EffectObj_PeachBeachFountain_00", pos, 0.0) {
            if let Some(slot) = document.actors_mut().iter_mut().find(|x| x.u64_of("Hash") == Some(h)) {
                slot.insert("Translate", Byml::floats(&pos.to_array()));
                placed_fountains += 1;
            }
        }
    }

    // The escalator signs, as the copy of the shipped road-works sign that karts knock over.
    let shipped_sign = sign::actor(sign::SHIPPED);
    for &(pos, turn) in &signs {
        let h = document.add_actor(catalog, &shipped_sign, pos, turn).ok_or("road-works sign missing from catalog")?;
        let slot = document.actors_mut().iter_mut().find(|x| x.u64_of("Hash") == Some(h)).ok_or("added sign not found")?;
        rename(slot, sign::SHIPPED, sign::PART);
        slot.insert("Translate", Byml::floats(&pos.to_array()));
    }

    // 6. Place Mario Kart World dash panels (`CmnObj_DashBoard000_C_00`) at every Wii `ef_dushBoard` pad.
    let mut placed_dash = 0usize;
    if let Some(br_path) = &a.wii_brres {
        let br = brres::load(&fs::read(br_path)?)?;
        let to_world = |p: [f64; 3]| -> Vec3 {
            let x = ((p[0] - kmp_origin[0]) * convert::SCALE[0]) as f32;
            let y = ((p[1] - kmp_origin[1]) * convert::SCALE[1]) as f32;
            let z = ((p[2] - kmp_origin[2]) * convert::SCALE[2]) as f32;
            let (rx, rz) = rot_y(x, z);
            Vec3::new(a.at.x + rx, a.at.y + y, a.at.z + rz)
        };
        // Each pad as its triangles' vertices plus summed normal, clustering triangles within 8 m.
        let mut pads: Vec<(Vec<Vec3>, Vec3)> = vec![];
        for m in &br.models {
            for d in &m.draws {
                if m.materials[d.mat_id as usize].name != "ef_dushBoard" {
                    continue;
                }
                let obj = &m.objects[d.obj_id as usize];
                for tri in obj.indices.chunks_exact(3) {
                    let p = [0, 1, 2].map(|k| to_world(obj.positions[tri[k] as usize]));
                    let c = (p[0] + p[1] + p[2]) / 3.0;
                    let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                    let n = if n.y < 0.0 { -n } else { n };
                    let near = pads.iter_mut().find(|(v, _)| (v.iter().copied().sum::<Vec3>() / v.len() as f32).distance(c) < 8.0);
                    match near {
                        Some(pad) => {
                            pad.0.extend(p);
                            pad.1 += n;
                        }
                        None => pads.push((p.to_vec(), n)),
                    }
                }
            }
        }
        // `CmnObj_DashBoard000_C` is 10.12 m wide and 4.7 m long with its origin at the back
        // edge (z from -0.1 to 4.6), so it is anchored at the pad's back edge and scaled to the
        // pad's footprint along the driving direction.
        const PANEL_WIDTH: f32 = 10.12;
        const PANEL_LENGTH: f32 = 4.7;
        for (verts, sum_n) in pads {
            let center = verts.iter().copied().sum::<Vec3>() / verts.len() as f32;
            let up = sum_n.normalize_or_zero();
            // Align forward yaw with the nearest ENPT driving direction.
            let mut pad_yaw = target_yaw;
            if kmp_enpt_loop.len() >= 2 {
                let best = kmp_enpt_loop
                    .iter()
                    .enumerate()
                    .min_by(|(_, p), (_, q)| {
                        Vec3::from(**p).distance_squared(center).total_cmp(&Vec3::from(**q).distance_squared(center))
                    })
                    .map_or(0, |(i, _)| i);
                let p0 = Vec3::from(kmp_enpt_loop[best]);
                let p1 = Vec3::from(kmp_enpt_loop[(best + 1) % kmp_enpt_loop.len()]);
                let dir = p1 - p0;
                pad_yaw = dir.x.atan2(dir.z);
            }
            let flat_fwd = Vec3::new(pad_yaw.sin(), 0.0, pad_yaw.cos());
            // Pitch along the pad's slope normal so sloped ramps sit flush.
            let pitch = flat_fwd.dot(up).asin().clamp(-0.6, 0.6);
            let fwd = (flat_fwd - up * flat_fwd.dot(up)).normalize_or_zero();
            let right = up.cross(fwd).normalize_or_zero();
            let span = |axis: Vec3| verts.iter().map(|v| (*v - center).dot(axis)).fold((f32::MAX, f32::MIN), |(lo, hi), t| (lo.min(t), hi.max(t)));
            let ((s0, s1), (t0, t1)) = (span(right), span(fwd));
            let origin = center + right * ((s0 + s1) / 2.0) + fwd * t0;
            if let Some(h) = document.add_actor(catalog, "CmnObj_DashBoard000_C_00", origin, pad_yaw) {
                if let Some(slot) = document.actors_mut().iter_mut().find(|x| x.u64_of("Hash") == Some(h)) {
                    slot.insert("Translate", Byml::floats(&[origin.x, origin.y + DASH_PANEL_LIFT, origin.z]));
                    slot.insert("Rotate", Byml::floats(&[pitch, pad_yaw, 0.0]));
                    slot.insert("Scale", Byml::floats(&[(s1 - s0) / PANEL_WIDTH, 1.0, (t1 - t0) / PANEL_LENGTH]));
                    println!("dash panel at ({:.1}, {:.1}, {:.1}): {:.1} x {:.1} m, pitch {:.2}", origin.x, origin.y, origin.z, s1 - s0, t1 - t0, pitch);
                    placed_dash += 1;
                }
            }
        }
    }

    // 7. Place Coconut Mall's moving parking-lot cars linked to their reshaped GuideGraphRails.
    let car_models = [
        "CmnObj_MobcarStationWagon000_MoveN_00",
        "CmnObj_MobcarSedan000_MoveN_00",
        "CmnObj_MobcarVan000_MoveN_00",
    ];
    let mut placed_cars = 0usize;
    for (idx, (pos, car_yaw, _)) in parking_cars.into_iter().enumerate() {
        let name = car_models[idx % car_models.len()];
        if let Some(h) = document.add_actor(catalog, name, pos, car_yaw) {
            if let Some(slot) = document.actors_mut().iter_mut().find(|x| x.u64_of("Hash") == Some(h)) {
                slot.insert("Translate", Byml::floats(&pos.to_array()));
                slot.insert("Rotate", Byml::floats(&[0.0, car_yaw, 0.0]));
                slot.remove("Bakeable");
                let mut dyn_map = BTreeMap::new();
                dyn_map.insert("FollowType".to_string(), Byml::I32(1));
                slot.insert("Dynamic", Byml::Map(dyn_map));
                if let Some(&rail_node) = car_rail_starts.get(idx) {
                    let mut link = BTreeMap::new();
                    link.insert("Dst".to_string(), Byml::U64(rail_node));
                    link.insert(
                        "Gyaml".to_string(),
                        Byml::Str("Work/Gyml/LinkDefGParam/BasicSignal.gear__LinkDefGParam.gyml".into()),
                    );
                    link.insert("Name".to_string(), Byml::Str("BasicSignal".into()));
                    link.insert("Src".to_string(), Byml::U64(h));
                    slot.insert("Links", Byml::Array(vec![Byml::Map(link)]));
                }
                placed_cars += 1;
            }
        }
    }

    // 8. Reset course AABB around the sky course so it no longer wraps Moo Moo Meadows.
    if let Some(aabb) = document.root.get_mut("AABB") {
        aabb.insert("Min", Byml::floats(&[a.at.x - 600.0, a.at.y - 100.0, a.at.z - 1300.0]));
        aabb.insert("Max", Byml::floats(&[a.at.x + 800.0, a.at.y + 300.0, a.at.z + 300.0]));
    }

    println!(
        "strip-race: removed {stripped} donor actors, relocated {} StartPositions, placed {placed_boxes} item boxes, {placed_fountains} fountains, {placed_dash} DashBoards, {placed_cars} moving cars ({} rails), {} escalator signs, {} ENPT / {} CKPT pts",
        document.actors().iter().filter(|x| x.str_or("Name", "") == "StartPosition").count(),
        car_rail_starts.len(),
        signs.len(),
        kmp_enpt_loop.len(),
        kmp_ckpt_loop.len(),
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

/// Rails for the Wii checkpoint branches the full-width loop skips (the shortcut tunnel), so
/// karts on them stay on the lap path. Each is entered from the loop node nearest where the Wii
/// branch leaves and leads back to the loop node nearest where it rejoins, with gates at least
/// `LAP_SIDE_RAIL_MIN_WIDTH` wide. The loop is cut into rails at those nodes (`split_lap_at`),
/// as shipped courses fork only from a rail's last point and merge only into a rail's first.
fn lap_side_rails(lap: &mut Byml, gates: &[([f32; 3], f32, Vec<usize>, [f32; 2])], groups: &[(usize, usize, Vec<usize>)]) -> Vec<Byml> {
    let mut rails = build_lap_rails(lap, gates, groups);
    if rails.len() < 2 {
        return vec![];
    }
    rails.remove(0);
    let main: Vec<(u64, [f32; 3])> =
        lap.array("Points").iter().filter_map(|p| Some((p.u64_of("Hash")?, p.vec3("Translation", [0.0; 3])))).collect();
    let nearest = |q: [f32; 3]| {
        let d = |p: [f32; 3]| (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2);
        main.iter().min_by(|a, b| d(a.1).total_cmp(&d(b.1))).map(|m| m.0)
    };
    let link = |src: u64, dst: u64| {
        let mut l = Byml::map();
        l.insert("Dst", Byml::U64(dst));
        l.insert("Gyaml", Byml::Str("Work/Gyml/LinkDefGParam/BasicSignal.gear__LinkDefGParam.gyml".into()));
        l.insert("Name", Byml::Str("BasicSignal".into()));
        l.insert("Src", Byml::U64(src));
        l
    };
    let mut entries = vec![];
    let mut merges = vec![];
    for rail in &mut rails {
        let pts = rail.array_mut("Points");
        for p in pts.iter_mut() {
            // RectSize is [width, height], which `byml::vec3` reads as its default.
            let w = p.array("RectSize").first().and_then(Byml::as_f64).unwrap_or(0.0) as f32;
            p.insert("RectSize", Byml::floats(&[w.max(LAP_SIDE_RAIL_MIN_WIDTH), 160.0]));
        }
        let (Some(first), Some(last)) = (pts.first().and_then(|p| p.u64_of("Hash")), pts.last().and_then(|p| p.u64_of("Hash"))) else { continue };
        // build_lap_rails numbers a CKPT's node by its index in the low bits.
        let first_ckpt = (first & 0xFFFF_FFFF) as usize;
        let Some(g) = groups.iter().position(|(s, n, _)| (*s..s + n).contains(&first_ckpt)) else { continue };
        let leave = groups.iter().find(|(_, _, next)| next.contains(&g)).map(|(s, n, _)| s + n - 1);
        let rejoin = groups[g].2.first().map(|&n| groups[n].0);
        let (Some(from), Some(to)) = (leave.and_then(|i| nearest(gates[i].0)), rejoin.and_then(|i| nearest(gates[i].0))) else { continue };
        if let Some(p) = pts.last_mut() {
            p.insert("Links", Byml::Array(vec![link(last, to)]));
        }
        entries.push((from, first));
        merges.push(to);
    }
    for p in lap.array_mut("Points") {
        let Some(h) = p.u64_of("Hash") else { continue };
        for &(_, first) in entries.iter().filter(|e| e.0 == h) {
            match p.get_mut("Links").and_then(Byml::as_array_mut) {
                Some(links) => links.push(link(h, first)),
                None => p.insert("Links", Byml::Array(vec![link(h, first)])),
            }
        }
    }
    let forks: Vec<u64> = entries.iter().map(|e| e.0).collect();
    let mut out = split_lap_at(lap, &forks, &merges);
    out.extend(rails);
    out
}

/// Cut the lap loop `lap` into rails so each node in `forks` ends a rail and each node in
/// `merges` starts one. Each rail's last node links first to the next rail's first node, and the
/// points of each new rail name it as their parent. `lap` keeps the first rail, with the loop's
/// start node; the others are returned.
fn split_lap_at(lap: &mut Byml, forks: &[u64], merges: &[u64]) -> Vec<Byml> {
    let rail_hash = |s: usize| 0x00C0_C0A2_0000_0000 | s as u64;
    let uuid = |h: u64| format!("c0c0a000-0000-4000-8000-{:012x}", h & 0xFFFF_FFFF_FFFF);
    let pts = std::mem::take(lap.array_mut("Points"));
    let n = pts.len();
    let index = |h: u64| pts.iter().position(|p| p.u64_of("Hash") == Some(h));
    let mut cuts: Vec<usize> = forks.iter().filter_map(|&h| index(h)).map(|i| i + 1).chain(merges.iter().filter_map(|&h| index(h))).filter(|&i| i > 0 && i < n).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let bounds: Vec<(usize, usize)> = std::iter::once(0).chain(cuts.iter().copied()).zip(cuts.iter().copied().chain(std::iter::once(n))).collect();
    let link_to = |src: u64, dst: u64| {
        let mut l = Byml::map();
        l.insert("Dst", Byml::U64(dst));
        l.insert("Gyaml", Byml::Str("Work/Gyml/LinkDefGParam/BasicSignal.gear__LinkDefGParam.gyml".into()));
        l.insert("Name", Byml::Str("BasicSignal".into()));
        l.insert("Src", Byml::U64(src));
        l
    };
    let mut segments: Vec<Vec<Byml>> = bounds.iter().map(|&(s, e)| pts[s..e].to_vec()).collect();
    for k in 0..segments.len().saturating_sub(1) {
        let Some(next) = segments[k + 1].first().and_then(|p| p.u64_of("Hash")) else { continue };
        let Some(last) = segments[k].last_mut() else { continue };
        let Some(h) = last.u64_of("Hash") else { continue };
        match last.get_mut("Links").and_then(Byml::as_array_mut) {
            Some(links) => links.insert(0, link_to(h, next)),
            None => last.insert("Links", Byml::Array(vec![link_to(h, next)])),
        }
    }
    let template = lap.clone();
    let mut rest = segments.split_off(1.min(segments.len()));
    *lap.array_mut("Points") = segments.pop().unwrap_or_default();
    rest.iter_mut()
        .enumerate()
        .map(|(k, seg)| {
            let h = rail_hash(k + 1);
            for p in seg.iter_mut().filter(|p| p.get("Parent").is_some()) {
                p.insert("Parent", Byml::U64(h));
            }
            let mut rail = template.clone();
            rail.insert("Hash", Byml::U64(h));
            rail.insert("InstanceId", Byml::Str(uuid(h)));
            rail.insert("Points", Byml::Array(std::mem::take(seg)));
            rail
        })
        .collect()
}

/// Rebuild `LapPathGraph` from the Wii checkpoints: one node per CKPT, gates as wide as each
/// checkpoint line, the main loop (following each group's first successor from group 0) in
/// `template`'s rail and every other CKPH group as a branch rail. Points connect in order, and
/// explicit links join a branch to the main loop and close the loop. The first node keeps the
/// template's start node hash.
fn build_lap_rails(template: &Byml, gates: &[([f32; 3], f32, Vec<usize>, [f32; 2])], groups: &[(usize, usize, Vec<usize>)]) -> Vec<Byml> {
    let tpl_pts = template.array("Points");
    let Some(tpl_pt) = tpl_pts.first().cloned() else { return vec![template.clone()] };
    let rail_hash = template.u64_of("Hash").unwrap_or(0);
    let mut chain = vec![];
    let mut g = 0usize;
    while g < groups.len() && !chain.contains(&g) {
        chain.push(g);
        match groups[g].2.first() {
            Some(&n) if n != 0 => g = n,
            _ => break,
        }
    }
    // (rail number, node index) for every CKPT; rail 0 is the main loop.
    let mut rails: Vec<Vec<usize>> = vec![chain.iter().flat_map(|&g| groups[g].0..groups[g].0 + groups[g].1).collect()];
    for (gi, grp) in groups.iter().enumerate() {
        if !chain.contains(&gi) {
            rails.push((grp.0..grp.0 + grp.1).collect());
        }
    }
    let node_hash = |i: usize| if i == 0 { tpl_pt.u64_of("Hash").unwrap_or(0) } else { 0x00C0_C0A0_0000_0000 | i as u64 };
    let rail_hash_of = |r: usize| if r == 0 { rail_hash } else { 0x00C0_C0A1_0000_0000 | r as u64 };
    let uuid = |h: u64| format!("c0c0a000-0000-4000-8000-{:012x}", h & 0xFFFF_FFFF_FFFF);
    let place: BTreeMap<usize, (usize, usize)> = rails.iter().enumerate().flat_map(|(r, ids)| ids.iter().enumerate().map(move |(k, &i)| (i, (r, k)))).collect();
    let link_tpl = {
        let mut l = Byml::map();
        l.insert("Gyaml", Byml::Str("Work/Gyml/LinkDefGParam/BasicSignal.gear__LinkDefGParam.gyml".into()));
        l.insert("Name", Byml::Str("BasicSignal".into()));
        l
    };
    rails
        .iter()
        .enumerate()
        .map(|(r, ids)| {
            let points: Vec<Byml> = ids
                .iter()
                .enumerate()
                .map(|(k, &i)| {
                    let (pos, width, next, line) = &gates[i];
                    let mut p = tpl_pt.clone();
                    if i != 0 {
                        p.remove("Dynamic");
                    }
                    p.remove("Links");
                    p.insert("Hash", Byml::U64(node_hash(i)));
                    p.insert("InstanceId", Byml::Str(uuid(node_hash(i))));
                    p.insert("Parent", Byml::U64(rail_hash_of(r)));
                    let ahead = next.first().map_or(*pos, |&n| gates[n].0);
                    // The gate lies along its Wii checkpoint line and faces whichever side of it the
                    // next gate is on.
                    let mut fwd = [-line[1], line[0]];
                    if fwd[0] * (ahead[0] - pos[0]) + fwd[1] * (ahead[2] - pos[2]) < 0.0 {
                        fwd = [line[1], -line[0]];
                    }
                    let yaw = fwd[0].atan2(fwd[1]);
                    p.insert("Translation", Byml::floats(pos));
                    p.insert("Rotate", Byml::floats(&[0.0, yaw, 0.0]));
                    // As tall as the full-width layout's gates, so ramps and escalators between
                    // floors stay inside them.
                    p.insert("RectSize", Byml::floats(&[*width, 160.0]));
                    p.insert("RectOffset", Byml::floats(&[0.0, 0.0]));
                    // A node links to every successor that isn't simply the next node in its rail.
                    let links: Vec<Byml> = next
                        .iter()
                        .filter(|&&n| place.get(&n) != Some(&(r, k + 1)))
                        .map(|&n| {
                            let mut l = link_tpl.clone();
                            l.insert("Dst", Byml::U64(node_hash(n)));
                            l.insert("Src", Byml::U64(node_hash(i)));
                            l
                        })
                        .collect();
                    if !links.is_empty() {
                        p.insert("Links", Byml::Array(links));
                    }
                    p
                })
                .collect();
            let mut rail = template.clone();
            rail.insert("Hash", Byml::U64(rail_hash_of(r)));
            if r != 0 {
                rail.insert("InstanceId", Byml::Str(uuid(rail_hash_of(r))));
            }
            rail.insert("Points", Byml::Array(points));
            rail
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The course intro plays as shipped: the general_format archive keeps its camera.
    #[test]
    fn general_format_keeps_the_shipped_intro() {
        let Some(romfs) = stage_ui::tests::romfs() else { return };
        let out = env::temp_dir().join(format!("prop-actor-gf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        let a = Args { romfs: romfs.clone(), strip_race: true, ..Args::defaults().unwrap() };
        let mut sizes = BTreeMap::new();
        patch_general_format(&a, &out, &mut sizes).unwrap();
        let rel = sizes.keys().find(|k| k.starts_with("System/GymlArchive/")).unwrap();
        let ours = mkwtrack::sarc::read(&read_file(&out.join(rel)).unwrap()).unwrap();
        let shipped = mkwtrack::sarc::read(&read_file(&romfs.join(rel)).unwrap()).unwrap();
        let intro = format!("Gyml/DemoLocationGParam/CourseIntro_{}.game__DemoLocationGParam.bgyml", mkwtrack::banc::course_base(&a.course));
        assert!(shipped.contains_key(&intro));
        assert_eq!(ours.get(&intro), shipped.get(&intro));
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn model_info_casts_live_shadows() {
        let mut root = Byml::Map(BTreeMap::new());
        root.insert("ModelExistenceDefinition", Byml::Str("RemovableStatic".into()));
        root.insert("BakeLightInfo", Byml::Str("Work/Gyml/BakeLightList/Other.gear__BakeLightList.gyml".into()));
        root.insert("SingleActorBakeInfo", Byml::Str("Work/Gyml/BakeSingleActorInfoGParam/Other.gyml".into()));
        root.insert("ModelResource", Byml::Array(vec![]));
        cast_live_shadows(&mut root);
        assert_eq!(root.get("ModelExistenceDefinition").and_then(Byml::as_str), Some("ImmovableDynamic"));
        assert!(root.get("BakeLightInfo").is_none() && root.get("SingleActorBakeInfo").is_none());
        assert!(root.get("ModelResource").is_some());
    }

    #[test]
    fn lap_forks_and_merges_at_rail_ends() {
        let point = |h: u64, links: &[u64]| {
            let mut p = Byml::map();
            p.insert("Hash", Byml::U64(h));
            p.insert("Parent", Byml::U64(1));
            if !links.is_empty() {
                p.insert("Links", Byml::Array(links.iter().map(|&d| {
                    let mut l = Byml::map();
                    l.insert("Dst", Byml::U64(d));
                    l
                }).collect()));
            }
            p
        };
        let mut lap = Byml::map();
        lap.insert("Hash", Byml::U64(1));
        // Ten nodes, 100 to 109, the last closing the loop; node 103 also forks to a side rail
        // (900) that comes back at node 107.
        let pts: Vec<Byml> = (100..110).map(|h| point(h, if h == 109 { &[100] } else if h == 103 { &[900] } else { &[] })).collect();
        lap.insert("Points", Byml::Array(pts));
        let rails = split_lap_at(&mut lap, &[103], &[107]);
        let hashes = |r: &Byml| r.array("Points").iter().filter_map(|p| p.u64_of("Hash")).collect::<Vec<_>>();
        let dsts = |p: &Byml| p.array("Links").iter().filter_map(|l| l.u64_of("Dst")).collect::<Vec<_>>();
        assert_eq!(hashes(&lap), [100, 101, 102, 103]);
        assert_eq!(rails.iter().map(hashes).collect::<Vec<_>>(), [vec![104, 105, 106], vec![107, 108, 109]]);
        // The fork keeps going round the loop as well as into the side rail.
        assert_eq!(dsts(&lap.array("Points")[3]), [104, 900]);
        assert_eq!(dsts(&rails[0].array("Points")[2]), [107]);
        assert_eq!(dsts(&rails[1].array("Points")[2]), [100]);
        assert!(rails.iter().all(|r| r.array("Points").iter().all(|p| p.u64_of("Parent") == r.u64_of("Hash"))));
        assert!(rails.iter().all(|r| r.u64_of("Hash") != Some(1)));
    }

    /// Lap gates for checkpoints at `mids` (x, z in metres) in CKPH `groups`, as
    /// `strip_and_relocate_race` lays them out, all 30 m wide and on one floor.
    fn gates_for(mids: &[[f32; 2]], groups: &[(usize, usize, Vec<usize>)]) -> Vec<([f32; 3], f32, Vec<usize>, [f32; 2])> {
        let mut gates = vec![([0.0; 3], 0.0, vec![], [0.0; 2]); mids.len()];
        for &(s, n, ref next) in groups {
            for i in s..s + n {
                let after = if i + 1 < s + n { vec![i + 1] } else { next.iter().map(|&g| groups[g].0).collect() };
                gates[i] = ([mids[i][0], 0.0, mids[i][1]], 30.0, after, [1.0, 0.0]);
            }
        }
        gates
    }

    /// The full-width lap loop: one point per main-loop gate, the last linking back to the first.
    fn lap_loop(gates: &[([f32; 3], f32, Vec<usize>, [f32; 2])], main: &[usize]) -> Byml {
        let mut lap = Byml::map();
        lap.insert("Hash", Byml::U64(1));
        let n = main.len();
        let pts = main
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                let mut p = Byml::map();
                p.insert("Hash", Byml::U64(500 + k as u64));
                p.insert("Parent", Byml::U64(1));
                p.insert("Translation", Byml::floats(&gates[i].0));
                p.insert("RectSize", Byml::floats(&[240.0, 160.0]));
                if k + 1 == n {
                    let mut l = Byml::map();
                    l.insert("Dst", Byml::U64(500));
                    l.insert("Src", Byml::U64(500 + k as u64));
                    p.insert("Links", Byml::Array(vec![l]));
                }
                p
            })
            .collect();
        lap.insert("Points", Byml::Array(pts));
        lap
    }

    /// Every link between lap rails leaves a rail's last point and enters a rail's first point,
    /// and every point names its rail as its parent.
    fn assert_rails_join_at_ends(rails: &[Byml]) {
        let firsts: BTreeSet<u64> = rails.iter().filter_map(|r| r.array("Points").first()?.u64_of("Hash")).collect();
        for r in rails {
            let pts = r.array("Points");
            for (k, p) in pts.iter().enumerate() {
                assert_eq!(p.u64_of("Parent"), r.u64_of("Hash"), "point {:?} names another rail", p.u64_of("Hash"));
                for l in p.array("Links") {
                    assert_eq!(k + 1, pts.len(), "point {:?} links out from the middle of its rail", p.u64_of("Hash"));
                    let dst = l.u64_of("Dst").unwrap();
                    assert!(firsts.contains(&dst), "link into {dst:#x}, the middle of a rail");
                }
            }
        }
    }

    #[test]
    fn lap_side_rails_fork_and_merge_at_rail_ends() {
        // As Coconut Mall's checkpoints: the loop is groups 0, 1 and 2, and group 3, the shortcut
        // tunnel, leaves after group 0 and rejoins at group 2.
        let groups = vec![(0, 6, vec![1, 3]), (6, 3, vec![2]), (9, 3, vec![0]), (12, 2, vec![2])];
        let mut mids: Vec<[f32; 2]> = (0..12).map(|i| {
            let a = i as f32 * std::f32::consts::TAU / 12.0;
            [500.0 * a.cos(), 500.0 * a.sin()]
        }).collect();
        mids.extend([[-150.0, 200.0], [-250.0, 100.0]]);
        let gates = gates_for(&mids, &groups);
        let mut lap = lap_loop(&gates, &(0..12).collect::<Vec<_>>());
        let side = lap_side_rails(&mut lap, &gates, &groups);
        let rails: Vec<Byml> = std::iter::once(lap).chain(side).collect();
        let tunnel = rails
            .iter()
            .find(|r| r.array("Points").iter().any(|p| p.u64_of("Hash") == Some(0x00C0_C0A0_0000_0000 | 12)))
            .expect("no lap rail through the tunnel");
        assert_eq!(tunnel.array("Points").len(), 2);
        let width = |p: &Byml| p.array("RectSize").first().and_then(Byml::as_f64).unwrap_or(0.0);
        assert!(tunnel.array("Points").iter().all(|p| width(p) >= LAP_SIDE_RAIL_MIN_WIDTH as f64));
        assert_rails_join_at_ends(&rails);
    }

    #[test]
    fn lap_side_rail_gates_keep_the_wii_checkpoint_width() {
        let groups = vec![(0, 6, vec![1, 3]), (6, 3, vec![2]), (9, 3, vec![0]), (12, 2, vec![2])];
        let mut mids: Vec<[f32; 2]> = (0..12).map(|i| {
            let a = i as f32 * std::f32::consts::TAU / 12.0;
            [500.0 * a.cos(), 500.0 * a.sin()]
        }).collect();
        mids.extend([[-150.0, 200.0], [-250.0, 100.0]]);
        let mut gates = gates_for(&mids, &groups);
        // One tunnel checkpoint wider than the minimum and one narrower.
        gates[12].1 = 95.0;
        gates[13].1 = 20.0;
        let mut lap = lap_loop(&gates, &(0..12).collect::<Vec<_>>());
        let side = lap_side_rails(&mut lap, &gates, &groups);
        let widths: Vec<f64> = side
            .iter()
            .flat_map(|r| r.array("Points").iter().filter(|p| p.u64_of("Hash").is_some_and(|h| [12, 13].map(|i| 0x00C0_C0A0_0000_0000 | i).contains(&h))).cloned().collect::<Vec<_>>())
            .map(|p| p.array("RectSize").first().and_then(Byml::as_f64).unwrap())
            .collect();
        assert_eq!(widths, [95.0, LAP_SIDE_RAIL_MIN_WIDTH as f64]);
    }

    #[test]
    fn coconut_mall_tunnel_has_a_lap_rail() {
        let Some(dir) = convert::wii_course_dir() else { return };
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let ckph = k.rows("CKPH");
        let groups: Vec<(usize, usize, Vec<usize>)> = ckph
            .iter()
            .enumerate()
            .map(|(g, h)| (h["start"][0] as usize, h["length"][0] as usize, h["next"].iter().map(|&v| v as usize).filter(|&n| n < ckph.len() && n != g).collect()))
            .collect();
        let mids: Vec<[f32; 2]> = k
            .rows("CKPT")
            .iter()
            .map(|c| [((c["left"][0] + c["right"][0]) / 2.0 * convert::SCALE[0]) as f32, ((c["left"][1] + c["right"][1]) / 2.0 * convert::SCALE[2]) as f32])
            .collect();
        let gates = gates_for(&mids, &groups);
        let mut main = vec![0usize];
        while let Some(&nx) = groups[*main.last().unwrap()].2.first().filter(|&&n| n != 0) {
            main.push(nx);
        }
        let loop_gates: Vec<usize> = main.iter().flat_map(|&g| groups[g].0..groups[g].0 + groups[g].1).collect();
        let mut lap = lap_loop(&gates, &loop_gates);
        let side = lap_side_rails(&mut lap, &gates, &groups);
        for (g, &(s, n, _)) in groups.iter().enumerate().filter(|(g, _)| !main.contains(g)) {
            let want: Vec<u64> = (s..s + n).map(|i| 0x00C0_C0A0_0000_0000 | i as u64).collect();
            assert!(
                side.iter().any(|r| r.array("Points").iter().filter_map(|p| p.u64_of("Hash")).collect::<Vec<_>>() == want),
                "no lap rail for checkpoint group {g} (checkpoints {s} to {})",
                s + n - 1
            );
        }
        let rails: Vec<Byml> = std::iter::once(lap).chain(side).collect();
        assert_rails_join_at_ends(&rails);
    }

    #[test]
    fn treads_scroll() {
        let mut root = Byml::map();
        add_tread_scroll(&mut root);
        let ext = root.get("GameModelInfo").map(|g| g.array("ModelInfoExtension")).unwrap_or_default();
        assert_eq!(ext.len(), 1);
        assert_eq!(ext[0].str_or("$type", ""), "game__GameModelInfoExtensionShapeUVAnimGParam");
        assert!(matches!(ext[0].get("FrameAnim").and_then(|f| f.get("Amplitude")), Some(Byml::F32(v)) if *v == TREAD_SCROLL_PER_FRAME && *v > 0.0));
        assert!(matches!(ext[0].get("Translate").and_then(|t| t.get("Y")), Some(Byml::F32(v)) if *v == 1.0));
    }

    #[test]
    fn dash_panels_clear_the_wii_pad() {
        // At 2 cm the panel and the pad fought for depth along their shared edge.
        let lift = DASH_PANEL_LIFT;
        assert!(lift >= 0.05, "dash panels sit {lift} m above the Wii pad");
    }
}
