# Porting a Mario Kart Wii course to Mario Kart World

This guide shows how to bring a Mario Kart Wii course into Mario Kart World 1.8.0 on Switch 2. Coconut Mall is the worked example, and the same steps apply to any Wii course. Each step has been checked by playing the course in the Lichii emulator, and the guide grows as the port does. Read [Game files](../README.md#game-files) first for the dumps the tools need.

## How a course is put together

Every course is an area of one open world, `World_Game03`. Four kinds of files make it up:

- **Race file.** `Banc/Race_<Course>_A_00[Game03].bcett.byml.zs` places the start grid, item boxes, coins, audience and other objects, in world coordinates. Moo Moo Meadows' start line is at (60.6, 330.0, -1026.5). [`grid_boxes.rs`](../tools/emutest-mac/examples/grid_boxes.rs) adds three item boxes to it as a worked example.
- **Scenery.** The ground, buildings and roads come from 2,697 pre-built grid models, `Model/Piece_Gridify_Game03_*.bfres.zs`, which cover the whole island. The `Model/Stage_<Course>_A.bfres.zs` stage models are not drawn in a race, so new geometry has to be a new object (an "actor") with its own model.
- **Actor registry.** Each kind of object is described by small BYML files packed in `System/GymlArchive/*.sarc.zs`, plus a row in `RSDB/Actor.Product.180.rstbl.byml.zs`.
- **Size table.** `System/Resource/ResourceSizeTable.Product.180.Nin_Ounce_NVN2.rsizetable.zs` tells the game how much memory to reserve for each file. Every new or grown file needs an entry.

### Game versions

The registry and size table carry the game version in their names. 1.8.0 reads only the `Product_180` and `Product.180` files, so it ignores a mod that ships `Product_100` files for 1.0.0. Renaming such files isn't enough, because 1.8.0 added rows of its own (`RSDB/Actor` went from 4,817 to 4,826 rows). New entries have to go into the 1.8.0 files.

## Convert the Wii course

Each Wii course is one archive, `files/Race/Course/<course>.szs` on the disc, plus normal and fast race music under `sound/strm/`. Coconut Mall uses `shopping_course.szs`, `n_Shopping32_n.brstm`, and `n_Shopping32_f.brstm`. Unpack the course archive as [Game files](../README.md#mario-kart-wii) describes, or pull the files directly from your own `.wbfs` disc with `wbfs-extract`. The unpacked archive holds the course model (`course_model.brres`), minimap geometry (`map_model.brres`), escalators (`escalator.brres` and `escalator.kcl`), skybox (`vrcorn_model.brres`), other object `.brres` files, the KMP (start line, routes, checkpoints, object placements), and the KCL (collision). Then convert the textures, model, and collision:

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- textures extracted/mod/model extracted/wii/shopping_course/course_model.brres extracted/wii/shopping_course/escalator.brres \
  --upscale tmp/tools/realesrgan/realesrgan-ncnn-vulkan
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- model extracted/wii/shopping_course/course_model.brres tmp/prop-actor/model/part.bfres.zs CmnObj_CMallPart000 CmnObj_CMallPart000_A --kmp extracted/wii/shopping_course/course.kmp --escalator extracted/wii/shopping_course/escalator.brres
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- collision extracted/wii/shopping_course/course.kcl tmp/prop-actor/model/part.bphsh.zs --kmp extracted/wii/shopping_course/course.kmp --escalator-kcl extracted/wii/shopping_course/escalator.kcl
```

- Textures become Switch 2 `Ounc` BNTX v4.1.1 files named `Stage_CoconutMall_<wii name>_Alb` (plus `_Msk` for alpha-tested textures), with two `0x100`-byte runtime slots at `BRTI+0x80`/`+0x88` and a two-section `_RLT` that relocates `BRTD` mip offsets in section 1. Cutout masks (`_Msk`) set the channel swizzle at `BRTI+0x58` to `[2, 2, 2, 2]` (replicated red across R, G, B and A) so the alpha test samples the mask rather than constant 1.0. `textures` also writes neutral `Flat_Nrm` and surface-class PBR `Mix` maps (`Matte`, `Tile`, `Metal`) so donor wood-grain textures do not distort lighting. `--upscale` runs every texture through [Real-ESRGAN](https://github.com/xinntao/Real-ESRGAN) (`realesrgan-ncnn-vulkan`, unzipped from its macOS release into `tmp/tools/realesrgan`) at 4x, each side capped at 2048, with a wrapped border so tiling textures stay seamless, and stores albedo as BC1 (`0x1A06`) and masks as BC4 (`0x1D01`) so the larger textures take about the memory the Wii-size RGBA8 ones did. Change `switch_tex_name` in [`convert.rs`](../tools/prop-actor/src/convert.rs) for another course so texture names do not collide.
- The model copies its materials and model-level `ShaderAssign` (`FMDL+0x48`) from one shipped donor (`CmnObj_SignBoardWarioStadium000` by default), computes smooth area-weighted vertex normals for Wii meshes that omit them, selects `uv1` whenever `uv0` holds a whole-course `sh_shadow` lightmap, skips additive-only spotlight cones (`spot_m`) and static boost rugs (`ef_dushBoard`), keeps double-sided overhead skylight glass (`glass_m`) and cutout fountain water (`water_m`), and places `escalator.brres` at KMP `GOBJ` `0x025e` (single belt) and `0x0260` (side-by-side belt pair). Pick a donor whose materials sample a per-model `_occ0` ambient occlusion map, not `bake_shadow0`/`bake_light0` with `CmnTex_Replace_*` textures: the engine swaps those for per-actor lightmaps that a new actor lacks, which blows sunlit roads out to pink-white. The tool fills `_occ0` with a white `Stage_CoconutMall_White_Occ` texture, and `prop-actor inspect donors <romfs> _a0,_n0,_occ0,mix0 _a0,_n0,_msk0,_occ0,mix0` lists the other shipped models with a matching opaque and cutout material pair. Passing `--skybox` appends `vrcorn_model.brres`, or omitting it lets Mario Kart World's native sky surround the course.
- `collision` parses the big-endian Wii KCL prisms, filters out non-solid triggers and item-only walls, maps road, off-road, wall, and boost flags (`6`/`7`, plus `--escalator-kcl` belt surfaces) into four Phive material slots (tag `3` copied from `CmnObj_DashBoard000_A`), clusters triangles into 1 to 4 primitive `hknpMeshShape::GeometrySection` chunks with 2-node `hknpAabb8TreeNode` section BVHs and a 4-way `hkcdSimdTree` top-level BVH, and writes a Switch 2 `.bphsh.zs` Phive container.
- Every `.bfres.zs`, `.bntx.zs` and `.bphsh.zs` file must use a single-segment zstd frame that carries its uncompressed content size (`fhd = 0xa0`). `mkwtrack::io::compress` writes this header; streaming zstd frames without a content size stall the game loader.
- Both model and collision are scaled by 0.012, the Wii-to-Switch ratio measured on Moo Moo Meadows, which exists in both games (`prop-actor scale WII.kmp COURSE.bcett.byml.zs` compares a Wii route with a Mario Kart World one).
- With no explicit anchor, the Wii start line (`KTPT[0]`, facing `-Z`) sits at the actor's local origin `(0, 0, 0)`, so the visual model and Phive collision align to the millimeter wherever the actor is placed.
- The model file and model names follow the game's `Model/<File>.<Model>.bfres.zs` pattern (`CmnObj_<Part>` in the file header and `CmnObj_<Part>_A` inside `FMDL`).

## Register and place the actor

[`tools/prop-actor`](../tools/prop-actor) adds the actor to the 1.8.0 registry, strips the donor race file's vanilla actors, relocates the start grid and routes to empty sky directly above Moo Moo Meadows' world tile, and places the custom course actor, KMP item boxes, native Mario Kart World dash panels, live fountain effects, moving parking-lot cars, minimap, and Wii music. GBA Peach Circuit ([GameBanana 750295](https://gamebanana.com/mods/750295)) registers its track parts for 1.0.0, so the tool copies its `CmnObj_CTrkPart000_A_00` entries as the template and renames them. Download that mod to `~/Games/GBAPeachCircuit` first. The tool reads its `romfs/` and copies nothing else from it.

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- \
  --model tmp/prop-actor/model/part.bfres.zs --tex extracted/mod/model/Tex \
  --bphsh tmp/prop-actor/model/part.bphsh.zs \
  --kmp extracted/wii/shopping_course/course.kmp \
  --wii-brres extracted/wii/shopping_course/course_model.brres \
  --map-brres extracted/wii/shopping_course/map_model.brres \
  --bgm-normal extracted/wii/shopping_course/n_Shopping32_n.brstm \
  --bgm-fast extracted/wii/shopping_course/n_Shopping32_f.brstm \
  --strip-race --at 60,1500,-1026 --out tmp/prop-actor/mods/CoconutMall
```

`--part` names the actor (`CMallPart000` gives `CmnObj_CMallPart000_A_00`), `--course` picks the target race file (Moo Moo Meadows by default), `--bphsh` wires up the custom Phive mesh shape and registers the actor in `phive_general_format` and `phwe_general_format`, and `--strip-race` removes all 449 vanilla Moo Moo Meadows actors, relocates the 25 `StartPosition`s, resamples the main Wii checkpoint loop onto the donor `LapPathGraph` with centered 240 by 160 metre gates and `RoutePathGraph` from `ENPT`, and locks midday lighting with weather disabled in `general_format.Product_180.sarc.zs`. Passing `--wii-brres` places baked `CmnObj_DashBoard000_C_00` dash panels at Wii `ef_dushBoard` pads, `--kmp` places KMP item boxes (`0x0065`), live `EffectObj_PeachBeachFountain_00` fountains (`0x000b`), and three `CmnObj_Mobcar*` parking-lot cars linked to reshaped `GuideGraphRail` shuttle loops (`0x00cc`/`0x00e7`/`0x00e8` + `POTI`), `--map-brres` rasterizes `map_model.brres` into `Layout/MiniMap_Race_MooMooFarm_A_00.Nin_Ounce_NVN2.bntx.zs` and updates `MiniMapCourseGParam`, and `--bgm-normal`/`--bgm-fast` replace the course music. The game plays BGM streams at 48 kHz, scales them by the loudness recorded in `Sound/Resource/M_Bgm.bars.zs`, and starts each one from a prefetch copy of its opening held in that archive, so the tool decodes the Wii 32 kHz DSP-ADPCM, resamples it to 48 kHz, matches each stream's loudness to the vanilla one it replaces, re-encodes it, and patches the archive's prefetch copy and `AMTA` music info (loop points, tempo, beat and bar grid, transition markers) to fit. The normal track replaces the main, `_Pre` and `_Pre_Short` streams, the final-lap track replaces `_Fast`, and the short `_Bridge` transition becomes silence. It writes a mod to `tmp/prop-actor/mods/CoconutMall/romfs` with:

| File | What changes |
|---|---|
| `Model/CmnObj_CMallPart000.CmnObj_CMallPart000_A.bfres.zs` | the converted course model and escalators |
| `Tex/*.bntx.zs` | its albedo, cutout mask, and PBR normal/mix textures |
| `Layout/MiniMap_Race_MooMooFarm_A_00.Nin_Ounce_NVN2.bntx.zs` | rasterized Coconut Mall minimap texture |
| `Sound/Resource/Stream/BGM_Stage_MooMooFarm*.bwav` | 48 kHz DSP-ADPCM Coconut Mall normal and final-lap music |
| `Sound/Resource/M_Bgm.bars.zs` | BGM archive with the replaced streams' prefetch copies and music info |
| `Phive/Shape/Dcc/CmnObj_CMallPart000_A.Nin_Ounce_NVN2.bphsh.zs` | the KCL-converted Phive mesh collision with road, off-road, wall, and boost tags |
| `System/GymlArchive/general_format.Product_180.sarc.zs` | midday sun and no-weather `CourseGParam`, `PreloadCourseGParam`, and `MiniMapCourseGParam` |
| `System/GymlArchive/actor_general_format.Product_180.sarc.zs` | `ActorGParam`: the actor's components (model info, physics, parameters) |
| `System/GymlArchive/actorinfo_general_format.Product_180.sarc.zs` | `ActorInfoGParam`: bounds, radius, load distance, heap sizes |
| `System/GymlArchive/fmdbsummary_general_format.Product_180.sarc.zs` | `FmdbExSummaryGParam`: the model's bounds and submesh count |
| `System/GymlArchive/modelinfo_general_format.Product_180.sarc.zs` | `ModelInfoGParam`: which model file to load |
| `System/GymlArchive/phive_general_format.Product_180.sarc.zs` | `ControllerSetParam` and `ShapeParam` pointing at the `.bphsh` |
| `System/GymlArchive/phwe_general_format.Product_180.sarc.zs` | `PhysicsGParam` linking the actor to its controller set |
| `RSDB/Actor.Product.180.rstbl.byml.zs` | one row, kept in `__RowId` order |
| `Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs` | stripped race file with relocated `StartPosition`s, full-width `LapPathGraph`, closed `RoutePathGraph`, KMP item boxes, dash panels, fountains, moving cars on `GuideGraphRail`s, and the custom course actor at `--at` |
| `Banc/PathAdditionalData/Race_MooMooFarm_A_00.byml` | cleaned path data for the kept rails |
| `Phive/StaticCompoundBody/Course/Race*_MooMooFarm_A_00.Nin_Ounce_NVN2.bphsc.zs` | baked static compound collision synced with the stripped actors and dash panels |
| `System/Resource/ResourceSizeTable.Product.180.Nin_Ounce_NVN2.rsizetable.zs` | entries for every non-streamed file above |

The tool fills in the bounds from the model, keeps `RenderModelHeapSize.Default` at or above 1.5x the template floor (283,392 bytes minimum) so small models don't starve the heap, and checks that every `Work/Gyml/...` and `Work/Phive/...` path the new entries name exists in 1.8.0. Size entries follow two rules. A new file gets its unpacked size x 1.25 + 16 KiB, as GBA Peach Circuit uses, and a grown file keeps its vanilla entry plus the growth and 4 KiB.

With this mod, Moo Moo Meadows loads in Lichii at `(60, 1500, -1026)` under Mario Kart World's midday sky with no weather cycle, tiled Coconut Mall floors and cobblestone plazas, side-by-side escalator belts, native dash panels, fountain water effects, moving parking-lot cars, a Coconut Mall minimap, and original Wii Coconut Mall music.

On Coconut Mall, this lap layout lets the kart reach the fountain without a Lakitu pickup. Keep nearly horizontal faces in the Wii glass material at floor level as well as overhead. The fountain floor is visible with those faces in the model.
