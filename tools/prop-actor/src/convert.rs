//! The Wii course build steps: textures to BNTX, the course model to BFRES, and KMP reports.

use crate::bfres_writer::{self, Donor, Part};
use crate::phive_writer::{self, CollisionTri};
use crate::{bntx_writer, brres, kcl, kmp, upscale};
use mkwtrack::byml::{self, Byml};
use mkwtrack::io::{compress, read_file};
use serde_json::json;
use std::collections::BTreeMap;
use std::{env, fs, path::Path, path::PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Mario Kart Wii units to Mario Kart World metres. Moo Moo Meadows, which is in both games,
/// measures about 0.0102-0.0134 horizontally; Coconut Mall's square tiles and escalators
/// start from a uniform 0.012.
pub const SCALE: [f64; 3] = [0.012, 0.012, 0.012];

pub fn switch_tex_name(wii_name: &str, kind: &str) -> String {
    let safe: String = wii_name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    format!("Stage_CoconutMall_{safe}_{kind}")
}

/// Write `raw`, zstd-compressed when the name ends in `.zs`.
fn write_maybe_zs(path: &Path, raw: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let data = if path.extension().is_some_and(|e| e == "zs") { compress(raw)? } else { raw.to_vec() };
    fs::write(path, data)?;
    Ok(())
}

/// `textures OUT_MOD_DIR BRRES... [--upscale REALESRGAN_BIN] [--upscale-model NAME] [--max-size N]`:
/// every TEX0 to `Tex/Stage_CoconutMall_<name>_Alb.bntx.zs`, plus a `_Msk` texture holding the
/// alpha of each texture that has any, for cutout materials, and `Tex/manifest.json` mapping
/// Wii names to Switch ones. `--upscale` runs the textures through Real-ESRGAN at 4x (each side
/// capped at `--max-size`, 2048 by default) and stores them block-compressed (BC1 colour, BC4
/// masks) to keep memory near what the uncompressed Wii-size textures took.
pub fn textures(args: &[String]) -> Result<()> {
    const USAGE: &str = "usage: prop-actor textures OUT_MOD_DIR BRRES... [--upscale REALESRGAN_BIN] [--upscale-model NAME] [--max-size N]";
    let mut paths = vec![];
    let (mut tool, mut model, mut max_size) = (None, "realesrgan-x4plus".to_string(), 2048usize);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--upscale" => tool = Some(PathBuf::from(it.next().ok_or(USAGE)?)),
            "--upscale-model" => model = it.next().ok_or(USAGE)?.clone(),
            "--max-size" => max_size = it.next().ok_or(USAGE)?.parse()?,
            _ => paths.push(a.clone()),
        }
    }
    let [out, brres_paths @ ..] = paths.as_slice() else { return Err(USAGE.into()) };
    if brres_paths.is_empty() {
        return Err(USAGE.into());
    }
    let tex_dir = Path::new(out).join("Tex");
    fs::create_dir_all(&tex_dir)?;
    let mut manifest = BTreeMap::new();
    let mut total_raw = 0;
    let (mut found, mut imgs) = (vec![], vec![]);
    // Textures of translucent Wii materials, which keep their alpha in the albedo.
    let mut translucent = std::collections::BTreeSet::new();
    for bp in brres_paths {
        let source = Path::new(bp).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let archive = brres::load(&fs::read(bp)?).map_err(|e| format!("{bp}: {e}"))?;
        let mirrored = brres::mirror_axes(&archive.models);
        for m in &archive.models {
            for d in m.draws.iter().filter(|d| d.xlu) {
                translucent.extend(m.materials[d.mat_id as usize].textures.iter().cloned());
            }
        }
        let mut textures = archive.textures;
        if let Some(crowd) = textures.get("sh_kankyaku.1").cloned() {
            if let Some(poster) = textures.get_mut("sh_miikanban") {
                if (poster.width, poster.height, crowd.width, crowd.height) == (512, 1024, 512, 64) {
                    for y in 604..744 {
                        for x in 355..471 {
                            let offset = 4 * (y * 512 + x);
                            if poster.rgba[offset + 3] == 0 {
                                let sx = 22 + (x - 355) * 18 / 116;
                                let sy = 6 + (y - 604) * 23 / 140;
                                let src = 4 * (sy * 512 + sx);
                                let color = if crowd.rgba[src + 3] > 0 {
                                    &crowd.rgba[src..src + 4]
                                } else {
                                    &[255, 192, 32, 255]
                                };
                                poster.rgba[offset..offset + 4].copy_from_slice(color);
                            }
                        }
                    }
                }
            }
        }
        for (wii_name, tex) in textures {
            if found.iter().any(|(n, _)| n == &wii_name) {
                continue;
            }
            // Lift Wii's muted palette toward Mario Kart World's saturated daylight look
            // (1.16x saturation and 0.90x exposure headroom to prevent midday blowout).
            let mut lifted = tex.rgba.clone();
            for px in lifted.chunks_exact_mut(4) {
                let (r, g, b) = (px[0] as f32 * 0.90, px[1] as f32 * 0.90, px[2] as f32 * 0.90);
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                px[0] = (luma + (r - luma) * 1.16).clamp(0.0, 255.0) as u8;
                px[1] = (luma + (g - luma) * 1.16).clamp(0.0, 255.0) as u8;
                px[2] = (luma + (b - luma) * 1.16).clamp(0.0, 255.0) as u8;
            }
            // The fountain pool's wave texture is grey; the Wii tints it in TEV.
            if wii_name == "ef_wave1P_Mip" {
                for px in lifted.chunks_exact_mut(4) {
                    for (c, k) in [1.1f32, 1.9, 2.6].iter().enumerate() {
                        px[c] = (px[c] as f32 * k).min(255.0) as u8;
                    }
                }
            }
            let (mut width, mut height) = (tex.width as usize, tex.height as usize);
            // Each parking-space tile carries a small yellow triangle that reads as half an arrow
            // on the road, so it is cut out; the dashed bar and the curved arrows below stay.
            if wii_name == ROAD_LINE_TEX {
                for y in 0..(height * 3 / 16) {
                    for x in 0..(width * 29 / 32) {
                        lifted[(y * width + x) * 4 + 3] = 0;
                    }
                }
            }
            // Switch samplers here repeat, so a texture the Wii mirror-wraps is stored with its
            // mirror image beside it and `model` halves its UVs on that axis to match.
            if let Some(&axes) = mirrored.get(&wii_name) {
                (lifted, width, height) = mirror_double(&lifted, width, height, axes);
            }
            if wii_name == ESCALATOR_TEX {
                imgs.push(tread_texture(&lifted, width, height));
                found.push((ESCALATOR_TREAD.to_string(), (source.clone(), false)));
            }
            imgs.push(upscale::Image { rgba: lifted, width, height });
            found.push((wii_name, (source.clone(), tex.has_alpha)));
        }
    }
    let format = if tool.is_some() { bntx_writer::Format::Bc1 } else { bntx_writer::Format::Rgba8 };
    let mask_format = if tool.is_some() { bntx_writer::Format::Bc4 } else { bntx_writer::Format::Rgba8 };
    let images = match &tool {
        Some(tool) => {
            let up = upscale::upscale(tool, &model, &tex_dir.join("upscale"), &imgs, max_size)?;
            fs::remove_dir_all(tex_dir.join("upscale"))?;
            up
        }
        None => imgs,
    };
    for ((wii_name, (source, has_alpha)), img) in found.iter().zip(&images) {
        let sw = switch_tex_name(wii_name, "Alb");
        // BC1 keeps no useful alpha; cutout comes from the `_Msk` texture either way, but
        // translucent materials blend by the albedo's alpha, so theirs stay uncompressed.
        let format = if *has_alpha && translucent.contains(wii_name) { bntx_writer::Format::Rgba8 } else { format };
        let channels = if *has_alpha && format == bntx_writer::Format::Rgba8 { [2, 3, 4, 5] } else { [2, 3, 4, 1] };
        let raw = bntx_writer::build_format(&sw, img.width, img.height, &img.rgba, true, channels, format);
        write_maybe_zs(&tex_dir.join(format!("{sw}.bntx.zs")), &raw)?;
        total_raw += raw.len();
        // The donor has no emission slot, so the light that bounces around the mall goes into
        // the albedo instead: a slightly warmer copy for faces under a roof, and brighter, warmer
        // ones around and under the skylight shafts, where the light gathers.
        for (suffix, gain) in [("AlbWarm", WARM_INDOOR), ("AlbHalo", WARM_HALO), ("AlbLit", WARM_LIT)] {
            let warm: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|p| [0, 1, 2, 3].map(|c| if c == 3 { p[3] } else { (p[c] as f32 * gain[c]).round().min(255.0) as u8 })).collect();
            let name = switch_tex_name(wii_name, suffix);
            let raw = bntx_writer::build_format(&name, img.width, img.height, &warm, true, channels, format);
            write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
            total_raw += raw.len();
        }
        if let Some(&(_, whole)) = METAL_TEXTURES.iter().find(|(n, _)| n == wii_name) {
            let (rgba, w, h) = metal_mix(&img.rgba, img.width, img.height, whole);
            let name = switch_tex_name(wii_name, "Mix");
            let raw = bntx_writer::build_with_channels(&name, w, h, &rgba, false, [2, 3, 1, 1]);
            write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
            total_raw += raw.len();
        }
        if *has_alpha {
            // Shipped cutout masks (`*_Msk.bntx.zs`) replicate R across R/G/B/A (`[2, 2, 2, 2]`).
            let mask: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|p| [p[3]; 4]).collect();
            let mask_name = switch_tex_name(wii_name, "Msk");
            let raw = bntx_writer::build_format(&mask_name, img.width, img.height, &mask, false, [2, 2, 2, 2], mask_format);
            write_maybe_zs(&tex_dir.join(format!("{mask_name}.bntx.zs")), &raw)?;
            total_raw += raw.len();
        }
        manifest.insert(
            wii_name.clone(),
            json!({
                "file": format!("Tex/{sw}.bntx.zs"),
                "has_alpha": has_alpha,
                "height": img.height,
                "raw_bytes": raw.len(),
                "source": source,
                "switch_name": sw,
                "width": img.width,
            }),
        );
    }
    // Neutral flat normal map (`[128, 128, 0, 255]`, `ch=[2,3,0,1]`) and surface-tailored PBR Mix
    // maps matching Mario Kart World's DriveRefreshUber channel layout (`R=roughness`, `G=metallic`).
    let flat_nrm = switch_tex_name("Flat", "Nrm");
    let flat_nrm_rgba = [128u8, 128, 0, 255].repeat(16 * 16);
    let raw_nrm = bntx_writer::build_with_channels(&flat_nrm, 16, 16, &flat_nrm_rgba, false, [2, 3, 0, 1]);
    write_maybe_zs(&tex_dir.join(format!("{flat_nrm}.bntx.zs")), &raw_nrm)?;
    total_raw += raw_nrm.len();

    for (label, rgba_px) in [
        ("Matte", [225u8, 0, 255, 255]),   // matte asphalt, stone, plaster, carpet, grass
        ("Tile", [140u8, 16, 255, 255]),   // satin mall tile floors, skylight glass, water
        ("Marble", [70u8, 0, 255, 255]),   // honed marble checker tiles, darker than key white
        ("PolishedMarble", [15u8, 0, 255, 255]), // the white high-polish marble on the fountain level
        ("Paint", [70u8, 40, 255, 255]),   // glossy car lacquer over metal
    ] {
        let name = switch_tex_name(label, "Mix");
        let rgba = rgba_px.repeat(16 * 16);
        let raw = bntx_writer::build_with_channels(&name, 16, 16, &rgba, false, [2, 3, 1, 1]);
        write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
        total_raw += raw.len();
    }

    // Unoccluded ambient occlusion for donors that take a per-model `_occ0` map instead of bake
    // lighting; shipped `_Occ` maps replicate red across all channels like masks.
    let white_occ = switch_tex_name("White", "Occ");
    let raw_occ = bntx_writer::build_with_channels(&white_occ, 16, 16, &[255u8; 16 * 16 * 4], false, [2, 2, 2, 2]);
    write_maybe_zs(&tex_dir.join(format!("{white_occ}.bntx.zs")), &raw_occ)?;
    total_raw += raw_occ.len();
    // No emission, for donors whose materials have an emission sampler.
    let black_emm = switch_tex_name("Black", "Emm");
    let raw_black = bntx_writer::build_with_channels(&black_emm, 16, 16, &[0u8, 0, 0, 255].repeat(16 * 16), true, [2, 3, 4, 1]);
    write_maybe_zs(&tex_dir.join(format!("{black_emm}.bntx.zs")), &raw_black)?;
    total_raw += raw_black.len();

    fs::write(tex_dir.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;
    println!("Wrote {} BNTX textures + PBR Nrm/Mix ({total_raw} raw bytes) to {}", manifest.len(), tex_dir.display());
    Ok(())
}

