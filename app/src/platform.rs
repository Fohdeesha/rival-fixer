pub fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn error_box(text: &str) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
        };
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let flags = MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST;
        MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Rival Fixer").as_ptr(), flags);
    }
    #[cfg(not(windows))]
    let _ = text;
}

pub fn window_failed(error: &str) {
    error_box(&format!(
        "Rival Fixer couldn't open its window ({error}).\n\nYou can still use it from a Command Prompt:\n  rival-fixer status\n  rival-fixer fix"
    ));
}

pub fn crashed(details: &str, log: Option<&std::path::Path>) {
    let log = log.map_or(String::new(), |p| format!("\n\nSaved in {}", p.display()));
    error_box(&format!(
        "Rival Fixer ran into a problem and has to close.\n\nIf it was updating the mouse, open Rival Fixer again: \
         it picks up from wherever the mouse is.\n\n{details}{log}"
    ));
}

pub fn gg_running() -> bool {
    let Ok(mut sys) = sysinfo::System::new() else { return false };
    sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing());
    sys.processes().values().any(|p| p.name().to_string_lossy().to_lowercase().contains("steelseries"))
}

pub const CAN_REQUEST_ACCESS: bool = cfg!(target_os = "linux");

#[cfg(target_os = "linux")]
mod linux {
    use std::process::Command;

    const RULE_PATH: &str = "/etc/udev/rules.d/70-rival-fixer.rules";
    const RULE: &str = "# Rival Fixer: let the logged-in user update a SteelSeries Rival 600\n\
SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"1038\", ATTRS{idProduct}==\"1724\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"1038\", ATTRS{idProduct}==\"1725\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"1038\", ATTRS{idProduct}==\"b007\", TAG+=\"uaccess\"\n";

    pub fn install_rule() -> Result<(), String> {
        std::fs::write(RULE_PATH, RULE).map_err(|e| format!("couldn't write {RULE_PATH}: {e}"))?;
        for args in [&["control", "--reload-rules"][..], &["trigger", "--subsystem-match=hidraw", "--action=change"]] {
            Command::new("udevadm").args(args).status().map_err(|e| format!("udevadm: {e}"))?;
        }
        Ok(())
    }

    pub fn request_access() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let status = Command::new("pkexec")
            .arg(&exe)
            .arg("--install-udev-rule")
            .status()
            .map_err(|_| format!("Run this in a terminal instead: sudo {} --install-udev-rule", exe.display()))?;
        if status.success() {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            Ok(())
        } else {
            Err("Access wasn't granted.".into())
        }
    }
}

pub fn install_udev_rule() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return linux::install_rule();
    #[cfg(not(target_os = "linux"))]
    Err("only needed on Linux".into())
}

pub fn request_access() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return linux::request_access();
    #[cfg(not(target_os = "linux"))]
    Err("only needed on Linux".into())
}
