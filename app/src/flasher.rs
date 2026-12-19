use crate::device::{Bus, Clock, DevError, Link, Mode};
use crate::images::{FIXED, Image, STOCK};
use crate::proto::{
    self, APP_RECORD, APP_SIZE, APP_SIZES, APP_START, AppVersion, BLOCK, FLASH_BASE, RECORD_LEN, SUPPORTED_VERSION, Slot,
    UPDATE_SIZES, cmd,
};

pub const ATTEMPTS: u32 = 3;
const SWITCH_TIMEOUT_MS: u64 = 30_000;
const ERASE_WAIT_MS: u64 = 4_000;
const ACK_TIMEOUT_MS: u32 = 3_000;
const REPLY_TIMEOUT_MS: u32 = 2_000;
const FINISH_TIMEOUT_MS: u32 = 5_000;
const GONE_WAIT_MS: u64 = 1_500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    NotFound,
    App(AppVersion),
    AppSilent,
    Basic,
    Update,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub image: Option<&'static str>,
    pub crc: u32,
    pub record_ok: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    SwitchingToUpdateMode,
    Erasing { attempt: u32 },
    Writing { done: usize, total: usize },
    Checking { done: usize, total: usize },
    Saving,
    Restarting,
}

impl Progress {
    pub fn text(&self) -> String {
        match self {
            Progress::SwitchingToUpdateMode => "Switching the mouse to update mode".into(),
            Progress::Erasing { attempt: 1 } => "Clearing the old firmware".into(),
            Progress::Erasing { attempt } => format!("Clearing the old firmware (try {attempt} of {ATTEMPTS})"),
            Progress::Writing { .. } => "Writing the new firmware".into(),
            Progress::Checking { .. } => "Checking what was written".into(),
            Progress::Saving => "Saving".into(),
            Progress::Restarting => "Restarting the mouse".into(),
        }
    }

    pub fn fraction(&self) -> f32 {
        let part = |d: usize, t: usize| if t == 0 { 0.0 } else { d as f32 / t as f32 };
        match *self {
            Progress::SwitchingToUpdateMode => 0.02,
            Progress::Erasing { .. } => 0.08,
            Progress::Writing { done, total } => 0.15 + 0.35 * part(done, total),
            Progress::Checking { done, total } => 0.50 + 0.35 * part(done, total),
            Progress::Saving => 0.88,
            Progress::Restarting => 0.94,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlashError {
    DamagedDownload,
    NotFound,
    Permission(String),
    Unsupported(String),
    NoUpdateMode,
    NotRecognised(String),
    Disconnected,
    Failed(String),
    DidNotRestart,
    WrongAfterRestart(String),
    Device(String),
}

impl std::fmt::Display for FlashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FlashError::DamagedDownload => write!(f, "This copy of Rival Fixer is damaged. Download it again."),
            FlashError::NotFound => write!(f, "Can't find a Rival 600. Plug it in and try again."),
            FlashError::Permission(_) => write!(f, "Rival Fixer isn't allowed to talk to the mouse yet."),
            FlashError::Unsupported(v) => write!(
                f,
                "This mouse has firmware {v}. Rival Fixer only works on firmware 2.52, so it left the mouse alone. \
                 Update it to 2.52 in SteelSeries GG first."
            ),
            FlashError::NoUpdateMode => write!(
                f,
                "The mouse didn't switch to update mode, so nothing was changed. Unplug it, plug it back in and \
                 try again."
            ),
            FlashError::NotRecognised(_) => write!(
                f,
                "This mouse's update mode isn't the one Rival Fixer knows, so it stopped without changing \
                 anything. Unplug the mouse and plug it back in to use it as before."
            ),
            FlashError::Disconnected => write!(
                f,
                "The mouse disconnected during the update. Plug it back in and press the button again. Until \
                 then it starts in its backup firmware or update mode."
            ),
            FlashError::Failed(_) => write!(
                f,
                "The update didn't go through after {ATTEMPTS} tries. The mouse is safe: it's waiting in update \
                 mode. Try again, or unplug it and plug it back in to start its backup firmware."
            ),
            FlashError::DidNotRestart => write!(
                f,
                "The firmware was written and checked, but the mouse didn't come back. Unplug it and plug it \
                 back in."
            ),
            FlashError::WrongAfterRestart(_) => write!(
                f,
                "The mouse restarted but doesn't report the new firmware. Unplug it, plug it back in and try \
                 again."
            ),
            FlashError::Device(_) => write!(f, "Couldn't talk to the mouse. Unplug it, plug it back in and try again."),
        }
    }
}

