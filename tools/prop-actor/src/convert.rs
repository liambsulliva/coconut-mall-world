//! The Wii course build steps: textures to BNTX, the course model to BFRES, and KMP reports.

use crate::bfres_writer::{self, Donor, Motion, Part};
use crate::phive_writer::{self, CollisionTri};
use crate::{ball, bntx_writer, brres, kcl, kmp, offtrack, rails, reach, sign, upscale};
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
        // What the faces inside the mall give off after dark, one map for each band of
        // `LAMP_BANDS` (`glow_at_night`).
        let (small, w, h) = shrink(&img.rgba, img.width, img.height, EMM_SIZE);
        for (_, suffix, _, share) in LAMP_BANDS {
            let emm = night_emission(&small, wii_name == CEILING_TEX, share);
            let name = switch_tex_name(wii_name, suffix);
            let raw = bntx_writer::build_format(&name, w, h, &emm, true, [2, 3, 4, 1], format);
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
            // Glass that karts drive on keeps the painted sky, which reads as glass from above,
            // and lets the route below show through at `GLASS_FLOOR_ALPHA`.
            let floor: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], GLASS_FLOOR_ALPHA]).collect();
            let name = switch_tex_name(wii_name, "Floor");
            let raw = bntx_writer::build_format(&name, img.width, img.height, &floor, true, [2, 3, 4, 5], bntx_writer::Format::Rgba8);
            write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
            total_raw += raw.len();
            // Shop windows take the clear glass's teal at `GLASS_WINDOW_ALPHA`.
            let window: Vec<u8> = img.rgba.chunks_exact(4).flat_map(|_| [GLASS_TINT[0], GLASS_TINT[1], GLASS_TINT[2], GLASS_WINDOW_ALPHA]).collect();
            let name = switch_tex_name(wii_name, "Window");
            let raw = bntx_writer::build_format(&name, img.width, img.height, &window, true, [2, 3, 4, 5], bntx_writer::Format::Rgba8);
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
    // The share of the sky's light that reaches faces inside the mall (`INDOOR_SKY`).
    for (suffix, share) in INDOOR_SKY {
        let name = indoor_occ(&format!("Alb{suffix}")).expect("an indoor occlusion map");
        let raw = bntx_writer::build_with_channels(&name, 16, 16, &[(255.0 * share).round() as u8; 16 * 16 * 4], false, [2, 2, 2, 2]);
        write_maybe_zs(&tex_dir.join(format!("{name}.bntx.zs")), &raw)?;
        total_raw += raw.len();
    }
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
/// The model has no UV scroll, so textures a Wii SRT0 animation scrolls stand still.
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
    let mut floor_glass_donor = FLOOR_GLASS_DONOR.to_string();
    let mut floor_glass = FLOOR_GLASS.to_string();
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
            "--floor-glass-donor" => floor_glass_donor = v,
            "--floor-glass-material" => floor_glass = v,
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
    let floor_glass_path = donor_file(&romfs, &floor_glass_donor);
    let floor_glass_model = Donor::load(&floor_glass_path)?;
    if !floor_glass_model.materials.contains_key(&floor_glass) {
        return Err(format!("{} has no material {floor_glass}", floor_glass_path.display()).into());
    }
    check_floor_glass_donor(&floor_glass, &floor_glass_model)?;
    donor.extra.push(floor_glass_model);
    donor.render_infos.insert(floor_glass.clone(), vec![(GLASS_SHADOW.0.to_string(), GLASS_SHADOW.1.to_string())]);
    let night_path = donor_file(&romfs, NIGHT_DONOR);
    let night_model = Donor::load(&night_path)?;
    if !night_model.materials.contains_key(NIGHT_MATERIAL) {
        return Err(format!("{} has no material {NIGHT_MATERIAL}", night_path.display()).into());
    }
    donor.extra.push(night_model);
    donor.render_infos.insert(NIGHT_MATERIAL.to_string(), vec![(NIGHT_PASS.0.to_string(), NIGHT_PASS.1.to_string())]);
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

    let mut course = brres::load(&fs::read(src)?).map_err(|e| format!("{src}: {e}"))?;
    if let Some(k) = &parsed_kmp {
        println!("model: cut {} triangles of beams over the spiral walls", cut_spiral_beams(&mut course, k));
    }
    let course_mirrored = brres::mirror_axes(&course.models);
    let light = Lighting::new(&course, &place);
    // Railing ends that ramp up to a spiral's pipe, in world metres.
    let railing_lifts: Vec<rails::RailingLift> = rails::railing_lifts(&rails::triangles(&course)).iter().map(|l| l.moved(&place, &turn, SCALE[1])).collect();
    // The enemy and item routes, in Wii units, which tell the glass karts drive on from skylights.
    let route: Vec<[f64; 3]> = parsed_kmp.iter().flat_map(|k| [k.rows("ENPT"), k.rows("ITPT")]).flatten().map(|r| kmp::vec3(r, "pos")).collect();
    let fountains: Vec<[f64; 3]> = parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] == 11.0).map(|r| kmp::vec3(r, "pos")).collect();
    // The rails along the spiral ramps (`spiral_wall_rails`), in Wii units, so `model` drops
    // flower cutouts sitting on them.
    let spiral_rails: Vec<Vec<[f64; 3]>> = parsed_kmp.as_ref().map(|k| spiral_wall_rails(&course, k, &Path::new(src).with_file_name("course.kcl"))).unwrap_or_default();
    // The railings' top bars, in Wii units, so `model` drops the planter flowers that grow through
    // them.
    let railings: Vec<Vec<[f64; 3]>> = rails::handrails(&rails::triangles(&course)).into_iter().map(|r| r.points).collect();
    // The metal risers that carry the curb rails up to the stair railings' low ends, in world
    // metres. Only the first railing object draws them.
    let curb_risers: Vec<Vec<[f64; 3]>> = match &parsed_kmp {
        Some(k) => rails::curb_risers(&rails::course_rails(Path::new(src), k, true, true)?).into_iter().map(|r| r.into_iter().map(&place).collect()).collect(),
        None => vec![],
    };
    let mut risers_drawn = false;
    let mut parts = vec![];
    // Floor faces (texture, Mix, corners, UVs) and the Wii boost strips, which are dressed in the
    // floor they stand on once every floor is known.
    let mut floor_tris: Vec<(String, String, [[f64; 3]; 3], [[f64; 2]; 3])> = vec![];
    let mut dash_tris: Vec<[[f64; 3]; 3]> = vec![];
    // The wood boards framing every Wii boost strip (corners, UVs).
    let mut board_tris: Vec<([[f64; 3]; 3], [[f64; 2]; 3])> = vec![];
    let mut shaft_materials: Vec<(String, f32)> = vec![];
    // The floor glass faces (`GlassKind::Floor`), in Wii units, which the ramp ceiling goes under.
    let mut floor_glass_faces: Vec<[[f64; 3]; 3]> = vec![];
    // The chevron barriers that stand on floor, and how the course draws them (textures,
    // mirrored UV axes, donor material), which their own model copies.
    let barriers = crate::chevron::beside(Path::new(src))?;
    let mut chevron_look: Option<(BTreeMap<String, String>, [bool; 2], String)> = None;
    let divider_bar = divider_bar_uv(&course);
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
            let albedo_uvs = if has_shadow && obj.has_uv1 && uv_span(&obj.uv1) > uv_span(&obj.uvs) { &obj.uv1 } else { &obj.uvs };
            let mut uvs = albedo_uvs.clone();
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
            // The chevron barriers leave the course model: each is an actor that karts knock over.
            let mut indices = crate::chevron::without_barriers(mat, &course.textures, obj, &barriers);
            if indices.len() < obj.indices.len() && chevron_look.is_none() {
                let mirror = tex.and_then(|t| course_mirrored.get(t)).copied().unwrap_or([false; 2]);
                chevron_look = Some((textures.clone(), mirror, if is_cutout { cutout.clone() } else { material.clone() }));
            }
            if mat.name == "water_m" {
                indices = indices.chunks_exact(3).filter(|t| !is_sprayed_fountain_water(&fountains, [0, 1, 2].map(|i| obj.positions[t[i] as usize]))).flatten().copied().collect();
                if indices.is_empty() {
                    continue;
                }
            }
            if tex == Some(FLOWER_CUTOUT_TEX) && !spiral_rails.is_empty() {
                indices = indices
                    .chunks_exact(3)
                    .filter(|t| {
                        !is_spiral_rail_flower(
                            &spiral_rails,
                            [0, 1, 2].map(|i| obj.positions[t[i] as usize]),
                            [0, 1, 2].map(|i| obj.uvs.get(t[i] as usize).copied().unwrap_or([0.0; 2])),
                        )
                    })
                    .flatten()
                    .copied()
                    .collect();
                if indices.is_empty() {
                    continue;
                }
            }
            // Sunk red pipe rails (`Kind::Strip`) replace the painted yellow divider strips in the
            // parking lot, so faces sampling the divider bar leave the model while arrows stay.
            if mat.name == ROAD_LINE_MAT && tex == Some(ROAD_LINE_TEX) {
                if let Some(bar) = divider_bar {
                    indices = without_divider_strips(&obj.positions, albedo_uvs, &indices, bar);
                    if indices.is_empty() {
                        continue;
                    }
                }
            }
            if tex == Some(RAILING_FLOWER_TEX) && !railings.is_empty() {
                indices = indices
                    .chunks_exact(3)
                    .filter(|t| {
                        !is_railing_flower(
                            &railings,
                            [0, 1, 2].map(|i| obj.positions[t[i] as usize]),
                            [0, 1, 2].map(|i| obj.uvs.get(t[i] as usize).copied().unwrap_or([0.0; 2])),
                        )
                    })
                    .flatten()
                    .copied()
                    .collect();
                if indices.is_empty() {
                    continue;
                }
            }
            if mat.name == "fence_m" && tex == Some(RAILING_TEX) {
                let th = course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
                let (kept, railing_tris) = split_railing_tris(&indices, &obj.uvs, th);
                indices = kept;
                let mirror = course_mirrored.get(RAILING_TEX).copied().unwrap_or([false; 2]);
                let (mut rp, mut rn, mut ruv, mut ridx) = build_railing_3d(&positions, &obj.uvs, &railing_tris, th, mirror, &railing_lifts);
                if !std::mem::replace(&mut risers_drawn, true) {
                    push_curb_risers(&mut rp, &mut rn, &mut ruv, &mut ridx, &curb_risers, th);
                }
                if !ridx.is_empty() {
                    let mut shares: [Vec<u32>; 4] = Default::default();
                    for tri in ridx.chunks_exact(3) {
                        let v = [0, 1, 2].map(|j| rp[tri[j] as usize]);
                        shares[face_class(&light, v) as usize].extend_from_slice(tri);
                    }
                    for (class, tris) in shares.iter().enumerate() {
                        if tris.is_empty() {
                            continue;
                        }
                        let mut rtex = BTreeMap::new();
                        rtex.insert("_n0".to_string(), flat_nrm.clone());
                        rtex.insert("mix0".to_string(), mix_tex.clone());
                        rtex.insert("_a0".to_string(), switch_tex_name(RAILING_TEX, ["Alb", "AlbWarm", "AlbHalo", "AlbLit"][class]));
                        let (positions, normals, uvs, indices) = subset(&rp, &rn, &ruv, tris);
                        let suffix = ["_out", "", "_halo", "_lit"][class];
                        parts.push(Part {
                            name: format!("{}_{k}_{}_railing3d{suffix}", m.name, obj.name),
                            material: format!("{}_{k}_railing3d{suffix}", mat.name),
                            donor_material: material.clone(),
                            textures: rtex,
                            positions,
                            normals,
                            uvs,
                            uv1: vec![],
                            indices,
                        });
                    }
                }
            }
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
            // Wii lays over its skylights become the same glass, with the real sky behind it. Glass
            // that karts drive on draws in `--floor-glass-material` (`glass_kinds`).
            if mat.name == "glass_m" || mat.name == "keshiki_m" {
                let tris: Vec<&[u32]> = indices.chunks_exact(3).collect();
                let wii: Vec<[[f64; 3]; 3]> = tris.iter().map(|t| [0, 1, 2].map(|i| obj.positions[t[i] as usize])).collect();
                let placed: Vec<[[f64; 3]; 3]> = tris.iter().map(|t| [0, 1, 2].map(|i| positions[t[i] as usize])).collect();
                let (mut sky, mut floor, mut window, mut rest): (Vec<&[u32]>, Vec<&[u32]>, Vec<&[u32]>, Vec<&[u32]>) = (vec![], vec![], vec![], vec![]);
                for ((t, kind), v) in tris.into_iter().zip(glass_kinds(&route, &mat.name, &wii, &placed)).zip(&wii) {
                    match kind {
                        GlassKind::Clear => sky.push(t),
                        GlassKind::Floor => {
                            floor.push(t);
                            floor_glass_faces.push(*v);
                        }
                        GlassKind::Window => window.push(t),
                        GlassKind::Solid => rest.push(t),
                    }
                }
                if !window.is_empty() {
                    let (positions, normals, uvs, indices) = subset(&positions, &normals, &uvs, &window.concat());
                    parts.push(Part {
                        name: format!("{}_{k}_{}_window", m.name, obj.name),
                        material: format!("{}_{k}_window", mat.name),
                        donor_material: floor_glass.clone(),
                        textures: BTreeMap::from([("_a0".to_string(), switch_tex_name(GLASS_TEX, "Window")), ("_n0".to_string(), flat_nrm.clone())]),
                        positions,
                        normals,
                        uvs,
                        uv1: vec![],
                        indices,
                    });
                }
                // One winding: the glass shows the route below from above, and the ramp ceiling
                // covers it from below.
                if !floor.is_empty() {
                    let (positions, normals, uvs, indices) = subset(&positions, &normals, &uvs, &floor.concat());
                    parts.push(Part {
                        name: format!("{}_{k}_{}_floor", m.name, obj.name),
                        material: format!("{}_{k}_floor", mat.name),
                        donor_material: floor_glass.clone(),
                        textures: BTreeMap::from([("_a0".to_string(), switch_tex_name(GLASS_TEX, "Floor")), ("_n0".to_string(), flat_nrm.clone())]),
                        positions,
                        normals,
                        uvs,
                        uv1: vec![],
                        indices,
                    });
                }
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
            if let Some(speed) = tex.and_then(|t| course.scrolls.get(&mat.name)?.get(&layers.iter().position(|n| *n == t)?)) {
                eprintln!("model: {} stays still; the Wii scrolls it {speed:.5?} a frame", mat.name);
            }
            let donor_material = if is_cutout { cutout.clone() } else { material.clone() };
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
    if let Some(ceiling) = ramp_ceiling(&route, &floor_glass_faces) {
        let mirror = course_mirrored.get(CEILING_TEX).copied().unwrap_or([false; 2]);
        let (positions, uvs, indices) = ceiling_mesh(&ceiling, &place, mirror);
        let class = face_class(&light, [0, 1, 2].map(|i| positions[indices[i] as usize]));
        let suffix = ["_out", "", "_halo", "_lit"][class as usize];
        let mut textures = BTreeMap::new();
        textures.insert("_n0".to_string(), flat_nrm.clone());
        textures.insert("mix0".to_string(), matte_mix.clone());
        textures.insert("_a0".to_string(), switch_tex_name(CEILING_TEX, ["Alb", "AlbWarm", "AlbHalo", "AlbLit"][class as usize]));
        parts.push(Part {
            name: format!("ramp_ceiling{suffix}"),
            material: format!("ramp_ceiling_m{suffix}"),
            donor_material: material.clone(),
            textures,
            normals: vec![[0.0, -1.0, 0.0]; positions.len()],
            uv1: vec![],
            indices,
            positions,
            uvs,
        });
    }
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
                for &(x_off, x_scale) in escalator_lanes(id) {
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
                        // Mario Kart World has no moving ground, so the escalators stand still, out of
                        // service, with the Wii step texture on treads and risers alike.
                        parts.push(Part {
                            name: format!("esc_{esc_idx}_{dk}_{}", obj.name),
                            material: format!("esc_{esc_idx}_{dk}_{}", mat.name),
                            donor_material: material.clone(),
                            textures,
                            positions: positions.iter().map(|&p| xform_p(p)).collect(),
                            normals: normals.iter().map(|&n| xform_n(n)).collect(),
                            uvs,
                            uv1: vec![],
                            indices,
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
    // The chevron barriers' model: the barrier most of them match, lit the way most of them are.
    let mut chevron_part = match (crate::chevron::typical(&barriers), chevron_look) {
        (Some(b), Some((mut textures, mirror, donor_material))) => {
            let mut classes = [0usize; 4];
            for b in &barriers {
                classes[light.class(place(b.centre())) as usize] += 1;
            }
            let class = (0..4).max_by_key(|&c| classes[c]).unwrap_or(0);
            if let (1..=3, Some(a)) = (class, textures.get_mut("_a0")) {
                *a = format!("{}{}", a.trim_end_matches("Alb"), ["", "AlbWarm", "AlbHalo", "AlbLit"][class]);
            }
            Some(crate::chevron::part(b, SCALE[0], mirror, &donor_material, textures))
        }
        _ => None,
    };
    // Scenery the Wii places as objects: each `--prop ID=FILE.brres:MODEL[,MODEL...]` puts the
    // model at every GOBJ with that id, cycling through the models listed, lit like the course
    // around it. They have no collision and stand still, except the COCONUT MALL ball
    // (`ball::GOBJ`), which turns under the skylight: it goes into a model of its own, centred on
    // its GOBJ, for the ball actor to spin.
    let mut ball_parts: BTreeMap<String, Part> = BTreeMap::new();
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
            // Palms that would cut the course stand clear of it (`palm_spots`), as their trunks
            // do in `collision`.
            let spots = match (*id == PALM_GOBJ, &kmp_path) {
                (true, Some(kp)) => {
                    let floors = kcl::parse(&fs::read(Path::new(kp).with_file_name("course.kcl"))?)?;
                    let spots = palm_spots(k, models[0], &palm_obstacles(&course, k), &floors, offtrack::Track::new(k, &floors).route());
                    let adjusted = rows.iter().zip(&spots).filter(|(r, s)| kmp::vec3(r, "pos") != s.pos || kmp::vec3(r, "rot") != s.rot).count();
                    let moved = rows.iter().zip(&spots).filter(|(r, s)| kmp::vec3(r, "pos") != s.pos).count();
                    println!("prop {id:#06x}: {adjusted} palms cleared of the course ({moved} moved)");
                    spots
                }
                _ => vec![],
            };
            for (gi, row) in rows.into_iter().enumerate() {
                let m = models[gi % models.len()];
                let (gpos, grot) = spots.get(gi).map_or_else(|| (kmp::vec3(row, "pos"), kmp::vec3(row, "rot")), |s| (s.pos, s.rot));
                let gscale = kmp::vec3(row, "scale");
                let rot = |v: [f64; 3]| rotate_xyz(grot, v);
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
                    let is_ball = *id == ball::GOBJ;
                    let donor_material = match (is_ball, has_alpha) {
                        (true, true) => ball::CUTOUT_MATERIAL.to_string(),
                        (true, false) => ball::MATERIAL.to_string(),
                        (false, true) => cutout.clone(),
                        (false, false) => material.clone(),
                    };
                    let key = format!("prop_{id:04x}_{dk}_{}{}", mat.name, ["_out", "", "_halo", "_lit"][class as usize]);
                    let part = if is_ball { &mut ball_parts } else { &mut merged }.entry(key.clone()).or_insert_with(|| Part {
                        name: key.clone(),
                        material: key,
                        donor_material,
                        textures,
                        positions: vec![],
                        normals: vec![],
                        uvs: vec![],
                        uv1: vec![],
                        indices: vec![],
                    });
                    let centre = if is_ball { place(gpos) } else { [0.0; 3] };
                    let at = |p: [f64; 3]| {
                        let v = rot([p[0] * gscale[0], p[1] * gscale[1], p[2] * gscale[2]]);
                        let w = place([gpos[0] + v[0], gpos[1] + v[1], gpos[2] + v[2]]);
                        [0, 1, 2].map(|a| w[a] - centre[a])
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
    // The ball's materials enable GPU motion, and the rig is the shipped actor whose turning
    // motion the ball actor plays.
    let mut ball_parts: Vec<Part> = ball_parts.into_values().collect();
    let ball_donor = if ball_parts.is_empty() {
        None
    } else {
        let mut d = Donor::load(&donor_file(&romfs, ball::MATERIAL_DONOR))?;
        let rig = Donor::load(&donor_file(&romfs, &format!("CmnObj_{}", ball::SHIPPED)))?;
        d.motion = Some(Motion { rig: Box::new(rig), bone: ball::MOTION_BONE });
        Some(d)
    };
    let fill = |p: &mut Part, samplers: Vec<String>| {
        // Parts fill every sampler their donor material has; materials copied from the other
        // donors take the ones they have, and emit nothing.
        p.textures.retain(|k, _| samplers.contains(k));
        for (s, tex) in [("_occ0", &white_occ), ("_e0", &black_emm)] {
            if samplers.iter().any(|x| x == s) {
                p.textures.entry(s.to_string()).or_insert_with(|| tex.clone());
            }
        }
    };
    let lamps = Lamps::new(&parts, course_mirrored.get(CEILING_TEX).copied().unwrap_or([false; 2]));
    let mut parts: Vec<Part> = parts.into_iter().flat_map(|p| glow_at_night(p, &material, &light, &lamps)).collect();
    for p in parts.iter_mut().chain(sign_part.iter_mut()).chain(chevron_part.iter_mut()) {
        let samplers = donor.samplers(&p.donor_material);
        fill(p, samplers);
    }
    if let Some(d) = &ball_donor {
        for p in &mut ball_parts {
            let samplers = d.samplers(&p.donor_material);
            fill(p, samplers);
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
    // Likewise the chevron barriers' actor.
    let chevron_path = Path::new(out).with_file_name(crate::chevron::model_file());
    match &chevron_part {
        Some(p) => {
            let (file, model) = (format!("CmnObj_{}", crate::chevron::PART), format!("CmnObj_{}_A", crate::chevron::PART));
            let chevron_raw = bfres_writer::build(&file, &model, std::slice::from_ref(p), &donor)?;
            write_maybe_zs(&chevron_path, &chevron_raw)?;
            println!("wrote {}: {} barriers cut from the course, {} bytes before zstd", chevron_path.display(), barriers.len(), chevron_raw.len());
        }
        None if chevron_path.is_file() => fs::remove_file(&chevron_path)?,
        None => {}
    }
    let ball_path = Path::new(out).with_file_name(ball::model_file());
    match &ball_donor {
        Some(d) => {
            let (file, model) = (format!("CmnObj_{}", ball::PART), format!("CmnObj_{}_A", ball::PART));
            let ball_raw = bfres_writer::build(&file, &model, &ball_parts, d)?;
            write_maybe_zs(&ball_path, &ball_raw)?;
            let n: usize = ball_parts.iter().map(|p| p.positions.len()).sum();
            println!("wrote {}: {n} vertices, {} bytes before zstd", ball_path.display(), ball_raw.len());
        }
        None if ball_path.is_file() => fs::remove_file(&ball_path)?,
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
[--kmp COURSE.kmp] [--escalator-kcl ESCALATOR.kcl] [--model COURSE.brres] [--parasol PARASOL.brres] [--palm PALMTREE.brres] [--donor DONOR.bphsh.zs] [--escalator-rails] [--wii-rails]";

/// `collision COURSE.kcl OUT.bphsh.zs [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] [--kmp COURSE.kmp] [--escalator-kcl ESCALATOR.kcl] [--model COURSE.brres] [--parasol PARASOL.brres] [--palm PALMTREE.brres] [--donor DONOR.bphsh.zs] [--escalator-rails] [--wii-rails]`
///
/// With `--escalator-rails` or `--wii-rails`, the floor around the grind rails those flags add
/// to the course `--model` (`rails::Clearance`) is never pickup ground.
///
/// With `--model`, the tops of the shop awnings bounce karts (`awning_tops`); with `--parasol`
/// and `--kmp`, so does the canopy of each parasol (`parasol_tops`), whose base and pole are
/// solid (`parasol_bases`). With `--palm`, `--model` and `--kmp`, each palm trunk stands where
/// `model` draws its palm (`palm_spots`).
///
/// Convert a Mario Kart Wii KCL file into a Switch 2 `.bphsh[.zs]` Phive `hknpMeshShape` using
/// the exact same scale, KMP start-point anchor and yaw transform as `model`.
pub fn collision(args: &[String]) -> Result<()> {
    build_collision(args).map(drop)
}

/// How `collision` dealt with the walls beside one rail: the sides of its ride points it looked at,
/// how many a kart can ride up a wall onto, and why the rest cannot.
pub(crate) struct RailClimbs {
    pub label: String,
    pub sides: usize,
    pub climbs: usize,
    pub why: std::collections::BTreeMap<&'static str, usize>,
}

/// The invisible walls (type 0x0d) `collision` opened and the ones it kept, in Wii units.
pub(crate) struct Walls {
    pub opened: usize,
    pub kept: Vec<[[f64; 3]; 3]>,
    /// The rail points, in world metres, that got a fence (`rail_fences`), and how many drawn faces
    /// got collision (`stage_skin`).
    pub fences: Vec<[f64; 3]>,
    pub skin: usize,
    /// The walls beside the rails a kart can ride up onto them (`wall_climb`).
    pub climbs: rails::Climbs,
    /// For each rail, where a kart can and cannot ride up a wall onto it.
    pub survey: Vec<RailClimbs>,
}

fn build_collision(args: &[String]) -> Result<Walls> {
    let home = PathBuf::from(env::var("HOME")?);
    let mut kmp_path = None;
    let mut esc_kcl_path = None;
    let mut model_path = None;
    let mut parasol_path = None;
    let mut palm_path = None;
    let (mut escalator_rails, mut wii_rails) = (false, false);
    let mut donor_path = home.join("Games/GBAPeachCircuit/romfs/Phive/Shape/Dcc/CmnObj_CTrkPart000_A.Nin_Ounce_NVN2.bphsh.zs");
    let mut pos = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !a.starts_with("--") {
            pos.push(a.as_str());
            continue;
        }
        if a == "--escalator-rails" || a == "--wii-rails" {
            escalator_rails |= a == "--escalator-rails";
            wii_rails |= a == "--wii-rails";
            continue;
        }
        let v = it.next().ok_or(COLLISION_USAGE)?.clone();
        match a.as_str() {
            "--kmp" => kmp_path = Some(v),
            "--escalator-kcl" => esc_kcl_path = Some(v),
            "--model" => model_path = Some(v),
            "--parasol" => parasol_path = Some(v),
            "--palm" => palm_path = Some(v),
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
    // The chevron barriers' walls go with them: each is an actor with a body of its own.
    let barriers = crate::chevron::beside(Path::new(src))?;
    let barrier_cut = with_barriers(&kcl_tris, &barriers);
    let mut n_chevron = 0usize;
    let mut tris = Vec::with_capacity(kcl_tris.len());
    let (mut n_road, mut n_off, mut n_wall, mut n_boost, mut n_skip) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut start_floor_y: Option<f64> = None;
    let mut item_walls: Vec<CollisionTri> = vec![];
    let fountains: Vec<_> = parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] == 11.0).map(|r| kmp::vec3(r, "pos")).collect();
    let palms: Vec<_> = parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] as u16 == PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
    let rail_pose = rails::Place { origin, at: place(origin), yaw };
    let paths = match (&model_path, &parsed_kmp) {
        (Some(m), Some(k)) if escalator_rails || wii_rails => {
            rails::course_rails(Path::new(m), k, escalator_rails, wii_rails)?
        }
        _ if escalator_rails || wii_rails => return Err("--escalator-rails and --wii-rails need --kmp and --model".into()),
        _ => vec![],
    };
    let clearance = (!paths.is_empty()).then(|| {
        let lowest = kcl_tris.iter().flat_map(|t| t.v).map(|v| v[1]).fold(GROUND_Y, f64::min);
        rails::Clearance::new(&paths, lowest)
    });
    let model = match &model_path {
        Some(p) => Some(brres::load(&fs::read(p)?).map_err(|e| format!("{p}: {e}"))?),
        None => None,
    };
    // The beams over the spiral walls go, as they do from the course model (`cut_spiral_beams`).
    let beam_cut: std::collections::HashSet<usize> = match (&model, &parsed_kmp) {
        (Some(m), Some(k)) => {
            let beams = spiral_beams(m, k);
            (0..kcl_tris.len()).filter(|&i| beams.iter().any(|b| b.holds(&kcl_tris[i].v))).collect()
        }
        _ => Default::default(),
    };
    let cut: std::collections::HashSet<usize> = barrier_cut.union(&beam_cut).copied().collect();
    // The grass the course model draws is pickup ground off the route, but for the dividers
    // between the belts of each escalator pair, which are off-road.
    let (grass, dividers) = match (&model, &parsed_kmp) {
        (Some(m), Some(k)) => {
            let zone = divider_zone(k);
            let (between, lawn): (Vec<[[f64; 3]; 3]>, Vec<[[f64; 3]; 3]>) = course_grass(m).into_iter().partition(|v| zone(tri_centre(v)));
            (lawn, escalator_dividers(&kcl_tris, &between, &zone))
        }
        _ => (vec![], Default::default()),
    };
    let laps = parsed_kmp.as_ref().map(reach::Route::new);
    let clearance = match (clearance, &laps) {
        (Some(c), Some(r)) => Some(c.with_route(r)),
        (c, _) => c,
    };
    let bare = parsed_kmp.as_ref().map(|k| kept_walls_track(k, &kcl_tris, &cut).with_grass(grass.clone()));
    let track = parsed_kmp.as_ref().map(|k| kept_walls_track(k, &kcl_tris, &cut).with_grass(grass.clone()).with_clearance(clearance.clone()));
    let route = track.as_ref().map_or_else(Vec::new, |t| t.route().to_vec());
    let mut landable = landable_tops(&kcl_tris, &model.as_ref().map_or_else(Vec::new, curb_tops));
    landable.extend(&dividers);
    let rescue = pickup_floors(&kcl_tris, &palms, &route, &landable);
    let to_cut = floors_to_cut(&kcl_tris, &rescue, &landable);
    // Floors off the race route that a kart reaches anyway, through a knocked-over chevron or off
    // a rail, are pickup ground whole: pits it can't drive back from, and shortcuts that join the
    // route far round the lap from where they leave it.
    let (strays, lost, joins) = match (&bare, &laps) {
        (Some(b), Some(r)) => {
            let reach = reach::Reach::new(&kcl_tris, r, |i| !cut.contains(&i) && solid_floor(&kcl_tris[i]), |p, q| b.walled(p, q).is_some());
            let mut strays = reach.strays(r);
            strays.retain(|i, _| !dividers.contains(i));
            let lost = clearance.as_ref().map_or_else(Default::default, |c| lost_floors(&kcl_tris, rescue.iter().chain(&to_cut).copied(), c, &reach, r, |p| b.is_off_past_rails(p)));
            // Where a floor behind a chevron drives back to the route with the chevron walls still
            // standing: a plaza open round the chevron row joins nearby, while a walled corridor
            // sealed by the chevrons only joins far round the lap.
            let walled_track = parsed_kmp.as_ref().map(|k| kept_walls_track(k, &kcl_tris, &beam_cut));
            let walled_reach = walled_track.as_ref().map(|w| {
                reach::Reach::new(&kcl_tris, r, |i| !beam_cut.contains(&i) && solid_floor(&kcl_tris[i]), |p, q| w.walled(p, q).is_some())
            });
            let joins: std::collections::HashMap<usize, Vec<f64>> = match &walled_reach {
                Some(w) => to_cut.iter().filter_map(|&i| w.back(i).map(|(j, _)| (i, j.to_vec()))).collect(),
                None => Default::default(),
            };
            (strays, lost, joins)
        }
        _ => Default::default(),
    };
    // A kart that knocks a chevron over drives onto the floor behind it. Within `CHEVRON_CLEAR`
    // of the chevron and level with its foot, that floor is track where it can drive back to the
    // route near the chevron without going back through the chevron wall. Floor it drops to, or
    // a walled corridor sealed by the chevrons, stays pickup ground.
    let chevrons: Vec<([f64; 3], f64, f64)> = laps.as_ref().map_or_else(Vec::new, |r| barriers.iter().filter_map(|b| Some((b.centre(), b.base[1], r.progress_on(b.base)?))).collect());
    let by_chevron = |i: usize, p: [f64; 3]| {
        let (Some(r), Some(j)) = (&laps, joins.get(&i)) else { return false };
        chevrons.iter().any(|&(c, foot, at)| {
            (c[0] - p[0]).hypot(c[2] - p[2]) <= CHEVRON_CLEAR && (foot - p[1]).abs() <= CHEVRON_LEVEL && j.iter().any(|&q| r.gap(q, at) <= reach::SHORTCUT_GAIN / SCALE[0])
        })
    };
    let n_pits = strays.values().filter(|s| **s == reach::Stray::Pit).count() + lost.values().filter(|l| **l == Lost::Pit).count();
    println!(
        "collision: floors off the race route {} ({n_pits} pits, {} shortcuts), floors by rails that don't carry on from them {}, escalator dividers {}",
        strays.len(),
        strays.len() - strays.values().filter(|s| **s == reach::Stray::Pit).count(),
        lost.len(),
        dividers.len()
    );
    let whole = |i: usize| strays.get(&i) == Some(&reach::Stray::Pit) || matches!(lost.get(&i), Some(Lost::Pit | Lost::Apart));
    let shortcut = |i: usize| strays.get(&i) == Some(&reach::Stray::Shortcut);
    // Pickup floors cut where they reach into a rail's clearance: the pieces inside (true) keep
    // the floor they were, unless they lie off the route or the floor doesn't carry on from the
    // rail.
    let rescue_pieces: std::collections::HashMap<usize, Vec<([[f64; 3]; 3], bool)>> = rescue
        .iter()
        .map(|&i| {
            let p = match &clearance {
                Some(c) if !whole(i) && !shortcut(i) && !lost.contains_key(&i) => c.split(kcl_tris[i].v),
                _ => vec![(kcl_tris[i].v, false)],
            };
            (i, p.into_iter().map(|(v, clear)| (v, clear && !bare.as_ref().is_some_and(|b| b.off_route(tri_centre(&v))))).collect())
        })
        .collect();
    let awnings = model.as_ref().map_or_else(Vec::new, awning_tops);
    let (parasols, parasol_bases) = match (&parasol_path, &parsed_kmp) {
        (Some(p), Some(k)) => {
            let model = brres::load(&fs::read(p)?).map_err(|e| format!("{p}: {e}"))?;
            (parasol_tops(&model, k)?, parasol_bases(&model, k)?)
        }
        _ => (vec![], vec![]),
    };
    // Floors cut along the edge of the track, where they reach past it: the pieces off it are
    // rescue ground. The grass around the course is cut the same way.
    // A floor by a rail that doesn't carry on from it is pickup ground but for the road's edge
    // (`offtrack::Track::near_route`). A shortcut keeps the floor within `reach::SHORTCUT_EDGE`
    // of the route on its level. Either keeps the floor just behind a chevron where it already
    // leads back to the route by the chevron with the chevron walls standing.
    let mut off_cache = std::collections::HashMap::new();
    let mut pieces: std::collections::HashMap<usize, Vec<([[f64; 3]; 3], bool)>> = Default::default();
    let mut ground: Vec<([f64; 4], bool)> = ground_rects(&kcl_tris).into_iter().map(|r| (r, false)).collect();
    if let (Some(tr), Some(bare)) = (&track, &bare) {
        for &i in &to_cut {
            let p = match lost.get(&i) {
                _ if whole(i) => vec![(kcl_tris[i].v, true)],
                _ if shortcut(i) => {
                    let edge = reach::SHORTCUT_EDGE / SCALE[0];
                    bare.split_by(kcl_tris[i].v, &mut Default::default(), &|p| bare.is_off(p) || !(bare.route_gap(p, edge) <= edge || by_chevron(i, p)))
                }
                Some(Lost::Astray) => bare.split_by(kcl_tris[i].v, &mut Default::default(), &|p| bare.is_off(p) || !(bare.near_route(p) || by_chevron(i, p))),
                _ => tr.split(kcl_tris[i].v, &mut off_cache),
            };
            if p.iter().any(|q| q.1) {
                pieces.insert(i, p);
            }
        }
        // A curb or railing top is landable beside the route, but off it, or as grass the curb
        // runs round, it is pickup ground like any floor.
        let mut route_cache = std::collections::HashMap::new();
        for &i in landable.iter().filter(|&&i| !dividers.contains(&i) && !rescue.contains(&i) && solid_floor(&kcl_tris[i])) {
            let p = bare.split_by(kcl_tris[i].v, &mut route_cache, &|p| bare.off_route(p));
            if p.iter().any(|q| q.1) {
                pieces.insert(i, p);
            }
        }
        // The open grass ground round the course is pickup ground more than `CLEAR` (9.6 m) from
        // the route, like the grass the course model draws. Ground a floor covers just above it
        // is out of a kart's reach and keeps the track's verdict.
        let low: Vec<&kcl::Triangle> = kcl_tris.iter().filter(|t| solid_floor(t) && t.v.iter().any(|v| v[1] <= GROUND_Y + GROUND_COVER)).collect();
        let covered = |p: [f64; 3]| low.iter().any(|t| height_at(t, p[0], p[2]).is_some_and(|y| y > p[1] && y <= p[1] + GROUND_COVER));
        let mut ground_cache = std::collections::HashMap::new();
        ground = ground
            .into_iter()
            .flat_map(|(r, _)| tr.split_rect(r, GROUND_Y, &mut ground_cache, &|p| tr.is_off(p) || !(tr.near_route(p) || covered(p))))
            .collect();
    }
    let floors: Vec<([[f64; 3]; 3], bool)> = kcl_tris
        .iter()
        .enumerate()
        .flat_map(|(i, t)| match pieces.get(&i) {
            _ if rescue.contains(&i) => rescue_pieces[&i].iter().map(|&(v, clear)| (v, !clear)).collect(),
            Some(p) => p.clone(),
            None if solid_floor(t) => vec![(t.v, false)],
            None => vec![],
        })
        .collect();
    let landing = offtrack::Landing::new(&floors, &ground, GROUND_Y);
    let mut n_rail_clear = 0usize;
    let (mut n_rescue, mut n_open, mut n_kept_level, mut n_kept_drop, mut n_kept_void) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut n_open_rail = 0usize;
    let mut kept_walls = vec![];
    let mut n_awning_road = 0usize;
    for (i, t) in kcl_tris.iter().enumerate() {
        if barrier_cut.contains(&i) {
            n_chevron += 1;
            continue;
        }
        if beam_cut.contains(&i) {
            continue;
        }
        if let Some(p) = rescue_pieces.get(&i) {
            let floor = match surface_of(t, &fountains) {
                Some(kcl::Surface::OffRoad) => 1,
                Some(kcl::Surface::Boost) => 3,
                _ => 0,
            };
            for &(v, clear) in p {
                tris.push(CollisionTri { v: v.map(place), tag: if clear { floor } else { 6 } });
                n_rescue += !clear as usize;
                n_rail_clear += clear as usize;
            }
            continue;
        }
        if under_awning(t, &awnings) {
            n_awning_road += 1;
            continue;
        }
        if dividers.contains(&i) {
            tris.push(CollisionTri { v: t.v.map(place), tag: 1 });
            n_off += 1;
            continue;
        }
        // With Lakitu waiting on the ground behind it, an invisible wall only stops tricks and
        // shortcuts, so it stays only with track or nothing behind it. Within a rail's clearance
        // and level with the rail, it would stop karts getting on or off the rail, and the floor
        // there is never pickup ground, so it goes too.
        if t.flag & 0x1f == 0x0d {
            let behind = offtrack::wall_behind(t, &landing);
            if matches!(behind, offtrack::Behind::Rescue) {
                n_open += 1;
                continue;
            }
            if clearance.as_ref().is_some_and(|c| c.band_rail(&t.v, rails::RAIL_RESCUE_CLEARANCE).is_some()) {
                n_open += 1;
                n_open_rail += 1;
                continue;
            }
            match behind {
                offtrack::Behind::Track { drop: true } => n_kept_drop += 1,
                offtrack::Behind::Track { drop: false } => n_kept_level += 1,
                _ => n_kept_void += 1,
            }
            kept_walls.push(t.v);
        }
        // The Wii marks some upright faces as road, as it does the tall wall behind a spiral's
        // halfpipe. As road, a kart hopping off a rail lands on one and drives over its top.
        let surface = match surface_of(t, &fountains) {
            Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost) if facing_up(&t.v).abs() < STEEP_FLOOR => Some(kcl::Surface::Wall),
            s => s,
        };
        let tag = match surface {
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
    println!("collision: cut {n_chevron} triangles with {} chevron barriers", barriers.len());
    println!("collision: cut {} triangles of beams over the spiral walls", beam_cut.len());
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
    // With `--palm` and `--model`, a palm that would cut the course stands where `model` moves
    // it (`palm_spots`).
    let spots = match (&palm_path, &model_path, &parsed_kmp) {
        (Some(pp), Some(mp), Some(k)) => {
            let palm = brres::load(&fs::read(pp)?).map_err(|e| format!("{pp}: {e}"))?;
            let model = palm.models.iter().find(|m| m.name == "PalmTree").or(palm.models.first()).ok_or_else(|| format!("{pp}: no model"))?;
            let mut course = brres::load(&fs::read(mp)?).map_err(|e| format!("{mp}: {e}"))?;
            cut_spiral_beams(&mut course, k);
            palm_spots(k, model, &palm_obstacles(&course, k), &kcl_tris, &route)
        }
        _ => vec![],
    };
    let mut n_palms = 0usize;
    for (i, row) in parsed_kmp.iter().flat_map(|k| k.rows("GOBJ")).filter(|r| r["id"][0] as u16 == PALM_GOBJ).enumerate() {
        let (base, rot) = spots.get(i).map_or_else(|| (kmp::vec3(row, "pos"), kmp::vec3(row, "rot")), |s| (s.pos, s.rot));
        tris.extend(palm_trunk(base, rot, kmp::vec3(row, "scale"), &place));
        n_palms += 1;
    }
    for v in awnings.iter().chain(parasols.iter().flatten()) {
        tris.push(CollisionTri { v: v.map(place), tag: TRAMPOLINE_TAG });
    }
    // The Wii gives the parasols' bases and poles no collision either.
    tris.extend(parasol_bases.iter().flatten().map(|t| CollisionTri { v: t.v.map(place), tag: t.tag }));
    println!(
        "trampoline: {} awning tops in place of {n_awning_road} item-road faces, {} parasols, each on a base of {} faces",
        awnings.len(),
        parasols.len(),
        parasol_bases.first().map_or(0, Vec::len)
    );
    let (mut fences, mut n_skin, mut climbs, mut survey) = (vec![], 0usize, vec![], vec![]);
    // The floors before the drawn skin and the rails add theirs. Opening walls for the rails
    // drops faces from anywhere in `tris`, so an added floor is one not among these.
    let corners = |t: &CollisionTri| t.v.map(|p| p.map(|x| (x * 1000.0).round() as i64));
    let base_floors: Vec<CollisionTri> = tris.iter().filter(|t| facing_up(&t.v) > ROAD_FACING).copied().collect();
    let base_keys: std::collections::HashSet<_> = base_floors.iter().map(corners).collect();
    // A kart rides or bumps along whatever stage geometry is drawn, by a rail or anywhere else.
    // The openings cut whatever this adds out of the ride paths, and the Wii's walls after it.
    let course = model.as_ref().zip(parsed_kmp.as_ref()).map(|(m, k)| {
        let mut course = m.clone();
        cut_spiral_beams(&mut course, k);
        course
    });
    let route: Vec<[f64; 3]> = track.as_ref().map(|t| t.route().iter().map(|p| rail_pose.world(*p)).collect()).unwrap_or_default();
    let skip = stage_skip(&barriers, &route, &rail_pose);
    if let Some(course) = &course {
        let (mut skin, by_material) = stage_skin(course, &paths, &rail_pose, &tris, SkinReach::Course, &skip, |_| false, track.as_ref());
        n_skin = by_material.values().sum();
        println!("collision: drawn faces given collision={n_skin} {by_material:?}");
        rails::open_rail_walls(&mut skin, &paths, &rail_pose, true);
        tris.extend(skin);
        let turn = |d: [f64; 3]| [c * d[0] + s * d[2], d[1], -s * d[0] + c * d[2]];
        let railing_lifts: Vec<rails::RailingLift> = rails::railing_lifts(&rails::triangles(course)).iter().map(|l| l.moved(&place, &turn, SCALE[1])).collect();
        let mut corner_walls = railing_chamfer_walls(course, &place, &railing_lifts);
        if !paths.is_empty() {
            rails::open_rail_walls(&mut corner_walls, &paths, &rail_pose, true);
        }
        tris.extend(corner_walls);
    }
    if !paths.is_empty() {
        rails::open_rail_walls(&mut tris, &paths, &rail_pose, false);
        // A kart that drives to the foot of a wall under a rail rides straight up a flat face and
        // over a lip onto the rail, with nothing in the way.
        let grid = TriGrid::new(&tris);
        let mut found: rails::Climbs = vec![];
        for r in &paths {
            let mut seen = RailClimbs { label: r.label.clone(), sides: 0, climbs: 0, why: Default::default() };
            let lines = rails::ride_lines(std::slice::from_ref(r), &rail_pose);
            for (n, line) in lines.iter().enumerate() {
                seen.sides += 2 * line.len();
                let mut tried: Vec<[std::result::Result<rails::Climb, &'static str>; 2]> = line
                    .iter()
                    .map(|&(p, right)| [right.map(|x| -x), right].map(|out| wall_climb(&grid, &tris, p, out, r.kind == rails::Kind::Handrail).map(|(edge, top, foot)| rails::Climb { ride: p, out, edge, top, foot })))
                    .collect();
                clear_inside_corners(&lines, n, &mut tried);
                // A wall too short to climb along gets no face.
                for s in 0..2 {
                    let mut i = 0;
                    while i < tried.len() {
                        let run = tried[i..].iter().take_while(|t| t[s].is_ok()).count();
                        if run > 0 && run < CLIMB_RUN {
                            tried[i..i + run].iter_mut().for_each(|t| t[s] = Err("too short a wall"));
                        } else if run > 0 {
                            // One flat face along the whole stretch: as far out as its furthest
                            // point needs, with the lip as low as its lowest point allows.
                            let ok = || tried[i..i + run].iter().filter_map(|t| t[s].as_ref().ok());
                            let edge = ok().map(|c| c.edge).fold(0.0, f64::max);
                            let drop = ok().map(|c| c.ride[1] - c.top).fold(f64::MAX, f64::min);
                            for t in &mut tried[i..i + run] {
                                if let Ok(c) = &mut t[s] {
                                    c.edge = edge;
                                    c.top = c.ride[1] - drop;
                                }
                            }
                        }
                        i += run.max(1);
                    }
                }
                for t in tried.iter().flatten() {
                    match t {
                        Ok(_) => seen.climbs += 1,
                        Err(why) => *seen.why.entry(why).or_default() += 1,
                    }
                }
                found.push(tried.into_iter().map(|t| t.map(|c| c.ok())).collect());
            }
            println!("collision: {}: {} of {} sides climb up a wall{}", seen.label, seen.climbs, seen.sides, seen.why.iter().map(|(w, n)| format!(", {n} {w}")).collect::<String>());
            survey.push(seen);
        }
        rails::open_climbs(&mut tris, &found);
        // A drawn face just outside a climb's opening may have had its cover cut away inside it.
        if let Some(course) = &course {
            let (mut skin, by_material) = stage_skin(course, &paths, &rail_pose, &tris, SkinReach::Rails, &skip, rails::climbs_clear(&found), track.as_ref());
            println!("collision: drawn faces by wall lips given collision={}", by_material.values().sum::<usize>());
            n_skin += by_material.values().sum::<usize>();
            rails::open_rail_walls(&mut skin, &paths, &rail_pose, true);
            rails::open_climbs(&mut skin, &found);
            tris.extend(skin);
        }
        tris.extend(rails::rail_tops(&paths, &rail_pose, &found, &boost_floors(&kcl_tris, &place)));
        tris.extend(rim_skirts(&tris, &paths, &rail_pose));
        climbs = found;
        // A jump off a rail never leaves the course.
        let escapes = rail_escapes(&tris, &paths, &rail_pose);
        println!("collision: fences where a jump off a rail leaves the course={}", escapes.len());
        tris.extend(rail_fences(&escapes));
        fences = escapes.into_iter().map(|e| e.0).collect();
    }
    // An added floor, drawn skin or a lip up to a rail, is pickup ground off the route, over
    // pickup ground, and off the track with no floor right under it: a roof or high top is no
    // safer. A drawn face can span the road and the ground beside it, so each is cut along the
    // edge.
    if let (Some(tr), Some(b)) = (&track, &bare) {
        let head = &base_floors;
        let all: Vec<CollisionTri> = {
            let under = TriGrid::new(head);
            let tag_under = |w: [f64; 3]| {
                under
                    .near([w[0], w[1] - SKIN_UNDER, w[2]], [w[0], w[1] + SKIN_ON, w[2]])
                    .into_iter()
                    .filter_map(|i| height_at(&kcl::Triangle { v: head[i].v, flag: 0 }, w[0], w[2]).filter(|y| (w[1] - SKIN_UNDER..=w[1] + SKIN_ON).contains(y)).map(|y| (y, head[i].tag)))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, tag)| tag)
            };
            // A point on the edge between two floors finds neither, so its neighbours speak for it.
            let on_rescue = |p: [f64; 3]| {
                let w = place(p);
                match tag_under(w) {
                    Some(tag) => tag == 6,
                    None => [[SKIN_NUDGE, 0.0], [-SKIN_NUDGE, 0.0], [0.0, SKIN_NUDGE], [0.0, -SKIN_NUDGE]].iter().any(|d| tag_under([w[0] + d[0], w[1], w[2] + d[1]]) == Some(6)),
                }
            };
            // A drawn face on a track floor or at its edge, such as a curb or railing top, keeps
            // that floor's verdict. One with no floor there sits off the floors the route drives on,
            // so it is off wherever `track` says so, rails or not.
            let on_track = |p: [f64; 3]| {
                let w = place(p);
                [[0.0, 0.0], [SKIN_NUDGE, 0.0], [-SKIN_NUDGE, 0.0], [0.0, SKIN_NUDGE], [0.0, -SKIN_NUDGE]].iter().any(|d| {
                    let q = [w[0] + d[0], w[1], w[2] + d[1]];
                    under
                        .near([q[0], q[1] - SKIN_ON, q[2]], [q[0], q[1] + SKIN_ON, q[2]])
                        .into_iter()
                        .any(|i| matches!(head[i].tag, 0 | 1 | 3) && height_at(&kcl::Triangle { v: head[i].v, flag: 0 }, q[0], q[2]).is_some_and(|y| (y - q[1]).abs() <= SKIN_ON))
                })
            };
            let mut cache = std::collections::HashMap::new();
            tris.iter()
                .flat_map(|t| match t.tag == 0 && facing_up(&t.v) > ROAD_FACING && !base_keys.contains(&corners(t)) {
                    true => b
                        .split_by(t.v.map(|p| rail_pose.wii(p)), &mut cache, &|p| b.off_route(p) || on_rescue(p) || (!on_track(p) && tr.is_off_past_rails(p)))
                        .into_iter()
                        .map(|(v, off)| CollisionTri { v: wound_up(v.map(place)), tag: if off { 6 } else { 0 } })
                        .collect(),
                    false => vec![*t],
                })
                .collect()
        };
        println!("collision: added floors that are pickup ground={}", all.iter().filter(|t| t.tag == 6 && !base_keys.contains(&corners(t))).count());
        tris = all;
    }
    if let (Some(m), Some(k), true) = (&model_path, &parsed_kmp, wii_rails) {
        let halfpipes = rails::spirals(&rails::triangles(&brres::load(&fs::read(m)?)?), k);
        println!("collision: halfpipe wall faces={}", tag_halfpipes(&mut tris, &halfpipes, &rail_pose));
    }
    let donor_raw = read_file(&donor_path)?;
    let raw = phive_writer::build_bphsh(&donor_raw, &tris)?;
    write_maybe_zs(Path::new(out), &raw)?;
    let walls = Walls { opened: n_open, kept: kept_walls, fences, skin: n_skin, climbs, survey };
    println!(
        "wrote {out}: {} tris (road={n_road} offroad={n_off} wall={n_wall} boost={n_boost} pole={n_pole} in {n_pillars} pillars, esc={n_esc} ground={n_ground} ({n_ground_rescue} rescue) palms={n_palms} rescue={n_rescue} rail clearance floors={n_rail_clear} opened walls={} ({n_open_rail} near a rail) kept invisible walls={} ({n_kept_drop} over a drop to track, {n_kept_level} with track level behind, {n_kept_void} with nothing behind) rail skin={} rail fences={} wall lips={} on {} rails skipped={n_skip}), {} bytes before zstd, start floor y={start_floor_y:?}",
        tris.len(),
        walls.opened,
        walls.kept.len(),
        walls.skin,
        walls.fences.len(),
        walls.climbs.iter().flatten().flatten().flatten().count(),
        walls.survey.iter().filter(|s| s.climbs > 0).count(),
        raw.len()
    );
    Ok(walls)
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

/// The surface class of KCL face `t`. The fountain basins (type 0x0042 within 15 m and 4 m in
/// height of a fountain GOBJ at `fountains`) are road, though the Wii flags them weak off-road.
fn surface_of(t: &kcl::Triangle, fountains: &[[f64; 3]]) -> Option<kcl::Surface> {
    let basin = t.flag == 0x0042 && fountains.iter().any(|p| t.v.iter().all(|v|
        (v[0] - p[0]).hypot(v[2] - p[2]) * SCALE[0] < 15.0 && (v[1] - p[1]).abs() * SCALE[1] < 4.0
    ));
    if basin { Some(kcl::Surface::Road) } else { kcl::classify(t.flag) }
}

/// Where a palm stands after `palm_spots` clears it from the course, in Wii units and degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PalmSpot {
    pos: [f64; 3],
    rot: [f64; 3],
}

/// Collision for the palm at KMP `pos`, `rot` and `scale`: an eight-sided tag-4 pole up its trunk.
fn palm_trunk(base: [f64; 3], rot: [f64; 3], scale: [f64; 3], place: impl Fn([f64; 3]) -> [f64; 3]) -> Vec<CollisionTri> {
    let ring = |y: f64| -> Vec<[f64; 3]> {
        (0..8)
            .map(|k| {
                let a = k as f64 * std::f64::consts::TAU / 8.0;
                let r = PALM_TRUNK[0] * scale[0].max(scale[2]);
                let v = rotate_xyz(rot, [r * a.cos(), y * scale[1], r * a.sin()]);
                place([base[0] + v[0], base[1] + v[1], base[2] + v[2]])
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

/// Yaw offsets searched for a clipping palm, in degrees: 0, +15, -15, ..., 180.
fn palm_yaw_offsets() -> Vec<f64> {
    let steps = (180.0 / PALM_YAW_STEP).round() as usize;
    let mut yaws = vec![0.0];
    for k in 1..steps {
        let deg = k as f64 * PALM_YAW_STEP;
        yaws.push(deg);
        yaws.push(-deg);
    }
    if steps > 0 {
        yaws.push(180.0);
    }
    yaws
}

/// Find the clear spot for one palm starting at `wii` with `scale`, minimizing horizontal move
/// distance first and `|yaw|` offset second in `PALM_YAW_STEP`-degree steps up to 180 degrees.
fn palm_clear_spot(
    shape: &[[[f64; 3]; 3]],
    wii: PalmSpot,
    scale: [f64; 3],
    obstacles: &[([[f64; 3]; 3], &str)],
    obs_boxes: &[([f64; 3], [f64; 3])],
    floors: &[kcl::Triangle],
    route: &[[f64; 3]],
    yaws: &[f64],
    dirs: &[(f64, f64)],
) -> PalmSpot {
    let bounds = |t: &[[f64; 3]; 3], m: f64| ([0, 1, 2].map(|a| t.iter().map(|p| p[a]).fold(f64::MAX, f64::min) - m), [0, 1, 2].map(|a| t.iter().map(|p| p[a]).fold(f64::MIN, f64::max) + m));
    let overlap = |a: &([f64; 3], [f64; 3]), b: &([f64; 3], [f64; 3])| (0..3).all(|k| a.0[k] <= b.1[k] && b.0[k] <= a.1[k]);
    let route_gap = |x: f64, z: f64| route.iter().map(|q| (q[0] - x).hypot(q[2] - z)).fold(f64::MAX, f64::min);
    let (pos, rot) = (wii.pos, wii.rot);
    let Some(floor) = palm_floor(floors, pos) else { return wii };
    let cut: std::collections::BTreeSet<&str> = palm_near(shape, scale, wii, floor, obstacles, 0.0).iter().map(|&(i, _)| obstacles[i].1).collect();
    if cut.is_empty() {
        return wii;
    }
    // Precompute rotated tree faces above `PALM_BASE_RISE` for each candidate yaw.
    let base_offset_y = pos[1] - floor;
    let rotated: Vec<(f64, [f64; 3], Vec<([[f64; 3]; 3], ([f64; 3], [f64; 3]))>, ([f64; 3], [f64; 3]))> = yaws
        .iter()
        .map(|&dy| {
            let cand_rot = [rot[0], rot[1] + dy, rot[2]];
            let faces: Vec<_> = shape
                .iter()
                .map(|t| t.map(|p| rotate_xyz(cand_rot, [0, 1, 2].map(|a| p[a] * scale[a]))))
                .filter(|t| t.iter().any(|p| base_offset_y + p[1] > PALM_BASE_RISE))
                .map(|t| (t, bounds(&t, 0.0)))
                .collect();
            let all = faces.iter().fold(([f64::MAX; 3], [f64::MIN; 3]), |(lo, hi), (_, (l, h))| ([0, 1, 2].map(|k| lo[k].min(l[k])), [0, 1, 2].map(|k| hi[k].max(h[k]))));
            (dy, cand_rot, faces, all)
        })
        .collect();
    // Keep only obstacles within horizontal reach of any candidate position and yaw, cut faces first.
    let reach_xz = rotated
        .iter()
        .flat_map(|(_, _, _, (lo, hi))| [lo[0].abs(), hi[0].abs(), lo[2].abs(), hi[2].abs()])
        .fold(0.0_f64, f64::max)
        + PALM_PUSH_MAX
        + PALM_CLEARANCE;
    let mut local: Vec<(usize, bool, ([f64; 3], [f64; 3]))> = obstacles
        .iter()
        .zip(obs_boxes)
        .enumerate()
        .filter(|(_, (_, (lo, hi)))| hi[0] >= pos[0] - reach_xz && lo[0] <= pos[0] + reach_xz && hi[2] >= pos[2] - reach_xz && lo[2] <= pos[2] + reach_xz)
        .map(|(i, ((_, mat), &ob))| (i, cut.contains(mat), ob))
        .collect();
    local.sort_by_key(|&(_, is_cut, _)| !is_cut);

    let is_clear = |p: [f64; 3], fy: f64, faces: &[([[f64; 3]; 3], ([f64; 3], [f64; 3]))], all: &([f64; 3], [f64; 3])| {
        let lift = fy + PALM_BASE_RISE;
        let all_at = ([0, 1, 2].map(|k| all.0[k] + p[k]), [0, 1, 2].map(|k| all.1[k] + p[k]));
        let all_pad = (all_at.0.map(|v| v - PALM_CLEARANCE), all_at.1.map(|v| v + PALM_CLEARANCE));
        for &(i, is_cut, ob) in &local {
            let o = &obstacles[i].0;
            if ob.1[1] <= lift {
                continue;
            }
            let req = if is_cut { PALM_CLEARANCE } else { 0.0 };
            let outer = if is_cut { &all_pad } else { &all_at };
            if !overlap(&ob, outer) {
                continue;
            }
            let ob_pad = if is_cut { (ob.0.map(|v| v - req), ob.1.map(|v| v + req)) } else { ob };
            for (t, tb) in faces {
                let tb_at = ([0, 1, 2].map(|k| tb.0[k] + p[k]), [0, 1, 2].map(|k| tb.1[k] + p[k]));
                if !overlap(&tb_at, &ob_pad) {
                    continue;
                }
                let t_at = t.map(|v| [0, 1, 2].map(|k| v[k] + p[k]));
                if tri_gap(&t_at, o) <= req {
                    return false;
                }
            }
        }
        true
    };

    // First try turning in place (0 move distance).
    for (dy, cand_rot, faces, all) in &rotated {
        if *dy != 0.0 && is_clear(pos, floor, faces, all) {
            return PalmSpot { pos, rot: *cand_rot };
        }
    }

    let max_steps = (PALM_PUSH_MAX / PALM_PUSH_STEP).floor() as usize;
    let guard = PALM_ROUTE_GUARD.min(route_gap(pos[0], pos[2]));
    let mut ray_y = vec![Some(floor); dirs.len()];
    for step in 1..=max_steps {
        let s = step as f64 * PALM_PUSH_STEP;
        let mut best: Option<(f64, PalmSpot)> = None;
        for (d, &(dx, dz)) in dirs.iter().enumerate() {
            let Some(y) = ray_y[d] else { continue };
            let (x, z) = (pos[0] + s * dx, pos[2] + s * dz);
            let Some(fy) = kcl::floor_at(floors, x, z, y, PALM_STEP_REACH) else {
                ray_y[d] = None;
                continue;
            };
            ray_y[d] = Some(fy);
            if route_gap(x, z) < guard {
                continue;
            }
            let p = [x, pos[1] + fy - floor, z];
            for (dy, cand_rot, faces, all) in &rotated {
                let yaw_abs = dy.abs();
                if best.is_some_and(|(by, _)| yaw_abs >= by) {
                    break;
                }
                if is_clear(p, fy, faces, all) {
                    let spot = PalmSpot { pos: p, rot: *cand_rot };
                    if yaw_abs == 0.0 {
                        return spot;
                    }
                    best = Some((yaw_abs, spot));
                    break;
                }
            }
        }
        if let Some((_, spot)) = best {
            return spot;
        }
    }
    eprintln!("palm at {pos:?} cuts {cut:?} and has no clear spot within {PALM_PUSH_MAX} units");
    wii
}

/// Where each palm (GOBJ `PALM_GOBJ`, in KMP order) stands and faces, in Wii units and degrees.
/// Most keep their Wii spot and rotation. A palm whose drawn tree cuts course faces above its base
/// (`palm_near`), such as a ceiling slab or the wall at the end of an opening, moves the least
/// distance along its floor, then turns the least yaw in `PALM_YAW_STEP`-degree steps, that leaves
/// it `PALM_CLEARANCE` clear of every face of the surfaces it cut (by material) and cutting no
/// other face. The search checks turning in place first, then steps `PALM_PUSH_STEP` at a time out
/// to `PALM_PUSH_MAX` in each of `PALM_PUSH_DIRS` directions, and a direction ends where the floor
/// ends or steps more than `PALM_STEP_REACH`. A spot within `PALM_ROUTE_GUARD` of the enemy and
/// item routes (`route`) doesn't count, unless the Wii spot was nearer still, and then the palm
/// may come no nearer. The palm keeps its height over the floor. One with no floor under it, or no
/// clear spot in reach, stays.
fn palm_spots(k: &kmp::Kmp, palm: &brres::Model, obstacles: &[([[f64; 3]; 3], &str)], floors: &[kcl::Triangle], route: &[[f64; 3]]) -> Vec<PalmSpot> {
    let shape = model_faces(palm);
    let yaws = palm_yaw_offsets();
    let dirs: Vec<(f64, f64)> = (0..PALM_PUSH_DIRS)
        .map(|d| {
            let a = d as f64 * std::f64::consts::TAU / PALM_PUSH_DIRS as f64;
            (a.cos(), a.sin())
        })
        .collect();
    let obs_boxes: Vec<([f64; 3], [f64; 3])> = obstacles
        .iter()
        .map(|(o, _)| ([0, 1, 2].map(|a| o.iter().map(|p| p[a]).fold(f64::MAX, f64::min)), [0, 1, 2].map(|a| o.iter().map(|p| p[a]).fold(f64::MIN, f64::max))))
        .collect();
    k.rows("GOBJ")
        .iter()
        .filter(|r| r["id"][0] as u16 == PALM_GOBJ)
        .map(|row| {
            let wii = PalmSpot { pos: kmp::vec3(row, "pos"), rot: kmp::vec3(row, "rot") };
            palm_clear_spot(&shape, wii, kmp::vec3(row, "scale"), obstacles, &obs_boxes, floors, route, &yaws, &dirs)
        })
        .collect()
}

/// The floor a palm at KMP `pos` stands on: the highest within `PALM_ROOT` over its origin,
/// which sits under the floor.
fn palm_floor(floors: &[kcl::Triangle], pos: [f64; 3]) -> Option<f64> {
    let half = PALM_ROOT / 2.0;
    floors.iter().filter_map(|t| kcl::floor_at(std::slice::from_ref(t), pos[0], pos[2], pos[1] + half, half)).reduce(f64::max)
}

/// The `obstacles` faces, as indices with their distance, that a palm of `scale` comes within
/// `reach` of when it stands at `spot` on a floor at height `floor`. A distance of 0 means the
/// palm cuts the face. Only the faces and the parts of the tree that rise more than
/// `PALM_BASE_RISE` over the floor count: the trunk's foot sinks into its planter by design.
fn palm_near(shape: &[[[f64; 3]; 3]], scale: [f64; 3], spot: PalmSpot, floor: f64, obstacles: &[([[f64; 3]; 3], &str)], reach: f64) -> Vec<(usize, f64)> {
    let lift = floor + PALM_BASE_RISE;
    let tree: Vec<[[f64; 3]; 3]> = shape
        .iter()
        .map(|t| {
            t.map(|p| {
                let v = rotate_xyz(spot.rot, [0, 1, 2].map(|a| p[a] * scale[a]));
                [0, 1, 2].map(|a| spot.pos[a] + v[a])
            })
        })
        .filter(|t| t.iter().any(|p| p[1] > lift))
        .collect();
    let bounds = |t: &[[f64; 3]; 3], m: f64| ([0, 1, 2].map(|a| t.iter().map(|p| p[a]).fold(f64::MAX, f64::min) - m), [0, 1, 2].map(|a| t.iter().map(|p| p[a]).fold(f64::MIN, f64::max) + m));
    let overlap = |a: &([f64; 3], [f64; 3]), b: &([f64; 3], [f64; 3])| (0..3).all(|k| a.0[k] <= b.1[k] && b.0[k] <= a.1[k]);
    let boxes: Vec<_> = tree.iter().map(|t| bounds(t, reach)).collect();
    let all = boxes.iter().fold(([f64::MAX; 3], [f64::MIN; 3]), |(lo, hi), (l, h)| ([0, 1, 2].map(|k| lo[k].min(l[k])), [0, 1, 2].map(|k| hi[k].max(h[k]))));
    obstacles
        .iter()
        .enumerate()
        .filter(|(_, (o, _))| o.iter().any(|p| p[1] > lift))
        .filter_map(|(i, (o, _))| {
            let ob = bounds(o, 0.0);
            if !overlap(&ob, &all) {
                return None;
            }
            let gap = tree.iter().zip(&boxes).filter(|(_, b)| overlap(b, &ob)).map(|(t, _)| tri_gap(t, o)).fold(f64::MAX, f64::min);
            (gap <= reach).then_some((i, gap))
        })
        .collect()
}

/// The course faces a palm must not cut, in Wii units, with their material: every face the
/// course model draws, but
/// the skylight shafts (`spot_m`), light the fronds may pass through, and the ramp ceiling
/// `model` adds under the floor glass (`RAMP_CEILING`). Both `model` and `collision` place the
/// palms from these.
fn palm_obstacles<'a>(course: &'a brres::Brres, k: &kmp::Kmp) -> Vec<([[f64; 3]; 3], &'a str)> {
    let route: Vec<[f64; 3]> = [k.rows("ENPT"), k.rows("ITPT")].into_iter().flatten().map(|r| kmp::vec3(r, "pos")).collect();
    let start = k.start().unwrap_or([0.0; 3]);
    let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - start[i]) * SCALE[i]);
    let (mut faces, mut glass) = (vec![], vec![]);
    for m in &course.models {
        for d in &m.draws {
            let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
            if mat.name == "spot_m" {
                continue;
            }
            let wii: Vec<[[f64; 3]; 3]> = obj.indices.chunks_exact(3).map(|t| [0, 1, 2].map(|i| obj.positions[t[i] as usize])).collect();
            if mat.name == "glass_m" {
                let placed: Vec<[[f64; 3]; 3]> = wii.iter().map(|v| v.map(place)).collect();
                glass.extend(wii.iter().zip(glass_kinds(&route, &mat.name, &wii, &placed)).filter(|(_, kind)| *kind == GlassKind::Floor).map(|(v, _)| *v));
            }
            faces.extend(wii.into_iter().map(|v| (v, mat.name.as_str())));
        }
    }
    if let Some(c) = ramp_ceiling(&route, &glass) {
        let [a, b, e, f] = [[c.x[0], c.z[0]], [c.x[1], c.z[0]], [c.x[1], c.z[1]], [c.x[0], c.z[1]]].map(|[x, z]| [x, c.y, z]);
        faces.extend([([a, b, e], RAMP_CEILING), ([a, e, f], RAMP_CEILING)]);
    }
    faces
}

/// The least distance between triangles `a` and `b`, 0 where they cross.
fn tri_gap(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> f64 {
    let mut gap = f64::MAX;
    for i in 0..3 {
        let (p, q) = (a[i], a[(i + 1) % 3]);
        let (r, s) = (b[i], b[(i + 1) % 3]);
        if seg_cuts_tri(p, q, b) || seg_cuts_tri(r, s, a) {
            return 0.0;
        }
        gap = gap.min(point_tri_gap(a[i], b)).min(point_tri_gap(b[i], a));
        for j in 0..3 {
            gap = gap.min(seg_gap(p, q, b[j], b[(j + 1) % 3]));
        }
    }
    gap
}

/// Whether segment `p`-`q` passes through triangle `t`.
fn seg_cuts_tri(p: [f64; 3], q: [f64; 3], t: &[[f64; 3]; 3]) -> bool {
    let (e1, e2, d) = (sub3(t[1], t[0]), sub3(t[2], t[0]), sub3(q, p));
    let h = cross3(d, e2);
    let det = dot3(e1, h);
    if det.abs() < 1e-12 {
        return false;
    }
    let w = sub3(p, t[0]);
    let u = dot3(w, h) / det;
    let qv = cross3(w, e1);
    let v = dot3(d, qv) / det;
    let s = dot3(e2, qv) / det;
    u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&s)
}

/// The least distance from point `p` to triangle `t`.
fn point_tri_gap(p: [f64; 3], t: &[[f64; 3]; 3]) -> f64 {
    let edges = (0..3).map(|i| seg_gap(p, p, t[i], t[(i + 1) % 3])).fold(f64::MAX, f64::min);
    let n = cross3(sub3(t[1], t[0]), sub3(t[2], t[0]));
    let nn = dot3(n, n);
    if nn < 1e-12 {
        return edges;
    }
    let h = dot3(sub3(p, t[0]), n) / nn;
    let foot = [0, 1, 2].map(|k| p[k] - n[k] * h);
    let inside = (0..3).all(|i| dot3(cross3(sub3(t[(i + 1) % 3], t[i]), sub3(foot, t[i])), n) >= 0.0);
    if inside { (h * nn.sqrt()).abs() } else { edges }
}

/// The least distance between segments `p1`-`q1` and `p2`-`q2`.
fn seg_gap(p1: [f64; 3], q1: [f64; 3], p2: [f64; 3], q2: [f64; 3]) -> f64 {
    let (d1, d2, r) = (sub3(q1, p1), sub3(q2, p2), sub3(p1, p2));
    let (a, e, f, c, b) = (dot3(d1, d1), dot3(d2, d2), dot3(d2, r), dot3(d1, r), dot3(d1, d2));
    let solo = |num: f64| if a > 1e-12 { (num / a).clamp(0.0, 1.0) } else { 0.0 };
    let den = a * e - b * b;
    let mut s = if den > 1e-12 { ((b * f - c * e) / den).clamp(0.0, 1.0) } else { 0.0 };
    let mut t = if e > 1e-12 { (b * s + f) / e } else { 0.0 };
    if t < 0.0 {
        t = 0.0;
        s = solo(-c);
    } else if t > 1.0 {
        t = 1.0;
        s = solo(b - c);
    }
    let gap = sub3([0, 1, 2].map(|k| p1[k] + d1[k] * s), [0, 1, 2].map(|k| p2[k] + d2[k] * t));
    dot3(gap, gap).sqrt()
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `v` turned by a KMP object's rotation `deg`: about X, then Y, then Z.
fn rotate_xyz(deg: [f64; 3], v: [f64; 3]) -> [f64; 3] {
    let [rx, ry, rz] = deg.map(f64::to_radians);
    let (y1, z1) = (v[1] * rx.cos() - v[2] * rx.sin(), v[1] * rx.sin() + v[2] * rx.cos());
    let (x2, z2) = (v[0] * ry.cos() + z1 * ry.sin(), -v[0] * ry.sin() + z1 * ry.cos());
    [x2 * rz.cos() - y1 * rz.sin(), x2 * rz.sin() + y1 * rz.cos(), z2]
}

/// `v` wound so its normal points up, the way collision floors face.
fn wound_up(v: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    if facing_up(&v) < 0.0 { [v[0], v[2], v[1]] } else { v }
}

/// The tops of the shop awnings in the course model, in Wii units, wound to face up: faces whose
/// three corners sample the awning swatch of `AWNING_TEX`, sloped less than `TOP_FACING` allows.
/// The valances hanging from their front edges stay as they are. Most awnings are a sheet drawn
/// twice back to back, so each of those has two tops a few units apart.
fn awning_tops(model: &brres::Brres) -> Vec<[[f64; 3]; 3]> {
    let mut tops = vec![];
    for m in &model.models {
        for d in &m.draws {
            let (o, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
            if mat.textures.first().map(String::as_str) != Some(AWNING_TEX) || o.uvs.is_empty() {
                continue;
            }
            for t in o.indices.chunks_exact(3) {
                let Some((lo, hi)) = awning_swatch(&[0, 1, 2].map(|k| o.uvs[t[k] as usize])) else { continue };
                // A face that samples one row of the swatch is a flat ledge mapped to its edge.
                if hi[1] - lo[1] < 0.01 {
                    continue;
                }
                if !GREEN_AWNINGS_BOUNCE && lo[0] >= AWNING_GREEN_U - 1e-3 {
                    continue;
                }
                let v = [0, 1, 2].map(|k| o.positions[t[k] as usize]);
                if facing_up(&v).abs() >= TOP_FACING {
                    tops.push(wound_up(v));
                }
            }
        }
    }
    tops
}

/// The corners of the UV box of a face sampling `AWNING_TEX` (UVs `uv`) nearest and farthest
/// from the origin, moved into the texture's first repeat, where that box lies in the awning
/// swatch.
fn awning_swatch(uv: &[[f64; 2]; 3]) -> Option<([f64; 2], [f64; 2])> {
    let lo = uv.iter().fold([f64::MAX; 2], |a, p| [a[0].min(p[0]), a[1].min(p[1])]);
    let hi = uv.iter().fold([f64::MIN; 2], |a, p| [a[0].max(p[0]), a[1].max(p[1])]);
    let base = lo.map(f64::floor);
    let (lo, hi) = ([lo[0] - base[0], lo[1] - base[1]], [hi[0] - base[0], hi[1] - base[1]]);
    let [min, max] = AWNING_UV;
    (0..2).all(|k| lo[k] >= min[k] - 1e-3 && hi[k] <= max[k] + 1e-3).then_some((lo, hi))
}

/// The canopy over each parasol the KMP places, in Wii units, wound to face up: the parasol
/// model's upward faces above half its height, as the parasol stands. The table and benches
/// under it face up too, lower down.
fn parasol_tops(parasol: &brres::Brres, k: &kmp::Kmp) -> Result<Vec<Vec<[[f64; 3]; 3]>>> {
    let canopy = parasol_canopy(&model_faces(parasol_model(parasol)?));
    Ok(parasol_rows(k).map(|r| canopy.iter().map(|v| wound_up(v.map(gobj_at(r)))).collect()).collect())
}

/// The base and pole of each parasol the KMP places, in Wii units: `parasol_solids` walled in
/// by `Prism::tris`.
fn parasol_bases(parasol: &brres::Brres, k: &kmp::Kmp) -> Result<Vec<Vec<CollisionTri>>> {
    let solids = parasol_solids(&model_faces(parasol_model(parasol)?));
    Ok(parasol_rows(k)
        .map(|r| {
            let at = gobj_at(r);
            solids.iter().flat_map(Prism::tris).map(|t| CollisionTri { v: t.v.map(&at), tag: t.tag }).collect()
        })
        .collect())
}

fn parasol_model(parasol: &brres::Brres) -> Result<&brres::Model> {
    Ok(parasol.models.iter().find(|m| m.name == PARASOL_MODEL).ok_or("parasol.brres has no parasol model")?)
}

fn parasol_rows(k: &kmp::Kmp) -> impl Iterator<Item = &kmp::Row> {
    k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == PARASOL_GOBJ)
}

/// Every face a model draws, in its own units.
fn model_faces(m: &brres::Model) -> Vec<[[f64; 3]; 3]> {
    m.draws
        .iter()
        .flat_map(|d| {
            let o = &m.objects[d.obj_id as usize];
            o.indices.chunks_exact(3).map(move |t| [0, 1, 2].map(|i| o.positions[t[i] as usize]))
        })
        .collect()
}

/// Where KMP object `row` puts a point of its model, in Wii units: scaled, turned by
/// `rotate_xyz`, then moved to its position, as `model` draws props.
fn gobj_at(row: &kmp::Row) -> impl Fn([f64; 3]) -> [f64; 3] {
    let (pos, rot, scale) = (kmp::vec3(row, "pos"), kmp::vec3(row, "rot"), kmp::vec3(row, "scale"));
    move |p| {
        let v = rotate_xyz(rot, [0, 1, 2].map(|a| p[a] * scale[a]));
        [0, 1, 2].map(|a| pos[a] + v[a])
    }
}

/// The top of the parasol's canopy: its upward faces above half the model's height. The
/// table and the deck under it face up too, lower down.
fn parasol_canopy(faces: &[[[f64; 3]; 3]]) -> Vec<[[f64; 3]; 3]> {
    let (lo, hi) = faces.iter().flatten().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[1]), hi.max(p[1])));
    faces.iter().copied().filter(|v| v.iter().all(|p| p[1] > (lo + hi) / 2.0) && facing_up(v).abs() >= TOP_FACING).collect()
}

/// A solid that collision walls in: an upright prism over the convex plan `hull` (x, z corners in
/// order round it), from height `y[0]` to `y[1]`.
#[derive(Clone, Debug)]
struct Prism {
    hull: Vec<[f64; 2]>,
    y: [f64; 2],
}

impl Prism {
    /// How far plan point `p` lies outside the hull: above 0 outside, at most 0 inside.
    fn outside(&self, p: [f64; 2]) -> f64 {
        let n = self.hull.len();
        let mid = [0, 1].map(|k| self.hull.iter().map(|q| q[k]).sum::<f64>() / n as f64);
        (0..n)
            .map(|i| {
                let (a, b) = (self.hull[i], self.hull[(i + 1) % n]);
                let side = |q: [f64; 2]| ((b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0])) / (b[0] - a[0]).hypot(b[1] - a[1]);
                // Signed so the hull's middle comes out negative, whichever way round it runs.
                side(p) * -side(mid).signum()
            })
            .fold(f64::MIN, f64::max)
    }

    /// The narrowest the hull is across, between two parallel lines.
    fn width(&self) -> f64 {
        let n = self.hull.len();
        (0..n)
            .map(|i| {
                let (a, b) = (self.hull[i], self.hull[(i + 1) % n]);
                let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-12);
                self.hull.iter().map(|p| ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])).abs() / len).fold(0.0, f64::max)
            })
            .fold(f64::MAX, f64::min)
    }

    /// Unridable walls round the sides, wound to face out, and a lid wound to face up: floor
    /// where it's at least `LANDING_WIDTH` across, wall where it's narrower.
    fn tris(&self) -> Vec<CollisionTri> {
        let n = self.hull.len();
        let at = |p: [f64; 2], y: f64| [p[0], y, p[1]];
        let mid = [0, 1].map(|k| self.hull.iter().map(|p| p[k]).sum::<f64>() / n as f64);
        let mut tris = vec![];
        for i in 0..n {
            let (a, b) = (self.hull[i], self.hull[(i + 1) % n]);
            let (a0, b0, a1, b1) = (at(a, self.y[0]), at(b, self.y[0]), at(a, self.y[1]), at(b, self.y[1]));
            // (a, b up, b) faces out when the hull runs one way round, (a, b, b up) the other.
            let out = (b[0] - a[0]) * (mid[1] - a[1]) - (b[1] - a[1]) * (mid[0] - a[0]) > 0.0;
            let [p, q] = if out { [b1, b0] } else { [b0, b1] };
            tris.push(CollisionTri { v: [a0, p, q], tag: 2 });
            let [p, q] = if out { [a1, b1] } else { [b1, a1] };
            tris.push(CollisionTri { v: [a0, p, q], tag: 2 });
        }
        let lid = if self.width() >= LANDING_WIDTH { 0 } else { 2 };
        for i in 1..n - 1 {
            tris.push(CollisionTri { v: wound_up([at(self.hull[0], self.y[1]), at(self.hull[i], self.y[1]), at(self.hull[i + 1], self.y[1])]), tag: lid });
        }
        tris
    }
}

/// The convex hull of plan points `pts`, in order round it.
fn plan_hull(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut p = pts.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut hull: Vec<[f64; 2]> = vec![];
    for pass in [p.clone(), p.into_iter().rev().collect()] {
        let start = hull.len();
        for q in pass {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], q) >= 0.0 {
                hull.pop();
            }
            hull.push(q);
        }
        hull.pop();
    }
    hull
}

/// The parasol's base and pole as prisms, in its own units: each connected piece of the model
/// outside the canopy, walled in over its convex plan hull from its foot to its top, or to the
/// underside of the canopy for the pole that runs up into it. A piece inside another's prism,
/// such as the planter box's inner wall, adds nothing.
fn parasol_solids(faces: &[[[f64; 3]; 3]]) -> Vec<Prism> {
    let key = |p: [f64; 3]| p.map(|x| (x * 10.0).round() as i64);
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut first: std::collections::HashMap<[i64; 3], usize> = Default::default();
    for (i, v) in faces.iter().enumerate() {
        for p in v {
            let j = *first.entry(key(*p)).or_insert(i);
            let (a, b) = (root(&mut parent, i), root(&mut parent, j));
            parent[a] = b;
        }
    }
    let mut pieces: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..faces.len() {
        pieces.entry(root(&mut parent, i)).or_default().push(i);
    }
    let canopy = parasol_canopy(faces);
    let (canopy_pieces, base_pieces): (Vec<_>, Vec<_>) = pieces.into_values().partition(|ids| ids.iter().any(|&i| canopy.contains(&faces[i])));
    let canopy_foot = canopy_pieces.iter().flatten().flat_map(|&i| faces[i]).map(|p| p[1]).fold(f64::MAX, f64::min);
    let prisms: Vec<Prism> = base_pieces
        .iter()
        .filter_map(|ids| {
            let pts: Vec<[f64; 3]> = ids.iter().flat_map(|&i| faces[i]).collect();
            let foot = pts.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
            let top = pts.iter().map(|p| p[1]).fold(f64::MIN, f64::max).min(canopy_foot);
            let hull = plan_hull(&pts.iter().map(|p| [p[0], p[2]]).collect::<Vec<_>>());
            (top > foot && hull.len() >= 3).then_some(Prism { hull, y: [foot, top] })
        })
        .collect();
    let inside = |a: &Prism, b: &Prism| b.y[0] <= a.y[0] && a.y[1] <= b.y[1] && a.hull.iter().all(|&p| b.outside(p) <= 1e-6);
    // Of two prisms each inside the other, the first stays.
    let covered = |i: usize| prisms.iter().enumerate().any(|(j, b)| j != i && inside(&prisms[i], b) && (j < i || !inside(b, &prisms[i])));
    (0..prisms.len()).filter(|&i| !covered(i)).map(|i| prisms[i].clone()).collect()
}

/// Whether `t` is a Wii item-road face (type 0x09) that an awning top in `tops` draws: the Wii
/// gives some awnings a top a kart can land on, which their trampoline replaces.
fn under_awning(t: &kcl::Triangle, tops: &[[[f64; 3]; 3]]) -> bool {
    if t.flag & 0x1f != 0x09 {
        return false;
    }
    let c = [0, 1, 2].map(|k| (t.v[0][k] + t.v[1][k] + t.v[2][k]) / 3.0);
    tops.iter().any(|v| lies_on(v, c, AWNING_KCL_REACH))
}

/// Whether `p` lies within `reach` of the plane of face `v`, over the face (2% of the way past
/// its edges at most).
fn lies_on(v: &[[f64; 3]; 3], p: [f64; 3], reach: f64) -> bool {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (e1, e2, p) = (sub(v[1], v[0]), sub(v[2], v[0]), sub(p, v[0]));
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let len = dot(n, n).sqrt();
    if len < 1e-12 || (dot(p, n) / len).abs() > reach {
        return false;
    }
    // Where p falls across the face, in barycentric coordinates.
    let (d11, d12, d22, dp1, dp2) = (dot(e1, e1), dot(e1, e2), dot(e2, e2), dot(p, e1), dot(p, e2));
    let den = d11 * d22 - d12 * d12;
    let (b1, b2) = ((d22 * dp1 - d12 * dp2) / den, (d11 * dp2 - d12 * dp1) / den);
    b1 >= -0.02 && b2 >= -0.02 && b1 + b2 <= 1.02
}

/// The upward-facing share of a triangle's normal, from -1 (ceiling) to 1 (floor).
pub(crate) fn facing_up(v: &[[f64; 3]; 3]) -> f64 {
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
pub(crate) fn rescue_floors(tris: &[kcl::Triangle], palms: &[[f64; 3]], route: &[[f64; 3]]) -> std::collections::HashSet<usize> {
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

    let walls: Vec<&kcl::Triangle> = tris.iter().filter(|t| t.flag & 0x1f == 0x0d).collect();
    for patch in &item_road_patches(tris) {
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

/// Item-road floor patches (type 0x09), joined where faces share a corner.
fn item_road_patches(tris: &[kcl::Triangle]) -> Vec<Vec<usize>> {
    let beds: Vec<usize> = (0..tris.len()).filter(|&i| tris[i].flag & 0x1f == 0x09 && facing_up(&tris[i].v) > 0.7).collect();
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
            match corners.get(&corner_key(v)) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, k), root(&mut parent, j));
                    parent[a] = b;
                }
                None => {
                    corners.insert(corner_key(v), k);
                }
            }
        }
    }
    let mut patches: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for k in 0..beds.len() {
        let r = root(&mut parent, k);
        patches.entry(r).or_default().push(beds[k]);
    }
    patches.into_values().collect()
}

fn corner_key(v: [f64; 3]) -> [i64; 3] {
    v.map(|x| (x * 0.5).round() as i64)
}

/// A patch of floor faces' mean width in plan: twice its area over the length of its outline.
fn patch_width(tris: &[kcl::Triangle], patch: &[usize]) -> f64 {
    let mut area = 0.0;
    let mut edges: std::collections::HashMap<([i64; 3], [i64; 3]), (usize, f64)> = Default::default();
    for &i in patch {
        let v = tris[i].v;
        area += ((v[1][0] - v[0][0]) * (v[2][2] - v[0][2]) - (v[2][0] - v[0][0]) * (v[1][2] - v[0][2])).abs() / 2.0;
        for k in 0..3 {
            let (a, b) = (v[k], v[(k + 1) % 3]);
            let (ka, kb) = (corner_key(a), corner_key(b));
            let edge = edges.entry(if ka < kb { (ka, kb) } else { (kb, ka) }).or_insert((0, (a[0] - b[0]).hypot(a[2] - b[2])));
            edge.0 += 1;
        }
    }
    let outline: f64 = edges.values().filter(|e| e.0 == 1).map(|e| e.1).sum();
    2.0 * area / outline.max(1e-9)
}

/// Item-road patches narrower than this on average, in Wii units, are too narrow for a kart to
/// sit on.
const BED_MIN_WIDTH: f64 = 100.0;

/// Floor faces a kart may stop on whatever lies around them, so they are neither rescue ground
/// nor cut off the track:
/// - railing tops: item-road patches narrower than `BED_MIN_WIDTH`, such as the 76-unit rail
///   round the upper floor's well beside the road. A kart that brushes or wall-rides the railing
///   touches its top.
/// - curb tops: faces under the model's `CURB_MATERIAL` tops (`curb_tops`). The Wii gives the
///   brick curb round a planter the item road of the grass inside it.
fn landable_tops(tris: &[kcl::Triangle], curbs: &[[[f64; 3]; 3]]) -> std::collections::HashSet<usize> {
    let mut out: std::collections::HashSet<usize> = item_road_patches(tris).into_iter().filter(|p| patch_width(tris, p) < BED_MIN_WIDTH).flatten().collect();
    let curbs: Vec<kcl::Triangle> = curbs.iter().map(|&v| kcl::Triangle { v, flag: 0 }).collect();
    out.extend((0..tris.len()).filter(|&i| {
        let c = [0, 1, 2].map(|a| (tris[i].v[0][a] + tris[i].v[1][a] + tris[i].v[2][a]) / 3.0);
        facing_up(&tris[i].v) > 0.7 && curbs.iter().any(|t| height_at(t, c[0], c[2]).is_some_and(|y| (y - c[1]).abs() <= CURB_REACH))
    }));
    out
}

/// The Wii material of the brick curbs round the planters and beds.
const CURB_MATERIAL: &str = "line_m";
/// How far a collision face's centre may sit from a curb top in height, in Wii units.
const CURB_REACH: f64 = 20.0;

/// The upward faces of the course model drawn with `CURB_MATERIAL`, in Wii units.
fn curb_tops(model: &brres::Brres) -> Vec<[[f64; 3]; 3]> {
    let mut tops = vec![];
    for m in &model.models {
        for d in &m.draws {
            let (o, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
            if mat.name != CURB_MATERIAL {
                continue;
            }
            tops.extend(o.indices.chunks_exact(3).map(|t| [0, 1, 2].map(|k| o.positions[t[k] as usize])).filter(|v| facing_up(v) > 0.7));
        }
    }
    tops
}

/// The off-track judge of a course without the collision `cut` from it (`with_barriers`).
/// Off-track ground lies past the walls the course keeps, so a knocked-over barrier opens track,
/// not Lakitu ground.
fn kept_walls_track(k: &kmp::Kmp, tris: &[kcl::Triangle], cut: &std::collections::HashSet<usize>) -> offtrack::Track {
    let kept: Vec<kcl::Triangle> = (0..tris.len()).filter(|i| !cut.contains(i)).map(|i| tris[i]).collect();
    offtrack::Track::new(k, &kept)
}

/// The collision that leaves the course with the chevron `barriers`, as indices into `tris`:
/// their own walls and tops, and the invisible walls whose foot stands on those. Without the
/// barrier under it, such a wall would hang over the floor, out of a kart's reach.
fn with_barriers(tris: &[kcl::Triangle], barriers: &[crate::chevron::Barrier]) -> std::collections::HashSet<usize> {
    let mut out: std::collections::HashSet<usize> = (0..tris.len()).filter(|&i| crate::chevron::is_barrier_collision(barriers, tris[i].v)).collect();
    let corners: std::collections::HashSet<[i64; 3]> = out.iter().flat_map(|&i| tris[i].v).map(corner_key).collect();
    let on_top = |t: &kcl::Triangle| {
        let foot = t.v.iter().map(|v| v[1]).fold(f64::MAX, f64::min);
        t.flag & 0x1f == 0x0d && t.v.iter().filter(|v| v[1] < foot + 1.0).all(|&v| corners.contains(&corner_key(v)))
    };
    let walls: Vec<usize> = (0..tris.len()).filter(|i| !out.contains(i) && on_top(&tris[*i])).collect();
    out.extend(walls);
    out
}

/// Headroom over a spiral wall's top, in Wii units (6 m), that a kart riding its rail needs.
const BEAM_HEADROOM: f64 = 500.0;
/// Widest a beam may be across its narrow side, and shortest along its long side, in Wii units
/// (12 m and 24 m).
const BEAM_WIDTH: f64 = 1000.0;
const BEAM_LENGTH: f64 = 2000.0;

/// A solid that bridges a spiral ramp's wall less than `BEAM_HEADROOM` over its top, in Wii
/// units: its plan footprint (x0, z0, x1, z1) and its underside and top.
#[derive(Clone, Copy, Debug)]
struct Beam {
    plan: [f64; 4],
    y: [f64; 2],
}

impl Beam {
    /// A face goes with the beam when it lies inside the footprint and reaches up into the beam:
    /// the beam's own faces, a sign on its side, and a post under it whose open top it hid. Walls
    /// and floors that end below its underside stay.
    fn holds(&self, v: &[[f64; 3]; 3]) -> bool {
        let inside = |p: &[f64; 3]| p[0] > self.plan[0] - 2.0 && p[0] < self.plan[2] + 2.0 && p[2] > self.plan[1] - 2.0 && p[2] < self.plan[3] + 2.0;
        let top = v.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
        v.iter().all(inside) && top > self.y[0] - 1.0 && top < self.y[1] + 2.0
    }
}

/// The top edges of both walls of every spiral ramp and of the tall wall behind the outer one,
/// with a point every 50 units.
fn spiral_wall_tops(course: &brres::Brres, k: &kmp::Kmp) -> Vec<Vec<[f64; 3]>> {
    let dense = |w: Vec<[f64; 3]>| {
        let mut out = vec![];
        for p in w.windows(2) {
            let n = (rails::length(p) / 50.0).ceil().max(1.0) as usize;
            out.extend((0..n).map(|i| [0, 1, 2].map(|a| p[0][a] + i as f64 / n as f64 * (p[1][a] - p[0][a]))));
        }
        out.extend(w.last());
        out
    };
    rails::spirals(&rails::triangles(course), k).into_iter().flat_map(|s| [s.inner, s.outer, s.tall]).filter(|w| !w.is_empty()).map(dense).collect()
}

/// The beams over the spiral ramps' walls. A beam is a piece of one course model object (faces
/// joined by shared corners) at most `BEAM_WIDTH` across and at least `BEAM_LENGTH` long, with a
/// spiral wall's top under it and its underside no more than `BEAM_HEADROOM` above that top.
fn spiral_beams(course: &brres::Brres, k: &kmp::Kmp) -> Vec<Beam> {
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let tops = spiral_wall_tops(course, k);
    let mut beams = vec![];
    for o in course.models.iter().flat_map(|m| &m.objects) {
        let faces: Vec<[[f64; 3]; 3]> = o.indices.chunks_exact(3).map(|t| [0, 1, 2].map(|i| o.positions[t[i] as usize])).collect();
        let mut group: Vec<usize> = (0..faces.len()).collect();
        let mut owner: std::collections::HashMap<[i64; 3], usize> = Default::default();
        for (i, f) in faces.iter().enumerate() {
            for v in f {
                let j = *owner.entry(corner_key(*v)).or_insert(i);
                let (a, b) = (root(&mut group, i), root(&mut group, j));
                group[a] = b;
            }
        }
        let mut pieces: BTreeMap<usize, ([f64; 3], [f64; 3])> = BTreeMap::new();
        for (i, f) in faces.iter().enumerate() {
            let r = root(&mut group, i);
            let (lo, hi) = pieces.entry(r).or_insert(([f64::MAX; 3], [f64::MIN; 3]));
            for v in f {
                for a in 0..3 {
                    lo[a] = lo[a].min(v[a]);
                    hi[a] = hi[a].max(v[a]);
                }
            }
        }
        for (lo, hi) in pieces.into_values() {
            let (w, l) = ((hi[0] - lo[0]).min(hi[2] - lo[2]), (hi[0] - lo[0]).max(hi[2] - lo[2]));
            if w > BEAM_WIDTH || l < BEAM_LENGTH {
                continue;
            }
            let under = tops.iter().flatten().filter(|p| p[0] > lo[0] && p[0] < hi[0] && p[2] > lo[2] && p[2] < hi[2]).map(|p| p[1]).fold(f64::MIN, f64::max);
            if lo[1] > under && lo[1] - under <= BEAM_HEADROOM {
                beams.push(Beam { plan: [lo[0], lo[2], hi[0], hi[2]], y: [lo[1], hi[1]] });
            }
        }
    }
    beams
}

/// Drops the beams over the spiral walls (`spiral_beams`) from the course model, so karts riding
/// the walls' rails pass under nothing. Returns how many triangles went.
fn cut_spiral_beams(course: &mut brres::Brres, k: &kmp::Kmp) -> usize {
    let beams = spiral_beams(course, k);
    let mut n = 0;
    for o in course.models.iter_mut().flat_map(|m| &mut m.objects) {
        let kept: Vec<u32> = o
            .indices
            .chunks_exact(3)
            .filter(|t| !beams.iter().any(|b| b.holds(&[0, 1, 2].map(|i| o.positions[t[i] as usize]))))
            .flatten()
            .copied()
            .collect();
        n += (o.indices.len() - kept.len()) / 3;
        o.indices = kept;
    }
    n
}

/// How far around a rail, in metres, `drawn_skin` looks at drawn faces (`SkinReach::Rails`): 6 m out
/// to either side in plan, where the arcs of `RAIL_JUMPS` come back down to the rail's height
/// and past where a kart sliding off lands; 6 m below it, which the steepest arc has fallen by
/// then; and 2 m above it, for the walls beside it. A face within `SKIN_GAP` of collision has
/// some at every point `SKIN_SAMPLE` apart. A face facing up more than `ROAD_FACING` is ground.
const SKIN_REACH: f64 = 6.0;
const SKIN_BELOW: f64 = 6.0;
const SKIN_ABOVE: f64 = 2.0;
const SKIN_GAP: f64 = 0.3;
/// The spacing, in metres, of the points `drawn_skin` checks over each face.
const SKIN_SAMPLE: f64 = 0.5;
/// An added floor takes Rescue from the highest floor under it, from `SKIN_UNDER` metres
/// below, as deep as the skin by a rail reaches, to `SKIN_ON` above, at its point or `SKIN_NUDGE` to
/// any side.
const SKIN_ON: f64 = 0.6;
const SKIN_UNDER: f64 = SKIN_BELOW;
const SKIN_NUDGE: f64 = 0.3;
const ROAD_FACING: f64 = 0.5;
/// A fence stands `FENCE_GAP` metres out from a rail where a jump off it would land outside the
/// course, from `FENCE_BELOW` below the rail to `FENCE_ABOVE` above it.
const FENCE_GAP: f64 = 1.2;
const FENCE_BELOW: f64 = 2.0;
const FENCE_ABOVE: f64 = 10.0;
/// The jumps tried off each side of a rail, in metres: a rise over the first 2 m out from 1 m above
/// the rail, then a fall of so much for each metre further out. They reach 60 m out.
const RAIL_JUMPS: [(f64, f64); 5] = [(0.0, 0.5), (0.0, 1.0), (0.0, 3.0), (4.0, 1.0), (4.0, 3.0)];

/// Collision triangles filed by plan cell, in world metres.
struct TriGrid {
    cells: std::collections::HashMap<(i64, i64), Vec<usize>>,
}

impl TriGrid {
    const CELL: f64 = 4.0;

    fn cell(x: f64, z: f64) -> (i64, i64) {
        ((x / Self::CELL).floor() as i64, (z / Self::CELL).floor() as i64)
    }

    fn new(tris: &[CollisionTri]) -> Self {
        let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
        for (i, t) in tris.iter().enumerate() {
            let lo = Self::cell(t.v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), t.v.iter().map(|p| p[2]).fold(f64::MAX, f64::min));
            let hi = Self::cell(t.v.iter().map(|p| p[0]).fold(f64::MIN, f64::max), t.v.iter().map(|p| p[2]).fold(f64::MIN, f64::max));
            for cx in lo.0..=hi.0 {
                for cz in lo.1..=hi.1 {
                    cells.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        TriGrid { cells }
    }

    /// The triangles filed in the cells segment `a`-`b` spans.
    fn near(&self, a: [f64; 3], b: [f64; 3]) -> Vec<usize> {
        let (lo, hi) = (Self::cell(a[0].min(b[0]), a[2].min(b[2])), Self::cell(a[0].max(b[0]), a[2].max(b[2])));
        let mut ids: Vec<usize> = (lo.0..=hi.0).flat_map(|cx| (lo.1..=hi.1).map(move |cz| (cx, cz))).flat_map(|c| self.cells.get(&c).into_iter().flatten().copied()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// The rails' segments in world metres, on the surfaces they follow.
fn rail_segments(rails: &[rails::Rail], pose: &rails::Place) -> Vec<([f64; 3], [f64; 3])> {
    rails.iter().flat_map(|r| r.points.windows(2).map(|w| (pose.world(w[0]), pose.world(w[1])))).collect()
}

/// Points along the rails in world metres, at most 2 m apart, each with the unit vector to the
/// rail's left in plan.
fn rail_samples(rails: &[rails::Rail], pose: &rails::Place) -> Vec<([f64; 3], [f64; 3])> {
    let mut out = vec![];
    for (a, b) in rail_segments(rails, pose) {
        let l = (b[0] - a[0]).hypot(b[2] - a[2]);
        if l < 1e-6 {
            continue;
        }
        let left = [-(b[2] - a[2]) / l, 0.0, (b[0] - a[0]) / l];
        let n = (l / 2.0).ceil() as usize;
        out.extend((0..n).map(|i| ([0, 1, 2].map(|k| a[k] + i as f64 / n as f64 * (b[k] - a[k])), left)));
    }
    out
}

/// How far out from a ride path, in metres, `wall_climb` looks for the edge of the ground under
/// it, the drop that makes a wall, how far past that edge it looks for the wall's foot, the most
/// a kart climbs from the foot to the ride path, how wide the floor at the foot must run level to
/// be driven on, and the upward share of a normal that makes a face level ground (45 degrees).
/// Anything steeper is part of the wall, such as a bevelled kerb.
const CLIMB_REACH: f64 = 1.5;
const CLIMB_STEP: f64 = 0.25;
const CLIMB_SPREAD: f64 = 1.5;
const CLIMB_HEIGHT: f64 = 6.5;
/// How far behind the ride path, in metres, `wall_climb` starts across the ground, so a rail
/// standing right over a wall's edge finds the level ground on top.
const CLIMB_BACK: f64 = 0.3;
const CLIMB_FOOT: f64 = 1.0;
const CLIMB_LEVEL: f64 = 0.7;
/// The fewest ride points in a row, 1 m apart, a wall must climb along to get a climb face.
const CLIMB_RUN: usize = 3;

/// The wall beside ride point `p`, on the side `out`, that a kart can drive to the foot of and
/// ride up onto the rail (`rails::rail_tops`): the climb face's plan distance from the ride path,
/// the height where the face meets the lip, and the height of the floor at its foot. Going out
/// from just behind the ride path, the level ground under it ends within `CLIMB_REACH`, and within
/// `CLIMB_SPREAD` past that edge, more than `CLIMB_STEP` lower and no more than `CLIMB_HEIGHT`
/// below the ride path, level road, off-road or boost starts and runs for `CLIMB_FOOT`; and
/// nothing stands beside the ride path over the wall. The face stands where that road starts,
/// over whatever slopes or steps lie between, or a pipe's radius out where that is closer, so the
/// lip has room to turn. Otherwise, why there is no climb. World metres.
///
/// On a `fence`, a railing standing on the floor, the level ground under the ride path may run
/// on beside it as road, more than a hop (`rails::HOP_REACH`) and no more than `CLIMB_HEIGHT`
/// below the ride path. The railing is then the wall: its face stands a pipe's radius out, in
/// front of the bars and posts, from that road up to the lip. Where that ground isn't road, such
/// as a grass bed of pickup ground, the climb starts at the drop to road past it, as for any wall.
fn wall_climb(grid: &TriGrid, tris: &[CollisionTri], p: [f64; 3], out: [f64; 3], fence: bool) -> std::result::Result<(f64, f64, f64), &'static str> {
    let at = |d: f64, y: f64| [p[0] + out[0] * d, y, p[2] + out[2] * d];
    // The highest level ground across the rail at `d` below the ride path, with its tag.
    // Drivable road, off-road and boost ramps (`facing_up > STEEP_FLOOR`) count as ground so a
    // sloped rim like a fountain's outer ramp isn't cut and replaced with a vertical climb wall.
    let floor = |d: f64| {
        let q = at(d, p[1]);
        grid.near(q, q)
            .into_iter()
            .map(|i| &tris[i])
            .filter(|t| !phive_writer::is_rail_top(t.tag) && (facing_up(&t.v) > CLIMB_LEVEL || matches!(t.tag, 0 | 1 | 3) && facing_up(&t.v) > STEEP_FLOOR))
            .filter_map(|t| kcl::floor_at_any(&[kcl::Triangle { v: t.v, flag: 0 }], q[0], q[2]).map(|y| (y, t.tag)))
            .filter(|&(y, _)| y < p[1] - 0.1)
            .max_by(|a, b| a.0.total_cmp(&b.0))
    };
    // Road from `start` out to `CLIMB_FOOT` past it, level with `foot`.
    let road = |start: f64, foot: f64| [0.05, 0.4, 0.7, CLIMB_FOOT].into_iter().all(|s| floor(start + s).is_some_and(|(y, tag)| (y - foot).abs() < 0.15 && matches!(tag, 0 | 1 | 3)));
    // A wall standing beside the ride path over the drop, such as the next storey's.
    let steep = |t: &&CollisionTri| facing_up(&t.v).abs() < STEEP_FLOOR;
    let walled = |start: f64| {
        let (a, b) = (at(0.0, p[1] + 0.5), at(start + CLIMB_FOOT, p[1] + 0.5));
        grid.near(a, b).into_iter().map(|i| &tris[i]).filter(steep).any(|t| seg_cuts_tri(a, b, &t.v))
    };
    let Some((mut top, _)) = floor(-CLIMB_BACK) else { return Err("nothing level under the ride path") };
    let mut d = -CLIMB_BACK;
    loop {
        d += 0.05;
        if d > CLIMB_REACH {
            let (edge, rise) = (rails::PIPE_RADIUS, p[1] - top);
            if !fence || rise <= rails::HOP_REACH {
                return Err("level ground runs on beside the ride path");
            }
            if rise > CLIMB_HEIGHT {
                return Err("the wall's foot lies too far below");
            }
            // The foot stands on the highest of the floor along it, so no seam in it rises in front of the face.
            let foot = [0.05, 0.4, 0.7, CLIMB_FOOT].into_iter().filter_map(|s| floor(edge + s)).map(|f| f.0).fold(top, f64::max);
            if !road(edge, foot) {
                if [0.05, 0.4, 0.7, CLIMB_FOOT].into_iter().any(|s| floor(edge + s).is_some_and(|f| !matches!(f.1, 0 | 1 | 3))) {
                    break;
                }
                return Err("no road along the wall's foot");
            }
            if walled(edge) {
                return Err("a wall stands beside the ride path");
            }
            return Ok((edge, p[1] - edge.min(p[1] - foot - CLIMB_STEP), foot));
        }
        match floor(d) {
            Some((y, _)) if y > top - CLIMB_STEP => top = y,
            _ => break,
        }
    }
    let (start, foot) = loop {
        if let Some((y, _)) = floor(d).filter(|&(y, _)| y < top - CLIMB_STEP) {
            break (d - 0.025, y);
        }
        d += 0.05;
        if d > CLIMB_REACH + CLIMB_SPREAD {
            return Err("no level ground at the wall's foot");
        }
    };
    if p[1] - foot > CLIMB_HEIGHT {
        return Err("the wall's foot lies too far below");
    }
    if !road(start, foot) {
        return Err("no road along the wall's foot");
    }
    if walled(start) {
        return Err("a wall stands beside the ride path");
    }
    let edge = start.max(rails::PIPE_RADIUS);
    let rise = p[1] - foot;
    Ok((edge, p[1] - edge.min(rise - CLIMB_STEP), foot))
}

/// How far out from a half-sunk rim rail's ride path its sloped skirt reaches, and how far below
/// the rim floor its outer edge sinks so no gap opens along the rim.
const RIM_SKIRT_OUT: f64 = 0.95;
const RIM_SKIRT_SINK: f64 = 0.10;

/// Sloped road skirts on both sides of half-sunk rim rails (`Rail::is_rim`), from the edge of the
/// flat rail top (`rails::RIM_TOP_HALF`) down into the rim floor at `RIM_SKIRT_OUT`, so a kart
/// riding perpendicularly up a fountain or planter rim rolls smoothly onto the rail top instead of
/// catching its floating edge.
fn rim_skirts(tris: &[CollisionTri], rails: &[rails::Rail], pose: &rails::Place) -> Vec<CollisionTri> {
    let rims: Vec<&rails::Rail> = rails.iter().filter(|r| r.is_rim()).collect();
    if rims.is_empty() {
        return vec![];
    }
    let lines: Vec<Vec<([f64; 3], [f64; 3])>> = rims.iter().flat_map(|r| rails::ride_lines(std::slice::from_ref(r), pose)).collect();
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for &(p, _) in lines.iter().flatten() {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k] - 3.0);
            hi[k] = hi[k].max(p[k] + 3.0);
        }
    }
    let floors: Vec<CollisionTri> = tris
        .iter()
        .copied()
        .filter(|t| {
            !phive_writer::is_rail_top(t.tag)
                && !matches!(t.tag, 2 | 4 | 5)
                && facing_up(&t.v) > STEEP_FLOOR
                && t.v.iter().any(|v| (0..3).all(|k| v[k] >= lo[k] && v[k] <= hi[k]))
        })
        .collect();
    let grid = TriGrid::new(&floors);
    let mut out = vec![];
    for line in &lines {
        for sign in [-1.0, 1.0] {
            let edge: Vec<([f64; 3], [f64; 3], u16)> = line
                .iter()
                .map(|&(p, right)| {
                    let dir = right.map(|x| x * sign);
                    let top = [p[0] + dir[0] * rails::RIM_TOP_HALF, p[1], p[2] + dir[2] * rails::RIM_TOP_HALF];
                    let q = [p[0] + dir[0] * RIM_SKIRT_OUT, p[1], p[2] + dir[2] * RIM_SKIRT_OUT];
                    let floor = grid
                        .near(q, q)
                        .into_iter()
                        .map(|i| &floors[i])
                        .filter_map(|t| kcl::floor_at_any(&[kcl::Triangle { v: t.v, flag: 0 }], q[0], q[2]).map(|y| (y, t.tag)))
                        .filter(|&(y, _)| y < p[1] - 0.1)
                        .max_by(|a, b| a.0.total_cmp(&b.0));
                    let bot_y = match floor {
                        Some((y, _)) => y.min(p[1] - 0.15) - RIM_SKIRT_SINK,
                        None => p[1] - rails::PIPE_RADIUS - 0.15,
                    };
                    let tag = match floor {
                        Some((_, 6)) => 6,
                        _ => 0,
                    };
                    (top, [q[0], bot_y, q[2]], tag)
                })
                .collect();
            for w in edge.windows(2) {
                let tag = if w[0].2 == 6 || w[1].2 == 6 { 6 } else { 0 };
                for v in [[w[0].0, w[1].0, w[1].1], [w[0].0, w[1].1, w[0].1]] {
                    let n = cross3(sub3(v[1], v[0]), sub3(v[2], v[0]));
                    if dot3(n, n).sqrt() > 1e-7 {
                        out.push(CollisionTri { v: wound_up(v), tag });
                    }
                }
            }
        }
    }
    out
}

/// How far in front of a climb face, in metres, the way up must stay clear: `rails::open_climbs`
/// clears 0.6 m and a little more.
const CLIMB_CORNER: f64 = 0.7;
/// Plan bends of at least this many degrees clear inside climbs near the bend (`clear_inside_corners`).
/// Smooth curves turn much less per 1 m step, while chamfered corners turn 30 to 45 degrees.
const CLIMB_CORNER_TURN: f64 = 15.0;

/// Drops the climbs of ride line `n` of `lines` near any corner, whether where the line meets
/// the one before or after it or at a bend of `CLIMB_CORNER_TURN` degrees or more inside the line
/// (such as a chamfered railing corner), when the climb sits on the inside of the turn. There the
/// two legs' climb faces would cross: none within `CLIMB_CORNER` past the face of the corner,
/// along the bisector, stays.
fn clear_inside_corners(lines: &[Vec<([f64; 3], [f64; 3])>], n: usize, tried: &mut [[std::result::Result<rails::Climb, &'static str>; 2]]) {
    let line = &lines[n];
    if line.len() < 2 {
        return;
    }
    let plan = |a: [f64; 3], b: [f64; 3]| {
        let (x, z) = (b[0] - a[0], b[2] - a[2]);
        let l = x.hypot(z).max(1e-9);
        [x / l, 0.0, z / l]
    };
    let meets = |a: [f64; 3], b: [f64; 3]| (a[0] - b[0]).hypot(a[2] - b[2]) < 0.01 && (a[1] - b[1]).abs() < 0.01;
    let mut corners = vec![];
    // Each corner, with the point next to it along each leg.
    if let Some(prev) = n.checked_sub(1).map(|m| &lines[m]).filter(|l| l.len() >= 2 && meets(l[l.len() - 1].0, line[0].0)) {
        corners.push((line[0].0, line[1].0, prev[prev.len() - 2].0));
    }
    if let Some(next) = lines.get(n + 1).filter(|l| l.len() >= 2 && meets(l[0].0, line[line.len() - 1].0)) {
        corners.push((line[line.len() - 1].0, line[line.len() - 2].0, next[1].0));
    }
    for k in 1..line.len() - 1 {
        let (a, b) = (plan(line[k].0, line[k - 1].0), plan(line[k].0, line[k + 1].0));
        let turn = std::f64::consts::PI - (a[0] * b[0] + a[2] * b[2]).clamp(-1.0, 1.0).acos();
        if turn.to_degrees() >= CLIMB_CORNER_TURN {
            corners.push((line[k].0, line[k - 1].0, line[k + 1].0));
        }
    }
    for (corner, leg_a, leg_b) in corners {
        let (a, b) = (plan(corner, leg_a), plan(corner, leg_b));
        // Half the angle the faces turn through at the corner, and the inward bisector direction.
        let half = (std::f64::consts::PI - (a[0] * b[0] + a[2] * b[2]).clamp(-1.0, 1.0).acos()) / 2.0;
        let bis = [a[0] + b[0], 0.0, a[2] + b[2]];
        for (i, t) in tried.iter_mut().enumerate() {
            for c in t.iter_mut() {
                let Ok(climb) = c else { continue };
                let inside = climb.out[0] * bis[0] + climb.out[2] * bis[2] > 1e-6;
                let near = (line[i].0[0] - corner[0]).hypot(line[i].0[2] - corner[2]) < (climb.edge + CLIMB_CORNER) * half.tan() + 0.05;
                if inside && near {
                    *c = Err("an inside corner");
                }
            }
        }
    }
}

/// The jumps off a rail that leave the course: from each of `rail_samples`, to either side, any of
/// `RAIL_JUMPS` that passes no face steeper than `STEEP_FLOOR` and comes down on the grass
/// around the course, off its rescue ground. Each is the rail point and the way out. A jump that
/// falls into a pit with no floor is left to the Lakitu there.
fn rail_escapes(tris: &[CollisionTri], rails: &[rails::Rail], pose: &rails::Place) -> Vec<([f64; 3], [f64; 3])> {
    let grid = TriGrid::new(tris);
    let ground = pose.world([0.0, GROUND_Y, 0.0])[1];
    let mut out = vec![];
    let samples = rails.iter().flat_map(|r| rail_samples(std::slice::from_ref(r), pose).into_iter().map(move |(p, left)| (p, left, r.ride_lift())));
    for (p, left, lift) in samples {
        // Where a rail runs into the ground, its ride path is under the road and no kart is there.
        let ride = p[1] + lift;
        let buried = grid
            .near(p, p)
            .into_iter()
            .map(|i| tris[i])
            .filter(|t| !crate::phive_writer::is_rail_top(t.tag) && facing_up(&t.v) > 0.5)
            .filter_map(|t| kcl::floor_at_any(&[kcl::Triangle { v: t.v, flag: 0 }], p[0], p[2]))
            .any(|y| y > ride + 0.05 && y < ride + 2.5);
        if buried {
            continue;
        }
        for side in [left, left.map(|v| -v)] {
            let at = |d: f64, h: f64| [p[0] + side[0] * d, p[1] + h, p[2] + side[2] * d];
            let escapes = RAIL_JUMPS.iter().any(|&(rise, slope)| {
                let path = |d: f64| if d < 2.0 { at(d, 1.0 + rise * d / 2.0) } else { at(d, 1.0 + rise - slope * (d - 2.0)) };
                for j in 1..=120 {
                    let (a, b) = (path((j - 1) as f64 * 0.5), path(j as f64 * 0.5));
                    let hits: Vec<CollisionTri> = grid.near(a, b).into_iter().map(|i| tris[i]).filter(|t| seg_cuts_tri(a, b, &t.v)).collect();
                    if hits.iter().any(|t| facing_up(&t.v) <= STEEP_FLOOR) {
                        return false;
                    }
                    if let Some(t) = hits.iter().max_by(|x, y| x.v[0][1].total_cmp(&y.v[0][1])) {
                        return t.tag == 1 && (t.v[0][1] - ground).abs() < 0.5;
                    }
                    if b[1] < ground - 5.0 {
                        return false;
                    }
                }
                false
            });
            if escapes {
                out.push((p, side));
            }
        }
    }
    out
}

/// An unridable wall `FENCE_GAP` out from each of `escapes` (`rail_escapes`), across the way out,
/// as wide as the gap between rail samples.
/// The Wii's boost pads and ramps in `kcl` (`kcl::Surface::Boost`), moved by `place`, which boost
/// the rail tops over or beside them. The escalator belts are boost too (tag 3), to carry karts up
/// and down, but they are no boost pads, and the balustrades over them don't boost.
fn boost_floors(kcl: &[kcl::Triangle], place: impl Fn([f64; 3]) -> [f64; 3]) -> Vec<[[f64; 3]; 3]> {
    kcl.iter().filter(|t| kcl::classify(t.flag) == Some(kcl::Surface::Boost)).map(|t| t.v.map(&place)).collect()
}

fn rail_fences(escapes: &[([f64; 3], [f64; 3])]) -> Vec<CollisionTri> {
    escapes
        .iter()
        .flat_map(|&(p, out)| {
            let along = [out[2] * 1.1, 0.0, -out[0] * 1.1];
            let c = [p[0] + out[0] * FENCE_GAP, p[1], p[2] + out[2] * FENCE_GAP];
            let corner = |s: f64, y: f64| [c[0] + s * along[0], y, c[2] + s * along[2]];
            let (lo, hi) = (p[1] - FENCE_BELOW, p[1] + FENCE_ABOVE);
            let (a, b, cc, d) = (corner(-1.0, lo), corner(1.0, lo), corner(1.0, hi), corner(-1.0, hi));
            [CollisionTri { v: [a, b, cc], tag: 2 }, CollisionTri { v: [a, cc, d], tag: 2 }]
        })
        .collect()
}

/// Where `drawn_skin` looks for drawn faces without collision.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SkinReach {
    /// Within `SKIN_REACH` of a rail in plan, from `SKIN_BELOW` under it to `SKIN_ABOVE` over it.
    Rails,
    /// Anywhere on the course. Around the rails this gives what `Rails` gives.
    Course,
}

/// A drawn face `drawn_skin` gives collision. It holds the collision in world metres, and the
/// face in Wii units with its material.
struct Skin {
    tri: CollisionTri,
    wii: [[f64; 3]; 3],
    material: String,
}

/// Collision for the drawn stage geometry that has none (`is_stage_solid`). Each course model
/// face in `reach` with a point more than `SKIN_GAP` from all collision in `tris` gets some.
/// Points are sampled over each face's whole area, as a large face can pass a kart between
/// corners that touch other collision. A kart then rides or bumps along what it sees. Faces
/// facing up more than `ROAD_FACING` are road. Steeper ones and undersides are walls,
/// unridable where they lean or hang. Faces `skip` names, in Wii units, get none. World metres.
///
/// A point needs no collision where karts drive over it on a floor in `tris`. That is a floor
/// point with such a floor up to `TREAD_DEPTH` under it, an underside point with one up to
/// `KART_HEIGHT` over it, or a wall point with one up to `KART_HEIGHT` over it on one side
/// and, on the other, another such floor or one up to `TREAD_DEPTH` under it. That leaves the
/// steps the Wii draws over a smooth ramp, such as the spiral ramps' segments, the planters'
/// board frames and the lip at the top of each escalator, as the Wii has them. The way
/// along a rail stays open too. A point in the space `rails::open_rail_walls` clears over the
/// ride path, or where `cleared` says another opening has, needs no collision, and what this
/// adds is cut there when the openings are made.
fn drawn_skin(course: &brres::Brres, rails: &[rails::Rail], pose: &rails::Place, tris: &[CollisionTri], reach: SkinReach, skip: impl Fn(&[[f64; 3]; 3]) -> bool, cleared: impl Fn([f64; 3]) -> bool) -> Vec<Skin> {
    // Each segment with the ride path's height over the surface the rail follows.
    let segs: Vec<([f64; 3], [f64; 3], f64)> = rails.iter().flat_map(|r| rail_segments(std::slice::from_ref(r), pose).into_iter().map(move |(a, b)| (a, b, r.ride_lift()))).collect();
    let cell = |x: f64, z: f64| ((x / 8.0).floor() as i64, (z / 8.0).floor() as i64);
    let mut seg_cells: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
    for (i, (a, b, _)) in segs.iter().enumerate() {
        let (lo, hi) = (cell(a[0].min(b[0]) - SKIN_REACH, a[2].min(b[2]) - SKIN_REACH), cell(a[0].max(b[0]) + SKIN_REACH, a[2].max(b[2]) + SKIN_REACH));
        for cx in lo.0..=hi.0 {
            for cz in lo.1..=hi.1 {
                seg_cells.entry((cx, cz)).or_default().push(i);
            }
        }
    }
    // The rail points within `SKIN_REACH` of `p` in plan: plan distance, surface height, ride lift.
    let near_rails = |p: [f64; 3]| -> Vec<(f64, f64, f64)> {
        seg_cells.get(&cell(p[0], p[2])).into_iter().flatten().map(|&i| {
            let (a, b, lift) = segs[i];
            let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
            let s = (((p[0] - a[0]) * dx + (p[2] - a[2]) * dz) / (dx * dx + dz * dz).max(1e-12)).clamp(0.0, 1.0);
            ((a[0] + s * dx - p[0]).hypot(a[2] + s * dz - p[2]), a[1] + s * (b[1] - a[1]), lift)
        }).filter(|&(d, _, _)| d <= SKIN_REACH).collect()
    };
    let grid = TriGrid::new(tris);
    let opened = rails::rails_clear(rails, pose);
    let covered = |p: [f64; 3]| grid.near([p[0] - SKIN_GAP, p[1], p[2] - SKIN_GAP], [p[0] + SKIN_GAP, p[1], p[2] + SKIN_GAP]).into_iter().any(|i| point_tri_gap(p, &tris[i].v) <= SKIN_GAP);
    let floors = drive_floors(tris);
    let floor_grid = TriGrid::new(&floors);
    // Whether a floor in `tris` runs over (x, z), or within `FLOOR_SLACK` of it, from `lo` to
    // `hi` metres over height `y`.
    let floor_by = |x: f64, z: f64, y: f64, lo: f64, hi: f64| {
        [(0.0, 0.0), (FLOOR_SLACK, 0.0), (-FLOOR_SLACK, 0.0), (0.0, FLOOR_SLACK), (0.0, -FLOOR_SLACK)].into_iter().any(|(dx, dz)| {
            let q = [x + dx, y, z + dz];
            floor_grid.near(q, q).into_iter().filter_map(|i| kcl::floor_at_any(&[kcl::Triangle { v: floors[i].v, flag: 0 }], q[0], q[2])).any(|f| f - y > lo && f - y <= hi)
        })
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for m in &course.models {
        for d in &m.draws {
            let (o, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
            for t in o.indices.chunks_exact(3) {
                let wii = [0, 1, 2].map(|i| o.positions[t[i] as usize]);
                let uv = [0, 1, 2].map(|i| o.uvs.get(t[i] as usize).copied().unwrap_or([0.0; 2]));
                if !is_stage_solid(mat, &uv) {
                    continue;
                }
                let v = wii.map(|p| pose.world(p));
                let lo = [0, 2].map(|k| v.iter().map(|p| p[k]).fold(f64::MAX, f64::min) - SKIN_REACH);
                let hi = [0, 2].map(|k| v.iter().map(|p| p[k]).fold(f64::MIN, f64::max) + SKIN_REACH);
                if reach == SkinReach::Rails && !(cell(lo[0], lo[1]).0..=cell(hi[0], hi[1]).0).any(|cx| (cell(lo[0], lo[1]).1..=cell(hi[0], hi[1]).1).any(|cz| seg_cells.contains_key(&(cx, cz)))) {
                    continue;
                }
                let up = facing_up(&v);
                let normal = face_normal(v[0], v[1], v[2]);
                let flat = normal[0].hypot(normal[2]).max(1e-9);
                let side = [normal[0] / flat * 0.5, normal[2] / flat * 0.5];
                let driven_over = |p: [f64; 3]| {
                    if up > ROAD_FACING {
                        floor_by(p[0], p[2], p[1], -TREAD_DEPTH, 0.0)
                    } else if up < -ROAD_FACING {
                        floor_by(p[0], p[2], p[1], 0.0, KART_HEIGHT)
                    } else {
                        let [a, b] = [1.0, -1.0].map(|s| (p[0] + s * side[0], p[2] + s * side[1]));
                        let over = |(x, z): (f64, f64)| floor_by(x, z, p[1], 0.0, KART_HEIGHT);
                        let under = |(x, z): (f64, f64)| floor_by(x, z, p[1], -TREAD_DEPTH, 0.0);
                        over(a) && (over(b) || under(b)) || over(b) && under(a)
                    }
                };
                let edge = (0..3).map(|i| (0..3).map(|k| v[i][k] - v[(i + 1) % 3][k]).map(|x| x * x).sum::<f64>().sqrt()).fold(0.0, f64::max);
                let n = ((edge / SKIN_SAMPLE).ceil() as usize).clamp(1, 60);
                let c = [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
                let mut bare = false;
                'samples: for i in 0..=n {
                    for j in 0..=n - i {
                        let (a, b) = (i as f64 / n as f64, j as f64 / n as f64);
                        let p = [0, 1, 2].map(|k| v[0][k] + a * (v[1][k] - v[0][k]) + b * (v[2][k] - v[0][k]));
                        let p = [0, 1, 2].map(|k| p[k] + 0.05 * (c[k] - p[k]));
                        let rails_by = near_rails(p);
                        if reach == SkinReach::Rails && !rails_by.iter().any(|&(_, y, _)| p[1] >= y - SKIN_BELOW && p[1] <= y + SKIN_ABOVE) {
                            continue;
                        }
                        let over_ride = rails_by.iter().any(|&(d, y, lift)| d < rails::PIPE_RADIUS + 0.1 && p[1] > y + lift - 0.1 && p[1] < y + lift + rails::RAIL_JUMP_RISE);
                        if !over_ride && !opened(p) && !cleared(p) && !covered(p) && !driven_over(p) {
                            bare = true;
                            break 'samples;
                        }
                    }
                }
                if !bare || skip(&wii) {
                    continue;
                }
                if !seen.insert(wii.map(|p| p.map(f64::to_bits))) {
                    continue;
                }
                let tri = if up > ROAD_FACING {
                    CollisionTri { v: wound_up(v), tag: 0 }
                } else {
                    CollisionTri { v, tag: if up < -ROAD_FACING || is_sloped_wall(&v) { 2 } else { 5 } }
                };
                out.push(Skin { tri, wii, material: mat.name.clone() });
            }
        }
    }
    out
}

/// The floors karts drive on among `tris`, the upward faces that aren't walls or poles.
fn drive_floors(tris: &[CollisionTri]) -> Vec<CollisionTri> {
    tris.iter().filter(|t| !matches!(t.tag, 2 | 4 | 5) && facing_up(&t.v) > ROAD_FACING).copied().collect()
}

/// How far over a floor karts drive on a drawn floor can lie and need no collision, and how far
/// under one a drawn wall or underside can, in metres (`drawn_skin`). These are the treads and
/// risers of the steps the Wii draws over a smooth ramp.
const TREAD_DEPTH: f64 = 1.0;
const KART_HEIGHT: f64 = 2.5;

/// How far in plan, in metres, `drawn_skin` reaches for a floor beside a point. The collision
/// file rounds each corner, so a point on a floor's edge can fall just outside it.
const FLOOR_SLACK: f64 = 0.03;

/// The course materials karts pass through. They are the light shafts, the backdrop, fountain
/// water, the crowd in the stands, the Mii posters, `shop2_m`'s cutout signs, menus, shelves
/// and flowers, and the glass, which the Wii leaves without collision in 237 of its 436 faces.
/// Effects (`ef_`) go with them.
const PASS_THROUGH: [&str; 7] = ["spot_m", "keshiki_m", "water_m", "kankyaku_m", "miikanban_m", "shop2_m", "glass_m"];

/// Whether a drawn course face, with Wii UVs `uv`, is solid stage geometry that karts hit or
/// drive on, such as walls, floors, ledges, planters, counters, balustrades, pillars and the
/// railings' bars and panels. Besides `PASS_THROUGH`, the rows of `RAILING_TEX` from the flowers on down
/// (flowers and the distant buildings) and the awning sheets, which bounce karts
/// (`awning_tops`), are not. The chevron barriers, palms and parasols are actors with
/// collision of their own.
fn is_stage_solid(mat: &brres::Material, uv: &[[f64; 2]; 3]) -> bool {
    if PASS_THROUGH.contains(&mat.name.as_str()) || mat.name.starts_with("ef_") {
        return false;
    }
    match mat.textures.first().map(String::as_str) {
        Some(RAILING_TEX) => {
            let base = uv.iter().map(|p| p[1]).fold(f64::MAX, f64::min).floor();
            !uv.iter().all(|p| p[1] - base >= *RAILING_FLOWER_V.start())
        }
        Some(AWNING_TEX) => awning_swatch(uv).is_none(),
        _ => true,
    }
}

/// Collision for the drawn stage geometry in `reach` that has none (`drawn_skin`), with how
/// many faces of each material got it. A new floor off the track, where `track` says, is rescue
/// ground, so it opens no shortcut.
fn stage_skin(course: &brres::Brres, rails: &[rails::Rail], pose: &rails::Place, tris: &[CollisionTri], reach: SkinReach, skip: impl Fn(&[[f64; 3]; 3]) -> bool, cleared: impl Fn([f64; 3]) -> bool, track: Option<&offtrack::Track>) -> (Vec<CollisionTri>, BTreeMap<String, usize>) {
    let skin = drawn_skin(course, rails, pose, tris, reach, skip, cleared);
    let mut by_material: BTreeMap<String, usize> = BTreeMap::new();
    let mut cache = std::collections::HashMap::new();
    let mut out = vec![];
    for s in skin {
        *by_material.entry(s.material).or_default() += 1;
        match track {
            Some(t) if s.tri.tag == 0 => out.extend(t.split(s.wii, &mut cache).into_iter().map(|(v, off)| CollisionTri { v: wound_up(v.map(|p| pose.world(p))), tag: if off { 6 } else { 0 } })),
            _ => out.push(s.tri),
        }
    }
    (out, by_material)
}

/// Whether `stage_skin` leaves a drawn face, in Wii units, without collision. It leaves the
/// chevron barriers' faces, and any that stands in karts' way along `route` (world metres). The Wii draws a few such faces
/// with none, such as the lip over the top of the first escalators and the risers of the
/// parking spiral's steps, and karts drive through them.
fn stage_skip<'a>(barriers: &'a [crate::chevron::Barrier], route: &[[f64; 3]], pose: &'a rails::Place) -> impl Fn(&[[f64; 3]; 3]) -> bool + 'a {
    let chords: Vec<([f64; 3], [f64; 3])> = route.windows(2).filter(|w| (0..3).map(|k| (w[1][k] - w[0][k]).powi(2)).sum::<f64>().sqrt() <= ROUTE_STEP).map(|w| (w[0], w[1])).collect();
    // Whether a kart driving along the route meets face `v`.
    let in_way = move |v: &[[f64; 3]; 3]| {
        let lo = [0, 1, 2].map(|k| v.iter().map(|p| p[k]).fold(f64::MAX, f64::min));
        let hi = [0, 1, 2].map(|k| v.iter().map(|p| p[k]).fold(f64::MIN, f64::max));
        let top = ROUTE_LIFT[ROUTE_LIFT.len() - 1];
        chords.iter().any(|&(a, b)| {
            let near = (0..3).all(|k| a[k].min(b[k]) <= hi[k] && a[k].max(b[k]) + if k == 1 { top } else { 0.0 } >= lo[k]);
            near && ROUTE_LIFT.iter().any(|lift| seg_cuts_tri([a[0], a[1] + lift, a[2]], [b[0], b[1] + lift, b[2]], v))
        })
    };
    move |wii: &[[f64; 3]; 3]| crate::chevron::is_barrier_collision(barriers, *wii) || in_way(&wii.map(|p| pose.world(p)))
}

/// The heights, in metres, over the route `stage_skip` follows it at, and the farthest apart two
/// route points can lie and still be joined there. Past that the route jumps to another branch.
const ROUTE_LIFT: [f64; 3] = [0.5, 1.0, 1.5];
const ROUTE_STEP: f64 = 3.0;

/// The rescue ground the collision ships: `rescue_floors` less the `landable` tops.
fn pickup_floors(tris: &[kcl::Triangle], palms: &[[f64; 3]], route: &[[f64; 3]], landable: &std::collections::HashSet<usize>) -> std::collections::HashSet<usize> {
    let mut out = rescue_floors(tris, palms, route);
    out.retain(|i| !landable.contains(i));
    out
}

/// The floor faces cut along the edge of the track, whose pieces off it are rescue ground: solid
/// floors that aren't `rescue` ground already or `landable`.
fn floors_to_cut(tris: &[kcl::Triangle], rescue: &std::collections::HashSet<usize>, landable: &std::collections::HashSet<usize>) -> Vec<usize> {
    (0..tris.len()).filter(|i| !rescue.contains(i) && !landable.contains(i) && drivable_floor(&tris[*i])).collect()
}

/// How a floor in a rail's clearance fails to carry on from the rail.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Lost {
    /// A kart on it can't drive back onto the race route: a pit beside or under the rail.
    Pit,
    /// It drives back onto the route more than `rails::RAIL_PROGRESS_GAP` round the lap from
    /// every rail beside it, so a kart jumping off the rail onto it would skip part of the lap.
    Astray,
    /// No drive from the race route reaches it: a roof or wall top a kart lands on only by
    /// jumping off the rail.
    Apart,
}

/// The floors among `faces` that touch `clearance` but don't carry on from a rail there, by
/// `reach` round `route`. The route crosses none of them. A floor no drive from the route reaches
/// is apart where `off` calls its centre and every corner off the track, rails or not.
pub(crate) fn lost_floors(
    tris: &[kcl::Triangle],
    faces: impl Iterator<Item = usize>,
    clearance: &rails::Clearance,
    reach: &reach::Reach,
    route: &reach::Route,
    off: impl Fn([f64; 3]) -> bool,
) -> std::collections::HashMap<usize, Lost> {
    faces
        .filter(|&i| reach.is_floor(i) && !reach.crossed(i) && clearance.touches(&tris[i].v))
        .filter_map(|i| match reach.back(i) {
            _ if !reach.reached(i) && off(tri_centre(&tris[i].v)) && tris[i].v.iter().all(|&p| off(p)) => Some((i, Lost::Apart)),
            None => Some((i, Lost::Pit)),
            Some((joins, _)) if !clearance.follows(&tris[i].v, joins, route) => Some((i, Lost::Astray)),
            Some(_) => None,
        })
        .collect()
}

fn tri_centre(v: &[[f64; 3]; 3]) -> [f64; 3] {
    [0, 1, 2].map(|a| (v[0][a] + v[1][a] + v[2][a]) / 3.0)
}

/// The material the course model draws grass in.
const GRASS: &str = "grass_m";

/// The grass the course model draws on floors, in Wii units: `GRASS` faces facing up.
fn course_grass(model: &brres::Brres) -> Vec<[[f64; 3]; 3]> {
    rails::triangles(model).into_iter().filter(|t| t.material == GRASS && facing_up(&t.v) > 0.7).map(|t| t.v).collect()
}

/// Half the width of the strip between the belts of an escalator pair, in local units across it.
const DIVIDER_HALF: f64 = 700.0;

/// How far past an escalator pair's head the grass between its belts runs, in local units along
/// it: to the landing at the top.
const DIVIDER_HEAD: f64 = -5700.0;

/// How far behind a chevron, in Wii units, a floor that leads back to the route by it stays
/// track: 12 m, past where a kart that knocks the chevron over stops.
const CHEVRON_CLEAR: f64 = 1000.0;
/// How far above or below a chevron's foot, in Wii units, the floor behind it counts as level
/// with it: 1.2 m.
const CHEVRON_LEVEL: f64 = 100.0;

/// Whether a point lies over the strip between the belts of an escalator pair (GOBJ 0x0260),
/// from its foot to the end of the grass past its head (`DIVIDER_HEAD`) and up to
/// `rails::tread_y` plus 1,250 units, as escalator rails measure it.
fn divider_zone(k: &kmp::Kmp) -> impl Fn([f64; 3]) -> bool {
    let frames: Vec<rails::Frame> = rails::escalator_rows(k).into_iter().filter(|r| r["id"][0] as u16 == 0x0260).map(rails::Frame::of).collect();
    move |p| {
        frames.iter().any(|f| {
            let l = f.local(p);
            l[0].abs() < DIVIDER_HALF && (DIVIDER_HEAD..900.0).contains(&l[2]) && (rails::tread_y(l[2])..rails::tread_y(l[2]) + 1250.0).contains(&l[1])
        })
    }
}

/// The tops of the dividers between the belts of each escalator pair, as indices into `tris`:
/// floors wholly in `zone` with `grass` drawn over their middle.
fn escalator_dividers(tris: &[kcl::Triangle], grass: &[[[f64; 3]; 3]], zone: &impl Fn([f64; 3]) -> bool) -> std::collections::HashSet<usize> {
    (0..tris.len())
        .filter(|&i| solid_floor(&tris[i]) && tris[i].v.iter().all(|&p| zone(p)))
        .filter(|&i| {
            let c = tri_centre(&tris[i].v);
            grass.iter().any(|g| height_at(&kcl::Triangle { v: *g, flag: 0 }, c[0], c[2]).is_some_and(|y| (y - c[1]).abs() <= 150.0))
        })
        .collect()
}

fn solid_floor(t: &kcl::Triangle) -> bool {
    facing_up(&t.v) > 0.7 && matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost))
}

/// Every KCL face emitted as a drivable floor (Road, OffRoad or Boost), down to `STEEP_FLOOR`.
fn drivable_floor(t: &kcl::Triangle) -> bool {
    facing_up(&t.v) >= STEEP_FLOOR && matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost))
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

    /// After dark a tile glows at `night_glow` of its albedo, and the ceiling's lamp, its
    /// brightest texels, at `LAMP_GLOW`.
    #[test]
    fn night_emission_lights_the_ceiling_lamp() {
        // A 10x10 grey tile with a white 2x2 lamp in one corner.
        let rgba: Vec<u8> = (0..100).flat_map(|i| if i % 10 < 2 && i / 10 < 2 { [255, 255, 255, 255] } else { [100, 100, 100, 255] }).collect();
        let share = LAMP_BANDS[1].3;
        let g = night_glow(share);
        let glow = |c: usize| (100.0 * g[c]).round() as u8;
        let wall = night_emission(&rgba, false, share);
        assert_eq!(&wall[..4], &[(255.0 * g[0]).round() as u8, (255.0 * g[1]).round() as u8, (255.0 * g[2]).round() as u8, 255]);
        assert_eq!(&wall[4 * 55..4 * 56], &[glow(0), glow(1), glow(2), 255]);
        let ceiling = night_emission(&rgba, true, share);
        let lamp = LAMP_GLOW.map(|g| (255.0 * g).round() as u8);
        assert_eq!(&ceiling[..4], &[lamp[0], lamp[1], lamp[2], 255]);
        assert_eq!(&ceiling[4 * 55..4 * 56], &[glow(0), glow(1), glow(2), 255], "the tile around the lamp keeps the wall glow");
    }

    /// Opaque faces inside the mall and the ceiling move onto the night material. Open-air faces,
    /// faces under a roof that face the sky, glass and other donors' copies stay as they were.
    #[test]
    fn glow_at_night_lights_faces_inside_the_mall_and_the_lamps() {
        let opaque = "Mt_Opaque";
        // A roof 5 m up over x and z from -10 to 10 m.
        let light = lighting(&quad(-10.0, 10.0, -10.0, 10.0, 5.0), &[]);
        let floor = [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        // An upright face under the roof's edge, facing out past it.
        let facade = [[9.5, 0.0, 0.0], [9.5, 1.0, 0.0], [9.5, 0.0, 1.0]];
        let part = |donor: &str, a0: String, faces: &[[[f64; 3]; 3]]| Part {
            name: "p".into(),
            material: "m".into(),
            donor_material: donor.into(),
            textures: BTreeMap::from([("_a0".to_string(), a0)]),
            positions: faces.iter().flatten().copied().collect(),
            normals: vec![[0.0, 1.0, 0.0]; 3 * faces.len()],
            uvs: vec![[0.0; 2]; 3 * faces.len()],
            uv1: vec![],
            indices: (0..3 * faces.len() as u32).collect(),
        };
        // A lamp on the roof's underside, right over the floor.
        let lamps = lamps_at(&[[0.3, 4.9, 0.3]]);
        let warm = Some(switch_tex_name("IndoorWarm", "Occ"));
        for (donor, a0, lit, occ) in [
            (opaque, switch_tex_name("sh_kabe1", "AlbWarm"), true, warm.clone()),
            (opaque, switch_tex_name("sh_yuka2", "AlbLit"), true, None),
            (opaque, switch_tex_name(CEILING_TEX, "Alb"), true, warm.clone()),
            (opaque, switch_tex_name(CEILING_TEX, "AlbHalo"), true, Some(switch_tex_name("IndoorHalo", "Occ"))),
            (opaque, switch_tex_name("sh_road", "Alb"), false, None),
            (opaque, switch_tex_name(GLASS_TEX, "AlbWarm"), false, None),
            ("Mt_Cutout", switch_tex_name("sh_fence", "AlbWarm"), false, None),
        ] {
            let out = glow_at_night(part(donor, a0.clone(), &[floor]), opaque, &light, &lamps);
            assert_eq!(out.len(), 1, "{a0}");
            let p = &out[0];
            let wii = a0.trim_start_matches("Stage_CoconutMall_").rsplit_once('_').unwrap().0.to_string();
            assert_eq!(p.textures.get("_occ0"), occ.as_ref(), "{a0}: the share of the sky's light it takes");
            if lit {
                assert_eq!(p.donor_material, NIGHT_MATERIAL, "{a0}");
                assert_eq!(p.textures["_e0"], switch_tex_name(&wii, "Emm"), "{a0}");
            } else {
                assert_eq!(p.donor_material, donor, "{a0}");
                assert!(!p.textures.contains_key("_e0"), "{a0}");
            }
            assert_eq!(p.textures["_a0"], a0, "the albedo stays");
        }

        let a0 = switch_tex_name("sh_kabe3", "AlbWarm");
        let out = glow_at_night(part(opaque, a0.clone(), &[facade]), opaque, &light, &lamps);
        assert_eq!((out.len(), out[0].donor_material.as_str()), (1, opaque), "a facade under its eaves stays dark");
        let out = glow_at_night(part(opaque, a0.clone(), &[floor, facade]), opaque, &light, &lamps);
        let names: Vec<(&str, &str, usize)> = out.iter().map(|p| (p.material.as_str(), p.donor_material.as_str(), p.indices.len() / 3)).collect();
        assert_eq!(names, [("m", NIGHT_MATERIAL, 1), ("m_open", opaque, 1)]);
        assert_eq!(out[1].positions, facade.to_vec());
        assert_eq!(out[1].textures["_a0"], a0, "the facade keeps its albedo by day");
        assert!(!out[1].textures.contains_key("_occ0"), "the facade takes the open sky");

        // Floors 8 m and 13.6 m across the room from the lamp glow less, each band in a part of
        // its own.
        let mid = floor.map(|p| [p[0] + 8.0, p[1], p[2]]);
        let far = floor.map(|p| [p[0] - 9.5, p[1], p[2] - 9.5]);
        let out = glow_at_night(part(opaque, a0.clone(), &[far, floor, mid, facade]), opaque, &light, &lamps);
        let emm = |s: &str| Some(switch_tex_name("sh_kabe3", s));
        let names: Vec<(&str, &str, Option<String>)> = out.iter().map(|p| (p.material.as_str(), p.donor_material.as_str(), p.textures.get("_e0").cloned())).collect();
        assert_eq!(names, [("m", NIGHT_MATERIAL, emm("Emm")), ("m_mid", NIGHT_MATERIAL, emm("EmmMid")), ("m_far", NIGHT_MATERIAL, emm("EmmFar")), ("m_open", opaque, None)]);
        assert_eq!([&out[0], &out[1], &out[2]].map(|p| p.positions.clone()), [floor.to_vec(), mid.to_vec(), far.to_vec()]);
    }

    /// The night glow stays within the shipped range: the wall glow under `NIGHT_GLOW_CAP` of the
    /// albedo's luma and the ceiling lamp under `LAMP_GLOW_CAP`.
    #[test]
    fn night_emission_stays_under_its_caps() {
        let luma = |c: [f32; 3]| 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
        assert!(LAMP_GLOW.iter().all(|&g| g <= LAMP_GLOW_CAP), "{LAMP_GLOW:?}");
        for (_, _, _, share) in LAMP_BANDS {
            assert!(luma(night_glow(share)) <= NIGHT_GLOW_CAP + 1e-6, "{}", luma(night_glow(share)));
            // A white tile with a lamp: the brightest any texel can glow.
            let white = vec![255u8; 4 * 100];
            let wall = night_emission(&white, false, share);
            let ceiling = night_emission(&white, true, share);
            let texel_luma = |p: &[u8]| luma([p[0] as f32, p[1] as f32, p[2] as f32]) / 255.0;
            assert!(wall.chunks_exact(4).all(|p| texel_luma(p) <= NIGHT_GLOW_CAP + 0.5 / 255.0), "{:?}", &wall[..4]);
            assert!(ceiling.iter().enumerate().all(|(i, &v)| i % 4 == 3 || v as f32 <= (LAMP_GLOW_CAP * 255.0).round()), "{:?}", &ceiling[..4]);
        }
    }

    /// The light the lamps spread falls off with distance from the nearest one, band by band, and
    /// keeps the lamps' warm white in every band: no redder or more orange than a warm white
    /// fluorescent tube, nor bluer than a neutral one.
    #[test]
    fn night_glow_falls_off_from_the_lamps_in_warm_white() {
        for w in LAMP_BANDS.windows(2) {
            assert!(w[0].2 < w[1].2 && w[0].3 > w[1].3, "{:?} then {:?}", w[0], w[1]);
        }
        for (_, _, _, share) in LAMP_BANDS {
            let g = night_glow(share);
            let (gr, br) = (g[1] / g[0], g[2] / g[0]);
            assert!((0.85..=0.97).contains(&gr) && (0.70..=0.90).contains(&br), "{g:?}: G/R {gr:.2}, B/R {br:.2}");
        }
        // A lamp 10 m up: the floor under it is 2.5 m off as `reach` counts it, in the near band, a
        // floor 8 m to the side is in the middle band, and one 20 m off in the far band. A face
        // over the lamp, on the floor above, is lit by none.
        let lamps = lamps_at(&[[0.0, 10.0, 0.0]]);
        assert!((lamps.reach([0.0, 0.0, 0.0]) - 2.5).abs() < 1e-9);
        assert_eq!([[0.0, 0.0, 0.0], [8.0, 0.0, 0.0], [0.0, 0.0, 20.0], [0.0, 12.0, 0.0]].map(|p| lamps.band(p)), [0, 1, 2, 2]);
        assert_eq!(lamps_at(&[]).band([0.0; 3]), 2);
    }

    /// The lamp sits in the middle of each ceiling tile, mirrored or not, and only on faces that
    /// face down.
    #[test]
    fn lamps_sit_in_the_middle_of_each_ceiling_tile() {
        let tile = CEILING_TILE * SCALE[0];
        let y = 10.0;
        // Two tiles each way, facing down.
        let corners = [[0.0, 0.0], [2.0 * tile, 0.0], [2.0 * tile, 2.0 * tile], [0.0, 2.0 * tile]];
        let ceiling = |mirror: [bool; 2], up: bool| Part {
            name: "c".into(),
            material: "c".into(),
            donor_material: "Mt_Opaque".into(),
            textures: BTreeMap::from([("_a0".to_string(), switch_tex_name(CEILING_TEX, "AlbWarm"))]),
            positions: corners.iter().map(|&[x, z]| [x, y, z]).collect(),
            normals: vec![[0.0, -1.0, 0.0]; 4],
            uvs: corners.iter().map(|&[x, z]| [0, 1].map(|k| [x, z][k] / tile * if mirror[k] { 0.5 } else { 1.0 })).collect(),
            uv1: vec![],
            indices: if up { vec![0, 2, 1, 0, 3, 2] } else { vec![0, 1, 2, 0, 2, 3] },
        };
        let mut want: Vec<[i64; 3]> = [[0.5, 0.5], [1.5, 0.5], [0.5, 1.5], [1.5, 1.5]].iter().map(|&[x, z]| [x * tile, y, z * tile].map(|c| (c * 100.0).round() as i64)).collect();
        want.sort();
        for mirror in [[false, false], [true, false], [true, true]] {
            let lamps = Lamps::new(&[ceiling(mirror, false)], mirror);
            let mut got: Vec<[i64; 3]> = lamps.cells.values().flatten().map(|p| p.map(|c| (c * 100.0).round() as i64)).collect();
            got.sort();
            assert_eq!(got, want, "mirror {mirror:?}");
            assert!(Lamps::new(&[ceiling(mirror, true)], mirror).cells.is_empty(), "a face looking up has no lamp");
        }
    }

    /// `Lamps` with lamps at `at`.
    fn lamps_at(at: &[[f64; 3]]) -> Lamps {
        let mut cells: std::collections::HashMap<(i64, i64), Vec<[f64; 3]>> = Default::default();
        for &p in at {
            cells.entry(Lamps::cell(p)).or_default().push(p);
        }
        Lamps { cells }
    }

    /// The built course lights up after dark: every opaque face under a roof and every ceiling
    /// face copies the night material, whose emission the game switches on at dusk, while the
    /// open air stays dark. The night material differs from the walls' only in its emission. Each
    /// glowing face takes the emission of its band by distance from the nearest ceiling lamp.
    #[test]
    fn indoor_faces_glow_at_night() {
        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let walls = Donor::load(&donor_file(&romfs, "CmnObj_SignBoardWarioStadium000")).unwrap();
        let night = Donor::load(&donor_file(&romfs, NIGHT_DONOR)).unwrap();
        let wall = "Mt_CmnTex_Stage_WarioStadium_A_WallContainerParts";
        let differ: Vec<&str> = ["drive_enable_texture3", "drive_enable_emission", "drive_enable_emission_switch", "drive_surface_type", "drive_emission_scale"].into();
        let raw = mkwtrack::io::read_file(&donor_file(&romfs, NIGHT_DONOR)).unwrap();
        let u64_ = |o: usize| u64::from_le_bytes(raw[o..o + 8].try_into().unwrap()) as usize;
        let assign = u64_(u64_(0x28) + 0x48);
        let dict = u64_(assign + 0x40);
        let count = u32::from_le_bytes(raw[dict + 4..dict + 8].try_into().unwrap()) as usize;
        let options: Vec<String> = (1..=count)
            .map(|i| {
                let o = u64_(dict + 8 + 16 * i + 8);
                String::from_utf8_lossy(&raw[o + 2..o + 2 + u16::from_le_bytes([raw[o], raw[o + 1]]) as usize]).into_owned()
            })
            .collect();
        assert_eq!(options.len(), 285);
        for o in &options {
            let same = walls.option(wall, o) == night.option(NIGHT_MATERIAL, o);
            assert_eq!(same, !differ.contains(&o.as_str()), "{o}: walls {:?}, night {:?}", walls.option(wall, o), night.option(NIGHT_MATERIAL, o));
        }
        assert_eq!(night.option(NIGHT_MATERIAL, "drive_enable_emission_switch").as_deref(), Some("1"));

        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-night-glow");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--escalator".into(),
            path(&dir.join("escalator.brres")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let raw = fs::read(&out).unwrap();
        let built = Donor::new(raw.clone()).unwrap();
        let shapes = mkwtrack::bfres::load_model(&raw).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();
        // The course's light, placed as `model` places it without an anchor: the KMP start at
        // the origin.
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let origin = k.start().unwrap();
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - origin[i]) * SCALE[i]);
        let mut course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        cut_spiral_beams(&mut course, &k);
        let light = Lighting::new(&course, &place);
        let faces = |m: &str| -> Vec<[[f64; 3]; 3]> {
            shapes.parts.iter().filter(|p| p.material == m).flat_map(|p| p.indices.chunks_exact(3).map(|t| [0, 1, 2].map(|i| p.positions[t[i] as usize].map(f64::from)))).collect()
        };
        let glass = switch_tex_name(GLASS_TEX, "");
        // The lamps as the built ceiling places them.
        let ceiling_alb = switch_tex_name(CEILING_TEX, "Alb");
        let ceilings: Vec<Part> = shapes
            .parts
            .iter()
            .filter(|s| built.textures(&s.material).iter().any(|t| t.starts_with(&ceiling_alb)))
            .map(|s| Part {
                name: s.material.clone(),
                material: s.material.clone(),
                donor_material: String::new(),
                textures: BTreeMap::from([("_a0".to_string(), ceiling_alb.clone())]),
                positions: s.positions.iter().map(|p| p.map(f64::from)).collect(),
                normals: vec![],
                uvs: s.uvs.iter().map(|t| t.map(f64::from)).collect(),
                uv1: vec![],
                indices: s.indices.clone(),
            })
            .collect();
        let lamps = Lamps::new(&ceilings, brres::mirror_axes(&course.models).get(CEILING_TEX).copied().unwrap_or([false; 2]));
        let count = lamps.cells.values().map(Vec::len).sum::<usize>();
        let mut banded = [0usize; LAMP_BANDS.len()];
        let (mut lit, mut dark) = (0, 0);
        for m in built.materials.keys() {
            let tex = built.textures(m);
            let glows = built.option(m, "drive_enable_emission_switch").as_deref() == Some("1");
            let emm = tex.iter().find(|t| t.contains("_Emm") && !t.contains("Black"));
            assert_eq!(glows, emm.is_some(), "{m}: {tex:?}");
            if let Some(emm) = emm {
                // Every glowing face is in the band its distance from the nearest lamp puts it in,
                // but within 5 cm of a band's edge, where the model's 32-bit positions and UVs can
                // tip it over.
                let b = LAMP_BANDS.iter().position(|b| emm.ends_with(&format!("_{}", b.1))).unwrap_or_else(|| panic!("{m}: {emm}"));
                for v in faces(m) {
                    let c = [0, 1, 2].map(|i| (v[0][i] + v[1][i] + v[2][i]) / 3.0);
                    let d = lamps.reach(c);
                    let edge = LAMP_BANDS.iter().any(|band| (d - band.2).abs() < 0.05);
                    assert!(lamps.band(c) == b || edge, "{m} at {c:.1?}, {d:.2} m from a lamp, glows as band {b}");
                    banded[b] += 1;
                }
            }
            let roofed = tex.iter().any(|t| ["_AlbWarm", "_AlbHalo", "_AlbLit"].iter().any(|s| t.ends_with(s)));
            let cutout = tex.iter().any(|t| t.ends_with("_Msk"));
            let is_glass = tex.iter().any(|t| t.starts_with(&glass));
            let ceiling = m.starts_with("ceiling_m") || m.starts_with(RAMP_CEILING);
            let inside: Vec<bool> = faces(m).into_iter().map(|v| is_inside(&light, v)).collect();
            if glows {
                // No glowing face lies outside the mall, and each one draws with the walls,
                // before the glass.
                assert!(inside.iter().all(|&i| i), "{m} glows outside the mall at {} of {} faces", inside.iter().filter(|&&i| !i).count(), inside.len());
                assert!(!is_glass, "{m} is glass and glows: {tex:?}");
                assert_eq!(built.render_info(m, NIGHT_PASS.0).as_deref(), Some(NIGHT_PASS.1), "{m}");
                lit += 1;
            } else {
                // A face that would light up and stays dark faces the open air.
                if (ceiling || (roofed && !cutout && !m.starts_with("spot_m"))) && !is_glass {
                    assert!(!inside.contains(&true), "{m} stays dark at night inside the mall: {tex:?}");
                }
                dark += 1;
            }
        }
        assert!(lit >= 50 && dark >= 20, "{lit} materials glow at night, {dark} stay dark");
        println!("{count} ceiling lamps; glowing faces by band: {banded:?}");
        assert!(count >= 20 && banded.iter().all(|&n| n >= 100), "{count} lamps, faces by band {banded:?}");
        assert_eq!(walls.render_info(wall, NIGHT_PASS.0).as_deref(), Some(NIGHT_PASS.1), "the walls draw in the pass the night copies take");
        assert_eq!(night.render_info(NIGHT_MATERIAL, NIGHT_PASS.0).as_deref(), Some("2"), "the buoy draws after the glass");

        // The start gate's front wall, which faces the grid under the gate's own top at z -2 m
        // (82 m wide, 33 m tall), and the lamp posts down the start straight stay dark at sunset.
        let mut facade = 0;
        for m in built.materials.keys() {
            let glows = built.textures(m).iter().any(|t| t.contains("_Emm") && !t.contains("Black"));
            for v in faces(m) {
                let c = [0, 1, 2].map(|i| (v[0][i] + v[1][i] + v[2][i]) / 3.0);
                let n = face_normal(v[0], v[1], v[2]);
                if (c[2] + 2.0).abs() < 0.5 && n[2] > 0.9 && c[0].abs() < 45.0 && (0.0..34.0).contains(&c[1]) && light.is_roofed(c) {
                    assert!(!glows, "{m} glows on the start gate's front at {c:.1?}");
                    facade += 1;
                }
            }
        }
        assert!(facade >= 6, "only {facade} faces of the start gate's front wall found");
    }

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

    /// The escalators are out of service: their steps stand still in the Wii step texture, and no
    /// material in the course model copies a donor whose UV0 a ShapeUVAnim would scroll.
    #[test]
    fn escalators_stand_still_in_the_wii_step_texture() {
        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-escalators");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--escalator".into(),
            path(&dir.join("escalator.brres")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let d = fs::read(&out).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();
        let built = Donor::new(d.clone()).unwrap();

        let steps: Vec<&String> = built.materials.keys().filter(|m| m.starts_with("esc_")).collect();
        assert!(!steps.is_empty(), "no escalator materials");
        for m in steps {
            assert!(!m.ends_with("_tread"), "{m} is a tread of its own");
            assert!(built.textures(m).contains(&switch_tex_name(ESCALATOR_TEX, "AlbWarm")), "{m}: {:?}", built.textures(m));
        }
        let u64_ = |o: usize| u64::from_le_bytes(d[o..o + 8].try_into().unwrap()) as usize;
        let s = |o: usize| String::from_utf8_lossy(&d[o + 2..o + 2 + u16::from_le_bytes([d[o], d[o + 1]]) as usize]).into_owned();
        for (name, &m) in &built.materials {
            let info = u64_(m + 0x10);
            let dict = u64_(u64_(info) + 0x40);
            let count = u32::from_le_bytes(d[dict + 4..dict + 8].try_into().unwrap()) as usize;
            let bools = d[info + 0x46] as usize;
            let k = (0..count).find(|&k| s(u64_(dict + 8 + 16 * (k + 1) + 8)) == "drive_texcoord0_srt").unwrap();
            assert_eq!(s(u64_(u64_(info + 0x30) + 8 * (k - bools))), "-1", "{name} scrolls its UVs");
        }
    }

    /// The built model keeps the ramp's floor glass part as it was, gives the shop windows a part
    /// of their own, and leaves the skylights in Mt_Sun. Every glass part keeps its translucent
    /// material and the faces it had in ExpFix65, before the night glow, and none of them glows.
    #[test]
    fn glass_parts_keep_their_donors_and_textures() {
        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-glass-parts");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let raw = fs::read(&out).unwrap();
        let built = Donor::new(raw.clone()).unwrap();
        let shapes = mkwtrack::bfres::load_model(&raw).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();
        for (m, faces) in [("glass_m_24_window", 250), ("glass_m_24_floor", 10), ("glass_m_24_clear", 152), ("keshiki_m_9_clear", 40)] {
            let built_faces: usize = shapes.parts.iter().filter(|p| p.material == m).map(|p| p.indices.len() / 3).sum();
            assert_eq!(built_faces, faces, "{m}");
            assert_eq!(built.render_info(m, "gsys_render_state_mode").as_deref(), Some("translucent"), "{m}");
            assert_eq!(built.option(m, "drive_enable_emission_switch").as_deref(), Some("0"), "{m} glows at night");
        }
        let glass = switch_tex_name(GLASS_TEX, "");
        for m in built.materials.keys().filter(|m| built.textures(m).iter().any(|t| t.starts_with(&glass))) {
            assert_ne!(built.option(m, "drive_enable_emission_switch").as_deref(), Some("1"), "{m} is glass and glows at night");
        }
        for (m, tex) in [("glass_m_24_floor", "Floor"), ("glass_m_24_window", "Window")] {
            assert!(built.materials.contains_key(m), "no {m}: {:?}", built.materials.keys().filter(|k| k.starts_with("glass")).collect::<Vec<_>>());
            assert!(built.textures(m).contains(&switch_tex_name(GLASS_TEX, tex)), "{m}: {:?}", built.textures(m));
            assert_eq!(built.render_info(m, "gsys_render_state_mode").as_deref(), Some("translucent"), "{m}");
            assert_eq!(built.option(m, "drive_enable_render_far").as_deref(), Some("0"), "{m}");
        }
        assert!(built.textures("glass_m_24_clear").contains(&switch_tex_name(GLASS_TEX, "Xlu")));
        assert_eq!(built.option("glass_m_24_clear", "drive_enable_render_far").as_deref(), Some("1"));
    }

    /// The built model's triangles of `material*` parts with their centre within
    /// `FOUNTAIN_WATER_REACH` of each fountain, across XZ.
    fn fountain_triangles(model: &mkwtrack::model::Model, fountains: &[[f64; 3]], material: &str) -> Vec<usize> {
        fountains
            .iter()
            .map(|f| {
                model
                    .parts
                    .iter()
                    .filter(|p| p.material.starts_with(material))
                    .flat_map(|p| p.indices.chunks_exact(3).map(|t| [0, 1, 2].map(|i| p.positions[t[i] as usize])))
                    .filter(|v| {
                        let c = [0, 2].map(|k| v.iter().map(|q| q[k] as f64).sum::<f64>() / 3.0);
                        (c[0] - f[0]).hypot(c[1] - f[2]) <= FOUNTAIN_WATER_REACH * SCALE[0]
                    })
                    .count()
            })
            .collect()
    }

    /// Peach Beach's spray stands in for the second fountain's still water, and the first fountain
    /// and both pools keep theirs.
    #[test]
    fn second_fountain_drops_its_still_water() {
        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-fountain-water");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let built = mkwtrack::bfres::load_model(&fs::read(&out).unwrap()).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let start = k.start().unwrap();
        // The fountains as `model` places them without an anchor: metres from the KMP start.
        let fountains: Vec<[f64; 3]> = k.rows("GOBJ").iter().filter(|r| r["id"][0] == 11.0).map(|r| kmp::vec3(r, "pos")).map(|p| [0, 1, 2].map(|i| (p[i] - start[i]) * SCALE[i])).collect();
        assert_eq!(fountains.len(), 2);
        let water = fountain_triangles(&built, &fountains, "water_m");
        let pools = fountain_triangles(&built, &fountains, "ef_sea");
        // Each fountain's still water is 160 double-sided faces, which draw as 320 triangles.
        assert_eq!(water, [320, 0], "still water triangles at each fountain");
        assert_eq!(pools, [2, 2], "pool triangles at each fountain");
    }

    /// Flower cutouts along the spiral ramp rails leave the course model, while flowers elsewhere
    /// on the course and non-flower `shop2_m` faces stay.
    #[test]
    fn spiral_rail_flowers_leave_course_while_other_flowers_stay() {
        let rail = vec![vec![[0.0, 1000.0, 0.0], [1000.0, 1000.0, 0.0]]];
        let petal_uv = [[460.0 / 512.0, 660.0 / 1024.0], [500.0 / 512.0, 660.0 / 1024.0], [480.0 / 512.0, 710.0 / 1024.0]];
        let leaf_uv = [[450.0 / 512.0, 900.0 / 1024.0], [505.0 / 512.0, 900.0 / 1024.0], [480.0 / 512.0, 1025.0 / 1024.0]];
        let sign_uv = [[100.0 / 512.0, 700.0 / 1024.0], [200.0 / 512.0, 700.0 / 1024.0], [150.0 / 512.0, 750.0 / 1024.0]];
        let on_rail = [[480.0, 1040.0, 20.0], [520.0, 1040.0, 20.0], [500.0, 1120.0, 20.0]];
        let far_off = [[480.0, 1040.0, 1000.0], [520.0, 1040.0, 1000.0], [500.0, 1120.0, 1000.0]];
        assert!(is_spiral_rail_flower(&rail, on_rail, petal_uv));
        assert!(is_spiral_rail_flower(&rail, on_rail, leaf_uv));
        assert!(!is_spiral_rail_flower(&rail, on_rail, sign_uv));
        assert!(!is_spiral_rail_flower(&rail, far_off, petal_uv));
        assert!(!is_spiral_rail_flower(&[], on_rail, petal_uv));

        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let spiral_rails = spiral_wall_rails(&course, &k, &dir.join("course.kcl"));
        assert_eq!(spiral_rails.len(), 3, "an inner rail on each spiral ramp and the outdoor one's edge rail");

        let (mut src_flowers, mut dropped, mut src_other) = (0usize, 0usize, 0usize);
        for m in &course.models {
            for d in &m.draws {
                let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                if !mat.textures.iter().any(|t| t == FLOWER_CUTOUT_TEX) {
                    continue;
                }
                for t in obj.indices.chunks_exact(3) {
                    let v = [0, 1, 2].map(|i| obj.positions[t[i] as usize]);
                    let uv = [0, 1, 2].map(|i| obj.uvs[t[i] as usize]);
                    if is_shop2_flower_uv(uv) {
                        src_flowers += 1;
                        if is_spiral_rail_flower(&spiral_rails, v, uv) {
                            dropped += 1;
                        }
                    } else {
                        assert!(!is_spiral_rail_flower(&spiral_rails, v, uv), "non-flower shop2_m face dropped");
                        src_other += 1;
                    }
                }
            }
        }
        assert!(dropped > 0, "expected flower cutouts on the spiral rails");
        assert!(src_flowers > dropped, "expected flower cutouts outside the spirals to stay");
        // Liam asked for no flowers along either spiral's run on to the road: the snake round the
        // outdoor planter and the mall spiral's run at the top.
        for s in rails::spirals(&rails::triangles(&course), &k) {
            let rail = spiral_rails.iter().find(|r| r.contains(&s.inner[s.inner.len() / 2])).expect("a spiral's inner rail");
            let first = rail.iter().zip(&s.inner).take_while(|(a, b)| a == b).count();
            let last = rail.iter().rev().zip(s.inner.iter().rev()).take_while(|(a, b)| a == b).count();
            let run = if first > 1 { rail[first - 1..].to_vec() } else { rail[..=rail.len() - last].to_vec() };
            assert!(run.len() > 1, "a spiral's inner rail doesn't run on to the road");
            let by_run = course.models.iter().flat_map(|m| m.draws.iter().map(move |d| (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize])))
                .filter(|(_, mat)| mat.textures.iter().any(|t| t == FLOWER_CUTOUT_TEX))
                .flat_map(|(obj, _)| obj.indices.chunks_exact(3).map(|t| ([0, 1, 2].map(|i| obj.positions[t[i] as usize]), [0, 1, 2].map(|i| obj.uvs[t[i] as usize]))).collect::<Vec<_>>())
                .filter(|(v, uv)| is_shop2_flower_uv(*uv) && tri_rail_distance(*v, std::slice::from_ref(&run)) <= SPIRAL_FLOWER_CLEARANCE)
                .collect::<Vec<_>>();
            println!("{} flower faces by a spiral rail's run on to the road", by_run.len());
            assert!(by_run.iter().all(|(v, uv)| is_spiral_rail_flower(&spiral_rails, *v, *uv)), "a flower stays by a spiral rail's run on to the road");
        }

        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-spiral-flowers");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let built = mkwtrack::bfres::load_model(&fs::read(&out).unwrap()).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();

        let start = k.start().unwrap();
        let to_wii = |p: [f32; 3]| [0, 1, 2].map(|i| p[i] as f64 / SCALE[i] + start[i]);
        let (mut kept_flowers, mut kept_other) = (0usize, 0usize);
        for part in built.parts.iter().filter(|p| p.material.starts_with("shop2_m")) {
            for t in part.indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|i| to_wii(part.positions[t[i] as usize]));
                let uv = [0, 1, 2].map(|i| part.uvs[t[i] as usize].map(f64::from));
                if is_shop2_flower_uv(uv) {
                    let dist = tri_rail_distance(v, &spiral_rails);
                    assert!(dist > SPIRAL_FLOWER_CLEARANCE, "flower triangle still {dist:.2} m from a spiral rail");
                    kept_flowers += 1;
                } else {
                    kept_other += 1;
                }
            }
        }
        // `shop2_m` is double-sided, so each kept Wii face draws as two triangles.
        assert_eq!(kept_flowers, 2 * (src_flowers - dropped));
        assert_eq!(kept_other, 2 * src_other);
    }

    /// The planter flowers growing through the high path's railing leave the course model on both
    /// sides of the path, while flowers away from railings and the railings themselves stay.
    #[test]
    fn railing_flowers_leave_course_while_other_flowers_stay() {
        let railing = vec![vec![[0.0, 1000.0, 0.0], [1000.0, 1000.0, 0.0]]];
        let petal_uv = [[200.0 / 256.0, 309.0 / 512.0], [254.0 / 256.0, 373.0 / 512.0], [254.0 / 256.0, 309.0 / 512.0]];
        let leaf_uv = [[158.0 / 256.0, 425.0 / 512.0], [196.0 / 256.0, 405.0 / 512.0], [196.0 / 256.0, 425.0 / 512.0]];
        let bar_uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 120.0 / 512.0]];
        let wall_uv = [[0.0, 200.0 / 512.0], [1.0, 200.0 / 512.0], [1.0, 300.0 / 512.0]];
        let through = [[480.0, 940.0, 60.0], [520.0, 940.0, 60.0], [500.0, 1060.0, 60.0]];
        let far_off = [[480.0, 940.0, 1200.0], [520.0, 940.0, 1200.0], [500.0, 1060.0, 1200.0]];
        assert!(is_railing_flower(&railing, through, petal_uv));
        assert!(is_railing_flower(&railing, through, leaf_uv));
        assert!(!is_railing_flower(&railing, through, bar_uv));
        assert!(!is_railing_flower(&railing, through, wall_uv));
        assert!(!is_railing_flower(&railing, far_off, petal_uv));
        assert!(!is_railing_flower(&[], through, petal_uv));

        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let railings: Vec<Vec<[f64; 3]>> = rails::handrails(&rails::triangles(&course)).into_iter().map(|r| r.points).collect();
        assert!(!railings.is_empty(), "the course has railings");

        // Every flower face that goes, by the railing nearest it.
        let mut dropped: BTreeMap<usize, Vec<[f64; 3]>> = BTreeMap::new();
        let (mut src_flowers, mut src_other) = (0usize, 0usize);
        let th = course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
        for m in &course.models {
            for d in &m.draws {
                let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                if !mat.textures.iter().any(|t| t == RAILING_FLOWER_TEX) {
                    continue;
                }
                for t in obj.indices.chunks_exact(3) {
                    let v = [0, 1, 2].map(|i| obj.positions[t[i] as usize]);
                    let uv = [0, 1, 2].map(|i| obj.uvs[t[i] as usize]);
                    if !is_fence_flower_uv(uv) {
                        assert!(!is_railing_flower(&railings, v, uv), "non-flower fence_m face dropped");
                        // Railing bars become the 3D railing parts, which this test doesn't count.
                        if normalize_railing_rows(uv.map(|[_, v]| v * th), th).is_none() {
                            src_other += 1;
                        }
                        continue;
                    }
                    src_flowers += 1;
                    if is_railing_flower(&railings, v, uv) {
                        let nearest = (0..railings.len()).min_by(|&a, &b| tri_rail_distance(v, &railings[a..=a]).total_cmp(&tri_rail_distance(v, &railings[b..=b]))).unwrap();
                        dropped.entry(nearest).or_default().push([0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0));
                    }
                }
            }
        }
        let dropped_count: usize = dropped.values().map(Vec::len).sum();
        assert!(dropped_count > 0, "expected flowers growing through a railing");
        assert!(src_flowers > dropped_count, "expected flowers away from railings to stay");
        // The high path's railing loops round its skylight: flowers go from both long sides.
        for (&r, centres) in &dropped {
            let (lo, hi) = railings[r].iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[0]), hi.max(p[0])));
            let mid = (lo + hi) / 2.0;
            assert!(centres.iter().any(|c| c[0] < mid) && centres.iter().any(|c| c[0] > mid), "railing {r} lost flowers on one side only");
        }

        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-railing-flowers");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let built = mkwtrack::bfres::load_model(&fs::read(&out).unwrap()).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();

        let start = k.start().unwrap();
        let to_wii = |p: [f32; 3]| [0, 1, 2].map(|i| p[i] as f64 / SCALE[i] + start[i]);
        let (mut kept_flowers, mut kept_other) = (0usize, 0usize);
        for part in built.parts.iter().filter(|p| p.material.starts_with("fence_m") && !p.material.contains("railing3d")) {
            for t in part.indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|i| to_wii(part.positions[t[i] as usize]));
                let uv = [0, 1, 2].map(|i| part.uvs[t[i] as usize].map(f64::from));
                if is_fence_flower_uv(uv) {
                    let dist = tri_rail_distance(v, &railings);
                    assert!(dist > RAILING_FLOWER_REACH, "flower triangle still {dist:.2} m from a railing");
                    kept_flowers += 1;
                } else {
                    kept_other += 1;
                }
            }
        }
        // `fence_m` is double-sided, so each kept Wii face draws as two triangles.
        assert_eq!(kept_flowers, 2 * (src_flowers - dropped_count));
        assert_eq!(kept_other, 2 * src_other);
    }

    /// Pairs of triangles across the built model's glass parts (`glass_parts`) that lie within 2 cm
    /// of one plane and overlap: (part, triangle, part, triangle, whether they face the same way).
    /// A copy of a face, or a face left in two parts, is such a pair.
    fn coplanar_glass(model: &mkwtrack::model::Model, glass_parts: &[String]) -> Vec<(String, [[f32; 3]; 3], String, [[f32; 3]; 3], bool)> {
        let tris: Vec<(&str, [[f64; 3]; 3])> = model
            .parts
            .iter()
            .filter(|p| glass_parts.contains(&p.material))
            .flat_map(|p| p.indices.chunks_exact(3).map(move |t| (p.material.as_str(), [0, 1, 2].map(|i| p.positions[t[i] as usize].map(|x| x as f64)))))
            .collect();
        let inside = |v: &[[f64; 3]; 3], p: [f64; 3], drop: usize| {
            let ax: Vec<usize> = (0..3).filter(|&k| k != drop).collect();
            let q = v.map(|c| [c[ax[0]], c[ax[1]]]);
            let p = [p[ax[0]], p[ax[1]]];
            let cross = |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
            let s = [cross(q[0], q[1]), cross(q[1], q[2]), cross(q[2], q[0])];
            s.iter().all(|&x| x > 1e-6) || s.iter().all(|&x| x < -1e-6)
        };
        let mut out = vec![];
        for i in 0..tris.len() {
            let (a, va) = tris[i];
            let na = face_normal(va[0], va[1], va[2]);
            let drop = (0..3).max_by(|&x, &y| na[x].abs().total_cmp(&na[y].abs())).unwrap();
            let ca = [0, 1, 2].map(|k| (va[0][k] + va[1][k] + va[2][k]) / 3.0);
            for &(b, vb) in &tris[i + 1..] {
                let nb = face_normal(vb[0], vb[1], vb[2]);
                let dot: f64 = (0..3).map(|k| na[k] * nb[k]).sum();
                if dot.abs() < 0.999 {
                    continue;
                }
                let cb = [0, 1, 2].map(|k| (vb[0][k] + vb[1][k] + vb[2][k]) / 3.0);
                let off: f64 = (0..3).map(|k| (cb[k] - va[0][k]) * na[k]).sum();
                if off.abs() > 0.02 || !(inside(&va, cb, drop) || inside(&vb, ca, drop)) {
                    continue;
                }
                out.push((a.to_string(), va.map(|p| p.map(|x| x as f32)), b.to_string(), vb.map(|p| p.map(|x| x as f32)), dot > 0.0));
            }
        }
        out
    }

    /// Each glass pane draws as one translucent layer, in one part, and casts no shadow on itself.
    #[test]
    fn glass_draws_one_layer_per_pane() {
        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-glass-layers");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let raw = fs::read(&out).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();
        let built = mkwtrack::bfres::load_model(&raw).unwrap();
        let donor = Donor::new(raw).unwrap();
        let glass_parts: Vec<String> = donor.materials.keys().filter(|m| (m.starts_with("glass_m") || m.starts_with("keshiki_m")) && donor.render_info(m, "gsys_render_state_mode").as_deref() == Some("translucent")).cloned().collect();
        // One part each for the clear glass, the ramp, the shop windows and the painted skies.
        assert_eq!(glass_parts, ["glass_m_24_clear", "glass_m_24_floor", "glass_m_24_window", "keshiki_m_9_clear"]);
        let pairs = coplanar_glass(&built, &glass_parts);
        assert!(pairs.is_empty(), "glass drawn twice in one plane: {:?}", pairs.iter().take(4).collect::<Vec<_>>());
        for m in ["glass_m_24_floor", "glass_m_24_window"] {
            assert_eq!(donor.render_info(m, GLASS_SHADOW.0).as_deref(), Some(GLASS_SHADOW.1), "{m} casts a shadow on itself");
            assert_eq!(donor.render_info(m, "gsys_render_state_mode").as_deref(), Some("translucent"), "{m}");
        }
        // The shipped capsule casts one; only our copies drop it.
        let capsule = Donor::load(&donor_file(&romfs, FLOOR_GLASS_DONOR)).unwrap();
        assert_eq!(capsule.render_info(FLOOR_GLASS, GLASS_SHADOW.0).as_deref(), Some("1"));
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

    #[test]
    fn spiral_wall_rails_pass_under_no_beam() {
        let Some(dir) = wii_course_dir() else { return };
        let mut course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let kc = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let tops = spiral_wall_tops(&course, &k);
        // Faces that hang over a spiral wall's top, between 50 units and the headroom above it.
        let overhead = |faces: &[[[f64; 3]; 3]]| {
            faces
                .iter()
                .filter(|v| {
                    let (lo, hi) = ([0, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MAX, f64::min)), [0, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MIN, f64::max)));
                    tops.iter().flatten().filter(|p| p[0] >= lo[0] && p[0] <= hi[0] && p[2] >= lo[1] && p[2] <= hi[1]).any(|p| {
                        facing_up(v) < -0.5 && kcl::floor_at_any(&[kcl::Triangle { v: **v, flag: 0 }], p[0], p[2]).is_some_and(|y| y > p[1] + 50.0 && y <= p[1] + BEAM_HEADROOM)
                    })
                })
                .count()
        };
        let model_faces = |c: &brres::Brres| -> Vec<(String, [[f64; 3]; 3])> {
            c.models
                .iter()
                .flat_map(|m| m.draws.iter().map(move |d| (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize])))
                .flat_map(|(mat, o)| o.indices.chunks_exact(3).map(move |t| (mat.name.clone(), [0, 1, 2].map(|i| o.positions[t[i] as usize]))))
                .collect()
        };
        let before = model_faces(&course);
        let beams = spiral_beams(&course, &k);
        let kcl_cut: Vec<&kcl::Triangle> = kc.iter().filter(|t| beams.iter().any(|b| b.holds(&t.v))).collect();
        let kcl_kept: Vec<[[f64; 3]; 3]> = kc.iter().filter(|t| !beams.iter().any(|b| b.holds(&t.v))).map(|t| t.v).collect();
        let n_cut = cut_spiral_beams(&mut course, &k);
        let after = model_faces(&course);
        let shape = |f: &[(String, [[f64; 3]; 3])]| f.iter().map(|t| t.1).collect::<Vec<_>>();
        // One beam, over spiral 1's outer wall: its box, the Mii sign on its side and the post
        // under it, and the box's collision.
        assert_eq!(beams.len(), 1);
        assert_eq!((n_cut, kcl_cut.len()), (20, 12));
        assert!(overhead(&shape(&before)) > 0 && overhead(&kc.iter().map(|t| t.v).collect::<Vec<_>>()) > 0);
        assert_eq!((overhead(&shape(&after)), overhead(&kcl_kept)), (0, 0));
        // The spiral walls, the railings and their invisible walls stay.
        let fences = |f: &[(String, [[f64; 3]; 3])]| f.iter().filter(|t| t.0 == "fence_m").count();
        assert_eq!(fences(&before), fences(&after));
        assert!(kcl_cut.iter().all(|t| t.flag & 0x1f != 0x0d));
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
    fn railing_tops_are_neither_beds_nor_cut_off() {
        // A railing 76 wide and 200 over the road, fenced by an invisible wall like a planter.
        let tris: Vec<kcl::Triangle> = floor_square(0.0, 0.0, 3000.0, 3000.0, 0.0, 0x00)
            .into_iter()
            .chain(floor_square(1000.0, 0.0, 1076.0, 3000.0, 200.0, 0x09))
            .chain([kcl::Triangle { v: [[1000.0, 200.0, 0.0], [1000.0, 200.0, 3000.0], [1000.0, 1200.0, 1500.0]], flag: 0x0d }])
            .collect();
        let landable = landable_tops(&tris, &[]);
        assert!(pickup_floors(&tris, &[], &[], &landable).is_empty());
        assert_eq!(floors_to_cut(&tris, &Default::default(), &landable), [0, 1]);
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

    /// The Wii course's `glass_m` faces in Wii units with how each draws, the KMP routes, and the
    /// KMP start, which `model` places at the origin without an anchor.
    fn course_glass() -> Option<(Vec<([[f64; 3]; 3], GlassKind)>, Vec<[f64; 3]>, [f64; 3])> {
        let dir = wii_course_dir()?;
        let course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let route: Vec<[f64; 3]> = [k.rows("ENPT"), k.rows("ITPT")].into_iter().flatten().map(|r| kmp::vec3(r, "pos")).collect();
        let start = k.start().unwrap();
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - start[i]) * SCALE[i]);
        let mut glass = vec![];
        for m in &course.models {
            for d in &m.draws {
                let (obj, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                if mat.name != "glass_m" {
                    continue;
                }
                let faces: Vec<[[f64; 3]; 3]> = obj.indices.chunks_exact(3).map(|t| [0, 1, 2].map(|i| obj.positions[t[i] as usize])).collect();
                let placed: Vec<[[f64; 3]; 3]> = faces.iter().map(|v| v.map(place)).collect();
                glass.extend(faces.iter().copied().zip(glass_kinds(&route, &mat.name, &faces, &placed)));
            }
        }
        Some((glass, route, start))
    }

    #[test]
    fn glass_floors_draw_in_the_floor_glass() {
        let Some((glass, _, _)) = course_glass() else { return };
        let (mut ramp, mut skylight, mut clear, mut floor) = (0, 0, 0, 0);
        for (wii, kind) in &glass {
            let c = [0, 1, 2].map(|i| (wii[0][i] + wii[1][i] + wii[2][i]) / 3.0 * 0.012);
            let n = face_normal(wii[0], wii[1], wii[2]);
            // The ramp up to the jump toward the THANK YOU arch (x 171 to 232 m, z -186 to -66 m):
            // the sloped sheet karts climb and the slab under it.
            let in_ramp = (170.0..233.0).contains(&c[0]) && (-187.0..-65.0).contains(&c[2]);
            if in_ramp && n[1] > 0.5 {
                assert_eq!(*kind, GlassKind::Floor, "ramp glass at {c:.1?}");
                ramp += 1;
            }
            if *kind == GlassKind::Floor {
                assert!(in_ramp, "floor glass at {c:.1?} is off the ramp");
                floor += 1;
            }
            // The flat skylight over the ramp's foot, at 75.4 m, has collision on top but no route.
            if (c[1] - 75.4).abs() < 0.1 && c[2] < -185.0 && n[1] > 0.5 {
                assert_eq!(*kind, GlassKind::Clear, "the skylight at {c:.1?}");
                skylight += 1;
            }
            if *kind == GlassKind::Clear {
                clear += 1;
            }
        }
        assert_eq!((ramp, skylight), (4, 2));
        // The ramp's sheet and slab top, and the slab's sides and underside, as in ExpFix53.
        assert_eq!(floor, 10, "floor glass faces");
        assert!(clear > 100, "{clear} clear glass faces");
        // Liam signed off on the ramp at this alpha in ExpFix53.
        assert_eq!(GLASS_FLOOR_ALPHA, 179);
    }

    #[test]
    fn shop_windows_draw_in_their_own_glass() {
        let Some((glass, _, _)) = course_glass() else { return };
        let (mut delfino, mut windows, mut outer) = (0, 0, 0);
        for (wii, kind) in &glass {
            let lo = [0, 1, 2].map(|k| wii.iter().map(|p| p[k] * 0.012).fold(f64::MAX, f64::min));
            let hi = [0, 1, 2].map(|k| wii.iter().map(|p| p[k] * 0.012).fold(f64::MIN, f64::max));
            let n = face_normal(wii[0], wii[1], wii[2]);
            // The DELFINO DREAM shopfront on the 36.4 m floor, which the route drives in through:
            // panes at x -131.3 and -131.6 m, z -446 to -278 m.
            if (lo[0] + 131.45).abs() < 0.3 && (hi[0] + 131.45).abs() < 0.3 && (lo[1] - 36.4).abs() < 0.1 {
                assert_eq!(*kind, GlassKind::Window, "DELFINO DREAM window at {lo:.1?}");
                delfino += 1;
            }
            // The mall's outer windows rise two storeys, to 72 m and more, and stay clear glass.
            if n[1].abs() < 0.5 && hi[1] > 70.0 && lo[1] < 35.0 {
                assert_eq!(*kind, GlassKind::Clear, "outer window at {lo:.1?}");
                outer += 1;
            }
            if *kind == GlassKind::Window {
                assert!(n[1].abs() < 0.5, "window glass at {lo:.1?} lies flat");
                windows += 1;
            }
        }
        assert_eq!(delfino, 14);
        assert_eq!((windows, outer), (250, 68), "window and outer window faces");
        assert!(GLASS_WINDOW_ALPHA as f32 / 255.0 > GLASS_OPACITY, "shop windows must be more opaque than the clear glass");
    }

    #[test]
    fn ramp_ceiling_is_flat_and_covers_the_floor_glass() {
        let Some((glass, route, start)) = course_glass() else { return };
        let floor: Vec<[[f64; 3]; 3]> = glass.iter().filter(|(_, k)| *k == GlassKind::Floor).map(|(v, _)| *v).collect();
        let ceiling = ramp_ceiling(&route, &floor).expect("no ceiling under the ramp");
        // Just under the slab's underside, at 58.8 m.
        assert!((ceiling.y * 0.012 - 58.75).abs() < 0.05, "{ceiling:?}");
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - start[i]) * SCALE[i]);
        let (positions, uvs, indices) = ceiling_mesh(&ceiling, &place, [false; 2]);
        assert_eq!(uvs.len(), positions.len());
        let y = positions[0][1];
        assert!(positions.iter().all(|p| p[1] == y), "{positions:?}");
        let tris: Vec<[[f64; 3]; 3]> = indices.chunks_exact(3).map(|t| [0, 1, 2].map(|i| positions[t[i] as usize])).collect();
        for v in &tris {
            assert!(face_normal(v[0], v[1], v[2])[1] < -0.99, "a ceiling face looks up: {v:?}");
        }
        let covers = |p: [f64; 3]| tris.iter().any(|v| xz_distance_to_triangle(*v, [p[0], p[2]]) < 1e-9);
        for p in floor.iter().flatten().map(|&p| place(p)) {
            assert!(p[1] > y, "floor glass at {p:.2?} is under the ceiling at {y:.2}");
            assert!(covers(p), "the ceiling misses floor glass at {p:.1?}");
        }
        // The lower route runs 36 to 45 m up under the ramp.
        let under = route.iter().map(|&p| place(p)).filter(|&p| covers(p) && p[1] < y).map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!(y - under >= RAMP_CEILING_CLEARANCE * SCALE[1], "the ceiling is {:.1} m over the route", y - under);
        assert!(y - under < 20.0, "no route under the ceiling: {under}");
    }

    #[test]
    fn floor_glass_draws_with_the_course() {
        let Some(romfs) = crate::stage_ui::tests::romfs() else { return };
        let floor = Donor::load(&donor_file(&romfs, FLOOR_GLASS_DONOR)).unwrap();
        check_floor_glass_donor(FLOOR_GLASS, &floor).unwrap();
        assert_eq!(floor.option(FLOOR_GLASS, "drive_alpha_color").as_deref(), Some("0"), "the alpha comes from the albedo");
        // Mt_Sun, the clear glass donor, draws among the far scenery as a billboard.
        let sun = Donor::load(&donor_file(&romfs, "CmnObj_Sun000")).unwrap();
        assert!(check_floor_glass_donor("Mt_Sun", &sun).is_err());
        assert_eq!(sun.option("Mt_Sun", "drive_enable_render_far").as_deref(), Some("1"));
        assert_eq!(sun.option("Mt_Sun", "drive_billboard_type").as_deref(), Some("2"));
        // Both draw at far depth 3, as nearly every shipped material does.
        assert_eq!(floor.option(FLOOR_GLASS, "drive_render_far_depth").as_deref(), Some("3"));
        assert_eq!(sun.option("Mt_Sun", "drive_render_far_depth").as_deref(), Some("3"));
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
    fn fountain_basins_are_road_and_never_rescue() {
        let Some(dir) = wii_course_dir() else { return };
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let tris = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let fountains: Vec<[f64; 3]> = k.rows("GOBJ").iter().filter(|r| r["id"][0] == 11.0).map(|r| kmp::vec3(r, "pos")).collect();
        let palms: Vec<[f64; 3]> = k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
        let track = offtrack::Track::new(&k, &tris);
        let rescue = rescue_floors(&tris, &palms, track.route());
        let mut cache = Default::default();
        assert_eq!(fountains.len(), 2);
        for p in &fountains {
            // The basin floor: the Wii's weak off-road faces (0x0042) turned up, around the fountain.
            let basin: Vec<usize> = (0..tris.len())
                .filter(|&i| tris[i].flag == 0x0042 && facing_up(&tris[i].v) > 0.7)
                .filter(|&i| tris[i].v.iter().all(|v| (v[0] - p[0]).hypot(v[2] - p[2]) * SCALE[0] < 20.0 && (v[1] - p[1]).abs() * SCALE[1] < 5.0))
                .collect();
            assert!(basin.len() >= 8, "the fountain at {p:.0?} has {} basin faces", basin.len());
            for i in basin {
                let t = &tris[i];
                assert_eq!(surface_of(t, &fountains), Some(kcl::Surface::Road), "basin face {i} at y {:.0}", t.v[0][1]);
                assert!(!rescue.contains(&i), "basin face {i} is Rescue");
                assert!(track.split(t.v, &mut cache).iter().all(|piece| !piece.1), "part of basin face {i} is cut off as Rescue");
            }
        }
        // The other Rescue floors lie under the Wii fall planes, in the pit far below both basins.
        let fall: Vec<usize> = rescue.iter().copied().filter(|&i| tris[i].flag & 0x1f != 0x09).collect();
        assert!(!fall.is_empty());
        let lowest_basin = fountains.iter().map(|p| p[1]).fold(f64::MAX, f64::min) - 4.0 / SCALE[1];
        assert!(fall.iter().all(|&i| tris[i].v.iter().all(|v| v[1] < lowest_basin)), "fall-plane Rescue reaches a basin's height");
    }

    #[test]
    fn palm_trunks_are_tag_4_poles_up_the_trunk() {
        let place = |p: [f64; 3]| p.map(|x| x * SCALE[0]);
        let (base, scale) = ([-19250.0, 852.0, -4171.0], [1.5, 1.0, 1.5]);
        let tris = palm_trunk(base, [0.0; 3], scale, place);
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
        // Rotating by yaw turns the octagon vertices around the trunk axis.
        let turned = palm_trunk(base, [0.0, 15.0, 0.0], scale, place);
        assert_eq!(turned.len(), tris.len());
        let first_unrot = tris[0].v[0];
        let first_rot = turned[0].v[0];
        assert!((first_rot[1] - first_unrot[1]).abs() < 1e-9);
        assert!((first_rot[0] - first_unrot[0]).hypot(first_rot[2] - first_unrot[2]) > 0.1);
    }

    /// Each triangle of a `.bphsh` mesh with its tag, decoded the way Havok reads it back.
    fn bphsh_tris(raw: &[u8]) -> Vec<([[f64; 3]; 3], u16)> {
        let ph = mkwtrack::phive::Phive::parse(raw).unwrap();
        let tag = mkwtrack::hktag::Tagfile::parse(&ph.sections[0]).unwrap();
        let d = &tag.data[tag.items[1].offset..];
        let u16_at = |o: usize| u16::from_le_bytes(d[o..o + 2].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        let rel = |o: usize| ((o as i64 + u32_at(o) as i32 as i64) as usize, u32_at(o + 4) as usize);
        let inv = [0, 1, 2].map(|a| f32::from_bits(u32_at(0x60 + 4 * a)) as f64);
        let (st, sn) = rel(0x70);
        let table: Vec<(u32, u16)> = (0..sn).map(|i| (u32_at(st + 8 * i), u16_at(st + 8 * i + 4))).collect();
        let tag_of = |key: u32| table.iter().take_while(|e| e.0 <= key).last().map_or(0xFFFF, |e| e.1);
        let (gs, gn) = rel(0x90);
        let mut out = vec![];
        for si in 0..gn {
            let g = gs + si * 64;
            let ((ps, pn), (vs, _)) = (rel(g + 0x08), rel(g + 0x10));
            let off = [0, 1, 2].map(|a| u32_at(g + 0x20 + 4 * a) as i32 as f64);
            let v = |i: u8| [0, 1, 2].map(|a| (off[a] + u16_at(vs + 6 * i as usize + 2 * a) as f64) * inv[a]);
            for pi in 0..pn {
                let p = &d[ps + 4 * pi..ps + 4 * pi + 4];
                let key = ((si as u32) << 9) | ((pi as u32) << 1);
                out.push(([v(p[0]), v(p[1]), v(p[2])], tag_of(key)));
                if p[2] != p[3] {
                    out.push(([v(p[0]), v(p[2]), v(p[3])], tag_of(key | 1)));
                }
            }
        }
        out
    }

    fn area(v: &[[f64; 3]; 3]) -> f64 {
        let (e1, e2) = ([0, 1, 2].map(|k| v[1][k] - v[0][k]), [0, 1, 2].map(|k| v[2][k] - v[0][k]));
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0
    }

    /// A kart hopping off either side of any rail on the built course meets a wall, a floor or the
    /// track, never the grass outside it, and finds collision on every face drawn around the rail.
    /// The spirals keep karts in with the course's own walls: the tall wall behind each outer
    /// rail is road in the Wii data and a wall here, so no fence stands along a spiral.
    #[test]
    fn rail_jumps_stay_on_the_course() {
        let Some(dir) = wii_course_dir() else { return };
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let out = env::temp_dir().join(format!("prop-actor-rail-jumps-{}.bphsh", std::process::id()));
        let mut args = vec![path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp"), "--escalator-kcl".into(), path("escalator.kcl")];
        args.extend(["--model", "course_model.brres", "--parasol", "parasol.brres"].iter().enumerate().map(|(i, a)| if i % 2 == 1 { path(a) } else { a.to_string() }));
        args.extend(["--escalator-rails".to_string(), "--wii-rails".to_string()]);
        let walls = build_collision(&args).unwrap();
        let built: Vec<CollisionTri> = bphsh_tris(&fs::read(&out).unwrap()).into_iter().map(|(v, tag)| CollisionTri { v, tag }).collect();
        fs::remove_file(&out).unwrap();

        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let pose = rails::Place { origin: k.start().unwrap(), at: [0.0; 3], yaw: 0.0 };
        let all = rails::course_rails(&dir.join("course_model.brres"), &k, true, true).unwrap();
        let escapes = rail_escapes(&built, &all, &pose);
        assert!(escapes.is_empty(), "{} jumps leave the course, first off {:.1?}", escapes.len(), escapes.first().map(|e| e.0));

        let spirals: Vec<rails::Rail> = all.iter().filter(|r| matches!(r.kind, rails::Kind::SpiralInner | rails::Kind::SpiralOuter)).cloned().collect();
        let near_spiral = |p: [f64; 3]| rail_segments(&spirals, &pose).iter().any(|&(a, b)| rails::seg_dist(p, a, b) < 3.0);
        assert!(walls.fences.iter().all(|&p| !near_spiral(p)), "fences along a spiral at {:.1?}", walls.fences.iter().filter(|&&p| near_spiral(p)).collect::<Vec<_>>());

        let mut course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        cut_spiral_beams(&mut course, &k);
        let barriers = crate::chevron::beside(&dir.join("course.kcl")).unwrap();
        assert!(walls.skin > 0);
        let route: Vec<[f64; 3]> = offtrack::Track::new(&k, &[]).route().iter().map(|p| pose.world(*p)).collect();
        let bare = drawn_skin(&course, &all, &pose, &built, SkinReach::Rails, stage_skip(&barriers, &route, &pose), rails::climbs_clear(&walls.climbs));
        assert!(bare.is_empty(), "{} drawn faces by rails have no collision, first at {:.1?}", bare.len(), bare.first().map(|s| s.tri.v[0]));
    }

    /// Perpendicular approaches onto the sunken fountain and planter rim rails have no vertical
    /// climb wall, cut trench or floating rail-top step blocking a kart riding up the rim.
    #[test]
    fn sunken_rim_rails_have_clear_perpendicular_approaches() {
        let Some(s) = stage_build() else { return };
        let grid = TriGrid::new(&s.built);
        let floor_at = |x: f64, z: f64, max_y: f64| {
            let q = [x, max_y, z];
            grid.near(q, q)
                .into_iter()
                .map(|i| &s.built[i])
                .filter(|t| facing_up(&t.v) > STEEP_FLOOR)
                .filter_map(|t| kcl::floor_at_any(&[kcl::Triangle { v: t.v, flag: 0 }], x, z).map(|y| (y, t.tag)))
                .filter(|&(y, _)| y <= max_y)
                .max_by(|a, b| a.0.total_cmp(&b.0))
        };
        let mut line_idx = 0usize;
        let mut checked_rims = 0usize;
        for r in &s.rails {
            let lines = rails::ride_lines(std::slice::from_ref(r), &s.pose);
            if r.is_rim() {
                checked_rims += 1;
                for (li, line) in lines.iter().enumerate() {
                    let climbs = &s.climbs[line_idx + li];
                    let n_climbs: usize = climbs.iter().flatten().flatten().count();
                    assert_eq!(n_climbs, 0, "{} has {n_climbs} wall_climb faces cutting its rim ramp", r.label);
                    for (pi, w) in line.windows(2).enumerate() {
                        let p = [0, 1, 2].map(|k| (w[0].0[k] + w[1].0[k]) * 0.5);
                        let raw_r = [0, 1, 2].map(|k| w[0].1[k] + w[1].1[k]);
                        let rl = raw_r[0].hypot(raw_r[2]).max(1e-9);
                        let right = [raw_r[0] / rl, 0.0, raw_r[2] / rl];
                        let (top_y, top_tag) = floor_at(p[0], p[2], p[1] + 0.1).unwrap_or_else(|| panic!("{} seg {pi}: no rail top at {p:.2?}", r.label));
                        assert!(phive_writer::is_rail_top(top_tag) && (top_y - p[1]).abs() < 0.03, "{} seg {pi}: rail top {top_y:.3} (tag {top_tag}) vs {:.3}", r.label, p[1]);
                        let max_steps = if r.kind == rails::Kind::Fountain { 30 } else { 20 };
                        for sign in [-1.0, 1.0] {
                            let out = right.map(|x| x * sign);
                            let mut prev_y: Option<f64> = None;
                            for step in (0..=max_steps).rev() {
                                let d = step as f64 * 0.1;
                                let x = p[0] + out[0] * d;
                                let z = p[2] + out[2] * d;
                                let (y, _) = floor_at(x, z, p[1] + 0.15).unwrap_or_else(|| panic!("{} seg {pi} side {sign}: no floor at d={d:.1}", r.label));
                                if let Some(py) = prev_y {
                                    assert!(y - py <= 0.22, "{} seg {pi} side {sign}: upward step {:.3} m between d={:.1} and d={d:.1}", r.label, y - py, d + 0.1);
                                    assert!(py - y <= 0.22, "{} seg {pi} side {sign}: downward trench {:.3} m between d={:.1} and d={d:.1}", r.label, py - y, d + 0.1);
                                    for h in [0.35, 0.8] {
                                        let a = [p[0] + out[0] * (d + 0.1), py + h, p[2] + out[2] * (d + 0.1)];
                                        let b = [x, y + h, z];
                                        let blocked = grid.near(a, b).into_iter().map(|i| &s.built[i]).any(|t| (matches!(t.tag, 2 | 4 | 5) || facing_up(&t.v) < STEEP_FLOOR) && seg_cuts_tri(a, b, &t.v));
                                        assert!(!blocked, "{} seg {pi} side {sign}: wall blocks perpendicular approach at d={d:.1}, h={h}", r.label);
                                    }
                                }
                                prev_y = Some(y);
                            }
                        }
                    }
                }
            }
            line_idx += lines.len();
        }
        assert_eq!(checked_rims, 3, "expected two fountain loops and one planter rim");
    }

    /// The course's collision as the build makes it, with rails and palms, and what the stage
    /// tests read beside it. `stage_build` builds it once for all of them.
    struct StageBuild {
        built: Vec<CollisionTri>,
        course: brres::Brres,
        kmp: kmp::Kmp,
        pose: rails::Place,
        rails: Vec<rails::Rail>,
        barriers: Vec<crate::chevron::Barrier>,
        climbs: rails::Climbs,
    }

    fn stage_build() -> Option<&'static StageBuild> {
        static BUILD: std::sync::OnceLock<Option<StageBuild>> = std::sync::OnceLock::new();
        BUILD
            .get_or_init(|| {
                let dir = wii_course_dir()?;
                let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
                let out = env::temp_dir().join(format!("prop-actor-stage-{}.bphsh", std::process::id()));
                let mut args = vec![path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp"), "--escalator-kcl".into(), path("escalator.kcl")];
                args.extend(["--model", "course_model.brres", "--parasol", "parasol.brres", "--palm", "PalmTree.brres"].iter().enumerate().map(|(i, a)| if i % 2 == 1 { path(a) } else { a.to_string() }));
                args.extend(["--escalator-rails".to_string(), "--wii-rails".to_string()]);
                let climbs = build_collision(&args).unwrap().climbs;
                let built = bphsh_tris(&fs::read(&out).unwrap()).into_iter().map(|(v, tag)| CollisionTri { v, tag }).collect();
                fs::remove_file(&out).unwrap();
                let kmp = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
                let pose = rails::Place { origin: kmp.start().unwrap(), at: [0.0; 3], yaw: 0.0 };
                let mut course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
                cut_spiral_beams(&mut course, &kmp);
                let rails = rails::course_rails(&dir.join("course_model.brres"), &kmp, true, true).unwrap();
                let barriers = crate::chevron::beside(&dir.join("course.kcl")).unwrap();
                Some(StageBuild { built, course, kmp, pose, rails, barriers, climbs })
            })
            .as_ref()
    }

    /// Every solid face the course draws (`is_stage_solid`) has collision on it or within
    /// `SKIN_GAP`, all over the course, but for the chevron barriers and where karts drive over it.
    #[test]
    fn every_solid_drawn_face_has_collision() {
        let Some(s) = stage_build() else { return };
        let route: Vec<[f64; 3]> = offtrack::Track::new(&s.kmp, &[]).route().iter().map(|p| s.pose.world(*p)).collect();
        let bare = drawn_skin(&s.course, &s.rails, &s.pose, &s.built, SkinReach::Course, stage_skip(&s.barriers, &route, &s.pose), rails::climbs_clear(&s.climbs));
        let mut by_material: BTreeMap<&str, usize> = BTreeMap::new();
        for f in &bare {
            *by_material.entry(&f.material).or_default() += 1;
        }
        assert!(bare.is_empty(), "{} solid drawn faces have no collision {by_material:?}, first at {:.1?}", bare.len(), bare.first().map(|f| f.tri.v));
    }

    /// The wall Liam drove into at the foot of the second escalator pair (the second `0x0260`
    /// GOBJ, the second escalator the route climbs). It is the `kabe2_m` pit wall across its
    /// lanes, 61 m up its run, which stands from the pit under the belts to 10 m over the floor.
    /// Karts reach it from the ground beside the escalator, and the Wii gives it no collision. It
    /// is wall all over, from the ground up.
    #[test]
    fn the_wall_in_front_of_the_second_escalator_is_solid() {
        let Some(s) = stage_build() else { return };
        let row = s.kmp.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == 0x0260).nth(1).unwrap();
        let foot = s.pose.world(kmp::vec3(row, "pos"));
        let ry = kmp::vec3(row, "rot")[1].to_radians();
        let up_run = [-ry.sin(), -ry.cos()];
        let ground = s.pose.world([0.0, GROUND_Y, 0.0])[1];
        let mut wall = vec![];
        for m in &s.course.models {
            for d in &m.draws {
                let (o, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                if mat.name != "kabe2_m" {
                    continue;
                }
                for t in o.indices.chunks_exact(3) {
                    let v = [0, 1, 2].map(|i| s.pose.world(o.positions[t[i] as usize]));
                    let n = face_normal(v[0], v[1], v[2]);
                    let along = |p: [f64; 3]| (p[0] - foot[0]) * up_run[0] + (p[2] - foot[2]) * up_run[1];
                    if (n[0] * up_run[0] + n[2] * up_run[1]).abs() > 0.99 && v.iter().all(|&p| (55.0..65.0).contains(&along(p))) {
                        wall.push(v);
                    }
                }
            }
        }
        assert!(!wall.is_empty(), "no kabe2_m wall across the second escalator pair");
        let grid = TriGrid::new(&s.built);
        let mut checked = 0;
        for v in &wall {
            for i in 0..=40 {
                for j in 0..=40 - i {
                    let (a, b) = (i as f64 / 40.0, j as f64 / 40.0);
                    let p = [0, 1, 2].map(|k| v[0][k] + a * (v[1][k] - v[0][k]) + b * (v[2][k] - v[0][k]));
                    if p[1] < ground + 0.5 || p[1] > foot[1] + 6.0 {
                        continue;
                    }
                    let solid = grid.near(p, p).into_iter().any(|i| matches!(s.built[i].tag, 2 | 5) && point_tri_gap(p, &s.built[i].v) <= SKIN_GAP);
                    assert!(solid, "no wall at {p:.1?} on the wall in front of the second escalator");
                    checked += 1;
                }
            }
        }
        assert!(checked > 100, "only {checked} points of the wall in front of the second escalator at kart height");
    }

    /// No foliage or effect face gets collision. On bare Wii collision, `stage_skin` gives none to
    /// the flowers and leaves, the light shafts, the backdrop, the sea, the boost rugs or the
    /// fountain water, though it gives some to the walls and floors around them.
    #[test]
    fn foliage_and_effects_get_no_collision() {
        let Some(s) = stage_build() else { return };
        let dir = wii_course_dir().unwrap();
        let kcl: Vec<CollisionTri> = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap().iter().map(|t| CollisionTri { v: t.v.map(|p| s.pose.world(p)), tag: 0 }).collect();
        let skin = drawn_skin(&s.course, &s.rails, &s.pose, &kcl, SkinReach::Course, |_| false, |_| false);
        assert!(skin.len() > 1000, "only {} faces given collision on bare Wii collision", skin.len());
        // The flowers and leaves are the `sh_fence` rows from 308 down and `sh_shop2`'s cutout
        // strip down its right edge.
        let flower_rows = |uv: &[[f64; 2]; 3]| {
            let base = uv.iter().map(|p| p[1]).fold(f64::MAX, f64::min).floor();
            uv.iter().all(|p| p[1] - base >= 308.0 / 512.0)
        };
        let mut leaves = std::collections::HashSet::new();
        for m in &s.course.models {
            for d in &m.draws {
                let (o, mat) = (&m.objects[d.obj_id as usize], &m.materials[d.mat_id as usize]);
                let tex = mat.textures.first().map(String::as_str);
                for t in o.indices.chunks_exact(3) {
                    let uv = [0, 1, 2].map(|i| o.uvs.get(t[i] as usize).copied().unwrap_or([0.0; 2]));
                    let effect = matches!(mat.name.as_str(), "spot_m" | "keshiki_m" | "water_m") || mat.name.starts_with("ef_");
                    if effect || (tex == Some("sh_fence") && flower_rows(&uv)) || (tex == Some("sh_shop2") && is_shop2_flower_uv(uv)) {
                        leaves.insert([0, 1, 2].map(|i| o.positions[t[i] as usize].map(f64::to_bits)));
                    }
                }
            }
        }
        assert!(leaves.len() > 500, "only {} foliage and effect faces in the course model", leaves.len());
        let given: Vec<&Skin> = skin.iter().filter(|f| leaves.contains(&f.wii.map(|p| p.map(f64::to_bits)))).collect();
        assert!(given.is_empty(), "{} foliage and effect faces get collision, first {} at {:.1?}", given.len(), given[0].material, given[0].tri.v);
    }

    /// The railing along the top of a teal platform wall that Liam drove up to, over the floor by
    /// the Fountain Cafe.
    const HANDRAIL_KERB: &str = "railing 17";

    /// A kart that drives to the foot of any wall under a rail rides straight up it onto the rail.
    /// From 0.1 m over the foot to the ride path, every 0.1 m up the climb face and halfway along
    /// each step of the lip, collision lies within 3 cm and faces within 5 degrees of the way the
    /// climb faces there, so the surface has no step, seam or bend in it; and the band from 0.1 m
    /// to 0.6 m in front of it crosses no collision but the rail's own road strip. Below 0.1 m,
    /// `rails::open_climbs` keeps the floor, and the stubs of anything it cut 0.05 m over it. Every
    /// grassy ledge has such a wall, and so do `HANDRAIL_KERB` and every railing the reach test
    /// (`every_rail_can_be_reached_from_the_road`) finds no other way onto.
    #[test]
    fn walls_ride_up_onto_their_rails() {
        let Some(dir) = wii_course_dir() else { return };
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let out = env::temp_dir().join(format!("prop-actor-wall-climb-{}.bphsh", std::process::id()));
        let mut args = vec![path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp"), "--escalator-kcl".into(), path("escalator.kcl")];
        args.extend(["--model", "course_model.brres", "--parasol", "parasol.brres"].iter().enumerate().map(|(i, a)| if i % 2 == 1 { path(a) } else { a.to_string() }));
        args.extend(["--escalator-rails".to_string(), "--wii-rails".to_string()]);
        let walls = build_collision(&args).unwrap();
        let built: Vec<CollisionTri> = bphsh_tris(&fs::read(&out).unwrap()).into_iter().map(|(v, tag)| CollisionTri { v, tag }).collect();
        fs::remove_file(&out).unwrap();

        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let all = rails::course_rails(&dir.join("course_model.brres"), &k, true, true).unwrap();
        assert_eq!(walls.survey.len(), all.len());
        for (r, seen) in all.iter().zip(&walls.survey) {
            if r.kind == rails::Kind::Ledge || r.label == HANDRAIL_KERB {
                assert!(seen.climbs > 0, "{} has no wall to ride up: {:?}", r.label, seen.why);
            }
        }

        let grid = TriGrid::new(&built);
        let at = |p: [f64; 3], n: [f64; 3], s: f64| [0, 1, 2].map(|k| p[k] + n[k] * s);
        // A rail's own road strip at the climb's ride height is where the climb arrives, not in its way.
        let clear = |a: [f64; 3], b: [f64; 3], ride: f64| !grid.near(a, b).into_iter().any(|i| !(phive_writer::is_rail_top(built[i].tag) && built[i].v.iter().all(|v| (v[1] - ride).abs() < 0.1)) && seg_cuts_tri(a, b, &built[i].v));
        let unit_normal = |v: &[[f64; 3]; 3]| {
            let n = cross3(sub3(v[1], v[0]), sub3(v[2], v[0]));
            let l = dot3(n, n).sqrt().max(1e-12);
            n.map(|x| x / l)
        };
        let (mut blocked, mut rough) = (vec![], vec![]);
        for c in walls.climbs.iter().flatten().flatten().flatten() {
            let face = at(c.ride, c.out, c.edge);
            let steps = (((c.top - c.foot) / 0.1).floor() as usize).saturating_sub(1);
            let mut climb: Vec<([f64; 3], [f64; 3])> = (0..steps).map(|i| ([face[0], c.foot + 0.1 + 0.1 * i as f64, face[2]], c.out)).collect();
            let lip = c.lip();
            for w in lip.windows(2).rev() {
                let step = sub3(w[1].0, w[0].0);
                if dot3(step, step) > 1e-6 {
                    let n = [0, 1, 2].map(|k| w[0].1[k] + w[1].1[k]);
                    let l = dot3(n, n).sqrt();
                    climb.push(([0, 1, 2].map(|k| (w[0].0[k] + w[1].0[k]) / 2.0), n.map(|x| x / l)));
                }
            }
            for &(p, n) in &climb {
                // Only the turn up the climb counts, not the wall bending along a curved rail.
                let along = cross3(c.out, [0.0, 1.0, 0.0]);
                let across = |m: [f64; 3]| {
                    let m = sub3(m, along.map(|x| x * dot3(m, along)));
                    let l = dot3(m, m).sqrt().max(1e-12);
                    m.map(|x| x / l)
                };
                let backed = grid.near(p, p).into_iter().any(|i| point_tri_gap(p, &built[i].v) < 0.03 && dot3(across(unit_normal(&built[i].v)), n).abs() > 5f64.to_radians().cos());
                if !backed {
                    rough.push(p);
                }
                if !clear(at(p, n, 0.1), at(p, n, 0.6), c.ride[1]) {
                    blocked.push(p);
                }
            }
            for w in climb.windows(2) {
                if [0.3, 0.6].iter().any(|&s| !clear(at(w[0].0, w[0].1, s), at(w[1].0, w[1].1, s), c.ride[1])) {
                    blocked.push(w[1].0);
                }
            }
        }
        assert!(blocked.is_empty(), "{} points on the way up a wall onto a rail are blocked, first at {:.2?}", blocked.len(), blocked.first());
        assert!(rough.is_empty(), "{} points on the way up a wall onto a rail have no smooth surface, first at {:.2?}", rough.len(), rough.first());
    }

    /// The fewest ride points in a row, 1 m apart, a charge jump must reach for a rail to count as
    /// reached that way.
    const JUMP_RUN: usize = 3;
    /// How far out to either side of a rail, in metres, a kart charge-jumps from.
    const JUMP_FROM: (f64, f64) = (0.75, 3.0);
    /// How far apart in plan, in metres, a rail's end and another rail may lie for a kart to hop
    /// from one to the other, and how far the end may lie below the other rail.
    const LEAD_GAP: f64 = 2.0;
    const LEAD_DROP: f64 = 1.0;

    /// Every rail on the course can be reached from the road, as Liam asks: "make sure that
    /// railways placed along the route are able to be reachable via charge jump or wall-ride".
    /// A rail is reached by a charge jump where, along `JUMP_RUN` ride points in a row, a drivable
    /// floor `JUMP_FROM` out to one side lies no more than `rails::CHARGE_REACH` under the ride
    /// path, with nothing over that floor up to 1 m over the ride path and nothing across from
    /// there to the rail. It is reached by a wall-ride where it has a climb face, which
    /// `walls_ride_up_onto_their_rails` checks is flat and smooth. Otherwise one of its ends lies
    /// within `LEAD_GAP` in plan of a rail reached some way, from `LEAD_DROP` below it to a hop
    /// (`rails::HOP_REACH`) above, such as a curb rail's ramp up to a stair railing. A rail with
    /// no ride point within `offtrack::OFF_ROUTE` of the route on its level needs no way on: the
    /// floor round it is pickup ground. Prints how each rail is reached.
    #[test]
    fn every_rail_can_be_reached_from_the_road() {
        let Some(s) = stage_build() else { return };
        let grid = TriGrid::new(&s.built);
        let clear = |a: [f64; 3], b: [f64; 3]| !grid.near(a, b).into_iter().any(|i| !phive_writer::is_rail_top(s.built[i].tag) && seg_cuts_tri(a, b, &s.built[i].v));
        let jump = |p: [f64; 3], right: [f64; 3]| {
            [right, right.map(|x| -x)].into_iter().any(|side| {
                (0..).map(|k| JUMP_FROM.0 + 0.25 * k as f64).take_while(|&d| d <= JUMP_FROM.1).any(|d| {
                    let q = [p[0] + side[0] * d, p[1], p[2] + side[2] * d];
                    let floor = grid
                        .near([q[0], p[1] - rails::CHARGE_REACH, q[2]], [q[0], p[1] + 0.3, q[2]])
                        .into_iter()
                        .map(|i| &s.built[i])
                        .filter(|t| matches!(t.tag, 0 | 1 | 3) && facing_up(&t.v) > 0.7)
                        .filter_map(|t| kcl::floor_at_any(&[kcl::Triangle { v: t.v, flag: 0 }], q[0], q[2]))
                        .filter(|&y| y <= p[1] + 0.3)
                        .fold(f64::MIN, f64::max);
                    let up = [q[0], p[1] + 1.0, q[2]];
                    p[1] - floor <= rails::CHARGE_REACH && clear([q[0], floor + 0.3, q[2]], up) && clear(up, [p[0], p[1] + 0.6, p[2]])
                })
            })
        };
        let mut line_at = 0;
        let mut ride: Vec<Vec<[f64; 3]>> = vec![];
        let mut how: Vec<Option<String>> = vec![];
        for r in &s.rails {
            let lines = rails::ride_lines(std::slice::from_ref(r), &s.pose);
            let climbs = s.climbs[line_at..line_at + lines.len()].iter().flatten().flatten().flatten().count();
            line_at += lines.len();
            let (mut run, mut best) = (0, 0);
            for line in &lines {
                for &(p, right) in line {
                    run = if jump(p, right) { run + 1 } else { 0 };
                    best = best.max(run);
                }
                run = 0;
            }
            how.push(if best >= JUMP_RUN {
                Some(format!("charge jump along {best} m"))
            } else if climbs > 0 {
                Some(format!("wall-ride up {climbs} m of climb faces"))
            } else {
                None
            });
            ride.push(lines.into_iter().flatten().map(|(p, _)| p).collect());
        }
        assert_eq!(line_at, s.climbs.len());
        loop {
            let mut found = false;
            for i in 0..s.rails.len() {
                if how[i].is_some() || ride[i].is_empty() {
                    continue;
                }
                let ends = [ride[i][0], ride[i][ride[i].len() - 1]];
                let from = (0..s.rails.len()).filter(|&j| j != i && how[j].is_some() && !ride[j].is_empty()).find(|&j| {
                    let other_ends = [ride[j][0], ride[j][ride[j].len() - 1]];
                    other_ends.iter().any(|q| ends.iter().any(|e| (e[0] - q[0]).hypot(e[2] - q[2]) <= LEAD_GAP && (-LEAD_DROP..=rails::HOP_REACH).contains(&(e[1] - q[1]))))
                });
                if let Some(j) = from {
                    how[i] = Some(format!("a hop from {}", s.rails[j].label));
                    found = true;
                }
            }
            if !found {
                break;
            }
        }
        // A rail with no ride point by the race route on its level, such as a parking-bay strip
        // far across the lot or a railing up on a balcony the route never climbs to, stands on
        // pickup ground, so no kart reaches it in a race.
        let track = offtrack::Track::new(&s.kmp, &[]);
        let by_route = |pts: &[[f64; 3]]| pts.iter().any(|&p| track.route_gap(s.pose.wii(p), offtrack::OFF_ROUTE) <= offtrack::OFF_ROUTE);
        let mut stuck = vec![];
        for ((r, h), pts) in s.rails.iter().zip(&how).zip(&ride) {
            let along = by_route(pts);
            println!("{:28} {}", r.label, h.as_deref().unwrap_or(if along { "UNREACHABLE" } else { "off the race route" }));
            if h.is_none() && along {
                stuck.push(r.label.as_str());
            }
        }
        assert!(stuck.is_empty(), "{} rails can't be reached from the road: {stuck:?}", stuck.len());
    }

    /// Every route coin (`rails::route_coins`) hangs `rails::COIN_LIFT` over a rail's ride path
    /// or over floor a kart drives on, never pickup ground, with no wall within half a metre, and
    /// the course carries no more than `rails::MAX_COURSE_COINS` coins with the halfpipes'.
    #[test]
    fn route_coins_hang_over_track_or_a_rail() {
        let Some(s) = stage_build() else { return };
        let dir = wii_course_dir().unwrap();
        let kcl_tris = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let model = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let halfpipe: usize = rails::spirals(&rails::triangles(&model), &s.kmp).iter().flat_map(rails::Spiral::pickups).filter(|(kind, _)| *kind == rails::Pickup::Coins).map(|(_, at)| at.len()).sum();
        let lines = rails::route_coins(&s.kmp, &kcl_tris, &s.rails, &s.pose, halfpipe);
        let total = halfpipe + lines.iter().map(|l| l.coins.len()).sum::<usize>();
        println!("{halfpipe} halfpipe coins, {} route lines, {total} coins in all: {:?}", lines.len(), lines.iter().map(|l| l.label.as_str()).collect::<Vec<_>>());
        assert!(lines.len() >= 8 && total <= rails::MAX_COURSE_COINS, "{} lines, {total} coins", lines.len());
        let ride: Vec<[f64; 3]> = rails::ride_lines(&s.rails, &s.pose).into_iter().flatten().map(|(p, _)| p).collect();
        let grid = TriGrid::new(&s.built);
        for l in &lines {
            for &c in &l.coins {
                let foot = [c[0], c[1] - rails::COIN_LIFT, c[2]];
                let on_rail = ride.iter().any(|&p| dot3(sub3(p, foot), sub3(p, foot)) < 0.6 * 0.6);
                if !on_rail {
                    let floor = grid
                        .near([foot[0], foot[1] - 0.3, foot[2]], [foot[0], foot[1] + 0.3, foot[2]])
                        .into_iter()
                        .map(|i| &s.built[i])
                        .filter(|t| facing_up(&t.v) > 0.7)
                        .filter_map(|t| height_at(&kcl::Triangle { v: t.v, flag: 0 }, foot[0], foot[2]).filter(|y| (y - foot[1]).abs() <= 0.3).map(|y| (y, t.tag)))
                        .max_by(|a, b| a.0.total_cmp(&b.0));
                    let tag = floor.map(|f| f.1);
                    assert!(tag.is_some_and(|t| matches!(t, 0 | 1 | 3) || phive_writer::is_rail_top(t)), "{}: the coin at {c:.1?} hangs over {tag:?}, not track", l.label);
                }
                let wall = grid.near(sub3(c, [0.5; 3]), [c[0] + 0.5, c[1] + 0.5, c[2] + 0.5]).into_iter().find(|&i| facing_up(&s.built[i].v).abs() < 0.7 && point_tri_gap(c, &s.built[i].v) < 0.5);
                assert!(wall.is_none(), "{}: the coin at {c:.1?} hangs in a wall", l.label);
            }
        }
    }

    /// Maximum distance in metres between a `RailSlidePath` sample and drawn rail geometry
    /// (the pipe mesh, a 3D railing's top bar, or a `line_m` balustrade or brick curb).
    const DRAWN_RAIL_GAP: f64 = 0.05;

    /// Every `RailSlidePath` segment lies on drawn rail geometry along its whole length: the pipe
    /// mesh (`rails::pipe_part`), a 3D railing's top bar (`build_railing_3d`), a curb ramp's metal
    /// riser (`push_curb_risers`), or a `line_m` balustrade or brick curb. No hidden connector rail
    /// or floating ramp rides through empty air.
    #[test]
    fn every_rail_segment_lies_on_drawn_rail_geometry() {
        let Some(s) = stage_build() else { return };
        let mut drawn: Vec<CollisionTri> = vec![];
        // 1. Red pipe mesh from `rails::pipe_part`.
        let pipes = rails::pipe_part(&s.rails, &s.pose, [0.0; 3]);
        for c in pipes.indices.chunks_exact(3) {
            drawn.push(CollisionTri { v: [pipes.positions[c[0] as usize], pipes.positions[c[1] as usize], pipes.positions[c[2] as usize]], tag: 0 });
        }
        // 2. 3D railings built from `fence_m`.
        let tris = rails::triangles(&s.course);
        let lifts: Vec<rails::RailingLift> = rails::railing_lifts(&tris).iter().map(|l| l.moved(|p| s.pose.world(p), |d| d, SCALE[1])).collect();
        let th = s.course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
        let m = &s.course.models[0];
        for d in m.draws.iter().filter(|d| m.materials[d.mat_id as usize].name == "fence_m") {
            let obj = &m.objects[d.obj_id as usize];
            let positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| s.pose.world(p)).collect();
            let (_, rail_tris) = split_railing_tris(&obj.indices, &obj.uvs, th);
            let (rp, _, _, ridx) = build_railing_3d(&positions, &obj.uvs, &rail_tris, th, [false; 2], &lifts);
            for c in ridx.chunks_exact(3) {
                drawn.push(CollisionTri { v: [rp[c[0] as usize], rp[c[1] as usize], rp[c[2] as usize]], tag: 1 });
            }
        }
        // 3. `line_m` balustrades and brick curbs from the course model.
        for t in tris.iter().filter(|t| t.material == "line_m") {
            drawn.push(CollisionTri { v: t.v.map(|p| s.pose.world(p)), tag: 2 });
        }
        // 4. The metal risers under the curb ramps up to the stair railings.
        let risers: Vec<Vec<[f64; 3]>> = rails::curb_risers(&s.rails).into_iter().map(|r| r.into_iter().map(|p| s.pose.world(p)).collect()).collect();
        let (mut rp, mut rn, mut ruv, mut ridx) = (vec![], vec![], vec![], vec![]);
        push_curb_risers(&mut rp, &mut rn, &mut ruv, &mut ridx, &risers, th);
        let riser_tris: Vec<CollisionTri> = ridx.chunks_exact(3).map(|c| CollisionTri { v: [rp[c[0] as usize], rp[c[1] as usize], rp[c[2] as usize]], tag: 3 }).collect();
        drawn.extend(riser_tris);
        let grid = TriGrid::new(&drawn);
        let mut off_rails: Vec<String> = vec![];
        let mut checked = 0usize;
        let mut worst: f64 = 0.0;
        for r in &s.rails {
            let graph = rails::graph_rails(std::slice::from_ref(r), &s.pose);
            let mut max_gap: f64 = 0.0;
            let mut bad_pts = 0usize;
            let mut first_bad: Option<[f64; 3]> = None;
            for g in &graph {
                let pts = g.array("Points");
                for w in pts.windows(2) {
                    let a = w[0].vec3("Translation", [0.0; 3]).map(f64::from);
                    let b = w[1].vec3("Translation", [0.0; 3]).map(f64::from);
                    let d = sub3(b, a);
                    let len = dot3(d, d).sqrt();
                    let steps = (len / 0.5).ceil().max(1.0) as usize;
                    for k in 0..=steps {
                        let p = rails::rail_point(&w[0], &w[1], k as f64 / steps as f64);
                        let lo = p.map(|c| c - DRAWN_RAIL_GAP);
                        let hi = p.map(|c| c + DRAWN_RAIL_GAP);
                        let gap = grid.near(lo, hi).into_iter().map(|i| point_tri_gap(p, &drawn[i].v)).fold(f64::MAX, f64::min);
                        if gap > DRAWN_RAIL_GAP {
                            bad_pts += 1;
                            first_bad.get_or_insert(p);
                        }
                        if gap < f64::MAX {
                            max_gap = max_gap.max(gap);
                        } else {
                            max_gap = f64::INFINITY;
                        }
                        checked += 1;
                    }
                }
            }
            if bad_pts > 0 {
                off_rails.push(format!("{}: {} samples > {:.2} m off drawn geometry (max {:.3} m, first at {:.2?})", r.label, bad_pts, DRAWN_RAIL_GAP, max_gap, first_bad.unwrap()));
            } else {
                worst = worst.max(max_gap);
            }
        }
        println!("checked {checked} rail samples across {} rails; worst passing gap {:.3} m", s.rails.len(), worst);
        assert!(off_rails.is_empty(), "{} rails leave drawn geometry:\n{}", off_rails.len(), off_rails.join("\n"));
    }

    /// No invisible wall stands by a grind rail: none the real course keeps reaches within 3 m of
    /// a rail in plan, from 2 m below it to 6 m above. Without rails, `collision` opens and keeps
    /// the invisible walls it always has.
    #[test]
    fn no_invisible_wall_stands_by_a_rail() {
        let Some(dir) = wii_course_dir() else { return };
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let walls = |flags: &[&str]| {
            let out = env::temp_dir().join(format!("prop-actor-rail-walls-{}-{}.bphsh", std::process::id(), flags.len()));
            let mut args = vec![path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp"), "--escalator-kcl".into(), path("escalator.kcl")];
            args.extend(["--model".into(), path("course_model.brres"), "--parasol".into(), path("parasol.brres")]);
            args.extend(flags.iter().map(|f| f.to_string()));
            let w = build_collision(&args).unwrap();
            fs::remove_file(&out).unwrap();
            w
        };
        let without = walls(&[]);
        assert_eq!((without.opened, without.kept.len()), (622, 177), "invisible walls opened and kept with no rails");
        let with = walls(&["--escalator-rails", "--wii-rails"]);
        assert_eq!(with.opened + with.kept.len(), without.opened + without.kept.len());
        assert!(with.kept.len() < without.kept.len());

        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let lowest = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap().iter().flat_map(|t| t.v).map(|v| v[1]).fold(GROUND_Y, f64::min);
        let all = rails::course_rails(&dir.join("course_model.brres"), &k, true, true).unwrap();
        assert!(!all.is_empty());
        for r in &all {
            let c = rails::Clearance::new(std::slice::from_ref(r), lowest);
            for v in &with.kept {
                assert!(c.band_rail(v, 3.0).is_none(), "an invisible wall at {:.0?} stands by {}", v[0], r.label);
            }
        }
    }

    /// Every rail on the built course has upward Road `RAIL_TOP_TAG` collision flush at its ride
    /// height and no wall crossing above it, including all four spiral ramp rails.
    #[test]
    fn every_course_rail_has_flush_road_collision_and_clear_headroom() {
        let Some(dir) = wii_course_dir() else { return };
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let out = env::temp_dir().join(format!("prop-actor-rail-snap-{}.bphsh", std::process::id()));
        let args = vec![
            path("course.kcl"),
            out.to_string_lossy().into_owned(),
            "--kmp".into(),
            path("course.kmp"),
            "--escalator-kcl".into(),
            path("escalator.kcl"),
            "--model".into(),
            path("course_model.brres"),
            "--parasol".into(),
            path("parasol.brres"),
            "--escalator-rails".into(),
            "--wii-rails".into(),
        ];
        build_collision(&args).unwrap();
        let built = bphsh_tris(&fs::read(&out).unwrap());
        fs::remove_file(&out).unwrap();

        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let origin = k.start().unwrap();
        let pose = rails::Place { origin, at: [0.0; 3], yaw: 0.0 };
        let all = rails::course_rails(&dir.join("course_model.brres"), &k, true, true).unwrap();

        let n_spirals = all.iter().filter(|r| matches!(r.kind, rails::Kind::SpiralInner | rails::Kind::SpiralOuter)).count();
        assert_eq!(n_spirals, 3, "an inner rail on each spiral ramp and the outdoor one's edge rail");
        assert!(all.iter().any(|r| r.kind == rails::Kind::Escalator), "escalator rails present");
        assert!(all.iter().any(|r| r.kind == rails::Kind::Strip), "parking-lot strip rails present");

        // Escalator rails draw no pipe; strip rails sit half-buried in the road.
        let esc_rails: Vec<_> = all.iter().filter(|r| r.kind == rails::Kind::Escalator).cloned().collect();
        assert!(rails::pipe_part(&esc_rails, &pose, [0.0; 3]).positions.is_empty());
        let strip_rails: Vec<_> = all.iter().filter(|r| r.kind == rails::Kind::Strip).cloned().collect();
        for r in &strip_rails {
            let part = rails::pipe_part(std::slice::from_ref(r), &pose, [0.0; 3]);
            let y_min = r.points.iter().map(|&p| pose.world(p)[1]).fold(f64::MAX, f64::min);
            let y_max = r.points.iter().map(|&p| pose.world(p)[1]).fold(f64::MIN, f64::max);
            let lo = part.positions.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
            let hi = part.positions.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
            // The elbows tilt the pipe at its ends, which lifts its lowest edge a little.
            assert!(lo < y_min - 0.8 * rails::PIPE_RADIUS && lo > y_min - rails::PIPE_RADIUS - 0.05, "{}: strip pipe bottom {lo:.2} vs {:.2}", r.label, y_min - rails::PIPE_RADIUS);
            assert!((hi - (y_max + rails::PIPE_RADIUS)).abs() < 0.05, "{}: strip pipe top {hi:.2} vs {:.2}", r.label, y_max + rails::PIPE_RADIUS);
        }

        // Rail tops have ny > 0.9, except on curved escalator balustrade noses (ny > 0.5) and the
        // elbows where strip pipes dive under the road at about 32 degrees (ny > 0.8).
        for r in &all {
            let min_ny = match r.kind {
                rails::Kind::Escalator => 0.5,
                rails::Kind::Strip => 0.8,
                _ => 0.9,
            };
            for t in rails::collision_tops(std::slice::from_ref(r), &pose) {
                assert!(facing_up(&t.v) > min_ny, "{}: rail top face at {:.2?} has ny={:.3}", r.label, t.v[0], facing_up(&t.v));
            }
        }

        let cell = |x: f64, z: f64| ((x / 8.0).floor() as i32, (z / 8.0).floor() as i32);
        let mut top_grid: std::collections::HashMap<(i32, i32), Vec<[[f64; 3]; 3]>> = Default::default();
        let mut wall_grid: std::collections::HashMap<(i32, i32), Vec<[[f64; 3]; 3]>> = Default::default();
        let mut n_top_tris = 0usize;
        for &(v, tag) in &built {
            let (x0, x1) = (v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), v.iter().map(|p| p[0]).fold(f64::MIN, f64::max));
            let (z0, z1) = (v.iter().map(|p| p[2]).fold(f64::MAX, f64::min), v.iter().map(|p| p[2]).fold(f64::MIN, f64::max));
            let (c0, c1) = (cell(x0, z0), cell(x1, z1));
            if phive_writer::is_rail_top(tag) {
                n_top_tris += 1;
                assert!(facing_up(&v) > 0.5, "rail top face at {:.2?} is not upward (ny={:.3})", v[0], facing_up(&v));
                for cx in c0.0..=c1.0 {
                    for cz in c0.1..=c1.1 {
                        top_grid.entry((cx, cz)).or_default().push(v);
                    }
                }
            } else if matches!(tag, 2 | 5) {
                for cx in c0.0..=c1.0 {
                    for cz in c0.1..=c1.1 {
                        wall_grid.entry((cx, cz)).or_default().push(v);
                    }
                }
            }
        }
        assert!(n_top_tris > 0, "built bphsh has rail top collision triangles");

        // Each spiral's outer wall is a halfpipe: HPWall on faces standing on it, and nowhere else.
        let model = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let halfpipes = rails::spirals(&rails::triangles(&model), &k);
        let mut on_each = vec![0usize; halfpipes.len()];
        for &(v, _) in built.iter().filter(|(_, tag)| *tag == phive_writer::HPWALL_TAG) {
            let mid = pose.wii([0, 1, 2].map(|a| (v[0][a] + v[1][a] + v[2][a]) / 3.0));
            let h = halfpipes.iter().position(|h| h.on_halfpipe(mid)).unwrap_or_else(|| panic!("a halfpipe face at {:.1?} stands on no halfpipe", v[0]));
            on_each[h] += 1;
            assert!(facing_up(&v) < HALFPIPE_FACING, "a halfpipe face at {:.1?} faces up", v[0]);
        }
        println!("halfpipe faces on each spiral: {on_each:?}");
        assert!(on_each.iter().all(|&n| n > 0), "a spiral has no halfpipe faces: {on_each:?}");

        let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let norm = |a: [f64; 3]| dot(a, a).sqrt();

        // Point-to-triangle distance in 3D.
        let tri_dist = |p: [f64; 3], [a, b, c]: [[f64; 3]; 3]| -> f64 {
            let n = cross(sub(b, a), sub(c, a));
            let nl = norm(n);
            let mut best = f64::MAX;
            if nl > 1e-9 {
                let nu = [n[0] / nl, n[1] / nl, n[2] / nl];
                let dp = dot(sub(p, a), nu);
                let proj = [p[0] - nu[0] * dp, p[1] - nu[1] * dp, p[2] - nu[2] * dp];
                if [(a, b), (b, c), (c, a)].into_iter().all(|(s, e)| dot(cross(sub(e, s), sub(proj, s)), nu) >= -1e-4) {
                    best = dp.abs();
                }
            }
            for (s, e) in [(a, b), (b, c), (c, a)] {
                let d = sub(e, s);
                let t = (dot(sub(p, s), d) / dot(d, d).max(1e-16)).clamp(0.0, 1.0);
                let q = [s[0] + d[0] * t, s[1] + d[1] * t, s[2] + d[2] * t];
                best = best.min(norm(sub(p, q)));
            }
            best
        };

        for r in &all {
            let graphs = rails::graph_rails(std::slice::from_ref(r), &pose);
            for g in &graphs {
                let pts = g.array("Points");
                // A point at least every 8 m along a spiral rail, and 10 along a long one.
                if matches!(r.kind, rails::Kind::SpiralInner | rails::Kind::SpiralOuter) {
                    let least = 10.min((rails::length(&r.points) * SCALE[0] / 8.0) as usize);
                    assert!(pts.len() >= least, "{}: spiral rail too coarse ({} pts)", r.label, pts.len());
                }
                let mut curve = vec![];
                for w in pts.windows(2) {
                    let a = w[0].vec3("Translation", [0.0; 3]).map(f64::from);
                    let b = w[1].vec3("Translation", [0.0; 3]).map(f64::from);
                    let n = (norm(sub(b, a)) / 1.0).ceil().max(1.0) as usize;
                    let start = if curve.is_empty() { 0 } else { 1 };
                    for i in start..=n {
                        curve.push(rails::rail_point(&w[0], &w[1], i as f64 / n as f64));
                    }
                }
                let mut dists = vec![0.0; curve.len()];
                for i in 1..curve.len() {
                    dists[i] = dists[i - 1] + norm(sub(curve[i], curve[i - 1]));
                }
                let total_len = *dists.last().unwrap_or(&0.0);
                for (idx, &q) in curve.iter().enumerate() {
                    let (cx, cz) = cell(q[0], q[2]);
                    let has_top = (cx - 1..=cx + 1)
                        .flat_map(|x| (cz - 1..=cz + 1).map(move |z| (x, z)))
                        .filter_map(|k| top_grid.get(&k))
                        .flatten()
                        .any(|&[a, b, c]| {
                            let n = cross(sub(b, a), sub(c, a));
                            if n[1] <= 1e-9 {
                                return false;
                            }
                            let dy = dot(sub(q, a), n) / n[1];
                            let hit = [q[0], q[1] - dy, q[2]];
                            dy.abs() < 0.02 && [(a, b), (b, c), (c, a)].into_iter().all(|(u, v)| cross(sub(v, u), sub(hit, u))[1] >= -0.01)
                        });
                    assert!(has_top, "{}: no flush upward rail-top face at {q:.2?}", r.label);

                    // Away from rail endpoints that meet building walls, no wall crosses above the rail.
                    if dists[idx] > 0.6 && total_len - dists[idx] > 0.6 {
                        for &h in &[0.5, 1.0, 2.0, 4.0, 6.0] {
                            let probe = [q[0], q[1] + h, q[2]];
                            let nearest_wall = (cx - 1..=cx + 1)
                                .flat_map(|x| (cz - 1..=cz + 1).map(move |z| (x, z)))
                                .filter_map(|k| wall_grid.get(&k))
                                .flatten()
                                .map(|&t| tri_dist(probe, t))
                                .fold(f64::MAX, f64::min);
                            assert!(
                                nearest_wall > 0.35,
                                "{}: wall {nearest_wall:.3} m from rail headroom +{h} m at {q:.2?}",
                                r.label
                            );
                        }
                    }
                }
            }
        }
    }

    /// The tops of every awning and every parasol bounce karts, and nothing else does: the real
    /// course built by `collision`, read back face by face.
    #[test]
    fn awnings_and_parasols_bounce_and_nothing_else_does() {
        let Some(dir) = wii_course_dir() else { return };
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let out = env::temp_dir().join(format!("prop-actor-bounce-{}.bphsh", std::process::id()));
        let args = [path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp")];
        let extra = ["--model".into(), path("course_model.brres"), "--parasol".into(), path("parasol.brres")];
        collision(&[&args[..], &extra[..]].concat()).unwrap();
        let built = bphsh_tris(&fs::read(&out).unwrap());
        fs::remove_file(&out).unwrap();

        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let origin = k.start().unwrap();
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - origin[i]) * SCALE[i]);
        let awnings = awning_tops(&brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap());
        let parasols = parasol_tops(&brres::load(&fs::read(dir.join("parasol.brres")).unwrap()).unwrap(), &k).unwrap();
        // 21 awnings, 14 of them drawn twice back to back, each top two triangles.
        assert_eq!(awnings.len(), 70);
        assert_eq!(parasols.len(), k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == PARASOL_GOBJ).count());
        assert_eq!(parasols.len(), 9);
        assert!(parasols.iter().all(|c| c.len() == 6), "a parasol canopy is a six-sided cone");
        let tops: Vec<[[f64; 3]; 3]> = awnings.iter().chain(parasols.iter().flatten()).map(|v| v.map(place)).collect();
        assert!(tops.iter().all(|v| facing_up(v) >= TOP_FACING), "a top faces down or sideways");

        let bouncy: Vec<_> = built.iter().filter(|t| t.1 == TRAMPOLINE_TAG).map(|t| t.0).collect();
        // Each trampoline face lies on an awning or parasol top, and covers it all.
        let mut covered = vec![0.0; tops.len()];
        for v in &bouncy {
            let c = [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
            let i = tops.iter().position(|t| lies_on(t, c, 0.01)).unwrap_or_else(|| panic!("trampoline face at {c:.2?} is on no awning or parasol"));
            covered[i] += area(v);
        }
        for (i, t) in tops.iter().enumerate() {
            assert!((covered[i] - area(t)).abs() < 0.02 * area(t) + 0.01, "top {i} at {:.1?} is {:.2} of {:.2} m² trampoline", t[0], covered[i], area(t));
        }
    }

    #[test]
    fn prism_walls_face_out_under_a_lid_that_is_floor_when_wide() {
        let square = |r: f64| Prism { hull: plan_hull(&[[-r, -r], [r, -r], [r, r], [-r, r], [0.0, 0.0]]), y: [0.0, 100.0] };
        let wide = square(200.0);
        assert_eq!(wide.hull.len(), 4);
        assert!(wide.outside([0.0, 0.0]) < 0.0 && (wide.outside([300.0, 0.0]) - 100.0).abs() < 1e-9);
        let tris = wide.tris();
        assert_eq!(tris.len(), 10);
        for t in &tris[..8] {
            let c = [0, 1, 2].map(|k| (t.v[0][k] + t.v[1][k] + t.v[2][k]) / 3.0);
            let (e1, e2) = ([0, 1, 2].map(|k| t.v[1][k] - t.v[0][k]), [0, 1, 2].map(|k| t.v[2][k] - t.v[0][k]));
            let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
            assert!(n[0] * c[0] + n[2] * c[2] > 0.0, "side at {c:?} faces in");
            assert_eq!(t.tag, 2);
        }
        assert!(tris[8..].iter().all(|t| t.tag == 0 && facing_up(&t.v) > 0.99));
        // A lid narrower than a kart can land on is wall.
        assert!(square(50.0).tris()[8..].iter().all(|t| t.tag == 2));
    }

    /// Each parasol's base and pole are solid, walled in tight round the drawn ones, clear of the
    /// route, and turn nothing into Lakitu ground.
    #[test]
    fn parasol_bases_are_solid_clear_of_the_route() {
        let Some(dir) = wii_course_dir() else { return };
        let parasol = brres::load(&fs::read(dir.join("parasol.brres")).unwrap()).unwrap();
        let faces = model_faces(parasol_model(&parasol).unwrap());
        let solids = parasol_solids(&faces);
        let canopy_foot = solids.iter().map(|s| s.y[1]).fold(f64::MIN, f64::max);
        // Every drawn vertex under the canopy is inside a solid, and every solid's corners are
        // drawn ones.
        for p in faces.iter().flatten().filter(|p| p[1] < canopy_foot) {
            assert!(
                solids.iter().any(|s| s.outside([p[0], p[2]]) < 1e-6 && (s.y[0] - 1e-6..=s.y[1] + 1e-6).contains(&p[1])),
                "drawn vertex {p:?} is outside the collision"
            );
        }
        for s in &solids {
            for c in &s.hull {
                assert!(faces.iter().flatten().any(|p| (p[0] - c[0]).hypot(p[2] - c[1]) < 1e-6), "corner {c:?} is not drawn");
            }
        }
        // The pole reaches the canopy, too narrow to land on, and the deck is wide enough.
        assert!(solids.iter().any(|s| s.width() < LANDING_WIDTH && s.y[1] == canopy_foot), "no pole up to the canopy");
        assert!(solids.iter().any(|s| s.width() >= LANDING_WIDTH && s.y[0] < 1.0), "no base on the ground");

        // No base or pole stands on the routes the race file takes from the KMP, the enemy route
        // and the checkpoints' midline, with room for a kart beside it. (The Wii item route,
        // which the race file doesn't take, passes one parasol a metre off its middle.)
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let mut route: Vec<([f64; 3], [f64; 3])> = vec![];
        let enpt: Vec<[f64; 3]> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
        let ckpt: Vec<[f64; 3]> = k.rows("CKPT").iter().map(|c| [(c["left"][0] + c["right"][0]) / 2.0, 0.0, (c["left"][1] + c["right"][1]) / 2.0]).collect();
        for (pts, groups) in [(&enpt, k.rows("ENPH")), (&ckpt, k.rows("CKPH"))] {
            for g in groups {
                let (s, n) = (g["start"][0] as usize, g["length"][0] as usize);
                let next = g["next"].iter().filter_map(|&nx| groups.get(nx as usize)).map(|h| (s + n - 1, h["start"][0] as usize));
                route.extend((s..(s + n).saturating_sub(1)).map(|i| (i, i + 1)).chain(next).map(|(i, j)| (pts[i], pts[j])));
            }
        }
        for row in parasol_rows(&k) {
            let at = gobj_at(row);
            for s in &solids {
                let placed = Prism { hull: s.hull.iter().map(|c| at([c[0], 0.0, c[1]])).map(|p| [p[0], p[2]]).collect(), y: s.y };
                for (a, b) in &route {
                    for i in 0..=100 {
                        let r = [0, 2].map(|k| a[k] + (b[k] - a[k]) * i as f64 / 100.0);
                        assert!(placed.outside(r) > 100.0, "route at {r:.0?} runs into the parasol at {:.0?}", kmp::vec3(row, "pos"));
                    }
                }
            }
        }

        // Built with and without the parasols, the collision differs by their faces alone.
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let tags = |extra: &[String]| {
            let out = env::temp_dir().join(format!("prop-actor-bases-{}-{}.bphsh", std::process::id(), extra.len()));
            let args = [path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp")];
            collision(&[&args[..], extra].concat()).unwrap();
            let built = bphsh_tris(&fs::read(&out).unwrap());
            fs::remove_file(&out).unwrap();
            built
        };
        let (with, without) = (tags(&["--parasol".into(), path("parasol.brres")]), tags(&[]));
        let count = |b: &[([[f64; 3]; 3], u16)], tag: u16| b.iter().filter(|t| t.1 == tag).count();
        let bases = parasol_bases(&parasol, &k).unwrap();
        assert_eq!(bases.len(), 9);
        let added = |tag: u16| bases.iter().flatten().filter(|t| t.tag == tag).count() + if tag == TRAMPOLINE_TAG { 9 * 6 } else { 0 };
        for tag in 0..8 {
            assert_eq!(count(&with, tag), count(&without, tag) + added(tag), "tag {tag}");
        }
        assert_eq!(added(6), 0, "a base is Lakitu ground");
        // Each base face is in the built collision with its tag.
        let origin = k.start().unwrap();
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - origin[i]) * SCALE[i]);
        for t in bases.iter().flatten() {
            let v = t.v.map(place);
            let on: f64 = with.iter().filter(|b| b.1 == t.tag && lies_on(&v, [0, 1, 2].map(|k| (b.0[0][k] + b.0[1][k] + b.0[2][k]) / 3.0), 0.01)).map(|b| area(&b.0)).sum();
            assert!((on - area(&v)).abs() < 0.02 * area(&v) + 0.01, "base face at {:.1?} is {on:.2} of {:.2} m² tag {}", v[0], area(&v), t.tag);
        }
    }

    #[test]
    fn tri_gap_is_zero_where_triangles_cross() {
        let flat = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 10.0]];
        // An upright triangle through the middle of the flat one, with no corner on it.
        assert_eq!(tri_gap(&flat, &[[2.0, -1.0, 2.0], [2.0, 5.0, 2.0], [3.0, 5.0, 3.0]]), 0.0);
        // The same lifted 3 over it, and one off to the side 4 from the corner at (10, 0, 0).
        assert!((tri_gap(&flat, &[[2.0, 3.0, 2.0], [2.0, 9.0, 2.0], [3.0, 9.0, 3.0]]) - 3.0).abs() < 1e-9);
        assert!((tri_gap(&flat, &[[14.0, 0.0, 0.0], [20.0, 0.0, 0.0], [14.0, 5.0, 0.0]]) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn palm_turn_search_minimizes_distance_then_yaw() {
        let yaws = palm_yaw_offsets();
        assert_eq!(yaws.len(), 24);
        assert_eq!(yaws[0], 0.0);
        assert_eq!(*yaws.last().unwrap(), 180.0);
        assert!(yaws.windows(2).all(|w| w[0].abs() <= w[1].abs()));

        let dirs: Vec<(f64, f64)> = (0..PALM_PUSH_DIRS)
            .map(|d| {
                let a = d as f64 * std::f64::consts::TAU / PALM_PUSH_DIRS as f64;
                (a.cos(), a.sin())
            })
            .collect();
        // Flat upward-facing road floor covering [-5000, 5000] in X and Z at y = 0.
        let floors = vec![
            kcl::Triangle { v: [[-5000.0, 0.0, -5000.0], [5000.0, 0.0, 5000.0], [5000.0, 0.0, -5000.0]], flag: 0 },
            kcl::Triangle { v: [[-5000.0, 0.0, -5000.0], [-5000.0, 0.0, 5000.0], [5000.0, 0.0, 5000.0]], flag: 0 },
        ];
        // One frond triangle pointing out to +X at y = 500, reaching x = 400.
        let shape = vec![[[0.0, 500.0, -10.0], [400.0, 500.0, 0.0], [0.0, 500.0, 10.0]]];
        // A vertical wall at x = 350 spanning z = [-1000, 1000] and y = [200, 800].
        let wall = [
            ([[350.0, 200.0, -1000.0], [350.0, 200.0, 1000.0], [350.0, 800.0, 1000.0]], "wall"),
            ([[350.0, 200.0, -1000.0], [350.0, 800.0, 1000.0], [350.0, 800.0, -1000.0]], "wall"),
        ];
        let boxes = |obs: &[([[f64; 3]; 3], &str)]| -> Vec<([f64; 3], [f64; 3])> {
            obs.iter()
                .map(|(o, _)| ([0, 1, 2].map(|a| o.iter().map(|p| p[a]).fold(f64::MAX, f64::min)), [0, 1, 2].map(|a| o.iter().map(|p| p[a]).fold(f64::MIN, f64::max))))
                .collect()
        };
        let wii = PalmSpot { pos: [0.0, -100.0, 0.0], rot: [0.0, 0.0, 0.0] };
        let route = vec![[-3000.0, 0.0, 0.0]];

        // Turning in place (distance 0) clears the wall before any horizontal move:
        // x(dy) = 400 * cos(dy) must be < 350 - 83 = 267 => cos(dy) < 0.6675 => |dy| = 60 deg.
        let turned = palm_clear_spot(&shape, wii, [1.0; 3], &wall, &boxes(&wall), &floors, &route, &yaws, &dirs);
        assert_eq!(turned.pos, wii.pos, "a palm that clears by turning in place should not move");
        assert_eq!(turned.rot, [0.0, 60.0, 0.0], "expected smallest clearing yaw (+60 deg)");

        // With a closer wall at x = 50 and a shorter symmetric frond on both +X (400) and -X (200),
        // turning 180 deg still cuts at x = 200 > 50, so it must move, and moving with a yaw turn
        // beats moving without turning (which would take > 433 units instead of <= 250).
        let asym = vec![
            [[0.0, 500.0, -10.0], [400.0, 500.0, 0.0], [0.0, 500.0, 10.0]],
            [[0.0, 500.0, -10.0], [-200.0, 500.0, 0.0], [0.0, 500.0, 10.0]],
        ];
        let close_wall = [
            ([[50.0, 200.0, -1000.0], [50.0, 200.0, 1000.0], [50.0, 800.0, 1000.0]], "wall"),
            ([[50.0, 200.0, -1000.0], [50.0, 800.0, 1000.0], [50.0, 800.0, -1000.0]], "wall"),
        ];
        let moved = palm_clear_spot(&asym, wii, [1.0; 3], &close_wall, &boxes(&close_wall), &floors, &route, &yaws, &dirs);
        let shift = moved.pos[0].hypot(moved.pos[2]);
        assert!(shift > 0.0 && shift <= 100.0, "turning 90 deg should keep the move under 100 units, got {shift}");
        assert_eq!((moved.rot[1] - wii.rot[1]).abs(), 90.0, "expected 90 deg yaw turn to minimize move distance");
    }

    #[test]
    fn palms_stand_clear_of_the_course() {
        let Some(dir) = wii_course_dir() else { return };
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let floors = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let archive = brres::load(&fs::read(dir.join("PalmTree.brres")).unwrap()).unwrap();
        let palm = archive.models.iter().find(|m| m.name == "PalmTree").unwrap();
        let obstacles = palm_obstacles(&course, &k);
        let track = offtrack::Track::new(&k, &floors);
        let spots = palm_spots(&k, palm, &obstacles, &floors, track.route());
        let shape = model_faces(palm);
        let rows: Vec<&kmp::Row> = k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == PALM_GOBJ).collect();
        assert_eq!(spots.len(), rows.len());
        // The ramp ceiling under the floor glass is one of the faces a palm keeps clear of.
        assert_eq!(obstacles.iter().filter(|o| o.1 == RAMP_CEILING).count(), 2, "no ramp ceiling");

        // The routes the race file takes from the KMP: the enemy route and the checkpoints' midline.
        let mut route: Vec<[f64; 2]> = vec![];
        let enpt: Vec<[f64; 2]> = k.rows("ENPT").iter().map(|r| [r["pos"][0], r["pos"][2]]).collect();
        let ckpt: Vec<[f64; 2]> = k.rows("CKPT").iter().map(|c| [(c["left"][0] + c["right"][0]) / 2.0, (c["left"][1] + c["right"][1]) / 2.0]).collect();
        for (pts, groups) in [(&enpt, k.rows("ENPH")), (&ckpt, k.rows("CKPH"))] {
            for g in groups {
                let (s, n) = (g["start"][0] as usize, g["length"][0] as usize);
                let next = g["next"].iter().filter_map(|&nx| groups.get(nx as usize)).map(|h| (s + n - 1, h["start"][0] as usize));
                for (i, j) in (s..(s + n).saturating_sub(1)).map(|i| (i, i + 1)).chain(next) {
                    route.extend((0..=50).map(|t| [0, 1].map(|a| pts[i][a] + (pts[j][a] - pts[i][a]) * t as f64 / 50.0)));
                }
            }
        }
        let route_gap = |p: [f64; 3]| route.iter().map(|q| (q[0] - p[0]).hypot(q[1] - p[2])).fold(f64::MAX, f64::min);

        let mut adjusted = 0;
        let mut moved = 0;
        for (idx, (row, &spot)) in rows.iter().zip(&spots).enumerate() {
            let (wii, wii_rot, scale) = (kmp::vec3(row, "pos"), kmp::vec3(row, "rot"), kmp::vec3(row, "scale"));
            let wii_spot = PalmSpot { pos: wii, rot: wii_rot };
            let Some(floor) = palm_floor(&floors, wii) else {
                assert_eq!(spot, wii_spot, "a palm with no floor under it stays");
                continue;
            };
            let cut: Vec<&str> = palm_near(&shape, scale, wii_spot, floor, &obstacles, 0.0).iter().map(|&(i, _)| obstacles[i].1).collect();
            if spot == wii_spot {
                // Palm #24 on the upper deck between a wall and the railing has no clear spot in
                // reach and stays where the Wii puts it.
                let stuck = [10802.0, 2798.0, -27372.0];
                let is_stuck = (0..3).all(|a| (stuck[a] - wii[a]).abs() < 1.0);
                assert_eq!(!cut.is_empty(), is_stuck, "palm #{idx} at {wii:.0?} cuts {cut:?} where the Wii puts it");
                continue;
            }
            adjusted += 1;
            let shift = (spot.pos[0] - wii[0]).hypot(spot.pos[2] - wii[2]);
            if shift > 0.0 {
                moved += 1;
            }
            // Only yaw around Y may change, in 15-degree steps up to 180 degrees.
            assert_eq!(spot.rot[0], wii_rot[0], "palm #{idx} changed X rotation");
            assert_eq!(spot.rot[2], wii_rot[2], "palm #{idx} changed Z rotation");
            let yaw = spot.rot[1] - wii_rot[1];
            assert!(yaw.abs() <= 180.0 && (yaw / PALM_YAW_STEP - (yaw / PALM_YAW_STEP).round()).abs() < 1e-9, "palm #{idx} yaw {yaw} is not a 15-degree step");
            // On the floor, at the height over it the Wii gives the palm.
            let lift = wii[1] - floor;
            let under = kcl::floor_at(&floors, spot.pos[0], spot.pos[2], spot.pos[1] - lift, 1.0);
            assert!(under.is_some_and(|y| (spot.pos[1] - lift - y).abs() < 1e-6), "palm #{idx} moved to {:?} is off its floor ({under:?})", spot.pos);
            // Zero frond or trunk clips above the base, and 1 m clear of the surfaces it cut.
            assert!(palm_near(&shape, scale, spot, spot.pos[1] - lift, &obstacles, 0.0).is_empty(), "palm #{idx} still clips after moving to {spot:.0?}");
            for (i, gap) in palm_near(&shape, scale, spot, spot.pos[1] - lift, &obstacles, PALM_CLEARANCE - 1.0) {
                assert!(gap > 0.0 && !cut.contains(&obstacles[i].1), "palm #{idx} at {spot:.0?} comes within {gap:.0} of {}", obstacles[i].1);
            }
            assert!(shift <= PALM_PUSH_MAX, "palm #{idx} at {wii:.0?} moved {shift:.0}");
            // No nearer the routes than 12 m, or than the Wii puts it.
            assert!(route_gap(spot.pos) >= PALM_ROUTE_GUARD.min(route_gap(wii)) - PALM_PUSH_STEP, "palm #{idx} at {:?} is {:.0} off the route", spot.pos, route_gap(spot.pos));
            println!("palm #{idx} at {wii:.0?} cut {cut:?}, moved {:.2} m, yaw {yaw:+.0} deg to {:?}, {:.1} m off the route", shift * SCALE[0], spot.pos, route_gap(spot.pos) * SCALE[0]);
        }
        // Exit pair (palms #12 and #13): both clear and move under 5.5 m with yaw turning.
        for idx in [12, 13] {
            let wii = kmp::vec3(rows[idx], "pos");
            let wii_rot = kmp::vec3(rows[idx], "rot");
            let shift_m = (spots[idx].pos[0] - wii[0]).hypot(spots[idx].pos[2] - wii[2]) * SCALE[0];
            assert_ne!(spots[idx], PalmSpot { pos: wii, rot: wii_rot }, "exit palm #{idx} stayed stuck");
            assert!(shift_m < 5.5, "exit palm #{idx} moved {shift_m:.2} m, expected < 5.5 m");
        }
        // Front arcade pair (palms #0 and #1) drop from ~10.8 m to under 2.5 m.
        for idx in [0, 1] {
            let wii = kmp::vec3(rows[idx], "pos");
            let shift_m = (spots[idx].pos[0] - wii[0]).hypot(spots[idx].pos[2] - wii[2]) * SCALE[0];
            assert!(shift_m < 2.5, "arcade palm #{idx} moved {shift_m:.2} m, expected < 2.5 m");
        }
        // Parking lot exit pair (palms #15 and #16) clear with under 1 m of move.
        for wii in [[4609.0, -643.0, -41390.0], [4609.0, -643.0, -48950.0]] {
            let i = rows.iter().position(|r| (0..3).all(|a| (kmp::vec3(r, "pos")[a] - wii[a]).abs() < 1.0)).unwrap();
            let real_wii = kmp::vec3(rows[i], "pos");
            let wii_rot = kmp::vec3(rows[i], "rot");
            let shift_m = (spots[i].pos[0] - real_wii[0]).hypot(spots[i].pos[2] - real_wii[2]) * SCALE[0];
            assert_ne!(spots[i], PalmSpot { pos: real_wii, rot: wii_rot }, "parking lot exit palm #{i} stayed unchanged");
            assert!(shift_m < 1.0, "parking lot exit palm #{i} moved {shift_m:.2} m, expected < 1.0 m");
        }
        assert_eq!(adjusted, 9, "{adjusted} of {} palms cleared", rows.len());
        assert!(moved <= 4, "{moved} of {} palms had to translate", rows.len());

        // The collision trunks stand and turn where the visual palms draw.
        let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
        let out = env::temp_dir().join(format!("prop-actor-palms-{}.bphsh", std::process::id()));
        collision(&[path("course.kcl"), out.to_string_lossy().into_owned(), "--kmp".into(), path("course.kmp"), "--model".into(), path("course_model.brres"), "--palm".into(), path("PalmTree.brres")]).unwrap();
        let built = bphsh_tris(&fs::read(&out).unwrap());
        fs::remove_file(&out).unwrap();
        let origin = k.start().unwrap();
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - origin[i]) * SCALE[i]);
        for (idx, (row, &spot)) in rows.iter().zip(&spots).enumerate() {
            let scale = kmp::vec3(row, "scale");
            let trunk: Vec<[[f64; 3]; 3]> = palm_trunk(spot.pos, spot.rot, scale, place).into_iter().map(|t| t.v).collect();
            let centre = |v: &[[f64; 3]; 3]| [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
            for v in &trunk {
                let c = centre(v);
                assert!(built.iter().any(|b| b.1 == 4 && (0..3).all(|k| (centre(&b.0)[k] - c[k]).abs() < 0.02)), "palm #{idx} trunk at {:?} is not in the collision", spot.pos);
            }
            // Visual trunk origin (placed with `spot.pos` and `spot.rot`) aligns with the collision trunk centre.
            let vis_origin = place(spot.pos);
            let col_bottom: Vec<[f64; 3]> = trunk.iter().flat_map(|v| *v).filter(|p| (p[1] - vis_origin[1]).abs() < 0.5).collect();
            let col_xz = [0, 2].map(|a| col_bottom.iter().map(|p| p[a]).sum::<f64>() / col_bottom.len() as f64);
            assert!((col_xz[0] - vis_origin[0]).hypot(col_xz[1] - vis_origin[2]) < 0.05, "palm #{idx} collision trunk centre off visual base");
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

    /// The Rescue and off-road tags in a built collision.
    const RESCUE: u16 = 6;
    const OFF_ROAD: u16 = 1;

    /// The Wii course's collision as the shipped flags build it, each triangle in Wii units with
    /// its tag. Built once and shared by every test that reads it.
    fn coconut_mall_built() -> Option<&'static [([[f64; 3]; 3], u16)]> {
        static BUILT: std::sync::OnceLock<Option<Vec<([[f64; 3]; 3], u16)>>> = std::sync::OnceLock::new();
        BUILT
            .get_or_init(|| {
                let dir = wii_course_dir()?;
                let path = |f: &str| dir.join(f).to_string_lossy().into_owned();
                let out = env::temp_dir().join(format!("prop-actor-shipped-{}.bphsh", std::process::id()));
                let mut args = vec![path("course.kcl"), out.to_string_lossy().into_owned()];
                for (flag, file) in [("--kmp", "course.kmp"), ("--escalator-kcl", "escalator.kcl"), ("--model", "course_model.brres"), ("--parasol", "parasol.brres"), ("--palm", "PalmTree.brres")] {
                    args.extend([flag.to_string(), path(file)]);
                }
                args.extend(["--escalator-rails".to_string(), "--wii-rails".to_string()]);
                build_collision(&args).ok()?;
                let raw = fs::read(&out).ok()?;
                fs::remove_file(&out).ok()?;
                let start = kmp::parse(&fs::read(dir.join("course.kmp")).ok()?).ok()?.start()?;
                Some(bphsh_tris(&raw).into_iter().map(|(v, t)| (v.map(|p| [0, 1, 2].map(|a| p[a] / SCALE[a] + start[a])), t)).collect())
            })
            .as_deref()
    }

    /// The Wii course's rescue ground as the collision ships it (every upward Rescue face of the
    /// built collision), with its triangles, KMP and landable tops.
    fn coconut_mall_pickup() -> Option<(Vec<kcl::Triangle>, kmp::Kmp, Vec<[[f64; 3]; 3]>, std::collections::HashSet<usize>)> {
        let dir = wii_course_dir()?;
        let tris = kcl::parse(&fs::read(dir.join("course.kcl")).ok()?).ok()?;
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).ok()?).ok()?;
        let model = brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).ok()?).ok()?;
        let landable = landable_tops(&tris, &curb_tops(&model));
        let ground = coconut_mall_built()?.iter().filter(|(v, t)| *t == RESCUE && facing_up(v) > 0.5).map(|(v, _)| *v).collect();
        Some((tris, k, ground, landable))
    }

    /// The most faces the course's written collision may have. Havok loads it into a fixed heap:
    /// one of 607,343 faces (56 MB) ran that out and hung the game on the loading screen, while
    /// 229,460 faces (18 MB) load.
    const COLLISION_FACES: usize = 229_460;

    #[test]
    fn the_course_collision_fits_the_physics_heap() {
        let Some(built) = coconut_mall_built() else { return };
        println!("the course collision has {} faces", built.len());
        assert!(built.len() <= COLLISION_FACES, "{} faces, more than the {COLLISION_FACES} known to load", built.len());
    }

    #[test]
    fn coconut_mall_well_railing_is_never_rescue() {
        let Some((tris, k, ground, landable)) = coconut_mall_pickup() else { return };
        let Some(dir) = wii_course_dir() else { return };
        // Grass more than 9.6 m from the route is pickup ground wherever it lies, as the bed
        // along the railing is.
        let grass = course_grass(&brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap());
        let on_grass = |v: &[[f64; 3]; 3]| {
            let c = tri_centre(v);
            grass.iter().any(|g| height_at(&kcl::Triangle { v: *g, flag: 0 }, c[0], c[2]).is_some_and(|y| (y - c[1]).abs() <= 150.0))
        };
        // The upper-floor road past the well, enemy route points 4, 5, 122 and 123, runs about
        // 1250 units from the railing round it. A kart that bumps or wall-rides the railing
        // reaches its top, 480 units over the road.
        let enpt: Vec<[f64; 3]> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
        let road = [4, 5, 122, 123].map(|i| enpt[i]);
        assert!(road.iter().all(|p| (p[1] - 3029.0).abs() < 50.0), "the road past the well moved: {road:.0?}");
        let rails = landable.iter().filter(|&&i| tris[i].v[0][1] > 3400.0 && road.iter().any(|p| near_face(&tris[i], [p[0], tris[i].v[0][1], p[2]], 1400.0))).count();
        assert!(rails > 0, "no railing top beside the road past the well");
        for w in road.windows(2) {
            for s in 0..=20 {
                let p = [0, 1, 2].map(|a| w[0][a] + (w[1][a] - w[0][a]) * s as f64 / 20.0);
                for v in ground.iter().filter(|v| !on_grass(v)) {
                    let lo = v.iter().map(|q| q[1]).fold(f64::MAX, f64::min);
                    let t = kcl::Triangle { v: *v, flag: 0 };
                    let beside = (p[1] - 50.0..p[1] + 600.0).contains(&lo) && near_face(&t, [p[0], lo, p[2]], 1400.0);
                    assert!(!beside, "Rescue within a kart's reach of the road past the well at {p:.0?}: {v:.0?}");
                }
            }
        }
    }

    #[test]
    fn coconut_mall_floor_behind_barriers_is_never_rescue() {
        let Some((_, _, ground, _)) = coconut_mall_pickup() else { return };
        let Some(dir) = wii_course_dir() else { return };
        let barriers = crate::chevron::beside(&dir.join("course.kmp")).unwrap();
        let under = |p: [f64; 3]| ground.iter().find(|v| height_at(&kcl::Triangle { v: **v, flag: 0 }, p[0], p[2]).is_some_and(|y| (y - p[1]).abs() < 100.0)).copied();
        // Where Liam was picked up on ExpFix56: the inside corner of the curved ramp after the
        // second fountain, beside the floor walled off by the chevron barriers along it.
        for p in [[-3000.0, 1010.0, -31300.0], [-2500.0, 1010.0, -30800.0], [-1800.0, 1010.0, -30000.0]] {
            assert!(under(p).is_none(), "Rescue at {p:.0?}: {:.0?}", under(p));
        }
        // Past each barrier of the two rows flanking the ramp, on either side, on its own floor:
        // knocked over, it opens track. Elsewhere a barrier can stand before a wall the course
        // keeps, with Lakitu ground behind that.
        let ramp_rows: Vec<_> = barriers.iter().filter(|b| (-3500.0..0.0).contains(&b.base[0]) && (-40000.0..-28000.0).contains(&b.base[2]) && b.base[1] < 1300.0).collect();
        assert_eq!(ramp_rows.len(), 9, "the barrier rows flanking the ramp");
        for b in ramp_rows {
            let c = b.centre();
            let across = [-b.along[1], b.along[0]];
            for side in [-1.0, 1.0] {
                let p = [c[0] + side * 600.0 * across[0], b.base[1], c[2] + side * 600.0 * across[1]];
                assert!(under(p).is_none(), "Rescue past the barrier at {c:.0?}, at {p:.0?}: {:.0?}", under(p));
            }
        }
    }

    /// The upward faces of a built collision, filed by cell, to find the floor at a point.
    struct BuiltFloors<'a> {
        tris: &'a [([[f64; 3]; 3], u16)],
        grid: std::collections::HashMap<(i64, i64), Vec<usize>>,
    }

    impl<'a> BuiltFloors<'a> {
        fn new(tris: &'a [([[f64; 3]; 3], u16)]) -> Self {
            let mut grid: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
            for (i, (v, _)) in tris.iter().enumerate().filter(|(_, (v, _))| facing_up(v) > 0.5) {
                let (lo, hi) = ([0, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MAX, f64::min)), [0, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MIN, f64::max)));
                let (c0, c1) = (Self::cell(lo[0], lo[1]), Self::cell(hi[0], hi[1]));
                for cx in c0.0..=c1.0 {
                    for cz in c0.1..=c1.1 {
                        grid.entry((cx, cz)).or_default().push(i);
                    }
                }
            }
            BuiltFloors { tris, grid }
        }

        fn cell(x: f64, z: f64) -> (i64, i64) {
            ((x / 500.0).floor() as i64, (z / 500.0).floor() as i64)
        }

        /// The highest floor at (x, z) from `lo` to `hi`: its height and tag.
        fn top(&self, x: f64, z: f64, lo: f64, hi: f64) -> Option<(f64, u16)> {
            self.grid
                .get(&Self::cell(x, z))
                .into_iter()
                .flatten()
                .filter_map(|&i| height_at(&kcl::Triangle { v: self.tris[i].0, flag: 0 }, x, z).filter(|y| (lo..=hi).contains(y)).map(|y| (y, self.tris[i].1)))
                .max_by(|a, b| a.0.total_cmp(&b.0))
        }

        /// The tag of the floor at `p`, within 40 units of its height.
        fn tag_at(&self, p: [f64; 3]) -> Option<u16> {
            self.top(p[0], p[2], p[1] - 40.0, p[1] + 40.0).map(|t| t.1)
        }
    }

    /// Lakitu waits wherever a kart leaves the course and never on the route, against the
    /// collision the shipped flags build. The spots are where Liam found Lakitu missing on
    /// ExpFix66 and ExpFix67, by the Wii KCL faces under them.
    #[test]
    fn coconut_mall_lakitu_waits_off_the_route_and_never_on_it() {
        let Some(built) = coconut_mall_built() else { return };
        let Some(dir) = wii_course_dir() else { return };
        let tris = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let floors = BuiltFloors::new(built);
        let tag_of = |i: usize| floors.tag_at(tri_centre(&tris[i].v));

        // Along every enemy and item route segment, on the route and 3.6 m either side of it.
        let route = offtrack::Track::new(&k, &tris).route().to_vec();
        let mut on_route = vec![];
        for (i, p) in route.iter().enumerate() {
            let q = route.get(i + 1).or(route.get(i.wrapping_sub(1))).copied().unwrap_or(*p);
            let (dx, dz) = (q[0] - p[0], q[2] - p[2]);
            let l = dx.hypot(dz).max(1e-9);
            for o in [0.0, -300.0, 300.0] {
                let (x, z) = (p[0] - dz / l * o, p[2] + dx / l * o);
                if floors.top(x, z, p[1] - 400.0, p[1] + 100.0).is_some_and(|t| t.1 == RESCUE) {
                    on_route.push([x, z]);
                }
            }
        }
        assert!(on_route.is_empty(), "Rescue on or beside the route at {} points, such as {:.0?}", on_route.len(), &on_route[..on_route.len().min(8)]);

        let spots: [(&str, &[usize]); 8] = [
            ("the mall's roof, 9 m under the top of the outdoor spiral", &[1426, 1415, 1427, 1416, 2230, 2231]),
            ("the parking lot's sand past the last curbs", &[6749]),
            ("the grass median between the lot's curb rails", &[3015, 3059, 2962, 2963, 3044, 3045, 3054, 3055]),
            ("the lots west of the start straight", &[6736, 6739, 6740, 6956]),
            ("the channel along spiral 0's outer wall", &[648, 662, 704, 746, 795, 809, 855, 894]),
            ("the grass on the two ledges by the boardwalk", &[4385, 4415, 4417, 4418, 4420, 4545, 4576, 4588, 4589, 4594, 4597]),
            ("the upper-floor corridor behind the chevrons along the teal wall", &[2692, 2693, 2695, 2696, 2697, 2699, 2700, 8548, 8549, 8550, 8551]),
            ("the floor past the chevrons at the west end of the back straight (ExpFix67)", &[2446, 2449, 2474, 2475, 2476, 2478, 2479, 2480, 2485, 2486, 2487, 2488, 2533, 2536, 2547, 2548, 2549, 2552]),
        ];
        for (spot, faces) in spots {
            for &i in faces {
                assert_eq!(tag_of(i), Some(RESCUE), "{spot}: face {i} at {:.0?}", tri_centre(&tris[i].v));
            }
        }
        for i in [7778, 7779, 7816, 7817, 7818, 7819, 7822, 7823, 7824] {
            assert_eq!(tag_of(i), Some(0), "the boardwalk: face {i} at {:.0?}", tri_centre(&tris[i].v));
        }

        // The grass dividers between the belts of each escalator pair, found by the grass drawn
        // over them, are off-road from foot to head.
        let model = brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap();
        let zone = divider_zone(&k);
        let between: Vec<[[f64; 3]; 3]> = course_grass(&model).into_iter().filter(|v| zone(tri_centre(v))).collect();
        let dividers = escalator_dividers(&tris, &between, &zone);
        for i in [3803, 3804, 3816, 3817, 3818, 3819, 4783, 4784, 4785, 4786, 4788] {
            assert!(dividers.contains(&i), "face {i} at {:.0?} isn't a divider", tri_centre(&tris[i].v));
        }
        for &i in &dividers {
            assert_eq!(tag_of(i), Some(OFF_ROAD), "divider face {i} at {:.0?}", tri_centre(&tris[i].v));
        }

        // A knocked-over chevron opens the floor behind it: 6 and 10 m out on either side, that
        // floor is Rescue or joins the route within 100 m of the chevron's progress.
        let laps = reach::Route::new(&k);
        let barriers = crate::chevron::beside(&dir.join("course.kcl")).unwrap();
        assert!(barriers.len() > 80, "{} chevrons", barriers.len());
        for b in &barriers {
            let (c, across, at) = (b.centre(), [-b.along[1], b.along[0]], laps.progress_on(b.base).unwrap());
            for (side, out) in [(-1.0, 500.0), (-1.0, 833.0), (1.0, 500.0), (1.0, 833.0)] {
                let p = [c[0] + side * out * across[0], b.base[1], c[2] + side * out * across[1]];
                let Some((y, tag)) = floors.top(p[0], p[2], b.base[1] - 100.0, b.base[1] + 100.0) else { continue };
                let gap = laps.gap(laps.progress_on([p[0], y, p[2]]).unwrap(), at) * SCALE[0];
                assert!(tag == RESCUE || gap <= 100.0, "behind the chevron at {:.0?}: track at {p:.0?} joins the route {gap:.0} m round the lap from it", b.base);
            }
        }
    }

    /// Where a rail runs along the race route, a kart that hops or falls off it lands on track:
    /// no Rescue lies within 9 m of the route, level with it, beside the rail.
    #[test]
    fn coconut_mall_lakitu_never_waits_by_a_rail_along_the_route() {
        let Some((tris, k, ground, _)) = coconut_mall_pickup() else { return };
        let Some(dir) = wii_course_dir() else { return };
        let rails = rails::course_rails(&dir.join("course_model.brres"), &k, true, true).unwrap();
        let route = offtrack::Track::new(&k, &tris).route().to_vec();
        let (beside, level, step) = (9.0 / SCALE[0], 100.0, 1.5 / SCALE[0]);
        let cell = |x: f64, z: f64| ((x / 1000.0).floor() as i64, (z / 1000.0).floor() as i64);
        let mut grid: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
        for (n, v) in ground.iter().enumerate() {
            let (lo, hi) = ([0, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MAX, f64::min)), [0, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MIN, f64::max)));
            for cx in cell(lo[0], lo[1]).0..=cell(hi[0], hi[1]).0 {
                for cz in cell(lo[0], lo[1]).1..=cell(hi[0], hi[1]).1 {
                    grid.entry((cx, cz)).or_default().push(n);
                }
            }
        }
        let rescue_at = |x: f64, y: f64, z: f64| grid.get(&cell(x, z)).into_iter().flatten().any(|&n| height_at(&kcl::Triangle { v: ground[n], flag: 0 }, x, z).is_some_and(|h| (h - y).abs() <= level));
        let mut checked = 0;
        for r in &rails {
            for w in r.points.windows(2) {
                let n = ((w[1][0] - w[0][0]).hypot(w[1][2] - w[0][2]) / (2.0 / SCALE[0])).ceil().max(1.0) as usize;
                for s in 0..=n {
                    let p = [0, 1, 2].map(|a| w[0][a] + (w[1][a] - w[0][a]) * s as f64 / n as f64);
                    let along: Vec<[f64; 3]> = route.iter().filter(|q| (q[0] - p[0]).hypot(q[2] - p[2]) <= beside && (q[1] - p[1]).abs() <= offtrack::LEVEL).copied().collect();
                    if along.is_empty() {
                        continue;
                    }
                    checked += 1;
                    let reach = (beside / step) as i64;
                    for (i, j) in (-reach..=reach).flat_map(|i| (-reach..=reach).map(move |j| (i, j))) {
                        let (x, z) = (p[0] + i as f64 * step, p[2] + j as f64 * step);
                        let Some(q) = along.iter().find(|q| (q[0] - x).hypot(q[2] - z) <= beside) else { continue };
                        assert!(!rescue_at(x, q[1], z), "{}: Rescue at ({x:.0}, {:.0}, {z:.0}), beside the rail and {:.1} m from the route", r.label, q[1], (q[0] - x).hypot(q[2] - z) * SCALE[0]);
                    }
                }
            }
        }
        assert!(checked > 500, "only {checked} rail points run along the route");
    }

    /// A rail's clearance spares only floors the route drives onto. The back-wall top behind the
    /// back straight after the second fountain, and the mall roof by the exit ramp, lie within
    /// reach of a jump off a handrail or grassy-ledge rail, but no drive from the route gets
    /// there, so Lakitu picks up on them.
    #[test]
    fn coconut_mall_lakitu_waits_on_floors_cut_off_from_the_route_by_rails() {
        let Some(built) = coconut_mall_built() else { return };
        let Some(dir) = wii_course_dir() else { return };
        let kcl_tris = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let lowest = kcl_tris.iter().flat_map(|t| t.v).map(|v| v[1]).fold(GROUND_Y, f64::min);
        let by_rail = rails::Clearance::new(&rails::course_rails(&dir.join(crate::chevron::COURSE_MODEL), &k, true, true).unwrap(), lowest);
        let floors = BuiltFloors::new(built);
        for (spot, p) in [
            ("back-wall top after the second fountain", [-8609.0, 1329.0, -49532.0]),
            ("back-wall top east of it", [-7446.0, 1329.0, -49507.0]),
            ("mall roof east of the exit ramp", [19506.0, 7000.0, -9431.0]),
            ("mall roof west of the exit ramp", [13503.0, 7000.0, -6550.0]),
        ] {
            assert!(by_rail.contains(p), "the {spot} at {p:.0?} left every rail's clearance");
            assert_eq!(floors.tag_at(p), Some(RESCUE), "the {spot} at {p:.0?}");
        }
    }

    /// Lakitu picks up wherever a kart can drive off the course in the built collision: on the
    /// parking floor round the course, and on any drivable face far off the route away from the
    /// rails.
    #[test]
    fn coconut_mall_no_off_route_drivable_pockets() {
        let Some(built) = coconut_mall_built() else { return };
        let Some(dir) = wii_course_dir() else { return };
        let kcl_tris = kcl::parse(&fs::read(dir.join("course.kcl")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let model = brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap();
        let barriers = crate::chevron::beside(&dir.join("course.kcl")).unwrap();
        let barrier_cut = with_barriers(&kcl_tris, &barriers);
        let beams = spiral_beams(&model, &k);
        let beam_cut: std::collections::HashSet<usize> = (0..kcl_tris.len()).filter(|&i| beams.iter().any(|b| b.holds(&kcl_tris[i].v))).collect();
        let cut: std::collections::HashSet<usize> = barrier_cut.union(&beam_cut).copied().collect();
        let zone = divider_zone(&k);
        let (_, lawn): (Vec<[[f64; 3]; 3]>, Vec<[[f64; 3]; 3]>) = course_grass(&model).into_iter().partition(|v| zone(tri_centre(v)));
        let bare = kept_walls_track(&k, &kcl_tris, &cut).with_grass(lawn);
        let floors = BuiltFloors::new(built);

        // Named off-route pockets found in the whole-course audit must be Rescue (tag 6).
        let oob_points: [(&str, [f64; 3]); 3] = [
            ("out-of-bounds parking floor west of the mall", [-22500.0, 1010.0, -34500.0]),
            ("out-of-bounds parking floor west of the start straight", [-23500.0, 1010.0, 500.0]),
            ("out-of-bounds parking floor north of the back straight", [-5569.0, 1010.0, -52493.0]),
        ];
        for (spot, p) in oob_points {
            assert_eq!(floors.tag_at(p), Some(RESCUE), "{spot} at {p:.0?}");
        }

        // Every other drivable face (Road, OffRoad, Boost) facing up 54 m off the route on its
        // level (`OFF_ROUTE` and one ground piece) is out of bounds, but by a rail, where Lakitu
        // never waits, or on ground a floor hides.
        let lowest = kcl_tris.iter().flat_map(|t| t.v).map(|v| v[1]).fold(GROUND_Y, f64::min);
        let by_rail = rails::Clearance::new(&rails::course_rails(&dir.join(crate::chevron::COURSE_MODEL), &k, true, true).unwrap(), lowest);
        let low: Vec<&kcl::Triangle> = kcl_tris.iter().filter(|t| solid_floor(t) && t.v.iter().any(|v| v[1] <= GROUND_Y + GROUND_COVER)).collect();
        let covered = |c: [f64; 3]| low.iter().any(|t| height_at(t, c[0], c[2]).is_some_and(|y| y > c[1] && y <= c[1] + GROUND_COVER));
        let hidden = |v: &[[f64; 3]; 3]| {
            let mid = |a: usize, b: usize| [0, 1, 2].map(|k| (v[a][k] + v[b][k]) / 2.0);
            v.iter().all(|c| (c[1] - GROUND_Y).abs() < 5.0) && [tri_centre(v), v[0], v[1], v[2], mid(0, 1), mid(1, 2), mid(2, 0)].into_iter().any(covered)
        };
        // A ground piece stays track when either half of its rectangle touches a clearance.
        let near_rail = |v: &[[f64; 3]; 3]| {
            if !v.iter().all(|c| (c[1] - GROUND_Y).abs() < 5.0) {
                return by_rail.touches(v);
            }
            let (x0, x1) = (v.iter().map(|c| c[0]).fold(f64::MAX, f64::min), v.iter().map(|c| c[0]).fold(f64::MIN, f64::max));
            let (z0, z1) = (v.iter().map(|c| c[2]).fold(f64::MAX, f64::min), v.iter().map(|c| c[2]).fold(f64::MIN, f64::max));
            let y = v[0][1];
            [[[x0, y, z0], [x1, y, z0], [x1, y, z1]], [[x0, y, z0], [x1, y, z1], [x0, y, z1]]].iter().any(|t| by_rail.touches(t))
        };
        let far = offtrack::OFF_ROUTE + 1200.0;
        let far_drivable: Vec<([f64; 3], u16)> = built
            .iter()
            .filter(|(v, tag)| facing_up(v) > 0.5 && matches!(*tag, 0 | 1 | 3) && !near_rail(v) && !hidden(v))
            .map(|(v, tag)| (tri_centre(v), *tag))
            .filter(|&(c, _)| bare.route_gap(c, far) == f64::MAX)
            .collect();
        assert!(far_drivable.is_empty(), "{} drivable faces 54 m off the route, first {:.0?}", far_drivable.len(), &far_drivable[..far_drivable.len().min(6)]);
    }

    #[test]
    fn coconut_mall_curb_tops_are_landable() {
        let Some((tris, k, ground, landable)) = coconut_mall_pickup() else { return };
        let Some(dir) = wii_course_dir() else { return };
        let curbs = curb_tops(&brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap());
        let on_curb = landable_tops(&tris, &curbs).difference(&landable_tops(&tris, &[])).copied().collect::<std::collections::HashSet<usize>>();
        assert!(on_curb.len() >= 20, "{} curb-top faces", on_curb.len());
        // Every curb top is landable, and no piece of ground Lakitu picks up from lies on one
        // beside the route. Off it, a curb top is pickup ground like any floor.
        assert!(on_curb.is_subset(&landable));
        let judge = offtrack::Track::new(&k, &tris);
        for &i in &on_curb {
            let c = [0, 1, 2].map(|a| (tris[i].v[0][a] + tris[i].v[1][a] + tris[i].v[2][a]) / 3.0);
            if judge.off_route(c) {
                continue;
            }
            let hit = ground.iter().find(|v| height_at(&kcl::Triangle { v: **v, flag: 0 }, c[0], c[2]).is_some_and(|y| (y - c[1]).abs() < 5.0));
            assert!(hit.is_none(), "curb face {i} at {c:.0?} is Rescue: {hit:.0?}");
        }
        // The grass inside stays Rescue: only the curb faces leave the Wii's rescue beds.
        let palms: Vec<_> = k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
        let route = offtrack::Track::new(&k, &tris).route().to_vec();
        let beds = rescue_floors(&tris, &palms, &route);
        let kept = pickup_floors(&tris, &palms, &route, &on_curb);
        assert_eq!(kept.len(), beds.difference(&on_curb).count());
        assert!(beds.intersection(&on_curb).count() >= 20, "the curbs were never Rescue");
        // The planter beside the start straight: a curb strip at z 22659-22759, grass behind it.
        let face_at = |x: f64, z: f64| (0..tris.len()).find(|&i| facing_up(&tris[i].v) > 0.7 && height_at(&tris[i], x, z).is_some_and(|y| (y - 1100.0).abs() < 1.0));
        let (curb, grass) = (face_at(0.0, 22709.0).unwrap(), face_at(0.0, 23700.0).unwrap());
        assert!(on_curb.contains(&curb) && !kept.contains(&curb));
        assert!(kept.contains(&grass) && !on_curb.contains(&grass));
    }

    #[test]
    fn without_divider_strips_drops_bar_and_keeps_other_markings() {
        // Bar occupies u in [0.11, 0.89], v in [0.373, 0.459] (matches sh_road_line).
        let bar = [29.0 / 256.0, 227.0 / 256.0, 191.0 / 512.0, 235.0 / 512.0];
        let mut pos = vec![];
        let mut uvs = vec![];
        let mut idx = vec![];
        let mut add_quad = |x: f64, u0: f64, u1: f64, v0: f64, v1: f64| {
            let b = pos.len() as u32;
            pos.extend([[x, 0.0, 0.0], [x + 10.0, 0.0, 0.0], [x + 10.0, 0.0, 10.0], [x, 0.0, 10.0]]);
            uvs.extend([[u0, v0], [u1, v0], [u1, v1], [u0, v1]]);
            idx.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
        };
        // Repeating strip across positive/negative U and V.
        add_quad(0.0, -4.0, 13.0, 15.002, 15.494);
        // Strip with negative V repeat.
        add_quad(20.0, -8.0, 12.0, -1.003, -0.506);
        // Triangle sampling only the dark-brown lower border of the bar.
        add_quad(40.0, 0.2, 0.8, 0.44, 0.49);
        // Curved road arrow in the lower half of the texture.
        add_quad(60.0, 2.0, 3.0, 0.502, 1.000);
        // Non-divider marking beside the bar's U range.
        add_quad(80.0, 0.0, 0.08, 0.375, 0.457);
        // Degenerate zero-area triangle crossing the bar's V span.
        let d = pos.len() as u32;
        pos.extend([[100.0, 0.0, 0.0], [100.0, 0.0, 5.0], [100.0, 0.0, 10.0]]);
        uvs.extend([[10.01, 4.001], [10.01, 4.387], [10.01, 4.495]]);
        idx.extend([d, d + 1, d + 2]);

        let kept = without_divider_strips(&pos, &uvs, &idx, bar);
        assert_eq!(kept.len(), 12, "only the arrow and non-divider quads should remain");
        let kept_xs: Vec<i64> = kept.chunks_exact(3).map(|t| pos[t[0] as usize][0].round() as i64).collect();
        assert_eq!(kept_xs, vec![60, 60, 80, 80]);
    }

    #[test]
    fn parking_divider_strips_leave_the_course_model() {
        let (Some(dir), Some(romfs)) = (wii_course_dir(), crate::stage_ui::tests::romfs()) else { return };
        let course = brres::load(&fs::read(dir.join("course_model.brres")).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let bar = divider_bar_uv(&course).expect("yellow divider bar in sh_road_line");

        let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-strip-yellow");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("CmnObj_Test.CmnObj_Test_A.bfres");
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let args: Vec<String> = vec![
            path(&dir.join("course_model.brres")),
            path(&out),
            "CmnObj_Test".into(),
            "CmnObj_Test_A".into(),
            "--kmp".into(),
            path(&dir.join("course.kmp")),
            "--romfs".into(),
            path(&romfs),
        ];
        model(&args).unwrap();
        let built = mkwtrack::bfres::load_model(&fs::read(&out).unwrap()).unwrap();
        fs::remove_dir_all(&out_dir).unwrap();

        let start = k.start().unwrap();
        let place = |p: [f64; 3]| [0, 1, 2].map(|i| (p[i] - start[i]) * SCALE[i]);
        let strip_rails: Vec<rails::Rail> = rails::all(&course, &rails::triangles(&course), &k, None, true, false)
            .into_iter()
            .filter(|r| r.kind == rails::Kind::Strip)
            .collect();
        assert!(!strip_rails.is_empty(), "expected parking-lot Kind::Strip rails");

        let road_line_tris: Vec<([[f64; 3]; 3], [[f64; 2]; 3])> = built
            .parts
            .iter()
            .filter(|p| p.material.starts_with(ROAD_LINE_MAT))
            .flat_map(|p| {
                p.indices.chunks_exact(3).map(move |t| {
                    (
                        [0, 1, 2].map(|i| p.positions[t[i] as usize].map(|x| x as f64)),
                        [0, 1, 2].map(|i| p.uvs[t[i] as usize].map(|x| x as f64)),
                    )
                })
            })
            .collect();

        // No built z_road_line_m triangle samples the yellow divider bar.
        for &(pos, uv) in &road_line_tris {
            assert!(!tri_hits_divider_bar(pos, uv, bar), "divider bar triangle remained with uvs {uv:.3?} at {pos:.1?}");
        }

        // No built z_road_line_m triangle lies under any Kind::Strip rail.
        for r in &strip_rails {
            for seg in r.points.windows(2) {
                let (a, b) = (place(seg[0]), place(seg[1]));
                let len = (b[0] - a[0]).hypot(b[2] - a[2]);
                let steps = (len / 0.5).ceil().max(1.0) as usize;
                for s in 0..=steps {
                    let t = s as f64 / steps as f64;
                    let q = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
                    for &(pos, _) in &road_line_tris {
                        let d = xz_distance_to_triangle(pos, [q[0], q[2]]);
                        assert!(d >= 0.5, "{}: z_road_line_m triangle at {:.1?} is only {d:.2} m from rail sample {q:.1?}", r.label, pos);
                    }
                }
            }
        }

        // Non-divider z_road_line_m markings (the five curved road arrows) stay intact, while
        // every divider-bar face from the source model is gone.
        let is_arrow_uv = |uv: [[f64; 2]; 3]| {
            let v_lo = uv.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
            let v_hi = uv.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
            let k = v_lo.floor();
            v_lo - k >= 0.49 && v_hi - k <= 1.01
        };
        let mut src_bar_tris = 0usize;
        let mut src_arrow_centres = vec![];
        for m in &course.models {
            for d in &m.draws {
                if m.materials[d.mat_id as usize].name != ROAD_LINE_MAT {
                    continue;
                }
                let obj = &m.objects[d.obj_id as usize];
                let albedo_uvs = if obj.has_uv1 && uv_span(&obj.uv1) > uv_span(&obj.uvs) { &obj.uv1 } else { &obj.uvs };
                for t in obj.indices.chunks_exact(3) {
                    let pos = [0, 1, 2].map(|i| obj.positions[t[i] as usize]);
                    let uv = [0, 1, 2].map(|i| albedo_uvs[t[i] as usize]);
                    if tri_hits_divider_bar(pos, uv, bar) {
                        src_bar_tris += 1;
                    }
                    if is_arrow_uv(uv) {
                        let v = pos.map(place);
                        src_arrow_centres.push([0, 1, 2].map(|a| (v[0][a] + v[1][a] + v[2][a]) / 3.0));
                    }
                }
            }
        }
        assert!(src_bar_tris >= 60, "expected parking-lot divider bar faces in source course, found {src_bar_tris}");
        assert_eq!(src_arrow_centres.len(), 10, "expected 5 curved arrow quads (10 triangles) in source course");
        let built_arrow_centres: Vec<[f64; 3]> = road_line_tris
            .iter()
            .filter(|&&(_, uv)| is_arrow_uv(uv))
            .map(|&(pos, _)| [0, 1, 2].map(|a| (pos[0][a] + pos[1][a] + pos[2][a]) / 3.0))
            .collect();
        assert_eq!(built_arrow_centres.len(), src_arrow_centres.len(), "built arrow triangle count changed");
        assert!(road_line_tris.len() + src_bar_tris == 84, "unexpected built z_road_line_m count: {} kept, {} dropped", road_line_tris.len(), src_bar_tris);
        for c in &src_arrow_centres {
            assert!(
                built_arrow_centres.iter().any(|b| (0..3).map(|a| (b[a] - c[a]).powi(2)).sum::<f64>().sqrt() < 0.05),
                "missing arrow triangle near {c:.2?}"
            );
        }
    }

    #[test]
    fn railing_3d_replaces_2d_quads_and_leaves_spiral_walls_untouched() {
        // Synthetic 1-tier short railing, 2-tier sloped stair railing, and a spiral perforated wall.
        let th = 512.0;
        let positions = vec![
            // Short 1-tier boardwalk quad: x 0..20 m, y 0..1.8 m, z 0.
            [0.0, 1.8, 0.0],
            [20.0, 1.8, 0.0],
            [0.0, 0.0, 0.0],
            [20.0, 0.0, 0.0],
            // Tall 2-tier sloped stair quad: x 30..45 m, rises from y 0..4.4 m to y 2..6.4 m.
            [30.0, 4.4, 0.0],
            [45.0, 6.4, 0.0],
            [30.0, 0.0, 0.0],
            [45.0, 2.0, 0.0],
            // Spiral wall quad: rows 196..308 (must remain untouched).
            [0.0, 4.0, 10.0],
            [10.0, 4.0, 10.0],
            [0.0, 0.0, 10.0],
            [10.0, 0.0, 10.0],
        ];
        let uvs = vec![
            [0.0, 0.5 / th],
            [1.0, 0.5 / th],
            [0.0, 71.5 / th],
            [1.0, 71.5 / th],
            [0.0, -0.5 / th],
            [1.5, -0.5 / th],
            [0.0, 127.5 / th],
            [1.5, 127.5 / th],
            [0.0, 196.0 / th],
            [1.0, 196.0 / th],
            [0.0, 308.0 / th],
            [1.0, 308.0 / th],
        ];
        let indices = vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7, 8, 9, 10, 10, 9, 11];
        let (kept, rail_tris) = split_railing_tris(&indices, &uvs, th);
        assert_eq!(kept, vec![8, 9, 10, 10, 9, 11], "spiral wall stays untouched");
        assert_eq!(rail_tris.len(), 12, "both railing quads extracted");

        let (rp, rn, ruv, ridx) = build_railing_3d(&positions, &uvs, &rail_tris, th, [false; 2], &[]);
        assert!(!ridx.is_empty());
        assert_eq!(rp.len(), rn.len());
        assert_eq!(rp.len(), ruv.len());
        for (&p, (&n, &uv)) in rp.iter().zip(rn.iter().zip(&ruv)) {
            assert!(p.iter().all(|v| v.is_finite()));
            let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((nl - 1.0).abs() < 1e-4, "non-unit normal {n:?}");
            assert!(uv[0].is_finite() && uv[1].is_finite());
            let row = uv[1] * th;
            assert!((3.0..=126.0).contains(&row), "UV row {row:.1} outside railing bands");
        }
        // Every triangle has positive area and outward winding matching its vertex normals.
        for tri in ridx.chunks_exact(3) {
            let v = [0, 1, 2].map(|k| rp[tri[k] as usize]);
            let gn = face_normal(v[0], v[1], v[2]);
            let avg = [0, 1, 2].map(|a| (rn[tri[0] as usize][a] + rn[tri[1] as usize][a] + rn[tri[2] as usize][a]) / 3.0);
            let d = gn[0] * avg[0] + gn[1] * avg[1] + gn[2] * avg[2];
            assert!(d > 0.3, "inverted triangle winding: geom={gn:?} avg_n={avg:?} dot={d:.3}");
        }
        // 3D thickness in Z on both railings, and top of boardwalk bar sits flush at y = 1.8 m.
        let z_min = rp.iter().map(|p| p[2]).fold(f64::MAX, f64::min);
        let z_max = rp.iter().map(|p| p[2]).fold(f64::MIN, f64::max);
        assert!(z_max - z_min > 0.5, "railing has 3D depth: {z_min:.3}..{z_max:.3}");
        let board_y_max = rp.iter().filter(|p| p[0] < 25.0).map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!((board_y_max - 1.8).abs() < 1e-4, "boardwalk bar top {board_y_max:.4} != 1.8");
    }

    #[test]
    fn coconut_mall_railings_convert_all_23_components_to_3d() {
        let Some(dir) = wii_course_dir() else { return };
        let course = brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap();
        let m = &course.models[0];
        let d = m.draws.iter().find(|d| m.materials[d.mat_id as usize].name == "fence_m").unwrap();
        let obj = &m.objects[d.obj_id as usize];
        let th = course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
        let positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| [p[0] * SCALE[0], p[1] * SCALE[1], p[2] * SCALE[2]]).collect();
        let (kept, rail_tris) = split_railing_tris(&obj.indices, &obj.uvs, th);
        // All 115 railing quads (230 tris) are extracted; spiral walls, flowers and buildings stay.
        assert_eq!(rail_tris.len() / 3, 230, "expected 230 railing tris");
        assert_eq!(kept.len() / 3, obj.indices.len() / 3 - 230, "all non-railing tris kept");
        // No spiral wall face (rows 196..308) was removed.
        let kept_spiral = kept
            .chunks_exact(3)
            .filter(|t| t.iter().all(|&i| (190.0..=312.0).contains(&(obj.uvs[i as usize][1] * th).rem_euclid(th))))
            .count();
        assert_eq!(kept_spiral, 1854, "spiral perforated walls untouched");

        let (rp, rn, ruv, ridx) = build_railing_3d(&positions, &obj.uvs, &rail_tris, th, [false; 2], &[]);
        assert!(ridx.len() / 3 > 5000, "3D railings generated {} tris", ridx.len() / 3);
        for (&p, (&n, &uv)) in rp.iter().zip(rn.iter().zip(&ruv)) {
            assert!(p.iter().all(|v| v.is_finite()));
            let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((nl - 1.0).abs() < 1e-4, "non-unit normal {n:?}");
            let row = uv[1] * th;
            assert!((3.0..=126.0).contains(&row), "UV row {row:.1} out of opaque railing bands");
        }
        for tri in ridx.chunks_exact(3) {
            let v = [0, 1, 2].map(|k| rp[tri[k] as usize]);
            let gn = face_normal(v[0], v[1], v[2]);
            let avg = [0, 1, 2].map(|a| (rn[tri[0] as usize][a] + rn[tri[1] as usize][a] + rn[tri[2] as usize][a]) / 3.0);
            let d = gn[0] * avg[0] + gn[1] * avg[1] + gn[2] * avg[2];
            assert!(d > 0.3, "inverted winding in course 3D railing: dot={d:.3}");
        }
    }

    /// The post rings of a built railing (the only vertices on rows 28 and 50), grouped by
    /// plan position: (x, z, lowest y, highest y).
    fn railing_posts(rp: &[[f64; 3]], ruv: &[[f64; 2]], th: f64) -> Vec<(f64, f64, f64, f64)> {
        let mut posts: Vec<(f64, f64, f64, f64)> = vec![];
        for (p, uv) in rp.iter().zip(ruv) {
            let row = uv[1] * th;
            if (row - 28.0).abs() > 1e-6 && (row - 50.0).abs() > 1e-6 {
                continue;
            }
            match posts.iter_mut().find(|q| (q.0 - p[0]).hypot(q.1 - p[2]) < 0.6) {
                Some(q) => {
                    q.2 = q.2.min(p[1]);
                    q.3 = q.3.max(p[1]);
                }
                None => posts.push((p[0], p[2], p[1], p[1])),
            }
        }
        posts
    }

    #[test]
    fn railing_lift_ramps_the_top_bar_and_posts_but_not_the_floor() {
        let th = 512.0;
        // One 1-tier railing quad: x 0..40 m, top 1.8 m, bottom on the floor at 0.
        let positions = vec![[0.0, 1.8, 0.0], [40.0, 1.8, 0.0], [0.0, 0.0, 0.0], [40.0, 0.0, 0.0]];
        let uvs = vec![[0.0, 0.5 / th], [1.0, 0.5 / th], [0.0, 71.5 / th], [1.0, 71.5 / th]];
        let tris = vec![0, 1, 2, 2, 1, 3];
        let lift = rails::RailingLift { end: [0.0, 1.8, 0.0], dir: [1.0, 0.0, 0.0], rise: 2.0, run: 20.0, reach: 0.5 };
        let (rp, rn, ruv, ridx) = build_railing_3d(&positions, &uvs, &tris, th, [false; 2], &[lift]);
        assert!(rp.iter().zip(&rn).all(|(p, n)| p.iter().all(|v| v.is_finite()) && ((n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() - 1.0).abs() < 1e-4));
        assert!(ridx.iter().all(|&i| (i as usize) < rp.len()));
        let top_near = |x0: f64, x1: f64| rp.iter().filter(|p| (x0..=x1).contains(&p[0])).map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!((top_near(-0.5, 0.01) - 3.8).abs() < 1e-3, "bar top at the lifted end {:.3}", top_near(-0.5, 0.01));
        assert!((top_near(21.0, 41.0) - 1.8).abs() < 1e-3, "bar top past the ramp {:.3}", top_near(21.0, 41.0));
        let floor = rp.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
        assert!(floor.abs() < 1e-3, "the bottom bar stays on the floor, lowest point {floor:.3}");
        let posts = railing_posts(&rp, &ruv, th);
        assert!(posts.len() >= 3, "{} posts", posts.len());
        for &(x, _, lo, hi) in &posts {
            let top = 1.8 + lift.at([x, 1.8, 0.0]);
            assert!(lo < 0.3, "post at x {x:.1} m floats {lo:.2} m above the floor");
            assert!(hi < top && hi > top - 0.5, "post at x {x:.1} m tops out at {hi:.2} m under a bar top of {top:.2} m");
        }
        assert!(posts.iter().any(|p| p.0 < 1.0 && p.3 > 3.2), "the end post climbs with the ramp");
    }

    #[test]
    fn coconut_mall_boardwalk_railing_meets_the_spiral_pipe() {
        let Some(dir) = wii_course_dir() else { return };
        let course = brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap();
        let k = kmp::parse(&fs::read(dir.join("course.kmp")).unwrap()).unwrap();
        let tris = rails::triangles(&course);
        let wii_lifts = rails::railing_lifts(&tris);
        assert_eq!(wii_lifts.len(), 1);
        let scale = |p: [f64; 3]| [p[0] * SCALE[0], p[1] * SCALE[1], p[2] * SCALE[2]];
        let lifts: Vec<rails::RailingLift> = wii_lifts.iter().map(|l| l.moved(scale, |d| d, SCALE[0])).collect();
        let end = lifts[0].end;
        // The spiral's rail rides its pipe top, 2 * PIPE_RADIUS over the wall top it starts on.
        let spiral = rails::spirals(&tris, &k).into_iter().find(|s| s.inner.first().is_some_and(|p| (p[0] * SCALE[0] - end[0]).hypot(p[2] * SCALE[2] - end[2]) < 0.1)).unwrap();
        let ride = spiral.inner[0][1] * SCALE[1] + 2.0 * rails::PIPE_RADIUS;

        let m = &course.models[0];
        let d = m.draws.iter().find(|d| m.materials[d.mat_id as usize].name == "fence_m").unwrap();
        let obj = &m.objects[d.obj_id as usize];
        let th = course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
        let positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| scale(p)).collect();
        let (_, rail_tris) = split_railing_tris(&obj.indices, &obj.uvs, th);
        let (rp, _, ruv, _) = build_railing_3d(&positions, &obj.uvs, &rail_tris, th, [false; 2], &lifts);
        let near = |p: &[f64; 3], r: f64| (p[0] - end[0]).hypot(p[2] - end[2]) <= r;
        let bar_top = rp.iter().filter(|p| near(p, 0.5)).map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!((bar_top - ride).abs() <= 0.03, "bar top {bar_top:.3} m vs the spiral's ride {ride:.3} m");

        let rail = rails::handrails(&tris).into_iter().find(|r| r.points.iter().any(|p| near(&scale(*p), 0.5))).unwrap();
        let rail_end = rail.points.iter().map(|p| scale(*p)).find(|p| near(p, 0.5)).unwrap();
        assert!((rail_end[1] - bar_top).abs() <= 0.03, "grind rail end {:.3} m vs bar top {bar_top:.3} m", rail_end[1]);

        // Every post along the ramp still stands on the boardwalk floor.
        let floor = rail_tris.iter().map(|&i| positions[i as usize]).filter(|p| near(p, lifts[0].run)).map(|p| p[1]).fold(f64::MAX, f64::min);
        let ramp_posts: Vec<_> = railing_posts(&rp, &ruv, th).into_iter().filter(|p| near(&[p.0, end[1], p.1], lifts[0].run)).collect();
        assert!(!ramp_posts.is_empty());
        for (x, z, lo, hi) in ramp_posts {
            assert!(lo - floor < 0.3, "post at ({x:.1}, {z:.1}) floats {:.2} m over the floor", lo - floor);
            assert!(hi > floor + 1.0, "post at ({x:.1}, {z:.1}) is {:.2} m tall", hi - lo);
        }
    }

    /// Through every cut corner the top of the railing's top bar runs within 3 cm of its grind
    /// rail, both ways: each point of the rail lies on the bar's top, and each point of the bar's
    /// top on the rail.
    #[test]
    fn railing_top_bars_follow_their_rails_round_the_cut_corners() {
        let Some(dir) = wii_course_dir() else { return };
        let course = brres::load(&fs::read(dir.join(crate::chevron::COURSE_MODEL)).unwrap()).unwrap();
        let tris = rails::triangles(&course);
        let scale = |p: [f64; 3]| [p[0] * SCALE[0], p[1] * SCALE[1], p[2] * SCALE[2]];
        let lifts: Vec<rails::RailingLift> = rails::railing_lifts(&tris).iter().map(|l| l.moved(scale, |d| d, SCALE[0])).collect();
        let m = &course.models[0];
        let d = m.draws.iter().find(|d| m.materials[d.mat_id as usize].name == "fence_m").unwrap();
        let obj = &m.objects[d.obj_id as usize];
        let th = course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
        let positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| scale(p)).collect();
        let (_, rail_tris) = split_railing_tris(&obj.indices, &obj.uvs, th);
        let (rp, _, ruv, _) = build_railing_3d(&positions, &obj.uvs, &rail_tris, th, [false; 2], &lifts);
        // The top bar's top line: each ring's first and last vertex sit on top, two rings a segment.
        let tops: Vec<[f64; 3]> = rp.iter().zip(&ruv).filter(|(_, uv)| (uv[1] * th - 4.0).abs() < 1e-6).map(|(p, _)| *p).collect();
        assert_eq!(tops.len() % 4, 0);
        let bar: Vec<[[f64; 3]; 2]> = tops.chunks_exact(4).map(|c| [c[0], c[2]]).collect();
        let to_seg = |p: [f64; 3], s: [[f64; 3]; 2]| {
            let ab = r_sub(s[1], s[0]);
            let t = (r_dot(r_sub(p, s[0]), ab) / r_dot(ab, ab).max(1e-12)).clamp(0.0, 1.0);
            r_len(r_sub(p, r_add(s[0], r_mul(ab, t))))
        };
        let near = |p: [f64; 3], segs: &[[[f64; 3]; 2]]| segs.iter().map(|s| to_seg(p, *s)).fold(f64::MAX, f64::min);
        let turn = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| {
            let (u, v) = (r_unit([b[0] - a[0], 0.0, b[2] - a[2]]), r_unit([c[0] - b[0], 0.0, c[2] - b[2]]));
            r_dot(u, v).clamp(-1.0, 1.0).acos().to_degrees()
        };
        let rides: Vec<Vec<[f64; 3]>> = rails::handrails(&tris).iter().map(|r| r.points.iter().map(|p| scale(*p)).collect()).collect();
        let ride_segs: Vec<[[f64; 3]; 2]> = rides.iter().flat_map(|r| r.windows(2).map(|w| [w[0], w[1]])).collect();
        let (mut corners, mut checked, mut bad) = (vec![], 0, vec![]);
        let lift = |p: [f64; 3]| lifts.iter().map(|l| l.at(p)).sum::<f64>();
        for (r, ride) in rides.iter().enumerate() {
            for w in ride.windows(3).filter(|w| turn(w[0], w[1], w[2]) >= 20.0) {
                corners.push(w[1]);
                // Every 10 cm of the rail within 5 m of the corner.
                for s in ride.windows(2).filter(|s| r_plan_dist(s[0], w[1]).min(r_plan_dist(s[1], w[1])) < 5.0) {
                    let k = (r_len(r_sub(s[1], s[0])) / 0.1).ceil().max(1.0) as usize;
                    for j in 0..=k {
                        let p = r_lerp(s[0], s[1], j as f64 / k as f64);
                        if r_plan_dist(p, w[1]) < 5.0 {
                            let off = near(p, &bar);
                            if off > 0.03 {
                                bad.push(format!("railing {r}: the top bar runs {off:.3} m off the rail at {p:.2?}, {:.2} m from its cut, lifted {:.2} m", r_plan_dist(p, w[1]), lift(p)));
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        for p in tops.iter().filter(|p| corners.iter().any(|c| r_plan_dist(**p, *c) < 5.0)) {
            let off = near(*p, &ride_segs);
            if off > 0.03 {
                bad.push(format!("the top bar at {p:.2?} runs {off:.3} m off the rail, lifted {:.2} m", lift(*p)));
            }
        }
        bad.dedup();
        assert!(bad.is_empty(), "{} points off:\n{}", bad.len(), bad[..bad.len().min(30)].join("\n"));
        println!("{} cut corners, {checked} rail points on the bar", corners.len());
        assert!(corners.len() >= 20 && checked > 1000);
    }

    /// At every octagonal (chamfered) railing corner, the middle bar, bottom bar, vertical posts
    /// and wall collision all follow the 45-degree bevel instead of leaving an open gap under the
    /// top bar or stranding lower bars in the old square corner.
    #[test]
    fn octagonal_railing_corners_have_full_bars_posts_and_collision() {
        // 1. Synthetic 2-tier 90-degree corner: (0, 0) -> (20, 0) -> (20, 20), 3 m tall.
        let th = 512.0;
        let positions = vec![
            [0.0, 3.0, 0.0], [20.0, 3.0, 0.0], [0.0, 0.0, 0.0], [20.0, 0.0, 0.0],
            [20.0, 3.0, 0.0], [20.0, 3.0, 20.0], [20.0, 0.0, 0.0], [20.0, 0.0, 20.0],
        ];
        let uvs = vec![
            [0.0, 0.5 / th], [4.0, 0.5 / th], [0.0, 127.5 / th], [4.0, 127.5 / th],
            [4.0, 0.5 / th], [8.0, 0.5 / th], [4.0, 127.5 / th], [8.0, 127.5 / th],
        ];
        let tris = vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7];
        let (rp, _, ruv, ridx) = build_railing_3d(&positions, &uvs, &tris, th, [false; 2], &[]);
        // No vertex left stranded in the old square corner (20, 0).
        let old_corner_gap = rp.iter().map(|p| (p[0] - 20.0).hypot(p[2])).fold(f64::MAX, f64::min);
        assert!(old_corner_gap > 1.2, "3D railing left geometry {old_corner_gap:.2} m from the old square corner");
        // Top, middle and bottom bar meshes all cross the 45-degree bevel midpoint (18.5, 1.5).
        let bar_hits = |y: f64, row_lo: f64, row_hi: f64| {
            let probe = [18.5, y, 1.5];
            ridx.chunks_exact(3).any(|c| {
                let rows_ok = c.iter().all(|&i| (row_lo..=row_hi).contains(&(ruv[i as usize][1] * th)));
                rows_ok && point_tri_gap(probe, &[rp[c[0] as usize], rp[c[1] as usize], rp[c[2] as usize]]) < 0.45
            })
        };
        assert!(bar_hits(2.7, 3.0, 23.0), "top bar missing at bevel midpoint");
        assert!(bar_hits(1.5, 55.0, 70.0), "middle bar missing at bevel midpoint");
        assert!(bar_hits(0.2, 117.0, 126.0), "bottom bar missing at bevel midpoint");
        // Posts stand at both bevel ends (17, 0) and (20, 3) and at the midpoint (18.5, 1.5).
        let posts = railing_posts(&rp, &ruv, th);
        for (label, px, pz) in [("start", 17.0, 0.0), ("mid", 18.5, 1.5), ("end", 20.0, 3.0)] {
            assert!(posts.iter().any(|&(x, z, _, _)| (x - px).hypot(z - pz) < 0.5), "missing post at bevel {label} ({px}, {pz}), posts={posts:?}");
        }

        // 2. Real Coconut Mall course: no 3D railing bar or post lies off its chamfered rail,
        // and every chamfered bevel has solid wall or climb collision under it.
        let Some(s) = stage_build() else { return };
        let tris = rails::triangles(&s.course);
        let lifts: Vec<rails::RailingLift> = rails::railing_lifts(&tris).iter().map(|l| l.moved(|p| s.pose.world(p), |d| d, SCALE[1])).collect();
        let m = &s.course.models[0];
        let d = m.draws.iter().find(|d| m.materials[d.mat_id as usize].name == "fence_m").unwrap();
        let obj = &m.objects[d.obj_id as usize];
        let th = s.course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
        let world_pos: Vec<[f64; 3]> = obj.positions.iter().map(|&p| s.pose.world(p)).collect();
        let (_, rail_tris) = split_railing_tris(&obj.indices, &obj.uvs, th);
        let (rp, _, _, _) = build_railing_3d(&world_pos, &obj.uvs, &rail_tris, th, [false; 2], &lifts);
        let ride_lines: Vec<Vec<[f64; 3]>> = s.rails.iter().filter(|r| r.kind == rails::Kind::Handrail).map(|r| r.points.iter().map(|&p| s.pose.world(p)).collect()).collect();
        let worst_off = rp
            .iter()
            .map(|&p| ride_lines.iter().map(|l| nearest_in_plan(l, p).0).fold(f64::MAX, f64::min))
            .fold(0.0_f64, f64::max);
        assert!(worst_off < 0.6, "3D railing vertex lies {worst_off:.2} m in plan from its chamfered rail");

        let grid = TriGrid::new(&s.built);
        let in_climb = rails::climbs_clear(&s.climbs);
        let quads = extract_railing_quads(&world_pos, &obj.uvs, &rail_tris, th);
        let mut bevels = 0usize;
        for (chain, is_closed) in chain_railing_quads(&quads) {
            let n = chain.len();
            let mut top_pts = Vec::with_capacity(n + 1);
            let mut bot_pts = Vec::with_capacity(n + 1);
            top_pts.push(chain[0].top[0]);
            bot_pts.push(chain[0].bot[0]);
            for q in &chain {
                top_pts.push(q.top[1]);
                bot_pts.push(q.bot[1]);
            }
            if is_closed {
                top_pts[n] = top_pts[0];
                bot_pts[n] = bot_pts[0];
            }
            let line = rails::chamfered(&top_pts, 1.0);
            for w in line.windows(2) {
                let mid = r_lerp(w[0], w[1], 0.5);
                if nearest_in_plan(&top_pts, mid).0 <= 0.05 {
                    continue;
                }
                let (_, i, t) = nearest_in_plan(&top_pts, mid);
                let h = (r_lerp(top_pts[i], top_pts[i + 1], t)[1] - r_lerp(bot_pts[i], bot_pts[i + 1], t)[1]).max(0.0);
                let probe = [mid[0], mid[1] - 0.5 * h, mid[2]];
                if !in_climb(probe) {
                    let lo = probe.map(|c| c - 0.15);
                    let hi = probe.map(|c| c + 0.15);
                    let gap = grid.near(lo, hi).into_iter().map(|idx| point_tri_gap(probe, &s.built[idx].v)).fold(f64::MAX, f64::min);
                    assert!(gap <= 0.1, "chamfer bevel midpoint {probe:.2?} has no wall collision within 0.1 m (gap {gap:.2} m)");
                }
                bevels += 1;
            }
        }
        println!("{bevels} chamfered railing bevels verified (max 3D bar plan offset {worst_off:.3} m)");
        assert!(bevels >= 10, "only {bevels} chamfered bevels found");
    }
}

/// Height of the grass ground in Wii units: 40 below the parking lot floor (1010), so the lot
/// sits on it with no gap at its edges and no z-fighting.
pub(crate) const GROUND_Y: f64 = 970.0;
/// How far over the grass ground a floor hides it from karts, in Wii units: 1.2 m leaves no
/// room for a kart under it.
const GROUND_COVER: f64 = 100.0;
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
pub(crate) fn ground_rects(kcl_tris: &[kcl::Triangle]) -> Vec<[f64; 4]> {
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

/// The upward share of a normal below which a Wii road, off-road or boost face is a wall: steeper
/// than about 73 degrees.
const STEEP_FLOOR: f64 = 0.3;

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

/// The Wii parking-lot markings material and texture.
const ROAD_LINE_MAT: &str = "z_road_line_m";
const ROAD_LINE_TEX: &str = "sh_road_line";

/// The yellow divider bar's opaque rectangle `[u0, u1, v0, v1]` in `ROAD_LINE_TEX` UV units.
/// Starts from `rails::strip_bar` (yellow and orange rows) and expands vertically across
/// contiguous opaque rows inside `[u0, u1]` to cover its dark lower border, padded by one texel
/// vertically against bilinear bleed.
fn divider_bar_uv(course: &brres::Brres) -> Option<[f64; 4]> {
    let bar = rails::strip_bar(course)?;
    let tex = course.textures.get(ROAD_LINE_TEX)?;
    let (w, h) = (tex.width as usize, tex.height as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let (x0, x1) = ((bar[0].floor().max(0.0) as usize).min(w), (bar[1].ceil().max(0.0) as usize).min(w));
    let opaque_row = |y: usize| (x0..x1).any(|x| tex.rgba[(y * w + x) * 4 + 3] > 128);
    let mut y0 = (bar[2].floor().max(0.0) as usize).min(h.saturating_sub(1));
    let mut y1 = (bar[3].ceil().max(0.0) as usize).min(h);
    while y0 > 0 && opaque_row(y0 - 1) {
        y0 -= 1;
    }
    while y1 < h && opaque_row(y1) {
        y1 += 1;
    }
    let y0 = y0.saturating_sub(1);
    let y1 = (y1 + 1).min(h);
    Some([bar[0] / w as f64, bar[1] / w as f64, y0 as f64 / h as f64, y1 as f64 / h as f64])
}

/// Clip a convex 2D polygon to the half-plane `a * u + b * v <= c`.
fn clip_uv(poly: &[[f64; 2]], a: f64, b: f64, c: f64) -> Vec<[f64; 2]> {
    let inside = |p: [f64; 2]| a * p[0] + b * p[1] <= c + 1e-9;
    let mut out = vec![];
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        if inside(p) {
            out.push(p);
        }
        if inside(p) != inside(q) {
            let (fp, fq) = (a * p[0] + b * p[1] - c, a * q[0] + b * q[1] - c);
            let t = fp / (fp - fq);
            out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
        }
    }
    out
}

/// Area of a 2D polygon in UV units squared.
fn uv_area(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let twice: f64 = (0..poly.len())
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    0.5 * twice.abs()
}

/// Whether triangle `tri_uv` overlaps any tile repeat `(ku, kv)` of UV box `bar = [u0, u1, v0, v1]`.
/// Degenerate zero-area triangles match when their V span crosses any repeat of `[v0, v1]`.
fn tri_hits_divider_bar(tri_pos: [[f64; 3]; 3], tri_uv: [[f64; 2]; 3], bar: [f64; 4]) -> bool {
    let v_lo = tri_uv.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
    let v_hi = tri_uv.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
    let kv0 = (v_lo - bar[3]).floor() as i64;
    let kv1 = (v_hi - bar[2]).ceil() as i64;
    if face_normal(tri_pos[0], tri_pos[1], tri_pos[2]) == [0.0; 3] || uv_area(&tri_uv) <= 1e-12 {
        return (kv0..=kv1).any(|kv| v_hi >= bar[2] + kv as f64 && v_lo <= bar[3] + kv as f64);
    }
    for kv in kv0..=kv1 {
        let (v0, v1) = (bar[2] + kv as f64, bar[3] + kv as f64);
        if v_hi < v0 || v_lo > v1 {
            continue;
        }
        let mut band = clip_uv(&tri_uv, 0.0, -1.0, -v0);
        if band.len() >= 3 {
            band = clip_uv(&band, 0.0, 1.0, v1);
        }
        if band.len() < 3 {
            continue;
        }
        let u_lo = band.iter().map(|p| p[0]).fold(f64::MAX, f64::min);
        let u_hi = band.iter().map(|p| p[0]).fold(f64::MIN, f64::max);
        let ku0 = (u_lo - bar[1]).floor() as i64;
        let ku1 = (u_hi - bar[0]).ceil() as i64;
        for ku in ku0..=ku1 {
            let (u0, u1) = (bar[0] + ku as f64, bar[1] + ku as f64);
            let mut cell = clip_uv(&band, -1.0, 0.0, -u0);
            if cell.len() >= 3 {
                cell = clip_uv(&cell, 1.0, 0.0, u1);
            }
            if uv_area(&cell) > 1e-12 {
                return true;
            }
        }
    }
    false
}

/// Drop triangles of `ROAD_LINE_MAT` whose albedo UVs overlap the yellow divider bar, keeping
/// curved arrows and other non-divider markings.
fn without_divider_strips(positions: &[[f64; 3]], uvs: &[[f64; 2]], indices: &[u32], bar: [f64; 4]) -> Vec<u32> {
    indices
        .chunks_exact(3)
        .filter(|t| {
            let pos = [0, 1, 2].map(|i| positions[t[i] as usize]);
            let uv = [0, 1, 2].map(|i| uvs[t[i] as usize]);
            !tri_hits_divider_bar(pos, uv, bar)
        })
        .flatten()
        .copied()
        .collect()
}

/// The Wii palm tree's object id.
pub(crate) const PALM_GOBJ: u16 = 0x0145;
/// The Wii parasol's object id, and its model in `parasol.brres`.
const PARASOL_GOBJ: u16 = 0x0146;
const PARASOL_MODEL: &str = "parasol";
/// The Phive tag of the surface that bounces a kart up: see `phive_writer::CollisionTri`.
const TRAMPOLINE_TAG: u16 = 7;
/// The shop texture whose awning swatch, UV `AWNING_UV` (min, max) after wrapping, every shop
/// awning wears: pink on the left half, green on the right.
const AWNING_TEX: &str = "sh_shop";
const AWNING_UV: [[f64; 2]; 2] = [[0.5, 0.4995], [1.0, 0.5945]];
/// Where the swatch's green half starts. Sheets wholly in it are the upper level's green awnings.
const AWNING_GREEN_U: f64 = 0.75;
/// Whether the green awnings bounce karts too, not just the pink ones.
const GREEN_AWNINGS_BOUNCE: bool = true;
/// The least upward share of a face's normal for it to count as the top of an awning or a parasol.
/// Their tops face 0.86 up or more; the awnings' valances and the parasol's rim, 0.48 or less.
const TOP_FACING: f64 = 0.7;
/// How far, in Wii units, a Wii collision face may lie off an awning top and still be the same
/// surface. The Wii's item-road awning tops lie within a few units of the drawn ones.
const AWNING_KCL_REACH: f64 = 60.0;
/// The least width, in Wii units, of a prop's top for a kart to land on it as floor: 1.8 m.
/// Narrower tops, such as the parasol's legs and pole, are wall.
const LANDING_WIDTH: f64 = 150.0;
/// Palm trunk collision radius and height, in Wii units at scale 1.
const PALM_TRUNK: [f64; 2] = [70.0, 1400.0];
/// How far, in Wii units, a palm that cut the course stands clear of it once moved (1 m).
const PALM_CLEARANCE: f64 = 83.0;
/// How high over its floor, in Wii units, a face or a part of a palm must rise for the two to
/// count as cutting (1.8 m): below that are the planter rims and the trunk's foot.
const PALM_BASE_RISE: f64 = 150.0;
/// How far under its floor a palm's origin may sit, in Wii units (4.8 m). The Wii sinks them 1.9
/// to 3.5 m.
const PALM_ROOT: f64 = 400.0;
/// How a palm that cuts the course looks for a clear spot, in Wii units and degrees: turning about
/// Y in 15-degree steps up to 180 degrees, and stepping 0.3 m at a time out to 15 m in 32
/// directions, each step rising or falling at most 0.6 m.
const PALM_PUSH_STEP: f64 = 25.0;
const PALM_PUSH_MAX: f64 = 1250.0;
const PALM_PUSH_DIRS: usize = 32;
const PALM_STEP_REACH: f64 = 50.0;
const PALM_YAW_STEP: f64 = 15.0;
/// How near the enemy and item routes, in Wii units, a palm may be moved (12 m).
const PALM_ROUTE_GUARD: f64 = 1000.0;
/// The material name `palm_obstacles` gives the ramp ceiling.
const RAMP_CEILING: &str = "ramp_ceiling";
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

/// A glass face that light and sight pass through: skylights and shop windows. Flat glass near
/// the ground is the fountain floor and stays solid.
fn is_clear_glass(material: &str, v: [[f64; 3]; 3]) -> bool {
    material == "glass_m" && !(face_normal(v[0], v[1], v[2])[1].abs() > 0.5 && v.iter().any(|p| p[1] < GLASS_FLOOR_MAX_Y))
}

/// Whether a glass or painted-sky face is see-through glass rather than a solid surface.
fn draws_as_clear_glass(material: &str, v: [[f64; 3]; 3]) -> bool {
    is_clear_glass(material, v) || is_painted_sky(material, v)
}

/// How a glass or painted-sky face draws.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GlassKind {
    /// In `--glass-material` (Mt_Sun), with the clear tint.
    Clear,
    /// In `--floor-glass-material`, the painted sky at `GLASS_FLOOR_ALPHA`.
    Floor,
    /// A shop window (`shop_windows`): in `--floor-glass-material`, the clear tint at
    /// `GLASS_WINDOW_ALPHA`.
    Window,
    /// In the opaque course material, like the fountain floor.
    Solid,
}

/// How each of one material's faces draws (`wii` in Wii units, `placed` as the model places
/// them). Mt_Sun is a sun's material, a billboard (`drive_billboard_type` 2) that draws among the
/// far scenery (`drive_enable_render_far` 1): skylights show against the sky, but the glass ramp up
/// to the jump toward the THANK YOU arch vanished over the parking lot. So the glass floors karts
/// drive on (`glass_floors`), and the clear glass under them (the slab's sides and underside), take
/// the floor glass, which draws with the course. Shop windows vanished the same way into the
/// shops behind them, so they take that donor too.
fn glass_kinds(route: &[[f64; 3]], material: &str, wii: &[[[f64; 3]; 3]], placed: &[[[f64; 3]; 3]]) -> Vec<GlassKind> {
    let floors: Vec<usize> = if material == "glass_m" {
        glass_floors(route, wii).into_iter().enumerate().filter(|&(i, f)| f && is_clear_glass(material, placed[i])).map(|(i, _)| i).collect()
    } else {
        vec![]
    };
    let under_floor = |v: &[[f64; 3]; 3]| {
        let c = [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
        floors.iter().any(|&j| {
            let f = wii[j];
            let n = face_normal(f[0], f[1], f[2]);
            let plane_y = f[0][1] - (n[0] * (c[0] - f[0][0]) + n[2] * (c[2] - f[0][2])) / n[1];
            (plane_y - GLASS_UNDER_REACH..plane_y).contains(&c[1]) && xz_distance_to_triangle(f, [c[0], c[2]]) <= GLASS_EDGE_REACH
        })
    };
    let windows = if material == "glass_m" { shop_windows(placed) } else { vec![false; placed.len()] };
    (0..wii.len())
        .map(|i| {
            if !draws_as_clear_glass(material, placed[i]) {
                GlassKind::Solid
            } else if material == "glass_m" && (floors.contains(&i) || under_floor(&wii[i])) {
                GlassKind::Floor
            } else if windows[i] {
                GlassKind::Window
            } else {
                GlassKind::Clear
            }
        })
        .collect()
}

/// Which of `faces` (placed, in metres) are shop windows: upright sheets, faces joined across
/// shared edges, one storey tall (`SHOP_WINDOW_RISE`). The mall's outer windows rise two storeys,
/// and the balcony rails and display cases a few metres.
fn shop_windows(faces: &[[[f64; 3]; 3]]) -> Vec<bool> {
    let upright: Vec<bool> = faces.iter().map(|v| face_normal(v[0], v[1], v[2])[1].abs() < 0.5).collect();
    let shared = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| a.iter().filter(|p| b.iter().any(|q| (0..3).all(|k| (p[k] - q[k]).abs() < 0.02))).count();
    let mut sheet = vec![usize::MAX; faces.len()];
    let mut rise = vec![];
    for s in 0..faces.len() {
        if !upright[s] || sheet[s] != usize::MAX {
            continue;
        }
        let id = rise.len();
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        let mut stack = vec![s];
        sheet[s] = id;
        while let Some(i) = stack.pop() {
            for p in faces[i] {
                (lo, hi) = (lo.min(p[1]), hi.max(p[1]));
            }
            for j in 0..faces.len() {
                if upright[j] && sheet[j] == usize::MAX && shared(&faces[i], &faces[j]) >= 2 {
                    sheet[j] = id;
                    stack.push(j);
                }
            }
        }
        rise.push(hi - lo);
    }
    sheet.iter().map(|&id| id != usize::MAX && SHOP_WINDOW_RISE.contains(&rise[id])).collect()
}

/// Whether a `water_m` face (`v`, in Wii units) is the still Wii water in the middle of the second
/// fountain (`fountains`, GOBJ `0x000b` in KMP order): a ring of sheets round the centre column with
/// arcs falling out to 9 m. There Peach Beach's moving spray stands in for it. The first fountain
/// keeps its still water.
fn is_sprayed_fountain_water(fountains: &[[f64; 3]], v: [[f64; 3]; 3]) -> bool {
    let Some(p) = fountains.get(SPRAYED_FOUNTAIN) else { return false };
    let c = [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
    (c[0] - p[0]).hypot(c[2] - p[2]) <= FOUNTAIN_WATER_REACH && (c[1] - p[1]).abs() <= FOUNTAIN_WATER_RISE
}

/// The fountain, in KMP order, whose still water Peach Beach's spray replaces.
const SPRAYED_FOUNTAIN: usize = 1;
/// How far from a fountain's KMP point its still water reaches, across XZ and up or down, in Wii
/// units (12 m and 8 m). The water runs 2 to 9 m out and up to 5 m over the point.
const FOUNTAIN_WATER_REACH: f64 = 1000.0;
const FOUNTAIN_WATER_RISE: f64 = 667.0;

/// The flower and leaf cutout strip on the right edge of `sh_shop2` (512 by 1024): columns 435 to
/// 512, rows 635 to 1024 (the green leaf wraps past row 1024 by one texel).
const FLOWER_CUTOUT_TEX: &str = "sh_shop2";
const FLOWER_CUTOUT_U: f64 = 435.0 / 512.0;
const FLOWER_CUTOUT_V: f64 = 635.0 / 1024.0;
const FLOWER_CUTOUT_V_WRAP: f64 = 5.0 / 1024.0;
/// Distance in metres from a spiral wall rail within which `model` drops a flower cutout face.
const SPIRAL_FLOWER_CLEARANCE: f64 = 3.0;

/// The rails along each spiral ramp, in Wii units, matching `rails::all` with the Wii collision
/// in `kcl` (`rails::spiral_rails`), where the course has one.
fn spiral_wall_rails(course: &brres::Brres, k: &kmp::Kmp, kcl: &Path) -> Vec<Vec<[f64; 3]>> {
    let ground = fs::read(kcl).ok().and_then(|raw| kcl::parse(&raw).ok()).map(|t| rails::Ground::new(&t));
    let tris = rails::triangles(course);
    rails::spirals(&tris, k).iter().enumerate().flat_map(|(i, s)| rails::spiral_rails(i, s, &tris, ground.as_ref())).map(|r| r.points).collect()
}

/// The steepest a face on a spiral's halfpipe may face up and still be its wall (`tag_halfpipes`):
/// flatter faces are the road at its foot.
const HALFPIPE_FACING: f64 = 0.9;

/// Retags as `phive_writer::HPWALL_TAG` every road or wall face of `tris` (placed by `pose`)
/// standing on one of the `halfpipes`' outer walls (`rails::Spiral::on_halfpipe`), so a kart that
/// rides up it jumps off its lip. Returns how many.
fn tag_halfpipes(tris: &mut [CollisionTri], halfpipes: &[rails::Spiral], pose: &rails::Place) -> usize {
    let mut n = 0;
    for t in tris.iter_mut().filter(|t| matches!(t.tag, 0 | 2 | 5) && facing_up(&t.v) < HALFPIPE_FACING) {
        let wii = t.v.map(|p| pose.wii(p));
        if halfpipes.iter().any(|h| wii.iter().all(|&p| h.on_halfpipe(p))) {
            t.tag = phive_writer::HPWALL_TAG;
            n += 1;
        }
    }
    n
}

/// Whether `uv` (three corners in `sh_shop2` UV units) lies inside the right-edge flower and leaf
/// cutout strip.
pub(crate) fn is_shop2_flower_uv(uv: [[f64; 2]; 3]) -> bool {
    uv.iter().all(|&[u, v]| {
        let u = u.rem_euclid(1.0);
        let v = v.rem_euclid(1.0);
        u >= FLOWER_CUTOUT_U && (v >= FLOWER_CUTOUT_V || v <= FLOWER_CUTOUT_V_WRAP)
    })
}

/// Shortest 3D distance, in metres, from any corner or the centre of triangle `v` (in Wii units)
/// to any segment of `rails`.
fn tri_rail_distance(v: [[f64; 3]; 3], rails: &[Vec<[f64; 3]>]) -> f64 {
    let centre = [0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
    let points = [v[0], v[1], v[2], centre];
    let mut best = f64::MAX;
    for rail in rails {
        for seg in rail.windows(2) {
            for p in points {
                best = best.min(rails::seg_dist(p, seg[0], seg[1]) * SCALE[0]);
            }
        }
    }
    best
}

/// Whether a `sh_shop2` face (`v` in Wii units, `uv` in Wii UVs) is a flower or leaf cutout that
/// sits on a spiral ramp rail.
fn is_spiral_rail_flower(spiral_rails: &[Vec<[f64; 3]>], v: [[f64; 3]; 3], uv: [[f64; 2]; 3]) -> bool {
    !spiral_rails.is_empty() && is_shop2_flower_uv(uv) && tri_rail_distance(v, spiral_rails) <= SPIRAL_FLOWER_CLEARANCE
}

/// The flower and leaf cutouts on `sh_fence` (256 by 512): rows 309 to 429, between the spiral
/// walls' perforated panel and the distant buildings.
const RAILING_FLOWER_TEX: &str = "sh_fence";
const RAILING_FLOWER_V: std::ops::RangeInclusive<f64> = (308.0 / 512.0)..=(430.5 / 512.0);
/// Distance in metres from a railing's top bar within which `model` drops a `sh_fence` flower
/// face. The planters beside the high path's railing reach 0.85 to 4.7 m from it, so each one
/// goes whole, and every other flower on the course stands at least 11.6 m from a railing.
const RAILING_FLOWER_REACH: f64 = 5.0;

/// Whether `uv` (three corners in `sh_fence` UV units) lies inside the flower and leaf rows.
fn is_fence_flower_uv(uv: [[f64; 2]; 3]) -> bool {
    uv.iter().all(|&[_, v]| RAILING_FLOWER_V.contains(&v.rem_euclid(1.0)))
}

/// Whether a `sh_fence` face (`v` in Wii units, `uv` in Wii UVs) is a planter flower growing
/// through a railing.
fn is_railing_flower(railings: &[Vec<[f64; 3]>], v: [[f64; 3]; 3], uv: [[f64; 2]; 3]) -> bool {
    is_fence_flower_uv(uv) && tri_rail_distance(v, railings) <= RAILING_FLOWER_REACH
}

/// How tall a shop window's sheet stands, in metres: the shopfronts run 12 to 19 m.
const SHOP_WINDOW_RISE: std::ops::RangeInclusive<f64> = 8.0..=20.0;

/// How far outside a glass floor's outline, across XZ, the centre of glass below it may lie and
/// still count as under it, in Wii units: the centre of a side face lies on the outline.
const GLASS_EDGE_REACH: f64 = 2.0;
/// How far under a glass floor clear glass may lie and still count as under it, in Wii units (15 m):
/// the slab under the ramp is 13 m deep at its tall end.
const GLASS_UNDER_REACH: f64 = 1250.0;

/// The flat ceiling under the floor glass, in Wii units: height `y` across the XZ rectangle `x` by
/// `z`.
#[derive(Debug)]
struct RampCeiling {
    y: f64,
    x: [f64; 2],
    z: [f64; 2],
}

/// The ceiling the route under the floor glass (`glass`, in Wii units) sees: one height, just under
/// the glass's lowest corner, across the XZ rectangle that holds the glass. None without floor
/// glass, or where a `route` point under the rectangle runs within `RAMP_CEILING_CLEARANCE` of it.
fn ramp_ceiling(route: &[[f64; 3]], glass: &[[[f64; 3]; 3]]) -> Option<RampCeiling> {
    if glass.is_empty() {
        return None;
    }
    let lo = |k: usize| glass.iter().flatten().map(|p| p[k]).fold(f64::MAX, f64::min);
    let hi = |k: usize| glass.iter().flatten().map(|p| p[k]).fold(f64::MIN, f64::max);
    let ceiling = RampCeiling { y: lo(1) - RAMP_CEILING_DROP, x: [lo(0), hi(0)], z: [lo(2), hi(2)] };
    let under = route
        .iter()
        .filter(|p| (ceiling.x[0]..=ceiling.x[1]).contains(&p[0]) && (ceiling.z[0]..=ceiling.z[1]).contains(&p[2]) && p[1] < ceiling.y)
        .map(|p| p[1])
        .fold(f64::MIN, f64::max);
    if ceiling.y - under < RAMP_CEILING_CLEARANCE {
        eprintln!("model: no ceiling under the floor glass; the route below passes {:.1} m under it", (ceiling.y - under) * SCALE[1]);
        return None;
    }
    Some(ceiling)
}

/// How far under the floor glass's lowest corner the ramp ceiling sits, in Wii units (5 cm).
const RAMP_CEILING_DROP: f64 = 4.0;
/// The least room the ramp ceiling leaves over the route below it, in Wii units (3 m).
const RAMP_CEILING_CLEARANCE: f64 = 250.0;
/// The Wii mall ceiling texture, and the Wii units one repeat of it spans on `ceiling_m`.
const CEILING_TEX: &str = "sh_ceiling";
const CEILING_TILE: f64 = 1600.0;

/// The ramp ceiling's corners as `place` places them, their UVs and two triangles facing down, so
/// the route below sees it and the glass above shows that route. `mirror` halves the UVs on the
/// axes whose texture `textures` stores mirrored.
fn ceiling_mesh(c: &RampCeiling, place: &impl Fn([f64; 3]) -> [f64; 3], mirror: [bool; 2]) -> (Vec<[f64; 3]>, Vec<[f64; 2]>, Vec<u32>) {
    let corners = [[c.x[0], c.z[0]], [c.x[1], c.z[0]], [c.x[1], c.z[1]], [c.x[0], c.z[1]]];
    let positions: Vec<[f64; 3]> = corners.iter().map(|&[x, z]| place([x, c.y, z])).collect();
    let uvs = corners.iter().map(|&[x, z]| [0, 1].map(|k| [x, z][k] / CEILING_TILE * if mirror[k] { 0.5 } else { 1.0 })).collect();
    let mut indices = vec![0, 1, 2, 0, 2, 3];
    if face_normal(positions[0], positions[1], positions[2])[1] > 0.0 {
        indices = vec![0, 2, 1, 0, 3, 2];
    }
    (positions, uvs, indices)
}

/// The floor glass donor and material: the clear capsule round the item in Toad Factory's capsule
/// balls. It blends by its albedo's alpha (`drive_alpha_color` 0), draws with the course rather
/// than among the far scenery, faces the camera nowhere, and takes our vertex attributes.
const FLOOR_GLASS_DONOR: &str = "CmnObj_CapsuleBallItem000";
const FLOOR_GLASS: &str = "Mt_CmnObj_CapsuleBallToadFactory000_Capsule_00";
/// The floor glass's alpha: 70% opaque per layer, a step clearer than the solid ramp it replaces.
/// Where the ramp's sheet runs over its slab, the two layers together are about 91% opaque.
const GLASS_FLOOR_ALPHA: u8 = 179;
/// The floor glass donor casts into the dynamic shadow map (`gsys_dynamic_depth_shadow` 1) and
/// takes shadows. A pane then shades itself, and as the shadow map follows the camera the glass
/// flashed between a lit, see-through teal and a shaded one that read as solid. Our copies cast
/// none, as the Wii glass and Mt_Sun cast none.
const GLASS_SHADOW: (&str, &str) = ("gsys_dynamic_depth_shadow", "0");
/// The shop windows' alpha: 60% opaque, so the window reads as a sheet of glass with the shop
/// behind it. In Mt_Sun at `GLASS_OPACITY` they were all but invisible.
const GLASS_WINDOW_ALPHA: u8 = 153;

/// A floor glass donor must blend (`gsys_render_state_mode` translucent), draw with the course
/// (`drive_enable_render_far` 0; Mt_Sun's 1 hid the ramp behind the lot), face no camera
/// (`drive_billboard_type` 0 or -1), and sample only what the model fills: albedo, normal and
/// occlusion. `drive_render_far_depth` is 3 on nearly every shipped material, opaque or not, so it
/// does not tell the two apart.
fn check_floor_glass_donor(name: &str, donor: &Donor) -> Result<()> {
    let flags = [
        ("gsys_render_state_mode", donor.render_info(name, "gsys_render_state_mode"), &["translucent"][..]),
        ("drive_enable_render_far", donor.option(name, "drive_enable_render_far"), &["0"][..]),
        ("drive_billboard_type", donor.option(name, "drive_billboard_type"), &["0", "-1"][..]),
    ];
    for (flag, value, allowed) in flags {
        if !value.as_deref().is_some_and(|v| allowed.contains(&v)) {
            return Err(format!("floor glass donor {name} needs {flag} in {allowed:?}; it has {value:?}").into());
        }
    }
    let samplers = donor.samplers(name);
    if !samplers.iter().any(|s| s == "_a0") || samplers.iter().any(|s| !["_a0", "_n0", "_occ0"].contains(&s.as_str())) {
        return Err(format!("floor glass donor {name} must sample _a0 and nothing beyond _n0 and _occ0; it has {samplers:?}").into());
    }
    Ok(())
}

/// Which of `faces` (one material's, in Wii units) are glass floors karts drive on: those
/// `is_glass_floor` finds, and the faces lying in one plane with them across a shared edge, since
/// the route crosses only one triangle of a large floor quad.
fn glass_floors(route: &[[f64; 3]], faces: &[[[f64; 3]; 3]]) -> Vec<bool> {
    let mut floor: Vec<bool> = faces.iter().map(|v| is_glass_floor(route, *v)).collect();
    let normals: Vec<[f64; 3]> = faces.iter().map(|v| face_normal(v[0], v[1], v[2])).collect();
    let shared = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| a.iter().filter(|p| b.iter().any(|q| (0..3).all(|k| (p[k] - q[k]).abs() < 1.0))).count();
    loop {
        let grown: Vec<usize> = (0..faces.len())
            .filter(|&i| !floor[i] && normals[i][1] > 0.5)
            .filter(|&i| (0..faces.len()).any(|j| floor[j] && (0..3).map(|k| normals[i][k] * normals[j][k]).sum::<f64>() > 0.999 && shared(&faces[i], &faces[j]) >= 2))
            .collect();
        if grown.is_empty() {
            return floor;
        }
        grown.into_iter().for_each(|i| floor[i] = true);
    }
}

/// Whether a glass face (`v`, in Wii units) is a floor karts drive on: it faces up, and a point of
/// `route` (the KMP enemy and item routes) runs within `GLASS_FLOOR_REACH` of its plane, over the
/// face or within `GLASS_ROUTE_REACH` of its outline. Skylights with collision on top stay glass,
/// as no route runs over them.
fn is_glass_floor(route: &[[f64; 3]], v: [[f64; 3]; 3]) -> bool {
    let n = face_normal(v[0], v[1], v[2]);
    if n[1] <= 0.5 {
        return false;
    }
    route.iter().any(|p| {
        let plane_y = v[0][1] - (n[0] * (p[0] - v[0][0]) + n[2] * (p[2] - v[0][2])) / n[1];
        (p[1] - plane_y).abs() <= GLASS_FLOOR_REACH && xz_distance_to_triangle(v, [p[0], p[2]]) <= GLASS_ROUTE_REACH
    })
}

/// How far above or below a glass floor's plane a route point may run, in Wii units (3 m).
const GLASS_FLOOR_REACH: f64 = 250.0;
/// How far outside a glass floor face, across XZ, a route point may run, in Wii units (10 m).
const GLASS_ROUTE_REACH: f64 = 833.0;

/// The distance across XZ from `p` to triangle `v`: 0 inside it, else to its nearest edge.
fn xz_distance_to_triangle(v: [[f64; 3]; 3], p: [f64; 2]) -> f64 {
    let q = v.map(|c| [c[0], c[2]]);
    let cross = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let s = [cross(q[0], q[1], p), cross(q[1], q[2], p), cross(q[2], q[0], p)];
    if s.iter().all(|&x| x >= 0.0) || s.iter().all(|&x| x <= 0.0) {
        return 0.0;
    }
    (0..3)
        .map(|i| {
            let (a, b) = (q[i], q[(i + 1) % 3]);
            let ab = [b[0] - a[0], b[1] - a[1]];
            let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1]).max(1e-12)).clamp(0.0, 1.0);
            (p[0] - a[0] - t * ab[0]).hypot(p[1] - a[1] - t * ab[1])
        })
        .fold(f64::MAX, f64::min)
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

/// The shipped material that opaque faces inside the mall copy instead of `--material`. It shares
/// the walls' donor's shader options but for its emission, which the game switches on at dusk and
/// at night (`drive_enable_emission_switch`) and off by day, so the mall lights up after dark
/// and looks as it did by day. No shader option of the donor turns emission on any later.
const NIGHT_DONOR: &str = "CmnObj_BuoyTriangle000";
const NIGHT_MATERIAL: &str = "Mt_BuoyTriangle_Cutout";
/// The buoy draws in render pass 2 (`drive_pass`), after the translucent glass, so a shop lit
/// up at night drew over its windows. The copies draw in pass 0, with the walls.
const NIGHT_PASS: (&str, &str) = ("drive_pass", "0");
/// The light the ceiling lamps spread over the floors, walls and shop fronts inside the mall after
/// dark, in bands by how far a face is from its nearest lamp (`Lamps::reach`): the band's suffix
/// on part and material names, its emission map's suffix, the reach in metres it covers, and its
/// emission as a share of the albedo's luma, under `NIGHT_GLOW_CAP`. The light takes the lamps'
/// own warm white (`LAMP_GLOW`), so it reads as coming from them. A lamp hangs every
/// `CEILING_TILE` (19.2 m), 15 to 20 m over the floor, which is 4 or 5 m from it as `reach`
/// counts. Half the glowing area is over 22 m across from any lamp, and takes the far band.
const LAMP_BANDS: [(&str, &str, f64, f32); 3] = [("", "Emm", 7.0, 0.30), ("_mid", "EmmMid", 12.0, 0.22), ("_far", "EmmFar", f64::INFINITY, 0.16)];
/// The most a face's night emission may give, as a share of its albedo's luma. At dusk the
/// game's sky lights indoor faces red, and at 0.15, the share of the buoy's own emission map,
/// the lamps' light was lost under it. Shipped materials that light up at night give a median of
/// 0.08 and 0.20 at the 75th percentile, over small lamps and windows. The faces right under a
/// lamp give up to twice that and still under half the lamp's own glow (`LAMP_GLOW_CAP`), and
/// the indoor faces take less of the sky's light besides (`INDOOR_SKY`).
#[cfg(test)]
const NIGHT_GLOW_CAP: f32 = 0.30;
/// The share of the sky's light that reaches faces inside the mall, as their occlusion map
/// (`_occ0`), by the albedo they take under the roof (`WARM_INDOOR`, `WARM_HALO`): 40% under the
/// roof and 60% near a skylight shaft. Right under a skylight they take all of it, as the open air
/// does. The sky lit them as fully as the parking lot, and at dusk that is a red light, which
/// turned the mall's pale walls salmon. The occlusion map dims only the sky's light, not the
/// lamps' emission, so the lamps' warm white wins after dark.
const INDOOR_SKY: [(&str, f32); 2] = [("Warm", 0.4), ("Halo", 0.6)];
/// The emission maps' longest side: they light the room, not its texture detail, and the Wii
/// textures are this size or smaller.
const EMM_SIZE: usize = 256;
/// Emission of the lamp in the middle of each ceiling tile (`sh_ceiling`), whose brightest
/// `LAMP_SHARE` of texels shine at full strength and fade into the tile below three times that.
const LAMP_GLOW: [f32; 3] = [0.62, 0.57, 0.48];
/// The brightest a lamp may shine: the 95th-percentile texel of the shipped lamps' emission maps
/// (0.61 on `CmnObj_Lamp007`, 0.62 on `CmnObj_DrawbridgeFactory000`).
#[cfg(test)]
const LAMP_GLOW_CAP: f32 = 0.62;
const LAMP_SHARE: f64 = 0.03;
/// How far out from its front, in metres, a face must still be under a roof to light up after
/// dark (`is_inside`). A roof over the face itself is not enough: the start gate's front wall and
/// the lamp posts stand under their own tops, but face the open sky.
const INSIDE_REACH: f64 = 2.0;
/// The name and material suffix for the faces of a part under a roof that face the open air.
const OPEN_SUFFIX: &str = "_open";

/// The emission (R, G, B) as a share of the albedo for a band of `LAMP_BANDS` whose luma share is
/// `share`: the lamps' warm white.
fn night_glow(share: f32) -> [f32; 3] {
    let luma = 0.299 * LAMP_GLOW[0] + 0.587 * LAMP_GLOW[1] + 0.114 * LAMP_GLOW[2];
    LAMP_GLOW.map(|g| g * share / luma)
}

/// The occlusion map for an indoor face whose albedo has `suffix` (`AlbWarm`, ...): `INDOOR_SKY`,
/// or None for full sky.
fn indoor_occ(suffix: &str) -> Option<String> {
    INDOOR_SKY.iter().find(|(s, _)| suffix == format!("Alb{s}")).map(|(s, _)| switch_tex_name(&format!("Indoor{s}"), "Occ"))
}

/// The image halved until neither side is over `max`, each texel the mean of those it covers.
fn shrink(rgba: &[u8], w: usize, h: usize, max: usize) -> (Vec<u8>, usize, usize) {
    let (mut img, mut w, mut h) = (rgba.to_vec(), w, h);
    while (w > max || h > max) && w % 2 == 0 && h % 2 == 0 {
        let (ow, oh) = (w / 2, h / 2);
        let mut out = vec![0u8; ow * oh * 4];
        for y in 0..oh {
            for x in 0..ow {
                for c in 0..4 {
                    let sum: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(dx, dy)| img[((2 * y + dy) * w + 2 * x + dx) * 4 + c] as u32).sum();
                    out[(y * ow + x) * 4 + c] = ((sum + 2) / 4) as u8;
                }
            }
        }
        (img, w, h) = (out, ow, oh);
    }
    (img, w, h)
}

/// The night emission of an albedo: `night_glow(share)` of each texel, and on the ceiling (`lamp`)
/// `LAMP_GLOW` over the lamp, its brightest texels.
fn night_emission(rgba: &[u8], lamp: bool, share: f32) -> Vec<u8> {
    let glow = night_glow(share);
    let luma: Vec<f64> = rgba.chunks_exact(4).map(|p| 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64).collect();
    let (lo, hi) = if lamp && !luma.is_empty() {
        let mut sorted = luma.clone();
        sorted.sort_unstable_by(f64::total_cmp);
        let at = |share: f64| sorted[((1.0 - share) * (sorted.len() - 1) as f64).round() as usize];
        (at(3.0 * LAMP_SHARE), at(LAMP_SHARE))
    } else {
        (f64::MAX, f64::MAX)
    };
    rgba.chunks_exact(4)
        .zip(&luma)
        .flat_map(|(p, &l)| {
            let on = if l >= hi { 1.0 } else if hi > lo { ((l - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
            let c = [0, 1, 2].map(|k| (p[k] as f32 * glow[k]).max(on as f32 * LAMP_GLOW[k] * 255.0).round().min(255.0) as u8);
            [c[0], c[1], c[2], 255]
        })
        .collect()
}

/// Whether face `v` is inside the mall: under a roof (`Lighting::is_roofed`) at `INSIDE_REACH`
/// out from its front. A ceiling faces down into the room under it, and a facade faces the sky.
fn is_inside(light: &Lighting, v: [[f64; 3]; 3]) -> bool {
    let n = face_normal(v[0], v[1], v[2]);
    light.is_roofed([0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0 + INSIDE_REACH * n[k]))
}

/// The mall's ceiling lamps: one in the middle of each `sh_ceiling` tile, where that lands on the
/// ceiling faces, filed by `Lighting::CELL` cell.
struct Lamps {
    cells: std::collections::HashMap<(i64, i64), Vec<[f64; 3]>>,
}

impl Lamps {
    /// How much a lamp's height over a face counts toward `reach`: a lamp shines down, so the floor
    /// right under it is lit before a wall as far off to its side.
    const DROP: f64 = 0.25;

    /// The lamps of the downward ceiling faces among `parts`, whose UVs `model` halves on the
    /// `mirror` axes of the ceiling texture. The lamp sits in the middle of the Wii texture.
    fn new(parts: &[Part], mirror: [bool; 2]) -> Self {
        let ceiling = switch_tex_name(CEILING_TEX, "Alb");
        let period = mirror.map(|m| if m { 0.5 } else { 1.0 });
        let mut seen = std::collections::HashSet::new();
        let mut cells: std::collections::HashMap<(i64, i64), Vec<[f64; 3]>> = Default::default();
        for p in parts.iter().filter(|p| p.textures.get("_a0").is_some_and(|a| a.starts_with(&ceiling))) {
            for t in p.indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|i| p.positions[t[i] as usize]);
                let uv = [0, 1, 2].map(|i| p.uvs[t[i] as usize]);
                if face_normal(v[0], v[1], v[2])[1] > -0.5 {
                    continue;
                }
                let det = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[2][0] - uv[0][0]) * (uv[1][1] - uv[0][1]);
                if det.abs() < 1e-12 {
                    continue;
                }
                // Lamp UVs in the triangle's UV box: the middle of each repeat.
                let steps = |k: usize| {
                    let lo = uv.iter().map(|q| q[k]).fold(f64::MAX, f64::min);
                    let hi = uv.iter().map(|q| q[k]).fold(f64::MIN, f64::max);
                    let first = ((lo - period[k] / 2.0) / period[k]).ceil() as i64;
                    let last = ((hi - period[k] / 2.0) / period[k]).floor() as i64;
                    (first..=last).map(move |i| period[k] / 2.0 + i as f64 * period[k])
                };
                for s in steps(0) {
                    for tt in steps(1) {
                        let (ps, pt) = (s - uv[0][0], tt - uv[0][1]);
                        let b1 = (ps * (uv[2][1] - uv[0][1]) - pt * (uv[2][0] - uv[0][0])) / det;
                        let b2 = (pt * (uv[1][0] - uv[0][0]) - ps * (uv[1][1] - uv[0][1])) / det;
                        if b1 < -1e-9 || b2 < -1e-9 || b1 + b2 > 1.0 + 1e-9 {
                            continue;
                        }
                        let at = [0, 1, 2].map(|k| v[0][k] + b1 * (v[1][k] - v[0][k]) + b2 * (v[2][k] - v[0][k]));
                        // A lamp on the edge two faces share is one lamp.
                        if seen.insert(at.map(|c| (c * 10.0).round() as i64)) {
                            cells.entry(Self::cell(at)).or_default().push(at);
                        }
                    }
                }
            }
        }
        Lamps { cells }
    }

    fn cell(p: [f64; 3]) -> (i64, i64) {
        ((p[0] / Lighting::CELL).floor() as i64, (p[2] / Lighting::CELL).floor() as i64)
    }

    /// How far `p` is from its nearest lamp, in metres: across the floor, with the lamp's height
    /// over `p` counted at `DROP`. Lamps more than 1 m below `p` light the room under it, not `p`.
    /// It looks only as far as the reach of the last but one of `LAMP_BANDS`, and past that may
    /// be infinite.
    fn reach(&self, p: [f64; 3]) -> f64 {
        let far = LAMP_BANDS[LAMP_BANDS.len() - 2].2;
        let r = (far / Lighting::CELL).ceil() as i64;
        let (cx, cz) = Self::cell(p);
        let mut best = f64::INFINITY;
        for x in cx - r..=cx + r {
            for z in cz - r..=cz + r {
                for l in self.cells.get(&(x, z)).into_iter().flatten() {
                    let drop = l[1] - p[1];
                    if drop >= -1.0 {
                        best = best.min((l[0] - p[0]).hypot(l[2] - p[2]).hypot(Self::DROP * drop.max(0.0)));
                    }
                }
            }
        }
        best
    }

    /// The index in `LAMP_BANDS` of the band a face at `p` falls in.
    fn band(&self, p: [f64; 3]) -> usize {
        let d = self.reach(p);
        LAMP_BANDS.iter().position(|b| d <= b.2).unwrap_or(LAMP_BANDS.len() - 1)
    }
}

/// Splits a part that copies `opaque` by which of its faces light up after dark. Those move onto
/// `NIGHT_MATERIAL` with their texture's night emission (`night_emission`) for their band of
/// `LAMP_BANDS`, by how near they are to a ceiling lamp (`lamps`), each band in a part of its
/// own, and take less of the sky's light (`INDOOR_SKY`). The rest stay as they are, in a part of
/// their own (`OPEN_SUFFIX`). A face lights up when its warm albedo marks it under a roof, or it
/// is the mall ceiling, whose lamps light the open air too, and when it is inside the mall
/// (`is_inside`). Glass keeps its own look and never lights up.
fn glow_at_night(p: Part, opaque: &str, light: &Lighting, lamps: &Lamps) -> Vec<Part> {
    let Some(a) = p.textures.get("_a0") else { return vec![p] };
    let lamp = switch_tex_name(CEILING_TEX, "Alb");
    let glass = switch_tex_name(GLASS_TEX, "Alb");
    let base = ["_AlbWarm", "_AlbHalo", "_AlbLit"].iter().find_map(|s| a.strip_suffix(s)).or_else(|| if *a == lamp { a.strip_suffix("_Alb") } else { None });
    let Some(base) = base.filter(|b| p.donor_material == opaque && glass.strip_suffix("_Alb") != Some(*b)) else { return vec![p] };
    // The ceiling under a roof takes `AlbWarm`, and in the open air `Alb`, but faces a room
    // either way.
    let occ = indoor_occ(a.strip_prefix(&format!("{base}_")).filter(|s| *s != "Alb").unwrap_or("AlbWarm"));
    let base = base.to_string();
    // Each face's band, or None where it faces the open air.
    let key: Vec<Option<usize>> = p
        .indices
        .chunks_exact(3)
        .map(|t| {
            let v = [0, 1, 2].map(|i| p.positions[t[i] as usize]);
            is_inside(light, v).then(|| lamps.band([0, 1, 2].map(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0)))
        })
        .collect();
    let groups: Vec<Option<usize>> = (0..LAMP_BANDS.len()).map(Some).chain([None]).filter(|g| key.contains(g)).collect();
    if groups == [None] {
        return vec![p];
    }
    let emm = |b: usize| format!("{base}_{}", LAMP_BANDS[b].1);
    // Names the faces of `want` and lights them up if they are inside.
    let finish = |mut q: Part, want: Option<usize>| {
        let suffix = want.map_or(OPEN_SUFFIX, |b| LAMP_BANDS[b].0);
        q.name.push_str(suffix);
        q.material.push_str(suffix);
        if let Some(b) = want {
            q.textures.insert("_e0".to_string(), emm(b));
            if let Some(o) = &occ {
                q.textures.insert("_occ0".to_string(), o.clone());
            }
            q.donor_material = NIGHT_MATERIAL.to_string();
        }
        q
    };
    if let [g] = groups[..] {
        return vec![finish(p, g)];
    }
    let pick = |want: Option<usize>| {
        let tris: Vec<u32> = p.indices.chunks_exact(3).zip(&key).filter(|&(_, k)| *k == want).flat_map(|(t, _)| t.iter().copied()).collect();
        let (positions, normals, uvs, indices) = subset(&p.positions, &p.normals, &p.uvs, &tris);
        let q = Part {
            name: p.name.clone(),
            material: p.material.clone(),
            donor_material: p.donor_material.clone(),
            textures: p.textures.clone(),
            positions,
            normals,
            uvs,
            uv1: if p.uv1.is_empty() { vec![] } else { subset_values(&p.uv1, &tris) },
            indices,
        };
        finish(q, want)
    };
    groups.iter().map(|&g| pick(g)).collect()
}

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

/// The escalator step texture.
const ESCALATOR_TEX: &str = "sh_escalator";

/// The atlas holding the wood boards that frame every Wii boost strip, the band of it (fractions
/// of its height) the frames sample, and the one-board texture `textures` cuts from that band.
const PLANTER_TEX: &str = "sh_decoration2";
const PLANTER_BOARD_V: [f64; 2] = [0.067, 0.134];
const PLANTER_BOARD: &str = "sh_decoration2_board";
/// How far a boost strip face's centre can be from its wood frame, in metres.
const BOARD_REACH: f64 = 15.0;

/// The rows of a texture between `v` (fractions of its height), resampled to `out_h`, a power
/// of two, so they repeat on their own: one planter board.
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

/// The texture atlas holding Coconut Mall's railings (rows 0..140), spiral perforated walls
/// (rows 196..308), flowers (rows 309..429) and distant buildings (rows 431..508).
const RAILING_TEX: &str = "sh_fence";
const RAILING_MAX_ROW: f64 = 140.0;
const RAILING_BAR_SIDES: usize = 10;
const RAILING_POST_SIDES: usize = 8;
/// Spacing of the top bar's rings along a ramp up to a spiral, in metres.
const RAILING_LIFT_STEP: f64 = 1.0;

/// Shift a triangle's three V texel rows by a shared multiple of `th` so faces whose top edge sits
/// slightly below row 0 (such as -1..127) stay in the railing band instead of wrapping near 512.
fn normalize_railing_rows(raw_vs: [f64; 3], th: f64) -> Option<[f64; 3]> {
    let lo = raw_vs.into_iter().fold(f64::MAX, f64::min);
    let shift = ((lo + 10.0) / th).floor() * th;
    let rows = raw_vs.map(|v| v - shift);
    let rlo = rows.into_iter().fold(f64::MAX, f64::min);
    let rhi = rows.into_iter().fold(f64::MIN, f64::max);
    (rlo >= -5.0 && rhi <= RAILING_MAX_ROW).then_some(rows)
}

/// Separate `fence_m` indices into `(non_railing, railing)` triangles by UV row band.
fn split_railing_tris(indices: &[u32], uvs: &[[f64; 2]], th: f64) -> (Vec<u32>, Vec<u32>) {
    let mut kept = Vec::with_capacity(indices.len());
    let mut rail = Vec::new();
    for tri in indices.chunks_exact(3) {
        let raw_vs = [0, 1, 2].map(|k| uvs[tri[k] as usize][1] * th);
        if normalize_railing_rows(raw_vs, th).is_some() {
            rail.extend_from_slice(tri);
        } else {
            kept.extend_from_slice(tri);
        }
    }
    (kept, rail)
}

#[derive(Clone, Copy)]
struct RailingQuad {
    top: [[f64; 3]; 2],
    bot: [[f64; 3]; 2],
    u: [f64; 2],
    v_top: f64,
    v_bot: f64,
}

impl RailingQuad {
    fn flipped(self) -> Self {
        Self { top: [self.top[1], self.top[0]], bot: [self.bot[1], self.bot[0]], u: [self.u[1], self.u[0]], v_top: self.v_top, v_bot: self.v_bot }
    }

    fn has_mid(&self) -> bool {
        self.v_bot > 85.0
    }

    fn has_bot_bar(&self) -> bool {
        !self.has_mid() || self.v_bot >= 118.0
    }

    fn height(&self) -> f64 {
        0.5 * ((self.top[0][1] - self.bot[0][1]) + (self.top[1][1] - self.bot[1][1]))
    }
}

fn r_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn r_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn r_mul(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn r_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn r_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn r_len(a: [f64; 3]) -> f64 {
    r_dot(a, a).sqrt()
}
fn r_unit(a: [f64; 3]) -> [f64; 3] {
    let l = r_len(a);
    if l > 1e-12 { r_mul(a, 1.0 / l) } else { [0.0; 3] }
}
fn r_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    r_len(r_sub(a, b))
}
fn r_plan_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}
fn r_lerp(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    r_add(a, r_mul(r_sub(b, a), t))
}

/// Pair flat 2D railing triangles into vertical quads `(top[0..2], bot[0..2])`.
fn extract_railing_quads(positions: &[[f64; 3]], uvs: &[[f64; 2]], railing_tris: &[u32], th: f64) -> Vec<RailingQuad> {
    struct TopTri {
        p0: [f64; 3],
        p1: [f64; 3],
        b: [f64; 3],
        u0: f64,
        u1: f64,
        v_top: f64,
        v_bot: f64,
    }
    struct BotTri {
        b0: [f64; 3],
        b1: [f64; 3],
        t: [f64; 3],
    }
    let mut tops = Vec::new();
    let mut bots = Vec::new();
    for tri in railing_tris.chunks_exact(3) {
        let raw_vs = [0, 1, 2].map(|k| uvs[tri[k] as usize][1] * th);
        let Some(rows) = normalize_railing_rows(raw_vs, th) else { continue };
        let lo = rows.into_iter().fold(f64::MAX, f64::min);
        let hi = rows.into_iter().fold(f64::MIN, f64::max);
        let ps = [0, 1, 2].map(|k| positions[tri[k] as usize]);
        let us = [0, 1, 2].map(|k| uvs[tri[k] as usize][0]);
        let top_cnt = rows.iter().filter(|&&v| v < lo + 5.0).count();
        let bot_cnt = rows.iter().filter(|&&v| v > hi - 5.0).count();
        if top_cnt == 2 && bot_cnt == 1 {
            let o = (0..3).find(|&k| rows[k] > hi - 5.0).unwrap();
            let (i, j) = ((o + 1) % 3, (o + 2) % 3);
            tops.push(TopTri { p0: ps[i], p1: ps[j], b: ps[o], u0: us[i], u1: us[j], v_top: 0.5 * (rows[i] + rows[j]), v_bot: rows[o] });
        } else if bot_cnt == 2 && top_cnt == 1 {
            let o = (0..3).find(|&k| rows[k] < lo + 5.0).unwrap();
            let (i, j) = ((o + 1) % 3, (o + 2) % 3);
            bots.push(BotTri { b0: ps[i], b1: ps[j], t: ps[o] });
        }
    }
    let mut used = vec![false; bots.len()];
    let mut quads = Vec::with_capacity(tops.len());
    for t in tops {
        let found = bots.iter().enumerate().find(|(bi, b)| {
            !used[*bi] && (r_dist(b.t, t.p0) < 0.05 || r_dist(b.t, t.p1) < 0.05) && (r_dist(b.b0, t.b) < 0.05 || r_dist(b.b1, t.b) < 0.05)
        });
        let (bot0, bot1) = match found {
            Some((bi, b)) => {
                used[bi] = true;
                if r_plan_dist(b.b0, t.p0) + r_plan_dist(b.b1, t.p1) <= r_plan_dist(b.b1, t.p0) + r_plan_dist(b.b0, t.p1) {
                    (b.b0, b.b1)
                } else {
                    (b.b1, b.b0)
                }
            }
            None => {
                let h = (t.p0[1].max(t.p1[1]) - t.b[1]).max(0.5);
                ([t.p0[0], t.p0[1] - h, t.p0[2]], [t.p1[0], t.p1[1] - h, t.p1[2]])
            }
        };
        if r_plan_dist(t.p0, t.p1) < 1e-3 || t.p0[1] - bot0[1] <= 0.05 || t.p1[1] - bot1[1] <= 0.05 {
            continue;
        }
        quads.push(RailingQuad { top: [t.p0, t.p1], bot: [bot0, bot1], u: [t.u0, t.u1], v_top: t.v_top, v_bot: t.v_bot });
    }
    quads
}

/// Chain connected quads of the same tier into continuous polylines or closed loops.
fn chain_railing_quads(quads: &[RailingQuad]) -> Vec<(Vec<RailingQuad>, bool)> {
    let mut used = vec![false; quads.len()];
    let mut chains = Vec::new();
    let matches_end = |a: &RailingQuad, b_top: [f64; 3], b_bot: [f64; 3], q: &RailingQuad| {
        a.has_mid() == q.has_mid() && a.has_bot_bar() == q.has_bot_bar() && r_dist(a.top[1], b_top) < 0.10 && r_dist(a.bot[1], b_bot) < 0.25
    };
    let matches_start = |a: &RailingQuad, b_top: [f64; 3], b_bot: [f64; 3], q: &RailingQuad| {
        a.has_mid() == q.has_mid() && a.has_bot_bar() == q.has_bot_bar() && r_dist(a.top[0], b_top) < 0.10 && r_dist(a.bot[0], b_bot) < 0.25
    };
    for start in 0..quads.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut chain = vec![quads[start]];
        loop {
            let last = *chain.last().unwrap();
            let next = (0..quads.len()).find_map(|i| {
                if used[i] {
                    return None;
                }
                let q = quads[i];
                if matches_end(&last, q.top[0], q.bot[0], &q) {
                    Some((i, q))
                } else if matches_end(&last, q.top[1], q.bot[1], &q) {
                    Some((i, q.flipped()))
                } else {
                    None
                }
            });
            match next {
                Some((i, q)) => {
                    used[i] = true;
                    chain.push(q);
                }
                None => break,
            }
        }
        loop {
            let first = chain[0];
            let prev = (0..quads.len()).find_map(|i| {
                if used[i] {
                    return None;
                }
                let q = quads[i];
                if matches_start(&first, q.top[1], q.bot[1], &q) {
                    Some((i, q))
                } else if matches_start(&first, q.top[0], q.bot[0], &q) {
                    Some((i, q.flipped()))
                } else {
                    None
                }
            });
            match prev {
                Some((i, q)) => {
                    used[i] = true;
                    chain.insert(0, q);
                }
                None => break,
            }
        }
        let first = chain[0];
        let last = *chain.last().unwrap();
        let is_closed = chain.len() >= 3 && r_dist(first.top[0], last.top[1]) < 0.10 && r_dist(first.bot[0], last.bot[1]) < 0.25;
        chains.push((chain, is_closed));
    }
    chains
}

/// Right-handed orthonormal frame `(side, up)` for a rail segment along `dir`, keeping `side` horizontal.
fn bar_frame(dir: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let dh = r_unit([dir[0], 0.0, dir[2]]);
    let side = [dh[2], 0.0, -dh[0]];
    let up = r_unit(r_cross(dir, side));
    (side, up)
}

/// Append one mitered cylindrical horizontal rail bar along `pts` with radius `radius`.
/// `v_band` is `(top_row, bot_row)` in texels on `sh_fence` (height `th`).
fn push_bar_tube(
    positions: &mut Vec<[f64; 3]>,
    normals: &mut Vec<[f64; 3]>,
    uvs: &mut Vec<[f64; 2]>,
    indices: &mut Vec<u32>,
    pts: &[[f64; 3]],
    du_seg: &[f64],
    radius: f64,
    v_band: (f64, f64),
    th: f64,
    is_closed: bool,
) {
    let n_seg = pts.len().saturating_sub(1);
    if n_seg == 0 || radius <= 1e-4 {
        return;
    }
    let dirs: Vec<[f64; 3]> = (0..n_seg).map(|i| r_unit(r_sub(pts[i + 1], pts[i]))).collect();
    let frames: Vec<([f64; 3], [f64; 3])> = dirs.iter().map(|&d| bar_frame(d)).collect();

    // Compute mitered `(side, up)` and bend angle at every vertex `0..=n_seg`.
    let mut m_side = vec![[0.0; 3]; n_seg + 1];
    let mut m_up = vec![[0.0; 3]; n_seg + 1];
    let mut smooth = vec![false; n_seg + 1];
    for i in 0..=n_seg {
        let pair = if i == 0 {
            if is_closed { Some((n_seg - 1, 0)) } else { None }
        } else if i == n_seg {
            if is_closed { Some((n_seg - 1, 0)) } else { None }
        } else {
            Some((i - 1, i))
        };
        if let Some((a, b)) = pair {
            let (sa, ua) = frames[a];
            let (sb, ub) = frames[b];
            let s_sum = r_add(sa, sb);
            m_side[i] = if r_len(s_sum) > 1e-4 {
                let su = r_unit(s_sum);
                r_mul(su, 1.0 / r_dot(su, sa).max(0.5))
            } else {
                sa
            };
            let u_sum = r_add(ua, ub);
            m_up[i] = if r_len(u_sum) > 1e-4 {
                let uu = r_unit(u_sum);
                r_mul(uu, 1.0 / r_dot(uu, ua).max(0.5))
            } else {
                ua
            };
            let bend = r_dot(dirs[a], dirs[b]).clamp(-1.0, 1.0).acos().to_degrees();
            smooth[i] = bend <= 25.0;
        } else {
            let idx = if i == 0 { 0 } else { n_seg - 1 };
            m_side[i] = frames[idx].0;
            m_up[i] = frames[idx].1;
        }
    }

    let mut u_acc = 0.0f64;
    let ring_stride = (RAILING_BAR_SIDES + 1) as u32;
    for s in 0..n_seg {
        let u0 = u_acc.rem_euclid(1.0);
        let du = du_seg[s].abs();
        let u1 = u0 + du;
        u_acc += du;

        let base = positions.len() as u32;
        for &(vi, u_coord) in &[(s, u0), (s + 1, u1)] {
            let c = pts[vi];
            let (ms, mu) = (m_side[vi], m_up[vi]);
            let (ns, nu) = if smooth[vi] { (ms, mu) } else { frames[s] };
            for j in 0..=RAILING_BAR_SIDES {
                let a = std::f64::consts::TAU * j as f64 / RAILING_BAR_SIDES as f64;
                let (sa, ca) = (a.sin(), a.cos());
                let off = r_add(r_mul(ms, radius * sa), r_mul(mu, radius * ca));
                let n = r_unit(r_add(r_mul(ns, sa), r_mul(nu, ca)));
                let v_row = v_band.0 + (v_band.1 - v_band.0) * (1.0 - ca) * 0.5;
                positions.push(r_add(c, off));
                normals.push(n);
                uvs.push([u_coord, v_row / th]);
            }
        }
        for j in 0..RAILING_BAR_SIDES as u32 {
            let (a0, b0) = (base + j, base + ring_stride + j);
            indices.extend([a0, b0, a0 + 1, a0 + 1, b0, b0 + 1]);
        }
    }

    if !is_closed {
        let v_mid = (0.5 * (v_band.0 + v_band.1)) / th;
        for &(end_vi, seg_i, flip) in &[(0usize, 0usize, false), (n_seg, n_seg - 1, true)] {
            let c = pts[end_vi];
            let n = if flip { dirs[seg_i] } else { r_mul(dirs[seg_i], -1.0) };
            let (fs, fu) = frames[seg_i];
            let hub = positions.len() as u32;
            positions.push(c);
            normals.push(n);
            uvs.push([0.5, v_mid]);
            let first = positions.len() as u32;
            for j in 0..=RAILING_BAR_SIDES {
                let a = std::f64::consts::TAU * j as f64 / RAILING_BAR_SIDES as f64;
                let off = r_add(r_mul(fs, radius * a.sin()), r_mul(fu, radius * a.cos()));
                positions.push(r_add(c, off));
                normals.push(n);
                uvs.push([0.5, v_mid]);
            }
            for j in 0..RAILING_BAR_SIDES as u32 {
                let (k0, k1) = (first + j, first + j + 1);
                if flip {
                    indices.extend([hub, k1, k0]);
                } else {
                    indices.extend([hub, k0, k1]);
                }
            }
        }
    }
}

/// Append one strictly vertical cylindrical silver post from `y0` to `y1` at `(cx, cz)`.
fn push_vertical_post(
    positions: &mut Vec<[f64; 3]>,
    normals: &mut Vec<[f64; 3]>,
    uvs: &mut Vec<[f64; 2]>,
    indices: &mut Vec<u32>,
    cx: f64,
    cz: f64,
    y0: f64,
    y1: f64,
    radius: f64,
    th: f64,
) {
    if y1 - y0 <= 0.05 || radius <= 1e-4 {
        return;
    }
    let base = positions.len() as u32;
    let ring = (RAILING_POST_SIDES + 1) as u32;
    // Sample strictly inside the bright metallic silver band of sh_fence's vertical post (x 64..70, y 28..50).
    let (v_top, v_bot) = (28.0 / th, 50.0 / th);
    for &(y, v) in &[(y0, v_bot), (y1, v_top)] {
        for j in 0..=RAILING_POST_SIDES {
            let a = std::f64::consts::TAU * j as f64 / RAILING_POST_SIDES as f64;
            let n = [a.cos(), 0.0, a.sin()];
            let u = (67.0 + 3.0 * a.cos()) / 256.0;
            positions.push([cx + radius * n[0], y, cz + radius * n[2]]);
            normals.push(n);
            uvs.push([u, v]);
        }
    }
    for j in 0..RAILING_POST_SIDES as u32 {
        let (b0, t0) = (base + j, base + ring + j);
        indices.extend([b0, t0, b0 + 1, b0 + 1, t0, t0 + 1]);
    }
    // Bottom cap so posts without a bottom bar stay closed from underneath.
    let hub = positions.len() as u32;
    positions.push([cx, y0, cz]);
    normals.push([0.0, -1.0, 0.0]);
    uvs.push([67.0 / 256.0, v_bot]);
    let first = positions.len() as u32;
    for j in 0..=RAILING_POST_SIDES {
        let a = std::f64::consts::TAU * j as f64 / RAILING_POST_SIDES as f64;
        positions.push([cx + radius * a.cos(), y0, cz + radius * a.sin()]);
        normals.push([0.0, -1.0, 0.0]);
        uvs.push([67.0 / 256.0, v_bot]);
    }
    for j in 0..RAILING_POST_SIDES as u32 {
        indices.extend([hub, first + j, first + j + 1]);
    }
}

/// Radius of the metal riser under a curb rail's ramp up to a stair railing, in metres: about
/// a railing's middle bar.
const RISER_RADIUS: f64 = 0.2;
/// The silver of `sh_fence`'s vertical posts (column 64 to 70, row 28 to 50), in texels.
const RISER_SILVER: [f64; 2] = [67.0, 39.0];

/// A silver metal riser under each curb rail ramp in `risers` (world metres, along the ride path
/// from the ramp's foot on the curb top to the stair railing's low end): a tube in the railing
/// posts' silver that rises out of the curb top and whose top carries the path up to where the
/// railing's top bar takes over, at the railing's end post.
fn push_curb_risers(positions: &mut Vec<[f64; 3]>, normals: &mut Vec<[f64; 3]>, uvs: &mut Vec<[f64; 2]>, indices: &mut Vec<u32>, risers: &[Vec<[f64; 3]>], th: f64) {
    for r in risers.iter().filter(|r| r.len() >= 2) {
        let tube: Vec<[f64; 3]> = r.iter().map(|p| [p[0], p[1] - RISER_RADIUS, p[2]]).collect();
        let first = uvs.len();
        push_bar_tube(positions, normals, uvs, indices, &tube, &vec![0.0; tube.len() - 1], RISER_RADIUS, (RISER_SILVER[1], RISER_SILVER[1]), th, false);
        for uv in &mut uvs[first..] {
            *uv = [RISER_SILVER[0] / 256.0, RISER_SILVER[1] / th];
        }
    }
}

/// Replace flat 2D `fence_m` railing cutout quads with 3D cylindrical bars and vertical posts.
/// The top of the brown top bar sits flush at the original railing's top edge so grind rails
/// align, except where `lifts` ramp it up to a spiral's pipe. The bottom bar and the posts' feet
/// stay on the floor.
fn build_railing_3d(
    positions: &[[f64; 3]],
    uvs: &[[f64; 2]],
    railing_tris: &[u32],
    th: f64,
    mirror: [bool; 2],
    lifts: &[rails::RailingLift],
) -> (Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<[f64; 2]>, Vec<u32>) {
    let lift = |p: [f64; 3]| lifts.iter().map(|l| l.at(p)).sum::<f64>();
    let quads = extract_railing_quads(positions, uvs, railing_tris, th);
    let chains = chain_railing_quads(&quads);
    let (mut out_p, mut out_n, mut out_uv, mut out_idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    for (chain, is_closed) in chains {
        let n = chain.len();
        let has_mid = chain[0].has_mid();
        let has_bot_bar = chain[0].has_bot_bar();
        let mean_h = chain.iter().map(RailingQuad::height).sum::<f64>() / n as f64;
        let mean_v_span = chain.iter().map(|q| (q.v_bot - q.v_top).max(1.0)).sum::<f64>() / n as f64;
        let mean_v_top = chain.iter().map(|q| q.v_top).sum::<f64>() / n as f64;
        let px_m = mean_h / mean_v_span;

        let r_top = (13.0 * px_m).clamp(0.22, 0.44);
        let r_mid = (10.0 * px_m).clamp(0.18, 0.34).min(r_top * 0.78);
        let r_bot = if has_mid {
            (6.5 * px_m).clamp(0.14, 0.28).min(r_mid * 0.85)
        } else {
            (10.0 * px_m).clamp(0.16, 0.32).min(r_top * 0.80)
        };
        let r_post = (r_top * 0.62).clamp(0.14, 0.28);

        // Top and bottom polyline endpoints for the chain (`n + 1` vertices).
        let mut top_pts = Vec::with_capacity(n + 1);
        let mut bot_pts = Vec::with_capacity(n + 1);
        let mut du_seg = Vec::with_capacity(n);
        top_pts.push(chain[0].top[0]);
        bot_pts.push(chain[0].bot[0]);
        for q in &chain {
            top_pts.push(q.top[1]);
            bot_pts.push(q.bot[1]);
            du_seg.push((q.u[1] - q.u[0]).abs());
        }
        if is_closed {
            top_pts[n] = top_pts[0];
            bot_pts[n] = bot_pts[0];
        }
        // Cut every bar across corners where the grind rail is (`rails::chamfered`), so the
        // middle bar, bottom bar and posts all follow the octagonal bevel with no gap under the
        // top bar and no headless lower bars left in the old square corner.
        let (line, line_du) = railing_bar_line(&top_pts, &du_seg);
        let foot = |p: [f64; 3]| {
            let (_, i, t) = nearest_in_plan(&top_pts, p);
            let h = (r_lerp(top_pts[i], top_pts[i + 1], t)[1] - r_lerp(bot_pts[i], bot_pts[i + 1], t)[1]).max(0.0);
            [p[0], p[1] - h, p[2]]
        };
        let bot_line: Vec<[f64; 3]> = line.iter().map(|&p| foot(p)).collect();
        // The bars take a ring every metre along a ramp, whose top rises by the lift over the
        // floor it started from while the bottom stays on the floor.
        let line_at = rails::lift_samples(&line, lifts, RAILING_LIFT_STEP);
        let bar_top: Vec<[f64; 3]> = line_at
            .iter()
            .map(|&(i, t)| {
                let p = r_lerp(line[i], line[i + 1], t);
                [p[0], p[1] + lift(p), p[2]]
            })
            .collect();
        let bar_bot: Vec<[f64; 3]> = line_at.iter().map(|&(i, t)| r_lerp(bot_line[i], bot_line[i + 1], t)).collect();
        let bar_du: Vec<f64> = line_at.windows(2).map(|w| line_du[w[0].0] * (w[1].1 + (w[1].0 - w[0].0) as f64 - w[0].1)).collect();

        // Top brown wood bar: top surface flush with the chamfered railing top edge.
        let top_bar: Vec<[f64; 3]> = bar_top.iter().map(|&t| [t[0], t[1] - r_top, t[2]]).collect();
        push_bar_tube(&mut out_p, &mut out_n, &mut out_uv, &mut out_idx, &top_bar, &bar_du, r_top, (4.0, 22.0), th, is_closed);

        // Middle silver bar on tall 2-tier railings (rows 53..73, centered at row 63).
        if has_mid {
            let frac_mid = ((63.0 - mean_v_top) / mean_v_span).clamp(0.30, 0.70);
            let mid_bar: Vec<[f64; 3]> = bar_top
                .iter()
                .zip(&bar_bot)
                .map(|(&t, &b)| [t[0], t[1] - frac_mid * (t[1] - b[1]), t[2]])
                .collect();
            push_bar_tube(&mut out_p, &mut out_n, &mut out_uv, &mut out_idx, &mid_bar, &bar_du, r_mid, (56.0, 69.0), th, is_closed);
        }

        // Bottom bar: silver-blue lower bar on 1-tier railings, dark slate bottom bar on 2-tier railings.
        if has_bot_bar {
            let bot_bar: Vec<[f64; 3]> = bar_top
                .iter()
                .zip(&bar_bot)
                .map(|(&t, &b)| [t[0], b[1] + r_bot, t[2]])
                .collect();
            let v_band = if has_mid { (118.0, 125.0) } else { (56.0, 69.0) };
            push_bar_tube(&mut out_p, &mut out_n, &mut out_uv, &mut out_idx, &bot_bar, &bar_du, r_bot, v_band, th, is_closed);
        }

        // Vertical posts: open ends, every angled corner (> 12 deg) including octagonal cuts,
        // texture-aligned span posts on straight runs, and midpoint posts on long cut bevels.
        let mut posts: Vec<([f64; 3], [f64; 3])> = Vec::new();
        let min_post_gap = (r_post * 5.0).max(1.5);
        let push_unique = |posts: &mut Vec<([f64; 3], [f64; 3])>, t: [f64; 3], b: [f64; 3]| {
            if !posts.iter().any(|(pt, _)| r_plan_dist(*pt, t) < min_post_gap) {
                posts.push((t, b));
            }
        };
        let under_bar = |p: [f64; 3]| nearest_in_plan(&line, p).0 <= 0.5 * r_top;
        if !is_closed {
            let m = line.len() - 1;
            for (a, b) in [(line[0], line[1]), (line[m], line[m - 1])] {
                let t = r_lerp(a, b, (r_post / r_plan_dist(a, b).max(1e-4)).min(0.25));
                push_unique(&mut posts, t, foot(t));
            }
        }
        // Every angled vertex along the chamfered line, including both ends and any interior
        // vertex of a multi-step corner cut. A loop starts and ends on a side.
        for w in line.windows(3) {
            let (d0, d1) = (r_unit([w[1][0] - w[0][0], 0.0, w[1][2] - w[0][2]]), r_unit([w[2][0] - w[1][0], 0.0, w[2][2] - w[1][2]]));
            if r_dot(d0, d1).clamp(-1.0, 1.0).acos().to_degrees() > 12.0 {
                push_unique(&mut posts, w[1], foot(w[1]));
            }
        }
        // Midpoint post on any cut bevel segment off the original corner that spans > 3.5 m.
        for w in line.windows(2) {
            let seg_len = r_plan_dist(w[0], w[1]);
            let mid = r_lerp(w[0], w[1], 0.5);
            if seg_len > 3.5 && nearest_in_plan(&top_pts, mid).0 > 0.05 {
                push_unique(&mut posts, mid, foot(mid));
            }
        }
        for q in &chain {
            let (u0, u1) = (q.u[0], q.u[1]);
            let du = u1 - u0;
            if du.abs() > 1e-4 {
                let (u_lo, u_hi) = (u0.min(u1), u0.max(u1));
                let k_start = ((u_lo - 0.25) * 2.0).ceil() as i64;
                let k_end = ((u_hi - 0.25) * 2.0).floor() as i64;
                for k in k_start..=k_end {
                    let u_p = k as f64 * 0.5 + 0.25;
                    let t = (u_p - u0) / du;
                    if (0.01..=0.99).contains(&t) && under_bar(r_lerp(q.top[0], q.top[1], t)) {
                        push_unique(&mut posts, r_lerp(q.top[0], q.top[1], t), r_lerp(q.bot[0], q.bot[1], t));
                    }
                }
            }
            let seg_len = r_plan_dist(q.top[0], q.top[1]);
            if seg_len > 8.0 {
                let mid_t = r_lerp(q.top[0], q.top[1], 0.5);
                let mid_b = r_lerp(q.bot[0], q.bot[1], 0.5);
                if under_bar(mid_t) && !posts.iter().any(|(pt, _)| r_plan_dist(*pt, mid_t) < seg_len * 0.45) {
                    push_unique(&mut posts, mid_t, mid_b);
                }
            }
        }
        for (t, b) in posts {
            let y0 = if has_bot_bar { b[1] + r_bot * 0.5 } else { b[1] };
            let y1 = t[1] + lift(t) - r_top;
            push_vertical_post(&mut out_p, &mut out_n, &mut out_uv, &mut out_idx, t[0], t[2], y0, y1, r_post, th);
        }
    }

    if mirror[0] || mirror[1] {
        for uv in &mut out_uv {
            if mirror[0] {
                uv[0] *= 0.5;
            }
            if mirror[1] {
                uv[1] *= 0.5;
            }
        }
    }
    (out_p, out_n, out_uv, out_idx)
}

/// The top bar's centre line along a railing chain's top edge `top_pts`, cut round its corners
/// where its grind rail is (`rails::chamfered`), with each segment's texture length. A cut
/// chain's segments take its mean texture length per metre.
fn railing_bar_line(top_pts: &[[f64; 3]], du_seg: &[f64]) -> (Vec<[f64; 3]>, Vec<f64>) {
    let line = rails::chamfered(top_pts, 1.0);
    if line == top_pts {
        return (line, du_seg.to_vec());
    }
    let len = |w: &[[f64; 3]]| r_len(r_sub(w[1], w[0]));
    let per_m = du_seg.iter().sum::<f64>() / top_pts.windows(2).map(len).sum::<f64>().max(1e-9);
    let du = line.windows(2).map(|w| per_m * len(w)).collect();
    (line, du)
}

/// Solid wall collision quads under each chamfered railing corner bevel, from the railing's
/// floor line up to its top edge, so karts cannot drive through the diagonal 3D bars.
fn railing_chamfer_walls(
    course: &brres::Brres,
    place: &impl Fn([f64; 3]) -> [f64; 3],
    lifts: &[rails::RailingLift],
) -> Vec<CollisionTri> {
    let lift = |p: [f64; 3]| lifts.iter().map(|l| l.at(p)).sum::<f64>();
    let th = course.textures.get(RAILING_TEX).map_or(512.0, |t| t.height as f64);
    let mut out = vec![];
    for m in &course.models {
        for d in m.draws.iter().filter(|d| m.materials[d.mat_id as usize].name == "fence_m") {
            let obj = &m.objects[d.obj_id as usize];
            let positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| place(p)).collect();
            let (_, rail_tris) = split_railing_tris(&obj.indices, &obj.uvs, th);
            let quads = extract_railing_quads(&positions, &obj.uvs, &rail_tris, th);
            for (chain, is_closed) in chain_railing_quads(&quads) {
                let n = chain.len();
                let mut top_pts = Vec::with_capacity(n + 1);
                let mut bot_pts = Vec::with_capacity(n + 1);
                top_pts.push(chain[0].top[0]);
                bot_pts.push(chain[0].bot[0]);
                for q in &chain {
                    top_pts.push(q.top[1]);
                    bot_pts.push(q.bot[1]);
                }
                if is_closed {
                    top_pts[n] = top_pts[0];
                    bot_pts[n] = bot_pts[0];
                }
                let line = rails::chamfered(&top_pts, 1.0);
                let foot = |p: [f64; 3]| {
                    let (_, i, t) = nearest_in_plan(&top_pts, p);
                    let h = (r_lerp(top_pts[i], top_pts[i + 1], t)[1] - r_lerp(bot_pts[i], bot_pts[i + 1], t)[1]).max(0.0);
                    [p[0], p[1] - h, p[2]]
                };
                for w in line.windows(2) {
                    let mid = r_lerp(w[0], w[1], 0.5);
                    if nearest_in_plan(&top_pts, mid).0 <= 0.05 {
                        continue;
                    }
                    let (t0, t1) = ([w[0][0], w[0][1] + lift(w[0]), w[0][2]], [w[1][0], w[1][1] + lift(w[1]), w[1][2]]);
                    let (b0, b1) = (foot(w[0]), foot(w[1]));
                    // Double-sided wall quad (tag 2) so karts bounce cleanly off either side.
                    out.push(CollisionTri { v: [b0, t0, t1], tag: 2 });
                    out.push(CollisionTri { v: [b0, t1, b1], tag: 2 });
                    out.push(CollisionTri { v: [b0, t1, t0], tag: 2 });
                    out.push(CollisionTri { v: [b0, b1, t1], tag: 2 });
                }
            }
        }
    }
    out
}

/// The point of polyline `line` nearest `p` in plan: its distance, segment and fraction.
fn nearest_in_plan(line: &[[f64; 3]], p: [f64; 3]) -> (f64, usize, f64) {
    let mut best = (f64::MAX, 0, 0.0);
    for (i, w) in line.windows(2).enumerate() {
        let ab = [w[1][0] - w[0][0], 0.0, w[1][2] - w[0][2]];
        let l2 = r_dot(ab, ab);
        let t = if l2 < 1e-12 { 0.0 } else { (((p[0] - w[0][0]) * ab[0] + (p[2] - w[0][2]) * ab[2]) / l2).clamp(0.0, 1.0) };
        let d = r_plan_dist(r_lerp(w[0], w[1], t), p);
        if d < best.0 {
            best = (d, i, t);
        }
    }
    best
}
