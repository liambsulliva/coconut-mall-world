//! The COCONUT MALL ball that hangs under the central skylight: the Wii's `mii_balloon`, at KMP
//! `GOBJ` `0x0160`. On the Wii a CHR0 turns its one bone once around +Y every 798 frames.
//!
//! The ball is an actor of its own, a copy of a shipped light pole (`SHIPPED`) that turns by GPU
//! motion: the vertex shader reads each frame's bone transforms from a motion texture, and the
//! actor's model info plays the pole's `CmnObj_LightPoleSnowMountain000_Rotate_A`, which turns
//! its bone `Rotate` once around +Y every 600 frames. The ball plays it at `MOTION_RATE`, half
//! speed, so it turns once every 1200 frames, 20 s. The copy keeps the pole's motion files by
//! reference, so the pole keeps its own on other courses. The ball's model takes the pole's
//! `Vp_Motion_*` user data and puts every vertex on bone `MOTION_BONE`, with materials copied
//! from the DK elevator, whose GPU motion materials are lit by an occlusion map like the course's.

use crate::kmp;
use mkwtrack::byml::{self, Byml};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The Wii object id of the ball.
pub const GOBJ: u16 = 0x0160;
/// The shipped actor whose motion turns the ball.
pub const SHIPPED: &str = "LightPoleSnowMountain000";
/// Its copy, which draws the ball.
pub const PART: &str = "CMallBall000";
/// The bone of `SHIPPED`'s motion rig that turns: `Skl_Root` is 0, `Rotate` is 1.
pub const MOTION_BONE: u8 = 1;
/// Motion frames the ball plays each game frame, set as `GpuMotionAutoAnimUpdateFrame`, the
/// shipped rate field: Banzai Bill rolls through its 25 frames at 0.08 and the 3D sign turns
/// at 1. Half the pole's rate makes the ball turn 0.3° a frame. The motion keeps its frames and
/// loop, so the turn still wraps seamlessly.
pub const MOTION_RATE: f32 = 0.5;
/// The model the ball's materials come from. Its materials enable GPU motion and take
/// `_a0`, `_n0`, `_occ0` and `mix0`, with `_msk0` on the cutout one.
pub const MATERIAL_DONOR: &str = "CmnObj_ElevatorDonkeyKong000";
pub const MATERIAL: &str = "Mt_CmnTex_Stage_DonkeyKong_SteelWall_00";
pub const CUTOUT_MATERIAL: &str = "Mt_CmnTex_Stage_DonkeyKong_ExpandedMetal_00";

/// The shipped GymlArchive and RSDB names of an actor and its model take `CmnObj_{part}`.
pub fn actor(part: &str) -> String {
    format!("CmnObj_{part}_A_00")
}

/// The ball's model file, under `Model/` in the mod and beside the course model `model` writes.
pub fn model_file() -> String {
    format!("CmnObj_{PART}.CmnObj_{PART}_A.bfres.zs")
}

/// Where the Wii hangs the ball, in Wii units.
pub fn spot(k: &kmp::Kmp) -> Option<[f64; 3]> {
    k.rows("GOBJ").iter().find(|r| r["id"][0] as u16 == GOBJ).map(|r| kmp::vec3(r, "pos"))
}

/// The ball's model bounds, from which its copied entries take their culling and load sizes.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Bounds {
    fn center(&self) -> [f32; 3] {
        [0, 1, 2].map(|k| (self.min[k] + self.max[k]) / 2.0)
    }

    fn radius(&self) -> f32 {
        let e = [0, 1, 2].map(|k| (self.max[k] - self.min[k]) / 2.0);
        (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt()
    }
}

fn xyz(v: [f32; 3]) -> Byml {
    Byml::Map([("X", v[0]), ("Y", v[1]), ("Z", v[2])].into_iter().map(|(k, x)| (k.to_string(), Byml::F32(x))).collect())
}

/// Overwrite each of `keys` that is there with `v`, keeping the number's type.
fn set(root: &mut Byml, keys: &[&str], v: f32) {
    for key in keys {
        if let Some(field) = root.get_mut(key) {
            *field = match field {
                Byml::F64(_) => Byml::F64(v as f64),
                Byml::I32(_) => Byml::I32(v.round() as i32),
                Byml::U32(_) => Byml::U32(v.round() as u32),
                _ => Byml::F32(v),
            };
        }
    }
}

