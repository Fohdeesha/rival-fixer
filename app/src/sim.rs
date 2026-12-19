//! A simulated Rival 600 for tests: the app firmware's version reply and update-mode switch, and the
//! update-mode (bootloader) behaviour read from its disassembly: boot only a slot whose stored checksum
//! record matches, erase clears the slot and its record page, 41 programs at slot start + offset and acks
//! 64 x FF (zeros when the length check fails), F0 reads flash, 42 computes the checksum and programs the
//! record, 01 clears the update flag and restarts.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use crate::device::{Bus, Clock, DevError, Link, Mode};
use crate::images::{FIXED, STOCK};
use crate::proto::{
    self, APP_PRODUCT, APP_RECORD, APP_SIZE, APP_SIZES, APP_START, FLASH_BASE, PAGE_SIZE, Sizes, UPDATE_SIZES,
};

pub const BASIC_START: u32 = 0x0800_3800;
pub const BASIC_SIZE: u32 = 0x6000;
pub const BASIC_RECORD: u32 = 0x0800_9800;
const FLASH_LEN: usize = 0x4_0000;
const RESTART_MS: u64 = 1500;

pub struct SimClock(Cell<u64>);

impl SimClock {
    pub fn new() -> SimClock {
        SimClock(Cell::new(0))
    }
}

impl Clock for SimClock {
    fn sleep_ms(&self, ms: u64) {
        self.0.set(self.0.get() + ms);
    }

    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Running {
    App(Option<u8>),
    Basic,
    Update,
    Dead,
    Off,
}

#[derive(Default, Clone)]
pub struct Faults {
    pub corrupt_block: Option<(usize, u32)>,
    pub zero_ack_block: Option<(usize, u32)>,
    pub drop_ack_block: Option<(usize, u32)>,
    pub unplug_at_block: Option<usize>,
    pub unplug_shows_as_io_error: bool,
    pub transfer_error_at_block: Option<usize>,
    pub ignore_enter: bool,
    pub basic_ignores_enter: bool,
    pub erase_skips_record: bool,
    pub finish_writes_bad_record: bool,
    pub slot_table: Option<Vec<u8>>,
    pub update_sizes: Option<Sizes>,
    pub app_sizes: Option<Sizes>,
    pub app_version: Option<u16>,
}

pub struct St {
    pub flash: Vec<u8>,
    pub bkp: u16,
    pub running: Running,
    pub restart_at: Option<u64>,
    pub buttons_held: bool,
    pub queue: VecDeque<Vec<u8>>,
    pub feature: Vec<u8>,
    pub sent: Vec<u8>,
    pub program_errors: usize,
    pub blocks_written: usize,
    pub erases: u32,
    pub faults: Faults,
}

#[derive(Clone)]
pub struct Sim {
    pub st: Rc<RefCell<St>>,
    clock: Rc<SimClock>,
}

fn crc_record(flash: &[u8], start: u32, size: u32) -> [u8; 8] {
    let s = (start - FLASH_BASE) as usize;
    let crc = proto::stm32_crc(&flash[s..s + size as usize]);
    let mut r = [0u8; 8];
    r[..4].copy_from_slice(&crc.to_le_bytes());
    r[4..].copy_from_slice(&(!crc).to_le_bytes());
    r
}

pub fn slot_table_bytes() -> Vec<u8> {
    let mut d = PAGE_SIZE.to_le_bytes().to_vec();
    for (start, size, record, product) in
        [(BASIC_START, BASIC_SIZE, BASIC_RECORD, 0x1038_1725u32), (APP_START, APP_SIZE, APP_RECORD, APP_PRODUCT)]
    {
        for w in [start, size, record, product, !product] {
            d.extend_from_slice(&w.to_le_bytes());
        }
    }
    d.resize(64, 0);
    d
}

impl Sim {
    pub fn new(clock: Rc<SimClock>, app: &[u8]) -> Sim {
        let mut flash = vec![0xFFu8; FLASH_LEN];
        let b = (BASIC_START - FLASH_BASE) as usize;
        flash[b..b + 256].iter_mut().enumerate().for_each(|(i, v)| *v = i as u8);
        let rec = crc_record(&flash, BASIC_START, BASIC_SIZE);
        let r = (BASIC_RECORD - FLASH_BASE) as usize;
        flash[r..r + 8].copy_from_slice(&rec);
        let st = St {
            flash,
            bkp: 0,
            running: Running::Off,
            restart_at: None,
            buttons_held: false,
            queue: VecDeque::new(),
            feature: Vec::new(),
            sent: Vec::new(),
            program_errors: 0,
            blocks_written: 0,
            erases: 0,
            faults: Faults::default(),
        };
        let sim = Sim { st: Rc::new(RefCell::new(st)), clock };
        {
            let mut s = sim.st.borrow_mut();
            s.load_app(app);
            s.boot();
        }
        sim
    }

