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

Each Wii course is one archive, `files/Race/Course/<course>.szs` on the disc. Coconut Mall's is `shopping_course.szs`. Unpack it as [Game files](../README.md#mario-kart-wii) describes. It holds the course model (`course_model.brres`), the skybox (`vrcorn_model.brres`), objects (other `.brres` files), the KMP (start line, routes, checkpoints, object placements) and the KCL (collision). Then convert the textures, model and collision:

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- textures extracted/mod/model extracted/wii/shopping_course/course_model.brres extracted/wii/shopping_course/vrcorn_model.brres
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- model extracted/wii/shopping_course/course_model.brres tmp/prop-actor/model/part.bfres.zs CmnObj_CMallPart000 CmnObj_CMallPart000_A 0 0 0 0 --kmp extracted/wii/shopping_course/course.kmp --skybox extracted/wii/shopping_course/vrcorn_model.brres
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- collision extracted/wii/shopping_course/course.kcl tmp/prop-actor/model/part.bphsh.zs 0 0 0 0 --kmp extracted/wii/shopping_course/course.kmp
```

- Textures become Switch 2 `Ounc` BNTX v4.1.1 files named `Stage_CoconutMall_<wii name>_Alb` (plus `_Msk` for alpha-tested textures), with two `0x100`-byte runtime slots at `BRTI+0x80`/`+0x88` and a two-section `_RLT` that relocates `BRTD` mip offsets in section 1. Cutout masks (`_Msk`) set the channel swizzle at `BRTI+0x58` to `[2, 2, 2, 2]` (replicated red across R, G, B and A) so the alpha test samples the mask rather than constant 1.0. Change `switch_tex_name` in [`convert.rs`](../tools/prop-actor/src/convert.rs) for another course so texture names don't collide.
- The model copies its materials and model-level `ShaderAssign` (`FMDL+0x48`) from one shipped donor (`CmnObj_BridgeRailroadWL000` by default), writes four LODs per shape with a 16-byte `(center, radius)` bounding sphere, uses the donor's 28-byte vertex layout (`_p0`, `_n0`, `_t0`, `_u0`, `_u1`), and builds right-to-left `ResDic` tries with a zero magic in BFRES (`_DIC` in BNTX). Passing `--skybox` appends `vrcorn_model.brres` scaled around the course origin.
- `collision` parses the big-endian Wii KCL prisms, filters out non-solid triggers and item-only walls, classifies road, off-road and wall flags into the donor's three Phive material slots, clusters triangles into 1 to 4 primitive `hknpMeshShape::GeometrySection` chunks with 2-node `hknpAabb8TreeNode` section BVHs and a 4-way `hkcdSimdTree` top-level BVH, and writes a Switch 2 `.bphsh.zs` Phive container.
- Every `.bfres.zs`, `.bntx.zs` and `.bphsh.zs` file must use a single-segment zstd frame that carries its uncompressed content size (`fhd = 0xa0`). `mkwtrack::io::compress` writes this header; streaming zstd frames without a content size stall the game loader.
- Both model and collision are scaled by 0.012, the Wii-to-Switch ratio measured on Moo Moo Meadows, which exists in both games (`prop-actor scale WII.kmp COURSE.bcett.byml.zs` compares a Wii route with a Mario Kart World one).
- With anchor `0 0 0 0`, the Wii start line (`KTPT[0]`, facing `-Z`) sits at the actor's local origin `(0, 0, 0)`, so the visual model and Phive collision align to the millimeter wherever the actor is placed.
- The model file and model names follow the game's `Model/<File>.<Model>.bfres.zs` pattern (`CmnObj_<Part>` in the file header and `CmnObj_<Part>_A` inside `FMDL`).

## Register and place the actor

[`tools/prop-actor`](../tools/prop-actor) adds the actor to the 1.8.0 registry, strips the donor race file's vanilla actors, relocates the start grid and routes to empty sky directly above Moo Moo Meadows' world tile, and places the custom course actor and KMP item boxes. GBA Peach Circuit ([GameBanana 750295](https://gamebanana.com/mods/750295)) registers its track parts for 1.0.0, so the tool copies its `CmnObj_CTrkPart000_A_00` entries as the template and renames them. Download that mod to `~/Games/GBAPeachCircuit` first. The tool reads its `romfs/` and copies nothing else from it.

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- \
  --model tmp/prop-actor/model/part.bfres.zs --tex extracted/mod/model/Tex \
  --bphsh tmp/prop-actor/model/part.bphsh.zs \
  --kmp extracted/wii/shopping_course/course.kmp \
  --strip-race --at 60,1500,-1026 --out tmp/prop-actor/mods/CoconutMall
```

