# Porting a Mario Kart Wii course to Mario Kart World

This guide shows how to bring a Mario Kart Wii course into Mario Kart World 1.8.0 on Switch 2. Coconut Mall is the worked example, and the same steps apply to any Wii course. Each step has been checked in the Lichii emulator with [the race harness](../tools/emutest-mac/README.md), and the guide grows as the port does. Read [Game files](../README.md#game-files) first for the dumps the tools need.

## How a course is put together

Every course is an area of one open world, `World_Game03`. Four kinds of files make it up:

- **Race file.** `Banc/Race_<Course>_A_00[Game03].bcett.byml.zs` places the start grid, item boxes, coins, audience and other objects, in world coordinates. Moo Moo Meadows' start line is at (60.6, 330.0, -1026.5). [`grid_boxes.rs`](../tools/emutest-mac/examples/grid_boxes.rs) adds three item boxes to it as a worked example.
- **Scenery.** The ground, buildings and roads come from 2,697 pre-built grid models, `Model/Piece_Gridify_Game03_*.bfres.zs`, which cover the whole island. The `Model/Stage_<Course>_A.bfres.zs` stage models are not drawn in a race, so new geometry has to be a new object (an "actor") with its own model.
- **Actor registry.** Each kind of object is described by small BYML files packed in `System/GymlArchive/*.sarc.zs`, plus a row in `RSDB/Actor.Product.180.rstbl.byml.zs`.
- **Size table.** `System/Resource/ResourceSizeTable.Product.180.Nin_Ounce_NVN2.rsizetable.zs` tells the game how much memory to reserve for each file. Every new or grown file needs an entry.

### Game versions

The registry and size table carry the game version in their names. 1.8.0 reads only the `Product_180` and `Product.180` files, so it ignores a mod that ships `Product_100` files for 1.0.0. Renaming such files isn't enough, because 1.8.0 added rows of its own (`RSDB/Actor` went from 4,817 to 4,826 rows). New entries have to go into the 1.8.0 files.

## Convert the Wii course

Each Wii course is one archive, `files/Race/Course/<course>.szs` on the disc. Coconut Mall's is `shopping_course.szs`. Unpack it as [Game files](../README.md#mario-kart-wii) describes. It holds the course model (`course_model.brres`), objects (other `.brres` files), the KMP (start line, routes, checkpoints, object placements) and the KCL (collision). Then convert the textures and model:

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- textures extracted/mod/model extracted/wii/shopping_course/course_model.brres
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- model extracted/wii/shopping_course/course_model.brres tmp/prop-actor/model/part.bfres.zs CmnObj_CMallPart000 CmnObj_CMallPart000_A 75.645 20.022 208.484 -90 --kmp extracted/wii/shopping_course/course.kmp
```

- Textures become Switch 2 BNTX files named `Stage_CoconutMall_<wii name>_Alb`, and the model's materials refer to them by that name. The `Stage_CoconutMall` prefix is set in `switch_tex_name` in [`convert.rs`](../tools/prop-actor/src/convert.rs); change it for another course so texture names don't collide.
- The model is scaled by 0.012, the Wii-to-Switch ratio measured on Moo Moo Meadows, which exists in both games (`prop-actor scale WII.kmp COURSE.bcett.byml.zs` compares a Wii route with a Mario Kart World one).
- The anchor and yaw move the Wii start line (the KMP's first `KTPT` point) to a point in the actor's own frame. The values above put it on Moo Moo Meadows' start line when the actor sits at Moo Moo's stage origin, (-15, 310, -1235).
- The model file and model names follow the game's `Model/<File>.<Model>.bfres.zs` pattern. Name them after the actor that will draw them, `CmnObj_<Part>` and `CmnObj_<Part>_A`.

## Register a new actor

[`tools/prop-actor`](../tools/prop-actor) adds one actor to the 1.8.0 registry. GBA Peach Circuit ([GameBanana 750295](https://gamebanana.com/mods/750295)) registers its track parts for 1.0.0, so the tool copies its `CmnObj_CTrkPart000_A_00` entries as the template and renames them. Download that mod to `~/Games/GBAPeachCircuit` first. The tool reads its `romfs/` and copies nothing else from it.

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- \
  --model tmp/prop-actor/model/part.bfres.zs --tex extracted/mod/model/Tex --no-place
```

`--part` names the actor (`CMallPart000` gives `CmnObj_CMallPart000_A_00`), and `--out` picks the mod folder. It writes a mod to `tmp/prop-actor/mods/CoconutProp/romfs` with:

| File | What changes |
|---|---|
| `Model/CmnObj_CMallPart000.CmnObj_CMallPart000_A.bfres.zs` | the converted model |
| `Tex/*.bntx.zs` | its textures |
| `System/GymlArchive/actor_general_format.Product_180.sarc.zs` | `ActorGParam`: the actor's components (model info, parameters) |
| `System/GymlArchive/actorinfo_general_format.Product_180.sarc.zs` | `ActorInfoGParam`: bounds, radius, load distance, heap sizes |
| `System/GymlArchive/fmdbsummary_general_format.Product_180.sarc.zs` | `FmdbExSummaryGParam`: the model's bounds and submesh count |
| `System/GymlArchive/modelinfo_general_format.Product_180.sarc.zs` | `ModelInfoGParam`: which model file to load |
| `RSDB/Actor.Product.180.rstbl.byml.zs` | one row, kept in `__RowId` order |
| `System/Resource/ResourceSizeTable.Product.180.Nin_Ounce_NVN2.rsizetable.zs` | entries for every file above |

The tool fills in the bounds from the model and checks that every `Work/Gyml/...` path the new entries name exists in 1.8.0. Size entries follow two rules: a new file gets its unpacked size × 1.25 + 16 KiB, as GBA Peach Circuit uses, and a grown file keeps its vanilla entry plus the growth and 4 KiB.

A race with this mod loads and plays normally. Placing the actor on a course comes next.
