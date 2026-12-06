//! The course's menu art and name, written over those of the course it replaces: the world map
//! diorama and its shadow, the popup photo, and the course name in every language.
//!
//! The diorama comes from two square images in the same frame: the board on a white background
//! and its shadow, white on black. The board is cut off its background and fitted the way the
//! shipped dioramas sit in `MapStage` (400x400) and `MapStageSelect` (384x420); the shadow
//! becomes `MapStageSh` (200x200), white with the shadow in alpha, at half the `MapStage` scale
//! as the shipped one is. The photo becomes `C_StageL` (825x465) and `C_StageS` (540x305), which
//! the map's popup shows through the `CourseBtn_00` card. Each image is ASTC encoded into a copy
//! of the shipped BNTX, so format, size, tiling, mip count and memory pool stay the same.

use crate::{bntx_writer, mals};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Sizes = BTreeMap<String, (usize, Option<PathBuf>)>;

/// Where the diorama goes, inclusive. The map draws every course's `MapStage` in the same
/// 150-unit pane (`P_Illust_00` in MapStageIllust_00) with no per-course scale, and the lot is
/// wide and flat, so it fills the texture's width and rests where the tallest shipped
/// dioramas reach (y 385) rather than in Moo Moo Meadows' box ([21, 24, 381, 375]).
const MAP_STAGE_BOX: [f64; 4] = [2.0, 2.0, 397.0, 385.0];
const SELECT_BOX: [f64; 4] = [2.0, 2.0, 381.0, 395.0];
/// Vertical over horizontal scale: a touch steeper than the art, which keeps the board in
/// proportion with the shipped dioramas.
const STRETCH_Y: f64 = 1.05;
/// Shadow image texels brighter than this are under the board; the background reaches 3.
const SHADOW_LIT: u8 = 3;
/// Opening radius, in source texels, that drops the palm trunks from the footprint.
const SHADOW_OPEN: usize = 24;
/// The footprint's alpha: the strongest any shipped `MapStageSh` uses.
const SHADOW_ALPHA: u8 = 255;
/// Background texels: this bright and this grey, reached from the image's border.
const BG_LUMA: u32 = 200;
const BG_CHROMA: u32 = 40;
/// Texels the foreground loses at its edge, so no white fringe survives.
const ERODE: usize = 2;
/// How far past the board's footprint the board itself may reach, in source texels, and how
/// light a neutral texel beyond that must be to count as a painted drop shadow.
const DROP_SHADOW_MARGIN: usize = 16;
const DROP_SHADOW_LUMA: u32 = 100;
/// Enclosed background, such as the gaps between the palms and under the arch, is a wide
/// patch: at least this many texels of area per texel of edge. Parking lines and white car
/// details are thin strokes and stay well below it.
const POCKET_WIDTH: f64 = 8.0;
const POCKET_MIN_AREA: usize = 500;
/// A gap in the palm fronds is small but ringed by leaves: at least this share of its edge
/// is green.
const POCKET_GREEN: f64 = 0.5;
const POCKET_GREEN_MIN_AREA: usize = 30;

/// An RGBA8 image.
pub struct Image {
    pub rgba: Vec<u8>,
    pub w: usize,
    pub h: usize,
}

pub fn load_png(path: &Path) -> Result<Image> {
    let mut dec = png::Decoder::new(std::io::BufReader::new(fs::File::open(path)?));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..w * h * 4].to_vec(),
        png::ColorType::Rgb => buf[..w * h * 3].chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => buf[..w * h].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf[..w * h * 2].chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        other => return Err(format!("{}: unsupported PNG colour type {other:?}", path.display()).into()),
    };
    Ok(Image { rgba, w, h })
}

/// The shipped stage name the menus use for a race course file's stage, such as `MooMooFarm_00`
/// for `Race_MooMooFarm_A_00`.
pub fn stage_of(race: &str) -> String {
    let stage = race.strip_prefix("Race_").unwrap_or(race);
    format!("{}_00", stage.split('_').next().unwrap_or(stage))
}

