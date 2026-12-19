use std::io::{BufRead, Write};

use crate::device::{HidBus, RealClock};
use crate::flasher::{FlashError, Flasher, Progress, State};
use crate::images::{FIXED, Image, STOCK};
use crate::logfile::LogFile;
use crate::platform;

const HELP: &str = "Fixes the SteelSeries Rival 600 cursor freeze.

  rival-fixer                 open the window
  rival-fixer status          show what's on the mouse (--details adds the USB report sizes)
  rival-fixer verify          read the firmware back and name it (no changes)
  rival-fixer fix [--yes]     install the fix
  rival-fixer restore [--yes] put the original firmware 2.52 back
  rival-fixer --install-udev-rule   (Linux, as root) let the logged-in user reach the mouse

If the mouse stops responding: unplug it, hold the left and right buttons and the button behind the
wheel, plug it back in, let go, then run fix or restore.";

pub fn describe(state: &State) -> String {
    match state {
        State::NotFound => "No Rival 600 found. Plug it in.".into(),
        State::App(v) if v.version == crate::proto::SUPPORTED_VERSION => match v.patch_level {
            Some(level) => format!("Rival 600, firmware {} with the fix (patch {level}).", v.text()),
            None => format!("Rival 600, firmware {} (original).", v.text()),
        },
        State::App(v) => format!("Rival 600, firmware {} (not supported, Rival Fixer needs 2.52).", v.text()),
        State::AppSilent => "Rival 600 found, but it isn't answering. Unplug it and plug it back in.".into(),
        State::Basic => "Rival 600 found, running its backup firmware.".into(),
        State::Update => "Rival 600 found in update mode.".into(),
    }
}

fn confirm(what: &str) -> bool {
    print!("This will {what}. Don't unplug the mouse until it says done.\nType yes to go on: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("yes")
}

fn print_error(e: &FlashError, log: &LogFile) {
    eprintln!("{e}");
    if let Some(d) = e.detail() {
        eprintln!("  ({d})");
    }
    if let FlashError::Permission(_) = e {
        if platform::CAN_REQUEST_ACCESS {
            eprintln!("Run once: sudo rival-fixer --install-udev-rule");
        }
    }
    if let Some(p) = &log.path {
        eprintln!("Log: {}", p.display());
    }
}

fn install(image: &Image, yes: bool) -> i32 {
    let mut bus = match HidBus::new() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Couldn't start USB access: {e}");
            return 1;
        }
    };
    let clock = RealClock::new();
    let mut log = LogFile::open(if image.patch_level.is_some() { "fix" } else { "restore" });
    let state = Flasher { bus: &mut bus, clock: &clock, log: &mut |s: &str| log.line(s), progress: &mut |_| {} }.status();
    match &state {
        Ok(s) => println!("{}", describe(s)),
        Err(e) => {
            print_error(e, &log);
            return 1;
        }
    }
    if state == Ok(State::NotFound) {
        return 1;
    }
    if platform::gg_running() {
        println!("SteelSeries GG is running. If the update fails, quit GG and try again.");
    }
    let what = if image.patch_level.is_some() { "install the fix" } else { "put the original firmware 2.52 back" };
    if !yes && !confirm(what) {
        println!("Nothing changed.");
        return 2;
    }
    let mut last: Option<Progress> = None;
    let mut progress = |p: Progress| {
        let same_step = last.is_some_and(|l| std::mem::discriminant(&l) == std::mem::discriminant(&p));
        if !same_step {
            println!("{}...", p.text());
        }
        last = Some(p);
    };
    let result =
        Flasher { bus: &mut bus, clock: &clock, log: &mut |s: &str| log.line(s), progress: &mut progress }.install(image);
    match result {
        Ok(v) => {
            log.line("finished");
            println!("Done. {}", describe(&State::App(v)));
            0
        }
        Err(e) => {
            log.line(&format!("failed: {e:?}"));
            print_error(&e, &log);
            1
        }
    }
}

fn details(bus: &mut HidBus) {
    use crate::device::Bus;
    for mode in bus.scan().unwrap_or_default() {
        match bus.open(mode) {
            Ok(link) => println!("  {mode:?} (1038:{:04x}): reports {:?}", mode.pid(), link.sizes()),
            Err(e) => println!("  {mode:?} (1038:{:04x}): {e}", mode.pid()),
        }
    }
}

fn verify() -> i32 {
    let mut bus = match HidBus::new() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Couldn't start USB access: {e}");
            return 1;
        }
    };
    let clock = RealClock::new();
    let mut log = LogFile::open("verify");
    println!("Reading the firmware back (the mouse switches to update mode for a few seconds)...");
    let r = Flasher { bus: &mut bus, clock: &clock, log: &mut |s: &str| log.line(s), progress: &mut |_| {} }.verify();
    match r {
        Ok(i) => {
            println!(
                "{}, checksum {:08x}, {}.",
                i.image.map_or("Not a firmware Rival Fixer knows".to_string(), |n| format!("The mouse has the {n}")),
                i.crc,
                if i.record_ok { "marked valid" } else { "NOT marked valid" }
            );
            0
        }
        Err(e) => {
            log.line(&format!("failed: {e:?}"));
            print_error(&e, &log);
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let yes = args.iter().any(|a| a == "--yes" || a == "-y");
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with('-')).collect();
    if args.iter().any(|a| a == "--install-udev-rule") {
        return match platform::install_udev_rule() {
            Ok(()) => {
                println!("Done. Unplug the mouse and plug it back in if it still isn't found.");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    match words.as_slice() {
        ["status"] => {
            let mut bus = match HidBus::new() {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("Couldn't start USB access: {e}");
                    return 1;
                }
            };
            let clock = RealClock::new();
            match (Flasher { bus: &mut bus, clock: &clock, log: &mut |_: &str| {}, progress: &mut |_| {} }).status() {
                Ok(s) => {
                    println!("{}", describe(&s));
                    if args.iter().any(|a| a == "--details") {
                        details(&mut bus);
                    }
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        ["verify"] => verify(),
        ["fix"] => install(&FIXED, yes),
        ["restore"] => install(&STOCK, yes),
        _ => {
            println!("Rival Fixer {} by Jon Sands / Fohdeesha\n{HELP}", crate::version());
            if words.is_empty() || words == ["help"] { 0 } else { 2 }
        }
    }
}
