use glam::Vec3;
use mkwtrack::{
    banc::hash_of,
    byml::{vec3, Byml},
    catalog::Catalog,
    doc::Document,
    workspace::Workspace,
};
use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = env::current_dir()?.join("tmp/emutest-mac");
    let romfs = PathBuf::from(env::var("HOME")?).join("Games/MKW Dump/updates/917504/romfs");
    let catalog = Catalog::load(&romfs, &out.join("catalog-cache"), &|line| {
        eprintln!("{line}")
    })?;
    let workspace = Workspace {
        romfs,
        mods_root: out.join("mods"),
    };
    let mut document =
        Document::new(workspace.load("Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs", None)?);
    let grid = document
        .actors()
        .iter()
        .find(|actor| {
            actor.str_or("Name", "") == "StartPosition"
                && actor
                    .get("Dynamic")
                    .and_then(|d| d.get("StartPositionId"))
                    .and_then(Byml::as_f64)
                    == Some(23.0)
        })
        .ok_or("Course has no start position 23")?;
    let yaw = vec3(grid.get("Rotate"), [0.0; 3])[1];
    let (position, rotation, _) = document
        .transform(hash_of(grid))
        .ok_or("Missing grid transform")?;
    for offset in [-1.6, 0.0, 1.6] {
        let at = position + rotation * (6.0 * Vec3::Z + offset * Vec3::X);
        document
            .add_actor(&catalog, "CmnObj_ItemBox000_A_00", at, yaw)
            .ok_or("Item box missing from catalog")?;
    }
    let result = workspace.save(
        &document.file,
        &document.root,
        document.pad.as_ref(),
        "GridBoxes",
        &document.deleted,
        Some(&catalog),
    );
    if !result.ok {
        return Err(result.errors.join(", ").into());
    }
    println!("{}", workspace.mods_root.join("GridBoxes").display());
    Ok(())
}