/// Every texel of `cond`'s 4-connected region from each start, where `cond` holds.
fn flood(w: usize, h: usize, starts: Vec<usize>, seen: &mut [bool], cond: &dyn Fn(usize) -> bool, mut edge: impl FnMut(usize)) -> Vec<usize> {
    let (mut region, mut stack) = (Vec::new(), starts);
    while let Some(i) = stack.pop() {
        if seen[i] {
            continue;
        }
        if !cond(i) {
            edge(i);
            continue;
        }
        seen[i] = true;
        region.push(i);
        let (x, y) = (i % w, i / w);
        for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
            if ok {
                stack.push(j);
            }
        }
    }
    region
}

/// The diorama with real alpha: the white background reached from the border becomes
/// transparent, then the enclosed background pockets, and the foreground's edge is eroded by
/// `ERODE` texels.
fn cutout(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let bg_like = |i: usize| {
        let p = &rgba[i * 4..i * 4 + 3];
        let (mx, mn) = (*p.iter().max().unwrap() as u32, *p.iter().min().unwrap() as u32);
        (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3 >= BG_LUMA && mx - mn <= BG_CHROMA
    };
    let mut bg = vec![false; w * h];
    let border: Vec<usize> = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, y * w + w - 1])).collect();
    flood(w, h, border, &mut bg, &bg_like, |_| {});
    // Background-like regions the border fill missed, judged by their shape and by what
    // surrounds them.
    let mut seen = bg.clone();
    for start in 0..w * h {
        if seen[start] || !bg_like(start) {
            continue;
        }
        let mut ring = std::collections::HashSet::new();
        let region = flood(w, h, vec![start], &mut seen, &bg_like, |i| {
            ring.insert(i);
        });
        let green = ring
            .iter()
            .filter(|&&i| {
                let p = &rgba[i * 4..i * 4 + 3];
                p[1] as i32 > p[0] as i32 + 20 && p[1] as i32 > p[2] as i32 + 20
            })
            .count();
        let (area, edge) = (region.len(), ring.len().max(1));
        let wide = area >= POCKET_MIN_AREA && area as f64 / edge as f64 >= POCKET_WIDTH;
        if wide || (area >= POCKET_GREEN_MIN_AREA && green as f64 / edge as f64 >= POCKET_GREEN) {
            for i in region {
                bg[i] = true;
            }
        }
    }
    for _ in 0..ERODE {
        bg = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                bg[i] || (x > 0 && bg[i - 1]) || (x + 1 < w && bg[i + 1]) || (y > 0 && bg[i - w]) || (y + 1 < h && bg[i + w])
            })
            .collect();
    }
    rgba.chunks_exact(4).zip(&bg).flat_map(|(p, &b)| [p[0], p[1], p[2], if b { 0 } else { 255 }]).collect()
}

/// Inclusive box of texels with alpha above `min`.
fn alpha_box(rgba: &[u8], w: usize, min: u8) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (i, p) in rgba.chunks_exact(4).enumerate() {
        if p[3] > min {
            let (x, y) = ((i % w) as f64, (i / w) as f64);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    }
    b
}

/// Source to destination: `dst = d0 + (src - s0) * scale`, per axis.
#[derive(Clone, Copy)]
struct Fit {
    scale: [f64; 2],
    s0: [f64; 2],
    d0: [f64; 2],
}

/// Scale `src` (an inclusive texel box) to fit `dst`, `stretch` times taller than wide,
/// centred across it and resting on its bottom edge.
fn fit(src: [f64; 4], dst: [f64; 4], stretch: f64) -> Fit {
    let (sw, sh) = (src[2] - src[0] + 1.0, src[3] - src[1] + 1.0);
    let (dw, dh) = (dst[2] - dst[0] + 1.0, dst[3] - dst[1] + 1.0);
    let sx = (dw / sw).min(dh / (sh * stretch));
    let scale = [sx, sx * stretch];
    let d0 = [dst[0] + (dw - sw * scale[0]) / 2.0, dst[3] + 1.0 - sh * scale[1]];
    Fit { scale, s0: [src[0], src[1]], d0 }
}