`--part` names the actor (`CMallPart000` gives `CmnObj_CMallPart000_A_00`), `--course` picks the target race file (Moo Moo Meadows by default), `--bphsh` wires up the custom Phive mesh shape and registers the actor in `phive_general_format` and `phwe_general_format`, `--strip-race` removes all 449 vanilla Moo Moo Meadows actors and relocates the 25 `StartPosition`s, `LapPathGraph` and `RoutePathGraph` (closing `RoutePathGraph`'s last point back to point 0 after dropping branch rails), and `--kmp` traces the Wii enemy loop and places KMP item boxes (`GOBJ` id `101`). It writes a mod to `tmp/prop-actor/mods/CoconutMall/romfs` with:

| File | What changes |
|---|---|
| `Model/CmnObj_CMallPart000.CmnObj_CMallPart000_A.bfres.zs` | the converted course model and skybox |
| `Tex/*.bntx.zs` | its albedo and cutout mask textures |
| `Phive/Shape/Dcc/CmnObj_CMallPart000_A.Nin_Ounce_NVN2.bphsh.zs` | the KCL-converted Phive mesh collision |
| `System/GymlArchive/actor_general_format.Product_180.sarc.zs` | `ActorGParam`: the actor's components (model info, physics, parameters) |
| `System/GymlArchive/actorinfo_general_format.Product_180.sarc.zs` | `ActorInfoGParam`: bounds, radius, load distance, heap sizes |
| `System/GymlArchive/fmdbsummary_general_format.Product_180.sarc.zs` | `FmdbExSummaryGParam`: the model's bounds and submesh count |
| `System/GymlArchive/modelinfo_general_format.Product_180.sarc.zs` | `ModelInfoGParam`: which model file to load |
| `System/GymlArchive/phive_general_format.Product_180.sarc.zs` | `ControllerSetParam` and `ShapeParam` pointing at the `.bphsh` |
| `System/GymlArchive/phwe_general_format.Product_180.sarc.zs` | `PhysicsGParam` linking the actor to its controller set |
| `RSDB/Actor.Product.180.rstbl.byml.zs` | one row, kept in `__RowId` order |
| `Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs` | stripped race file with relocated `StartPosition`s, closed `LapPathGraph`/`RoutePathGraph`, KMP item boxes and the custom course actor at `--at` |
| `Banc/PathAdditionalData/Race_MooMooFarm_A_00.byml` | cleaned path data for the kept rails |
| `Phive/StaticCompoundBody/Course/Race*_MooMooFarm_A_00.Nin_Ounce_NVN2.bphsc.zs` | baked static compound collision synced with the stripped actors |
| `System/Resource/ResourceSizeTable.Product.180.Nin_Ounce_NVN2.rsizetable.zs` | entries for every file above |

The tool fills in the bounds from the model, keeps `RenderModelHeapSize.Default` at or above 1.5x the template floor (283,392 bytes minimum) so small models don't starve the heap, and checks that every `Work/Gyml/...` and `Work/Phive/...` path the new entries name exists in 1.8.0. Size entries follow two rules. A new file gets its unpacked size x 1.25 + 16 KiB, as GBA Peach Circuit uses, and a grown file keeps its vanilla entry plus the growth and 4 KiB.

With this mod, Moo Moo Meadows loads in Lichii at `(60, 1500, -1026)` in empty sky with no Moo Moo Meadows assets visible, all 24 racers resting cleanly on Coconut Mall's KCL-converted Phive collision, crisp alpha-cutout hibiscus flowers, and Coconut Mall's `vrcorn` skybox dome overhead.
