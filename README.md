# Coconut Mall World

Tools for porting Mario Kart Wii's Coconut Mall into a Mario Kart World (Switch 2) mod. `vendor/TrackStudioWorld` is a git subtree of [TrackStudioWorld](https://github.com/cube-one-ber/TrackStudioWorld).

[Porting a Mario Kart Wii course to Mario Kart World](docs/porting-wii-courses.md) walks through the method step by step, with Coconut Mall as the example.

[Setting up grind rails](docs/setting-up-rails.md) shows how the port makes rails a kart can land on, ride and jump off, and how to repeat that on another course.

## Game files

No game files or keys are committed to this repo because the RomFS assets are copyrighted. `extracted/`, `tmp/`, `out/`, `romfs/`, and game formats (`.zs`, `.bfres`, `.bntx`, `.byml`, `.bgyml`, `.sarc`, `.msarc`, `.rsizetable`, `.bphsh`, `.bphsc`, `.bwav`, `.szs`, `.brres`, `.kmp`, `.kcl`, `.brstm`, `.wbfs`, `.nup`, `.keys`) are listed in [.gitignore](.gitignore). On macOS with `mac-run`, `extracted/` in the run folder links to `~/Developer/coconut-mall-world/extracted`.

### Mario Kart World

Provide your own dump of Mario Kart World 1.8.0 (title ID `0400C3F00006E000`) under `~/Games/MKW Dump/`:

```text
~/Games/MKW Dump/
├── romfs/
└── updates/
    └── 917504/
        ├── exefs/
        └── romfs/
```

The race harness boots `updates/917504/exefs/main`, and the mod tools read `updates/917504/romfs`. Put your own `prod.keys` and `title.keys` in Lichii's keys folder or `~/Games`, or set `MKW_KEYS_DIR`.

### Mario Kart Wii

Take `files/Race/Course/shopping_course.szs` from your own Mario Kart Wii disc and unpack it:

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- unpack shopping_course.szs extracted/wii/shopping_course
```

That writes `course_model.brres`, `course.kmp`, `course.kcl`, the object `.brres` files, and `summary.json`.

## Tools

- `tools/model/verify_bntx/` and `tools/model/verify_model/`: Rust checks that parse converted `.bntx.zs` and `.bfres.zs` files with `mkwtrack`.
- `tools/prop-actor/`: unpacks and converts a Wii course, and registers it as a new actor in the game's 1.8.0 tables. Its subcommands:
  - `unpack`: unpacks a Mario Kart Wii `.szs` course archive into its models, KMP, KCL, and `summary.json`.
  - `wbfs-extract`: extracts files from a Wii `.wbfs` image using `MKW_WII_COMMON_KEY` from the environment.
  - `textures`: converts Wii `TEX0` textures to Switch 2 BNTX files (`extracted/mod/model/Tex/*.bntx.zs`), PBR normal/mix maps, and `manifest.json`.
  - `model`: converts a Wii course `.brres` (plus optional `--escalator` and `--skybox`) into a Mario Kart World `.bfres.zs` model, scaled by 0.012 and optionally anchored to the KMP start point.
  - `collision`: converts a Mario Kart Wii `.kcl` (plus optional `--escalator-kcl`) into a Switch 2 `.bphsh.zs` Phive `hknpMeshShape` file with road, off-road, wall, ridable wall, boost, trick pole, Lakitu pickup, trampoline, and grind rail material tags.
  - `bwav`: converts a Wii DSP-ADPCM `.brstm` track into a Switch 2 `.bwav` audio stream.
  - `kmp` and `scale`: read a Mario Kart Wii KMP file, and compare its route with a Mario Kart World course to measure the Wii-to-Switch scale.
  - `inspect`: prints header, mesh, material, texture, Phive, BYML, and SARC metadata.
- `tools/emutest-mac/`: macOS Lichii emulator test harness.

Convert textures, geometry, and collision with:

```bash
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- textures extracted/mod/model extracted/wii/shopping_course/course_model.brres extracted/wii/shopping_course/vrcorn_model.brres
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- model COURSE.brres OUT.bfres.zs FILE_NAME MODEL_NAME [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] [--kmp COURSE.kmp] [--skybox VRCORN.brres] [--escalator ESCALATOR.brres] [--prop ID=FILE.brres:MODEL[,MODEL...]]... [--romfs ROMFS] [--donor MODEL] [--material NAME] [--cutout-material NAME]
cargo run --release --manifest-path tools/prop-actor/Cargo.toml -- collision COURSE.kcl OUT.bphsh.zs [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] [--kmp COURSE.kmp] [--escalator-kcl ESCALATOR.kcl] [--model COURSE.brres] [--parasol PARASOL.brres] [--palm PALMTREE.brres] [--donor DONOR.bphsh.zs] [--escalator-rails] [--wii-rails]
```

## Known limitations

The escalators don't carry karts. On the Wii, Coconut Mall's escalator belts are moving ground that pushes karts along them, and Mario Kart World has no moving-ground object to port that to. The steps stand still in their Wii texture with an out-of-service sign at the foot of each escalator, and the belts use the boost collision tag (Phive tag `3`) so karts can climb and descend them at speed. This comes from what Mario Kart World's objects support, and a converter change can't fix it.

## Testing

See [tools/emutest-mac/README.md](tools/emutest-mac/README.md) for booting a mod and running race checks in Lichii.

The converter's tests read the unpacked Wii course from `extracted/wii/shopping_course`, or from `MKW_WII_COURSE` if it's set, and the ones that need it pass without checking anything when it's missing:

```bash
cargo test --release --manifest-path tools/prop-actor/Cargo.toml --bin prop-actor
```
