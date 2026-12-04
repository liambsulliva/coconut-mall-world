use serde_json::json;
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
            events.push(format!("{time}.5:-{code}"));
        }
    };
    for time in (30..=120).step_by(10) {
        press(time, &[9, 11]);
    }
    let mut time = 132;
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
        time += 10;
    }
    Ok(events.join(","))
}

fn run(out: &Path, course: &str, module: Option<&Path>, route: &str) -> Result<()> {
    let user = PathBuf::from(env::var("HOME")?);
    let template = user.join(".local/share/lichii");
    let home = out.join("home");
    let data = home.join(".local/share/lichii");
    for name in ["keys", "nand", "sdmc"] {
        copy_dir(&template.join(name), &data.join(name))?;
    }
    if let Some(dir) = module {
        if !dir.join("romfs").is_dir() {
            return Err("--mod must contain romfs/".into());
        }
        copy_dir(dir, &data.join("load").join(TITLE).join("test"))?;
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
        if shot.status.code() == Some(3) {
            continue;
        }
        if !shot.status.success() {
            return Err(format!(
                "Window capture failed: {}",
                String::from_utf8_lossy(&shot.stderr)
            )
            .into());
        }
        let text = String::from_utf8_lossy(&shot.stdout).to_lowercase();
        fs::write(frame.with_extension("txt"), &*text)?;
        step += 1;
        course_seen |= text.contains(&course.to_lowercase());
        let lap = text
            .lines()
            .any(|s| matches!(s.trim().replace(' ', "").as_str(), "1/3" | "2/3" | "3/3"));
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
    let mut route = "a".to_string();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("Missing option value")?;
        match flag.as_str() {
            "--course" => course = value,
            "--mod" => module = Some(PathBuf::from(value)),
            "--route" => route = value,
            _ => return Err(format!("Unknown option {flag}").into()),
        }
    }
    use std::os::unix::fs::DirBuilderExt;
    let root = env::current_dir()?.join("tmp/emutest-mac");
    fs::create_dir_all(&root)?;
    let out = root.join(format!("run-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&out)?;
    eprintln!("{}", out.display());
    let mut result = run(&out, &course, module.as_deref(), &route);
    let mut frames = fs::read_dir(&out)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "png"))
        .collect::<Vec<_>>();
    frames.sort();
    if !frames.is_empty() {
        let sheet = Command::new("magick")
            .arg("montage")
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
