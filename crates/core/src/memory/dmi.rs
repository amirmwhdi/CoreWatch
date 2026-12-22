//! The memory modules in the machine, from the firmware's SMBIOS tables
//! (types 16 and 17).
//!
//! The raw tables are readable by root only, so they are read from where
//! they can be:
//! 1. udev's database (`/run/udev/data/+dmi:id`), which systemd fills from
//!    the tables at boot (`MEMORY_DEVICE_<n>_…`) and anyone may read;
//! 2. the tables themselves (`/sys/firmware/dmi/tables/DMI`) when running
//!    as root;
//! 3. the system service, which reads the tables and sends the modules
//!    (never serial numbers).
//!
//! Virtual machines and many ARM boards have no such tables: then nothing
//! is shown.

use crate::SysRoot;

/// One installed memory module (or soldered memory).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryModule {
    /// Where it sits, e.g. "DIMM A1" or "ChannelA-DIMM0".
    pub locator: String,
    /// Bank, e.g. "BANK 0"; often empty.
    pub bank: String,
    pub size: u64,
    /// e.g. "DDR5", "LPDDR4".
    pub kind: Option<String>,
    /// e.g. "DIMM", "SODIMM", "Row of chips" (soldered).
    pub form: Option<String>,
    /// The module's rated speed, MT/s.
    pub speed: Option<u32>,
    /// The speed it runs at, MT/s.
    pub configured_speed: Option<u32>,
    pub manufacturer: Option<String>,
    pub part: Option<String>,
    pub rank: Option<u8>,
}

/// The memory the firmware describes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryHardware {
    /// Module places, filled or not.
    pub slots: Option<u32>,
    /// The most memory the board takes, in bytes.
    pub max_capacity: Option<u64>,
    pub modules: Vec<MemoryModule>,
}

impl MemoryHardware {
    /// All installed memory, in bytes.
    pub fn installed(&self) -> u64 {
        self.modules
            .iter()
            .fold(0, |sum: u64, m| sum.saturating_add(m.size))
    }

    /// Soldered to the board (no slots to fill).
    pub fn soldered(&self) -> bool {
        !self.modules.is_empty()
            && self.modules.iter().all(|m| {
                m.form
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("Row of chips"))
            })
    }

    /// The kind, as all modules share it ("DDR5"), and the speed they run
    /// at; `None` for a field the modules disagree on or do not report.
    pub fn kind(&self) -> Option<&str> {
        common(self.modules.iter().map(|m| m.kind.as_deref()))
    }

    pub fn speed(&self) -> Option<u32> {
        common(self.modules.iter().map(|m| m.configured_speed.or(m.speed)))
    }

    /// One line per module for the service's answer: tab-separated fields
    /// (none of which may hold a tab or line break).
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "A\t{}\t{}",
            opt(self.slots),
            opt(self.max_capacity)
        )];
        for m in &self.modules {
            let fields = [
                clean(&m.locator),
                clean(&m.bank),
                m.size.to_string(),
                clean(m.kind.as_deref().unwrap_or("")),
                clean(m.form.as_deref().unwrap_or("")),
                opt(m.speed),
                opt(m.configured_speed),
                clean(m.manufacturer.as_deref().unwrap_or("")),
                clean(m.part.as_deref().unwrap_or("")),
                opt(m.rank),
            ];
            lines.push(format!("D\t{}", fields.join("\t")));
        }
        lines
    }

    /// Read back what [`MemoryHardware::lines`] wrote.
    pub fn from_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut hw = Self::default();
        let mut any = false;
        for line in lines {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["A", slots, max] => {
                    any = true;
                    hw.slots = slots.parse().ok();
                    hw.max_capacity = max.parse().ok();
                }
                ["D", locator, bank, size, kind, form, speed, conf, maker, part, rank] => {
                    any = true;
                    let Ok(size) = size.parse() else { continue };
                    hw.modules.push(MemoryModule {
                        locator: (*locator).to_owned(),
                        bank: (*bank).to_owned(),
                        size,
                        kind: some(kind),
                        form: some(form),
                        speed: speed.parse().ok(),
                        configured_speed: conf.parse().ok(),
                        manufacturer: some(maker),
                        part: some(part),
                        rank: rank.parse().ok(),
                    });
                }
                _ => {}
            }
        }
        any.then_some(hw)
    }
}

