//! The Wii course build steps: textures to BNTX, the course model to BFRES, and KMP reports.

use crate::bfres_writer::{self, Donor, Part};
use crate::phive_writer::{self, CollisionTri};
use crate::{bntx_writer, brres, kcl, kmp, offtrack, sign, upscale};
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
pub(crate) fn write_maybe_zs(path: &Path, raw: &[u8]) -> Result<()> {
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
    let mut lightmap = None;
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
            if wii_name == LIGHTMAP_TEX {
                lightmap = Some((lightmap_occ(&tex.rgba), tex.width as usize, tex.height as usize));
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
                // Its left and right edges hold columns of opaque white squares. The stripes
                // repeat the texture along their length, so each seam drew a checkerboard
                // across the stripe.
                for y in 0..height {
                    for x in (0..width * 3 / 32).chain(width * 59 / 64..width) {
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
                imgs.push(band_texture(&lifted, width, height, ESCALATOR_TREAD_V, 64));
                found.push((ESCALATOR_TREAD.to_string(), (source.clone(), false)));
            }
            if wii_name == PLANTER_TEX {
                imgs.push(band_texture(&lifted, width, height, PLANTER_BOARD_V, 32));
                found.push((PLANTER_BOARD.to_string(), (source.clone(), false)));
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
        if wii_name == "mii_balloon" {
            // ShapeUVAnim advances V. Transpose the artwork so it travels around the balloon.
            let mut pixels = vec![0; img.rgba.len()];
            for y in 0..img.height {
                for x in 0..img.width {
                    let src = (y * img.width + x) * 4;
                    let dst = (x * img.height + y) * 4;
                    pixels[dst..dst + 4].copy_from_slice(&img.rgba[src..src + 4]);
                }
            }
            let name = switch_tex_name(wii_name, "Spin");
            let raw = bntx_writer::build_format(&name, img.height, img.width, &pixels, true, channels, format);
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
        if wii_name == GLASS_TEX {
            // The Wii glass texture is a painted sky standing in for reflections; the glass is an
            // even teal tint instead.
            let xlu: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|_| GLASS_TINT).collect();
            let name = switch_tex_name(wii_name, "Xlu");
            let raw = bntx_writer::build_format(&name, img.width, img.height, &xlu, true, [2, 3, 4, 5], bntx_writer::Format::Rgba8);
            write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
            total_raw += raw.len();
        }
        if wii_name == SHAFT_TEX {
            // The skylight shafts take an even warm white at full alpha. Mt_Sun cuts by texture
            // alpha, so the Wii fade in alpha would leave only a hard band under the ceiling;
            // the fade comes from each band's opacity and glow instead (`shaft_bands`).
            let xlu: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|_| [SHAFT_TINT[0], SHAFT_TINT[1], SHAFT_TINT[2], 255]).collect();
            let name = switch_tex_name(wii_name, "Xlu");
            let raw = bntx_writer::build_format(&name, img.width, img.height, &xlu, true, [2, 3, 4, 5], bntx_writer::Format::Rgba8);
            write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
            total_raw += raw.len();
            for b in 0..SHAFT_BANDS {
                let glow = shaft_profile((b as f64 + 0.5) / SHAFT_BANDS as f64) * SHAFT_GLOW;
                let px = [0, 1, 2].map(|c| (SHAFT_TINT[c] as f64 * glow).round() as u8);
                let name = switch_tex_name(wii_name, &format!("Glow{b}"));
                let raw = bntx_writer::build_with_channels(&name, 16, 16, &[px[0], px[1], px[2], 255].repeat(16 * 16), true, [2, 3, 4, 1]);
                write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
                total_raw += raw.len();
            }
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

    // The texture of the signs `model` stands at the escalators.
    total_raw += sign::write_textures(&tex_dir)?;

    // Unoccluded ambient occlusion for donors that take a per-model `_occ0` map instead of bake
    // lighting; shipped `_Occ` maps replicate red across all channels like masks.
    let white_occ = switch_tex_name("White", "Occ");
    let raw_occ = bntx_writer::build_with_channels(&white_occ, 16, 16, &[255u8; 16 * 16 * 4], false, [2, 2, 2, 2]);
    write_maybe_zs(&tex_dir.join(format!("{white_occ}.bntx.zs")), &raw_occ)?;
    total_raw += raw_occ.len();
    // The Wii lightmap, which the open-air floors it covers take as their occlusion map. It holds
    // the shadows painted across the parking lot, where the albedo is a nearly even strip.
    if let Some((occ, w, h)) = &lightmap {
        let name = switch_tex_name(LIGHTMAP_TEX, "Occ");
        let raw = bntx_writer::build_format(&name, *w, *h, occ, false, [2, 2, 2, 2], mask_format);
        write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
        total_raw += raw.len();
    }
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
///
/// Opaque textures a Wii SRT0 animation scrolls along V at close to `UV_SCROLL_PER_FRAME` copy
/// `--scroll-material`, the escalator treads' donor, and cut-out ones stay still (`course_donor`).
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
    // The only translucent material whose copies have drawn in this model.
    let mut glass_donor = "CmnObj_Sun000".to_string();
    let mut glass = "Mt_Sun".to_string();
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
    let glass_path = donor_file(&romfs, &glass_donor);
    let glass_model = Donor::load(&glass_path)?;
    if !glass_model.materials.contains_key(&glass) {
        return Err(format!("{} has no material {glass}", glass_path.display()).into());
    }
    donor.extra.push(glass_model);
    if glass == "Mt_Sun" {
        donor.params.insert(glass.clone(), vec![(SUN_OPACITY_PARAM, GLASS_OPACITY)]);
    }
    let scroll_path = donor_file(&romfs, &scroll_donor);
    let scroll_model = Donor::load(&scroll_path)?;
    if !scroll_model.materials.contains_key(&scroll) {
        return Err(format!("{} has no material {scroll}", scroll_path.display()).into());
    }
    check_scroll_donor(&scroll, &scroll_model.samplers(&scroll))?;
    donor.extra.push(scroll_model);
    let donor_of = |copies: Copies| match copies {
        Copies::Material => material.clone(),
        Copies::Cutout => cutout.clone(),
        Copies::Scroll => scroll.clone(),
    };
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
    // The wood boards framing every Wii boost strip (corners, UVs).
    let mut board_tris: Vec<([[f64; 3]; 3], [[f64; 2]; 3])> = vec![];
    let mut shaft_materials: Vec<(String, f32)> = vec![];
    for m in &course.models {
        for (k, d) in m.draws.iter().enumerate() {
            let obj = m.objects.get(d.obj_id as usize).ok_or_else(|| format!("{}: no object {}", m.name, d.obj_id))?;
            let mat = m.materials.get(d.mat_id as usize).ok_or_else(|| format!("{}: no material {}", m.name, d.mat_id))?;
            if obj.indices.is_empty() {
                continue;
            }
            // The Wii skylight shafts (`spot_m`) blend additively: upright curtains whose texture
            // fades out in alpha from the ceiling down. They copy the glass material, which is
            // the translucent one that draws here. It cuts by texture alpha and takes one opacity
            // per material, so each curtain is cut into bands down its height, each with its own
            // opacity and glow, which fade as the Wii texture does.
            if mat.name == "spot_m" {
                let Some(t) = mat.textures.first() else { continue };
                let alb = if t == SHAFT_TEX { switch_tex_name(t, "Xlu") } else { switch_tex_name(t, "Alb") };
                let corners: Vec<[ShaftCorner; 3]> = obj
                    .indices
                    .chunks_exact(3)
                    .map(|tri| [0, 1, 2].map(|j| { let i = tri[j] as usize; ShaftCorner { p: place(obj.positions[i]), n: turn(obj.normals[i]), uv: obj.uvs[i] } }))
                    .collect();
                for (b, band) in shaft_bands(&corners).into_iter().enumerate() {
                    if band.is_empty() {
                        continue;
                    }
                    let (mut positions, mut normals, mut uvs, mut indices) = (vec![], vec![], vec![], vec![]);
                    for (front, tri) in [true, false].into_iter().flat_map(|f| band.iter().map(move |t| (f, t))) {
                        let base = positions.len() as u32;
                        for c in tri {
                            positions.push(c.p);
                            normals.push(if front { c.n } else { c.n.map(|x| -x) });
                            uvs.push(c.uv);
                        }
                        indices.extend(if front { [base, base + 1, base + 2] } else { [base, base + 2, base + 1] });
                    }
                    let material = format!("{}_{k}_b{b}", mat.name);
                    let opacity = (SHAFT_OPACITY as f64 * shaft_profile((b as f64 + 0.5) / SHAFT_BANDS as f64)) as f32;
                    shaft_materials.push((material.clone(), opacity));
                    let glow = if t == SHAFT_TEX { switch_tex_name(t, &format!("Glow{b}")) } else { alb.clone() };
                    parts.push(Part {
                        name: format!("{}_{k}_{}_b{b}", m.name, obj.name),
                        material,
                        donor_material: glass.clone(),
                        textures: BTreeMap::from([("_a0".to_string(), alb.clone()), ("_e0".to_string(), glow)]),
                        positions,
                        normals,
                        uvs,
                        uv1: vec![],
                        indices,
                    });
                }
                continue;
            }
            // Some Wii materials pair a whole-course shadowmap (`sh_shadow`, ~[0..1] UVs) with a
            // tiled albedo texture. Pick the non-shadow texture and whichever UV set (uv0 vs uv1)
            // carries the tiled albedo coordinates rather than the shadowmap.
            let layers: Vec<&str> = mat.textures.iter().map(String::as_str).collect();
            let has_shadow = layers.iter().any(|n| n.contains("shadow"));
            let tex = layers.iter().find(|n| !n.contains("shadow")).or(layers.first()).copied();
            // The upright painted skies stand behind the mall's upper-floor windows and give them
            // their solid backing. They draw in the glass texture, so the windows read as tinted
            // glass and not as a wall of painted clouds.
            let tex = if mat.name == "keshiki_m" { Some(GLASS_TEX) } else { tex };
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
            // The lightmap's own UV set, for the open-air faces that take it as their occlusion map.
            let mut lightmap_uvs = (layers.contains(&LIGHTMAP_TEX) && obj.has_uv1 && tex.is_some_and(|t| t != LIGHTMAP_TEX))
                .then(|| if uv_span(&obj.uv1) > uv_span(&obj.uvs) { obj.uvs.clone() } else { obj.uv1.clone() });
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
                    let mut tris: Vec<u32> = sky.concat();
                    if mat.double_sided {
                        for tri in &sky {
                            tris.extend([tri[0], tri[2], tri[1]]);
                        }
                    }
                    let (positions, normals, uvs, indices) = subset(&positions, &normals, &uvs, &tris);
                    parts.push(Part {
                        name: format!("{}_{k}_{}_clear", m.name, obj.name),
                        material: format!("{}_{k}_clear", mat.name),
                        donor_material: glass.clone(),
                        textures: BTreeMap::from([("_a0".to_string(), switch_tex_name(GLASS_TEX, "Xlu"))]),
                        positions,
                        normals,
                        uvs,
                        uv1: vec![],
                        indices,
                    });
                }
                indices = rest.concat();
            }
            if !is_pool {
                let mut mesh = BackFaced { positions: &mut positions, normals: &mut normals, uvs: &mut uvs, lightmap_uvs: lightmap_uvs.as_mut(), indices: &mut indices };
                add_back_faces(&mut mesh, mat.double_sided, |c| light.has_floor_below(c));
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
                // A dash pad's surround takes a floor's texture mapping beyond that floor's own
                // outline, which only works for a texture laid square. Atlas strips, such as the
                // gold pad frames in `sh_decoration2`, stretch one row of texels into streaks.
                let mirror = course_mirrored.get(t).copied().unwrap_or([false; 2]);
                let size = course.textures.get(t).map_or([1.0; 2], |x| [0, 1].map(|k| [x.width, x.height][k] as f64 * if mirror[k] { 2.0 } else { 1.0 }));
                for tri in indices.chunks_exact(3) {
                    let c = [0, 1, 2].map(|k| positions[tri[k] as usize]);
                    let uv = [0, 1, 2].map(|k| uvs[tri[k] as usize]);
                    if face_normal(c[0], c[1], c[2])[1] <= 0.9 {
                        continue;
                    }
                    if texel_squareness(c, uv, size) >= MIN_FLOOR_SQUARENESS {
                        floor_tris.push((t.to_string(), mix_tex.clone(), c, uv));
                    } else if t == PLANTER_TEX && is_board(uv) {
                        board_tris.push((c, uv));
                    }
                }
            }
            // A Wii SRT0 animation scrolls some textures (`course_donor` says which scroll).
            let scroll_speed = tex.and_then(|t| {
                let layer = layers.iter().position(|n| *n == t)?;
                let speed = course.scrolls.get(&mat.name)?.get(&layer)?;
                let mirror = course_mirrored.get(t).copied().unwrap_or([false; 2]);
                Some([0, 1].map(|k| speed[k] * if mirror[k] { 0.5 } else { 1.0 }))
            });
            let copies = course_donor(scroll_speed, is_cutout);
            if let (Some(speed), false) = (scroll_speed, copies == Copies::Scroll) {
                eprintln!("model: {} stays still; the Wii scrolls it {speed:.5?} a frame, and only opaque textures near {UV_SCROLL_PER_FRAME} along V take the model's one scroll", mat.name);
            }
            let donor_material = donor_of(copies);
            // Split by how the face is lit, each share with its own albedo.
            let mut shares: [Vec<u32>; 4] = Default::default();
            for tri in indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|k| positions[tri[k] as usize]);
                shares[face_class(&light, v) as usize].extend_from_slice(tri);
            }
            for (class, tris) in shares.iter().enumerate() {
                if tris.is_empty() {
                    continue;
                }
                let mut textures = textures.clone();
                if let (1..=3, Some(t)) = (class, tex) {
                    textures.insert("_a0".to_string(), switch_tex_name(t, ["", "AlbWarm", "AlbHalo", "AlbLit"][class]));
                }
                let mut uv1 = vec![];
                if let (0, Some(lm)) = (class, &lightmap_uvs) {
                    textures.insert("_occ0".to_string(), switch_tex_name(LIGHTMAP_TEX, "Occ"));
                    uv1 = subset_values(lm, tris);
                }
                let (positions, normals, uvs, indices) = subset(&positions, &normals, &uvs, tris);
                let suffix = ["_out", "", "_halo", "_lit"][class];
                parts.push(Part {
                    name: format!("{}_{k}_{}{suffix}", m.name, obj.name),
                    material: format!("{}_{k}{suffix}", mat.name),
                    donor_material: donor_material.clone(),
                    textures,
                    positions,
                    normals,
                    uvs,
                    uv1,
                    indices,
                });
            }
        }
    }
    let mut dressed: BTreeMap<(String, u8), Part> = BTreeMap::new();
    for tri in &dash_tris {
        let c = [0, 1, 2].map(|a| tri.iter().map(|p| p[a]).sum::<f64>() / 3.0);
        // A strip with no floor under it stands in its wood frame, so the frame's board covers
        // what the dash panel leaves bare. Strips with neither take the nearest floor.
        let dressing = match (floor_holding(&floor_tris, c), board_near(&board_tris, c)) {
            (Some(f), _) => Some((f.0.clone(), f.1.clone(), tri.map(|p| floor_uv(f.2, f.3, p)))),
            (None, Some((fp, fuv))) => Some((PLANTER_BOARD.to_string(), matte_mix.clone(), tri.map(|p| board_uv(fp, fuv, p)))),
            (None, None) => floor_nearest(&floor_tris, c).map(|f| (f.0.clone(), f.1.clone(), tri.map(|p| floor_uv(f.2, f.3, p)))),
        };
        let Some((tex, mix, uvs)) = dressing else { continue };
        let class = light.class(c);
        let part = dressed.entry((tex.clone(), class)).or_insert_with(|| {
            let suffix = ["_out", "", "_halo", "_lit"][class as usize];
            let name = format!("dash_{tex}{suffix}");
            let mut textures = BTreeMap::new();
            textures.insert("_n0".to_string(), flat_nrm.clone());
            textures.insert("mix0".to_string(), mix.clone());
            textures.insert("_a0".to_string(), switch_tex_name(&tex, ["Alb", "AlbWarm", "AlbHalo", "AlbLit"][class as usize]));
            Part { name: name.clone(), material: name, donor_material: material.clone(), textures, positions: vec![], normals: vec![], uvs: vec![], uv1: vec![], indices: vec![] }
        });
        let n = face_normal(tri[0], tri[1], tri[2]);
        let base = part.positions.len() as u32;
        for (p, uv) in tri.iter().zip(uvs) {
            part.positions.push(*p);
            part.normals.push(n);
            part.uvs.push(uv);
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
            uv1: vec![],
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
                            donor_material: donor_of(TREADS_COPY),
                            textures: tread_tex,
                            positions: corners.iter().map(|&i| xform_p(positions[i as usize])).collect(),
                            normals: corners.iter().map(|&i| xform_n(normals[i as usize])).collect(),
                            uvs: corners.iter().map(|&i| { let [u, v] = uvs[i as usize]; [u, tread_v(v)] }).collect(),
                            uv1: vec![],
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
                            uv1: vec![],
                            indices: risers.concat(),
                        });
                    }
                    esc_idx += 1;
                }
            }
        }
    }
    // An "ESCALATORS OUT OF SERVICE" sign at the foot of each escalator, since the steps stand
    // still. The signs are actors that karts knock over, so their model is a file of its own.
    let mut sign_part = match (&escalator_path, &parsed_kmp) {
        (Some(_), Some(k)) if !sign::spots(k).is_empty() => {
            let base = BTreeMap::from([("_n0".to_string(), flat_nrm.clone()), ("mix0".to_string(), matte_mix.clone())]);
            Some(sign::actor_part(&romfs, &cutout, base)?)
        }
        _ => None,
    };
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
                    let spins = *id == 0x0160 && t == "mii_balloon";
                    if spins {
                        textures.insert("_a0".into(), switch_tex_name(t, "Spin"));
                        for uv in &mut uvs {
                            uv.swap(0, 1);
                        }
                    }
                    let key = format!("prop_{id:04x}_{dk}_{}{}", mat.name, ["_out", "", "_halo", "_lit"][class as usize]);
                    let part = merged.entry(key.clone()).or_insert_with(|| Part {
                        name: key.clone(),
                        material: key,
                        donor_material: if spins { scroll.clone() } else if has_alpha { cutout.clone() } else { material.clone() },
                        textures,
                        positions: vec![],
                        normals: vec![],
                        uvs: vec![],
                        uv1: vec![],
                        indices: vec![],
                    });
                    let at = |p: [f64; 3]| {
                        let v = rot([p[0] * gscale[0], p[1] * gscale[1], p[2] * gscale[2]]);
                        place([gpos[0] + v[0], gpos[1] + v[1], gpos[2] + v[2]])
                    };
                    push_prop_draw(part, obj, uvs, mat.double_sided, at, |n| turn(rot(n)));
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
                    uv1: vec![],
                    indices: obj.indices.clone(),
                });
            }
        }
    }
    let white_occ = switch_tex_name("White", "Occ");
    let black_emm = switch_tex_name("Black", "Emm");
    for p in parts.iter_mut().chain(sign_part.iter_mut()) {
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
    if glass == "Mt_Sun" {
        for (m, opacity) in shaft_materials {
            donor.params.insert(m, vec![(SUN_OPACITY_PARAM, opacity)]);
        }
    }
    let raw = bfres_writer::build(file_name, model_name, &parts, &donor)?;
    write_maybe_zs(Path::new(out), &raw)?;
    // The build registers the sign actor only when its model is here, so clear an old one.
    let sign_path = Path::new(out).with_file_name(sign::model_file());
    match &sign_part {
        Some(p) => {
            let (file, model) = (format!("CmnObj_{}", sign::PART), format!("CmnObj_{}_A", sign::PART));
            let sign_raw = bfres_writer::build(&file, &model, std::slice::from_ref(p), &donor)?;
            write_maybe_zs(&sign_path, &sign_raw)?;
            println!("wrote {}: {} vertices, {} bytes before zstd", sign_path.display(), p.positions.len(), sign_raw.len());
        }
        None if sign_path.is_file() => fs::remove_file(&sign_path)?,
        None => {}
    }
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
    let palms: Vec<_> = parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] as u16 == PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
    let track = parsed_kmp.as_ref().map(|k| offtrack::Track::new(k, &kcl_tris));
    let route = track.as_ref().map_or_else(Vec::new, |t| t.route().to_vec());
    let rescue = rescue_floors(&kcl_tris, &palms, &route);
    // Floors cut along the edge of the track, where they reach past it: the pieces off it are
    // rescue ground. The grass around the course is cut the same way.
    let mut off_cache = std::collections::HashMap::new();
    let solid_floor = |t: &kcl::Triangle| facing_up(&t.v) > 0.7 && matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost));
    let mut pieces: std::collections::HashMap<usize, Vec<([[f64; 3]; 3], bool)>> = Default::default();
    let mut ground: Vec<([f64; 4], bool)> = ground_rects(&kcl_tris).into_iter().map(|r| (r, false)).collect();
    if let Some(tr) = &track {
        for (i, t) in kcl_tris.iter().enumerate().filter(|(i, t)| !rescue.contains(i) && solid_floor(t)) {
            let p = tr.split(t.v, &mut off_cache);
            if p.iter().any(|q| q.1) {
                pieces.insert(i, p);
            }
        }
        ground = ground.into_iter().flat_map(|(r, _)| tr.split_rect(r, GROUND_Y, &mut off_cache)).collect();
    }
    let floors: Vec<([[f64; 3]; 3], bool)> = kcl_tris
        .iter()
        .enumerate()
        .flat_map(|(i, t)| match pieces.get(&i) {
            _ if rescue.contains(&i) => vec![(t.v, true)],
            Some(p) => p.clone(),
            None if solid_floor(t) => vec![(t.v, false)],
            None => vec![],
        })
        .collect();
    let landing = offtrack::Landing::new(&floors, &ground, GROUND_Y);
    let (mut n_rescue, mut n_open, mut n_kept_level, mut n_kept_drop, mut n_kept_void) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for (i, t) in kcl_tris.iter().enumerate() {
        if rescue.contains(&i) {
            tris.push(CollisionTri { v: [place(t.v[0]), place(t.v[1]), place(t.v[2])], tag: 6 });
            n_rescue += 1;
            continue;
        }
        // With Lakitu waiting on the ground behind it, an invisible wall only stops tricks and
        // shortcuts, so it stays only with track or nothing behind it.
        if t.flag & 0x1f == 0x0d {
            match offtrack::wall_behind(t, &landing) {
                offtrack::Behind::Rescue => {
                    n_open += 1;
                    continue;
                }
                offtrack::Behind::Track { drop: true } => n_kept_drop += 1,
                offtrack::Behind::Track { drop: false } => n_kept_level += 1,
                offtrack::Behind::Nothing => n_kept_void += 1,
            }
        }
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
        if let Some(p) = pieces.get(&i) {
            for (pv, off) in p {
                tris.push(CollisionTri { v: pv.map(place), tag: if *off { 6 } else { tag } });
                n_rescue += *off as usize;
            }
            continue;
        }
        tris.push(CollisionTri { v, tag });
    }
    let (mut n_ground, mut n_ground_rescue) = (0usize, 0usize);
    for ([x0, z0, x1, z1], off) in &ground {
        let [a, b, c, d] = [[*x0, *z0], [*x0, *z1], [*x1, *z1], [*x1, *z0]].map(|[x, z]| place([x, GROUND_Y, z]));
        let tag = if *off { 6 } else { 1 };
        tris.push(CollisionTri { v: [a, b, c], tag });
        tris.push(CollisionTri { v: [a, c, d], tag });
        n_ground += 2;
        n_ground_rescue += 2 * *off as usize;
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
    // Palm trunks bounce a kart that jumps into them with a trick, like the mall's poles. The Wii
    // gives them no collision.
    let mut n_palms = 0usize;
    for row in parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] as u16 == PALM_GOBJ) {
        tris.extend(palm_trunk(kmp::vec3(row, "pos"), kmp::vec3(row, "scale"), &place));
        n_palms += 1;
    }
    let donor_raw = read_file(&donor_path)?;
    let raw = phive_writer::build_bphsh(&donor_raw, &tris)?;
    write_maybe_zs(Path::new(out), &raw)?;
    println!(
        "wrote {out}: {} tris (road={n_road} offroad={n_off} wall={n_wall} boost={n_boost} pole={n_pole} in {n_pillars} pillars, esc={n_esc} ground={n_ground} ({n_ground_rescue} rescue) palms={n_palms} rescue={n_rescue} opened walls={n_open} kept invisible walls={} ({n_kept_drop} over a drop to track, {n_kept_level} with track level behind, {n_kept_void} with nothing behind) skipped={n_skip}), {} bytes before zstd, start floor y={start_floor_y:?}",
        tris.len(),
        n_kept_drop + n_kept_level + n_kept_void,
        raw.len()
    );
    Ok(())
}

