//! Read-only GPT parser. PartSlide lets Windows write the table; it parses the raw one itself to
//! refuse disks whose two copies are damaged or disagree. Format: UEFI specification 2.10, ch. 5.

use crate::layout::{Entry, Guid, Table};

/// Enough bytes from either end of a disk to hold a header and the usual 128 entries.
pub fn span(sector: u64) -> u64 {
    (2 * sector + 128 * 128).next_multiple_of(4096)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

fn guid_at(b: &[u8], at: usize) -> Option<Guid> {
    Some(Guid(b.get(at..at.checked_add(16)?)?.try_into().ok()?))
}

/// Parses one copy. `bytes` starts at byte `base` of the disk, `lba` is where the header must be.
pub fn parse(bytes: &[u8], base: u64, sector: u64, lba: u64) -> Result<Table, String> {
    const SHORT: &str = "GPT data is cut short";
    if !matches!(sector, 512 | 4096) {
        return Err(format!("unsupported sector size {sector}"));
    }
    let slice = |lba: u64, len: u64| {
        let from = usize::try_from(lba.checked_mul(sector)?.checked_sub(base)?).ok()?;
        bytes.get(from..from.checked_add(usize::try_from(len).ok()?)?)
    };
    let header = slice(lba, sector).ok_or(SHORT)?;
    if !header.starts_with(b"EFI PART") {
        return Err("no GPT header found".into());
    }
    let size = u32_at(header, 12).ok_or(SHORT)? as usize;
    if !(92..=header.len()).contains(&size) {
        return Err("GPT header has an invalid size".into());
    }
    let mut copy = header[..size].to_vec();
    copy[16..20].fill(0);
    if u32_at(header, 16) != Some(crc32fast::hash(&copy)) || u64_at(header, 24) != Some(lba) {
        return Err("GPT header is damaged".into());
    }
    let field = |at| u64_at(header, at).ok_or(SHORT);
    let count = u64::from(u32_at(header, 80).ok_or(SHORT)?);
    let entry_size = u64::from(u32_at(header, 84).ok_or(SHORT)?);
    if count > 1024 || entry_size != 128 {
        return Err("unusual GPT entry table".into());
    }
    let array = slice(field(72)?, count * entry_size).ok_or(SHORT)?;
    if u32_at(header, 88) != Some(crc32fast::hash(array)) {
        return Err("GPT entries are damaged".into());
    }
    let bytes_of = |lba: u64| lba.checked_mul(sector).ok_or("GPT position overflows");
    let after = |lba: u64| lba.checked_add(1).ok_or("GPT position overflows").and_then(bytes_of);
    let mut entries = Vec::new();
    for raw in array.as_chunks::<128>().0 {
        let kind = guid_at(raw, 0).ok_or(SHORT)?;
        if kind == Guid::default() {
            continue;
        }
        let (first, last) = (u64_at(raw, 32).ok_or(SHORT)?, u64_at(raw, 40).ok_or(SHORT)?);
        let start = bytes_of(first)?;
        let name: Vec<u16> = raw[56..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        entries.push(Entry {
            kind,
            id: guid_at(raw, 16).ok_or(SHORT)?,
            attrs: u64_at(raw, 48).ok_or(SHORT)?,
            name: String::from_utf16_lossy(name.split(|c| *c == 0).next().unwrap_or_default()),
            start,
            len: after(last)?.checked_sub(start).ok_or("GPT entry ends before it starts")?,
        });
    }
    entries.sort_by_key(|e| e.start);
    let usable = (bytes_of(field(40)?)?, after(field(48)?)?);
    let table = Table { disk_id: guid_at(header, 56).ok_or(SHORT)?, sector, usable, entries };
    table.check()?;
    Ok(table)
}

/// Parses both copies and insists that they are intact and identical.
pub fn parse_both(head: &[u8], tail: &[u8], disk_len: u64, sector: u64) -> Result<Table, String> {
    let primary = parse(head, 0, sector, 1).map_err(|e| format!("main partition table: {e}"))?;
    let base = disk_len.checked_sub(tail.len() as u64).ok_or("disk is too small")?;
    let last = (disk_len / sector).checked_sub(1).ok_or("disk is too small")?;
    let backup = parse(tail, base, sector, last).map_err(|e| format!("backup partition table: {e}"))?;
    if primary != backup {
        return Err("the main and backup partition tables disagree".into());
    }
    if primary.usable.1 > base.max(primary.usable.0) && primary.usable.1 > last * sector {
        return Err("the partition table does not fit this disk".into());
    }
    Ok(primary)
}

/// Serialises one copy (header at `lba`, entries at `entries_lba`). Used by tests only.
#[cfg(test)]
pub(crate) fn build(t: &Table, lba: u64, other: u64, entries_lba: u64) -> (Vec<u8>, Vec<u8>) {
    let mut array = vec![0u8; 128 * 128];
    for (raw, e) in array.as_chunks_mut::<128>().0.iter_mut().zip(&t.entries) {
        raw[..16].copy_from_slice(&e.kind.0);
        raw[16..32].copy_from_slice(&e.id.0);
        raw[32..40].copy_from_slice(&(e.start / t.sector).to_le_bytes());
        raw[40..48].copy_from_slice(&(e.end() / t.sector - 1).to_le_bytes());
        raw[48..56].copy_from_slice(&e.attrs.to_le_bytes());
        for (c, u) in raw[56..].as_chunks_mut::<2>().0.iter_mut().zip(e.name.encode_utf16()) {
            c.copy_from_slice(&u.to_le_bytes());
        }
    }
    let mut h = vec![0u8; t.sector as usize];
    h[..8].copy_from_slice(b"EFI PART");
    h[8..16].copy_from_slice(&[0, 0, 1, 0, 92, 0, 0, 0]);
    let fields =
        [(24, lba), (32, other), (40, t.usable.0 / t.sector), (48, t.usable.1 / t.sector - 1), (72, entries_lba)];
    for (at, v) in fields {
        h[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    h[56..72].copy_from_slice(&t.disk_id.0);
    h[80..88].copy_from_slice(&[128, 0, 0, 0, 128, 0, 0, 0]);
    h[88..92].copy_from_slice(&crc32fast::hash(&array).to_le_bytes());
    let crc = crc32fast::hash(&h[..92]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    (h, array)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{MIB, TYPE_BASIC};
    use proptest::prelude::*;

    const LEN: u64 = 64 * MIB;

    fn disk(sector: u64) -> (Table, Vec<u8>, Vec<u8>) {
        let entry = |n: u8, start, len| Entry {
            id: Guid([n; 16]),
            kind: TYPE_BASIC,
            attrs: 1 << 63,
            name: "Basic data partition".into(),
            start,
            len,
        };
        let array = 128 * 128 / sector;
        let last = LEN / sector - 1;
        let t = Table {
            disk_id: Guid([9; 16]),
            sector,
            usable: ((2 + array) * sector, (last - array) * sector),
            entries: vec![entry(1, MIB, 4 * MIB), entry(2, 8 * MIB, 16 * MIB)],
        };
        let n = span(sector) as usize;
        let (h, a) = build(&t, 1, last, 2);
        let mut head = vec![0u8; sector as usize];
        head.extend(h.into_iter().chain(a));
        head.resize(n, 0);
        let (h, a) = build(&t, last, 1, last - array);
        let mut tail = vec![0u8; n - h.len() - a.len()];
        tail.extend(a.into_iter().chain(h));
        (t, head, tail)
    }

    #[test]
    fn round_trip_and_damage() {
        for sector in [512, 4096] {
            let (t, head, tail) = disk(sector);
            assert_eq!(parse_both(&head, &tail, LEN, sector).unwrap(), t);
            for at in [sector as usize + 60, 2 * sector as usize + 33] {
                let mut bad = head.clone();
                bad[at] ^= 1;
                assert!(parse_both(&bad, &tail, LEN, sector).is_err());
            }
            let mut bad = tail.clone();
            *bad.last_mut().unwrap() ^= 0;
            let n = bad.len() - sector as usize + 40;
            bad[n] ^= 1;
            assert!(parse_both(&head, &bad, LEN, sector).is_err());
        }
    }

    proptest! {
        /// Corrupt fields with a *valid* checksum must still never panic or give a bad table.
        #[test]
        fn never_panics(edits in proptest::collection::vec((0usize..92, any::<u8>()), 0..6),
                        entry in proptest::collection::vec((0usize..256, any::<u8>()), 0..6)) {
            let (_, mut head, _) = disk(512);
            for (at, v) in entry { head[1024 + at] = v; }
            let crc = crc32fast::hash(&head[1024..1024 + 128 * 128]);
            head[512 + 88..512 + 92].copy_from_slice(&crc.to_le_bytes());
            for (at, v) in edits { head[512 + at] = v; }
            head[528..532].fill(0);
            let crc = crc32fast::hash(&head[512..604]);
            head[528..532].copy_from_slice(&crc.to_le_bytes());
            if let Ok(t) = parse(&head, 0, 512, 1) { prop_assert!(t.check().is_ok()); }
        }

        #[test]
        fn random_bytes_never_panic(b in proptest::collection::vec(any::<u8>(), 0..2000), lba: u64, base: u64) {
            prop_assert!(parse(&b, base, 512, lba).is_err());
        }
    }
}