const MODEL_USAGE: &str = "usage: prop-actor model COURSE.brres OUT.bfres.zs FILE_NAME MODEL_NAME [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] \
[--kmp COURSE.kmp] [--skybox VRCORN.brres] [--escalator ESCALATOR.brres] [--prop ID=FILE.brres:MODEL[,MODEL...]]... [--romfs ROMFS] [--donor MODEL] [--material NAME] [--cutout-material NAME]";

/// `model COURSE.brres OUT.bfres.zs FILE_NAME MODEL_NAME [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] [options]`
///
/// Positions are scaled by `SCALE`. With an anchor, the model turns by YAW_DEG around Y and
/// moves so the Wii start point (KTPT, read from `--kmp`) lands on the anchor.
///
/// Every material copies one from a shipped model in ROMFS, because all materials share that
/// model's shader assignment. The Wii texture goes in the albedo sampler (`_a0`). Opaque
/// materials copy `--material` and alpha-tested ones copy `--cutout-material`, which also takes
/// the texture's alpha as a mask (`_msk0`) from `textures`. The default donor,
/// CmnObj_SignBoardWarioStadium000, has both and lights them without bake textures: its
/// materials take an ambient occlusion map (`_occ0`, white here) where bake-lit donors sample
/// `CmnTex_Replace_*` lightmaps that a new actor doesn't have.
/// A donor's model file; some objects ship only part variants (MissionGate has `_G`, `_M`, `_S`).
fn donor_file(romfs: &Path, name: &str) -> PathBuf {
    let dir = romfs.join("Model");
    let prefix = format!("{name}.{name}_");
    ["A", "G", "M", "S"]
        .iter()
        .map(|v| dir.join(format!("{prefix}{v}.bfres.zs")))
        .find(|p| p.exists())
        .or_else(|| {
            // Some actors only ship a variant model, such as `_Move`.
            let mut other: Vec<PathBuf> = fs::read_dir(&dir).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".bfres.zs") && !n.contains(".anim."))
            }).collect();
            other.sort();
            other.into_iter().next()
        })
        .unwrap_or_else(|| dir.join(format!("{prefix}A.bfres.zs")))
}

