<img src="app/packaging/icon.png" width="128" align="right">

# rival-fixer

Fixes the SteelSeries Rival 600 cursor freeze (cursor stops, buttons still work).

## Use it

Grab the app for your system from Releases, open it, hit Fix my mouse.

- Mac: the first time, allow it in Privacy & Security > Open Anyway
- Linux: it asks for access to the mouse once
- Mouse dead? Hold left + right + the button behind the wheel while plugging it in, then fix it
- Want stock back? Put back the original firmware
- Terminal works too: `rival-fixer help`

## Build

Put `stock-2.52.bin` and `fixed-2.52-rf1.bin` in `app/firmware/`, then `cargo build --release` in `app/`. `patch/` builds and tests the fixed firmware.
