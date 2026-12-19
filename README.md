# rival-fixer

Fix for the SteelSeries Rival 600 cursor freeze: the cursor stops while buttons and lights still work, and holding the CPI button brings it back.

The lift-off sensor's calibration can lock in a bad setting on some surfaces (glossy desks especially), and from then on every move counts as "lifted". The fix patches firmware 2.52 so calibration can't do that.

## The app

`app/` is a one-click updater for Windows, macOS and Linux: open it, press Fix my mouse, done. It can also put the original firmware back, and fix a mouse that's stuck in update mode.

- Writes the firmware, reads it all back, and only then marks it valid, so a failed or interrupted update never leaves the mouse running broken firmware
- Command line too: `rival-fixer status`, `rival-fixer fix`, `rival-fixer restore`
- Linux needs access to the mouse once: the app asks, or run `sudo rival-fixer --install-udev-rule`
- macOS: the app isn't signed, so the first time open it from System Settings > Privacy & Security > Open Anyway
- Works from the keyboard too, since a mouse in update mode can't move the cursor: Enter starts the fix, Tab moves between buttons
- Building needs the stock and fixed images in `app/firmware/` (`stock-2.52.bin`, `fixed-2.52-rf1.bin`); `cargo test` checks them by sha256
- The window uses the Ubuntu font (`app/fonts`, Ubuntu Font Licence in `UFL.txt`)

## Firmware

- `patch/build_patch.py STOCK.bin OUT.bin`: builds the fixed firmware from stock 2.52 (`firmware-rival-600-0x234.bin`, in SteelSeries GG's `apps\engine\firmware\272111396` folder)
- `patch/emu_test.py STOCK.bin FIXED.bin`: runs both images in an emulator against simulated surfaces
- `tools/flash.py flash FILE`: older Windows flasher (plain Python)
- `tools/depthlog.py`: reads the lift-off sensor live
- Stuck mouse: hold left + right + the button behind the wheel while plugging it in, then fix or restore
