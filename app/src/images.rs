use sha2::{Digest, Sha256};

pub struct Image {
    pub name: &'static str,
    pub bytes: &'static [u8],
    pub sha256: &'static str,
    pub patch_level: Option<u8>,
}

pub static STOCK: Image = Image {
    name: "original firmware 2.52",
    bytes: include_bytes!("../firmware/stock-2.52.bin"),
    sha256: "d282628874d709b6148b62ae4e3bbf7bf764616f7566a3954edcb1c38be4e80d",
    patch_level: None,
};

pub static FIXED: Image = Image {
    name: "fixed firmware 2.52 (patch 1)",
    bytes: include_bytes!("../firmware/fixed-2.52-rf1.bin"),
    sha256: "c93a60b92261a22e681b302901e034d9bbdd8ea1d90772942761469ad699459e",
    patch_level: Some(1),
};

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

impl Image {
    pub fn intact(&self) -> bool {
        self.bytes.len() % 4 == 0 && sha256_hex(self.bytes) == self.sha256
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{APP_SIZE, BLOCK, expected_record, stm32_crc, expected_slot};

    #[test]
    fn embedded_images_are_the_known_builds() {
        assert!(STOCK.intact());
        assert!(FIXED.intact());
        assert_eq!(stm32_crc(&expected_slot(STOCK.bytes)), 0x66B6_0871);
        assert_eq!(STOCK.bytes.len(), 47704);
        assert!(FIXED.bytes.len() <= APP_SIZE as usize - BLOCK);
        assert_ne!(expected_record(STOCK.bytes), expected_record(FIXED.bytes));
    }

    #[test]
    fn fixed_image_differs_from_stock_only_at_the_patch_sites_and_the_appended_code() {
        let base = 0x0800_A000usize;
        let sites = [0x0800_A364usize, 0x0801_3002, 0x0801_345C, 0x0801_3460, 0x0800_F79E];
        for (i, (a, b)) in STOCK.bytes.iter().zip(FIXED.bytes).enumerate() {
            if a != b {
                let addr = base + i;
                assert!(sites.iter().any(|s| (*s..s + 4).contains(&addr)), "unexpected change at {addr:#010x}");
            }
        }
    }
}
