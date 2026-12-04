# Mac race test

From the worktree root, run the baseline with:

```sh
~/.dotagents/bin/mac-run 'cargo run --manifest-path tools/emutest-mac/Cargo.toml -- --course "Moo Moo Meadows"'
```

For a mod run, append `--mod "/absolute/Mac/path/to/mod"` inside the quoted command. The folder must contain `romfs/`. Each run copies the Lichii keys, NAND and SD card into its own private HOME under `tmp/emutest-mac/`. The printed run directory holds the emulator log, numbered window captures, OCR text, contact sheet and JSON report.

## Race scenario

The bundled CLI reads timed SDL scancodes from `EDEN_NX2_KEY_SCRIPT`. It presses L and R at the title, then follows the comma-separated `--route` and presses A through the remaining menus. Route steps are `a`, `up`, `down`, `left`, `right` and `wait`. The default confirms the highlighted menu entries. The Moo Moo Meadows menu route still needs calibration against the played-in profile.

On each run, check the course introduction and two successive lap-counter captures. The current OCR check looks for the requested name anywhere in the run and the lap counter in consecutive frames. A course list can show several names, so confirm the selected course from the contact sheet until the introduction check is calibrated. A mod run also requires Lichii's LayeredFS success message. Window capture requires Screen Recording permission on the Mac.