/// Texels within `r` (a square) of a set texel, or with every texel within `r` set.
fn box_filter(mask: &[bool], w: usize, h: usize, r: usize, all: bool) -> Vec<bool> {
    let pass = |m: &[bool], len: usize, lines: usize, at: &dyn Fn(usize, usize) -> usize| -> Vec<bool> {
        let mut out = vec![false; m.len()];
        for l in 0..lines {
            let mut pre = vec![0usize; len + 1];
            for k in 0..len {
                pre[k + 1] = pre[k] + m[at(l, k)] as usize;
            }
            for k in 0..len {
                let (lo, hi) = (k.saturating_sub(r), (k + r + 1).min(len));
                let n = pre[hi] - pre[lo];
                out[at(l, k)] = if all { n == hi - lo } else { n > 0 };
            }
        }
        out
    };
    let rows = pass(mask, w, h, &|l, k| l * w + k);
    pass(&rows, h, w, &|l, k| k * w + l)
}

/// The board's footprint in the shadow image: its largest lit region with holes filled and the
/// palm trunks opened away, all at one alpha.
fn footprint(luma: &[u8], w: usize, h: usize) -> Vec<bool> {
    let regions = |m: &[bool], want: bool| -> Vec<Vec<usize>> {
        let mut seen = vec![false; m.len()];
        (0..m.len()).filter_map(|s| (!seen[s] && m[s] == want).then(|| flood(w, h, vec![s], &mut seen, &|i| m[i] == want, |_| {}))).collect()
    };
    let lit: Vec<bool> = luma.iter().map(|&l| l > SHADOW_LIT).collect();
    let mut mask = vec![false; w * h];
    for i in regions(&lit, true).into_iter().max_by_key(Vec::len).unwrap_or_default() {
        mask[i] = true;
    }
    for hole in regions(&mask, false) {
        if !hole.iter().any(|&i| i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1) {
            for i in hole {
                mask[i] = true;
            }
        }
    }
    let opened = box_filter(&box_filter(&mask, w, h, SHADOW_OPEN, true), w, h, SHADOW_OPEN, false);
    opened.iter().zip(&mask).map(|(&o, &m)| o && m).collect()
}

/// Resample through `f` into a `w` x `h` image, averaging the source under each texel with
/// premultiplied alpha.
fn resample(src: &Image, f: Fit, w: usize, h: usize) -> Vec<u8> {
    let n = (1.0 / f.scale[0].min(f.scale[1])).ceil() as usize + 1;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0f64; 4];
            for j in 0..n {
                for i in 0..n {
                    let dx = x as f64 + (i as f64 + 0.5) / n as f64;
                    let dy = y as f64 + (j as f64 + 0.5) / n as f64;
                    let sx = f.s0[0] + (dx - f.d0[0]) / f.scale[0];
                    let sy = f.s0[1] + (dy - f.d0[1]) / f.scale[1];
                    if sx < 0.0 || sy < 0.0 || sx >= src.w as f64 || sy >= src.h as f64 {
                        continue;
                    }
                    let p = &src.rgba[(sy as usize * src.w + sx as usize) * 4..][..4];
                    let a = p[3] as f64;
                    for c in 0..3 {
                        acc[c] += p[c] as f64 * a;
                    }
                    acc[3] += a;
                }
            }
            let o = &mut out[(y * w + x) * 4..][..4];
            if acc[3] > 0.0 {
                for c in 0..3 {
                    o[c] = (acc[c] / acc[3]).round().clamp(0.0, 255.0) as u8;
                }
            }
            o[3] = (acc[3] / (n * n) as f64).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// 2x2 box filter.
fn halve(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (nw, nh) = (w / 2, h / 2);
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        for x in 0..nw {
            for c in 0..4 {
                let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(i, j)| rgba[((2 * y + j) * w + 2 * x + i) * 4 + c] as u32).sum();
                out[(y * nw + x) * 4 + c] = ((s + 2) / 4) as u8;
            }
        }
    }
    out
}