pub fn model(args: &[String]) -> Result<()> {
    let home = PathBuf::from(env::var("HOME")?);
    let mut kmp_path = None;
    let mut skybox_path = None;
    let mut escalator_path = None;
    let mut props: Vec<(u16, String, Vec<String>)> = vec![];
    let mut romfs = home.join("Games/MKW Dump/updates/917504/romfs");
    let mut donor_model = "CmnObj_SignBoardWarioStadium000".to_string();
    let mut material = "Mt_CmnTex_Stage_WarioStadium_A_WallContainerParts".to_string();
    let mut cutout = "Mt_CmnTex_Stage_WarioStadium_A_LargeSignboard".to_string();
    // Mt_Sun and the sky materials take their alpha from elsewhere; this one reads the albedo's.
    let mut glow_donor = "CmnObj_RainbowEffectPipe000".to_string();
    let mut glow = "Mt_Rainbow".to_string();
    let mut glass_donor = "CmnObj_MobshipDriveThru000".to_string();
    let mut glass = "Mt_Glass".to_string();
    let mut scroll_donor = "CmnObj_ElevatorDonkeyKong000".to_string();
    // Scrolls UV0, emits nothing, and takes exactly this model's vertex attributes.
    let mut scroll = "Mt_CmnTex_Stage_DonkeyKong_Wire_00".to_string();
    let mut pos = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !a.starts_with("--") {
            pos.push(a.as_str());
            continue;
        }
        let v = it.next().ok_or(MODEL_USAGE)?.clone();
        match a.as_str() {
            "--kmp" => kmp_path = Some(v),
            "--skybox" => skybox_path = Some(v),
            "--escalator" => escalator_path = Some(v),
            "--prop" => {
                let (id, rest) = v.split_once('=').ok_or(MODEL_USAGE)?;
                let (path, names) = rest.rsplit_once(':').ok_or(MODEL_USAGE)?;
                let id = u16::from_str_radix(id.trim_start_matches("0x"), 16)?;
                props.push((id, path.to_string(), names.split(',').map(str::to_string).collect()));
            }
            "--romfs" => romfs = v.into(),
            "--donor" => donor_model = v,
            "--material" => material = v,
            "--cutout-material" => cutout = v,
            "--glow-donor" => glow_donor = v,
            "--glow-material" => glow = v,
            "--glass-donor" => glass_donor = v,
            "--glass-material" => glass = v,
            "--scroll-donor" => scroll_donor = v,
            "--scroll-material" => scroll = v,
            _ => return Err(format!("unknown option {a}\n{MODEL_USAGE}").into()),
        }
    }
    let [src, out, file_name, model_name, rest @ ..] = &pos[..] else { return Err(MODEL_USAGE.into()) };
    let anchor: Option<Vec<f64>> = match rest.len() {
        0 => None,
        4 => Some(rest.iter().map(|v| v.parse()).collect::<std::result::Result<_, _>>()?),
        _ => return Err(MODEL_USAGE.into()),
    };

    let donor_path = romfs.join("Model").join(format!("{donor_model}.{donor_model}_A.bfres.zs"));
    let mut donor = Donor::load(&donor_path)?;
    let glow_path = donor_file(&romfs, &glow_donor);
    let glow_model = Donor::load(&glow_path)?;
    if !glow_model.materials.contains_key(&glow) {
        return Err(format!("{} has no material {glow}", glow_path.display()).into());
    }
    donor.extra.push(glow_model);
    if glow == "Mt_Rainbow" {
        // The rainbow pipe fades in by animating this opacity scale up from 0; held at 1, the
        // material blends by its albedo's alpha.
        donor.params.insert(glow.clone(), vec![(RAINBOW_OPACITY_PARAM, 1.0)]);
    }
    let glass_path = donor_file(&romfs, &glass_donor);
    let glass_model = Donor::load(&glass_path)?;
    if !glass_model.materials.contains_key(&glass) {
        return Err(format!("{} has no material {glass}", glass_path.display()).into());
    }
    donor.extra.push(glass_model);
    if glass == "Mt_Glass" {
        donor.params.insert(glass.clone(), vec![(GLASS_OPACITY_PARAM, GLASS_OPACITY)]);
    }
    let scroll_path = donor_file(&romfs, &scroll_donor);
    let scroll_model = Donor::load(&scroll_path)?;
    if !scroll_model.materials.contains_key(&scroll) {
        return Err(format!("{} has no material {scroll}", scroll_path.display()).into());
    }
    donor.extra.push(scroll_model);
    for name in [&material, &cutout] {
        if !donor.materials.contains_key(name) {
            let have: Vec<_> = donor.materials.keys().collect();
            return Err(format!("{} has no material {name}; it has {have:?}", donor_path.display()).into());
        }
    }

    let parsed_kmp = match &kmp_path {
        Some(p) => Some(kmp::parse(&fs::read(p)?)?),
        None => None,
    };
    let origin = match &parsed_kmp {
        Some(k) => k.start().ok_or("KMP has no KTPT start point")?,
        None => [0.0; 3],
    };
    let yaw = anchor.as_ref().map_or(0.0, |a| a[3].to_radians());
    let (c, s) = (yaw.cos(), yaw.sin());
    let place = |p: [f64; 3]| {
        let [x, y, z] = [0, 1, 2].map(|i| (p[i] - origin[i]) * SCALE[i]);
        let (x, z) = (c * x + s * z, -s * x + c * z);
        match &anchor {
            Some(a) => [x + a[0], y + a[1], z + a[2]],
            None => [x, y, z],
        }
    };
    let turn = |[x, y, z]: [f64; 3]| [c * x + s * z, y, -s * x + c * z];
    let flat_nrm = switch_tex_name("Flat", "Nrm");
    let matte_mix = switch_tex_name("Matte", "Mix");
    let tile_mix = switch_tex_name("Tile", "Mix");
    let marble_mix = switch_tex_name("Marble", "Mix");
    let polished_marble_mix = switch_tex_name("PolishedMarble", "Mix");
    let paint_mix = switch_tex_name("Paint", "Mix");

    let course = brres::load(&fs::read(src)?).map_err(|e| format!("{src}: {e}"))?;
    let course_mirrored = brres::mirror_axes(&course.models);
    let light = Lighting::new(&course, &place);
    let mut parts = vec![];
    // Floor faces (texture, Mix, corners, UVs) and the Wii boost strips, which are dressed in the
    // floor they stand on once every floor is known.
    let mut floor_tris: Vec<(String, String, [[f64; 3]; 3], [[f64; 2]; 3])> = vec![];
    let mut dash_tris: Vec<[[f64; 3]; 3]> = vec![];
    for m in &course.models {
        for (k, d) in m.draws.iter().enumerate() {
            let obj = m.objects.get(d.obj_id as usize).ok_or_else(|| format!("{}: no object {}", m.name, d.obj_id))?;
            let mat = m.materials.get(d.mat_id as usize).ok_or_else(|| format!("{}: no material {}", m.name, d.mat_id))?;
            if obj.indices.is_empty() {
                continue;
            }
            // The Wii skylight shafts (`spot_m`) blend by their texture's alpha, so they copy
            // `--glow-material`, which is translucent, takes its alpha from the albedo and glows
            // with the same texture.
            if mat.name == "spot_m" {
                let Some(t) = mat.textures.first() else { continue };
                let alb = switch_tex_name(t, "Alb");
                let mut indices = obj.indices.clone();
                let mut positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| place(p)).collect();
                let mut normals: Vec<[f64; 3]> = obj.normals.iter().map(|&n| turn(n)).collect();
                let mut uvs = obj.uvs.clone();
                let base = positions.len() as u32;
                for tri in obj.indices.chunks_exact(3) {
                    indices.extend([base + tri[0], base + tri[2], base + tri[1]]);
                }
                positions.extend_from_within(..);
                normals.extend(obj.normals.iter().map(|&n| turn([-n[0], -n[1], -n[2]])));
                uvs.extend_from_within(..);
                parts.push(Part {
                    name: format!("{}_{k}_{}", m.name, obj.name),
                    material: format!("{}_{k}", mat.name),
                    donor_material: glow.clone(),
                    textures: BTreeMap::from([("_a0".to_string(), alb.clone()), ("_e0".to_string(), alb)]),
                    positions,
                    normals,
                    uvs,
                    indices,
                });
                continue;
            }
            // Some Wii materials pair a whole-course shadowmap (`sh_shadow`, ~[0..1] UVs) with a
            // tiled albedo texture. Pick the non-shadow texture and whichever UV set (uv0 vs uv1)
            // carries the tiled albedo coordinates rather than the shadowmap.
            let layers: Vec<&str> = mat.textures.iter().map(String::as_str).collect();
            let has_shadow = layers.iter().any(|n| n.contains("shadow"));
            let tex = layers.iter().find(|n| !n.contains("shadow")).or(layers.first()).copied();
            let has_alpha = tex
                .and_then(|t| course.textures.get(t))
                .is_some_and(|t| t.has_alpha);
            // Any albedo with alpha is cut out: alpha-tested materials and road-marking decals
            // (`z_road_line_m`) that the Wii blends over the road and that would otherwise draw
            // their whole quad.
            // The fountain pool surface (`ef_sea`) is translucent on the Wii; cut it out with its wave
            // mask so the pool floor shows between the ripples.
            let is_pool = mat.name == "ef_sea";
            let is_cutout = has_alpha || is_pool;
            let mix_tex = match (tex, mat.name.as_str()) {
                (Some(t), _) if METAL_TEXTURES.iter().any(|(n, _)| *n == t) => switch_tex_name(t, "Mix"),
                // Both floors are marble: honed checker tiles, and the white high-polish marble that
                // the Wii draws in its floor-level glass material.
                (_, "yuka2_m") => marble_mix.clone(),
                (_, "glass_m") => polished_marble_mix.clone(),
                (_, "yuka1_m" | "water_m") => tile_mix.clone(),
                _ => matte_mix.clone(),
            };
            let mut textures = BTreeMap::new();
            textures.insert("_n0".to_string(), flat_nrm.clone());
            textures.insert("mix0".to_string(), mix_tex.clone());
            if let Some(t) = tex {
                textures.insert("_a0".to_string(), switch_tex_name(t, "Alb"));
                if is_cutout {
                    textures.insert("_msk0".to_string(), switch_tex_name(if is_pool { "ef_wave_indMip" } else { t }, "Msk"));
                }
            }
            let mut positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| place(p)).collect();
            let mut normals: Vec<[f64; 3]> = obj.normals.iter().map(|&n| turn(n)).collect();
            // With a `sh_shadow` lightmap, one UV set carries the whole-course lightmap (about one
            // unit across) and the other the tiled albedo, which spans more.
            let mut uvs = if has_shadow && obj.has_uv1 && uv_span(&obj.uv1) > uv_span(&obj.uvs) { obj.uv1.clone() } else { obj.uvs.clone() };
            if let Some(axes) = tex.and_then(|t| course_mirrored.get(t)) {
                for uv in &mut uvs {
                    for k in 0..2 {
                        if axes[k] {
                            uv[k] *= 0.5;
                        }
                    }
                }
            }
            let mut indices = obj.indices.clone();
            // Mario Kart World dash panels are smaller than the Wii boost strips. The strip's top
            // sits 3 cm low so a panel draws over it, and the rest fills the border around it.
            if mat.name == "ef_dushBoard" {
                for (p, n) in positions.iter_mut().zip(&normals) {
                    if n[1] > 0.5 {
                        p[1] -= 0.03;
                    }
                }
            }
            if tex == Some("sh_decoration2") && obj.has_uv1 {
                let mut signs = Vec::new();
                for tri in indices.chunks_exact(3) {
                    if tri.iter().all(|&i| {
                        let [u, v] = obj.uv1[i as usize];
                        u.rem_euclid(1.0) <= 0.51 && (0.51..=1.0).contains(&v)
                    }) {
                        let p = [0, 1, 2].map(|a| tri.iter().map(|&i| positions[i as usize][a]).sum::<f64>() / 3.0);
                        signs.push(p);
                    }
                }
                let upper: Vec<_> = signs.iter().filter(|p| signs.iter().any(|q|
                    (p[0] - q[0]).hypot(p[2] - q[2]) < 0.03 && p[1] - q[1] > 8.0
                )).collect();
                indices = indices.chunks_exact(3).filter(|tri| {
                    let p = [0, 1, 2].map(|a| tri.iter().map(|&i| positions[i as usize][a]).sum::<f64>() / 3.0);
                    !upper.iter().any(|q| (p[0]-q[0]).hypot(p[2]-q[2]) < 12.0 && (p[1]-q[1]).abs() < 4.0)
                }).flatten().copied().collect();
            }
            if is_pool {
                // The Wii tiles the wave layers 16 to 20 times per UV unit through texture SRTs.
                for uv in &mut uvs {
                    *uv = [uv[0] * 16.0, uv[1] * 16.0];
                }
            }

            // Skylights and shop windows draw in the shipped `--glass-material`, which casts no
            // shadow, so the sun reaches the floors under them. The painted skies (`keshiki_m`) the
            // Wii lays over its skylights become the same glass, with the real sky behind it.
            if mat.name == "glass_m" || mat.name == "keshiki_m" {
                let (sky, rest): (Vec<&[u32]>, Vec<&[u32]>) = indices.chunks_exact(3).partition(|t| {
                    let v = [0, 1, 2].map(|k| positions[t[k] as usize]);
                    is_clear_glass(&mat.name, v) || is_painted_sky(&mat.name, v)
                });
                if !sky.is_empty() {
                    let tris: Vec<u32> = sky.concat();
                    let (positions, normals, uvs, indices) = subset(&positions, &normals, &uvs, &tris);
                    parts.push(Part {
                        name: format!("{}_{k}_{}_clear", m.name, obj.name),
                        material: format!("{}_{k}_clear", mat.name),
                        donor_material: glass.clone(),
                        textures: BTreeMap::new(),
                        positions,
                        normals,
                        uvs,
                        indices,
                    });
                }
                indices = rest.concat();
            }
            // The Wii mall is single-sided, built to be seen from inside, and Mario Kart World's
            // sun shadow pass culls the faces turned away from the sun, so roofs and walls let
            // sunlight in. Roofs and walls get a reversed copy 2 cm behind them that blocks it.
            // Floors face the sun already, and a copy right under them would shadow them.
            if !is_pool {
                let mut back_ix = vec![];
                for tri in indices.chunks_exact(3) {
                    let [a, b, c] = [0, 1, 2].map(|k| positions[tri[k] as usize]);
                    let n = face_normal(a, b, c);
                    if n[1] >= 0.3 {
                        continue;
                    }
                    for k in [0, 2, 1] {
                        let i = tri[k] as usize;
                        let p = positions[i];
                        back_ix.push(positions.len() as u32);
                        positions.push([p[0] - 0.02 * n[0], p[1] - 0.02 * n[1], p[2] - 0.02 * n[2]]);
                        let vn = normals[i];
                        normals.push([-vn[0], -vn[1], -vn[2]]);
                        uvs.push(uvs[i]);
                    }
                }
                indices.extend(back_ix);
            }

            if is_pool {
                // `ef_sea` also holds the open sea past the parking lot, level with the lot floor
                // (more than 50 m across). Grass ground (`ground_rects`) replaces it, as the course
                // stands in for Moo Moo Meadows, whose fields surround it in free roam.
                indices = indices
                    .chunks_exact(3)
                    .filter(|tri| {
                        let xs = tri.iter().map(|&i| positions[i as usize][0]);
                        xs.clone().fold(f64::MIN, f64::max) - xs.fold(f64::MAX, f64::min) <= 50.0
                    })
                    .flatten()
                    .copied()
                    .collect();

            }
            // The Wii boost strip is a rainbow box under the pad; Mario Kart World's dash panel
            // sits on its top, and the rest takes the floor around it.
            if mat.name == "ef_dushBoard" {
                dash_tris.extend(indices.chunks_exact(3).map(|t| [0, 1, 2].map(|k| positions[t[k] as usize])));
                continue;
            }
            if let (Some(t), false) = (tex, is_cutout) {
                for tri in indices.chunks_exact(3) {
                    let c = [0, 1, 2].map(|k| positions[tri[k] as usize]);
                    if face_normal(c[0], c[1], c[2])[1] > 0.9 {
                        floor_tris.push((t.to_string(), mix_tex.clone(), c, [0, 1, 2].map(|k| uvs[tri[k] as usize])));
                    }
                }
            }
            // Split by how the face is lit, each share with its own albedo.
            let mut shares: [Vec<u32>; 4] = Default::default();
            for tri in indices.chunks_exact(3) {
                let c = [0, 1, 2].map(|a| tri.iter().map(|&i| positions[i as usize][a]).sum::<f64>() / 3.0);
                shares[light.class(c) as usize].extend_from_slice(tri);
            }
            for (class, tris) in shares.iter().enumerate() {
                if tris.is_empty() {
                    continue;
                }
                let mut textures = textures.clone();
                if let (1..=3, Some(t)) = (class, tex) {
                    textures.insert("_a0".to_string(), switch_tex_name(t, ["", "AlbWarm", "AlbHalo", "AlbLit"][class]));
                }
                let (positions, normals, uvs, indices) = subset(&positions, &normals, &uvs, tris);
                let suffix = ["_out", "", "_halo", "_lit"][class];
                parts.push(Part {
                    name: format!("{}_{k}_{}{suffix}", m.name, obj.name),
                    material: format!("{}_{k}{suffix}", mat.name),
                    donor_material: if is_cutout { cutout.clone() } else { material.clone() },
                    textures,
                    positions,
                    normals,
                    uvs,
                    indices,
                });
            }
        }
    }
    let mut dressed: BTreeMap<(String, u8), Part> = BTreeMap::new();
    for tri in &dash_tris {
        let c = [0, 1, 2].map(|a| tri.iter().map(|p| p[a]).sum::<f64>() / 3.0);
        let Some((tex, mix, fp, fuv)) = floor_under(&floor_tris, c) else { continue };
        let class = light.class(c);
        let part = dressed.entry((tex.clone(), class)).or_insert_with(|| {
            let suffix = ["_out", "", "_halo", "_lit"][class as usize];
            let name = format!("dash_{tex}{suffix}");
            let mut textures = BTreeMap::new();
            textures.insert("_n0".to_string(), flat_nrm.clone());
            textures.insert("mix0".to_string(), mix.clone());
            textures.insert("_a0".to_string(), switch_tex_name(tex, ["Alb", "AlbWarm", "AlbHalo", "AlbLit"][class as usize]));
            Part { name: name.clone(), material: name, donor_material: material.clone(), textures, positions: vec![], normals: vec![], uvs: vec![], indices: vec![] }
        });
        let n = face_normal(tri[0], tri[1], tri[2]);
        let base = part.positions.len() as u32;
        for p in tri {
            part.positions.push(*p);
            part.normals.push(n);
            part.uvs.push(floor_uv(fp, fuv, *p));
        }
        part.indices.extend([base, base + 1, base + 2]);
    }
    parts.extend(dressed.into_values());
    if let Some(kp) = &kmp_path {
        let kcl_tris = kcl::parse(&fs::read(Path::new(kp).with_file_name("course.kcl"))?)?;
        let (mut positions, mut uvs) = (vec![], vec![]);
        for [x0, z0, x1, z1] in ground_rects(&kcl_tris) {
            for [x, z] in [[x0, z0], [x0, z1], [x1, z1], [x0, z0], [x1, z1], [x1, z0]] {
                positions.push(place([x, GROUND_Y, z]));
                uvs.push([(x - x0) / GROUND_TILE, (z - z0) / GROUND_TILE]);
            }
        }
        let mut textures = BTreeMap::new();
        textures.insert("_n0".to_string(), flat_nrm.clone());
        textures.insert("mix0".to_string(), matte_mix.clone());
        textures.insert("_a0".to_string(), switch_tex_name("sh_grass", "Alb"));
        parts.push(Part {
            name: "ground".to_string(),
            material: "ground_m".to_string(),
            donor_material: material.clone(),
            textures,
            normals: vec![turn([0.0, 1.0, 0.0]); positions.len()],
            indices: (0..positions.len() as u32).collect(),
            positions,
            uvs,
        });
    }
    if let (Some(esc_path), Some(k)) = (&escalator_path, &parsed_kmp) {
        let esc = brres::load(&fs::read(esc_path)?).map_err(|e| format!("{esc_path}: {e}"))?;
        if let Some(m) = esc.models.iter().find(|m| m.name == "escalator").or(esc.models.first()) {
            let mut esc_idx = 0usize;
            for row in k.rows("GOBJ") {
                let id = row["id"][0] as u16;
                if id != 0x025E && id != 0x0260 {
                    continue;
                }
                let gpos = kmp::vec3(row, "pos");
                let grot = kmp::vec3(row, "rot");
                let gscale = kmp::vec3(row, "scale");
                let ry = grot[1].to_radians();
                let (rc, rs) = (ry.cos(), ry.sin());
                // `0x0260` (`escalator_group`) spawns two side-by-side belts flanking the center divider;
                // `0x025e` spawns a single center belt.
                for (lane, &(x_off, x_scale)) in escalator_lanes(id).iter().enumerate() {
                    // Each lane's belt speed, positive running uphill; the route climbs the pair at
                    // (-15646, -12900), whose first lane is 700, and descends the -700 single belt.
                    let up = row["settings"].get(1 + 2 * lane).is_none_or(|&v| v as u16 as i16 >= 0);
                    for (dk, d) in m.draws.iter().enumerate() {
                        let obj = &m.objects[d.obj_id as usize];
                        let mat = &m.materials[d.mat_id as usize];
                        if obj.indices.is_empty() {
                            continue;
                        }
                        let (positions, normals, uvs, indices) = extend_escalator(obj);
                        let mut textures = BTreeMap::new();
                        textures.insert("_n0".to_string(), flat_nrm.clone());
                        textures.insert("mix0".to_string(), switch_tex_name(ESCALATOR_TEX, "Mix"));
                        if let Some(t) = mat.textures.first() {
                            textures.insert("_a0".to_string(), switch_tex_name(t, "AlbWarm"));
                        }
                        let xform_p = |p: [f64; 3]| {
                            let [sx, sy, sz] = [(p[0] * x_scale + x_off) * gscale[0], p[1] * gscale[1], p[2] * gscale[2]];
                            let (wx, wz) = (rc * sx + rs * sz, -rs * sx + rc * sz);
                            place([gpos[0] + wx, gpos[1] + sy, gpos[2] + wz])
                        };
                        let xform_n = |n: [f64; 3]| {
                            let (wx, wz) = (rc * n[0] + rs * n[2], -rs * n[0] + rc * n[2]);
                            turn([wx, n[1], wz])
                        };
                        // Mario Kart World has no moving ground, so the steps stay put and their treads
                        // scroll instead, with `--scroll-material`, whose UV0 follows the model's
                        // ShapeUVAnim. Treads share rows 0.02-0.67 of the atlas with the risers, so
                        // they get a one-step texture of their own that repeats cleanly.
                        let (treads, risers): (Vec<&[u32]>, Vec<&[u32]>) = indices.chunks_exact(3).partition(|t| {
                            let [a, b, c] = [0, 1, 2].map(|k| positions[t[k] as usize]);
                            let (e1, e2) = ([0, 1, 2].map(|k| b[k] - a[k]), [0, 1, 2].map(|k| c[k] - a[k]));
                            let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                            n[1] > 0.5 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
                        });
                        let corners: Vec<u32> = treads.concat();
                        let tread_v = |v: f64| {
                            let t = ((v - ESCALATOR_TREAD_V[0]) / (ESCALATOR_TREAD_V[1] - ESCALATOR_TREAD_V[0])).clamp(0.0, 1.0);
                            if up { t } else { 1.0 - t }
                        };
                        let tread_tex = BTreeMap::from([
                            ("_a0".to_string(), switch_tex_name(ESCALATOR_TREAD, "AlbWarm")),
                            ("_n0".to_string(), flat_nrm.clone()),
                            ("mix0".to_string(), switch_tex_name(ESCALATOR_TEX, "Mix")),
                        ]);
                        parts.push(Part {
                            name: format!("esc_{esc_idx}_{dk}_{}_tread", obj.name),
                            material: format!("esc_{esc_idx}_{dk}_{}_tread", mat.name),
                            donor_material: scroll.clone(),
                            textures: tread_tex,
                            positions: corners.iter().map(|&i| xform_p(positions[i as usize])).collect(),
                            normals: corners.iter().map(|&i| xform_n(normals[i as usize])).collect(),
                            uvs: corners.iter().map(|&i| { let [u, v] = uvs[i as usize]; [u, tread_v(v)] }).collect(),
                            indices: (0..corners.len() as u32).collect(),
                        });
                        parts.push(Part {
                            name: format!("esc_{esc_idx}_{dk}_{}", obj.name),
                            material: format!("esc_{esc_idx}_{dk}_{}", mat.name),
                            donor_material: material.clone(),
                            textures,
                            positions: positions.iter().map(|&p| xform_p(p)).collect(),
                            normals: normals.iter().map(|&n| xform_n(n)).collect(),
                            uvs,
                            indices: risers.concat(),
                        });
                    }
                    esc_idx += 1;
                }
            }
        }
    }
    // Scenery the Wii places as objects: each `--prop ID=FILE.brres:MODEL[,MODEL...]` puts the
    // model at every GOBJ with that id, cycling through the models listed, lit like the course
    // around it. They stand still and have no collision; the balloon (`0x0160`) spins on the Wii.
    if let Some(k) = &parsed_kmp {
        // One part per prop material and lighting level: the game culls a small shape on its own
        // when the camera comes near, so each tree or car would vanish up close.
        let mut merged: BTreeMap<String, Part> = BTreeMap::new();
        for (id, path, names) in &props {
            let archive = brres::load(&fs::read(path)?).map_err(|e| format!("{path}: {e}"))?;
            let mirrored = brres::mirror_axes(&archive.models);
            let models: Vec<&brres::Model> = names
                .iter()
                .map(|n| archive.models.iter().find(|m| &m.name == n).ok_or_else(|| format!("{path}: no model {n}")))
                .collect::<std::result::Result<_, _>>()?;
            let rows: Vec<_> = k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == *id).collect();
            if let Some(r) = rows.first() {
                println!("prop {id:#06x}: {} placed, first at {:?}", rows.len(), place(kmp::vec3(r, "pos")).map(|v| v.round()));
            }
            for (gi, row) in rows.into_iter().enumerate() {
                let m = models[gi % models.len()];
                let gpos = kmp::vec3(row, "pos");
                let gscale = kmp::vec3(row, "scale");
                let [rx, ry, rz] = kmp::vec3(row, "rot").map(f64::to_radians);
                // Rotate about X, then Y, then Z.
                let rot = |v: [f64; 3]| {
                    let (y1, z1) = (v[1] * rx.cos() - v[2] * rx.sin(), v[1] * rx.sin() + v[2] * rx.cos());
                    let (x2, z2) = (v[0] * ry.cos() + z1 * ry.sin(), -v[0] * ry.sin() + z1 * ry.cos());
                    [x2 * rz.cos() - y1 * rz.sin(), x2 * rz.sin() + y1 * rz.cos(), z2]
                };
                // Light the prop from a few metres above its origin, which sits below the ground.
                let [ox, oy, oz] = place(gpos);
                let class = light.class([ox, oy + 3.0, oz]);
                for (dk, d) in m.draws.iter().enumerate() {
                    let obj = &m.objects[d.obj_id as usize];
                    let mat = &m.materials[d.mat_id as usize];
                    let Some(t) = mat.textures.first() else { continue };
                    if obj.indices.is_empty() {
                        continue;
                    }
                    let has_alpha = archive.textures.get(t).is_some_and(|x| x.has_alpha);
                    let mut textures = BTreeMap::new();
                    textures.insert("_n0".to_string(), flat_nrm.clone());
                    textures.insert("mix0".to_string(), if t == "sh_car" { paint_mix.clone() } else { matte_mix.clone() });
                    textures.insert("_a0".to_string(), switch_tex_name(t, ["Alb", "AlbWarm", "AlbHalo", "AlbLit"][class as usize]));
                    if has_alpha {
                        textures.insert("_msk0".to_string(), switch_tex_name(t, "Msk"));
                    }
                    let mut uvs = obj.uvs.clone();
                    if let Some(axes) = mirrored.get(t) {
                        for uv in &mut uvs {
                            for a in 0..2 {
                                if axes[a] {
                                    uv[a] *= 0.5;
                                }
                            }
                        }
                    }
                    let key = format!("prop_{id:04x}_{dk}_{}{}", mat.name, ["_out", "", "_halo", "_lit"][class as usize]);
                    let part = merged.entry(key.clone()).or_insert_with(|| Part {
                        name: key.clone(),
                        material: key,
                        donor_material: if has_alpha { cutout.clone() } else { material.clone() },
                        textures,
                        positions: vec![],
                        normals: vec![],
                        uvs: vec![],
                        indices: vec![],
                    });
                    let base = part.positions.len() as u32;
                    part.positions.extend(obj.positions.iter().map(|p| {
                        let v = rot([p[0] * gscale[0], p[1] * gscale[1], p[2] * gscale[2]]);
                        place([gpos[0] + v[0], gpos[1] + v[1], gpos[2] + v[2]])
                    }));
                    part.normals.extend(obj.normals.iter().map(|&n| turn(rot(n))));
                    part.uvs.extend(uvs);
                    part.indices.extend(obj.indices.iter().map(|i| i + base));
                }
            }
        }
        parts.extend(merged.into_values());
    }
    if let Some(sb_path) = &skybox_path {
        let anchor_pos = match &anchor {
            Some(a) => [a[0], a[1], a[2]],
            None => [0.0; 3],
        };
        let cx = anchor_pos[0];
        let cz = anchor_pos[2];
        let base_y = anchor_pos[1] - 120.0;
        let sky_scale = 0.35;
        let sky = brres::load(&fs::read(sb_path)?).map_err(|e| format!("{sb_path}: {e}"))?;
        for m in &sky.models {
            for (k, d) in m.draws.iter().enumerate() {
                let obj = m.objects.get(d.obj_id as usize).ok_or_else(|| format!("{}: no object {}", m.name, d.obj_id))?;
                let mat = m.materials.get(d.mat_id as usize).ok_or_else(|| format!("{}: no material {}", m.name, d.mat_id))?;
                if obj.indices.is_empty() {
                    continue;
                }
                let mut textures = BTreeMap::new();
                textures.insert("_n0".to_string(), flat_nrm.clone());
                textures.insert("mix0".to_string(), matte_mix.clone());
                if let Some(t) = mat.textures.first() {
                    textures.insert("_a0".to_string(), switch_tex_name(t, "Alb"));
                }
                let positions: Vec<[f64; 3]> = obj
                    .positions
                    .iter()
                    .map(|&p| {
                        let (x, z) = (p[0] * sky_scale, p[2] * sky_scale);
                        let (rx, rz) = (c * x + s * z, -s * x + c * z);
                        [cx + rx, base_y + p[1] * sky_scale, cz + rz]
                    })
                    .collect();
                parts.push(Part {
                    name: format!("sky_{}_{k}_{}", m.name, obj.name),
                    material: format!("sky_{}_{k}", mat.name),
                    donor_material: material.clone(),
                    textures,
                    positions,
                    normals: obj.normals.iter().map(|&n| turn(n)).collect(),
                    uvs: obj.uvs.clone(),
                    indices: obj.indices.clone(),
                });
            }
        }
    }
    let white_occ = switch_tex_name("White", "Occ");
    let black_emm = switch_tex_name("Black", "Emm");
    for p in &mut parts {
        // Parts fill every sampler the main donor's materials have; materials copied from the
        // other donors take the ones they have, and emit nothing.
        let samplers = donor.samplers(&p.donor_material);
        p.textures.retain(|k, _| samplers.contains(k));
        for (s, tex) in [("_occ0", &white_occ), ("_e0", &black_emm)] {
            if samplers.iter().any(|x| x == s) {
                p.textures.entry(s.to_string()).or_insert_with(|| tex.clone());
            }
        }
    }
    let raw = bfres_writer::build(file_name, model_name, &parts, &donor)?;
    write_maybe_zs(Path::new(out), &raw)?;
    let verts: usize = parts.iter().map(|p| p.positions.len()).sum();
    let tris = |suffix: &str| parts.iter().filter(|p| p.material.ends_with(suffix)).map(|p| p.indices.len() / 3).sum::<usize>();
    println!(
        "wrote {out}: {} parts, {verts} vertices, {} bytes before zstd, open-air/lit faces {}/{}",
        parts.len(),
        raw.len(),
        tris("_out"),
        tris("_lit")
    );
    Ok(())
}