    pub fn running(&self) -> Running {
        self.tick();
        self.st.borrow().running
    }

    pub fn replug(&self, buttons_held: bool) {
        let mut s = self.st.borrow_mut();
        s.bkp = 0;
        s.buttons_held = buttons_held;
        s.restart_at = None;
        s.boot();
        s.buttons_held = false;
    }

    pub fn slot(&self) -> Vec<u8> {
        let s = self.st.borrow();
        let a = (APP_START - FLASH_BASE) as usize;
        s.flash[a..a + APP_SIZE as usize].to_vec()
    }

    pub fn record(&self) -> [u8; 8] {
        let s = self.st.borrow();
        let r = (APP_RECORD - FLASH_BASE) as usize;
        s.flash[r..r + 8].try_into().unwrap()
    }

    fn tick(&self) {
        let mut s = self.st.borrow_mut();
        if let Some(at) = s.restart_at {
            if self.clock.now_ms() >= at {
                s.restart_at = None;
                s.boot();
            }
        }
    }
}

impl St {
    fn load_app(&mut self, app: &[u8]) {
        let a = (APP_START - FLASH_BASE) as usize;
        let slot = proto::expected_slot(app);
        self.flash[a..a + slot.len()].copy_from_slice(&slot);
        let rec = crc_record(&self.flash, APP_START, APP_SIZE);
        let r = (APP_RECORD - FLASH_BASE) as usize;
        self.flash[r..r + 8].copy_from_slice(&rec);
    }

    fn record_ok(&self, start: u32, size: u32, record: u32) -> bool {
        let r = (record - FLASH_BASE) as usize;
        self.flash[r..r + 8] == crc_record(&self.flash, start, size)
    }

    fn boot(&mut self) {
        self.queue.clear();
        self.running = if self.bkp == 1 || self.buttons_held {
            Running::Update
        } else if self.record_ok(APP_START, APP_SIZE, APP_RECORD) {
            let a = (APP_START - FLASH_BASE) as usize;
            let slot = &self.flash[a..a + APP_SIZE as usize];
            if slot == proto::expected_slot(STOCK.bytes) {
                Running::App(None)
            } else if slot == proto::expected_slot(FIXED.bytes) {
                Running::App(FIXED.patch_level)
            } else {
                Running::Dead
            }
        } else if self.record_ok(BASIC_START, BASIC_SIZE, BASIC_RECORD) {
            Running::Basic
        } else {
            Running::Update
        };
        if self.running == Running::Update {
            self.bkp = 1;
        }
    }

    fn restart(&mut self, now: u64) {
        self.running = Running::Off;
        self.queue.clear();
        self.restart_at = Some(now + RESTART_MS);
    }

    fn unplug(&mut self) {
        self.running = Running::Off;
        self.restart_at = None;
        self.queue.clear();
        self.bkp = 0;
    }