/// A copy of a 1.8.0 GymlArchive entry of the shipped pole's `_A` variant, renamed to `PART`,
/// or `None` for other entries and for the pole's collision and bake, which the ball, hanging
/// out of reach under a roof, goes without. The model info keeps naming the pole's motion
/// animation, and the bounds the game culls and loads the actor by fit the ball.
pub fn actor_entry(name: &str, data: &[u8], model_bytes: usize, bounds: Bounds) -> Result<Option<(String, Vec<u8>)>> {
    let shipped = format!("CmnObj_{SHIPPED}");
    if !(name.contains(&actor(SHIPPED)) || name.contains(&format!("{shipped}.{shipped}_A."))) {
        return Ok(None);
    }
    // The folder that holds the entry: `ActorGParam`, `ModelInfoGParam`, `ShapeParam` and so on.
    let kind = name.rsplit('/').nth(1).unwrap_or("");
    if name.starts_with("Phive/") || matches!(kind, "PhysicsGParam" | "BakeLightList") {
        return Ok(None);
    }
    let (mut root, version) = byml::from_bytes(data)?;
    let motion = root.get("GameModelInfo").cloned();
    let object = root.get("Components").and_then(|c| c.get("ObjectRef")).cloned();
    crate::rename(&mut root, SHIPPED, PART);
    let (center, radius) = (bounds.center(), bounds.radius());
    // Far enough that the ball is there wherever it can be seen from, and its motion runs.
    let reach = (4.0 * radius).max(1000.0);
    match kind {
        "ActorGParam" => {
            if let Some(Byml::Map(c)) = root.get_mut("Components") {
                c.remove("PhysicsRef");
                // The pole's object parameters name the bone its motion turns, which the ball
                // shares, and live in a pack this tool leaves alone.
                if let Some(o) = object {
                    c.insert("ObjectRef".into(), o);
                }
            }
        }
        "ModelInfoGParam" => {
            if let (Some(game), Some(Byml::Map(m))) = (motion, root.get_mut("GameModelInfo")) {
                for key in ["GpuMotionAnimArray", "GpuMotionAutoAnimArray"] {
                    if let Some(v) = game.get(key) {
                        m.insert(key.to_string(), v.clone());
                    }
                }
                if let Some(Byml::Array(anims)) = m.get_mut("GpuMotionAutoAnimArray") {
                    for anim in anims {
                        if let Byml::Map(a) = anim {
                            a.insert("GpuMotionAutoAnimUpdateFrame".into(), Byml::F32(MOTION_RATE));
                        }
                    }
                }
            }
            if let Byml::Map(m) = &mut root {
                m.remove("BakeLightInfo");
                m.remove("IncludeBakeLight");
                m.insert("ModelExistenceDefinition".into(), Byml::Str("ImmovableDynamic".into()));
            }
        }
        "ActorInfoGParam" => {
            if let Byml::Map(m) = &mut root {
                m.insert("ModelAABBMin".into(), xyz(bounds.min));
                m.insert("ModelAABBMax".into(), xyz(bounds.max));
                m.insert("ModelCenter".into(), xyz(center));
            }
            set(&mut root, &["ModelRadius"], radius);
            set(&mut root, &["ActorRadius"], radius + 10.0);
            set(&mut root, &["CalcDist", "LoadDist"], reach);
            if let Some(heap) = root.get_mut("RenderModelHeapSize").and_then(|h| h.get_mut("Default")) {
                let shipped = heap.as_f64().unwrap_or(0.0);
                *heap = Byml::I32(((model_bytes as f64 * 1.5).max(shipped) / 256.0).ceil() as i32 * 256);
            }
        }
        "FmdbExSummaryGParam" => {
            if let Byml::Map(m) = &mut root {
                m.insert("BoundingMin".into(), xyz(bounds.min));
                m.insert("BoundingMax".into(), xyz(bounds.max));
                m.insert("SphereBBCenter".into(), xyz(center));
            }
            set(&mut root, &["SphereBBRadius"], radius);
        }
        _ => {}
    }
    Ok(Some((name.replace(SHIPPED, PART), byml::to_bytes(&root, version, false)?)))
}