const COLLISION_USAGE: &str = "usage: prop-actor collision COURSE.kcl OUT.bphsh.zs [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] \
[--kmp COURSE.kmp] [--escalator-kcl ESCALATOR.kcl] [--donor DONOR.bphsh.zs]";

/// `collision COURSE.kcl OUT.bphsh.zs [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] [--kmp COURSE.kmp] [--escalator-kcl ESCALATOR.kcl] [--donor DONOR.bphsh.zs]`
///
/// Convert a Mario Kart Wii KCL file into a Switch 2 `.bphsh[.zs]` Phive `hknpMeshShape` using
/// the exact same scale, KMP start-point anchor and yaw transform as `model`.
pub fn collision(args: &[String]) -> Result<()> {
    let home = PathBuf::from(env::var("HOME")?);
    let mut kmp_path = None;
    let mut esc_kcl_path = None;
    let mut donor_path = home.join("Games/GBAPeachCircuit/romfs/Phive/Shape/Dcc/CmnObj_CTrkPart000_A.Nin_Ounce_NVN2.bphsh.zs");
    let mut pos = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !a.starts_with("--") {
            pos.push(a.as_str());
            continue;
        }
        let v = it.next().ok_or(COLLISION_USAGE)?.clone();
        match a.as_str() {
            "--kmp" => kmp_path = Some(v),
            "--escalator-kcl" => esc_kcl_path = Some(v),
            "--donor" => donor_path = v.into(),
            _ => return Err(format!("unknown option {a}\n{COLLISION_USAGE}").into()),
        }
    }
    let [src, out, rest @ ..] = &pos[..] else { return Err(COLLISION_USAGE.into()) };
    let anchor: Option<Vec<f64>> = match rest.len() {
        0 => None,
        4 => Some(rest.iter().map(|v| v.parse()).collect::<std::result::Result<_, _>>()?),
        _ => return Err(COLLISION_USAGE.into()),
    };

    let parsed_kmp = match &kmp_path {
        Some(p) => Some(kmp::parse(&fs::read(p)?)?),
        None => None,
    };
    let origin = match &parsed_kmp {
        Some(k) => k.start().ok_or("KMP has no KTPT start point")?,
        None => [0.0; 3],
    };
    let yaw = anchor.as_ref().map_or(0.0, |a| a[3].to_radians());
    let (c, s) = (yaw.cos(), yaw.sin());
    let place = |p: [f64; 3]| {
        let [x, y, z] = [0, 1, 2].map(|i| (p[i] - origin[i]) * SCALE[i]);
        let (x, z) = (c * x + s * z, -s * x + c * z);
        match &anchor {
            Some(a) => [x + a[0], y + a[1], z + a[2]],
            None => [x, y, z],
        }
    };

    let kcl_tris = kcl::parse(&fs::read(src)?)?;
    let mut tris = Vec::with_capacity(kcl_tris.len());
    let (mut n_road, mut n_off, mut n_wall, mut n_boost, mut n_skip) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut start_floor_y: Option<f64> = None;
    let mut item_walls: Vec<CollisionTri> = vec![];
    let fountains: Vec<_> = parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] == 11.0).map(|r| kmp::vec3(r, "pos")).collect();
    for t in &kcl_tris {
        let basin = t.flag == 0x0042 && fountains.iter().any(|p| t.v.iter().all(|v|
            (v[0] - p[0]).hypot(v[2] - p[2]) * SCALE[0] < 15.0 && (v[1] - p[1]).abs() * SCALE[1] < 4.0
        ));
        let tag = match if basin { Some(kcl::Surface::Road) } else { kcl::classify(t.flag) } {
            Some(kcl::Surface::Road) => {
                n_road += 1;
                0
            }
            Some(kcl::Surface::OffRoad) => {
                n_off += 1;
                1
            }
            // Invisible walls (type 0x0d) keep the unridable wall so karts can't ride the course edge.
            // Sloped walls (curbs and coves where a wall meets the floor) are unridable too: a wall
            // ride on a slope launches the kart into the air.
            Some(kcl::Surface::Wall) => {
                n_wall += 1;
                if t.flag & 0x1f == 0x0d || is_sloped_wall(&t.v) { 2 } else { 5 }
            }
            Some(kcl::Surface::Boost) => {
                n_boost += 1;
                3
            }
            // Item-only walls (type 0x0e) are kept aside: the ones shaped like pillars become solid.
            None if t.flag & 0x1f == 0x0e => {
                item_walls.push(CollisionTri { v: [place(t.v[0]), place(t.v[1]), place(t.v[2])], tag: 4 });
                continue;
            }
            None => {
                n_skip += 1;
                continue;
            }
        };
        let v = [place(t.v[0]), place(t.v[1]), place(t.v[2])];
        if tag == 0 {
            let cx = (v[0][0] + v[1][0] + v[2][0]) / 3.0;
            let cz = (v[0][2] + v[1][2] + v[2][2]) / 3.0;
            let cy = (v[0][1] + v[1][1] + v[2][1]) / 3.0;
            if cx.abs() < 15.0 && cz.abs() < 15.0 {
                start_floor_y = Some(start_floor_y.map_or(cy, |cur| cur.min(cy)));
            }
        }
        tris.push(CollisionTri { v, tag });
    }
    let mut n_ground = 0usize;
    for [x0, z0, x1, z1] in ground_rects(&kcl_tris) {
        let [a, b, c, d] = [[x0, z0], [x0, z1], [x1, z1], [x1, z0]].map(|[x, z]| place([x, GROUND_Y, z]));
        tris.push(CollisionTri { v: [a, b, c], tag: 1 });
        tris.push(CollisionTri { v: [a, c, d], tag: 1 });
        n_ground += 2;
    }
    let (mut n_pole, mut n_pillars) = tag_pillars(&mut tris);
    // The Wii lets karts through some pillars (item-only walls); make them solid poles too.
    let solid = pillar_groups(&item_walls, |_| true);
    n_skip += item_walls.len() - solid.iter().map(Vec::len).sum::<usize>();
    n_pillars += solid.len();
    for g in solid {
        n_pole += g.len();
        tris.extend(g.into_iter().map(|i| item_walls[i]));
    }
    let mut n_esc = 0usize;
    if let (Some(ek_path), Some(k)) = (&esc_kcl_path, &parsed_kmp) {
        let esc_tris = kcl::parse(&fs::read(ek_path)?)?;
        for row in k.rows("GOBJ") {
            let id = row["id"][0] as u16;
            if id != 0x025E && id != 0x0260 {
                continue;
            }
            let gpos = kmp::vec3(row, "pos");
            let grot = kmp::vec3(row, "rot");
            let gscale = kmp::vec3(row, "scale");
            let ry = grot[1].to_radians();
            let (rc, rs) = (ry.cos(), ry.sin());
            // Tag all escalator belts as Phive boost (tag 3) so players smoothly climb and descend.
            let esc_tag = 3u16;
            for &(x_off, x_scale) in escalator_lanes(id) {
                let xform = |p: [f64; 3]| {
                    let [sx, sy, sz] = [(p[0] * x_scale + x_off) * gscale[0], p[1] * gscale[1], p[2] * gscale[2]];
                    let (wx, wz) = (rc * sx + rs * sz, -rs * sx + rc * sz);
                    place([gpos[0] + wx, gpos[1] + sy, gpos[2] + wz])
                };
                for t in &esc_tris {
                    let tag = match kcl::classify(t.flag) {
                        Some(kcl::Surface::Wall) => 5,
                        Some(_) => esc_tag,
                        None => continue,
                    };
                    tris.push(CollisionTri { v: [xform(t.v[0]), xform(t.v[1]), xform(t.v[2])], tag });
                    n_esc += 1;
                }
            }
        }
    }
    let donor_raw = read_file(&donor_path)?;
    let raw = phive_writer::build_bphsh(&donor_raw, &tris)?;
    write_maybe_zs(Path::new(out), &raw)?;
    println!(
        "wrote {out}: {} tris (road={n_road} offroad={n_off} wall={n_wall} boost={n_boost} pole={n_pole} in {n_pillars} pillars, esc={n_esc} ground={n_ground} skipped={n_skip}), {} bytes before zstd, start floor y={start_floor_y:?}",
        tris.len(),
        raw.len()
    );
    Ok(())
}