/// Adds one draw of a Wii prop to `part`, with `at` moving each corner into place and `turn`
/// each normal. The donor materials cull back faces, so a `double_sided` Wii material, such as
/// the palm fronds and parasols the kart passes under, also gets each triangle reversed on its
/// own corners with the normals flipped (the course's get theirs from `add_back_faces`). Seen from below, the fronds would otherwise draw only
/// their drooping tips, floating apart from the tree.
fn push_prop_draw(part: &mut Part, obj: &brres::Object, uvs: Vec<[f64; 2]>, double_sided: bool, at: impl Fn([f64; 3]) -> [f64; 3], turn: impl Fn([f64; 3]) -> [f64; 3]) {
    let sides: &[bool] = if double_sided { &[false, true] } else { &[false] };
    for &back in sides {
        let base = part.positions.len() as u32;
        part.positions.extend(obj.positions.iter().map(|&p| at(p)));
        part.normals.extend(obj.normals.iter().map(|&n| if back { turn(n).map(|c| -c) } else { turn(n) }));
        part.uvs.extend(uvs.iter().copied());
        part.indices.extend(obj.indices.chunks_exact(3).flat_map(|t| if back { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] }).map(|i| i + base));
    }
}

/// A course mesh `add_back_faces` adds to, with the lightmap UVs that open-air faces take.
struct BackFaced<'a> {
    positions: &'a mut Vec<[f64; 3]>,
    normals: &'a mut Vec<[f64; 3]>,
    uvs: &'a mut Vec<[f64; 2]>,
    lightmap_uvs: Option<&'a mut Vec<[f64; 2]>>,
    indices: &'a mut Vec<u32>,
}

