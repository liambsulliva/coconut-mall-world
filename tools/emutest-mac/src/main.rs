use serde_json::{json, Value};
use std::{
    env,
    error::Error,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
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

struct Debug(BufReader<TcpStream>);
impl Debug {
    fn connect(port: u16, guest: &mut Guest) -> Result<Self> {
        let start = Instant::now();
        loop {
            if let Some(status) = guest.0.try_wait()? {
                return Err(format!("eden-cli exited with {status}").into());
            }
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
                stream.set_read_timeout(Some(Duration::from_secs(60)))?;
                return Ok(Self(BufReader::new(stream)));
            }
            if start.elapsed() > Duration::from_secs(60) {
                return Err("The debug server did not start within 60 seconds".into());
            }
            sleep(Duration::from_millis(250));
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let line = json!({"method": method, "params": params}).to_string() + "\n";
        self.0.get_mut().write_all(line.as_bytes())?;
        let mut reply = String::new();
        self.0.read_line(&mut reply)?;
        let mut reply: Value = serde_json::from_str(&reply)?;
        if let Some(error) = reply.get("error").and_then(Value::as_str) {
            return Err(format!("{method}: {error}").into());
        }
        Ok(reply["result"].take())
    }

    fn press(&mut self, buttons: &[&str]) -> Result<()> {
        match self.call("input", json!({"buttons": buttons, "frames": 5})) {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("frames were presented within") => Ok(()),
            Err(e) => Err(e),
        }
    }
}

// The driver reaches only a cup's first race.
fn cup_for(course: &str) -> Option<&'static str> {
    Some(match course.to_lowercase().as_str() {
        "mario bros. circuit" => "mushroom cup",
        "desert hills" => "flower cup",
        "dk pass" => "star cup",
        "koopa troopa beach" => "shell cup",
        "peach beach" => "banana cup",
        "cheep cheep falls" => "leaf cup",
        "moo moo meadows" => "lightning cup",
        _ => return None,
    })
}

// The buttons for the screen the OCR text shows, or None while it loads or animates.
fn next_press(text: &str, cup: &str, idle: Duration) -> Option<&'static [&'static str]> {
    let has = |s| text.contains(s);
    if has("to start") {
        Some(&["L", "R"])
    } else if (has("mariokart") || has("mario kart")) && has("world") && !has("single player") {
        // World map boot loading screen also displays the Mario Kart World logo; only probe
        // L+R sparingly so boot loading is not stalled by input timeouts.
        if idle > Duration::from_secs(15) {
            Some(&["L", "R"])
        } else {
            None
        }
    } else if has("start grand prix?") || (has("single player") && has("free roam")) {
        Some(&["A"])
    } else if has("grand prix") && has("time trials") {
        Some(&["A"])
    } else if has(" cup") && !has("grand prix") {
        Some(if has(cup) { &["A"] } else { &["Right"] })
    } else if idle > Duration::from_secs(4) {
        // Character and kart select show little text, so confirm whatever is highlighted.
        Some(&["A"])
    } else {
        None
    }
}

fn run_ocr(helper: &Path, frame: &Path) -> Result<Option<String>> {
    let mut child = Command::new(helper)
        .arg(frame)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if child.try_wait()?.is_some() {
            let out = child.wait_with_output()?;
            if !out.status.success() {
                return Err(format!("OCR failed: {}", String::from_utf8_lossy(&out.stderr)).into());
            }
            return Ok(Some(
                String::from_utf8_lossy(&out.stdout)
                    .to_lowercase()
                    .replace('\n', " / "),
            ));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("  OCR timed out after 15s, skipping frame");
            return Ok(None);
        }
        sleep(Duration::from_millis(50));
    }
}

