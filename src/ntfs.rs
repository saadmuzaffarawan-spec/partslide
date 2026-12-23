//! The few NTFS boot sector fields a move has to understand. Nothing else inside the file system
//! refers to where the partition starts, so nothing else is touched.

const HIDDEN_SECTORS: std::ops::Range<usize> = 0x1C..0x20;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Boot {
    pub sector: u64,
    pub cluster: u64,
    /// File system size in bytes, not counting the spare boot sector behind it.
    pub size: u64,
}

/// Parses and validates a boot sector. Returns `None` for anything that is not plain NTFS
/// (BitLocker, for example, replaces the `NTFS    ` marker with `-FVE-FS-`).
pub fn parse(boot: &[u8]) -> Option<Boot> {
    if boot.get(3..11)? != b"NTFS    " || boot.get(510..512)? != [0x55, 0xAA] {
        return None;
    }
    let sector = u64::from(u16::from_le_bytes(boot[11..13].try_into().ok()?));
    // Values above 0x80 are a negative power of two, used for clusters over 64 KB.
    let per_cluster = match boot[13] {
        n @ 1..=0x80 if n.is_power_of_two() => u64::from(n),
        n @ 0xF4..=0xFF => 1 << (256 - u32::from(n)),
        _ => return None,
    };
    let sectors = u64::from_le_bytes(boot[0x28..0x30].try_into().ok()?);
    let size = sectors.checked_mul(sector)?;
    (matches!(sector, 512 | 4096) && size > 0).then_some(Boot { sector, cluster: sector * per_cluster, size })
}

pub fn is_bitlocker(boot: &[u8]) -> bool {
    boot.get(3..11) == Some(b"-FVE-FS-")
}

/// Stores the partition's new start in the "hidden sectors" field, if this is an NTFS boot sector.
/// Only BIOS boot code reads the field; it is 0 when the start does not fit in 32 bits.
pub fn set_start(boot: &mut [u8], start: u64) {
    if let Some(b) = parse(boot) {
        let lba = u32::try_from(start / b.sector).unwrap_or(0);
        boot[HIDDEN_SECTORS].copy_from_slice(&lba.to_le_bytes());
    }
}

#[cfg(test)]
pub(crate) fn sample(sector: u16, sectors: u64) -> Vec<u8> {
    let mut b = vec![0u8; usize::from(sector)];
    b[3..11].copy_from_slice(b"NTFS    ");
    b[11..13].copy_from_slice(&sector.to_le_bytes());
    b[13] = 8;
    b[0x28..0x30].copy_from_slice(&sectors.to_le_bytes());
    b[510..512].copy_from_slice(&[0x55, 0xAA]);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parses_and_patches() {
        let mut b = sample(512, 2048);
        assert_eq!(parse(&b), Some(Boot { sector: 512, cluster: 4096, size: 1 << 20 }));
        set_start(&mut b, 1 << 20);
        assert_eq!(b[HIDDEN_SECTORS], 2048u32.to_le_bytes());
        set_start(&mut b, 1 << 50);
        assert_eq!(b[HIDDEN_SECTORS], [0; 4]);
        b[3..11].copy_from_slice(b"-FVE-FS-");
        assert!(parse(&b).is_none() && is_bitlocker(&b));
    }

    proptest! {
        #[test]
        fn never_panics(mut b in proptest::collection::vec(any::<u8>(), 0..600), ntfs: bool) {
            if ntfs && b.len() >= 512 {
                b[3..11].copy_from_slice(b"NTFS    ");
                b[510..512].copy_from_slice(&[0x55, 0xAA]);
            }
            let _ = parse(&b);
            set_start(&mut b, u64::MAX);
        }
    }
}
