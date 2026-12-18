use std::time::{Duration, Instant};

use crate::descriptor::vendor_sizes;
use crate::proto::{APP_PID, BASIC_PID, Sizes, UPDATE_PID, USAGE_PAGE, VID};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    App,
    Basic,
    Update,
}

impl Mode {
    pub fn pid(self) -> u16 {
        match self {
            Mode::App => APP_PID,
            Mode::Basic => BASIC_PID,
            Mode::Update => UPDATE_PID,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevError {
    Gone,
    Permission(String),
    Io(String),
}

impl std::fmt::Display for DevError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DevError::Gone => write!(f, "the mouse disconnected"),
            DevError::Permission(e) => write!(f, "no permission to open the mouse ({e})"),
            DevError::Io(e) => write!(f, "{e}"),
        }
    }
}

pub trait Link {
    fn sizes(&self) -> Sizes;
    fn write(&mut self, data: &[u8]) -> Result<(), DevError>;
    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, DevError>;
    fn set_feature(&mut self, data: &[u8]) -> Result<(), DevError>;
    fn get_feature(&mut self) -> Result<Vec<u8>, DevError>;
    fn drain(&mut self) -> Result<(), DevError>;
}

pub trait Bus {
    fn scan(&mut self) -> Result<Vec<Mode>, DevError>;
    fn open(&mut self, mode: Mode) -> Result<Box<dyn Link>, DevError>;
}

pub trait Clock {
    fn sleep_ms(&self, ms: u64);
    fn now_ms(&self) -> u64;
}

pub struct RealClock(Instant);

impl RealClock {
    pub fn new() -> RealClock {
        RealClock(Instant::now())
    }
}

impl Clock for RealClock {
    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

pub struct HidBus {
    api: hidapi::HidApi,
}

fn io(e: hidapi::HidError) -> DevError {
    let s = e.to_string();
    if s.contains("ermission") || s.contains("EACCES") || s.contains("Access is denied") {
        DevError::Permission(s)
    } else {
        DevError::Io(s)
    }
}

impl HidBus {
    pub fn new() -> Result<HidBus, DevError> {
        hidapi::HidApi::disable_device_discovery();
        let api = hidapi::HidApi::new().map_err(io)?;
        #[cfg(target_os = "macos")]
        api.set_open_exclusive(false);
        Ok(HidBus { api })
    }

    fn infos(&mut self) -> Result<Vec<hidapi::DeviceInfo>, DevError> {
        self.api.reset_devices().map_err(io)?;
        self.api.add_devices(VID, 0).map_err(io)?;
        Ok(self
            .api
            .device_list()
            .filter(|d| d.vendor_id() == VID && d.usage_page() == USAGE_PAGE)
            .filter(|d| [APP_PID, BASIC_PID, UPDATE_PID].contains(&d.product_id()))
            .cloned()
            .collect())
    }
}

impl Bus for HidBus {
    fn scan(&mut self) -> Result<Vec<Mode>, DevError> {
        let infos = self.infos()?;
        Ok([Mode::Update, Mode::App, Mode::Basic]
            .into_iter()
            .filter(|m| infos.iter().any(|d| d.product_id() == m.pid()))
            .collect())
    }

    fn open(&mut self, mode: Mode) -> Result<Box<dyn Link>, DevError> {
        let info = self.infos()?.into_iter().find(|d| d.product_id() == mode.pid()).ok_or(DevError::Gone)?;
        let dev = self.api.open_path(info.path()).map_err(io)?;
        let mut desc = vec![0u8; 4096];
        let n = dev.get_report_descriptor(&mut desc).map_err(io)?;
        let sizes = vendor_sizes(&desc[..n], USAGE_PAGE)
            .ok_or_else(|| DevError::Io(format!("unreadable report descriptor ({n} bytes)")))?;
        Ok(Box::new(HidLink { dev, sizes }))
    }
}

struct HidLink {
    dev: hidapi::HidDevice,
    sizes: Sizes,
}

fn report(data: &[u8], len: usize) -> Result<Vec<u8>, DevError> {
    if data.len() > len {
        return Err(DevError::Io(format!("report of {} bytes, the mouse takes {len}", data.len())));
    }
    let mut buf = vec![0u8; len + 1];
    buf[1..1 + data.len()].copy_from_slice(data);
    Ok(buf)
}

impl Link for HidLink {
    fn sizes(&self) -> Sizes {
        self.sizes
    }

    fn write(&mut self, data: &[u8]) -> Result<(), DevError> {
        let buf = report(data, self.sizes.output)?;
        let n = self.dev.write(&buf).map_err(io)?;
        if n < buf.len() - 1 {
            return Err(DevError::Io(format!("short write ({n} of {} bytes)", buf.len())));
        }
        Ok(())
    }

    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, DevError> {
        let mut buf = vec![0u8; self.sizes.input + 1];
        let n = self.dev.read_timeout(&mut buf, timeout_ms as i32).map_err(io)?;
        Ok((n > 0).then(|| buf[..n].to_vec()))
    }

    fn set_feature(&mut self, data: &[u8]) -> Result<(), DevError> {
        let buf = report(data, self.sizes.feature)?;
        self.dev.send_feature_report(&buf).map_err(io)
    }

    fn get_feature(&mut self) -> Result<Vec<u8>, DevError> {
        let mut buf = vec![0u8; self.sizes.feature + 1];
        let n = self.dev.get_feature_report(&mut buf).map_err(io)?;
        if n < 2 {
            return Err(DevError::Io(format!("feature report of {n} bytes")));
        }
        Ok(buf[1..n].to_vec())
    }

    fn drain(&mut self) -> Result<(), DevError> {
        let mut buf = vec![0u8; self.sizes.input + 1];
        for _ in 0..64 {
            if self.dev.read_timeout(&mut buf, 0).map_err(io)? == 0 {
                break;
            }
        }
        Ok(())
    }
}