/// Area-averaged resize.
fn resize(src: &Image, w: usize, h: usize) -> Vec<u8> {
    if (src.w, src.h) == (w, h) {
        return src.rgba.clone();
    }
    let (fx, fy) = (src.w as f64 / w as f64, src.h as f64 / h as f64);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (x0, x1, y0, y1) = (x as f64 * fx, (x + 1) as f64 * fx, y as f64 * fy, (y + 1) as f64 * fy);
            let (mut acc, mut total) = ([0f64; 4], 0.0);
            for sy in y0.floor() as usize..(y1.ceil() as usize).min(src.h) {
                let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                for sx in x0.floor() as usize..(x1.ceil() as usize).min(src.w) {
                    let wgt = wy * (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                    for c in 0..4 {
                        acc[c] += src.rgba[(sy * src.w + sx) * 4 + c] as f64 * wgt;
                    }
                    total += wgt;
                }
            }
            for c in 0..4 {
                out[(y * w + x) * 4 + c] = (acc[c] / total).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// `MapStageSelect`, `MapStage` and `MapStageSh` images from the diorama art and its shadow.
pub fn dioramas(art: &Image, shadow: &Image) -> Result<Vec<(&'static str, Image)>> {
    let (sw, sh) = (art.w, art.h);
    if (shadow.w, shadow.h) != (sw, sh) {
        return Err(format!("diorama shadow is {}x{}, the art {sw}x{sh}", shadow.w, shadow.h).into());
    }
    let luma: Vec<u8> = shadow.rgba.chunks_exact(4).map(|p| ((299 * p[0] as u32 + 587 * p[1] as u32 + 114 * p[2] as u32 + 500) / 1000) as u8).collect();
    let foot = footprint(&luma, sw, sh);
    let mut cut = cutout(&art.rgba, sw, sh);
    // The art paints its own drop shadows on the background beside the board; the map draws the
    // shadow texture instead, so neutral grey to either side of the footprint's span in its row
    // goes. Rows the footprint misses are left alone: the shadow image fades out at the back of
    // the board, where the asphalt is the same grey.
    let spans: Vec<Option<(usize, usize)>> = (0..sh)
        .map(|y| {
            let row = &foot[y * sw..(y + 1) * sw];
            Some((row.iter().position(|&b| b)?, row.iter().rposition(|&b| b)?))
        })
        .collect();
    for (i, p) in cut.chunks_exact_mut(4).enumerate() {
        let (mx, mn) = (*p[..3].iter().max().unwrap() as u32, *p[..3].iter().min().unwrap() as u32);
        let beside = spans[i / sw].is_some_and(|(x0, x1)| i % sw + DROP_SHADOW_MARGIN < x0 || i % sw > x1 + DROP_SHADOW_MARGIN);
        if p[3] > 0 && beside && mx - mn <= BG_CHROMA && (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3 >= DROP_SHADOW_LUMA {
            p[3] = 0;
        }
    }
    let cut = Image { rgba: cut, w: sw, h: sh };
    let bbox = alpha_box(&cut.rgba, sw, 8);
    if bbox[0] > bbox[2] {
        return Err("the diorama art is all background".into());
    }
    let stage_fit = fit(bbox, MAP_STAGE_BOX, STRETCH_Y);
    let select = resample(&cut, fit(bbox, SELECT_BOX, STRETCH_Y), 384, 420);
    let stage = resample(&cut, stage_fit, 400, 400);
    // The shadow image's brightness fades towards the back, so only where it is lit counts, and
    // the whole footprint takes one alpha. It is resampled as alpha alone: every source texel is
    // opaque white for the average.
    let opaque = Image { rgba: foot.iter().flat_map(|&b| [if b { SHADOW_ALPHA } else { 0 }, 0, 0, 255]).collect(), w: sw, h: sh };
    let sh400: Vec<u8> = resample(&opaque, stage_fit, 400, 400).chunks_exact(4).flat_map(|p| [255, 255, 255, p[0]]).collect();
    Ok(vec![
        ("MapStageSelect", Image { rgba: select, w: 384, h: 420 }),
        ("MapStage", Image { rgba: stage, w: 400, h: 400 }),
        ("MapStageSh", Image { rgba: halve(&sh400, 400, 400), w: 200, h: 200 }),
    ])
}

fn layout_rel(kind: &str, stage: &str) -> String {
    format!("Layout/{kind}_{stage}.Nin_Ounce_NVN2.bntx.zs")
}

/// `C_StageL` and `C_StageS` images from the photo, each at its shipped texture's size.
pub fn popups(romfs: &Path, stage: &str, photo: &Image) -> Result<Vec<(&'static str, Image)>> {
    ["C_StageL", "C_StageS"]
        .into_iter()
        .map(|kind| {
            let tex = mkwtrack::bntx::parse(&mkwtrack::io::read_file(&romfs.join(layout_rel(kind, stage)))?)?.remove(0);
            let (w, h) = (tex.width as usize, tex.height as usize);
            Ok((kind, Image { rgba: resize(photo, w, h), w, h }))
        })
        .collect()
}

/// Write each image into a copy of the shipped `Layout/<kind>_<stage>` texture.
pub fn write_layouts(romfs: &Path, mod_root: &Path, stage: &str, images: &[(&str, Image)], sizes: &mut Sizes) -> Result<()> {
    fs::create_dir_all(mod_root.join("Layout"))?;
    for (kind, img) in images {
        let rel = layout_rel(kind, stage);
        let vanilla = romfs.join(&rel);
        let raw = bntx_writer::replace_image(&mkwtrack::io::read_file(&vanilla)?, &img.rgba, img.w, img.h)?;
        fs::write(mod_root.join(&rel), mkwtrack::io::compress(&raw)?)?;
        println!("layout {rel}: {}x{}", img.w, img.h);
        sizes.insert(rel, (raw.len(), Some(vanilla)));
    }
    Ok(())
}

/// The message labels that name the course: in `MsgMain`, the race's name, its condensed
/// `(adjust)` form and the stage's area name; in `Ver140`, the stage's music title.
fn name_labels(romfs: &Path, race: &str, stage: &str) -> Result<[Vec<String>; 2]> {
    let main = vec![format!("Name_{race}"), format!("Adjust_Name_{race}"), format!("Name_{stage}")];
    // The music title is the `BgmTitle_` entry that reads the stage's American English name.
    let mals = romfs.join("Mals/USen");
    let area = mals::entries(&fs::read(mals.join("MsgMain.msarc"))?)?;
    let name = area.iter().find(|e| e.0 == "CourseArea.msbt" && e.1 == main[2]).ok_or_else(|| format!("USen MsgMain has no {}", main[2]))?.2.clone();
    let titles: Vec<String> = mals::entries(&fs::read(mals.join("Ver140.msarc"))?)?.into_iter().filter(|e| e.1.starts_with("BgmTitle_") && e.2 == name).map(|e| e.1).collect();
    if titles.len() != 1 {
        return Err(format!("{} USen music titles read {name:?}: {titles:?}", titles.len()).into());
    }
    Ok([main, titles])
}

/// Set the course's name to `name` in every language's `MsgMain` and `Ver140` message archive,
/// after any control tags the shipped text opens with. Returns how many entries changed.
pub fn write_names(romfs: &Path, mod_root: &Path, race: &str, stage: &str, name: &str, sizes: &mut Sizes) -> Result<usize> {
    let labels = name_labels(romfs, race, stage)?;
    let mut langs: Vec<PathBuf> = fs::read_dir(romfs.join("Mals"))?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect();
    langs.sort();
    let mut total = 0;
    for lang in &langs {
        for (file, labels) in ["MsgMain.msarc", "Ver140.msarc"].iter().zip(&labels) {
            let vanilla = lang.join(file);
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let Some((bytes, n)) = mals::rewrite(&fs::read(&vanilla)?, &refs, name)? else { continue };
            let rel = vanilla.strip_prefix(romfs)?.to_string_lossy().into_owned();
            fs::create_dir_all(mod_root.join(&rel).parent().unwrap())?;
            fs::write(mod_root.join(&rel), &bytes)?;
            sizes.insert(rel, (bytes.len(), Some(vanilla)));
            total += n;
        }
    }
    println!("course name {name:?}: {total} entries in {} languages ({}, {})", langs.len(), labels[0].join(", "), labels[1].join(", "));
    Ok(total)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RACE: &str = "Race_MooMooFarm_A_00";
    const STAGE: &str = "MooMooFarm_00";

    /// The game files, where this machine has them.
    pub(crate) fn romfs() -> Option<PathBuf> {
        let p = PathBuf::from(std::env::var("HOME").ok()?).join("Games/MKW Dump/updates/917504/romfs");
        if !p.is_dir() {
            eprintln!("skipped: no game files at {}", p.display());
        }
        p.is_dir().then_some(p)
    }

    fn scratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("prop-actor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn table(romfs: &Path) -> mkwtrack::restbl::ResourceSizeTable {
        let dir = romfs.join("System/Resource");
        let path = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).find(|p| p.to_string_lossy().contains("ResourceSizeTable.")).unwrap();
        mkwtrack::restbl::ResourceSizeTable::parse(&mkwtrack::io::read_file(&path).unwrap()).unwrap()
    }

    #[test]
    fn stage_names() {
        assert_eq!(stage_of(RACE), STAGE);
        assert_eq!(stage_of("Race_DKSpaceport_A_00"), "DKSpaceport_00");
    }

    #[test]
    fn fit_rests_on_the_box_bottom() {
        let f = fit([0.0, 0.0, 99.0, 49.0], MAP_STAGE_BOX, STRETCH_Y);
        assert!((f.d0[1] + 50.0 * f.scale[1] - (MAP_STAGE_BOX[3] + 1.0)).abs() < 1e-9);
        assert!((f.scale[1] / f.scale[0] - STRETCH_Y).abs() < 1e-12);
        assert!(f.d0[0] >= MAP_STAGE_BOX[0] && f.d0[0] + 100.0 * f.scale[0] <= MAP_STAGE_BOX[2] + 1.0 + 1e-9);
    }

    #[test]
    fn cutout_clears_border_background_and_wide_pockets() {
        // 60x60 white, a 40x40 red board with a 20x20 white hole (wide: area 400, edge 80, but
        // under the minimum area, so it stays) and a green-ringed 6x6 gap (cleared).
        let (w, h) = (60, 60);
        let mut rgba = [255u8; 4].repeat(w * h);
        for y in 10..50 {
            for x in 10..50 {
                let c = if (14..34).contains(&x) && (14..34).contains(&y) { [255, 255, 255, 255] } else if (38..46).contains(&x) && (38..46).contains(&y) { [20, 200, 20, 255] } else { [200, 30, 30, 255] };
                rgba[(y * w + x) * 4..][..4].copy_from_slice(&c);
            }
        }
        for y in 39..45 {
            for x in 39..45 {
                rgba[(y * w + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let cut = cutout(&rgba, w, h);
        let a = |x: usize, y: usize| cut[(y * w + x) * 4 + 3];
        assert_eq!(a(2, 2), 0);
        assert_eq!(a(20, 20), 255, "small white hole kept");
        assert_eq!(a(41, 41), 0, "green-ringed gap cleared");
        assert_eq!(a(10, 10), 0, "edge eroded");
        assert_eq!(a(12, 30), 255);
    }

    /// Each written layout texture is ASTC 4x4 sRGB with one mip, keeps the shipped memory pool
    /// block and every byte outside the image, and fits the size table entry `write_sizes`
    /// gives it (the shipped entry plus any growth and 4 KiB).
    fn check_layouts(romfs: &Path, out: &Path, images: &[(&str, Image)], sizes: &Sizes) {
        let table = table(romfs);
        for (kind, img) in images {
            let rel = layout_rel(kind, STAGE);
            let raw = mkwtrack::io::read_file(&out.join(&rel)).unwrap();
            let shipped = mkwtrack::io::read_file(&romfs.join(&rel)).unwrap();
            let tex = mkwtrack::bntx::parse(&raw).unwrap().remove(0);
            assert_eq!((tex.format, tex.mip_count, tex.width as usize, tex.height as usize), (0x2D06, 1, img.w, img.h), "{rel}");
            assert_eq!(crate::le::u64_at(&raw, 0x40), 0x58, "{rel}: memory pool pointer");
            assert_eq!(crate::le::u64_at(&raw, 0x28), 0x58 + 0x140, "{rel}: texture info after the pool");
            assert_eq!(raw.len(), shipped.len(), "{rel}");
            let start = tex.mip_offsets[0];
            assert!(raw[..start] == shipped[..start], "{rel}: header changed");
            let entry = table.get(&rel).unwrap() as usize;
            assert_eq!(sizes[&rel].0, raw.len());
            assert!(raw.len() <= entry, "{rel}: {} bytes, size table {entry}", raw.len());
            let back = mkwtrack::bntx::decode(&raw, &tex, 4096).unwrap();
            // Colour counts by how much of it shows.
            let pre = |p: &[u8]| [0, 1, 2].map(|c| p[c] as f64 * p[3] as f64 / 255.0).into_iter().chain([p[3] as f64]).collect::<Vec<f64>>();
            let se: f64 = back.rgba.chunks_exact(4).zip(img.rgba.chunks_exact(4)).flat_map(|(a, b)| pre(a).into_iter().zip(pre(b)).map(|(x, y)| (x - y).powi(2))).sum();
            let psnr = 10.0 * (255.0f64.powi(2) / (se / img.rgba.len() as f64).max(1e-9)).log10();
            assert!(psnr > 30.0, "{rel}: {psnr:.1} dB");
        }
    }

    #[test]
    fn diorama_and_shadow_layouts() {
        let Some(romfs) = romfs() else { return };
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let (art, shadow) = (load_png(&assets.join("diorama.png")).unwrap(), load_png(&assets.join("diorama-shadow.png")).unwrap());
        let images = dioramas(&art, &shadow).unwrap();
        assert_eq!(images.iter().map(|i| i.0).collect::<Vec<_>>(), ["MapStageSelect", "MapStage", "MapStageSh"]);
        // The shadow is white with the footprint in alpha.
        assert!(images[2].1.rgba.chunks_exact(4).all(|p| p[..3] == [255, 255, 255]));
        assert!(images[2].1.rgba.chunks_exact(4).any(|p| p[3] == 255));
        let out = scratch("diorama");
        let mut sizes = Sizes::new();
        write_layouts(&romfs, &out, STAGE, &images, &mut sizes).unwrap();
        check_layouts(&romfs, &out, &images, &sizes);
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn popup_layouts() {
        let Some(romfs) = romfs() else { return };
        // A stand-in photo: the real one is a frame of the game and stays out of the repo.
        let (w, h) = (1280, 720);
        let rgba = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 128, 255]).collect();
        let images = popups(&romfs, STAGE, &Image { rgba, w, h }).unwrap();
        assert_eq!(images.iter().map(|i| (i.0, i.1.w, i.1.h)).collect::<Vec<_>>(), [("C_StageL", 825, 465), ("C_StageS", 540, 305)]);
        let out = scratch("popup");
        let mut sizes = Sizes::new();
        write_layouts(&romfs, &out, STAGE, &images, &mut sizes).unwrap();
        check_layouts(&romfs, &out, &images, &sizes);
        fs::remove_dir_all(out).unwrap();
    }

    /// The control tags a shown text opens with, such as `<0.2>`.
    fn tags(s: &str) -> &str {
        let mut end = 0;
        while s[end..].starts_with('<') {
            end += s[end..].find('>').map_or(s.len() - end, |e| e + 1);
        }
        &s[..end]
    }

    #[test]
    fn course_name_in_every_language() {
        let Some(romfs) = romfs() else { return };
        let out = scratch("names");
        let mut sizes = Sizes::new();
        let n = write_names(&romfs, &out, RACE, STAGE, "Coconut Mall", &mut sizes).unwrap();
        let langs = fs::read_dir(romfs.join("Mals")).unwrap().filter(|e| e.as_ref().unwrap().path().is_dir()).count();
        // Four entries per language in MsgMain (two area names) and one music title.
        assert_eq!(n, 5 * langs);
        let table = table(&romfs);
        let mut named = 0;
        for (rel, (bytes, _)) in &sizes {
            let (new, old) = (mals::entries(&fs::read(out.join(rel)).unwrap()).unwrap(), mals::entries(&fs::read(romfs.join(rel)).unwrap()).unwrap());
            assert_eq!(new.len(), old.len(), "{rel}");
            for (a, b) in new.iter().zip(&old) {
                let ours = [format!("Name_{RACE}"), format!("Adjust_Name_{RACE}"), format!("Name_{STAGE}"), "BgmTitle_254".into()].contains(&a.1);
                if ours {
                    assert_eq!(a.2, format!("{}Coconut Mall", tags(&b.2)), "{rel} {}/{}", a.0, a.1);
                    named += 1;
                } else {
                    assert_eq!(a, b, "{rel}");
                }
            }
            // A table entry for the new size, as `write_sizes` sets it, fits.
            let entry = table.get(rel).unwrap() as usize + bytes.saturating_sub(fs::metadata(romfs.join(rel)).unwrap().len() as usize) + 4096;
            assert!(*bytes <= entry, "{rel}");
        }
        assert_eq!(named, n);
        assert_eq!(sizes.len(), 2 * langs);
        fs::remove_dir_all(out).unwrap();
    }
}
