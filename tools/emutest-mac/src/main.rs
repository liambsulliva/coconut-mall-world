use serde_json::json;
use std::os::unix::process::ExitStatusExt;
use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const CLI: &str = "/Applications/lichii.app/Contents/MacOS/eden-cli";
const TITLE: &str = "0400C3F00006E000";

struct Guest(Child);
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), dest)?;
        } else {
            return Err(format!("Unexpected link or special file in {}", from.display()).into());
        }
    }
    Ok(())
}

fn input_script(route: &str) -> Result<String> {
    let mut events = Vec::new();
    let mut press = |time: usize, keys: &[i32]| {
        for code in keys {
            events.push(format!("{time}:{code}"));
        }
        for code in keys {
            let duration = if (79..=82).contains(code) { "12" } else { "5" };
            events.push(format!("{time}.{duration}:-{code}"));
        }
    };
    for time in (10..=30).step_by(10) {
        press(time, &[9, 11]);
    }
    let mut time = 42;
    for step in route.split(',').chain(std::iter::repeat("a").take(12)) {
        let key = match step {
            "a" => Some(4),
            "up" => Some(82),
            "down" => Some(81),
            "left" => Some(80),
            "right" => Some(79),
            "wait" => None,
            other => return Err(format!("Unknown route step {other}").into()),
        };
        if let Some(code) = key {
            press(time, &[code]);
        }
        time += 5;
    }
    Ok(events.join(","))
}

fn race_hud(path: &Path) -> Result<bool> {
    let frame = image::open(path)?.into_rgb8();
    let width = frame.width();
    let height = width * 9 / 16;
    if height == 0 || height > frame.height() {
        return Ok(false);
    }
    let top = frame.height() - height;
    let fraction = |x, y, w, h, gold| {
        let mut count = 0u32;
        for i in x..x + w {
            for j in y..y + h {
                let [r, g, b] = frame.get_pixel(i * width / 1280, top + j * height / 720).0;
                if if gold {
                    r > 190 && g > 127 && b < 90
                } else {
                    r > 220 && g > 220 && b > 220
                } {
                    count += 1;
                }
            }
        }
        count as f32 / (w * h) as f32
    };
    Ok((0.3..0.6).contains(&fraction(42, 652, 36, 36, true))
        && (0.15..0.32).contains(&fraction(80, 650, 60, 40, false))
        && (0.05..0.2).contains(&fraction(150, 650, 110, 40, false)))
}