/// Gives course faces a reversed copy 2 cm behind them, with flipped normals. The Wii mall is
/// single-sided, built to be seen from inside, and Mario Kart World's sun shadow pass culls the
/// faces turned away from the sun, so roofs and walls would let sunlight in; their copies block
/// it. Floors face the sun already and a copy under them would shadow them, so they get one only
/// when `has_floor_below` says they are another floor's ceiling.
///
/// A `double_sided` material (Wii cull mode 0, such as `fence_m`, `shop2_m` and `water_m`)
/// gets a copy of every face, floors too: that copy is the back face the Wii draws, as
/// `push_prop_draw` gives the props theirs. It sits 2 cm back rather than on the face so it
/// blocks the sun as well. Each view sees one of the two windings, so a translucent face doesn't
/// draw twice over itself.
fn add_back_faces(mesh: &mut BackFaced, double_sided: bool, has_floor_below: impl Fn([f64; 3]) -> bool) {
    let mut back_ix = vec![];
    for tri in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|k| mesh.positions[tri[k] as usize]);
        let n = face_normal(a, b, c);
        let centre = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0);
        if n[1] >= 0.3 && !double_sided && !has_floor_below(centre) {
            continue;
        }
        for k in [0, 2, 1] {
            let i = tri[k] as usize;
            let p = mesh.positions[i];
            back_ix.push(mesh.positions.len() as u32);
            mesh.positions.push([p[0] - 0.02 * n[0], p[1] - 0.02 * n[1], p[2] - 0.02 * n[2]]);
            let vn = mesh.normals[i];
            mesh.normals.push([-vn[0], -vn[1], -vn[2]]);
            mesh.uvs.push(mesh.uvs[i]);
            if let Some(lm) = mesh.lightmap_uvs.as_mut() {
                lm.push(lm[i]);
            }
        }
    }
    mesh.indices.extend(back_ix);
}

/// Collision for the palm at KMP `pos` and `scale`: an eight-sided tag-4 pole up its trunk.
fn palm_trunk(base: [f64; 3], scale: [f64; 3], place: impl Fn([f64; 3]) -> [f64; 3]) -> Vec<CollisionTri> {
    let ring = |y: f64| -> Vec<[f64; 3]> {
        (0..8)
            .map(|k| {
                let a = k as f64 * std::f64::consts::TAU / 8.0;
                let r = PALM_TRUNK[0] * scale[0].max(scale[2]);
                place([base[0] + r * a.cos(), base[1] + y * scale[1], base[2] + r * a.sin()])
            })
            .collect()
    };
    let (lo, hi) = (ring(0.0), ring(PALM_TRUNK[1]));
    let mut tris = vec![];
    for k in 0..8 {
        let j = (k + 1) % 8;
        // Both windings, so the trunk is solid whichever way a face points.
        for v in [[lo[k], hi[k], lo[j]], [lo[j], hi[k], hi[j]], [lo[k], lo[j], hi[k]], [lo[j], hi[j], hi[k]]] {
            tris.push(CollisionTri { v, tag: 4 });
        }
    }
    tris
}

/// The upward-facing share of a triangle's normal, from -1 (ceiling) to 1 (floor).
fn facing_up(v: &[[f64; 3]; 3]) -> f64 {
    let (e1, e2) = ([0, 1, 2].map(|k| v[1][k] - v[0][k]), [0, 1, 2].map(|k| v[2][k] - v[0][k]));
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    n[1] / (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12)
}

/// Height of triangle `t` above (x, z), if (x, z) is inside it in plan.
fn height_at(t: &kcl::Triangle, x: f64, z: f64) -> Option<f64> {
    kcl::floor_at_any(std::slice::from_ref(t), x, z)
}

