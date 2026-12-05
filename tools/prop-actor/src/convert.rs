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
    for bp in brres_paths {
        let source = Path::new(bp).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for (wii_name, tex) in brres::load_textures(&fs::read(bp)?).map_err(|e| format!("{bp}: {e}"))? {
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
            imgs.push(upscale::Image { rgba: lifted, width: tex.width as usize, height: tex.height as usize });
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
        // BC1 keeps no useful alpha; cutout comes from the `_Msk` texture either way.
        let channels = if *has_alpha && format == bntx_writer::Format::Rgba8 { [2, 3, 4, 5] } else { [2, 3, 4, 1] };
        let raw = bntx_writer::build_format(&sw, img.width, img.height, &img.rgba, true, channels, format);
        write_maybe_zs(&tex_dir.join(format!("{sw}.bntx.zs")), &raw)?;
        total_raw += raw.len();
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
        ("Metal", [120u8, 95, 255, 255]),  // brushed metal handrails, escalators, columns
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

    fs::write(tex_dir.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;
    println!("Wrote {} BNTX textures + PBR Nrm/Mix ({total_raw} raw bytes) to {}", manifest.len(), tex_dir.display());
    Ok(())
}

const MODEL_USAGE: &str = "usage: prop-actor model COURSE.brres OUT.bfres.zs FILE_NAME MODEL_NAME [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] \
[--kmp COURSE.kmp] [--skybox VRCORN.brres] [--escalator ESCALATOR.brres] [--romfs ROMFS] [--donor MODEL] [--material NAME] [--cutout-material NAME]";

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
pub fn model(args: &[String]) -> Result<()> {
    let home = PathBuf::from(env::var("HOME")?);
    let mut kmp_path = None;
    let mut skybox_path = None;
    let mut escalator_path = None;
    let mut romfs = home.join("Games/MKW Dump/updates/917504/romfs");
    let mut donor_model = "CmnObj_SignBoardWarioStadium000".to_string();
    let mut material = "Mt_CmnTex_Stage_WarioStadium_A_WallContainerParts".to_string();
    let mut cutout = "Mt_CmnTex_Stage_WarioStadium_A_LargeSignboard".to_string();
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
            "--romfs" => romfs = v.into(),
            "--donor" => donor_model = v,
            "--material" => material = v,
            "--cutout-material" => cutout = v,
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
    let donor = Donor::load(&donor_path)?;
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
    let metal_mix = switch_tex_name("Metal", "Mix");

    let uv_span = |arr: &[[f64; 2]]| -> f64 {
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for p in arr {
            x0 = x0.min(p[0]);
            x1 = x1.max(p[0]);
            y0 = y0.min(p[1]);
            y1 = y1.max(p[1]);
        }
        (x1 - x0).max(y1 - y0)
    };

    let course = brres::load(&fs::read(src)?).map_err(|e| format!("{src}: {e}"))?;
    let mut parts = vec![];
    for m in &course.models {
        for (k, d) in m.draws.iter().enumerate() {
            let obj = m.objects.get(d.obj_id as usize).ok_or_else(|| format!("{}: no object {}", m.name, d.obj_id))?;
            let mat = m.materials.get(d.mat_id as usize).ok_or_else(|| format!("{}: no material {}", m.name, d.mat_id))?;
            if obj.indices.is_empty() {
                continue;
            }
            // Skip volumetric spotlight cones (rendered as solid white walls without additive
            // blending) and static Wii boost strips (replaced with Mario Kart World dash panels).
            if matches!(mat.name.as_str(), "spot_m" | "ef_dushBoard") {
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
            // Treat translucent fountain water (`water_m`) as cutout so transparent spray pixels
            // do not render as solid black spikes.
            let is_cutout = (mat.cutout || mat.name == "water_m") && has_alpha;
            let mix_tex = match mat.name.as_str() {
                "yuka1_m" | "yuka2_m" | "glass_m" | "water_m" | "ef_sea" => &tile_mix,
                "pole_m" | "fence_m" | "decoration_m" => &metal_mix,
                _ => &matte_mix,
            };
            let mut textures = BTreeMap::new();
            textures.insert("_n0".to_string(), flat_nrm.clone());
            textures.insert("mix0".to_string(), mix_tex.clone());
            if let Some(t) = tex {
                textures.insert("_a0".to_string(), switch_tex_name(t, "Alb"));
                if is_cutout {
                    textures.insert("_msk0".to_string(), switch_tex_name(t, "Msk"));
                }
            }
            let mut positions: Vec<[f64; 3]> = obj.positions.iter().map(|&p| place(p)).collect();
            let mut normals: Vec<[f64; 3]> = obj.normals.iter().map(|&n| turn(n)).collect();
            let mut uvs = if has_shadow && obj.has_uv1 && uv_span(&obj.uv1) > uv_span(&obj.uvs) {
                obj.uv1.clone()
            } else {
                obj.uvs.clone()
            };
            let mut indices = obj.indices.clone();

            // Keep only overhead skylight glass from `glass_m` (drop opaque vertical balcony
            // slabs) and make roof skylight + fountain water double-sided so they never backface-cull.
            if mat.name == "glass_m" {
                let mut kept = Vec::with_capacity(indices.len());
                for tri in indices.chunks_exact(3) {
                    let (p0, p1, p2) = (positions[tri[0] as usize], positions[tri[1] as usize], positions[tri[2] as usize]);
                    let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
                    let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
                    let nx = e1[1] * e2[2] - e1[2] * e2[1];
                    let ny = e1[2] * e2[0] - e1[0] * e2[2];
                    let nz = e1[0] * e2[1] - e1[1] * e2[0];
                    let len = (nx * nx + ny * ny + nz * nz).sqrt();
                    let min_y = p0[1].min(p1[1]).min(p2[1]);
                    if len > 1e-6 && (ny / len).abs() > 0.35 && (min_y > 12.0 || (ny / len).abs() > 0.995) {
                        kept.extend_from_slice(tri);
                    }
                }
                if kept.is_empty() {
                    continue;
                }
                indices = kept;
            }
            if matches!(mat.name.as_str(), "glass_m" | "water_m") {
                let base = positions.len() as u32;
                let back_nrm: Vec<[f64; 3]> = normals.iter().map(|n| [-n[0], -n[1], -n[2]]).collect();
                let mut back_ix = Vec::with_capacity(indices.len());
                for tri in indices.chunks_exact(3) {
                    back_ix.extend([base + tri[0], base + tri[2], base + tri[1]]);
                }
                positions.extend_from_within(..);
                normals.extend(back_nrm);
                uvs.extend_from_within(..);
                indices.extend(back_ix);
            }

            parts.push(Part {
                name: format!("{}_{k}_{}", m.name, obj.name),
                material: format!("{}_{k}", mat.name),
                donor_material: if is_cutout { cutout.clone() } else { material.clone() },
                textures,
                positions,
                normals,
                uvs,
                indices,
            });
        }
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
                let offsets: &[f64] = if id == 0x0260 { &[-1250.0, 1250.0] } else { &[0.0] };
                for &x_off in offsets {
                    for (dk, d) in m.draws.iter().enumerate() {
                        let obj = &m.objects[d.obj_id as usize];
                        let mat = &m.materials[d.mat_id as usize];
                        if obj.indices.is_empty() {
                            continue;
                        }
                        let mut textures = BTreeMap::new();
                        textures.insert("_n0".to_string(), flat_nrm.clone());
                        textures.insert("mix0".to_string(), metal_mix.clone());
                        if let Some(t) = mat.textures.first() {
                            textures.insert("_a0".to_string(), switch_tex_name(t, "Alb"));
                        }
                        let xform_p = |p: [f64; 3]| {
                            let [sx, sy, sz] = [(p[0] + x_off) * gscale[0], p[1] * gscale[1], p[2] * gscale[2]];
                            let (wx, wz) = (rc * sx + rs * sz, -rs * sx + rc * sz);
                            place([gpos[0] + wx, gpos[1] + sy, gpos[2] + wz])
                        };
                        let xform_n = |n: [f64; 3]| {
                            let (wx, wz) = (rc * n[0] + rs * n[2], -rs * n[0] + rc * n[2]);
                            turn([wx, n[1], wz])
                        };
                        parts.push(Part {
                            name: format!("esc_{esc_idx}_{dk}_{}", obj.name),
                            material: format!("esc_{esc_idx}_{dk}_{}", mat.name),
                            donor_material: material.clone(),
                            textures,
                            positions: obj.positions.iter().map(|&p| xform_p(p)).collect(),
                            normals: obj.normals.iter().map(|&n| xform_n(n)).collect(),
                            uvs: obj.uvs.clone(),
                            indices: obj.indices.clone(),
                        });
                    }
                    esc_idx += 1;
                }
            }
        }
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
    for p in &mut parts {
        if donor.samplers(&p.donor_material).iter().any(|s| s == "_occ0") {
            p.textures.entry("_occ0".to_string()).or_insert_with(|| white_occ.clone());
        }
    }
    let raw = bfres_writer::build(file_name, model_name, &parts, &donor)?;
    write_maybe_zs(Path::new(out), &raw)?;
    let verts: usize = parts.iter().map(|p| p.positions.len()).sum();
    println!("wrote {out}: {} parts, {verts} vertices, {} bytes before zstd", parts.len(), raw.len());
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
    for t in &kcl_tris {
        let tag = match kcl::classify(t.flag) {
            Some(kcl::Surface::Road) => {
                n_road += 1;
                0
            }
            Some(kcl::Surface::OffRoad) => {
                n_off += 1;
                1
            }
            Some(kcl::Surface::Wall) => {
                n_wall += 1;
                2
            }
            Some(kcl::Surface::Boost) => {
                n_boost += 1;
                3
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
            let offsets: &[f64] = if id == 0x0260 { &[-1250.0, 1250.0] } else { &[0.0] };
            for &x_off in offsets {
                let xform = |p: [f64; 3]| {
                    let [sx, sy, sz] = [(p[0] + x_off) * gscale[0], p[1] * gscale[1], p[2] * gscale[2]];
                    let (wx, wz) = (rc * sx + rs * sz, -rs * sx + rc * sz);
                    place([gpos[0] + wx, gpos[1] + sy, gpos[2] + wz])
                };
                for t in &esc_tris {
                    let tag = match kcl::classify(t.flag) {
                        Some(kcl::Surface::Wall) => 2,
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
        "wrote {out}: {} tris (road={n_road} offroad={n_off} wall={n_wall} boost={n_boost} esc={n_esc} skipped={n_skip}), {} bytes before zstd, start floor y={start_floor_y:?}",
        tris.len(),
        raw.len()
    );
    Ok(())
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
    fn texture_names_are_safe() {
        assert_eq!(switch_tex_name("sh_road.01", "Alb"), "Stage_CoconutMall_sh_road_01_Alb");
        assert_eq!(switch_tex_name("a b\u{FFFD}", "Msk"), "Stage_CoconutMall_a_b__Msk");
    }
}