impl FlashError {
    pub fn detail(&self) -> Option<&str> {
        match self {
            FlashError::Permission(d)
            | FlashError::Unsupported(d)
            | FlashError::NotRecognised(d)
            | FlashError::Failed(d)
            | FlashError::WrongAfterRestart(d)
            | FlashError::Device(d) => Some(d),
            _ => None,
        }
    }
}

fn dev(e: DevError) -> FlashError {
    match e {
        DevError::Gone => FlashError::Disconnected,
        DevError::Permission(d) => FlashError::Permission(d),
        DevError::Io(d) => FlashError::Device(d),
    }
}

enum Attempt {
    Retry(String),
    Stop(FlashError),
}

pub struct Flasher<'a> {
    pub bus: &'a mut dyn Bus,
    pub clock: &'a dyn Clock,
    pub log: &'a mut dyn FnMut(&str),
    pub progress: &'a mut dyn FnMut(Progress),
}

fn hex(d: &[u8], n: usize) -> String {
    let s: Vec<String> = d.iter().take(n).map(|b| format!("{b:02x}")).collect();
    s.join(" ") + if d.len() > n { " ..." } else { "" }
}

impl Flasher<'_> {
    fn note(&mut self, msg: impl AsRef<str>) {
        (self.log)(msg.as_ref());
    }

    fn query(&mut self, link: &mut dyn Link, data: &[u8], timeout_ms: u32) -> Result<Option<Vec<u8>>, DevError> {
        link.drain()?;
        link.write(data)?;
        let r = link.read(timeout_ms)?;
        self.note(format!(
            "  {} -> {}",
            hex(data, 8),
            r.as_deref().map_or("no answer".into(), |r| hex(r, 16))
        ));
        Ok(r)
    }

    fn app_version(&mut self, link: &mut dyn Link) -> Result<Option<AppVersion>, DevError> {
        Ok(self.query(link, &cmd::APP_VERSION, 1000)?.and_then(|r| AppVersion::parse(&r)))
    }

    pub fn status(&mut self) -> Result<State, FlashError> {
        let modes = self.bus.scan().map_err(dev)?;
        if modes.contains(&Mode::Update) {
            return Ok(State::Update);
        }
        if modes.contains(&Mode::App) {
            let mut link = self.bus.open(Mode::App).map_err(dev)?;
            return Ok(match self.app_version(link.as_mut()).map_err(dev)? {
                Some(v) => State::App(v),
                None => State::AppSilent,
            });
        }
        if modes.contains(&Mode::Basic) {
            return Ok(State::Basic);
        }
        Ok(State::NotFound)
    }

    fn wait_for(&mut self, mode: Mode, timeout_ms: u64) -> Result<bool, FlashError> {
        let end = self.clock.now_ms() + timeout_ms;
        loop {
            match self.bus.scan() {
                Ok(m) if m.contains(&mode) && (mode != Mode::Update || !m.contains(&Mode::App)) => {
                    self.clock.sleep_ms(500);
                    return Ok(true);
                }
                Ok(_) => {}
                Err(DevError::Permission(d)) => return Err(FlashError::Permission(d)),
                Err(_) => {}
            }
            if self.clock.now_ms() >= end {
                return Ok(false);
            }
            self.clock.sleep_ms(100);
        }
    }

    fn enter_update_mode(&mut self) -> Result<(), FlashError> {
        let modes = self.bus.scan().map_err(dev)?;
        if modes.contains(&Mode::Update) {
            self.note("mouse is already in update mode");
            return Ok(());
        }
        let from = if modes.contains(&Mode::App) {
            Mode::App
        } else if modes.contains(&Mode::Basic) {
            Mode::Basic
        } else {
            return Err(FlashError::NotFound);
        };
        let mut link = self.bus.open(from).map_err(dev)?;
        if link.sizes() != APP_SIZES {
            return Err(FlashError::NotRecognised(format!("report sizes {:?}, expected {APP_SIZES:?}", link.sizes())));
        }
        if from == Mode::App {
            match self.app_version(link.as_mut()).map_err(dev)? {
                Some(v) if v.version == SUPPORTED_VERSION => {
                    self.note(format!("firmware {} (patch level {:?})", v.text(), v.patch_level))
                }
                Some(v) => return Err(FlashError::Unsupported(v.text())),
                None => return Err(FlashError::Device("no answer to the version request".into())),
            }
        } else {
            self.note("mouse is running its backup firmware");
        }
        (self.progress)(Progress::SwitchingToUpdateMode);
        self.note("switching to update mode (02 00 10)");
        link.write(&cmd::ENTER_UPDATE).map_err(dev)?;
        drop(link);
        if self.wait_for(Mode::Update, SWITCH_TIMEOUT_MS)? {
            Ok(())
        } else {
            Err(FlashError::NoUpdateMode)
        }
    }

    fn read_flash(&mut self, link: &mut dyn Link, addr: u32) -> Result<Vec<u8>, DevError> {
        link.set_feature(&cmd::read(addr - FLASH_BASE))?;
        let d = link.get_feature()?;
        if d.len() < BLOCK {
            return Err(DevError::Io(format!("flash read returned {} bytes", d.len())));
        }
        Ok(d[..BLOCK].to_vec())
    }

    fn check_update_mode(&mut self, link: &mut dyn Link, image: &Image) -> Result<Slot, FlashError> {
        let sizes = link.sizes();
        if sizes != UPDATE_SIZES {
            return Err(FlashError::NotRecognised(format!("report sizes {sizes:?}, expected {UPDATE_SIZES:?}")));
        }
        let ready = self.query(link, &cmd::READY, REPLY_TIMEOUT_MS).map_err(dev)?;
        if ready.as_ref().and_then(|r| r.first()) != Some(&1) {
            return Err(FlashError::NotRecognised("update mode did not report ready".into()));
        }
        self.query(link, &cmd::UPDATE_VERSION, REPLY_TIMEOUT_MS).map_err(dev)?;
        let reply = self.query(link, &cmd::SLOTS, REPLY_TIMEOUT_MS).map_err(dev)?.unwrap_or_default();
        let table = proto::parse_slot_table(&reply)
            .ok_or_else(|| FlashError::NotRecognised("no slot table".into()))?;
        for s in &table.slots {
            self.note(format!(
                "  slot {}: {:#010x} size {:#x} record {:#010x} product {:#010x}{}",
                s.number,
                s.start,
                s.size,
                s.record,
                s.product,
                if s.valid { "" } else { " (not valid)" }
            ));
        }
        let slot = proto::app_slot(&table).map_err(FlashError::NotRecognised)?;
        if image.bytes.len() > slot.size as usize - BLOCK {
            return Err(FlashError::NotRecognised("image does not fit the slot".into()));
        }
        Ok(slot)
    }

    fn attempt(&mut self, link: &mut dyn Link, slot: u8, image: &Image, expected: &[u8], n: u32) -> Result<(), Attempt> {
        let stop = |e: DevError| Attempt::Stop(dev(e));
        (self.progress)(Progress::Erasing { attempt: n });
        self.note(format!("attempt {n}: erasing slot {slot}"));
        link.drain().map_err(stop)?;
        link.write(&cmd::erase(slot)).map_err(stop)?;
        self.clock.sleep_ms(ERASE_WAIT_MS);
        link.drain().map_err(stop)?;
        let record = self.read_flash(link, APP_RECORD).map_err(stop)?;
        if record[..RECORD_LEN] != [0xFF; RECORD_LEN] {
            return Err(Attempt::Retry(format!("record still {} after erase", hex(&record, RECORD_LEN))));
        }
        let total = proto::block_count(image.bytes);
        self.note(format!("writing {total} blocks"));
        for i in 0..total {
            (self.progress)(Progress::Writing { done: i, total });
            link.drain().map_err(stop)?;
            link.set_feature(&proto::block_packet(slot, i, image.bytes)).map_err(stop)?;
            match link.read(ACK_TIMEOUT_MS).map_err(stop)? {
                Some(ack) if !ack.is_empty() && ack.iter().all(|&b| b == 0xFF) => {}
                Some(ack) => return Err(Attempt::Retry(format!("block {i} refused ({})", hex(&ack, 8)))),
                None => return Err(Attempt::Retry(format!("no answer for block {i}"))),
            }
        }
        let reads = APP_SIZE as usize / BLOCK;
        self.note(format!("reading back {reads} blocks"));
        for i in 0..reads {
            (self.progress)(Progress::Checking { done: i, total: reads });
            let got = self.read_flash(link, APP_START + (i * BLOCK) as u32).map_err(stop)?;
            if got[..] != expected[i * BLOCK..(i + 1) * BLOCK] {
                return Err(Attempt::Retry(format!("block {i} reads back different")));
            }
        }
        self.note("read back matches the image");
        Ok(())
    }

    fn commit(&mut self, link: &mut dyn Link, slot: u8, image: &Image) -> Result<(), FlashError> {
        (self.progress)(Progress::Saving);
        let want = proto::expected_record(image.bytes);
        let reply = self.query(link, &cmd::finish(slot), FINISH_TIMEOUT_MS).map_err(dev)?;
        let stored = self.read_flash(link, APP_RECORD).map_err(dev)?;
        let ok = reply.as_deref().is_some_and(|r| r.len() >= RECORD_LEN && r[..RECORD_LEN] == want)
            && stored[..RECORD_LEN] == want;
        if ok {
            self.note(format!("saved, checksum record {}", hex(&want, RECORD_LEN)));
            return Ok(());
        }
        self.note(format!("checksum record {} does not match {}: erasing again", hex(&stored, 8), hex(&want, 8)));
        link.write(&cmd::erase(slot)).map_err(dev)?;
        self.clock.sleep_ms(ERASE_WAIT_MS);
        Err(FlashError::Failed("checksum record mismatch".into()))
    }

    /// Windows reports a pulled cable as a failed transfer, not as a missing device, so a transfer
    /// error is called a disconnect when the mouse is gone from the bus right after it.
    fn unplugged<T>(&mut self, r: Result<T, FlashError>) -> Result<T, FlashError> {
        let Err(FlashError::Device(d)) = &r else { return r };
        let d = d.clone();
        let end = self.clock.now_ms() + GONE_WAIT_MS;
        loop {
            if self.bus.scan().is_ok_and(|m| m.is_empty()) {
                self.note(format!("the mouse is gone after: {d}"));
                return Err(FlashError::Disconnected);
            }
            if self.clock.now_ms() >= end {
                return r;
            }
            self.clock.sleep_ms(100);
        }
    }

    /// Reads the whole app slot back in update mode, names the image in it, and restarts the mouse.
    /// Changes nothing.
    pub fn verify(&mut self) -> Result<Installed, FlashError> {
        let r = self.verify_steps();
        self.unplugged(r)
    }

    fn verify_steps(&mut self) -> Result<Installed, FlashError> {
        self.enter_update_mode()?;
        let mut link = self.bus.open(Mode::Update).map_err(dev)?;
        let found = self.read_slot(link.as_mut());
        self.note("leaving update mode (01)");
        let _ = link.write(&cmd::LEAVE);
        drop(link);
        let found = found?;
        if !self.wait_for(Mode::App, SWITCH_TIMEOUT_MS)? {
            return Err(FlashError::DidNotRestart);
        }
        Ok(found)
    }

    fn read_slot(&mut self, link: &mut dyn Link) -> Result<Installed, FlashError> {
        self.check_update_mode(link, &FIXED)?;
        let reads = APP_SIZE as usize / BLOCK;
        let mut slot = Vec::with_capacity(APP_SIZE as usize);
        for i in 0..reads {
            (self.progress)(Progress::Checking { done: i, total: reads });
            slot.extend(self.read_flash(link, APP_START + (i * BLOCK) as u32).map_err(dev)?);
        }
        let record = self.read_flash(link, APP_RECORD).map_err(dev)?;
        let crc = proto::stm32_crc(&slot);
        let mut want = [0u8; RECORD_LEN];
        want[..4].copy_from_slice(&crc.to_le_bytes());
        want[4..].copy_from_slice(&(!crc).to_le_bytes());
        let record_ok = record[..RECORD_LEN] == want;
        let image = [&STOCK, &FIXED].into_iter().find(|i| proto::expected_slot(i.bytes) == slot);
        self.note(format!(
            "slot checksum {crc:08x}, record {} ({}), image: {}",
            hex(&record, RECORD_LEN),
            if record_ok { "valid" } else { "not valid" },
            image.map_or("not one of ours", |i| i.name)
        ));
        Ok(Installed { image: image.map(|i| i.name), crc, record_ok })
    }

    pub fn install(&mut self, image: &Image) -> Result<AppVersion, FlashError> {
        let r = self.install_steps(image);
        self.unplugged(r)
    }

    fn install_steps(&mut self, image: &Image) -> Result<AppVersion, FlashError> {
        if !image.intact() {
            return Err(FlashError::DamagedDownload);
        }
        self.note(format!("installing {} ({} bytes, sha256 {})", image.name, image.bytes.len(), image.sha256));
        self.enter_update_mode()?;
        let mut link = self.bus.open(Mode::Update).map_err(dev)?;
        let slot = match self.check_update_mode(link.as_mut(), image) {
            Ok(s) => s,
            Err(e) => {
                self.note(format!("stopping before any change: {e:?}"));
                let _ = link.write(&cmd::LEAVE);
                return Err(e);
            }
        };
        let expected = proto::expected_slot(image.bytes);
        let mut last = String::new();
        let mut written = false;
        for n in 1..=ATTEMPTS {
            match self.attempt(link.as_mut(), slot.number, image, &expected, n) {
                Ok(()) => {
                    written = true;
                    break;
                }
                Err(Attempt::Stop(e)) => {
                    self.note(format!("stopped: {e:?}"));
                    return Err(e);
                }
                Err(Attempt::Retry(why)) => {
                    self.note(format!("attempt {n} failed: {why}"));
                    last = why;
                }
            }
        }
        if !written {
            return Err(FlashError::Failed(last));
        }
        self.commit(link.as_mut(), slot.number, image)?;
        (self.progress)(Progress::Restarting);
        self.note("leaving update mode (01)");
        let _ = link.write(&cmd::LEAVE);
        drop(link);
        if !self.wait_for(Mode::App, SWITCH_TIMEOUT_MS)? {
            return Err(FlashError::DidNotRestart);
        }
        self.clock.sleep_ms(500);
        let mut app = self.bus.open(Mode::App).map_err(dev)?;
        let v = self.app_version(app.as_mut()).map_err(dev)?;
        match v {
            Some(v) if v.version == SUPPORTED_VERSION && v.patch_level == image.patch_level => {
                self.note(format!("done: firmware {} patch level {:?}", v.text(), v.patch_level));
                Ok(v)
            }
            other => Err(FlashError::WrongAfterRestart(format!("mouse reports {other:?}"))),
        }
    }
}
