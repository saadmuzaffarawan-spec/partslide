//! A physical (or attached virtual) disk, opened raw.

use super::sys;
use crate::layout::{Entry, Guid, Table};
use crate::{gpt, mover};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Error};
use std::os::windows::fs::FileExt;
use std::time::Duration;
use windows::Win32::System::Ioctl::*;

/// Which disks may be written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    /// Only VHD and VHDX files. The default, and what every test uses.
    VirtualOnly,
    AnyDisk,
}

pub struct RawDisk {
    file: File,
    number: u32,
    sector: u64,
    len: u64,
    pub is_virtual: bool,
    pub bus: u32,
    pub model: String,
    /// Locked volume, held until the partition table is changed.
    claimed: Option<File>,
    buf: Vec<u8>,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

// DRIVE_LAYOUT_INFORMATION_EX: a 48-byte header, then PARTITION_INFORMATION_EX of 144 bytes each.
const HEAD: usize = 48;
const ENTRY: usize = 144;

/// Offset of `buf`'s first page-aligned byte. Unbuffered disk access needs aligned memory.
fn aligned(buf: &mut Vec<u8>, len: usize) -> &mut [u8] {
    const PAGE: usize = 4096;
    if buf.len() < len + PAGE {
        buf.resize(len + PAGE, 0);
    }
    let skip = buf.as_ptr().addr().wrapping_neg() % PAGE;
    &mut buf[skip..skip + len]
}

impl RawDisk {
    /// Opens a disk for reading.
    pub fn open(number: u32) -> io::Result<Self> {
        Self::open_as(number, false)
    }

    /// Opens a disk for writing, if `access` allows this one.
    pub fn open_rw(number: u32, access: Access) -> io::Result<Self> {
        // The check runs on the very handle that is written to later.
        let disk = Self::open_as(number, true)?;
        if access == Access::VirtualOnly && !disk.is_virtual {
            return Err(Error::other("this is a real disk, and only virtual disks are unlocked"));
        }
        Ok(disk)
    }

    fn open_as(number: u32, write: bool) -> io::Result<Self> {
        let file = sys::open_device(&format!(r"\\.\PhysicalDrive{number}"), write)?;
        let mut out = [0u8; 1024];
        sys::ioctl(&file, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut out[..8])?;
        let len = u64_at(&out, 0);
        sys::ioctl(&file, IOCTL_DISK_GET_DRIVE_GEOMETRY, &[], &mut out[..24])?;
        let sector = u64::from(u32_at(&out, 20));
        // STORAGE_PROPERTY_QUERY { StorageDeviceProperty, PropertyStandardQuery }
        let n = sys::ioctl(&file, IOCTL_STORAGE_QUERY_PROPERTY, &[0; 12], &mut out)?;
        let out = &out[..n];
        let string = |at| match u32_at(out, at) as usize {
            0 => String::new(),
            at => {
                let s = out.get(at..).and_then(|s| s.split(|c| *c == 0).next()).unwrap_or_default();
                String::from_utf8_lossy(s).trim().to_owned()
            }
        };
        let model = format!("{} {}", string(12), string(16)).trim().to_owned();
        let bus = u32_at(out, 28);
        if !matches!(sector, 512 | 4096) || len == 0 {
            return Err(Error::other("the disk reports an unusual sector size or no medium"));
        }
        let is_virtual = bus == 15; // BusTypeFileBackedVirtual
        Ok(Self { file, number, sector, len, is_virtual, bus, model, claimed: None, buf: Vec::new() })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// `(offline, read_only)`
    pub fn attributes(&self) -> io::Result<(bool, bool)> {
        let mut out = [0; 16];
        sys::ioctl(&self.file, IOCTL_DISK_GET_DISK_ATTRIBUTES, &[], &mut out)?;
        Ok((out[8] & 1 != 0, out[8] & 2 != 0))
    }

    fn raw_layout(&self) -> io::Result<Vec<u8>> {
        let mut out = vec![0; HEAD + 256 * ENTRY];
        let n = sys::ioctl(&self.file, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut out)?;
        out.truncate(n);
        if u32_at(&out, 0) != PARTITION_STYLE_GPT.0 as u32 {
            return Err(Error::other("this disk uses the old MBR partition style (or none); only GPT is supported"));
        }
        if out.len() < HEAD + u32_at(&out, 4) as usize * ENTRY {
            return Err(Error::other("Windows returned an incomplete partition table"));
        }
        Ok(out)
    }

    /// Windows' view of the table, with the partition numbers it assigned.
    pub fn numbered_table(&self) -> io::Result<(Table, Vec<(Guid, u32)>)> {
        let raw = self.raw_layout()?;
        let guid = |b: &[u8], at: usize| Guid(std::array::from_fn(|i| b[at + i]));
        let mut entries = Vec::new();
        let mut numbers = Vec::new();
        for e in raw[HEAD..].as_chunks::<ENTRY>().0.iter().take(u32_at(&raw, 4) as usize) {
            let kind = guid(e, 32);
            if kind == Guid::default() {
                continue;
            }
            let name: Vec<u16> = e[72..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let id = guid(e, 48);
            numbers.push((id, u32_at(e, 24)));
            let (start, len, attrs) = (u64_at(e, 8), u64_at(e, 16), u64_at(e, 64));
            entries.push(Entry { id, kind, attrs, name: sys::text(&name), start, len });
        }
        entries.sort_by_key(|e| e.start);
        let start = u64_at(&raw, 24);
        let end = start.checked_add(u64_at(&raw, 32)).ok_or(Error::other("invalid usable range"))?;
        let table = Table { disk_id: guid(&raw, 8), sector: self.sector, usable: (start, end), entries };
        table.check().map_err(Error::other)?;
        Ok((table, numbers))
    }

    /// Both raw GPT copies: the first and the last part of the disk.
    pub fn raw_gpt(&mut self) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let span = gpt::span(self.sector);
        let mut head = vec![0; span as usize];
        let mut tail = head.clone();
        let at = self.len.checked_sub(span).ok_or(Error::other("the disk is too small"))?;
        mover::Disk::read(self, 0, &mut head)?;
        mover::Disk::read(self, at, &mut tail)?;
        Ok((head, tail))
    }

    /// Reads the table from the disk itself and checks both copies against Windows' view.
    pub fn checked_table(&mut self) -> io::Result<(Table, Vec<(Guid, u32)>)> {
        let (table, numbers) = self.numbered_table()?;
        let (head, tail) = self.raw_gpt()?;
        let raw = gpt::parse_both(&head, &tail, self.len, self.sector).map_err(Error::other)?;
        if raw != table {
            return Err(Error::other("Windows and the disk disagree about the partitions; restart the PC first"));
        }
        Ok((table, numbers))
    }

    /// Gives up a claimed volume, which Windows then mounts again.
    pub fn release(&mut self) {
        self.claimed = None;
    }

    fn check_range(&self, at: u64, len: usize) -> io::Result<()> {
        let end = at.checked_add(len as u64);
        if end.is_none_or(|e| e > self.len)
            || !at.is_multiple_of(self.sector)
            || !(len as u64).is_multiple_of(self.sector)
        {
            return Err(Error::other("access outside the disk or not aligned"));
        }
        Ok(())
    }
}

impl mover::Disk for RawDisk {
    fn read(&mut self, at: u64, out: &mut [u8]) -> io::Result<()> {
        self.check_range(at, out.len())?;
        for (i, part) in out.chunks_mut(4 << 20).enumerate() {
            let buf = aligned(&mut self.buf, part.len());
            if self.file.seek_read(buf, at + (i as u64 * (4 << 20)))? != part.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            part.copy_from_slice(buf);
        }
        Ok(())
    }

