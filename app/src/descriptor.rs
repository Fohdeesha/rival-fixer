use crate::proto::Sizes;

/// Byte lengths of the unnumbered input, output and feature reports in the top-level collections on
/// `usage_page`. None if the descriptor is malformed or those collections use report IDs.
pub fn vendor_sizes(desc: &[u8], usage_page: u16) -> Option<Sizes> {
    let mut page: u32 = 0;
    let mut report_size: u32 = 0;
    let mut report_count: u32 = 0;
    let mut report_id: u32 = 0;
    let mut stack: Vec<(u32, u32, u32, u32)> = Vec::new();
    let mut first_usage: Option<u32> = None;
    let mut depth = 0usize;
    let mut top_page: u32 = 0;
    let mut bits = [0u32; 3];
    let mut found = false;
    let mut i = 0;
    while i < desc.len() {
        let prefix = desc[i];
        if prefix == 0xFE {
            let n = *desc.get(i + 1)? as usize;
            i += 3 + n;
            continue;
        }
        let n = match prefix & 3 {
            3 => 4,
            s => s as usize,
        };
        let data = desc.get(i + 1..i + 1 + n)?;
        let value = data.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
        let kind = (prefix >> 2) & 3;
        let tag = prefix >> 4;
        i += 1 + n;
        match (kind, tag) {
            (1, 0) => page = value,
            (1, 7) => report_size = value,
            (1, 8) => report_id = value,
            (1, 9) => report_count = value,
            (1, 10) => stack.push((page, report_size, report_count, report_id)),
            (1, 11) => (page, report_size, report_count, report_id) = stack.pop()?,
            (2, 0) => {
                if first_usage.is_none() {
                    first_usage = Some(if n == 4 { value } else { page << 16 | value });
                }
            }
            (0, 10) => {
                if depth == 0 {
                    top_page = first_usage.map_or(page, |u| u >> 16);
                }
                depth += 1;
                first_usage = None;
            }
            (0, 12) => {
                depth = depth.checked_sub(1)?;
                first_usage = None;
            }
            (0, 8) | (0, 9) | (0, 11) => {
                if depth > 0 && top_page == usage_page as u32 {
                    if report_id != 0 {
                        return None;
                    }
                    let slot = match tag {
                        8 => 0,
                        9 => 1,
                        _ => 2,
                    };
                    bits[slot] += report_size * report_count;
                    found = true;
                }
                first_usage = None;
            }
            (0, _) => first_usage = None,
            _ => {}
        }
    }
    if !found || depth != 0 {
        return None;
    }
    let bytes = |b: u32| b.div_ceil(8) as usize;
    Some(Sizes { input: bytes(bits[0]), output: bytes(bits[1]), feature: bytes(bits[2]) })
}

#[cfg(test)]
pub fn vendor_descriptor(page: u16, s: Sizes) -> Vec<u8> {
    let count = |n: usize| -> Vec<u8> {
        if n < 256 { vec![0x95, n as u8] } else { vec![0x96, n as u8, (n >> 8) as u8] }
    };
    let mut d = vec![0x06, page as u8, (page >> 8) as u8, 0x09, 0x01, 0xA1, 0x01, 0x75, 0x08, 0x15, 0x00, 0x26, 0xFF, 0x00];
    for (n, main) in [(s.input, 0x81u8), (s.output, 0x91), (s.feature, 0xB1)] {
        d.extend(count(n));
        d.extend([0x09, 0x01, main, 0x02]);
    }
    d.push(0xC0);
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{APP_SIZES, UPDATE_SIZES, USAGE_PAGE};

    #[test]
    fn reads_vendor_report_sizes() {
        for s in [UPDATE_SIZES, APP_SIZES] {
            assert_eq!(vendor_sizes(&vendor_descriptor(USAGE_PAGE, s), USAGE_PAGE), Some(s));
        }
    }

    #[test]
    fn ignores_other_collections_and_refuses_report_ids() {
        let mut mouse = vec![0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x75, 0x08, 0x95, 0x07, 0x81, 0x02, 0xC0];
        mouse.extend(vendor_descriptor(USAGE_PAGE, UPDATE_SIZES));
        assert_eq!(vendor_sizes(&mouse, USAGE_PAGE), Some(UPDATE_SIZES));
        let mut numbered = vendor_descriptor(USAGE_PAGE, UPDATE_SIZES);
        numbered.splice(7..7, [0x85, 0x02]);
        assert_eq!(vendor_sizes(&numbered, USAGE_PAGE), None);
        assert_eq!(vendor_sizes(&vendor_descriptor(0xFF00, UPDATE_SIZES), USAGE_PAGE), None);
        assert_eq!(vendor_sizes(&[0x06, 0xC0], USAGE_PAGE), None);
    }
}
