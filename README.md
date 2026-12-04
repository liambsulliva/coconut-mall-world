# Coconut Mall World

Tools for porting Mario Kart Wii's Coconut Mall into a Mario Kart World (Switch 2) mod. `vendor/TrackStudioWorld` is a git subtree of [TrackStudioWorld](https://github.com/cube-one-ber/TrackStudioWorld).

[Porting a Mario Kart Wii course to Mario Kart World](docs/porting-wii-courses.md) walks through the method step by step, with Coconut Mall as the example.

## Game files

No game files or keys are committed to this repo because the RomFS assets are copyrighted. `extracted/`, `tmp/`, `out/`, `romfs/`, and game formats (`.zs`, `.bfres`, `.bntx`, `.byml`, `.sarc`, `.szs`, `.brres`, `.kmp`, `.kcl`, `.wbfs`, `.nup`, `.keys`) are listed in [.gitignore](.gitignore). On macOS with `mac-run`, `extracted/` in the run folder links to `~/Developer/coconut-mall-world/extracted`.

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
python3 -I tools/wii_szs.py shopping_course.szs extracted/wii/shopping_course
```

That writes `course_model.brres`, `course.kmp`, `course.kcl`, the object `.brres` files, and `summary.json`.

## Tools

- `tools/wii_szs.py`: unpacks a Mario Kart Wii `.szs` course archive into its models, KMP, KCL, and `summary.json`.
- `tools/model/convert_textures.py`: converts Wii `TEX0` textures to Switch 2 BNTX files (`extracted/mod/model/Tex/*.bntx.zs`) and `manifest.json`.
- `tools/model/convert_model.py`: converts a Wii course `.brres` into a Mario Kart World `.bfres.zs` stage model, scaled by `tools/model/transform.py` and optionally anchored to a KMP start point.
- `tools/model/verify_bntx/` and `tools/model/verify_model/`: Rust checks that parse converted `.bntx.zs` and `.bfres.zs` files with `mkwtrack`.
- `tools/kmp/kmp.py` and `tools/kmp/scale.py`: read Mario Kart Wii KMP files and measure Wii-to-Switch scale.
- `tools/prop-actor/`: registers a converted model as a new actor in the game's 1.8.0 tables.
- `tools/emutest-mac/`: macOS Lichii emulator test harness.

Convert textures and geometry with:

```bash
python3 -I tools/model/convert_textures.py extracted/mod/model extracted/wii/shopping_course/course_model.brres
python3 -I tools/model/convert_model.py COURSE.brres OUT.bfres.zs FILE_NAME MODEL_NAME [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG] [--kmp COURSE.kmp]
```

## Testing

See [tools/emutest-mac/README.md](tools/emutest-mac/README.md) for booting a mod and running race checks in Lichii.
