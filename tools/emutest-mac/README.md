# Mac race test

From the worktree root, run the baseline with:

```sh
~/.dotagents/bin/mac-run 'cargo run --manifest-path tools/emutest-mac/Cargo.toml -- --course "Moo Moo Meadows"'
```

For a mod run, append `--mod "/absolute/Mac/path/to/mod"` inside the quoted command. The folder must contain `romfs/`. Each run copies the Lichii keys, NAND and SD card into its own private HOME under `tmp/emutest-mac/`. The harness checks Lichii's keys folder, then `~/Games`. Set `MKW_KEYS_DIR` inside the Mac command to select another folder. The printed run directory holds the emulator log, numbered screenshots, OCR text, contact sheet and JSON report.

## Race scenario

The harness starts Lichii with its debug server (`EDEN_NX2_DEBUG_SERVER`) on a loopback port. It takes a screenshot through the server about once a second, reads it with Vision and presses the button that screen needs: L+R on the title, A on the menus, and Right on the cup list until the course's cup is highlighted. Character and kart select show little text, so a screen that stays unmatched for 4 seconds gets an A. `--course` accepts the first race of any Grand Prix cup, such as `"Mario Bros. Circuit"` or `"Cheep Cheep Falls"`.

The run passes once a screenshot shows the course introduction and two in a row show the coin icon, coin count and lap counter. The log must also confirm whether LayeredFS applied a mod. Screenshots come from the emulator, so the run needs no Screen Recording or Accessibility permission.

## Visible edit

Generate a test mod with three item boxes six metres ahead of start position 23, then run the same race with the mod:

```sh
~/.dotagents/bin/mac-run 'cargo run --locked --manifest-path tools/emutest-mac/Cargo.toml --example grid_boxes && cargo run --locked --manifest-path tools/emutest-mac/Cargo.toml -- --mod tmp/emutest-mac/mods/GridBoxes'
```

Compare the last grid screenshots in the baseline and edited run folders. The edited file is `Banc/Race_MooMooFarm_A_00[Game03].bcett.byml.zs`.