fn common<T: PartialEq + Copy>(mut values: impl Iterator<Item = Option<T>>) -> Option<T> {
    let first = values.next()??;
    values.all(|v| v == Some(first)).then_some(first)
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn some(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

/// The modules from where they can be read without the service: udev's
/// database, then the tables (root only).
pub fn read(root: &SysRoot) -> Option<MemoryHardware> {
    if let Ok(text) = std::fs::read_to_string(root.run_path("udev/data/+dmi:id")) {
        if let Some(hw) = parse_udev(&text) {
            return Some(hw);
        }
    }
    read_tables(root)
}

/// The tables themselves; `None` when they cannot be read (not root).
pub fn read_tables(root: &SysRoot) -> Option<MemoryHardware> {
    let table = std::fs::read(root.sys_path("firmware/dmi/tables/DMI")).ok()?;
    parse_smbios(&table)
}

/// systemd's `dmi_memory_id` properties in a udev database file
/// (`E:MEMORY_DEVICE_0_SIZE=17179869184`, …).
pub fn parse_udev(text: &str) -> Option<MemoryHardware> {
    let props: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|l| l.strip_prefix("E:")?.split_once('='))
        .collect();
    let get = |key: &str| props.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    let mut hw = MemoryHardware {
        slots: get("MEMORY_ARRAY_NUM_DEVICES").and_then(|v| v.parse().ok()),
        max_capacity: get("MEMORY_ARRAY_MAX_CAPACITY").and_then(|v| v.parse().ok()),
        modules: Vec::new(),
    };
    let mut any = hw.slots.is_some();
    let mut described: u32 = 0;
    for n in 0.. {
        let field = |name: &str| get(&format!("MEMORY_DEVICE_{n}_{name}"));
        let Some(present) = field("PRESENT").or_else(|| field("SIZE").map(|_| "1")) else {
            // Numbers are dense; the first missing one ends the list.
            if field("LOCATOR").is_none() {
                break;
            }
            continue;
        };
        any = true;
        described = described.saturating_add(1);
        let size = field("SIZE").and_then(|v| v.parse().ok()).unwrap_or(0);
        if present == "0"
            || size == 0
            || field("MEMORY_TECHNOLOGY") == Some("Intel Optane DC persistent memory")
        {
            continue;
        }
        let text = |name: &str| field(name).map(clean).filter(|s| known(s));
        hw.modules.push(MemoryModule {
            locator: text("LOCATOR").unwrap_or_default(),
            bank: text("BANK_LOCATOR").unwrap_or_default(),
            size,
            kind: text("TYPE"),
            form: text("FORM_FACTOR"),
            speed: field("SPEED_MTS")
                .and_then(|v| v.parse().ok())
                .filter(|&s| s > 0),
            configured_speed: field("CONFIGURED_SPEED_MTS")
                .and_then(|v| v.parse().ok())
                .filter(|&s| s > 0),
            manufacturer: text("MANUFACTURER"),
            part: text("PART_NUMBER"),
            rank: field("RANK").and_then(|v| v.parse().ok()),
        });
    }
    // Servers have several arrays, and udev keeps the count and capacity of
    // only one: the places described tell the slots, and nothing the
    // capacity.
    if hw.slots.is_some_and(|slots| described > slots) {
        hw.slots = Some(described);
        hw.max_capacity = None;
    }
    any.then_some(hw)
}

/// Firmware placeholders that say nothing.
fn known(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    !s.is_empty()
        && !matches!(
            lower.as_str(),
            "unknown" | "not specified" | "undefined" | "none" | "other" | "to be filled by o.e.m."
        )
        && !lower.starts_with("manufacturer")
        && !lower.starts_with("partnum")
        && !lower.chars().all(|c| c == '0' || c == ' ')
}

/// SMBIOS memory types (type 17, offset 0x12).
fn type_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x0F => "SDRAM",
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x20 => "HBM",
        0x21 => "HBM2",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        0x24 => "HBM3",
        _ => return None,
    })
}

/// SMBIOS form factors (type 17, offset 0x0E).
fn form_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x03 => "SIMM",
        0x04 => "SIP",
        0x05 => "Chip",
        0x06 => "DIP",
        0x07 => "ZIP",
        0x08 => "Proprietary card",
        0x09 => "DIMM",
        0x0A => "TSOP",
        0x0B => "Row of chips",
        0x0C => "RIMM",
        0x0D => "SODIMM",
        0x0E => "SRIMM",
        0x0F => "FB-DIMM",
        0x10 => "Die",
        0x11 => "CAMM",
        _ => return None,
    })
}

