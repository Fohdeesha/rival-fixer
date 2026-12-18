#![cfg_attr(not(test), windows_subsystem = "windows")]

mod cli;
mod descriptor;
mod device;
mod flasher;
mod gui;
mod images;
mod logfile;
mod platform;
mod proto;
#[cfg(test)]
mod sim;
#[cfg(test)]
mod tests;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let shot = match args.as_slice() {
        [flag, path] if flag == "--screenshot" => Some(std::path::PathBuf::from(path)),
        _ => None,
    };
    if !args.is_empty() && shot.is_none() {
        platform::attach_console();
        std::process::exit(cli::run(&args));
    }
    let screenshot = shot.is_some();
    if let Err(e) = gui::run(shot) {
        platform::attach_console();
        if screenshot {
            eprintln!("window failed: {e}");
            std::process::exit(3);
        }
        platform::window_failed(&e);
        eprintln!("Couldn't open the window ({e}). Running in the terminal instead.\n");
        std::process::exit(cli::run(&["status".to_string()]));
    }
}