/// A copy of the shipped pole's RSDB Actor row, renamed to `PART`.
pub fn rsdb_row(rows: &[Byml]) -> Option<Byml> {
    let shipped = format!("/{}.", actor(SHIPPED));
    let mut row = rows.iter().find(|r| r.get("__RowId").and_then(Byml::as_str).is_some_and(|id| id.contains(&shipped)))?.clone();
    crate::rename(&mut row, SHIPPED, PART);
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: Vec<(&str, Byml)>) -> Byml {
        Byml::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    const BOUNDS: Bounds = Bounds { min: [-10.0, -12.0, -10.0], max: [10.0, 14.0, 10.0] };

    fn copy(name: &str, root: &Byml) -> Option<(String, Byml)> {
        let data = byml::to_bytes(root, 7, false).unwrap();
        actor_entry(name, &data, 100_000, BOUNDS).unwrap().map(|(n, out)| (n, byml::from_bytes(&out).unwrap().0))
    }

    #[test]
    fn model_info_keeps_the_pole_motion_and_names_the_ball_model() {
        let fmab = format!("Work/Model/CmnTex/CmnTex_Motion/CmnTex_Motion_CmnObj_{SHIPPED}/output/anim/CmnTex_Motion_CmnObj_{SHIPPED}.fmab");
        let anim = format!("CmnObj_{SHIPPED}_Rotate_A");
        let info = map(vec![
            ("BakeLightInfo", Byml::Str(format!("Work/Gyml/BakeLightList/{}.gear__BakeLightList.gyml", actor(SHIPPED)))),
            ("IncludeBakeLight", Byml::Bool(true)),
            (
                "GameModelInfo",
                map(vec![
                    ("GpuMotionAnimArray", Byml::Array(vec![Byml::Str(fmab.clone())])),
                    ("GpuMotionAutoAnimArray", Byml::Array(vec![map(vec![("GpuMotionAutoAnimName", Byml::Str(anim.clone()))])])),
                ]),
            ),
            ("ModelExistenceDefinition", Byml::Str("ImmovableDynamic".into())),
            ("ModelResource", Byml::Array(vec![map(vec![("Fmdb", Byml::Str(format!("Work/Model/CmnObj/CmnObj_{SHIPPED}/output/CmnObj_{SHIPPED}_A.fmdb")))])])),
        ]);
        let (name, root) = copy(&format!("Gyml/Component/ModelInfoGParam/{}.gear__ModelInfoGParam.bgyml", actor(SHIPPED)), &info).unwrap();
        assert_eq!(name, format!("Gyml/Component/ModelInfoGParam/{}.gear__ModelInfoGParam.bgyml", actor(PART)));
        let game = root.get("GameModelInfo").unwrap();
        assert_eq!(game.get("GpuMotionAnimArray").and_then(Byml::as_array).unwrap()[0], Byml::Str(fmab));
        assert_eq!(game.get("GpuMotionAutoAnimArray").and_then(Byml::as_array).unwrap()[0].get("GpuMotionAutoAnimName"), Some(&Byml::Str(anim)));
        let fmdb = root.get("ModelResource").and_then(Byml::as_array).unwrap()[0].get("Fmdb").and_then(Byml::as_str).unwrap().to_string();
        assert_eq!(fmdb, format!("Work/Model/CmnObj/CmnObj_{PART}/output/CmnObj_{PART}_A.fmdb"));
        assert!(root.get("BakeLightInfo").is_none() && root.get("IncludeBakeLight").is_none());
    }

    /// The frames `SHIPPED`'s `_Rotate_A` motion takes to turn once at rate 1. Its motion texture's
    /// `Vp_Motion_AnimLengthArray` gives 601 rows, the last the same pose as the first, and it
    /// loops (`Vp_Motion_AnimLoopArray` `True`): 0.6° a frame.
    const POLE_TURN_FRAMES: f64 = 600.0;

    /// The rate the game plays each of a model info's auto motions at: 1 where it sets none.
    fn motion_rates(info: &Byml) -> Vec<f64> {
        let anims = info.get("GameModelInfo").and_then(|g| g.get("GpuMotionAutoAnimArray")).and_then(Byml::as_array).unwrap();
        anims.iter().map(|a| a.get("GpuMotionAutoAnimUpdateFrame").and_then(Byml::as_f64).unwrap_or(1.0)).collect()
    }

    #[test]
    fn ball_turns_once_every_twenty_seconds() {
        assert_eq!(360.0 / (POLE_TURN_FRAMES / MOTION_RATE as f64), 0.3);
        let Some(romfs) = crate::stage_ui::tests::romfs() else { return };
        let pack = crate::find_file(&romfs.join("System/GymlArchive"), "modelinfo_general_format.Product_").unwrap();
        let files = mkwtrack::sarc::read(&mkwtrack::io::read_file(&pack).unwrap()).unwrap();
        let name = format!("Gyml/Component/ModelInfoGParam/{}.gear__ModelInfoGParam.bgyml", actor(SHIPPED));
        let (out_name, out) = actor_entry(&name, &files[&name], 100_000, BOUNDS).unwrap().unwrap();
        let (ball, _) = byml::from_bytes(&out).unwrap();
        let (pole, _) = byml::from_bytes(&files[&name]).unwrap();
        // The pole keeps its shipped rate; only the copy slows down.
        assert_eq!(motion_rates(&pole), [1.0]);
        let rates = motion_rates(&ball);
        assert_eq!(rates, [MOTION_RATE as f64]);
        assert_eq!(POLE_TURN_FRAMES / rates[0], 1200.0, "{out_name} turns once every 20 s at 60 fps");
    }

    #[test]
    fn copy_leaves_out_collision_bake_and_other_variants() {
        let gparam = map(vec![(
            "Components",
            map(vec![
                ("ModelInfoRef", Byml::Str(format!("Work/Gyml/Component/ModelInfoGParam/{}.gear__ModelInfoGParam.gyml", actor(SHIPPED)))),
                ("PhysicsRef", Byml::Str(format!("Work/Gyml/Component/PhysicsGParam/{}.gear__PhysicsGParam.gyml", actor(SHIPPED)))),
                ("ObjectRef", Byml::Str(format!("Work/Gyml/Component/ObjectGParam/{}.game__ObjectGParam.gyml", actor(SHIPPED)))),
            ]),
        )]);
        let (_, root) = copy(&format!("Gyml/ActorGParam/{}.gear__ActorGParam.bgyml", actor(SHIPPED)), &gparam).unwrap();
        let c = root.get("Components").unwrap();
        assert!(c.get("PhysicsRef").is_none());
        assert!(c.get("ModelInfoRef").and_then(Byml::as_str).unwrap().contains(&actor(PART)));
        assert!(c.get("ObjectRef").and_then(Byml::as_str).unwrap().contains(&actor(SHIPPED)));
        for skipped in [
            format!("Phive/ShapeParam/{}.phive__ShapeParam.bgyml", actor(SHIPPED)),
            format!("Gyml/Component/PhysicsGParam/{}.gear__PhysicsGParam.bgyml", actor(SHIPPED)),
            format!("Gyml/BakeLightList/{}.gear__BakeLightList.bgyml", actor(SHIPPED)),
            format!("Gyml/ActorGParam/CmnObj_{SHIPPED}_B_00.gear__ActorGParam.bgyml"),
        ] {
            assert!(copy(&skipped, &gparam).is_none(), "{skipped}");
        }
    }

    #[test]
    fn actor_info_fits_the_ball() {
        let info = map(vec![
            ("ActorRadius", Byml::F32(19.6)),
            ("CalcDist", Byml::F32(8.0)),
            ("LoadDist", Byml::F32(500.0)),
            ("ModelRadius", Byml::F32(12.1)),
            ("RenderModelHeapSize", map(vec![("Default", Byml::I32(1000))])),
        ]);
        let (_, root) = copy(&format!("Gyml/ActorInfoGParam/{}.game__ActorInfoGParam.bgyml", actor(SHIPPED)), &info).unwrap();
        let f = |k: &str| root.get(k).and_then(Byml::as_f64).unwrap();
        let r = BOUNDS.radius() as f64;
        assert!((f("ModelRadius") - r).abs() < 1e-4);
        assert_eq!(f("CalcDist"), 1000.0);
        assert_eq!(root.get("ModelCenter").and_then(|c| c.get("Y")).and_then(Byml::as_f64), Some(1.0));
        assert_eq!(root.get("RenderModelHeapSize").and_then(|h| h.get("Default")), Some(&Byml::I32(150_016)));
    }

    #[test]
    fn fmdb_summary_is_found_by_its_model_name() {
        let s = map(vec![("SphereBBRadius", Byml::F32(12.1)), ("BoundingMin", xyz([0.0; 3]))]);
        let name = format!("Gyml/FmdbExSummaryGParam/CmnObj_{SHIPPED}.CmnObj_{SHIPPED}_A.gear__FmdbExSummaryGParam.bgyml");
        let (new_name, root) = copy(&name, &s).unwrap();
        assert_eq!(new_name, format!("Gyml/FmdbExSummaryGParam/CmnObj_{PART}.CmnObj_{PART}_A.gear__FmdbExSummaryGParam.bgyml"));
        assert_eq!(root.get("BoundingMin").and_then(|c| c.get("Y")).and_then(Byml::as_f64), Some(-12.0));
    }

    #[test]
    fn rsdb_row_is_renamed() {
        let row = |id: String| map(vec![("Category", Byml::Str("PropObj".into())), ("__RowId", Byml::Str(id))]);
        let rows = vec![row(format!("Work/Gyml/ActorGParam/{}.gear__ActorGParam.gyml", actor(SHIPPED)))];
        let copy = rsdb_row(&rows).unwrap();
        assert_eq!(copy.get("__RowId").and_then(Byml::as_str), Some(format!("Work/Gyml/ActorGParam/{}.gear__ActorGParam.gyml", actor(PART)).as_str()));
    }
}
