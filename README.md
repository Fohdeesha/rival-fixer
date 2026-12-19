<img src="app/packaging/icon.png" width="128" align="right">

# rival-fixer

- Fixes the SteelSeries Rival 600 cursor freeze bug (cursor stops moving, buttons still work)  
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

The lift off sensor on these mice is an IR emitter, and a sensor that reads back how much of that IR is being bounced back by your desk. Every time the mouse is powered on, it starts an automatic calibration - it adjusts a gain/sensitivity setting on that readback sensor until it reads about 125 - So on both dark and light desks, it ends up with a IR reading of about 125. When you pick the mouse up, that value drops because the IR is reflected less, and when it falls below a threshold (that you set in Steelseries' app), it tells the mouse it's been picked up, and it stops sending cursor movement  

The issue is some surfaces, especially glossier ones, reflect the IR light sharply in a different direction - not back at the IR sensor. So it reads a very low value even when flat on the desk. The calibration routine adjusts that gain sensitivity variable up and up, trying to get it to hit that 125 baseline, but it gets to its max gain, and still doesn't reach it  

Here's where the issues start - there's a bug in the cal routine where it does not stop when it hits this max gain adjustment - it overflows and loops back around to minimum gain, so the calibration starts turning it up and up again, trying to hit 125. This goes in a loop forever (minutes, hours, even days)  

Then when you need your mouse the most probably,  the second calibration bug hits - it does not sample and average readings properly during the cal routine, so a single brief sample around 125 makes it immediately save and finish calibration, saving whatever gain value it happened to be at. This happens randomly if your mouse catches just the right angle on your desk, is tilted in just the right way, etc. When this happens and it saves that as your baseline cal, the baseline is way higher/more reflective than your desk usually is, so the instant calibration finishes, it reads your mouse as lifted up because the normal reading is much lower, so cursor movement stops

this tiny firmware patch fixes both of those, it stops the wraparound behavior of the gain range search, and also samples more than once before deciding to use a value for a baseline calibration. You're welcome Steelseries, with your doodoo ass apps and firmware and grips glued on with mayonnaise 


#### Author: Jon Sands / Fohdeesha
