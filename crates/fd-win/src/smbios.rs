//! What the mainboard's firmware says about the PC: memory sticks, board, BIOS.

use windows_sys::Win32::System::SystemInformation::GetSystemFirmwareTable;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stick {
    pub mb: u32,
    pub kind: String,
    /// Speed in use, in MT/s.
    pub mhz: u32,
    /// Speed it was sold for.
    pub rated: u32,
    pub part: String,
    /// "A", "B" and so on, if the board says so.
    pub channel: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Firmware {
    pub board: String,
    pub bios: String,
    pub bios_date: String,
    pub laptop: bool,
    pub sticks: Vec<Stick>,
}

pub fn read() -> Firmware {
    const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
    // SAFETY: asks for the size, then fills a buffer of that size.
    let buf = unsafe {
        let n = GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0);
        let mut b = vec![0u8; n as usize];
        let n = GetSystemFirmwareTable(RSMB, 0, b.as_mut_ptr(), b.len() as u32);
        b.truncate(n as usize);
        b
    };
    // An eight-byte header comes before the table.
    parse(buf.get(8..).unwrap_or(&[]))
}

/// Speeds memory is sold with, to recognise them in a part number.
const SPEEDS: [u32; 37] = [
    2133, 2400, 2666, 2800, 2933, 3000, 3200, 3333, 3466, 3600, 3733, 3800, 4000, 4133, 4266, 4400, 4600, 4800, 5000, 5200, 5400, 5600, 6000, 6200,
    6400, 6600, 6800, 7000, 7200, 7400, 7600, 7800, 8000, 8200, 8400, 8600, 8800,
];

/// The speed in a part number such as `F5-6400J3239G32G` or `KF560C36-16`.
fn speed_in_part(part: &str) -> u32 {
    let p = part.to_ascii_uppercase();
    // Kingston writes generation and speed as three digits.
    if let Some(d) = p.strip_prefix("KF").and_then(|r| r.get(..3))
        && let Ok(n) = d.parse::<u32>()
    {
        return SPEEDS.iter().copied().find(|s| s / 100 == n % 100).unwrap_or(0);
    }
    let b = p.as_bytes();
    let mut best = 0;
    for i in 0..b.len().saturating_sub(3) {
        if let Ok(n) = p.get(i..i + 4).unwrap_or("").parse::<u32>()
            && SPEEDS.contains(&n)
        {
            best = best.max(n);
        }
    }
    best
}

fn channel_of(locator: &str, bank: &str) -> String {
    let t = format!("{bank} {locator}").to_ascii_uppercase();
    for key in ["CHANNEL ", "CHANNEL", "DIMM_", "DIMM "] {
        if let Some(i) = t.find(key)
            && let Some(c) = t[i + key.len()..].chars().next().filter(|c| c.is_ascii_uppercase())
        {
            return c.to_string();
        }
    }
    String::new()
}

fn parse(mut d: &[u8]) -> Firmware {
    let mut f = Firmware::default();
    let mut maker = String::new();
    while d.len() >= 4 {
        let (kind, len) = (d[0], d[1] as usize);
        if len < 4 || len > d.len() {
            break;
        }
        let (body, rest) = d.split_at(len);
        // Strings follow, each ending in a zero, the list ending in one more.
        let mut strings = Vec::new();
        let mut at = 0;
        while at < rest.len() && rest[at] != 0 {
            let end = rest[at..].iter().position(|c| *c == 0).map_or(rest.len(), |e| at + e);
            strings.push(String::from_utf8_lossy(&rest[at..end]).trim().to_string());
            at = end + 1;
        }
        let next = if strings.is_empty() { 2 } else { at + 1 };
        let text = |off: usize| body.get(off).and_then(|i| strings.get((*i as usize).wrapping_sub(1))).cloned().unwrap_or_default();
        let word = |off: usize| body.get(off..off + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32);
        match kind {
            0 => (f.bios, f.bios_date) = (text(5), text(8)),
            1 => maker = format!("{} {}", text(4), text(5)),
            2 if f.board.is_empty() => f.board = format!("{} {}", text(4), text(5)).trim().to_string(),
            3 => f.laptop |= body.get(5).is_some_and(|c| matches!(c & 0x7f, 8 | 9 | 10 | 14 | 30 | 31 | 32)),
            17 => {
                let size = match word(12) {
                    0 | 0xffff => 0,
                    0x7fff => word(28) | word(30) << 16,
                    s if s & 0x8000 != 0 => (s & 0x7fff) / 1024,
                    s => s,
                };
                if size > 0 {
                    let part = text(26);
                    let kind = match body.get(18).copied().unwrap_or(0) {
                        0x18 => "DDR3",
                        0x1a => "DDR4",
                        0x1e => "LPDDR4",
                        0x22 => "DDR5",
                        0x23 => "LPDDR5",
                        _ => "",
                    };
                    let known = |s: u32| if s == 0xffff { 0 } else { s };
                    let (max, now) = (known(word(21)), known(word(32)));
                    f.sticks.push(Stick {
                        mb: size,
                        kind: kind.into(),
                        mhz: if now > 0 { now } else { max },
                        rated: max.max(speed_in_part(&part)),
                        part,
                        channel: channel_of(&text(16), &text(17)),
                    });
                }
            }
            127 => break,
            _ => {}
        }
        d = rest.get(next..).unwrap_or(&[]);
    }
    // Laptops are known by their model, not by the board inside.
    if f.laptop && maker.trim().len() > 3 {
        f.board = maker.trim().to_string();
    }
    f
}