/// Out-of-bounds ground, as indices into `tris`, where Lakitu picks up a kart that lands. There
/// are two kinds:
/// - floors under a Wii fall boundary (type 0x10). On the Wii a kart that drops through that plane
///   is rescued; here it can fall to the floor below and is rescued there.
/// - item-road beds (type 0x09) that a palm stands in and that are raised 20-300 units above the
///   ground around them: the grass in the planters. The Wii uses item road for many surfaces
///   karts don't drive on, such as shelves, ledges and escalator thresholds, so a bed qualifies
///   only with a palm in it, or with an invisible wall (type 0x0d) standing on its rim, as the
///   Wii fences off the planters that have no palm.
///
/// A face the route passes over (any of `route`, within `ROUTE_RESCUE_CLEARANCE` in height) is
/// never rescue ground.
fn rescue_floors(tris: &[kcl::Triangle], palms: &[[f64; 3]], route: &[[f64; 3]]) -> std::collections::HashSet<usize> {
    let fall: Vec<kcl::Triangle> = tris.iter().filter(|t| t.flag & 0x1f == 0x10).copied().collect();
    let centre = |t: &kcl::Triangle| [0, 1, 2].map(|a| (t.v[0][a] + t.v[1][a] + t.v[2][a]) / 3.0);
    let is_floor = |t: &kcl::Triangle| facing_up(&t.v) > 0.7;
    let mut out: std::collections::HashSet<usize> = tris
        .iter()
        .enumerate()
        .filter(|(_, t)| t.flag & 0x1f != 0x10 && is_floor(t) && kcl::classify(t.flag).is_some())
        .filter(|(_, t)| {
            let c = centre(t);
            kcl::floor_at_any(&fall, c[0], c[2]).is_some_and(|y| y > c[1] + 1.0)
        })
        .map(|(i, _)| i)
        .collect();

    // Item-road floor patches, joined where faces share a corner.
    let beds: Vec<usize> = (0..tris.len()).filter(|&i| tris[i].flag & 0x1f == 0x09 && is_floor(&tris[i])).collect();
    let mut parent: Vec<usize> = (0..beds.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut corners: std::collections::HashMap<[i64; 3], usize> = Default::default();
    for (k, &i) in beds.iter().enumerate() {
        for v in tris[i].v {
            let key = v.map(|x| (x * 0.5).round() as i64);
            match corners.get(&key) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, k), root(&mut parent, j));
                    parent[a] = b;
                }
                None => {
                    corners.insert(key, k);
                }
            }
        }
    }
    let mut patches: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for k in 0..beds.len() {
        let r = root(&mut parent, k);
        patches.entry(r).or_default().push(beds[k]);
    }
    let walls: Vec<&kcl::Triangle> = tris.iter().filter(|t| t.flag & 0x1f == 0x0d).collect();
    for patch in patches.values() {
        let has_palm = palms.iter().any(|p| patch.iter().any(|&i| height_at(&tris[i], p[0], p[2]).is_some()));
        let rimmed = walls.iter().any(|w| {
            let foot = w.v.iter().map(|v| v[1]).fold(f64::MAX, f64::min);
            w.v.iter().filter(|v| v[1] < foot + 1.0).any(|v| patch.iter().any(|&i| near_face(&tris[i], *v, RIM_REACH)))
        });
        // The highest other floor under each face's centre, within 300 units.
        let raised = patch
            .iter()
            .filter(|&&i| {
                let c = centre(&tris[i]);
                let below = tris
                    .iter()
                    .filter(|u| u.flag & 0x1f != 0x09 && is_floor(u) && kcl::classify(u.flag).is_some())
                    .filter_map(|u| height_at(u, c[0], c[2]))
                    .filter(|&y| y < c[1] - 1.0)
                    .fold(None, |m: Option<f64>, y| Some(m.map_or(y, |m| m.max(y))));
                below.is_some_and(|y| (20.0..=300.0).contains(&(c[1] - y)))
            })
            .count();
        if (has_palm || rimmed) && raised * 2 > patch.len() {
            out.extend(patch.iter().copied());
        }
    }
    out.retain(|&i| !route.iter().any(|p| height_at(&tris[i], p[0], p[2]).is_some_and(|y| (y - p[1]).abs() <= ROUTE_RESCUE_CLEARANCE)));
    out
}

/// How far an invisible wall's foot may sit from a bed, in plan and in height, to stand on its
/// rim, in Wii units.
const RIM_REACH: f64 = 80.0;

/// Whether `p` lies within `reach` of triangle `t`: in plan, and in height within its span.
fn near_face(t: &kcl::Triangle, p: [f64; 3], reach: f64) -> bool {
    let (lo, hi) = t.v.iter().fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(v[1]), h.max(v[1])));
    if p[1] < lo - reach || p[1] > hi + reach {
        return false;
    }
    if height_at(t, p[0], p[2]).is_some() {
        return true;
    }
    (0..3).any(|k| {
        let (a, b) = (t.v[k], t.v[(k + 1) % 3]);
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        let s = (((p[0] - a[0]) * dx + (p[2] - a[2]) * dz) / (dx * dx + dz * dz).max(1e-12)).clamp(0.0, 1.0);
        (a[0] + s * dx - p[0]).hypot(a[2] + s * dz - p[2]) <= reach
    })
}

/// How far above or below the route a floor it passes over still counts as the route's
/// floor, in Wii units.
const ROUTE_RESCUE_CLEARANCE: f64 = 600.0;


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

/// Collision faces whose corners are this close (in metres) belong to the same upright group.
const CORNER_CELL: f64 = 0.05;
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
    // Faces join when corners lie within a grid cell of each other. Wii collision faces don't
    // always share exact corners, so neighbouring cells count too.
    let mut owner: BTreeMap<[i64; 3], usize> = BTreeMap::new();
    for (k, &i) in upright.iter().enumerate() {
        for v in tris[i].v {
            let key = v.map(|x| (x / CORNER_CELL).round() as i64);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(&o) = owner.get(&[key[0] + dx, key[1] + dy, key[2] + dz]) {
                            let (ra, rb) = (find(&mut parent, o), find(&mut parent, k));
                            parent[ra] = rb;
                        }
                    }
                }
            }
            owner.entry(key).or_insert(k);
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