fn run(out: &Path, course: &str, module: Option<&Path>, route: &str) -> Result<()> {
    let user = PathBuf::from(env::var("HOME")?);
    let template = user.join(".local/share/lichii");
    let home = out.join("home");
    let data = home.join(".local/share/lichii");
    for name in ["nand", "sdmc"] {
        copy_dir(&template.join(name), &data.join(name))?;
    }
    let keys = env::var_os("MKW_KEYS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let profile_keys = template.join("keys");
            if profile_keys.join("prod.keys").is_file() {
                profile_keys
            } else {
                user.join("Games")
            }
        });
    let private_keys = data.join("keys");
    fs::create_dir_all(&private_keys)?;
    for name in ["prod.keys", "title.keys"] {
        let source = keys.join(name);
        if name == "title.keys" && !source.exists() {
            continue;
        }
        if !fs::metadata(&source).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Err(format!("Missing or empty {name} in {}", keys.display()).into());
        }
        fs::copy(source, private_keys.join(name))?;
    }
    if let Some(dir) = module {
        if !dir.join("romfs").is_dir() {
            return Err("--mod must contain romfs/".into());
        }
        copy_dir(dir, &data.join("load").join(TITLE).join("test"))?;
    }
    if let Ok(filter) = env::var("MKW_LOG_FILTER") {
        let config = home.join(".config/lichii");
        fs::create_dir_all(&config)?;
        fs::write(config.join("sdl2-config.ini"), format!("[Miscellaneous]\nlog_filter = {filter}\n"))?;
    }
    let helper = out.join("capture");
    let status = Command::new("swiftc")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/capture.swift"))
        .arg("-o")
        .arg(&helper)
        .status()?;
    if !status.success() {
        return Err("Could not compile the window capture helper".into());
    }
    let script = input_script(route)?;
    let log = fs::File::create(out.join("emulator.log"))?;
    let mut guest = Guest(
        Command::new(CLI)
            .arg("-g")
            .arg(user.join("Games/MKW Dump/updates/917504/exefs/main"))
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("EDEN_NX2_KEY_SCRIPT", script)
            .stdout(log.try_clone()?)
            .stderr(log)
            .stdin(Stdio::null())
            .spawn()?,
    );
    let start = Instant::now();
    let mut step = 0;
    let mut course_seen = false;
    let mut hud_frames = 0;
    while start.elapsed() < Duration::from_secs(480) {
        sleep(Duration::from_secs(5));
        if let Some(status) = guest.0.try_wait()? {
            return Err(format!("eden-cli exited with {status}").into());
        }
        let frame = out.join(format!("frame-{step:03}.png"));
        let shot = Command::new(&helper)
            .arg(guest.0.id().to_string())
            .arg(&frame)
            .output()?;
        if shot.status.code() == Some(3) || shot.status.signal() == Some(14) {
            eprintln!("Capture unavailable at {} seconds", start.elapsed().as_secs());
            hud_frames = 0;
            continue;
        }
        if !shot.status.success() {
            return Err(format!(
                "Window capture failed ({}): {}",
                shot.status,
                String::from_utf8_lossy(&shot.stderr)
            )
            .into());
        }
        let text = String::from_utf8_lossy(&shot.stdout).to_lowercase();
        fs::write(frame.with_extension("txt"), &*text)?;
        eprintln!(
            "Captured frame {step} at {} seconds",
            start.elapsed().as_secs()
        );
        step += 1;
        // OCR often cuts the intro's course name short ("moo mo"), so match its first 6 characters.
        let key: String = course.to_lowercase().chars().take(6).collect();
        let intro = text.contains(&key)
            && !text.contains("cup")
            && !text.contains("grand prix");
        course_seen |= intro;
        eprintln!(
            "OCR: {}",
            text.lines().take(10).collect::<Vec<_>>().join(" / ")
        );
        let lap = race_hud(&frame)?;
        hud_frames = if lap { hud_frames + 1 } else { 0 };
        if course_seen && hud_frames >= 2 {
            let logs = fs::read(out.join("emulator.log"))?;
            let patched =
                String::from_utf8_lossy(&logs).contains("LayeredFS patches applied successfully");
            if patched != module.is_some() {
                return Err("LayeredFS log disagrees with selected mod".into());
            }
            return Ok(());
        }
    }
    Err("Timed out waiting for the selected course and lap counter".into())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut course = "Moo Moo Meadows".to_string();
    let mut module = None;
    let mut route = None;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("Missing option value")?;
        match flag.as_str() {
            "--course" => course = value,
            "--mod" => module = Some(PathBuf::from(value)),
            "--route" => route = Some(value),
            _ => return Err(format!("Unknown option {flag}").into()),
        }
    }
    use std::os::unix::fs::DirBuilderExt;
    let root = env::current_dir()?.join("tmp/emutest-mac");
    fs::create_dir_all(&root)?;
    let out = root.join(format!("run-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&out)?;
    eprintln!("{}", out.display());
    let default_route = match course.to_lowercase().as_str() {
        "moo moo meadows" => "a,a,a,a,right,right,right,right,right,right",
        "mario bros. circuit" => "a,a,a,a",
        _ if route.is_some() => "",
        _ => return Err("Pass --route for a course without a built-in route".into()),
    };
    let mut result = run(
        &out,
        &course,
        module.as_deref(),
        route.as_deref().unwrap_or(default_route),
    );
    let mut frames = fs::read_dir(&out)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "png"))
        .collect::<Vec<_>>();
    frames.sort();
    if !frames.is_empty() {
        let sheet = Command::new("magick")
            .args(["montage", "-quiet"])
            .args(&frames)
            .args(["-thumbnail", "320x180", "-tile", "4x", "-geometry", "+2+2"])
            .arg(out.join("contact.png"))
            .status();
        if result.is_ok() && !sheet.is_ok_and(|s| s.success()) {
            result = Err("Could not write the contact sheet".into());
        }
    }
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(
            &json!({"ok":result.is_ok(),"error":result.as_ref().err().map(ToString::to_string),"course":course,"mod":module,"screenshots":frames.len()}),
        )?,
    )?;
    result
}