fn run(out: &Path, course: &str, module: Option<&Path>, drive_secs: u64) -> Result<()> {
    let cup = cup_for(course).ok_or("No menu route for this course; pick the first race of a cup")?;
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
    let helper = out.join("ocr");
    let status = Command::new("swiftc")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/ocr.swift"))
        .arg("-o")
        .arg(&helper)
        .status()?;
    if !status.success() {
        return Err("Could not compile the OCR helper".into());
    }
    let port = 40000 + (std::process::id() % 20000) as u16;
    let log = fs::File::create(out.join("emulator.log"))?;
    let mut guest = Guest(
        Command::new(CLI)
            .arg("-g")
            .arg(user.join("Games/MKW Dump/updates/917504/exefs/main"))
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("EDEN_NX2_DEBUG_SERVER", format!("127.0.0.1:{port}"))
            .stdout(log.try_clone()?)
            .stderr(log)
            .stdin(Stdio::null())
            .spawn()?,
    );
    let mut debug = Debug::connect(port, &mut guest)?;
    let start = Instant::now();
    let mut last_press = Instant::now();
    let mut polls = 0;
    let mut saved = 0;
    let mut course_seen = false;
    let mut intro_at = None;
    let mut hud_frames = 0;
    // OCR often cuts the intro's course name short ("moo mo"), so match its first 6 characters.
    let key: String = course.to_lowercase().chars().take(6).collect();
    while start.elapsed() < Duration::from_secs(300) {
        if let Some(status) = guest.0.try_wait()? {
            return Err(format!("eden-cli exited with {status}").into());
        }
        let shot = match debug.call("screenshot", json!({"save": true, "timeout_s": 5})) {
            Ok(shot) => shot,
            Err(error) if error.to_string().contains("no frame was presented") => continue,
            Err(error) => return Err(error),
        };
        let frame = out.join("latest.png");
        fs::rename(shot["path"].as_str().ok_or("screenshot gave no path")?, &frame)?;
        let Some(text) = run_ocr(&helper, &frame)? else {
            continue;
        };
        polls += 1;
        // Keep about one frame in five for the contact sheet.
        if polls % 5 == 1 {
            let kept = out.join(format!("frame-{saved:03}.png"));
            fs::copy(&frame, &kept)?;
            fs::write(kept.with_extension("txt"), &text)?;
            saved += 1;
        }
        course_seen |= text.contains(&key) && !text.contains("cup") && !text.contains("grand prix");
        if course_seen && intro_at.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(120) {
            fs::copy(&frame, out.join(format!("frame-{saved:03}.png")))?;
            return Err("The course never finished loading (no race HUD 120 seconds after its title)".into());
        }
        hud_frames = if race_hud(&frame)? { hud_frames + 1 } else { 0 };
        if course_seen && hud_frames >= 2 {
            fs::copy(&frame, out.join(format!("frame-{saved:03}.png")))?;
            let logs = fs::read(out.join("emulator.log"))?;
            let patched =
                String::from_utf8_lossy(&logs).contains("LayeredFS patches applied successfully");
            if patched != module.is_some() {
                return Err("LayeredFS log disagrees with selected mod".into());
            }
            eprintln!("Race HUD at {} seconds", start.elapsed().as_secs());
            if drive_secs > 0 {
                // Hold accelerate in short 60-frame bursts (below eden-cli's 10s input timeout)
                // and capture screenshots across the course to validate gameplay.
                let drive_start = Instant::now();
                let mut d_idx = 0usize;
                while drive_start.elapsed() < Duration::from_secs(drive_secs) {
                    if let Some(status) = guest.0.try_wait()? {
                        return Err(format!("eden-cli exited during drive with {status}").into());
                    }
                    let _ = debug.call("input", json!({"buttons": ["A"], "frames": 60}));
                    if let Ok(shot) = debug.call("screenshot", json!({"save": true, "timeout_s": 5})) {
                        if let Some(p) = shot["path"].as_str() {
                            let dst = out.join(format!("drive-{d_idx:03}.png"));
                            let _ = fs::rename(p, &dst);
                            let _ = fs::copy(&dst, &frame);
                            d_idx += 1;
                        }
                    }
                }
                eprintln!("Captured {d_idx} drive screenshots over {drive_secs}s");
            }
            return Ok(());
        }
        if !course_seen && hud_frames == 0 {
            if let Some(buttons) = next_press(&text, cup, last_press.elapsed()) {
                eprintln!(
                    "{:>4}s {} on: {}",
                    start.elapsed().as_secs(),
                    buttons.join("+"),
                    text.chars().take(100).collect::<String>()
                );
                debug.press(buttons)?;
                last_press = Instant::now();
                sleep(Duration::from_millis(900));
                continue;
            }
        }
        sleep(Duration::from_millis(300));
    }
    Err("Timed out waiting for the selected course and lap counter".into())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut course = "Moo Moo Meadows".to_string();
    let mut module = None;
    let mut drive_secs = 0u64;
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("Missing option value")?;
        match flag.as_str() {
            "--course" => course = value,
            "--mod" => module = Some(PathBuf::from(value)),
            "--drive-secs" => drive_secs = value.parse()?,
            _ => return Err(format!("Unknown option {flag}").into()),
        }
    }
    use std::os::unix::fs::DirBuilderExt;
    let root = env::current_dir()?.join("tmp/emutest-mac");
    fs::create_dir_all(&root)?;
    let out = root.join(format!("run-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&out)?;
    eprintln!("{}", out.display());
    let mut result = run(&out, &course, module.as_deref(), drive_secs);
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
    let drive_frames: Vec<_> = frames
        .iter()
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("drive-")))
        .cloned()
        .collect();
    if !drive_frames.is_empty() {
        let _ = Command::new("magick")
            .args(["montage", "-quiet"])
            .args(&drive_frames)
            .args(["-thumbnail", "480x270", "-tile", "3x", "-geometry", "+4+4"])
            .arg(out.join("drive-contact.png"))
            .status();
    }
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(
            &json!({"ok":result.is_ok(),"error":result.as_ref().err().map(ToString::to_string),"course":course,"mod":module,"screenshots":frames.len()}),
        )?,
    )?;
    result
}
