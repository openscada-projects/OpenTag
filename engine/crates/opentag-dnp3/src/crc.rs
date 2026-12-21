//! CRC-16/DNP: polynomial 0x3D65 (reflected 0xA6BC), initial value 0, final XOR 0xFFFF, sent low byte first.

const REFLECTED_POLY: u16 = 0xA6BC;

const fn table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u16;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ REFLECTED_POLY } else { c >> 1 };
            bit += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static TABLE: [u16; 256] = table();

pub fn crc16(data: &[u8]) -> u16 {
    !data.iter().fold(0u16, |crc, &b| (crc >> 8) ^ TABLE[usize::from((crc as u8) ^ b)])
}