impl Firmware {
    /// How many memory channels are in use; 0 if the board does not say.
    pub fn channels(&self) -> u32 {
        if self.sticks.len() == 1 {
            return 1;
        }
        let mut c: Vec<&str> = self.sticks.iter().map(|s| s.channel.as_str()).collect();
        if c.iter().any(|c| c.is_empty()) {
            return 0;
        }
        c.sort_unstable();
        c.dedup();
        c.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(kind: u8, body: &[u8], strings: &[&str]) -> Vec<u8> {
        let mut v = vec![kind, body.len() as u8 + 4, 0, 0];
        v.extend(body);
        for s in strings {
            v.extend(s.bytes());
            v.push(0);
        }
        v.push(0);
        if strings.is_empty() {
            v.push(0);
        }
        v
    }

    fn stick(channel: &str, now: u16) -> Vec<u8> {
        let mut b = vec![0u8; 36];
        b[12 - 4..14 - 4].copy_from_slice(&0x7fffu16.to_le_bytes());
        b[16 - 4] = 1;
        b[17 - 4] = 2;
        b[18 - 4] = 0x22;
        b[21 - 4..23 - 4].copy_from_slice(&4800u16.to_le_bytes());
        b[26 - 4] = 3;
        b[28 - 4..32 - 4].copy_from_slice(&32768u32.to_le_bytes());
        b[32 - 4..34 - 4].copy_from_slice(&now.to_le_bytes());
        part(17, &b, &["DIMM 1", channel, "F5-6400J3239G32G"])
    }

    #[test]
    fn reads_a_table() {
        let mut t = part(0, &[0, 1, 0, 0, 2], &["7D75v1.A0", "11/20/2026"]);
        t.extend(part(2, &[1, 2, 0], &["Micro-Star", "X870E"]));
        t.extend(stick("P0 CHANNEL A", 4800));
        t.extend(stick("P0 CHANNEL B", 4800));
        t.extend(part(127, &[], &[]));
        let f = parse(&t);
        assert_eq!((f.board.as_str(), f.bios.as_str(), f.bios_date.as_str()), ("Micro-Star X870E", "7D75v1.A0", "11/20/2026"));
        assert_eq!(f.sticks.len(), 2);
        assert_eq!((f.sticks[0].mb, f.sticks[0].mhz, f.sticks[0].rated, f.sticks[0].kind.as_str()), (32768, 4800, 6400, "DDR5"));
        assert_eq!(f.channels(), 2);
        // A broken table must not hang or crash.
        parse(&t[..t.len() / 2]);
        parse(&[17, 200, 0, 0]);
    }

    #[test]
    fn part_numbers() {
        assert_eq!(speed_in_part("F5-6400J3239G32G"), 6400);
        assert_eq!(speed_in_part("KF560C36-16"), 6000);
        assert_eq!(speed_in_part("KF432C16BB/16"), 3200);
        assert_eq!(speed_in_part("CMK32GX5M2B5600C36"), 5600);
        assert_eq!(speed_in_part("M425R1GB4BB0-CQK0D"), 0);
        assert_eq!(channel_of("DIMM_A2", ""), "A");
        assert_eq!(channel_of("Controller1-ChannelB-DIMM0", "BANK 2"), "B");
        assert_eq!(channel_of("DIMM 1", "P0 CHANNEL A"), "A");
        assert_eq!(channel_of("DIMM 1", "BANK 0"), "");
    }
}
