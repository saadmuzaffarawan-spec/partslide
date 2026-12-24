//! Disk layout types shared by every module. All positions and lengths are in bytes.

use serde::{Deserialize, Serialize};
use std::fmt;

pub const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;

/// A GUID in its on-disk (mixed-endian) byte order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    /// Builds a GUID from its textual fields, e.g. `new(0xC12A7328, 0xF81F, 0x11D2, 0xBA4B00A0C93EC93B)`.
    pub const fn new(a: u32, b: u16, c: u16, d: u64) -> Self {
        let (a, b, c, d) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes(), d.to_be_bytes());
        Self([a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-",
            b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6]
        )?;
        write!(f, "{:02X}{:02X}-", b[8], b[9])?;
        b[10..].iter().try_for_each(|x| write!(f, "{x:02X}"))
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

pub const TYPE_EFI: Guid = Guid::new(0xC12A7328, 0xF81F, 0x11D2, 0xBA4B00A0C93EC93B);
pub const TYPE_MSR: Guid = Guid::new(0xE3C9E316, 0x0B5C, 0x4DB8, 0x817DF92DF00215AE);
pub const TYPE_BASIC: Guid = Guid::new(0xEBD0A0A2, 0xB9E5, 0x4433, 0x87C068B6B72699C7);
pub const TYPE_RECOVERY: Guid = Guid::new(0xDE94BBA4, 0x06D1, 0x4D40, 0xA16ABFD50179D6AC);
pub const TYPE_LDM_META: Guid = Guid::new(0x5808C8AA, 0x7E8F, 0x42E0, 0x85D2E1E90434CFB3);
pub const TYPE_LDM_DATA: Guid = Guid::new(0xAF9B60A0, 0x1431, 0x4F62, 0xBC683311714A69AD);
pub const TYPE_SPACES: Guid = Guid::new(0xE75CAF8F, 0xF680, 0x4CEE, 0xAFA3B001E56EFC2D);
/// PartSlide's own type. A partition carries it only while it is being moved, so that Windows
/// (or any other system) neither mounts nor offers to format the half-moved area.
pub const TYPE_MOVING: Guid = Guid::new(0x9D2B6A51, 0x3C0E, 0x4F6B, 0x9A75536C69646521);

/// One entry of the partition table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: Guid,
    pub kind: Guid,
    pub attrs: u64,
    pub name: String,
    pub start: u64,
    pub len: u64,
}

impl Entry {
    /// First byte after the partition. Safe to call once [`Table::check`] has passed.
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.len)
    }
}

/// A GPT partition table, entries sorted by start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub disk_id: Guid,
    pub sector: u64,
    /// Byte range in which partitions may live.
    pub usable: (u64, u64),
    pub entries: Vec<Entry>,
}

impl Table {
    pub fn index(&self, id: Guid) -> Option<usize> {
        self.entries.iter().position(|e| e.id == id)
    }

    pub fn get(&self, id: Guid) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// The same table with one entry replaced, sorted again and checked.
    pub fn with(&self, id: Guid, new: Entry) -> Result<Table, String> {
        let mut table = self.clone();
        let i = table.index(id).ok_or_else(|| format!("partition {id} is not in the table"))?;
        table.entries[i] = new;
        table.entries.sort_by_key(|e| e.start);
        table.check()?;
        Ok(table)
    }

    /// Checks everything later arithmetic relies on: sane sector size, order, bounds, no overlap,
    /// unique ids.
    pub fn check(&self) -> Result<(), String> {
        if !matches!(self.sector, 512 | 4096) {
            return Err(format!("unsupported sector size {}", self.sector));
        }
        let mut at = self.usable.0;
        for (i, e) in self.entries.iter().enumerate() {
            let end = e.start.checked_add(e.len).ok_or("partition end overflows")?;
            if e.len == 0 || !e.start.is_multiple_of(self.sector) || !e.len.is_multiple_of(self.sector) {
                return Err(format!("partition {} is empty or not on a sector boundary", e.id));
            }
            if e.start < at || end > self.usable.1 {
                return Err(format!("partition {} overlaps another or leaves the usable area", e.id));
            }
            if self.entries[..i].iter().any(|o| o.id == e.id) {
                return Err(format!("partition id {} is used twice", e.id));
            }
            at = end;
        }
        Ok(())
    }

    /// Unallocated ranges `(start, len)` of at least one MiB.
    pub fn gaps(&self) -> Vec<(u64, u64)> {
        let mut at = self.usable.0;
        let mut gaps = Vec::new();
        for (start, end) in self.entries.iter().map(|e| (e.start, e.end())).chain([(self.usable.1, self.usable.1)]) {
            if start.saturating_sub(at) >= MIB {
                gaps.push((at, start - at));
            }
            at = at.max(end);
        }
        gaps
    }
}

/// `1.5 GB` style text, using the same 1024-based units as Windows.
pub fn human(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..MIB => format!("{:.0} KB", b / 1024.0),
        MIB..GIB => format!("{:.0} MB", b / MIB as f64),
        _ if bytes < 1024 * GIB => format!("{} GB", (b / GIB as f64 * 10.0).round() / 10.0),
        _ => format!("{:.2} TB", b / (1024 * GIB) as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_text_matches_the_specification() {
        assert_eq!(TYPE_EFI.to_string(), "C12A7328-F81F-11D2-BA4B-00A0C93EC93B");
        assert_eq!(TYPE_EFI.0[..4], [0x28, 0x73, 0x2A, 0xC1]);
    }

    #[test]
    fn check_rejects_overlap_and_overflow() {
        let e = |n: u8, start, len| Entry {
            id: Guid([n; 16]),
            kind: TYPE_BASIC,
            attrs: 0,
            name: String::new(),
            start,
            len,
        };
        let t = |entries| Table { disk_id: Guid::default(), sector: 512, usable: (MIB, 100 * MIB), entries };
        assert!(t(vec![e(1, MIB, MIB), e(2, 2 * MIB, MIB)]).check().is_ok());
        assert!(t(vec![e(1, MIB, 2 * MIB), e(2, 2 * MIB, MIB)]).check().is_err());
        assert!(t(vec![e(1, MIB, u64::MAX - 511)]).check().is_err());
        assert!(t(vec![e(1, MIB, MIB), e(1, 2 * MIB, MIB)]).check().is_err());
        assert_eq!(t(vec![e(1, 3 * MIB, MIB)]).gaps(), [(MIB, 2 * MIB), (4 * MIB, 96 * MIB)]);
    }
}
