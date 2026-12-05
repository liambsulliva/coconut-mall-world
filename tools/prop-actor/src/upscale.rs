//! 4x texture upscaling with Real-ESRGAN (`realesrgan-ncnn-vulkan`), so Wii-resolution textures
//! hold up beside Mario Kart World's.
//!
//! Each texture is padded with a wrapped border first, so tiling textures stay seamless, and the
//! border is cropped off afterwards. Real-ESRGAN only sees colour; alpha is scaled bilinearly.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub const FACTOR: usize = 4;

pub struct Image {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

fn pad_of(w: usize, h: usize) -> usize {
    (w.min(h) / 4).clamp(2, 32)
}

fn write_png(path: &Path, rgba: &[u8], w: usize, h: usize) -> Result<()> {
    let mut enc = png::Encoder::new(fs::File::create(path)?, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgba)?;
    Ok(())
}

fn read_png(path: &Path) -> Result<Image> {
    let mut dec = png::Decoder::new(fs::File::open(path)?);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..w * h * 4].to_vec(),
        png::ColorType::Rgb => buf[..w * h * 3].chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        other => return Err(format!("{}: unexpected PNG colour type {other:?}", path.display()).into()),
    };
    Ok(Image { rgba, width: w, height: h })
}

/// Bilinear sample of channel `c` at (x, y) with wrapped edges.
fn sample(img: &Image, c: usize, x: f32, y: f32) -> f32 {
    let (w, h) = (img.width as isize, img.height as isize);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |xx: isize, yy: isize| img.rgba[((yy.rem_euclid(h) * w + xx.rem_euclid(w)) * 4) as usize + c] as f32;
    let (x0, y0) = (x0 as isize, y0 as isize);
    let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
    let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
    top * (1.0 - fy) + bottom * fy
}

/// Halve with a 2x2 box filter until neither side exceeds `max`.
fn fit(mut img: Image, max: usize) -> Image {
    while img.width > max || img.height > max {
        let (nw, nh) = ((img.width / 2).max(1), (img.height / 2).max(1));
        let mut out = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)]
                        .iter()
                        .map(|&(dx, dy)| img.rgba[(((2 * y + dy).min(img.height - 1)) * img.width + (2 * x + dx).min(img.width - 1)) * 4 + c] as u32)
                        .sum();
                    out[(y * nw + x) * 4 + c] = ((s + 2) / 4) as u8;
                }
            }
        }
        img = Image { rgba: out, width: nw, height: nh };
    }
    img
}

/// Upscale every image 4x in one Real-ESRGAN run, capping each side at `max`.
pub fn upscale(tool: &Path, model: &str, work: &Path, images: &[Image], max: usize) -> Result<Vec<Image>> {
    let _ = fs::remove_dir_all(work);
    let (src, dst) = (work.join("in"), work.join("out"));
    for d in [&src, &dst] {
        fs::create_dir_all(d)?;
    }
    // The tool runs from its own folder to find its models, so hand it absolute paths.
    let (src, dst) = (fs::canonicalize(&src)?, fs::canonicalize(&dst)?);
    for (i, img) in images.iter().enumerate() {
        let p = pad_of(img.width, img.height);
        let (pw, ph) = (img.width + 2 * p, img.height + 2 * p);
        let mut padded = vec![255u8; pw * ph * 4];
        for y in 0..ph {
            for x in 0..pw {
                let sx = (x + img.width - p % img.width) % img.width;
                let sy = (y + img.height - p % img.height) % img.height;
                let s = (sy * img.width + sx) * 4;
                padded[(y * pw + x) * 4..(y * pw + x) * 4 + 3].copy_from_slice(&img.rgba[s..s + 3]);
            }
        }
        write_png(&src.join(format!("{i:04}.png")), &padded, pw, ph)?;
    }
    let status = Command::new(tool)
        .args(["-i".as_ref(), src.as_os_str(), "-o".as_ref(), dst.as_os_str(), "-n".as_ref(), model.as_ref(), "-s".as_ref(), "4".as_ref(), "-f".as_ref(), "png".as_ref()])
        .current_dir(tool.parent().unwrap_or(Path::new(".")))
        .status()?;
    if !status.success() {
        return Err(format!("{} exited with {status}", tool.display()).into());
    }
    images
        .iter()
        .enumerate()
        .map(|(i, img)| {
            let up = read_png(&dst.join(format!("{i:04}.png")))?;
            let p = pad_of(img.width, img.height) * FACTOR;
            let (w, h) = (img.width * FACTOR, img.height * FACTOR);
            if up.width < w + p || up.height < h + p {
                return Err(format!("upscaled image {i} is {}x{}, expected {}x{}", up.width, up.height, w + 2 * p, h + 2 * p).into());
            }
            let mut rgba = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let s = ((y + p) * up.width + x + p) * 4;
                    let d = (y * w + x) * 4;
                    rgba[d..d + 3].copy_from_slice(&up.rgba[s..s + 3]);
                    let (sx, sy) = ((x as f32 + 0.5) / FACTOR as f32 - 0.5, (y as f32 + 0.5) / FACTOR as f32 - 0.5);
                    rgba[d + 3] = sample(img, 3, sx, sy).round() as u8;
                }
            }
            Ok(fit(Image { rgba, width: w, height: h }, max))
        })
        .collect()
}
