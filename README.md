<img src="app/packaging/icon.png" width="128" align="right">

# rival-fixer

- Fixes the SteelSeries Rival 600 cursor freeze issue (cursor stops moving, but buttons still work)  
- It's a firmware bug in the lift-off sensor calibration routine  
- This flashes the latest firmware, but with that bugged routine fixed permanently 
- Only 388 bytes of Steelseries original firmware changed, nothing else touched, proven  
- Does not effect compatibility with Steelseries apps / configs, they continue working

## Using it

Grab the app for your OS from Releases, open it, hit Fix my mouse, takes ~ 10 seconds

- Mac: the first time, allow it in Privacy & Security > Open Anyway
- Linux: it asks for access to the mouse once
- Windows: just send it

## Misc
- Mouse dead or bricked somehow during an update? Hold left + right + the button behind the wheel while plugging it in, the app sees it in bootloader mode and recovers it
- Want stock back? Click "Put back the original firmware"
- Terminal/CLI works too: `rival-fixer help`

## Build

Put `stock-2.52.bin` and `fixed-2.52-rf1.bin` in `app/firmware/`, then `cargo build --release` in `app/`. `patch/` builds and tests the fixed firmware.

## Nitty Gritty
