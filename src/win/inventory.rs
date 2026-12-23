//! Lists disks and what is on them. Reads only.

use super::disk::RawDisk;
use super::sys;
use crate::layout::*;
use crate::mover::Disk;
use crate::ntfs;
use crate::plan::{DiskInfo, Volume};
use std::collections::HashMap;
use std::io;
use windows::Win32::System::Ioctl::*;

/// All disks, in Windows' numbering. Needs administrator rights.
pub fn list_disks() -> Vec<DiskInfo> {
    let letters = letters();
    let windows = sys::windows_letter();
    (0..64).filter_map(|n| describe(n, &letters, windows)).collect()
}

/// `(disk, partition) -> letter` for every fixed drive.
fn letters() -> HashMap<(u32, u32), char> {
    let number = |letter: char| -> io::Result<(u32, u32)> {
        let volume = sys::open_device(&format!(r"\\.\{letter}:"), false)?;
        let mut out = [0u8; 12];
        sys::ioctl(&volume, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out)?;
        let at = |i: usize| u32::from_le_bytes([out[i], out[i + 1], out[i + 2], out[i + 3]]);
        Ok((at(4), at(8)))
    };
    ('A'..='Z').filter(|l| sys::is_fixed_drive(*l)).filter_map(|l| Some((number(l).ok()?, l))).collect()
}

fn describe(number: u32, letters: &HashMap<(u32, u32), char>, windows: Option<char>) -> Option<DiskInfo> {
    let mut disk = match RawDisk::open(number) {
        Ok(disk) => disk,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => return Some(DiskInfo { number, blocked: Some(e.to_string()), ..Default::default() }),
    };
    let mut info = DiskInfo {
        number,
        model: disk.model.clone(),
        len: disk.len(),
        is_virtual: disk.is_virtual,
        ..Default::default()
    };
    // Show the partitions whenever Windows knows them, even on disks that may not be changed.
    let (table, numbers, problem) = match (disk.checked_table(), disk.numbered_table()) {
        (Ok((t, n)), _) => (Some(t), n, None),
        (Err(e), Ok((t, n))) => (Some(t), n, Some(e.to_string())),
        (Err(e), Err(_)) => (None, vec![], Some(e.to_string())),
    };
    let has = |kinds: &[Guid]| table.iter().flat_map(|t| &t.entries).any(|e| kinds.contains(&e.kind));
    info.blocked = match (disk.attributes(), disk.bus) {
        (Ok((true, _)), _) => Some("this disk is offline".into()),
        (Ok((_, true)), _) => Some("this disk is read-only".into()),
        // SCSI, ATA, RAID, SAS, SATA, virtual, file-backed virtual, NVMe
        (_, bus) if !matches!(bus, 1 | 3 | 8 | 10 | 11 | 14 | 15 | 17) => {
            Some("only internal disks are supported (not USB, SD or Storage Spaces)".into())
        }
        _ if has(&[TYPE_LDM_META, TYPE_LDM_DATA]) => Some("dynamic disks are not supported".into()),
        _ if has(&[TYPE_SPACES]) => Some("this disk belongs to a storage pool".into()),
        _ if has(&[TYPE_MOVING]) => Some("a move on this disk was interrupted and has to be finished first".into()),
        _ => problem,
    };
    for e in table.iter().flat_map(|t| &t.entries).filter(|e| !matches!(e.kind, TYPE_MSR | TYPE_MOVING)) {
        let part = numbers.iter().find(|n| n.0 == e.id)?.1;
        let mut boot = vec![0; 4096];
        let raw = disk.read(e.start, &mut boot);
        let mut v = volume(number, part).unwrap_or_default();
        v.path = format!(r"\\?\Volume{{{}}}", e.id.to_string().to_lowercase());
        v.letter = letters.get(&(number, part)).copied();
        v.windows = v.letter.is_some() && v.letter == windows;
        v.bitlocker = ntfs::is_bitlocker(&boot);
        // Trust "NTFS" only if the boot sector is sound and fits the partition.
        if v.fs == "NTFS" && !v.bitlocker {
            let sound =
                raw.is_ok() && ntfs::parse(&boot).is_some_and(|b| b.size <= e.len && b.cluster <= ALIGN_CLUSTER);
            if !sound {
                v.fs = "an NTFS variant PartSlide does not know".into();
            }
        }
        info.volumes.insert(e.id, v);
    }
    info.table = table;
    Some(info)
}

/// Resizing works in whole MiB, so clusters must divide a MiB. Larger ones are very rare.
const ALIGN_CLUSTER: u64 = MIB;

fn volume(disk: u32, partition: u32) -> io::Result<Volume> {
    let file = sys::open_device(&format!(r"\\.\Harddisk{disk}Partition{partition}"), false)?;
    let (label, fs) = sys::volume_info(&file)?;
    let mut out = [0u8; 128];
    let mut v = Volume { label, fs, ..Default::default() };
    if v.fs == "NTFS" {
        // NTFS_VOLUME_DATA_BUFFER: FreeClusters at 24, BytesPerCluster at 44.
        sys::ioctl(&file, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut out)?;
        let free = u64::from_le_bytes(std::array::from_fn(|i| out[24 + i]));
        let cluster = u32::from_le_bytes(std::array::from_fn(|i| out[44 + i]));
        v.free = free.saturating_mul(u64::from(cluster));
        sys::ioctl(&file, FSCTL_IS_VOLUME_DIRTY, &[], &mut out[..4])?;
        v.dirty = out[0] & 1 != 0;
    }
    Ok(v)
}