/// Retag free-standing pillars and poles (walls whose connected upright faces stay within a
/// narrow footprint) as tag 4, so a jump into one bounces the kart off with a trick. Returns the
/// number of triangles and pillars retagged.
fn tag_pillars(tris: &mut [CollisionTri]) -> (usize, usize) {
    let groups = pillar_groups(tris, |t| t.tag == 5);
    for &i in groups.iter().flatten() {
        tris[i].tag = 4;
    }
    (groups.iter().map(Vec::len).sum(), groups.len())
}

/// Groups of upright `wanted` triangles that share vertices and form a pillar: a footprint at
/// most 14 m across with faces on more than one side, at least 3 m tall.
pub fn pillar_groups(tris: &[CollisionTri], wanted: impl Fn(&CollisionTri) -> bool) -> Vec<Vec<usize>> {
    upright_groups(tris, wanted).into_iter().filter(|(_, [wx, wz, h])| wx.max(*wz) <= PILLAR_WIDTH && wx.min(*wz) > 0.3 && *h >= PILLAR_HEIGHT).map(|(g, _)| g).collect()
}

const PILLAR_WIDTH: f64 = 14.0;
const PILLAR_HEIGHT: f64 = 3.0;

/// Upright groups a little too wide to count as pillars, with their size, for tuning.
pub fn near_pillars(tris: &[CollisionTri], wanted: impl Fn(&CollisionTri) -> bool) -> Vec<(Vec<usize>, [f64; 3])> {
    upright_groups(tris, wanted).into_iter().filter(|(_, [wx, wz, h])| { let w = wx.max(*wz); w > PILLAR_WIDTH && w <= 25.0 && wx.min(*wz) > 0.3 && *h >= PILLAR_HEIGHT }).collect()
}