    fn program(&mut self, addr: u32, data: &[u8]) {
        let a = (addr - FLASH_BASE) as usize;
        for (k, pair) in data.chunks(2).enumerate() {
            for (j, &v) in pair.iter().enumerate() {
                let cell = &mut self.flash[a + 2 * k + j];
                if *cell == 0xFF {
                    *cell = v;
                } else if *cell != v {
                    self.program_errors += 1;
                }
            }
        }
    }

    fn erase(&mut self, start: u32, len: u32) {
        let a = (start - FLASH_BASE) as usize;
        self.flash[a..a + len as usize].fill(0xFF);
    }

    fn reply(&mut self, mut d: Vec<u8>, len: usize) {
        d.resize(len, 0);
        self.queue.push_back(d);
    }

    fn take(fault: &mut Option<(usize, u32)>, i: usize) -> bool {
        match fault {
            Some((b, n)) if *b == i && *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        }
    }

    fn app_output(&mut self, d: &[u8], now: u64) {
        match d {
            [0x10, 0x00, 0x00, ..] if self.running != Running::Basic => {
                let v = self.faults.app_version.unwrap_or(proto::SUPPORTED_VERSION).to_le_bytes();
                let mut r = vec![v[0], v[1]];
                if let Running::App(Some(level)) = self.running {
                    r.extend_from_slice(b"RF");
                    r.push(level);
                }
                self.reply(r, APP_SIZES.input);
            }
            [0x02, 0x00, 0x10, ..] => {
                let ignore = match self.running {
                    Running::Basic => self.faults.basic_ignores_enter,
                    _ => self.faults.ignore_enter,
                };
                if !ignore {
                    self.bkp = 1;
                    self.restart(now);
                }
            }
            _ => {}
        }
    }

    fn update_output(&mut self, d: &[u8], now: u64) {
        let slot_ok = |s: u8| s == 2;
        match d {
            [0x22, ..] => self.reply(vec![self.bkp as u8], 64),
            [0x10, ..] => self.reply(vec![0x01, 0x00], 64),
            [0x51, ..] => {
                let t = self.faults.slot_table.clone().unwrap_or_else(slot_table_bytes);
                self.reply(t, 64);
            }
            [0x40, _, s, ..] if slot_ok(*s) => {
                self.erases += 1;
                if !self.faults.erase_skips_record {
                    self.erase(APP_RECORD, PAGE_SIZE);
                }
                self.erase(APP_START, APP_SIZE);
            }
            [0x42, _, s, ..] if slot_ok(*s) => {
                let mut rec = crc_record(&self.flash, APP_START, APP_SIZE);
                if self.faults.finish_writes_bad_record {
                    rec[0] ^= 1;
                }
                self.program(APP_RECORD, &rec);
                self.reply(rec.to_vec(), 64);
            }
            [0x01, ..] => {
                self.bkp = 0;
                self.restart(now);
            }
            [0x02, _, arg, ..] => {
                self.bkp = (*arg == 0x10) as u16;
                self.restart(now);
            }
            [0x50, ..] => panic!("the slot table write command must never be sent"),
            _ => {}
        }
    }

    fn update_feature(&mut self, d: &[u8]) {
        match d.first() {
            Some(0x41) if d.len() >= 12 => {
                let off = u32::from_le_bytes(d[4..8].try_into().unwrap());
                let size = u32::from_le_bytes(d[8..12].try_into().unwrap()) as usize;
                let i = off as usize / proto::BLOCK;
                self.blocks_written += 1;
                if self.faults.unplug_at_block == Some(i) {
                    self.unplug();
                    return;
                }
                if size + 12 > d.len() || St::take(&mut self.faults.zero_ack_block, i) {
                    self.reply(vec![], 64);
                    return;
                }
                let mut data = d[12..12 + size].to_vec();
                if St::take(&mut self.faults.corrupt_block, i) {
                    data[7] ^= 0x5A;
                }
                self.program(APP_START + off, &data);
                if !St::take(&mut self.faults.drop_ack_block, i) {
                    self.reply(vec![0xFF; 64], 64);
                }
            }
            Some(0xF0) if d.len() >= 8 => self.read_into_feature(d, UPDATE_SIZES.feature),
            _ => {}
        }
    }

