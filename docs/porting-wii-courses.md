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

Each Wii course is one archive, `files/Race/Course/<course>.szs` on the disc, plus normal and fast race music under `sound/strm/`. Coconut Mall uses `shopping_course.szs`, `n_Shopping32_n.brstm`, and `n_Shopping32_f.brstm`. Unpack the course archive as [Game files](../README.md#mario-kart-wii) describes, or pull the files directly from your own `.wbfs` disc with `wbfs-extract`. The unpacked archive holds the course model (`course_model.brres`), escalators (`escalator.brres` and `escalator.kcl`), skybox (`vrcorn_model.brres`), other object `.brres` files, the KMP (start line, routes, checkpoints, object placements), and the KCL (collision). Then convert the textures, model, and collision:

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- textures extracted/mod/model extracted/wii/shopping_course/course_model.brres extracted/wii/shopping_course/escalator.brres \
  --upscale tmp/tools/realesrgan/realesrgan-ncnn-vulkan
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- model extracted/wii/shopping_course/course_model.brres tmp/prop-actor/model/part.bfres.zs CmnObj_CMallPart000 CmnObj_CMallPart000_A --kmp extracted/wii/shopping_course/course.kmp --escalator extracted/wii/shopping_course/escalator.brres
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- collision extracted/wii/shopping_course/course.kcl tmp/prop-actor/model/part.bphsh.zs --kmp extracted/wii/shopping_course/course.kmp --escalator-kcl extracted/wii/shopping_course/escalator.kcl --model extracted/wii/shopping_course/course_model.brres --parasol extracted/wii/shopping_course/parasol.brres --palm extracted/wii/shopping_course/PalmTree.brres
```

- Textures become Switch 2 `Ounc` BNTX v4.1.1 files named `Stage_CoconutMall_<wii name>_Alb` (plus `_Msk` for alpha-tested textures), with two `0x100`-byte runtime slots at `BRTI+0x80`/`+0x88` and a two-section `_RLT` that relocates `BRTD` mip offsets in section 1. Cutout masks (`_Msk`) set the channel swizzle at `BRTI+0x58` to `[2, 2, 2, 2]` (replicated red across R, G, B and A) so the alpha test samples the mask rather than constant 1.0. `textures` also writes neutral `Flat_Nrm` and surface-class PBR `Mix` maps (`Matte`, `Tile`, `Metal`) so donor wood-grain textures do not distort lighting. `--upscale` runs every texture through [Real-ESRGAN](https://github.com/xinntao/Real-ESRGAN) (`realesrgan-ncnn-vulkan`, unzipped from its macOS release into `tmp/tools/realesrgan`) at 4x, each side capped at 2048, with a wrapped border so tiling textures stay seamless, and stores albedo as BC1 (`0x1A06`) and masks as BC4 (`0x1D01`) so the larger textures take about the memory the Wii-size RGBA8 ones did. Change `switch_tex_name` in [`convert.rs`](../tools/prop-actor/src/convert.rs) for another course so texture names do not collide.
- The model copies its materials and model-level `ShaderAssign` (`FMDL+0x48`) from one shipped donor (`CmnObj_SignBoardWarioStadium000` by default), computes smooth area-weighted vertex normals for Wii meshes that omit them, selects `uv1` whenever `uv0` holds a whole-course `sh_shadow` lightmap, skips additive-only spotlight cones (`spot_m`) and static boost rugs (`ef_dushBoard`), keeps double-sided overhead skylight glass (`glass_m`) and cutout fountain water (`water_m`), and places `escalator.brres` at KMP `GOBJ` `0x025e` (single belt) and `0x0260` (side-by-side belt pair). Pick a donor whose materials sample a per-model `_occ0` ambient occlusion map, not `bake_shadow0`/`bake_light0` with `CmnTex_Replace_*` textures: the engine swaps those for per-actor lightmaps that a new actor lacks, which blows sunlit roads out to pink-white. The tool fills `_occ0` with a white `Stage_CoconutMall_White_Occ` texture, and `prop-actor inspect donors <romfs> _a0,_n0,_occ0,mix0 _a0,_n0,_msk0,_occ0,mix0` lists the other shipped models with a matching opaque and cutout material pair. Passing `--skybox` appends `vrcorn_model.brres`, or omitting it lets Mario Kart World's native sky surround the course.
- `collision` parses the big-endian Wii KCL prisms, filters out non-solid triggers and item-only walls, maps the KCL flags onto the Phive material tags below, clusters triangles into 1 to 4 primitive `hknpMeshShape::GeometrySection` chunks with 2-node `hknpAabb8TreeNode` section BVHs and a 4-way `hkcdSimdTree` top-level BVH, and writes a Switch 2 `.bphsh.zs` Phive container.
  - Tags 0 and 1 are road and off-road, and tags 2 and 5 are walls.
  - Tag 3 is boost, copied from `CmnObj_DashBoard000_A`, for flags `6` and `7` and the `--escalator-kcl` belt surfaces.
  - Tag 4 is type `0x1e`, the pole material of shipped light poles and pillars, which bounces a kart off with a trick. The Wii gives its palm trees no collision. Each palm (KMP `GOBJ` `0x0145`) gets an eight-sided tag 4 trunk with faces both ways, 70 Wii units in radius times its larger horizontal scale and 1,400 units tall times its vertical scale.
  - Tag 6 is Rescue (type `0x0f`, sub-material `0x08`), where Lakitu picks up a kart that touches it. Shipped courses put it on out-of-bounds floors, such as the clouds under Rainbow Road, and fence off few courses with invisible walls. See [Lakitu pickup ground](#lakitu-pickup-ground).
  - Tag 7 is Trampoline (type `0x13`, sub-material `0x02`), the top of shipped bounce pads, mushrooms and clouds. A kart that lands on it bounces up, because the course actor runs the trampoline controller (`Obj_Trampoline_NoAutoAnim`) as the template part does. The converter points the actor at the cloud's trampoline parameters (`CmnObj_Trampoline000_A_00`), which play no spring motion. With `--model`, the sloped tops of the shop awnings (the faces that sample the awning swatch of `sh_shop`) get tag 7 in place of the Wii's item-road tops. With `--parasol`, so does the canopy of each parasol (KMP `GOBJ` `0x0146`). Awning valances keep their collision.
- The Wii gives its parasols no collision. With `--parasol`, each connected piece of the parasol model under its canopy (the planter box, the deck, the legs, the table and the pole) becomes an upright prism over the piece's convex outline, with tag 2 walls round the sides. Its lid is tag 0 road where it is at least 1.8 m across and wall where it is narrower. The pole stops at the canopy's underside.
- Some Wii palms reach into the mall: their fronds cut a ceiling slab, a shopfront or the wall at the end of an opening. Where a palm's drawn tree cuts a course face more than 1.8 m over its floor, `model` moves it the least distance along its floor that leaves it 1 m clear of the surfaces it cut and cutting nothing else. It keeps its height over the floor, goes at most 15 m, and comes no nearer than 12 m to the enemy and item routes (or than the Wii spot, where that is nearer). With `--palm` and `--model`, `collision` stands each trunk where `model` draws the palm. Two palms find no clear spot in reach and stay where the Wii puts them: the tall one under the sloped skylight and the one on the upper deck between a wall and the railing.
- The Wii leaves some of the stage it draws without collision, such as the pit wall across the second pair of up escalators. With `--model` and `--kmp`, `collision` gives each solid course face collision where some point on it lies more than 0.3 m from any. It is road where the face points up and wall where it doesn't. Light shafts, the backdrop, effects, water, the crowd, the Mii posters, the cutout signs and flowers, the railing flowers and the glass stay as the Wii has them, and so do the faces the chevron barriers, awnings, parasols and palms already cover. A face also stays bare where karts drive over it, such as the steps the Wii draws over a smooth ramp, and where the enemy or item route passes through it, such as the lip over the top of the first escalators. A new floor off the track is rescue ground.
- Every `.bfres.zs`, `.bntx.zs` and `.bphsh.zs` file must use a single-segment zstd frame that carries its uncompressed content size (`fhd = 0xa0`). `mkwtrack::io::compress` writes this header; streaming zstd frames without a content size stall the game loader.
- Both model and collision are scaled by 0.012, the Wii-to-Switch ratio measured on Moo Moo Meadows, which exists in both games (`prop-actor scale WII.kmp COURSE.bcett.byml.zs` compares a Wii route with a Mario Kart World one).
- With no explicit anchor, the Wii start line (`KTPT[0]`, facing `-Z`) sits at the actor's local origin `(0, 0, 0)`, so the visual model and Phive collision align to the millimeter wherever the actor is placed.
- The model file and model names follow the game's `Model/<File>.<Model>.bfres.zs` pattern (`CmnObj_<Part>` in the file header and `CmnObj_<Part>_A` inside `FMDL`).

## Register and place the actor

[`tools/prop-actor`](../tools/prop-actor) adds the actor to the 1.8.0 registry, strips the donor race file's vanilla actors, relocates the start grid and routes to empty sky directly above Moo Moo Meadows' world tile, and places the custom course actor, KMP item boxes, native Mario Kart World dash panels, live fountain effects, moving parking-lot cars, minimap, Wii music, and the course's map art and name. GBA Peach Circuit ([GameBanana 750295](https://gamebanana.com/mods/750295)) registers its track parts for 1.0.0, so the tool copies its `CmnObj_CTrkPart000_A_00` entries as the template and renames them. Download that mod to `~/Games/GBAPeachCircuit` first. The tool reads its `romfs/` and copies nothing else from it.

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- \
  --model tmp/prop-actor/model/part.bfres.zs --tex extracted/mod/model/Tex \
  --bphsh tmp/prop-actor/model/part.bphsh.zs \
  --kmp extracted/wii/shopping_course/course.kmp \
  --wii-brres extracted/wii/shopping_course/course_model.brres \
  --bgm-normal extracted/wii/shopping_course/n_Shopping32_n.brstm \
  --bgm-fast extracted/wii/shopping_course/n_Shopping32_f.brstm \
  --diorama tools/prop-actor/assets/diorama.png \
  --diorama-shadow tools/prop-actor/assets/diorama-shadow.png \
  --popup tmp/popup.png --course-name "Coconut Mall" \
  --strip-race --at 60,1500,-1026 --out tmp/prop-actor/mods/CoconutMall
```

`--part` names the actor (`CMallPart000` gives `CmnObj_CMallPart000_A_00`), `--course` picks the target race file (Moo Moo Meadows by default), `--bphsh` wires up the custom Phive mesh shape and registers the actor in `phive_general_format` and `phwe_general_format`, and `--strip-race` removes all 449 vanilla Moo Moo Meadows actors, relocates the 25 `StartPosition`s, resamples the main Wii checkpoint loop onto the donor `LapPathGraph` with centered 240 by 160 metre gates and `RoutePathGraph` from `ENPT`, and locks midday lighting with weather disabled in `general_format.Product_180.sarc.zs`. Passing `--wii-brres` places baked `CmnObj_DashBoard000_C_00` dash panels at Wii `ef_dushBoard` pads, `--kmp` places KMP item boxes (`0x0065`), live `EffectObj_PeachBeachFountain_00` fountains (`0x000b`), and three `CmnObj_Mobcar*` parking-lot cars linked to reshaped `GuideGraphRail` shuttle loops (`0x00cc`/`0x00e7`/`0x00e8` + `POTI`) and draws the [minimap](#minimap), `--bgm-normal`/`--bgm-fast` replace the course music, and `--diorama`, `--diorama-shadow`, `--popup` and `--course-name` replace the course's [map art and name](#map-art-popup-photo-and-name). The game plays BGM streams at 48 kHz, scales them by the loudness recorded in `Sound/Resource/M_Bgm.bars.zs`, and starts each one from a prefetch copy of its opening held in that archive, so the tool decodes the Wii 32 kHz DSP-ADPCM, resamples it to 48 kHz, matches each stream's loudness to the vanilla one it replaces, re-encodes it, and patches the archive's prefetch copy and `AMTA` music info (loop points, tempo, beat and bar grid, transition markers) to fit. The normal track replaces the main, `_Pre` and `_Pre_Short` streams, the final-lap track replaces `_Fast`, and the short `_Bridge` transition becomes silence. It writes a mod to `tmp/prop-actor/mods/CoconutMall/romfs` with:

| File | What changes |
|---|---|
| `Model/CmnObj_CMallPart000.CmnObj_CMallPart000_A.bfres.zs` | the converted course model and escalators |
| `Tex/*.bntx.zs` | its albedo, cutout mask, and PBR normal/mix textures |
| `Layout/MiniMap_Race_MooMooFarm_A_00.Nin_Ounce_NVN2.bntx.zs` | Coconut Mall minimap drawn from the KMP enemy route |
| `Layout/MapStage_MooMooFarm_00.Nin_Ounce_NVN2.bntx.zs`, `MapStageSelect_…` and `MapStageSh_…` | the world map diorama and its shadow |
| `Layout/C_StageL_MooMooFarm_00.Nin_Ounce_NVN2.bntx.zs` and `C_StageS_…` | the course popup photo |
| `Mals/<language>/MsgMain.msarc` and `Ver140.msarc` | the course name and music title in all 18 languages |
| `Sound/Resource/Stream/BGM_Stage_MooMooFarm*.bwav` | 48 kHz DSP-ADPCM Coconut Mall normal and final-lap music |
| `Sound/Resource/M_Bgm.bars.zs` | BGM archive with the replaced streams' prefetch copies and music info |
| `Phive/Shape/Dcc/CmnObj_CMallPart000_A.Nin_Ounce_NVN2.bphsh.zs` | the KCL-converted Phive mesh collision with road, off-road, wall, boost, pole, rescue, and trampoline tags |
| `System/GymlArchive/general_format.Product_180.sarc.zs` | midday sun and no-weather `CourseGParam`, `PreloadCourseGParam`, and `MiniMapCourseGParam` |
| `System/GymlArchive/actor_general_format.Product_180.sarc.zs` | `ActorGParam`: the actor's components (model info, physics, parameters) |
| `System/GymlArchive/actorinfo_general_format.Product_180.sarc.zs` | `ActorInfoGParam`: bounds, radius, load distance, heap sizes |
| `System/GymlArchive/fmdbsummary_general_format.Product_180.sarc.zs` | `FmdbExSummaryGParam`: the model's bounds and submesh count |
| `System/GymlArchive/modelinfo_general_format.Product_180.sarc.zs` | `ModelInfoGParam`: which model file to load |
| `System/GymlArchive/phive_general_format.Product_180.sarc.zs` | `ControllerSetParam` and `ShapeParam` pointing at the `.bphsh` |
| `System/GymlArchive/phwe_general_format.Product_180.sarc.zs` | `PhysicsGParam` linking the actor to its controller set |
| `RSDB/Actor.Product.180.rstbl.byml.zs` | one row, kept in `__RowId` order |
| `Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs` | stripped race file with relocated `StartPosition`s, full-width `LapPathGraph` with its side rails, closed `RoutePathGraph`, KMP item boxes, dash panels, fountains, moving cars on `GuideGraphRail`s, and the custom course actor at `--at` |
| `Banc/PathAdditionalData/Race_MooMooFarm_A_00.byml` | cleaned path data for the kept rails |
| `Phive/StaticCompoundBody/Course/Race*_MooMooFarm_A_00.Nin_Ounce_NVN2.bphsc.zs` | baked static compound collision synced with the stripped actors and dash panels |
| `System/Resource/ResourceSizeTable.Product.180.Nin_Ounce_NVN2.rsizetable.zs` | entries for every non-streamed file above |

The tool fills in the bounds from the model, keeps `RenderModelHeapSize.Default` at or above 1.5x the template floor (283,392 bytes minimum) so small models don't starve the heap, and checks that every `Work/Gyml/...` and `Work/Phive/...` path the new entries name exists in 1.8.0. Size entries follow two rules. A new file gets its unpacked size x 1.25 + 16 KiB, as GBA Peach Circuit uses, and a grown file keeps its vanilla entry plus the growth and 4 KiB.

With this mod, Moo Moo Meadows loads in Lichii at `(60, 1500, -1026)` under Mario Kart World's midday sky with no weather cycle, tiled Coconut Mall floors and cobblestone plazas, side-by-side escalator belts, native dash panels, fountain water effects, moving parking-lot cars, a Coconut Mall minimap, and original Wii Coconut Mall music. The world map shows it as Coconut Mall, with its own diorama and popup photo.

On Coconut Mall, this lap layout lets the kart reach the fountain without a Lakitu pickup. Keep nearly horizontal faces in the Wii glass material at floor level as well as overhead. The fountain floor is visible with those faces in the model.

### Minimap

With `--kmp` and `--strip-race`, the tool draws the minimap from the KMP enemy route (`ENPT` points joined along each `ENPH` group and on to the groups that follow), so the course needs no minimap model. The road is a 22-pixel light-grey line with soft black shading below and to the right of it, the start line is checkered, and the upper floor (Wii height above 2,000) draws over the lower one, on a texture 512 pixels along its long side. [`minimap.rs`](../tools/prop-actor/src/minimap.rs) also works out the camera that frames the texture, and the tool writes it into `MiniMapCourseGParam` (`CamPos`, `CamRot`, `CamSizeX`, `TexSize`, `PaneRot` and `PaneScale`).

The texture has the layout every shipped `Layout/*.bntx.zs` has: ASTC 4x4 sRGB (format `0x2D06`), one mip, data aligned to 4 KiB, and a `0x140`-byte memory pool block at `0x58`, right after the `Ounc` header, which the layout loader sets the texture up in. `bntx_writer::build_ui_single_mip` writes it, and [`astc.rs`](../tools/prop-actor/src/astc.rs) encodes each 4x4 block with one partition, 8-bit RGBA endpoints and 2-bit weights.

### Lap side rails

The full-width loop follows the Wii checkpoint groups from group 0 along each group's first successor. Coconut Mall's shortcut tunnel is a Wii checkpoint branch that this loop skips, so the tool gives each skipped branch a side rail of its own. A side rail starts from the loop node nearest where the Wii branch leaves and links back to the loop node nearest where it rejoins, with gates as wide as the Wii checkpoint lines, at least 60 m (`LAP_SIDE_RAIL_MIN_WIDTH`), and 160 m tall. Shipped courses fork only from a rail's last point and merge only into a rail's first, and a link into the middle of a rail makes the game lose a kart's place on the lap path, so Lakitu picks it up on the main road. `split_lap_at` cuts the loop into rails at those nodes. The test `coconut_mall_tunnel_has_a_lap_rail` in [`main.rs`](../tools/prop-actor/src/main.rs) checks the tunnel rail against the real Coconut Mall KMP.

### Lakitu pickup ground

The Wii fences off Coconut Mall's off-track ground with invisible walls (KCL type `0x0d`). In Mario Kart World a kart can leave the track, and Lakitu picks it up where it lands. `collision` makes the ground off the track tag 6 Rescue and opens the invisible walls in front of it.

- Floors under a Wii fall boundary (KCL type `0x10`) are rescue ground. On the Wii a kart that drops through that plane is rescued, and here it falls to the floor below and Lakitu picks it up there.
- So are the planter beds, item-road floors (type `0x09`) raised 20 to 300 Wii units above the ground around them, with a palm in them or an invisible wall on their rim.
- [`offtrack.rs`](../tools/prop-actor/src/offtrack.rs) finds the rest. A floor point is off the track when it lies more than 1,000 Wii units outside every quad between consecutive checkpoints. It is also off the track when it is at least 800 units from the route on its level and each of the 24 nearest route points on that level is behind a wall, an invisible one for at least one of them. The route is the KMP enemy and item routes (`ENPT`/`ENPH` and `ITPT`/`ITPH`), sampled every 200 units. A visible wall blocks the view of the route only in a run at least 1,700 units across, so a pillar can't hide the road behind it. Each floor face is cut into pieces down to 600 units, and a piece that is still part track stays track. The grass around the course is cut the same way.
- No face or piece the route passes over, within 600 Wii units in height, becomes rescue ground. The test `coconut_mall_route_floor_is_never_rescue` in [`convert.rs`](../tools/prop-actor/src/convert.rs) checks the main road and the shortcut tunnel against the real Coconut Mall files.

An invisible wall stays only where it guards track. `offtrack::wall_behind` looks 150 and 500 Wii units out on either side of it for the highest floor at or below the wall's level. With rescue ground on either side the wall goes, since Lakitu waits behind it. With track on both sides, track on one side and nothing on the other, or nothing on either side, it stays.

### Grind rails

`--escalator-rails` and `--wii-rails` add grind rails. Pass them to both the `collision` step, with `--kmp` and `--model`, and the actor step, with `--kmp` and `--wii-brres`.

- `--escalator-rails` runs a rail along each escalator balustrade, along the road-facing top edge of each grassy ledge (`grass_m` over a `kabe3_m` wall), and through each line of yellow parking strips (`z_road_line_m`).
- `--wii-rails` runs one along the bar top of each Wii railing (`fence_m`), the inner and outer walls of both spiral ramps, and the rim of the grass planter at the foot of the second spiral.

Each rail is a `RailSlidePath` graph rail in the race file's `Rails` array, as the shipped grind rails are. [`rails.rs`](../tools/prop-actor/src/rails.rs) writes each rail as one graph rail with gaps of 60 m or less, and gives curved ones Bezier handles. `collision` lays a tag 8 road top flush with each path, the metal road face the shipped pipes have, so karts don't bounce off. Graph rails draw nothing, so one more actor, `CmnObj_CMallRail000`, draws a red pipe 0.47 m in radius in Toad's Factory's `CmnTex_Stage_ToadFactory_PipeRail_00` texture along every rail but the railings and escalators, whose Wii bars and balustrades already show where they run. [Setting up grind rails](setting-up-rails.md) walks through the whole method.

Lakitu never waits near a rail, so a kart that misses a trick off one lands on track. `rails::Clearance` covers the floor within 15 m (`RAIL_RESCUE_CLEARANCE`) of a rail in plan, from 8 m above it down, widening by 1 m for each metre of drop. `collision` cuts rescue floors along its edge and gives the pieces inside the road, off-road or boost tag of the floor they were, and `offtrack.rs` counts every floor point inside it as track. The test `every_rail_in_the_race_file_has_a_lakitu_clearance` fails if a rail reaches the race file without a clearance. No invisible wall stands by a rail either: `collision` opens every one inside the clearance that comes between 2 m below and 6 m above a rail, as on the wall tops and railings the rails run along, and `no_invisible_wall_stands_by_a_rail` checks that none it keeps comes within 3 m of one.

## Map art, popup photo and name

The menus show a course through files named for its stage, `MooMooFarm_00` for `Race_MooMooFarm_A_00`. [`stage_ui.rs`](../tools/prop-actor/src/stage_ui.rs) writes each image into a copy of the shipped `Layout/<texture>_MooMooFarm_00.Nin_Ounce_NVN2.bntx.zs`, so its format, size, tiling, mip count and memory pool block stay as shipped. [`astc.rs`](../tools/prop-actor/src/astc.rs) encodes it, and gives fully transparent texels the colour of their block's visible ones, so each block's colours follow what shows. Each file keeps its vanilla size table entry plus 4 KiB.

### World map diorama

`--diorama` is the course board drawn on a white background, and `--diorama-shadow` is its shadow, white on black, in an image of the same size and framing. Coconut Mall's are [`diorama.png`](../tools/prop-actor/assets/diorama.png) and [`diorama-shadow.png`](../tools/prop-actor/assets/diorama-shadow.png).

- The white background reached from the image's border becomes transparent (texels averaging above 200 with channels within 40 of each other). Enclosed patches of background go too when they are wide (at least 500 texels, with 8 texels of area per texel of edge, such as under the arch) or ringed by green leaves, and white paint such as parking lines stays. The board's edge then loses 2 texels, so no white fringe survives, and grey drop shadows the art paints beside the board's footprint go.
- The world map draws every course's `MapStage` (400x400) in the same 150-unit pane, `P_Illust_00` in `MapStageIllust_00`, with no per-course scale. The board fills the texture's width and rests on row 385, where the tallest shipped dioramas reach. It is 1.05 times taller than wide, which keeps it in proportion with the shipped dioramas. `MapStageSelect` (384x420) gets the same fit in its own box.
- The shadow's footprint is the largest lit region of the shadow image, with its holes filled and opened by 24 texels to drop the palm trunks. `MapStageSh` (200x200) is white with the footprint at full alpha, at half the `MapStage` scale as the shipped one is. The map draws it in `P_IllustSh_00`, 10 units below the diorama at alpha 230.

### Popup photo

`--popup` is a photo of the course, which `stage_ui.rs` scales with an area average to `C_StageL` (825x465) and `C_StageS` (540x305). The world map's popup shows it through the `CourseBtn_00` card. A 16:9 frame fills both within half a percent. In a Grand Prix the popup appears only before a cup's first race, and Moo Moo Meadows opens the Lightning Cup.

Coconut Mall's photo is a frame of the game drawing the mod, saved as `tmp/popup.png`. Two temporary overrides set the shot up, and the mod build ships neither.

- A still camera in the course intro. `Gyml/DemoLocationGParam/CourseIntro_Race_MooMooFarm_A_00.game__DemoLocationGParam.bgyml` in `System/GymlArchive/general_format.Product_180.sarc.zs` holds the intro's cameras. Replace its `CameraSeq` with one `World` camera whose `WorldCameraRail` has two equal points, so it holds still. For Coconut Mall that is `Pos` (466.0, 1563.6, -924.8) and `At` (306.3, 1500.0, -1045.3) in world coordinates, with `Fovy` 40 and `LerpFrame` 600. Raise the intro's `Frame` from 360 to 600 and its `BlackFade` event from frame 330 to 570, which holds the view for 10 seconds. Start the Lightning Cup in Grand Prix to see the intro.
- Sun shadows across the whole course. Mario Kart World fades dynamic sun shadows out 220 to 250 m from the camera, and static ones 360 to 400 m out, which leaves the far end of a wide view unshaded. `Env/Default.Nin_Ounce_NVN2.release.genvb.zs` is a SARC of AAMP parameter files, and the `ShadowPrePass` object in its `postfx/common.baglshpp` holds `dynamicShadowFarFadeStart`, `dynamicShadowFarFadeEnd`, `staticShadowFarFadeStart` and `staticShadowFarFadeEnd`. Multiply the four by 4. Patch the floats in place, so the archive keeps its size and every entry keeps its offset and alignment. An archive rebuilt with `sarc::build` came out 20 KB smaller, since it lays every entry out at one alignment.

Take both overrides out of the mod after the capture, so the Lightning Cup plays its normal intro.

### Course name

`--course-name` sets the name in `Mals/<language>/MsgMain.msarc` for all 18 languages: the race's name (`Name_Race_MooMooFarm_A_00`), its condensed form (`Adjust_Name_Race_MooMooFarm_A_00`) and the stage's area name (`Name_MooMooFarm_00`, in both `CourseArea.msbt` and `CourseArea(adjust).msbt`). The music title is in `Ver140.msarc`. It is the `BgmTitle_` entry whose American English text matches the area name, `BgmTitle_254` for Moo Moo Meadows. Control tags the shipped text opens with stay in front of the new name, such as the tag (group 0, type 2) on some languages' `(adjust)` names. [`mals.rs`](../tools/prop-actor/src/mals.rs) rewrites only the `TXT2` section of each changed MSBT, keeps every other file, section and entry byte for byte, and checks that by reading the archive back. The archives are plain SARC files, not zstd.