/// Connected groups of upright `wanted` triangles with their x, z and height spans.
fn upright_groups(tris: &[CollisionTri], wanted: impl Fn(&CollisionTri) -> bool) -> Vec<(Vec<usize>, [f64; 3])> {
    let upright: Vec<usize> = (0..tris.len())
        .filter(|&i| {
            let [a, b, c] = tris[i].v;
            let (e1, e2) = ([0, 1, 2].map(|k| b[k] - a[k]), [0, 1, 2].map(|k| c[k] - a[k]));
            let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            wanted(&tris[i]) && l > 1e-9 && (n[1] / l).abs() < 0.3
        })
        .collect();
    let mut parent: Vec<usize> = (0..upright.len()).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut owner: BTreeMap<[i64; 3], usize> = BTreeMap::new();
    for (k, &i) in upright.iter().enumerate() {
        for v in tris[i].v {
            let key = v.map(|x| (x * 100.0).round() as i64);
            match owner.get(&key) {
                Some(&o) => {
                    let (ra, rb) = (find(&mut parent, o), find(&mut parent, k));
                    parent[ra] = rb;
                }
                None => {
                    owner.insert(key, k);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for k in 0..upright.len() {
        let r = find(&mut parent, k);
        groups.entry(r).or_default().push(upright[k]);
    }
    // A lone flat wall panel is narrow too, so callers require both horizontal spans.
    groups
        .into_values()
        .map(|members| {
            let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
            for &i in &members {
                for v in tris[i].v {
                    for k in 0..3 {
                        lo[k] = lo[k].min(v[k]);
                        hi[k] = hi[k].max(v[k]);
                    }
                }
            }
            let size = [hi[0] - lo[0], hi[2] - lo[2], hi[1] - lo[1]];
            (members, size)
        })
        .collect()
}

/// `kmp COURSE.kmp`: section counts, the enemy route's extents and the start point.
pub fn kmp_report(args: &[String]) -> Result<()> {
    let [path] = args else { return Err("usage: prop-actor kmp COURSE.kmp".into()) };
    let k = kmp::parse(&fs::read(path)?)?;
    for (magic, s) in &k.sections {
        let n = match s {
            kmp::Section::Rows(r) => r.len(),
            kmp::Section::Count(n) => *n as usize,
        };
        println!("{magic} {n}");
    }
    for (i, r) in k.rows("CKPH").iter().enumerate() {
        println!("CKPH {i}: start {:?} length {:?} prev {:?} next {:?}", r["start"], r["length"], r["prev"], r["next"]);
    }
    let (lo, hi) = kmp::extents(k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")));
    println!("ENPT extents min {lo:?} max {hi:?}");
    if let Some(r) = k.rows("KTPT").first() {
        println!("start pos {:?} rot {:?}", kmp::vec3(r, "pos"), kmp::vec3(r, "rot"));
    }
    let mut gobj: BTreeMap<u16, usize> = BTreeMap::new();
    for r in k.rows("GOBJ") {
        *gobj.entry(r["id"][0] as u16).or_default() += 1;
    }
    if !gobj.is_empty() {
        println!("GOBJ ids (hex -> count):");
        for (id, cnt) in gobj {
            println!("  {id:#06x} ({id:4}) x {cnt}");
        }
    }
    Ok(())
}

fn byml_vec3(b: Option<&Byml>) -> Option<[f64; 3]> {
    match b? {
        Byml::Array(a) if a.len() == 3 => Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?]),
        Byml::Map(m) => Some([m.get("X")?.as_f64()?, m.get("Y")?.as_f64()?, m.get("Z")?.as_f64()?]),
        _ => None,
    }
}

/// `scale WII.kmp COURSE.bcett.byml.zs`: compare a Wii enemy route with a Mario Kart World
/// lap path, to find the scale and offset Nintendo used when porting the course.
pub fn scale(args: &[String]) -> Result<()> {
    let [wii_path, course_path] = args else { return Err("usage: prop-actor scale WII.kmp COURSE.bcett.byml.zs".into()) };
    let wii = kmp::parse(&fs::read(wii_path)?)?;
    let (course, _) = byml::from_bytes(&read_file(Path::new(course_path))?)?;
    let rail = |name: &str| -> Vec<[f64; 3]> {
        course.array("Rails").iter().filter(|r| r.str_or("Name", "") == name).flat_map(|r| r.array("Points")).filter_map(|p| byml_vec3(p.get("Translation"))).collect()
    };
    let route = rail("RoutePathGraph");
    let route = if route.is_empty() { rail("LapPathGraph") } else { route };
    let we = kmp::extents(wii.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")));
    let se = kmp::extents(route);
    println!("wii ENPT min {:?} max {:?}", we.0, we.1);
    println!("switch route min {:?} max {:?}", se.0, se.1);
    for (i, axis) in ["x", "y", "z"].iter().enumerate() {
        let (w, s) = (we.1[i] - we.0[i], se.1[i] - se.0[i]);
        let ratio = if w != 0.0 { format!("{:.5}", s / w) } else { "-".into() };
        println!("{axis} wii span {w:.1} switch span {s:.2} ratio {ratio}");
    }
    if let Some(r) = wii.rows("KTPT").first() {
        println!("wii start {:?} {:?}", kmp::vec3(r, "pos"), kmp::vec3(r, "rot"));
    }
    let starts: Vec<_> = course.array("Actors").iter().filter(|a| a.str_or("Name", "") == "StartPosition").collect();
    if let Some(a) = starts.first() {
        println!("switch starts {} {:?} {:?}", starts.len(), byml_vec3(a.get("Translate")).unwrap_or_default(), byml_vec3(a.get("Rotate")).unwrap_or_default());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sloped_walls_are_told_apart() {
        let vertical = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let leaning = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 1.0]];
        let flat = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        assert!(!is_sloped_wall(&vertical));
        assert!(is_sloped_wall(&leaning));
        assert!(!is_sloped_wall(&flat));
    }

    #[test]
    fn mirror_double_matches_mirror_wrap() {
        let px = |v: u8| [v, v, v, 255];
        let rgba: Vec<u8> = [1, 2].iter().flat_map(|&v| px(v)).collect();
        let (out, w, h) = mirror_double(&rgba, 2, 1, [true, false]);
        assert_eq!((w, h), (4, 1));
        assert_eq!(out.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), [1, 2, 2, 1]);
        let (out, w, h) = mirror_double(&rgba, 1, 2, [false, true]);
        assert_eq!((w, h), (1, 4));
        assert_eq!(out.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), [1, 2, 2, 1]);
    }

    #[test]
    fn texture_names_are_safe() {
        assert_eq!(switch_tex_name("sh_road.01", "Alb"), "Stage_CoconutMall_sh_road_01_Alb");
        assert_eq!(switch_tex_name("a b\u{FFFD}", "Msk"), "Stage_CoconutMall_a_b__Msk");
    }
}

/// Height of the grass ground in Wii units: 40 below the parking lot floor (1010), so the lot
/// sits on it with no gap at its edges and no z-fighting.
const GROUND_Y: f64 = 970.0;
/// Half the side of the grass square around the course (3.6 km), in Wii units; a whole number
/// of coarse cells so the coarse grid lines up with the fine region.
const GROUND_HALF: f64 = 304_000.0;
/// Fine cells near the course and coarse cells beyond it, in Wii units.
const GROUND_CELL: f64 = 1000.0;
const GROUND_COARSE: f64 = 8000.0;
/// One repeat of the grass texture (6 m), in Wii units.
const GROUND_TILE: f64 = 500.0;

/// Grass ground rectangles `[x0, z0, x1, z1]` (Wii units) around the course. Any cell with a
/// course floor lower than the grass is left out, which keeps the ground out of the mall; cells
/// under the parking lot stay, hidden beneath it. Fine cells merge along rows in runs of up to 8,
/// so UVs stay small enough for half floats.
fn ground_rects(kcl_tris: &[kcl::Triangle]) -> Vec<[f64; 4]> {
    let floors: Vec<&kcl::Triangle> = kcl_tris
        .iter()
        .filter(|t| matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost)))
        .collect();
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for t in &floors {
        for v in &t.v {
            lo = [lo[0].min(v[0]), lo[1].min(v[2])];
            hi = [hi[0].max(v[0]), hi[1].max(v[2])];
        }
    }
    // The fine region is the floor footprint, padded and snapped to coarse cells.
    let snap = |v: f64, up: bool| if up { (v / GROUND_COARSE).ceil() * GROUND_COARSE } else { (v / GROUND_COARSE).floor() * GROUND_COARSE };
    let (fx0, fz0) = (snap(lo[0] - 4.0 * GROUND_CELL, false), snap(lo[1] - 4.0 * GROUND_CELL, false));
    let (fx1, fz1) = (snap(hi[0] + 4.0 * GROUND_CELL, true), snap(hi[1] + 4.0 * GROUND_CELL, true));
    let (nx, nz) = (((fx1 - fx0) / GROUND_CELL) as usize, ((fz1 - fz0) / GROUND_CELL) as usize);
    let mut blocked = vec![false; nx * nz];
    for t in floors.iter().filter(|t| t.v.iter().any(|v| v[1] < GROUND_Y + 5.0)) {
        let cell = |v: f64, o: f64, n: usize| (((v - o) / GROUND_CELL).floor().max(0.0) as usize).min(n - 1);
        let (x0, x1) = (t.v.iter().map(|v| v[0]).fold(f64::MAX, f64::min), t.v.iter().map(|v| v[0]).fold(f64::MIN, f64::max));
        let (z0, z1) = (t.v.iter().map(|v| v[2]).fold(f64::MAX, f64::min), t.v.iter().map(|v| v[2]).fold(f64::MIN, f64::max));
        for cz in cell(z0, fz0, nz)..=cell(z1, fz0, nz) {
            for cx in cell(x0, fx0, nx)..=cell(x1, fx0, nx) {
                blocked[cz * nx + cx] = true;
            }
        }
    }
    let mut rects = vec![];
    for cz in 0..nz {
        let mut cx = 0;
        while cx < nx {
            if blocked[cz * nx + cx] {
                cx += 1;
                continue;
            }
            let start = cx;
            while cx < nx && cx - start < 8 && !blocked[cz * nx + cx] {
                cx += 1;
            }
            let z = fz0 + cz as f64 * GROUND_CELL;
            rects.push([fx0 + start as f64 * GROUND_CELL, z, fx0 + cx as f64 * GROUND_CELL, z + GROUND_CELL]);
        }
    }
    let (cx, cz) = (snap((fx0 + fx1) / 2.0, false), snap((fz0 + fz1) / 2.0, false));
    let mut z = cz - GROUND_HALF;
    while z < cz + GROUND_HALF {
        let mut x = cx - GROUND_HALF;
        while x < cx + GROUND_HALF {
            let inside = x >= fx0 && x < fx1 && z >= fz0 && z < fz1;
            if !inside {
                rects.push([x, z, x + GROUND_COARSE, z + GROUND_COARSE]);
            }
            x += GROUND_COARSE;
        }
        z += GROUND_COARSE;
    }
    rects
}