    fn write(&mut self, at: u64, data: &[u8]) -> io::Result<()> {
        self.check_range(at, data.len())?;
        for (i, part) in data.chunks(4 << 20).enumerate() {
            let buf = aligned(&mut self.buf, part.len());
            buf.copy_from_slice(part);
            if self.file.seek_write(buf, at + (i as u64 * (4 << 20)))? != part.len() {
                return Err(io::ErrorKind::WriteZero.into());
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn table(&mut self) -> io::Result<Table> {
        Ok(self.numbered_table()?.0)
    }

    fn set_table(&mut self, table: &Table) -> io::Result<()> {
        table.check().map_err(Error::other)?;
        let old = self.raw_layout()?;
        let (_, numbers) = self.numbered_table()?;
        let mut raw = old[..HEAD].to_vec();
        raw[4..8].copy_from_slice(&(table.entries.len() as u32).to_le_bytes());
        for e in &table.entries {
            let mut p = [0u8; ENTRY];
            // An entry with a new id replaces the one id that is gone, and takes over its number.
            let number = numbers
                .iter()
                .find(|(id, _)| *id == e.id)
                .or_else(|| numbers.iter().find(|(id, _)| table.get(*id).is_none()))
                .ok_or(Error::other("cannot match the new partition table to the old one"))?
                .1;
            p[0] = PARTITION_STYLE_GPT.0 as u8;
            p[8..16].copy_from_slice(&e.start.to_le_bytes());
            p[16..24].copy_from_slice(&e.len.to_le_bytes());
            p[24..28].copy_from_slice(&number.to_le_bytes());
            p[28] = 1; // RewritePartition
            p[32..48].copy_from_slice(&e.kind.0);
            p[48..64].copy_from_slice(&e.id.0);
            p[64..72].copy_from_slice(&e.attrs.to_le_bytes());
            for (c, u) in p[72..].as_chunks_mut::<2>().0.iter_mut().zip(e.name.encode_utf16()) {
                c.copy_from_slice(&u.to_le_bytes());
            }
            raw.extend_from_slice(&p);
        }
        sys::ioctl(&self.file, IOCTL_DISK_SET_DRIVE_LAYOUT_EX, &raw, &mut [])?;
        self.claimed = None;
        sys::ioctl(&self.file, IOCTL_DISK_UPDATE_PROPERTIES, &[], &mut [])?;
        Ok(())
    }

    fn claim(&mut self, entry: &Entry) -> io::Result<()> {
        self.claimed = None;
        let (_, numbers) = self.numbered_table()?;
        let number = numbers.iter().find(|n| n.0 == entry.id).ok_or(Error::other("the partition is gone"))?.1;
        let volume = sys::open_device(&format!(r"\\.\Harddisk{}Partition{number}", self.number), true)?;
        // Indexers and virus scanners let go quickly; an open document does not.
        let mut tries = 20;
        while let Err(e) = sys::ioctl(&volume, FSCTL_LOCK_VOLUME, &[], &mut []) {
            tries -= 1;
            if tries == 0 {
                return Err(e);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        sys::ioctl(&volume, FSCTL_DISMOUNT_VOLUME, &[], &mut [])?;
        self.claimed = Some(volume);
        Ok(())
    }
}