/// The Wii Coconut Mall files for tests that check the real course: `MKW_WII_COURSE`, else
/// `extracted/wii/shopping_course` in the checkout. None where the game files aren't present, and
/// those tests then pass without checking anything.
#[cfg(test)]
pub(crate) fn wii_course_dir() -> Option<PathBuf> {
    let dir = env::var_os("MKW_WII_COURSE")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/wii/shopping_course"));
    dir.join("course.kmp").is_file().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Lighting with `roofs` and `skies` filed into its cells the way `Lighting::new` files them.
    fn lighting(roofs: &[[[f64; 3]; 3]], skies: &[[[f64; 3]; 3]]) -> Lighting {
        let file = |tris: &[[[f64; 3]; 3]]| {
            let mut cells: std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>> = Default::default();
            let cell = |x: f64| (x / Lighting::CELL).floor() as i64;
            for v in tris {
                for cx in v.iter().map(|p| cell(p[0])).min().unwrap()..=v.iter().map(|p| cell(p[0])).max().unwrap() {
                    for cz in v.iter().map(|p| cell(p[2])).min().unwrap()..=v.iter().map(|p| cell(p[2])).max().unwrap() {
                        cells.entry((cx, cz)).or_default().push(*v);
                    }
                }
            }
            cells
        };
        Lighting { roofs: file(roofs), skies: file(skies), shafts: vec![] }
    }

    /// Two triangles covering x and z from `x0`/`z0` to `x1`/`z1` at height `y`.
    fn quad(x0: f64, x1: f64, z0: f64, z1: f64, y: f64) -> [[[f64; 3]; 3]; 2] {
        [[[x0, y, z0], [x1, y, z0], [x1, y, z1]], [[x0, y, z0], [x1, y, z1], [x0, y, z1]]]
    }

    #[test]
    fn boost_strips_without_a_floor_take_their_wood_frame() {
        // A frame board along X whose atlas band runs from T 1.067 at z 0 to 1.134 at z 1.
        let frame = ([[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 1.0]], [[2.0, 1.067], [3.0, 1.067], [2.0, 1.134]]);
        assert!(is_board(frame.1));
        assert!(!is_board([[2.0, 0.2], [3.0, 0.2], [2.0, 0.3]]));
        // A strip face 3 m inside the frame finds it; one 20 m away does not.
        assert!(board_near(&[frame], [5.0, 0.0, 4.0]).is_some());
        assert!(board_near(&[frame], [5.0, 0.0, 24.0]).is_none());
        // The board texture's T counts boards across: one per metre here, as wide as the frame.
        let [u, v] = board_uv(frame.0, frame.1, [5.0, 0.0, 3.5]);
        assert!((u - 2.5).abs() < 1e-9 && (v - 3.5).abs() < 1e-9);
        // A floor under the strip still wins, and the nearest floor is the last resort.
        let floor: FloorTri = ("sh_road".into(), "Matte".into(), [[0.0, 0.0, 0.0], [20.0, 0.0, 0.0], [0.0, 0.0, 20.0]], [[0.0; 2]; 3]);
        assert!(floor_holding(&[floor.clone()], [1.0, 0.1, 1.0]).is_some());
        assert!(floor_holding(&[floor.clone()], [30.0, 0.1, 30.0]).is_none());
        assert!(floor_nearest(&[floor], [30.0, 0.1, 30.0]).is_some());
    }

    #[test]
    fn band_texture_repeats_one_band() {
        // Rows 0-3 red, 4-7 green, 8-15 blue; the band of rows 4-8 comes out all green.
        let rgba: Vec<u8> = (0..16).flat_map(|y| if y < 4 { [255, 0, 0, 255] } else if y < 8 { [0, 255, 0, 255] } else { [0, 0, 255, 255] }).collect();
        let out = band_texture(&rgba, 1, 16, [4.5 / 16.0, 7.5 / 16.0], 4);
        assert_eq!(out.height, 4);
        assert!(out.rgba.chunks_exact(4).all(|p| p == [0, 255, 0, 255]));
    }

    #[test]
    fn only_scrolls_near_the_models_one_scroll_take_it() {
        // The fountain water: one repeat along T every 64 frames.
        assert!(takes_uv_scroll([0.0, 1.0 / 64.0]));
        // The pool waves and the sky drift far slower; the dash strip runs sideways.
        assert!(!takes_uv_scroll([-0.0001, 0.0001]));
        assert!(!takes_uv_scroll([-0.00025, 0.0]));
        assert!(!takes_uv_scroll([0.005, 0.005]));
        // Backwards along T, or more than twice as fast.
        assert!(!takes_uv_scroll([0.0, -0.02]));
        assert!(!takes_uv_scroll([0.0, 0.05]));
    }

    #[test]
    fn treads_keep_their_donor_off_the_srt0_path() {
        assert_eq!(TREADS_COPY, Copies::Scroll);
        // Whatever the Wii scrolls, the SRT0 path's only scrolling donor is the treads' own, and
        // a cutout never scrolls.
        for speed in [None, Some([0.0, 1.0 / 64.0]), Some([0.0, UV_SCROLL_PER_FRAME]), Some([-0.00025, 0.0]), Some([0.0, 0.05])] {
            assert_eq!(course_donor(speed, true), Copies::Cutout, "{speed:?}");
            let opaque = course_donor(speed, false);
            assert!(opaque == Copies::Material || opaque == TREADS_COPY, "{speed:?}: {opaque:?}");
        }
        assert_eq!(course_donor(Some([0.0, 1.0 / 64.0]), false), TREADS_COPY);
        assert_eq!(course_donor(None, false), Copies::Material);
        // The escalator file has no SRT0, so no tread material takes a scroll speed from one.
        let Some(dir) = wii_course_dir() else { return };
        let escalator = brres::load(&fs::read(dir.join("escalator.brres")).unwrap()).unwrap();
        assert!(escalator.scrolls.is_empty(), "{:?}", escalator.scrolls);
    }

    #[test]
    fn scroll_donor_draws_the_albedo_untinted() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(check_scroll_donor("Mt_CmnTex_Stage_DonkeyKong_Wire_00", &names(&["_a0", "_n0", "_occ0", "mix0"])).is_ok());
        assert!(check_scroll_donor("Mt_GoalNeon_Cutout", &names(&["_a0", "_e0"])).is_err());
        assert!(check_scroll_donor("no albedo", &names(&["_n0", "mix0"])).is_err());
    }

    #[test]
    fn lightmap_uvs_follow_the_vertices_subset_keeps() {
        let positions: Vec<[f64; 3]> = (0..5).map(|i| [i as f64, 0.0, 0.0]).collect();
        let normals = vec![[0.0, 1.0, 0.0]; 5];
        let uvs: Vec<[f64; 2]> = (0..5).map(|i| [i as f64, 0.0]).collect();
        let lightmap: Vec<[f64; 2]> = (0..5).map(|i| [0.0, i as f64 / 10.0]).collect();
        let tris = [4, 1, 3, 3, 1, 0];
        let (kept, _, _, _) = subset(&positions, &normals, &uvs, &tris);
        let lm = subset_values(&lightmap, &tris);
        assert_eq!(lm.len(), kept.len());
        for (p, uv) in kept.iter().zip(&lm) {
            assert_eq!(uv[1], p[0] / 10.0);
        }
    }

    #[test]
    fn lightmap_occlusion_leaves_the_lit_tenth_unshaded() {
        let rgba: Vec<u8> = (0..100u32).flat_map(|i| [(i * 2) as u8, (i * 2) as u8, (i * 2) as u8, 255]).collect();
        let occ = lightmap_occ(&rgba);
        assert_eq!(occ.len(), rgba.len());
        assert_eq!(&occ[90 * 4..90 * 4 + 4], &[255; 4]);
        assert_eq!(&occ[99 * 4..99 * 4 + 4], &[255; 4]);
        assert_eq!(occ[45 * 4], 128);
        assert_eq!(occ[0], 0);
    }

    #[test]
    fn glass_canopy_far_from_a_roof_is_open_air() {
        let glass = quad(-100.0, 100.0, -100.0, 100.0, 30.0);
        let canopy = lighting(&[], &glass);
        assert_eq!(canopy.class([0.0, 0.0, 0.0]), 0);
        // A skylight cut into a roof: roof from x 10 on, glass over the rest.
        let roof = quad(10.0, 100.0, -100.0, 100.0, 30.0);
        let skylight = lighting(&roof, &glass);
        assert_eq!(skylight.class([4.0, 0.0, 0.0]), 3);
        assert_eq!(skylight.class([-20.0, 0.0, 0.0]), 0);
        assert_eq!(skylight.class([20.0, 0.0, 0.0]), 1);
    }

    #[test]
    fn long_faces_take_the_class_of_most_of_their_area() {
        // Roofed from x 0 on, glass over the rest: skylit from x -8 to 0, open air beyond.
        let light = lighting(&quad(0.0, 200.0, -200.0, 200.0, 10.0), &quad(-200.0, 0.0, -200.0, 200.0, 10.0));
        // Its centre (x -4) is skylit, but just over half its area is open air.
        let face = [[-60.0, 0.0, -10.0], [-60.0, 0.0, 10.0], [108.0, 0.0, 0.0]];
        assert_eq!(light.class([-4.0, 0.0, 0.0]), 3);
        assert_eq!(face_class(&light, face), 0);
        // A small face takes the class at its centre.
        assert_eq!(face_class(&light, [[-5.0, 0.0, -1.0], [-5.0, 0.0, 1.0], [-2.0, 0.0, 0.0]]), 3);
    }

    #[test]
    fn the_route_floor_is_never_rescue() {
        // A floor at y 0 under a Wii fall plane at y 100, both 1000 units square.
        let square = |y: f64, flag: u16| {
            let c = [[0.0, y, 0.0], [0.0, y, 1000.0], [1000.0, y, 1000.0], [1000.0, y, 0.0]];
            [kcl::Triangle { v: [c[0], c[1], c[2]], flag }, kcl::Triangle { v: [c[0], c[2], c[3]], flag }]
        };
        let tris: Vec<kcl::Triangle> = square(0.0, 0x00).into_iter().chain(square(100.0, 0x10)).collect();
        assert_eq!(rescue_floors(&tris, &[], &[]).len(), 2);
        // The route crosses the first floor face only; a route on a floor 2000 units up counts for neither.
        assert_eq!(rescue_floors(&tris, &[], &[[100.0, 20.0, 800.0]]).into_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(rescue_floors(&tris, &[], &[[100.0, 2000.0, 800.0]]).len(), 2);
    }

    /// Two floor triangles covering the square from (x0, z0) to (x1, z1) at height `y`.
    fn floor_square(x0: f64, z0: f64, x1: f64, z1: f64, y: f64, flag: u16) -> [kcl::Triangle; 2] {
        let c = [[x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0]];
        [kcl::Triangle { v: [c[0], c[1], c[2]], flag }, kcl::Triangle { v: [c[0], c[2], c[3]], flag }]
    }

    #[test]
    fn planters_fenced_by_invisible_walls_are_rescue() {
        // A planter bed raised 100 over the road, with no palm in it.
        let mut tris: Vec<kcl::Triangle> = floor_square(0.0, 0.0, 3000.0, 3000.0, 0.0, 0x00).into_iter().chain(floor_square(1000.0, 1000.0, 2000.0, 2000.0, 100.0, 0x09)).collect();
        assert!(rescue_floors(&tris, &[], &[]).is_empty());
        // An invisible wall standing on its rim.
        tris.push(kcl::Triangle { v: [[1000.0, 100.0, 1000.0], [1000.0, 100.0, 2000.0], [1000.0, 600.0, 1500.0]], flag: 0x0d });
        let mut beds: Vec<usize> = rescue_floors(&tris, &[], &[]).into_iter().collect();
        beds.sort();
        assert_eq!(beds, [2, 3]);
    }

    #[test]
    fn invisible_walls_stay_only_without_rescue_ground_behind() {
        // A wall along x = 0 standing on y = 0.
        let wall = kcl::Triangle { v: [[0.0, 0.0, -500.0], [0.0, 0.0, 500.0], [0.0, 400.0, 0.0]], flag: 0x0d };
        let side = |x0: f64, rescue: bool| floor_square(x0, -1000.0, x0 + 1000.0, 1000.0, 0.0, 0).map(|t| (t.v, rescue));
        let track_and_rescue: Vec<_> = side(-1000.0, false).into_iter().chain(side(0.0, true)).collect();
        let behind = |floors: &[([[f64; 3]; 3], bool)], ground: &[([f64; 4], bool)], t: &kcl::Triangle| offtrack::wall_behind(t, &offtrack::Landing::new(floors, ground, GROUND_Y));
        assert!(matches!(behind(&track_and_rescue, &[], &wall), offtrack::Behind::Rescue));
        let track_both: Vec<_> = side(-1000.0, false).into_iter().chain(side(0.0, false)).collect();
        assert!(matches!(behind(&track_both, &[], &wall), offtrack::Behind::Track { drop: false }));
        // Over a drop with no floor, the grass below counts when it is rescue ground.
        let high = kcl::Triangle { v: wall.v.map(|v| [v[0], v[1] + 2000.0, v[2]]), flag: 0x0d };
        assert!(matches!(behind(&[], &[], &high), offtrack::Behind::Nothing));
        assert!(matches!(behind(&[], &[([-2000.0, -2000.0, 2000.0, 2000.0], true)], &high), offtrack::Behind::Rescue));
        // Standing high over track on both sides, it is level; on a balcony over track below, a drop.
        assert!(matches!(behind(&track_both, &[], &high), offtrack::Behind::Track { drop: false }));
        let balcony: Vec<_> = floor_square(-1000.0, -1000.0, 0.0, 1000.0, 2000.0, 0).map(|t| (t.v, false)).into_iter().chain(side(0.0, false)).collect();
        assert!(matches!(behind(&balcony, &[], &high), offtrack::Behind::Track { drop: true }));
    }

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
    fn shaft_profile_rises_then_fades() {
        let peak = (0..=100).map(|i| shaft_profile(i as f64 / 100.0)).fold(0.0, f64::max);
        assert!((peak - 1.0).abs() < 0.01);
        assert_eq!(shaft_profile(0.0), 0.0);
        assert!(shaft_profile(1.0) < 1e-9);
        assert!(shaft_profile(0.3) > shaft_profile(0.6) && shaft_profile(0.6) > shaft_profile(0.9));
    }

    #[test]
    fn shaft_bands_cover_the_curtain() {
        // One quad 10 m tall, V 0 at the top and 1 at the foot, as two triangles.
        let c = |x: f64, y: f64| ShaftCorner { p: [x, y, 0.0], n: [0.0, 0.0, 1.0], uv: [x, (10.0 - y) / 10.0] };
        let tris = [[c(0.0, 10.0), c(0.0, 0.0), c(2.0, 0.0)], [c(0.0, 10.0), c(2.0, 0.0), c(2.0, 10.0)]];
        let bands = shaft_bands(&tris);
        assert_eq!(bands.len(), SHAFT_BANDS);
        let area = |t: &[ShaftCorner; 3]| {
            let (a, b, c) = (t[0].p, t[1].p, t[2].p);
            ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / 2.0
        };
        for (b, band) in bands.iter().enumerate() {
            let (top, foot) = (10.0 - b as f64, 9.0 - b as f64);
            for t in band {
                assert!(area(t) > 0.0, "winding kept");
                for k in t {
                    assert!(k.p[1] <= top + 1e-9 && k.p[1] >= foot - 1e-9);
                    assert!((k.uv[1] - (10.0 - k.p[1]) / 10.0).abs() < 1e-9);
                }
            }
            assert!((band.iter().map(area).sum::<f64>() - 2.0).abs() < 1e-9);
        }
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

    fn empty_part() -> Part {
        Part { name: "p".into(), material: "p".into(), donor_material: "d".into(), textures: BTreeMap::new(), positions: vec![], normals: vec![], uvs: vec![], uv1: vec![], indices: vec![] }
    }

    /// Upward component of each triangle's winding normal in `part`.
    fn facing_ys(part: &Part) -> Vec<f64> {
        part.indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|k| part.positions[t[k] as usize]);
                let (e1, e2) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
                e1[2] * e2[0] - e1[0] * e2[2]
            })
            .collect()
    }

    #[test]
    fn double_sided_props_draw_their_back_faces() {
        let obj = brres::Object {
            name: "o".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: vec![[0.0, 1.0, 0.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            uv1: vec![],
            has_uv1: false,
            indices: vec![0, 1, 2],
        };
        let mut one = empty_part();
        push_prop_draw(&mut one, &obj, obj.uvs.clone(), false, |p| p, |n| n);
        assert_eq!((one.positions.len(), one.indices.len()), (3, 3));
        let mut both = empty_part();
        push_prop_draw(&mut both, &obj, obj.uvs.clone(), true, |p| p, |n| n);
        assert_eq!((both.positions.len(), both.uvs.len(), both.indices.len()), (6, 6, 6));
        let ys = facing_ys(&both);
        assert!(ys[0] * ys[1] < 0.0, "the copy faces the other way: {ys:?}");
        assert_eq!(both.normals[3], [0.0, -1.0, 0.0]);
    }

    /// For each face of `indices` among the first `orig` corners' faces: whether a face with its
    /// centre within 3 cm faces the other way.
    fn reversed_twins(positions: &[[f64; 3]], indices: &[u32], orig: usize) -> Vec<bool> {
        let faces: Vec<([f64; 3], [f64; 3])> = indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|k| positions[t[k] as usize]);
                ([0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0), face_normal(a, b, c))
            })
            .collect();
        faces[..orig / 3]
            .iter()
            .map(|(c, n)| faces.iter().any(|(c2, n2)| (0..3).map(|k| (c[k] - c2[k]).powi(2)).sum::<f64>() < 0.03f64.powi(2) && (0..3).map(|k| n[k] * n2[k]).sum::<f64>() < -0.9))
            .collect()
    }

    #[test]
    fn cull_off_floors_get_back_faces_and_plain_floors_do_not() {
        let floor = || (vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]], vec![[0.0, 1.0, 0.0]; 3], vec![[0.0, 0.0]; 3], vec![0u32, 1, 2]);
        for (double_sided, faces) in [(false, 3), (true, 6)] {
            let (mut positions, mut normals, mut uvs, mut indices) = floor();
            let mut lightmap = vec![[0.5, 0.5]; 3];
            add_back_faces(&mut BackFaced { positions: &mut positions, normals: &mut normals, uvs: &mut uvs, lightmap_uvs: Some(&mut lightmap), indices: &mut indices }, double_sided, |_| false);
            assert_eq!((indices.len(), positions.len(), normals.len(), uvs.len(), lightmap.len()), (faces, faces, faces, faces, faces), "double_sided {double_sided}");
        }
    }

    #[test]
    fn cull_off_course_materials_draw_both_windings() {
        let Some(dir) = wii_course_dir() else { return };
        let course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let mut checked = vec![];
        for m in &course.models {
            for d in &m.draws {
                let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                // The skylight shafts (`spot_m`) draw both windings of each band themselves.
                if !mat.double_sided || mat.name == "spot_m" || obj.indices.is_empty() {
                    continue;
                }
                let (mut positions, mut normals, mut uvs, mut indices) = (obj.positions.clone(), obj.normals.clone(), obj.uvs.clone(), obj.indices.clone());
                let orig = indices.len();
                // Nothing below: an open floor only keeps its underside for its cull mode.
                add_back_faces(&mut BackFaced { positions: &mut positions, normals: &mut normals, uvs: &mut uvs, lightmap_uvs: None, indices: &mut indices }, mat.double_sided, |_| false);
                let twins = reversed_twins(&positions, &indices, orig);
                let missing = twins.iter().filter(|&&t| !t).count();
                assert_eq!(missing, 0, "{}: {missing} of {} faces have no reversed twin", mat.name, twins.len());
                checked.push(mat.name.clone());
            }
        }
        checked.sort();
        checked.dedup();
        assert_eq!(checked, ["fence_m", "shop2_m", "water_m"]);
    }

    #[test]
    fn palm_fronds_and_parasols_show_from_below() {
        let Some(dir) = wii_course_dir() else { return };
        for (file, model) in [("PalmTree.brres", "PalmTree"), ("parasol.brres", "parasol")] {
            let a = brres::load(&fs::read(dir.join(file)).unwrap()).unwrap();
            let m = a.models.iter().find(|m| m.name == model).unwrap();
            for d in &m.draws {
                let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                assert!(mat.double_sided, "{model}: the Wii draws {} from both sides", mat.name);
                let mut part = empty_part();
                push_prop_draw(&mut part, obj, obj.uvs.clone(), mat.double_sided, |p| p, |n| n);
                let ys = facing_ys(&part);
                let (up, down) = (ys.iter().filter(|&&y| y > 0.0).count(), ys.iter().filter(|&&y| y < 0.0).count());
                assert_eq!(up, down, "{model}: every face turned up has a twin turned down");
                assert_eq!(part.indices.len(), 2 * obj.indices.len());
            }
        }
    }

    #[test]
    fn palm_trunks_are_tag_4_poles_up_the_trunk() {
        let place = |p: [f64; 3]| p.map(|x| x * SCALE[0]);
        let (base, scale) = ([-19250.0, 852.0, -4171.0], [1.5, 1.0, 1.5]);
        let tris = palm_trunk(base, scale, place);
        assert_eq!(tris.len(), 32);
        assert!(tris.iter().all(|t| t.tag == 4), "a trunk face is not the pole tag");
        // From the palm's origin, which sits under the planter floor, to where the fronds start.
        let ys: Vec<f64> = tris.iter().flat_map(|t| t.v.map(|p| p[1])).collect();
        let (lo, hi) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
        assert!((lo - base[1] * SCALE[1]).abs() < 1e-9);
        assert!(hi - lo >= 1300.0 * scale[1] * SCALE[1]);
        // Every face stands upright around the palm, so a kart meets it side on.
        for t in &tris {
            let mid = [0, 2].map(|k| (t.v[0][k] + t.v[1][k] + t.v[2][k]) / 3.0 - base[k] * SCALE[k]);
            assert!(mid[0].hypot(mid[1]) > 0.5, "face {t:?} off the trunk");
        }
    }

    #[test]
    fn pillars_bounce_as_tag_4_poles() {
        // Two triangles of upright wall from a to b, 10 m tall.
        let side = |a: [f64; 2], b: [f64; 2]| {
            let (p, q) = ([a[0], 0.0, a[1]], [b[0], 0.0, b[1]]);
            let (pt, qt) = ([a[0], 10.0, a[1]], [b[0], 10.0, b[1]]);
            [CollisionTri { v: [p, q, qt], tag: 5 }, CollisionTri { v: [p, qt, pt], tag: 5 }]
        };
        // A 2 m square pillar whose last face is 3 cm off the others, as Wii collision faces often
        // are, beside a 30 m wall.
        let mut tris: Vec<CollisionTri> = [
            side([0.0, 0.0], [2.0, 0.0]),
            side([2.0, 0.0], [2.0, 2.0]),
            side([2.0, 2.0], [0.0, 2.0]),
            side([-0.03, 2.0], [-0.03, 0.0]),
            side([10.0, 0.0], [40.0, 0.0]),
        ]
        .concat();
        assert_eq!(tag_pillars(&mut tris), (8, 1));
        assert!(tris[..8].iter().all(|t| t.tag == 4), "the pillar lost its pole tag");
        assert!(tris[8..].iter().all(|t| t.tag == 5), "the long wall became a pole");
    }

    #[test]
    fn coconut_mall_route_floor_is_never_rescue() {
        let Some(dir) = wii_course_dir() else { return };
        let tris = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let palms: Vec<_> = k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
        let track = offtrack::Track::new(&k, &tris);
        let rescue = rescue_floors(&tris, &palms, track.route());
        // The floor pieces off the track are rescue ground too.
        let mut cache = std::collections::HashMap::new();
        let off: Vec<kcl::Triangle> = tris
            .iter()
            .filter(|t| facing_up(&t.v) > 0.7 && matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost)))
            .flat_map(|t| track.split(t.v, &mut cache))
            .filter(|p| p.1)
            .map(|p| kcl::Triangle { v: p.0, flag: 0 })
            .collect();
        // Rescue faces and off-track pieces a kart at `p` drives on: from 600 units under it to
        // just above.
        let drives_on = |t: &kcl::Triangle, p: [f64; 3]| height_at(t, p[0], p[2]).is_some_and(|y| y > p[1] - 600.0 && y < p[1] + 50.0);
        let under = |p: [f64; 3]| -> Vec<usize> {
            let faces = rescue.iter().copied().filter(|&i| drives_on(&tris[i], p));
            faces.chain((0..off.len()).filter(|&i| drives_on(&off[i], p)).map(|i| tris.len() + i)).collect()
        };

        // The main road from the start to the first fountain: enemy route groups from the first,
        // each to the first group after it, up to the route point nearest a fountain.
        let enpt: Vec<[f64; 3]> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
        let enph = k.rows("ENPH");
        let fountains: Vec<[f64; 3]> = k.rows("GOBJ").iter().filter(|r| r["id"][0] == 11.0).map(|r| kmp::vec3(r, "pos")).collect();
        let nearest = |f: &[f64; 3]| (0..enpt.len()).min_by(|&a, &b| (enpt[a][0] - f[0]).hypot(enpt[a][2] - f[2]).total_cmp(&(enpt[b][0] - f[0]).hypot(enpt[b][2] - f[2])));
        let at_fountain: Vec<usize> = fountains.iter().filter_map(nearest).collect();
        let (mut road, mut g, mut seen) = (vec![], 0usize, std::collections::HashSet::new());
        'walk: while seen.insert(g) {
            let (s, n) = (enph[g]["start"][0] as usize, enph[g]["length"][0] as usize);
            for i in s..s + n {
                road.push(enpt[i]);
                if at_fountain.contains(&i) {
                    break 'walk;
                }
            }
            match enph[g]["next"].first() {
                Some(&nx) if nx != 255.0 => g = nx as usize,
                _ => break,
            }
        }
        assert!(road.len() > 20, "the walk to the first fountain found {} route points", road.len());
        for w in road.windows(2) {
            for s in 0..=4 {
                let p = [0, 1, 2].map(|a| w[0][a] + (w[1][a] - w[0][a]) * s as f64 / 4.0);
                assert!(under(p).is_empty(), "Rescue under the main road before the first fountain at {p:.0?}");
            }
        }

        // The first shortcut tunnel: the checkpoint group off the main loop, on the floor nearest
        // the route there (the ground floor runs under it).
        let (ckph, ckpt) = (k.rows("CKPH"), k.rows("CKPT"));
        let mut main = vec![0usize];
        while let Some(&nx) = ckph[*main.last().unwrap()]["next"].first().filter(|&&n| n != 255.0 && n != 0.0) {
            main.push(nx as usize);
        }
        let tunnel: Vec<usize> = (0..ckph.len()).filter(|g| !main.contains(g)).collect();
        assert!(!tunnel.is_empty(), "no checkpoint group off the main loop");
        for g in tunnel {
            let (s, n) = (ckph[g]["start"][0] as usize, ckph[g]["length"][0] as usize);
            for c in &ckpt[s..s + n] {
                let (l, r) = (&c["left"], &c["right"]);
                let (x, z) = ((l[0] + r[0]) / 2.0, (l[1] + r[1]) / 2.0);
                let route_y = track.route().iter().min_by(|a, b| (a[0] - x).hypot(a[2] - z).total_cmp(&(b[0] - x).hypot(b[2] - z))).map_or(0.0, |r| r[1]);
                let floor = tris
                    .iter()
                    .filter(|t| facing_up(&t.v) > 0.7 && matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost)))
                    .filter_map(|t| height_at(t, x, z))
                    .min_by(|a, b| (a - route_y).abs().total_cmp(&(b - route_y).abs()))
                    .unwrap_or(f64::MAX);
                assert!(floor < f64::MAX, "no floor under tunnel checkpoint at ({x:.0}, {z:.0})");
                assert!(under([x, floor, z]).is_empty(), "Rescue in the shortcut tunnel at ({x:.0}, {floor:.0}, {z:.0})");
            }
        }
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

    /// Whether any face passes more than `CEILING_GAP` below `p`.
    fn has_floor_below(&self, p: [f64; 3]) -> bool {
        Self::faces_at(&self.roofs, p, |y| y < p[1] - CEILING_GAP)
    }

    /// Whether any face passes more than 1.5 m above `p`.
    fn is_roofed(&self, p: [f64; 3]) -> bool {
        Self::covered(&self.roofs, p)
    }

    /// Whether any face in `cells` passes more than 1.5 m above `p`.
    fn covered(cells: &std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>>, p: [f64; 3]) -> bool {
        Self::faces_at(cells, p, |y| y > p[1] + 1.5)
    }

    /// Whether any face in `cells` whose XZ outline holds `p` passes there at a height `wanted` accepts.
    fn faces_at(cells: &std::collections::HashMap<(i64, i64), Vec<[[f64; 3]; 3]>>, p: [f64; 3], wanted: impl Fn(f64) -> bool) -> bool {
        let key = ((p[0] / Self::CELL).floor() as i64, (p[2] / Self::CELL).floor() as i64);
        cells.get(&key).is_some_and(|tris| {
            tris.iter().any(|v| {
                let (ax, az) = (v[1][0] - v[0][0], v[1][2] - v[0][2]);
                let (bx, bz) = (v[2][0] - v[0][0], v[2][2] - v[0][2]);
                let det = ax * bz - az * bx;
                let (px, pz) = (p[0] - v[0][0], p[2] - v[0][2]);
                let (u, w) = ((px * bz - pz * bx) / det, (ax * pz - az * px) / det);
                u >= 0.0 && w >= 0.0 && u + w <= 1.0 && wanted(v[0][1] + u * (v[1][1] - v[0][1]) + w * (v[2][1] - v[0][1]))
            })
        })
    }

    fn class(&self, p: [f64; 3]) -> u8 {
        if !self.is_roofed(p) {
            // Under a skylight the room is at its brightest. The roof around a skylight shades
            // most of the floor below it from the sun, but the wide glass canopy over the last
            // ramp has no roof near it, so the sun lights the floor there in full, as in open air.
            let roof_near = [[-1.0, 0.0], [1.0, 0.0], [0.0, -1.0], [0.0, 1.0]]
                .iter()
                .any(|d| self.is_roofed([p[0] + d[0] * SKYLIGHT_ROOF_REACH, p[1], p[2] + d[1] * SKYLIGHT_ROOF_REACH]));
            return if roof_near && Self::covered(&self.skies, p) { 3 } else { 0 };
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

/// A floor face: texture, Mix map, corners and UVs.
type FloorTri = (String, String, [[f64; 3]; 3], [[f64; 2]; 3]);

/// The floor face under `c`: the one whose XZ outline holds it, closest below it within 2 m.
fn floor_holding(floors: &[FloorTri], c: [f64; 3]) -> Option<&FloorTri> {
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
    floors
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
        .map(|(_, f)| f)
}

/// The floor face with the centre nearest `c`, counting height four times over.
fn floor_nearest(floors: &[FloorTri], c: [f64; 3]) -> Option<&FloorTri> {
    let d = |f: &&FloorTri| {
        let m = [0, 1, 2].map(|a| f.2.iter().map(|p| p[a]).sum::<f64>() / 3.0);
        (m[0] - c[0]).powi(2) + (m[2] - c[2]).powi(2) + (4.0 * (m[1] - c[1])).powi(2)
    };
    floors.iter().min_by(|a, b| d(a).total_cmp(&d(b)))
}

/// The wood frame face nearest `c` within `BOARD_REACH`: across the ground to the face's
/// outline, with height counted four times over.
fn board_near(boards: &[([[f64; 3]; 3], [[f64; 2]; 3])], c: [f64; 3]) -> Option<([[f64; 3]; 3], [[f64; 2]; 3])> {
    let seg = |a: [f64; 3], b: [f64; 3]| {
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        let t = (((c[0] - a[0]) * dx + (c[2] - a[2]) * dz) / (dx * dx + dz * dz).max(1e-12)).clamp(0.0, 1.0);
        (a[0] + t * dx - c[0]).hypot(a[2] + t * dz - c[2])
    };
    let d = |v: &[[f64; 3]; 3]| {
        let side = |a: [f64; 3], b: [f64; 3]| (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0]);
        let s = [side(v[0], v[1]), side(v[1], v[2]), side(v[2], v[0])];
        let across = if s.iter().all(|&x| x >= 0.0) || s.iter().all(|&x| x <= 0.0) { 0.0 } else { (0..3).map(|e| seg(v[e], v[(e + 1) % 3])).fold(f64::MAX, f64::min) };
        let y = (v[0][1] + v[1][1] + v[2][1]) / 3.0;
        across.hypot(4.0 * (y - c[1]))
    };
    boards.iter().map(|b| (d(&b.0), b)).filter(|(x, _)| *x <= BOARD_REACH).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, b)| *b)
}