/// Whether a wall triangle leans more than 15 degrees off vertical (and is not a floor): a
/// normal whose vertical part is between sin 15 and sin 70 of its length.
fn is_sloped_wall(v: &[[f64; 3]; 3]) -> bool {
    let (e1, e2) = ([0, 1, 2].map(|k| v[1][k] - v[0][k]), [0, 1, 2].map(|k| v[2][k] - v[0][k]));
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len == 0.0 {
        return false;
    }
    let up = (n[1] / len).abs();
    (15f64.to_radians().sin()..70f64.to_radians().sin()).contains(&up)
}

/// How a face of the course is lit: 0 in the open, 1 under a roof, 2 under a roof within 8 m
/// of a skylight shaft's (`spot_m`) footprint, 3 right under one. Positions are in model space,
/// in metres.
struct Lighting {
    roofs: std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>>,
    /// Openings to the sky: clear glass and the painted-sky panels the model leaves out.
    skies: std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>>,
    shafts: Vec<([f64; 3], [f64; 3])>,
}

impl Lighting {
    const CELL: f64 = 8.0;

    fn new(course: &brres::Brres, place: &dyn Fn([f64; 3]) -> [f64; 3]) -> Self {
        let mut roofs: std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>> = Default::default();
        let mut skies: std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>> = Default::default();
        let mut shafts: Vec<([f64; 3], [f64; 3])> = vec![];
        for m in &course.models {
            for d in &m.draws {
                let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                if matches!(mat.name.as_str(), "ef_dushBoard" | "ef_sea") {
                    continue;
                }
                for t in obj.indices.chunks_exact(3) {
                    let v = [0, 1, 2].map(|k| place(obj.positions[t[k] as usize]));
                    if mat.name == "spot_m" {
                        // Shafts within 30 m of each other join into one lit box.
                        let lo = [0, 1, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MAX, f64::min));
                        let hi = [0, 1, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MIN, f64::max));
                        match shafts.iter_mut().find(|(l, h)| (0..3).all(|a| lo[a] < h[a] + 30.0 && hi[a] > l[a] - 30.0)) {
                            Some((l, h)) => (0..3).for_each(|a| {
                                l[a] = l[a].min(lo[a]);
                                h[a] = h[a].max(hi[a]);
                            }),
                            None => shafts.push((lo, hi)),
                        }
                        continue;
                    }
                    let (e1, e2) = ([0, 2].map(|a| v[1][a] - v[0][a]), [0, 2].map(|a| v[2][a] - v[0][a]));
                    if (e1[0] * e2[1] - e1[1] * e2[0]).abs() < 1e-3 {
                        continue;
                    }
                    let open = is_clear_glass(&mat.name, v) || is_painted_sky(&mat.name, v);
                    let cell = |x: f64| (x / Self::CELL).floor() as i64;
                    let (x0, x1) = (v.iter().map(|p| cell(p[0])).min().unwrap(), v.iter().map(|p| cell(p[0])).max().unwrap());
                    let (z0, z1) = (v.iter().map(|p| cell(p[2])).min().unwrap(), v.iter().map(|p| cell(p[2])).max().unwrap());
                    for cx in x0..=x1 {
                        for cz in z0..=z1 {
                            if open { &mut skies } else { &mut roofs }.entry((cx, cz)).or_default().push(v);
                        }
                    }
                }
            }
        }
        Lighting { roofs, skies, shafts }
    }

    /// Whether any face passes more than 1.5 m above `p`.
    fn is_roofed(&self, p: [f64; 3]) -> bool {
        Self::covered(&self.roofs, p)
    }

    /// Whether any face in `cells` passes more than 1.5 m above `p`.
    fn covered(cells: &std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>>, p: [f64; 3]) -> bool {
        let key = ((p[0] / Self::CELL).floor() as i64, (p[2] / Self::CELL).floor() as i64);
        cells.get(&key).is_some_and(|tris| {
            tris.iter().any(|v| {
                let (ax, az) = (v[1][0] - v[0][0], v[1][2] - v[0][2]);
                let (bx, bz) = (v[2][0] - v[0][0], v[2][2] - v[0][2]);
                let det = ax * bz - az * bx;
                let (px, pz) = (p[0] - v[0][0], p[2] - v[0][2]);
                let (u, w) = ((px * bz - pz * bx) / det, (ax * pz - az * px) / det);
                u >= 0.0 && w >= 0.0 && u + w <= 1.0 && v[0][1] + u * (v[1][1] - v[0][1]) + w * (v[2][1] - v[0][1]) > p[1] + 1.5
            })
        })
    }

    fn class(&self, p: [f64; 3]) -> u8 {
        if !self.is_roofed(p) {
            // Under a skylight the room is at its brightest; elsewhere it is open air.
            return if Self::covered(&self.skies, p) { 3 } else { 0 };
        }
        let near = |m: f64| self.shafts.iter().any(|(lo, hi)| p[0] > lo[0] - m && p[0] < hi[0] + m && p[2] > lo[2] - m && p[2] < hi[2] + m && p[1] < hi[1] + 2.0);
        if near(1.0) {
            3
        } else if near(8.0) {
            2
        } else {
            1
        }
    }
}

