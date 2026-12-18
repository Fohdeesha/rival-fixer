# rival-fixer

Fix for the SteelSeries Rival 600 cursor freeze: the cursor stops while buttons and lights still work, and holding the CPI button brings it back.

The lift-off sensor's calibration can lock in a bad setting on some surfaces (glossy desks especially), and from then on every move counts as "lifted". The fix patches firmware 2.52 so calibration can't do that.

- `patch/build_patch.py STOCK.bin OUT.bin`: builds the fixed firmware from stock 2.52 (`firmware-rival-600-0x234.bin`, in SteelSeries GG's `apps\engine\firmware\272111396` folder)
- `patch/emu_test.py STOCK.bin FIXED.bin`: runs both images in an emulator against simulated surfaces
- `tools/flash.py flash FILE`: flashes the mouse (Windows, plain Python)
- `tools/depthlog.py`: reads the lift-off sensor live
- Stuck mouse: hold left + right + CPI while plugging it in, then flash again