/// Least over most texels per metre in the XZ mapping `floor_uv` takes from a floor face, for a
/// texture of `size` texels: 1 for a texture laid square, near 0 for one stretched along a line.
const MIN_FLOOR_SQUARENESS: f64 = 0.5;
fn texel_squareness(fp: [[f64; 3]; 3], fuv: [[f64; 2]; 3], size: [f64; 2]) -> f64 {
    let (a, b, c) = (fp[0], fp[1], fp[2]);
    let den = (b[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (b[2] - a[2]);
    if den.abs() < 1e-12 {
        return 0.0;
    }
    // d(s, t)/d(x, z), then the texel Jacobian [[du/dx, du/dz], [dv/dx, dv/dz]].
    let (ds, dt) = ([c[2] - a[2], a[0] - c[0]].map(|v| v / den), [a[2] - b[2], b[0] - a[0]].map(|v| v / den));
    let j = [0, 1].map(|k| [0, 1].map(|ax| size[k] * (ds[ax] * (fuv[1][k] - fuv[0][k]) + dt[ax] * (fuv[2][k] - fuv[0][k]))));
    let sq = j[0][0].powi(2) + j[0][1].powi(2) + j[1][0].powi(2) + j[1][1].powi(2);
    let det = (j[0][0] * j[1][1] - j[0][1] * j[1][0]).abs();
    let disc = (sq * sq / 4.0 - det * det).max(0.0).sqrt();
    let (most, least) = ((sq / 2.0 + disc).sqrt(), (sq / 2.0 - disc).max(0.0).sqrt());
    if most < 1e-12 { 0.0 } else { least / most }
}

/// `p`'s UV in the board texture (`PLANTER_BOARD`), from a wood frame face's mapping: S runs
/// along the board as in the atlas, and T counts boards across, one per `PLANTER_BOARD_V` band.
fn board_uv(fp: [[f64; 3]; 3], fuv: [[f64; 2]; 3], p: [f64; 3]) -> [f64; 2] {
    let [u, v] = floor_uv(fp, fuv, p);
    let base = fuv.iter().map(|q| q[1]).fold(f64::MAX, f64::min).floor();
    [u, (v - base - PLANTER_BOARD_V[0]) / (PLANTER_BOARD_V[1] - PLANTER_BOARD_V[0])]
}

/// Whether a face of `PLANTER_TEX` samples only its board band.
fn is_board(uv: [[f64; 2]; 3]) -> bool {
    let base = uv.iter().map(|q| q[1]).fold(f64::MAX, f64::min).floor();
    uv.iter().all(|q| (PLANTER_BOARD_V[0] - 0.005..=PLANTER_BOARD_V[1] + 0.005).contains(&(q[1] - base)))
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

/// The Wii palm tree's object id.
const PALM_GOBJ: u16 = 0x0145;
/// Palm trunk collision radius and height, in Wii units at scale 1.
const PALM_TRUNK: [f64; 2] = [70.0, 1400.0];
/// How far above another floor a floor must pass to count as its ceiling, in metres.
const CEILING_GAP: f64 = 3.0;
/// How far from a point under clear glass a roof must stand for the point to count as under a
/// skylight, in metres.
const SKYLIGHT_ROOF_REACH: f64 = 8.0;
/// Faces longer than this, in metres, take the light class that covers most of their area
/// rather than the one at their centre. Some Wii floors run 130 m along one face.
const LIGHT_SAMPLE_EDGE: f64 = 6.0;

/// The light class of face `v`: the class at its centre for a small face, and for a longer one
/// the class most of its area takes, sampled on a grid about every `LIGHT_SAMPLE_EDGE` metres.
fn face_class(light: &Lighting, v: [[f64; 3]; 3]) -> u8 {
    let centre = [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
    let size = (0..3).map(|i| (0..3).map(|k| (v[(i + 1) % 3][k] - v[i][k]).powi(2)).sum::<f64>().sqrt()).fold(0.0, f64::max);
    if size <= LIGHT_SAMPLE_EDGE {
        return light.class(centre);
    }
    let steps = ((size / LIGHT_SAMPLE_EDGE).ceil() as usize).min(32);
    let mut count = [0usize; 4];
    for i in 0..=steps {
        for j in 0..=(steps - i) {
            let (l1, l2) = (i as f64 / steps as f64, j as f64 / steps as f64);
            let p = [0, 1, 2].map(|k| (1.0 - l1 - l2) * v[0][k] + l1 * v[1][k] + l2 * v[2][k]);
            count[light.class(p) as usize] += 1;
        }
    }
    count[light.class(centre) as usize] += 1;
    (0..4u8).max_by_key(|&k| (count[k as usize], k == light.class(centre))).unwrap_or(0)
}
const GLASS_TEX: &str = "sh_glass";
/// The glass tint (RGBA): cool teal, at full alpha, since Mt_Sun cuts away texels whose alpha is
/// below its threshold. The opacity is `GLASS_OPACITY`.
const GLASS_TINT: [u8; 4] = [170, 212, 216, 255];
/// Byte offset of what looks like Mt_Sun's opacity in its shader parameters: 1 as shipped, and the
/// slot the rainbow pipe animates to fade in.
const SUN_OPACITY_PARAM: usize = 0x2c;
/// About half opaque, like the Wii's glass: what is behind it reads, but dimly.
const GLASS_OPACITY: f32 = 0.56;
/// The Wii skylight shaft texture, its warm white, and the shafts' peak opacity and glow (the
/// share of `SHAFT_TINT` in their emission) on the glass material.
const SHAFT_TEX: &str = "sh_spot";
const SHAFT_TINT: [u8; 3] = [255, 246, 222];
const SHAFT_OPACITY: f32 = 0.3;
const SHAFT_GLOW: f64 = 0.45;
/// How many bands each shaft is cut into down its height.
const SHAFT_BANDS: usize = 10;

/// A shaft's strength `t` of the way down from the ceiling (0) to its foot (1), at most 1: a short
/// rise below the skylight, so the ceiling shows no hard line, then a long fade to nothing.
fn shaft_profile(t: f64) -> f64 {
    let f = |t: f64| {
        let r = (t / 0.12).clamp(0.0, 1.0);
        r * r * (3.0 - 2.0 * r) * (1.0 - t).clamp(0.0, 1.0).powf(1.3)
    };
    let peak = (0..=200).map(|i| f(i as f64 / 200.0)).fold(0.0, f64::max);
    f(t) / peak
}

/// A shaft vertex: position, normal and UV.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShaftCorner {
    p: [f64; 3],
    n: [f64; 3],
    uv: [f64; 2],
}

/// The shaft triangles `tris` cut into `SHAFT_BANDS` bands down their height. Each Wii shaft
/// triangle runs the full height of its curtain, with V growing downward as the texture fades, so
/// a corner's place down the curtain is its V between the triangle's least and greatest V. A
/// triangle with no spread in V goes by height instead.
fn shaft_bands(tris: &[[ShaftCorner; 3]]) -> Vec<Vec<[ShaftCorner; 3]>> {
    let mut bands = vec![vec![]; SHAFT_BANDS];
    for tri in tris {
        let (v0, v1) = tri.iter().fold((f64::MAX, f64::MIN), |(lo, hi), c| (lo.min(c.uv[1]), hi.max(c.uv[1])));
        let (y0, y1) = tri.iter().fold((f64::MAX, f64::MIN), |(lo, hi), c| (lo.min(c.p[1]), hi.max(c.p[1])));
        let down = |c: &ShaftCorner| if v1 - v0 > 1e-6 { (c.uv[1] - v0) / (v1 - v0) } else if y1 - y0 > 1e-6 { (y1 - c.p[1]) / (y1 - y0) } else { 0.0 };
        for (b, band) in bands.iter_mut().enumerate() {
            let (lo, hi) = (b as f64 / SHAFT_BANDS as f64, (b + 1) as f64 / SHAFT_BANDS as f64);
            let mut poly: Vec<(ShaftCorner, f64)> = tri.iter().map(|c| (*c, down(c))).collect();
            // Keep the part at or past `lo`, then the part at or before `hi`.
            for (edge, keep_above) in [(lo, true), (hi, false)] {
                let inside = |t: f64| if keep_above { t >= edge } else { t <= edge };
                let mut out = vec![];
                for i in 0..poly.len() {
                    let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                    if inside(a.1) {
                        out.push(a);
                    }
                    if inside(a.1) != inside(b.1) {
                        let s = (edge - a.1) / (b.1 - a.1);
                        let mix = |x: &[f64], y: &[f64], k: usize| x[k] + s * (y[k] - x[k]);
                        let n = [0, 1, 2].map(|k| mix(&a.0.n, &b.0.n, k));
                        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
                        let c = ShaftCorner { p: [0, 1, 2].map(|k| mix(&a.0.p, &b.0.p, k)), n: n.map(|x| x / len), uv: [0, 1].map(|k| mix(&a.0.uv, &b.0.uv, k)) };
                        out.push((c, edge));
                    }
                }
                poly = out;
            }
            for i in 1..poly.len().saturating_sub(1) {
                let t = [poly[0].0, poly[i].0, poly[i + 1].0];
                if face_normal(t[0].p, t[1].p, t[2].p) != [0.0; 3] {
                    band.push(t);
                }
            }
        }
    }
    bands
}

/// The Wii's whole-course lightmap, which some materials pair with a tiled albedo.
const LIGHTMAP_TEX: &str = "sh_shadow";

/// How far UV0 moves along V each frame on the materials copied from the scrolling donor: the
/// model's one ShapeUVAnim scroll, which `main` writes into its ModelInfo.
pub const UV_SCROLL_PER_FRAME: f64 = 0.02;

/// Whether a Wii texture scroll of `speed` (repeats per frame along S and T, in the UVs the model
/// stores) is close enough to the model's one scroll to take it: along +T, at most a tenth as
/// fast sideways, and within a factor of two of `UV_SCROLL_PER_FRAME`.
fn takes_uv_scroll(speed: [f64; 2]) -> bool {
    let [s, t] = speed;
    t > 0.0 && s.abs() <= 0.1 * t && (0.5..=2.0).contains(&(t / UV_SCROLL_PER_FRAME))
}

/// Which donor material a converted material copies.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Copies {
    /// `--material`
    Material,
    /// `--cutout-material`
    Cutout,
    /// `--scroll-material`, whose UV0 follows the model's one ShapeUVAnim scroll.
    Scroll,
}

/// What the escalator treads copy. Every scrolling material copies the same donor: a second
/// scrolling donor in the model (`Mt_GoalNeon_Cutout`, for the fountain water) turned the tread
/// tops black in game and drew the water neon yellow, though no tread material changed.
const TREADS_COPY: Copies = Copies::Scroll;

/// The donor of a course material, from how fast the Wii scrolls its albedo (`None` when no SRT0
/// moves it). Opaque textures that scroll close to the model's one scroll take it; cut-out ones
/// stay still, since the only scrolling cutout donors found bring their own emission.
fn course_donor(scroll_speed: Option<[f64; 2]>, is_cutout: bool) -> Copies {
    match (scroll_speed.is_some_and(takes_uv_scroll), is_cutout) {
        (_, true) => Copies::Cutout,
        (true, false) => Copies::Scroll,
        (false, false) => Copies::Material,
    }
}

/// A scrolling donor must draw the albedo as it is: an `_a0` sampler and no emission (`_e0`),
/// which tints the texture. `Mt_GoalNeon_Cutout` has an emission sampler and drew the fountain
/// water neon yellow.
fn check_scroll_donor(name: &str, samplers: &[String]) -> Result<()> {
    if !samplers.iter().any(|s| s == "_a0") || samplers.iter().any(|s| s == "_e0") {
        return Err(format!("scroll donor {name} must sample _a0 and have no _e0 emission; it has {samplers:?}").into());
    }
    Ok(())
}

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

/// `values` for the vertices `subset` keeps, in the order it keeps them.
fn subset_values(values: &[[f64; 2]], tris: &[u32]) -> Vec<[f64; 2]> {
    let mut seen = std::collections::HashSet::new();
    tris.iter().filter(|&&i| seen.insert(i)).map(|&i| values[i as usize]).collect()
}

/// A lightmap as an occlusion map: its brightest channel replicated across RGBA (`[2, 2, 2, 2]`),
/// scaled so the brightest tenth of it is unshaded.
fn lightmap_occ(rgba: &[u8]) -> Vec<u8> {
    let lum: Vec<u8> = rgba.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).collect();
    let mut sorted = lum.clone();
    sorted.sort_unstable();
    let top = sorted.get(sorted.len() * 9 / 10).copied().unwrap_or(255).max(1) as f32;
    lum.iter().flat_map(|&l| [(l as f32 * 255.0 / top).round().min(255.0) as u8; 4]).collect()
}

/// Albedo gains (R, G, B) for faces under a roof, near a skylight shaft (`spot_m`), and under one.
/// They stay gentle: each face takes one whole, so a strong gain draws a hard-edged patch, and the
/// floors under the skylights take the real sun through the glass besides.
const WARM_INDOOR: [f32; 3] = [1.00, 0.92, 0.80];
const WARM_HALO: [f32; 3] = [1.12, 1.03, 0.88];
const WARM_LIT: [f32; 3] = [1.26, 1.12, 0.94];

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

/// The atlas holding the wood boards that frame every Wii boost strip, the band of it (fractions
/// of its height) the frames sample, and the one-board texture `textures` cuts from that band.
const PLANTER_TEX: &str = "sh_decoration2";
const PLANTER_BOARD_V: [f64; 2] = [0.067, 0.134];
const PLANTER_BOARD: &str = "sh_decoration2_board";
/// How far a boost strip face's centre can be from its wood frame, in metres.
const BOARD_REACH: f64 = 15.0;

/// The rows of a texture between `v` (fractions of its height), resampled to `out_h`, a power
/// of two, so they repeat on their own: one escalator step, or one planter board.
fn band_texture(rgba: &[u8], w: usize, h: usize, v: [f64; 2], out_h: usize) -> upscale::Image {
    let [v0, v1] = v;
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