/// The unit normal of the triangle a, b, c (counter-clockwise front), or zero if degenerate.
fn face_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let (e1, e2) = ([0, 1, 2].map(|k| b[k] - a[k]), [0, 1, 2].map(|k| c[k] - a[k]));
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l < 1e-12 { [0.0; 3] } else { n.map(|v| v / l) }
}

/// The floor face under `c`: the one whose XZ outline holds it, closest below it within 2 m, or
/// failing that the nearest face centre within 12 m.
fn floor_under(floors: &[(String, String, [[f64; 3]; 3], [[f64; 2]; 3])], c: [f64; 3]) -> Option<(&String, &String, [[f64; 3]; 3], [[f64; 2]; 3])> {
    let bary = |t: &[[f64; 3]; 3]| {
        let (a, b, d) = (t[0], t[1], t[2]);
        let den = (b[2] - d[2]) * (a[0] - d[0]) + (d[0] - b[0]) * (a[2] - d[2]);
        if den.abs() < 1e-12 {
            return None;
        }
        let l0 = ((b[2] - d[2]) * (c[0] - d[0]) + (d[0] - b[0]) * (c[2] - d[2])) / den;
        let l1 = ((d[2] - a[2]) * (c[0] - d[0]) + (a[0] - d[0]) * (c[2] - d[2])) / den;
        Some([l0, l1, 1.0 - l0 - l1])
    };
    let inside = floors
        .iter()
        .filter_map(|f| {
            let l = bary(&f.2)?;
            if l.iter().any(|&x| x < -0.01) {
                return None;
            }
            let y = l[0] * f.2[0][1] + l[1] * f.2[1][1] + l[2] * f.2[2][1];
            (y <= c[1] + 0.5 && y >= c[1] - 2.0).then_some((c[1] - y, f))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, f)| f);
    let f = inside.or_else(|| {
        let d = |f: &&(String, String, [[f64; 3]; 3], [[f64; 2]; 3])| {
            let m = [0, 1, 2].map(|a| f.2.iter().map(|p| p[a]).sum::<f64>() / 3.0);
            (m[0] - c[0]).powi(2) + (m[2] - c[2]).powi(2) + (4.0 * (m[1] - c[1])).powi(2)
        };
        floors.iter().min_by(|a, b| d(a).total_cmp(&d(b))).filter(|f| d(f) < 144.0)
    })?;
    Some((&f.0, &f.1, f.2, f.3))
}

/// `p`'s UV in the plane mapping that a floor face's corners `fp` give their UVs `fuv`, by X and Z.
fn floor_uv(fp: [[f64; 3]; 3], fuv: [[f64; 2]; 3], p: [f64; 3]) -> [f64; 2] {
    let (a, b, c) = (fp[0], fp[1], fp[2]);
    let den = (b[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (b[2] - a[2]);
    if den.abs() < 1e-12 {
        return fuv[0];
    }
    let s = ((p[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (p[2] - a[2])) / den;
    let t = ((b[0] - a[0]) * (p[2] - a[2]) - (p[0] - a[0]) * (b[2] - a[2])) / den;
    [0, 1].map(|k| fuv[0][k] + s * (fuv[1][k] - fuv[0][k]) + t * (fuv[2][k] - fuv[0][k]))
}

/// Wii textures that picture bare metal, each with a per-texel `_Mix` map: `true` when the whole
/// texture is metal (the escalator), `false` when only its grey, unsaturated texels are (lamp
/// posts, railings, sign frames and grilles beside brick, paint and flowers).
const METAL_TEXTURES: [(&str, bool); 5] = [("sh_pole", false), ("sh_fence", false), ("sh_decoration", false), ("sh_decoration2", false), (ESCALATOR_TEX, true)];

/// A DriveRefreshUber Mix map (R roughness, G metallic) for an albedo, at most 256 texels on a
/// side: brushed metal (0.31 rough, fully metallic) where the texel looks like bare metal, matte
/// elsewhere.
fn metal_mix(rgba: &[u8], width: usize, height: usize, whole: bool) -> (Vec<u8>, usize, usize) {
    let step = (width.max(height) / 256).max(1);
    let (w, h) = (width / step, height / step);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = &rgba[((y * step) * width + x * step) * 4..][..4];
            let [r, g, b] = [0, 1, 2].map(|c| p[c] as f32 / 255.0);
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            let sat = if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let metal = whole || (sat < 0.18 && (0.25..0.98).contains(&luma));
            out.extend(if metal { [80, 255, 255, 255] } else { [225, 0, 255, 255] });
        }
    }
    (out, w, h)
}

const GLASS_FLOOR_MAX_Y: f64 = 20.0;

/// The Wii parking-lot markings texture.
const ROAD_LINE_TEX: &str = "sh_road_line";

/// Byte offset of the opacity scale in Mt_Rainbow's shader parameters (1 in Mt_Sun's, 0 in its own).
const RAINBOW_OPACITY_PARAM: usize = 0x2c;
/// Byte offset of Mt_Glass's opacity in its shader parameters (0.5 as shipped).
const GLASS_OPACITY_PARAM: usize = 0x78;
/// Mostly opaque, like the Wii's glass: what is behind it reads only dimly.
const GLASS_OPACITY: f32 = 0.75;

/// A glass face that light and sight pass through: skylights and shop windows. Flat glass near
/// the ground is the fountain floor and stays solid.
fn is_clear_glass(material: &str, v: [[f64; 3]; 3]) -> bool {
    material == "glass_m" && !(face_normal(v[0], v[1], v[2])[1].abs() > 0.5 && v.iter().any(|p| p[1] < GLASS_FLOOR_MAX_Y))
}

/// An overhead painted-sky panel, which the model draws as clear glass.
fn is_painted_sky(material: &str, v: [[f64; 3]; 3]) -> bool {
    material == "keshiki_m" && face_normal(v[0], v[1], v[2])[1].abs() > 0.5
}

/// The vertices the triangles `tris` use, renumbered from 0.
fn subset(positions: &[[f64; 3]], normals: &[[f64; 3]], uvs: &[[f64; 2]], tris: &[u32]) -> (Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<[f64; 2]>, Vec<u32>) {
    let mut map = std::collections::HashMap::new();
    let (mut p, mut n, mut uv, mut idx) = (vec![], vec![], vec![], Vec::with_capacity(tris.len()));
    for &i in tris {
        let j = *map.entry(i).or_insert_with(|| {
            p.push(positions[i as usize]);
            n.push(normals[i as usize]);
            uv.push(uvs[i as usize]);
            p.len() as u32 - 1
        });
        idx.push(j);
    }
    (p, n, uv, idx)
}

/// Albedo gains (R, G, B) for faces under a roof, near a skylight shaft (`spot_m`), and under one.
const WARM_INDOOR: [f32; 3] = [1.00, 0.92, 0.80];
const WARM_HALO: [f32; 3] = [1.30, 1.10, 0.86];
const WARM_LIT: [f32; 3] = [1.70, 1.40, 1.00];

/// The image followed by its mirror image along each of `axes` (S, T).
fn mirror_double(rgba: &[u8], w: usize, h: usize, axes: [bool; 2]) -> (Vec<u8>, usize, usize) {
    let (ow, oh) = (if axes[0] { 2 * w } else { w }, if axes[1] { 2 * h } else { h });
    let mut out = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        let sy = if y < h { y } else { 2 * h - 1 - y };
        for x in 0..ow {
            let sx = if x < w { x } else { 2 * w - 1 - x };
            out[(y * ow + x) * 4..][..4].copy_from_slice(&rgba[(sy * w + sx) * 4..][..4]);
        }
    }
    (out, ow, oh)
}

/// The escalator step texture and the rows of it (as V) that a tread shows.
const ESCALATOR_TEX: &str = "sh_escalator";
const ESCALATOR_TREAD_V: [f64; 2] = [0.02, 0.67];
/// The one-step tread texture `textures` cuts from `ESCALATOR_TEX` for the scrolling treads.
const ESCALATOR_TREAD: &str = "sh_escalator_tread";

/// The tread rows of the escalator texture, resampled to a power-of-two height so they repeat
/// as one step.
fn tread_texture(rgba: &[u8], w: usize, h: usize) -> upscale::Image {
    let out_h = 64;
    let [v0, v1] = ESCALATOR_TREAD_V;
    let mut out = vec![0u8; w * out_h * 4];
    for y in 0..out_h {
        let sy = (v0 + (v1 - v0) * (y as f64 + 0.5) / out_h as f64) * h as f64 - 0.5;
        let (y0, t) = (sy.floor().max(0.0) as usize, sy - sy.floor());
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..w {
            for c in 0..4 {
                let a = rgba[(y0 * w + x) * 4 + c] as f64;
                let b = rgba[(y1 * w + x) * 4 + c] as f64;
                out[(y * w + x) * 4 + c] = (a + (b - a) * t).round() as u8;
            }
        }
    }
    upscale::Image { rgba: out, width: w, height: out_h }
}

/// The escalator model's top step repeated twice more up the slope, 130 units higher each.
/// On the Wii the moving steps run on past the model's last step, over a ramp that meets the
/// landing 260 units above it, so without them the belt stops short of the upper floor.
fn extend_escalator(obj: &brres::Object) -> (Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<[f64; 2]>, Vec<u32>) {
    let (mut p, mut n, mut uv, mut idx) = (obj.positions.clone(), obj.normals.clone(), obj.uvs.clone(), obj.indices.clone());
    let top: Vec<&[u32]> = obj.indices.chunks_exact(3).filter(|t| t.iter().all(|&i| obj.positions[i as usize][2] <= -4199.9)).collect();
    for k in 1..=2 {
        let base = p.len() as u32;
        for (j, &i) in top.concat().iter().enumerate() {
            let [x, y, z] = obj.positions[i as usize];
            p.push([x, y + 130.0 * k as f64, z - 300.0 * k as f64]);
            n.push(obj.normals[i as usize]);
            uv.push(obj.uvs[i as usize]);
            idx.push(base + j as u32);
        }
    }
    (p, n, uv, idx)
}

/// Each belt an escalator GOBJ spawns, as (local x offset, x scale). The Wii belt is 1800 units
/// wide but its lanes in the course are wider, so belts are stretched to meet the side walls:
/// `0x0260` has two lanes either side of a centre divider, `0x025e` one centred lane.
fn escalator_lanes(id: u16) -> &'static [(f64, f64)] {
    if id == 0x0260 { &[(-1330.0, 1.22), (1330.0, 1.22)] } else { &[(0.0, 1.17)] }
}

/// Widest extent of a UV set in either axis.
fn uv_span(uvs: &[[f64; 2]]) -> f64 {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in uvs {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (hi[0] - lo[0]).max(hi[1] - lo[1])
}