/// The raw SMBIOS structure table (`/sys/firmware/dmi/tables/DMI`).
pub fn parse_smbios(table: &[u8]) -> Option<MemoryHardware> {
    let mut hw = MemoryHardware::default();
    let mut any = false;
    let mut at = 0;
    while at + 4 <= table.len() {
        let kind = table[at];
        let len = usize::from(table[at + 1]);
        if len < 4 || at + len > table.len() {
            break;
        }
        let formatted = &table[at..at + len];
        // The strings follow, each NUL-ended, the set ended by one more NUL.
        let mut end = at + len;
        while end + 1 < table.len() && !(table[end] == 0 && table[end + 1] == 0) {
            end += 1;
        }
        let strings: Vec<&[u8]> = table[at + len..end.min(table.len())]
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        let string = |offset: usize| -> Option<String> {
            let index = usize::from(*formatted.get(offset)?);
            let s = strings.get(index.checked_sub(1)?)?;
            let s = clean(&String::from_utf8_lossy(s));
            known(&s).then_some(s)
        };
        let u16_at = |o: usize| {
            formatted
                .get(o..o + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
        };
        let u32_at = |o: usize| {
            formatted
                .get(o..o + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        match kind {
            // Physical memory array used as system memory.
            16 if formatted.get(5) == Some(&3) => {
                any = true;
                let max = match u32_at(7) {
                    Some(0x8000_0000) => formatted
                        .get(0x0F..0x17)
                        .map(|b| u64::from_le_bytes(b.try_into().unwrap_or_default())),
                    Some(kb) => Some(u64::from(kb) * 1024),
                    None => None,
                };
                hw.max_capacity = Some(
                    hw.max_capacity
                        .unwrap_or(0)
                        .saturating_add(max.unwrap_or(0)),
                )
                .filter(|&m| m > 0);
                if let Some(n) = u16_at(0x0D) {
                    hw.slots = Some(hw.slots.unwrap_or(0).saturating_add(u32::from(n)));
                }
            }
            17 => {
                any = true;
                let size = match u16_at(0x0C) {
                    None | Some(0) | Some(0xFFFF) => 0,
                    Some(0x7FFF) => u64::from(u32_at(0x1C).unwrap_or(0) & 0x7FFF_FFFF) << 20,
                    Some(s) if s & 0x8000 != 0 => u64::from(s & 0x7FFF) << 10,
                    Some(s) => u64::from(s) << 20,
                };
                // Persistent memory (Optane, technology 7) is not RAM.
                if size == 0 || formatted.get(0x28) == Some(&0x07) {
                    continue_after(&mut at, end);
                    continue;
                }
                let speed = |o: usize, ext: usize| match u16_at(o) {
                    Some(0) | None => None,
                    Some(0xFFFF) => u32_at(ext).filter(|&s| s > 0),
                    Some(s) => Some(u32::from(s)),
                };
                hw.modules.push(MemoryModule {
                    locator: string(0x10).unwrap_or_default(),
                    bank: string(0x11).unwrap_or_default(),
                    size,
                    kind: formatted
                        .get(0x12)
                        .and_then(|&c| type_name(c))
                        .map(str::to_owned),
                    form: formatted
                        .get(0x0E)
                        .and_then(|&c| form_name(c))
                        .map(str::to_owned),
                    speed: speed(0x15, 0x54),
                    configured_speed: speed(0x20, 0x58),
                    manufacturer: string(0x17),
                    part: string(0x1A),
                    rank: formatted.get(0x1B).map(|a| a & 0x0F).filter(|&r| r > 0),
                });
            }
            127 => break,
            _ => {}
        }
        continue_after(&mut at, end);
    }
    any.then_some(hw)
}

/// Past the double NUL that ends a structure's strings.
fn continue_after(at: &mut usize, end: usize) {
    *at = end + 2;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A type 17 structure (SMBIOS 3.2 layout, 0x5C bytes) and its strings.
    fn device(size_mb: u16, form: u8, kind: u8, speed: u16, strings: &[&str]) -> Vec<u8> {
        let mut f = vec![0u8; 0x5C];
        f[0] = 17;
        f[1] = 0x5C;
        f[0x0C..0x0E].copy_from_slice(&size_mb.to_le_bytes());
        f[0x0E] = form;
        f[0x10] = 1;
        f[0x11] = 2;
        f[0x12] = kind;
        f[0x15..0x17].copy_from_slice(&speed.to_le_bytes());
        f[0x17] = 3;
        f[0x1A] = 4;
        f[0x1B] = 2;
        f[0x20..0x22].copy_from_slice(&speed.to_le_bytes());
        if strings.is_empty() {
            f.extend_from_slice(&[0, 0]);
        } else {
            for s in strings {
                f.extend_from_slice(s.as_bytes());
                f.push(0);
            }
            f.push(0);
        }
        f
    }

    fn array(slots: u16, max_kb: u32) -> Vec<u8> {
        let mut f = vec![0u8; 0x17];
        f[0] = 16;
        f[1] = 0x17;
        f[5] = 3;
        f[7..11].copy_from_slice(&max_kb.to_le_bytes());
        f[0x0D..0x0F].copy_from_slice(&slots.to_le_bytes());
        f.extend_from_slice(&[0, 0]);
        f
    }

    #[test]
    fn modules_from_the_raw_tables() {
        let mut table = array(4, 64 * 1024 * 1024);
        table.extend(device(
            16384,
            0x09,
            0x22,
            5600,
            &["DIMM A1", "BANK 0", "Kingston", "KF556C40-16"],
        ));
        // An empty slot.
        table.extend(device(
            0,
            0x09,
            0x02,
            0,
            &["DIMM A2", "BANK 1", "Unknown", "Unknown"],
        ));
        table.extend(device(
            16384,
            0x09,
            0x22,
            5600,
            &["DIMM B1", "BANK 2", "Kingston", "KF556C40-16"],
        ));
        table.extend_from_slice(&[127, 4, 0, 0, 0, 0]);

        let hw = parse_smbios(&table).unwrap();
        assert_eq!(hw.slots, Some(4));
        assert_eq!(hw.max_capacity, Some(64 << 30));
        assert_eq!(hw.modules.len(), 2);
        assert_eq!(hw.installed(), 32 << 30);
        assert_eq!(hw.kind(), Some("DDR5"));
        assert_eq!(hw.speed(), Some(5600));
        let m = &hw.modules[0];
        assert_eq!(m.locator, "DIMM A1");
        assert_eq!(m.form.as_deref(), Some("DIMM"));
        assert_eq!(m.manufacturer.as_deref(), Some("Kingston"));
        assert_eq!(m.rank, Some(2));
        assert!(!hw.soldered());

        // What the service sends reads back the same.
        let lines = hw.lines();
        let back = MemoryHardware::from_lines(lines.iter().map(String::as_str)).unwrap();
        assert_eq!(back, hw);
    }

    #[test]
    fn modules_from_udev() {
        let text = "\
E:MEMORY_ARRAY_LOCATION=System Board Or Motherboard
E:MEMORY_ARRAY_MAX_CAPACITY=17179869184
E:MEMORY_ARRAY_NUM_DEVICES=2
E:MEMORY_DEVICE_0_PRESENT=1
E:MEMORY_DEVICE_0_SIZE=8589934592
E:MEMORY_DEVICE_0_FORM_FACTOR=Row Of Chips
E:MEMORY_DEVICE_0_TYPE=LPDDR4
E:MEMORY_DEVICE_0_SPEED_MTS=4267
E:MEMORY_DEVICE_0_CONFIGURED_SPEED_MTS=4267
E:MEMORY_DEVICE_0_MANUFACTURER=Samsung
E:MEMORY_DEVICE_0_PART_NUMBER=K4UBE3D4AA-MGCL
E:MEMORY_DEVICE_0_LOCATOR=Controller0-ChannelA
E:MEMORY_DEVICE_0_SERIAL_NUMBER=00000000
E:MEMORY_DEVICE_1_PRESENT=0
E:MEMORY_DEVICE_1_LOCATOR=Controller1-ChannelA
";
        let hw = parse_udev(text).unwrap();
        assert_eq!(hw.slots, Some(2));
        assert_eq!(hw.modules.len(), 1);
        assert_eq!(hw.installed(), 8 << 30);
        assert_eq!(hw.kind(), Some("LPDDR4"));
        assert_eq!(hw.modules[0].part.as_deref(), Some("K4UBE3D4AA-MGCL"));
        assert!(parse_udev("E:ID_VENDOR=x\n").is_none());
    }

    #[test]
    fn placeholders_say_nothing() {
        assert!(!known("Unknown"));
        assert!(!known("Manufacturer01"));
        assert!(!known("0000"));
        assert!(known("Micron"));
    }
}
