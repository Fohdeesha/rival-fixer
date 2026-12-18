pub const VID: u16 = 0x1038;
pub const APP_PID: u16 = 0x1724;
pub const BASIC_PID: u16 = 0x1725;
pub const UPDATE_PID: u16 = 0xB007;
pub const USAGE_PAGE: u16 = 0xFFC0;

pub const FLASH_BASE: u32 = 0x0800_0000;
pub const PAGE_SIZE: u32 = 0x800;
pub const APP_PRODUCT: u32 = 0x1038_1724;
pub const APP_START: u32 = 0x0800_A000;
pub const APP_SIZE: u32 = 0x1_5800;
pub const APP_RECORD: u32 = 0x0801_F800;
pub const SUPPORTED_VERSION: u16 = 0x0234;
pub const MARKER: [u8; 2] = *b"RF";
pub const BLOCK: usize = 512;
pub const RECORD_LEN: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sizes {
    pub input: usize,
    pub output: usize,
    pub feature: usize,
}

pub const APP_SIZES: Sizes = Sizes { input: 32, output: 32, feature: 578 };
pub const UPDATE_SIZES: Sizes = Sizes { input: 64, output: 64, feature: 524 };

pub mod cmd {
    pub const APP_VERSION: [u8; 3] = [0x10, 0x00, 0x00];
    pub const ENTER_UPDATE: [u8; 3] = [0x02, 0x00, 0x10];
    pub const READY: [u8; 1] = [0x22];
    pub const UPDATE_VERSION: [u8; 1] = [0x10];
    pub const SLOTS: [u8; 1] = [0x51];
    pub const LEAVE: [u8; 1] = [0x01];

    pub fn erase(slot: u8) -> [u8; 3] {
        [0x40, 0x00, slot]
    }

    pub fn finish(slot: u8) -> [u8; 3] {
        [0x42, 0x00, slot]
    }

    pub fn read(offset: u32) -> [u8; 8] {
        let o = offset.to_le_bytes();
        [0xF0, 0x00, 0x00, 0x00, o[0], o[1], o[2], o[3]]
    }

    pub fn write_block(slot: u8, offset: u32, chunk: &[u8]) -> Vec<u8> {
        assert_eq!(chunk.len(), super::BLOCK);
        let mut p = Vec::with_capacity(12 + chunk.len());
        p.extend_from_slice(&[0x41, 0x00, slot, 0x00]);
        p.extend_from_slice(&offset.to_le_bytes());
        p.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        p.extend_from_slice(chunk);
        p
    }
}

pub fn stm32_crc(data: &[u8]) -> u32 {
    assert!(data.len() % 4 == 0);
    let mut crc = 0xFFFF_FFFFu32;
    for w in data.chunks_exact(4) {
        crc ^= u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        for _ in 0..32 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04C1_1DB7 } else { crc << 1 };
        }
    }
    crc
}

pub fn block_count(image: &[u8]) -> usize {
    image.len().div_ceil(BLOCK)
}

pub fn block_packet(slot: u8, index: usize, image: &[u8]) -> Vec<u8> {
    let start = index * BLOCK;
    let end = (start + BLOCK).min(image.len());
    let mut chunk = image[start..end].to_vec();
    chunk.resize(BLOCK, 0);
    cmd::write_block(slot, start as u32, &chunk)
}

pub fn expected_slot(image: &[u8]) -> Vec<u8> {
    let mut s = image.to_vec();
    s.resize(block_count(image) * BLOCK, 0);
    s.resize(APP_SIZE as usize, 0xFF);
    s
}

pub fn expected_record(image: &[u8]) -> [u8; RECORD_LEN] {
    let crc = stm32_crc(&expected_slot(image));
    let mut r = [0u8; RECORD_LEN];
    r[..4].copy_from_slice(&crc.to_le_bytes());
    r[4..].copy_from_slice(&(!crc).to_le_bytes());
    r
}

fn u32_at(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub number: u8,
    pub start: u32,
    pub size: u32,
    pub record: u32,
    pub product: u32,
    pub valid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotTable {
    pub page_size: u32,
    pub slots: Vec<Slot>,
}

pub fn parse_slot_table(d: &[u8]) -> Option<SlotTable> {
    if d.len() < 64 {
        return None;
    }
    let slots = (0..3)
        .map(|i| {
            let b = 4 + 20 * i;
            let product = u32_at(d, b + 12);
            Slot {
                number: i as u8 + 1,
                start: u32_at(d, b),
                size: u32_at(d, b + 4),
                record: u32_at(d, b + 8),
                product,
                valid: product == !u32_at(d, b + 16),
            }
        })
        .collect();
    Some(SlotTable { page_size: u32_at(d, 0), slots })
}

pub fn app_slot(t: &SlotTable) -> Result<Slot, String> {
    if t.page_size != PAGE_SIZE {
        return Err(format!("page size {:#x}, expected {:#x}", t.page_size, PAGE_SIZE));
    }
    let hits: Vec<&Slot> = t.slots.iter().filter(|s| s.valid && s.product == APP_PRODUCT).collect();
    let [s] = hits.as_slice() else {
        return Err(format!("{} slots for product {:#010x}, expected 1", hits.len(), APP_PRODUCT));
    };
    if (s.start, s.size, s.record) != (APP_START, APP_SIZE, APP_RECORD) {
        return Err(format!(
            "slot {} is {:#010x}+{:#x} (record {:#010x}), expected {:#010x}+{:#x} (record {:#010x})",
            s.number, s.start, s.size, s.record, APP_START, APP_SIZE, APP_RECORD
        ));
    }
    Ok(**s)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppVersion {
    pub version: u16,
    pub patch_level: Option<u8>,
}

impl AppVersion {
    pub fn parse(d: &[u8]) -> Option<AppVersion> {
        if d.len() < 5 {
            return None;
        }
        let version = u16::from_le_bytes([d[0], d[1]]);
        let patch_level = (d[2..4] == MARKER).then_some(d[4]);
        Some(AppVersion { version, patch_level })
    }

    pub fn text(&self) -> String {
        format!("{}.{:02}", self.version >> 8, self.version & 0xFF)
    }
}