    fn read_into_feature(&mut self, d: &[u8], len: usize) {
        let off = u32::from_le_bytes(d[4..8].try_into().unwrap()) as usize;
        self.feature = self.flash[off..off + len].to_vec();
    }
}

impl Bus for Sim {
    fn scan(&mut self) -> Result<Vec<Mode>, DevError> {
        self.tick();
        Ok(match self.st.borrow().running {
            Running::App(_) => vec![Mode::App],
            Running::Basic => vec![Mode::Basic],
            Running::Update => vec![Mode::Update],
            Running::Dead | Running::Off => vec![],
        })
    }

    fn open(&mut self, mode: Mode) -> Result<Box<dyn Link>, DevError> {
        if !self.scan()?.contains(&mode) {
            return Err(DevError::Gone);
        }
        let sizes = match mode {
            Mode::Update => self.st.borrow().faults.update_sizes.unwrap_or(UPDATE_SIZES),
            _ => self.st.borrow().faults.app_sizes.unwrap_or(APP_SIZES),
        };
        Ok(Box::new(SimLink { sim: self.clone(), mode, sizes }))
    }
}

struct SimLink {
    sim: Sim,
    mode: Mode,
    sizes: Sizes,
}

impl SimLink {
    fn alive(&self) -> Result<std::cell::RefMut<'_, St>, DevError> {
        self.sim.tick();
        let s = self.sim.st.borrow_mut();
        let ok = matches!(
            (self.mode, s.running),
            (Mode::App, Running::App(_)) | (Mode::Basic, Running::Basic) | (Mode::Update, Running::Update)
        );
        match (ok, s.faults.unplug_shows_as_io_error) {
            (true, _) => Ok(s),
            (false, true) => Err(DevError::Io("A device attached to the system is not functioning.".into())),
            (false, false) => Err(DevError::Gone),
        }
    }
}

impl Link for SimLink {
    fn sizes(&self) -> Sizes {
        self.sizes
    }

    fn write(&mut self, data: &[u8]) -> Result<(), DevError> {
        if data.len() > self.sizes.output {
            return Err(DevError::Io("too long".into()));
        }
        let now = self.sim.clock.now_ms();
        let mut s = self.alive()?;
        s.sent.push(data[0]);
        match self.mode {
            Mode::Update => s.update_output(data, now),
            _ => s.app_output(data, now),
        }
        Ok(())
    }

    fn read(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, DevError> {
        let r = self.alive()?.queue.pop_front();
        if r.is_none() {
            self.sim.clock.sleep_ms(timeout_ms as u64);
        }
        Ok(r)
    }

    fn set_feature(&mut self, data: &[u8]) -> Result<(), DevError> {
        if data.len() > self.sizes.feature {
            return Err(DevError::Io("too long".into()));
        }
        let mut s = self.alive()?;
        if self.mode == Mode::Update && data[0] == 0x41 && data.len() >= 8 {
            let i = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize / proto::BLOCK;
            if s.faults.transfer_error_at_block == Some(i) {
                s.faults.transfer_error_at_block = None;
                return Err(DevError::Io("transfer failed".into()));
            }
        }
        s.sent.push(data[0]);
        match self.mode {
            Mode::Update => s.update_feature(data),
            _ => {
                if data.first() == Some(&0xF0) && data.len() >= 8 {
                    s.read_into_feature(data, APP_SIZES.feature);
                }
            }
        }
        Ok(())
    }

    fn get_feature(&mut self) -> Result<Vec<u8>, DevError> {
        let mut s = self.alive()?;
        let mut f = std::mem::take(&mut s.feature);
        f.resize(self.sizes.feature, 0);
        Ok(f)
    }

    fn drain(&mut self) -> Result<(), DevError> {
        self.alive()?.queue.clear();
        Ok(())
    }
}
