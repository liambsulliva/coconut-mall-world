# Mac race test

From the worktree root, run the baseline with:

```sh
~/.dotagents/bin/mac-run 'cargo run --manifest-path tools/emutest-mac/Cargo.toml -- --course "Moo Moo Meadows"'
```

For a mod run, append `--mod "/absolute/Mac/path/to/mod"` inside the quoted command. The folder must contain `romfs/`. Each run copies the Lichii keys, NAND and SD card into its own private HOME under `tmp/emutest-mac/`. The harness checks Lichii's keys folder, then `~/Games`. Set `MKW_KEYS_DIR` inside the Mac command to select another folder. The printed run directory holds the emulator log, numbered window captures, OCR text, contact sheet and JSON report.

## Race scenario

The default route selects Single Player, Grand Prix, Mario and the Standard Kart. Six short right presses select the Lightning Cup. Its first race is Moo Moo Meadows. Use `--course "Mario Bros. Circuit"` to select the Mushroom Cup instead. A custom `--route` accepts comma-separated steps such as `a,down,a`. The available steps are `a`, `up`, `down`, `left`, `right` and `wait`.

Lichii reads the input from `EDEN_NX2_KEY_SCRIPT`. The helper captures the test process's window and uses Vision to read the course introduction. Two consecutive frames must show the coin icon, coin count and lap counter. The log must also confirm whether LayeredFS applied a mod. Window capture requires Screen Recording permission on the Mac.

## Visible edit

Generate a test mod with three item boxes six metres ahead of start position 23, then run the same race with the mod:

```sh
~/.dotagents/bin/mac-run 'cargo run --locked --manifest-path tools/emutest-mac/Cargo.toml --example grid_boxes && cargo run --locked --manifest-path tools/emutest-mac/Cargo.toml -- --mod tmp/emutest-mac/mods/GridBoxes'
```

Compare the last grid screenshots in the baseline and edited run folders. The edited file is `Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs`.
