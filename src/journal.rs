//! A tiny crash-safe store for the state of the running job.
//!
//! Two slots are written in turn, each with a sequence number and a checksum. A write that is cut
//! off can only damage the older slot, so the newest complete state is always readable.

use serde::{Serialize, de::DeserializeOwned};
use std::io;

pub const SLOT_SIZE: usize = 256 * 1024;
const MAGIC: &[u8; 8] = b"PSLIDE01";
const HEADER: usize = 24;

/// Where the two slots live. `write` must not return before the data is durable.
pub trait Slots {
    fn read(&mut self, slot: u64) -> io::Result<Vec<u8>>;
    fn write(&mut self, slot: u64, data: &[u8]) -> io::Result<()>;
}

pub struct Journal<S> {
    slots: S,
    seq: u64,
}

impl<S: Slots> Journal<S> {
    /// Opens the journal and returns the newest state in it, if there is one.
    pub fn open<T: DeserializeOwned>(mut slots: S) -> io::Result<(Self, Option<T>)> {
        let mut newest = None;
        for slot in 0..2 {
            if let Some((seq, payload)) = decode(&slots.read(slot)?)
                && newest.as_ref().is_none_or(|(best, _)| seq > *best)
            {
                newest = Some((seq, payload));
            }
        }
        let (seq, state) = match newest {
            Some((seq, payload)) => (seq, Some(serde_json::from_slice(&payload)?)),
            None => (0, None),
        };
        Ok((Self { slots, seq }, state))
    }

    pub fn save<T: Serialize>(&mut self, state: &T) -> io::Result<()> {
        let payload = serde_json::to_vec(state)?;
        let len = u32::try_from(payload.len()).map_err(io::Error::other)?;
        if payload.len() + HEADER > SLOT_SIZE {
            return Err(io::Error::other("journal entry is too large"));
        }
        let seq = self.seq + 1;
        let mut data = Vec::with_capacity(HEADER + payload.len());
        data.extend_from_slice(MAGIC);
        data.extend_from_slice(&seq.to_le_bytes());
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&checksum(seq, &payload).to_le_bytes());
        data.extend_from_slice(&payload);
        self.slots.write(seq % 2, &data)?;
        self.seq = seq;
        Ok(())
    }
}

fn checksum(seq: u64, payload: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(&seq.to_le_bytes());
    h.update(payload);
    h.finalize()
}

/// Returns the sequence number and payload of a complete, undamaged slot.
pub fn decode(slot: &[u8]) -> Option<(u64, Vec<u8>)> {
    if slot.get(..8)? != MAGIC {
        return None;
    }
    let seq = u64::from_le_bytes(slot.get(8..16)?.try_into().ok()?);
    let len = u32::from_le_bytes(slot.get(16..20)?.try_into().ok()?) as usize;
    let crc = u32::from_le_bytes(slot.get(20..24)?.try_into().ok()?);
    let payload = slot.get(HEADER..HEADER.checked_add(len)?)?;
    (checksum(seq, payload) == crc).then(|| (seq, payload.to_vec()))
}

/// Slots in one preallocated file.
pub struct FileSlots(std::fs::File);

impl FileSlots {
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)] // one user at a time
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        let file = options.open(path)?;
        if file.metadata()?.len() != 2 * SLOT_SIZE as u64 {
            file.set_len(2 * SLOT_SIZE as u64)?;
            file.sync_all()?;
        }
        Ok(Self(file))
    }
}

impl Slots for FileSlots {
    fn read(&mut self, slot: u64) -> io::Result<Vec<u8>> {
        use std::io::{Read, Seek};
        let mut data = vec![0; SLOT_SIZE];
        self.0.seek(io::SeekFrom::Start(slot * SLOT_SIZE as u64))?;
        self.0.read_exact(&mut data)?;
        Ok(data)
    }

    fn write(&mut self, slot: u64, data: &[u8]) -> io::Result<()> {
        use std::io::{Seek, Write};
        self.0.seek(io::SeekFrom::Start(slot * SLOT_SIZE as u64))?;
        self.0.write_all(data)?;
        self.0.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn file_round_trip_survives_a_damaged_slot() {
        let path = std::env::temp_dir().join(format!("partslide-journal-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (mut j, state) = Journal::open::<String>(FileSlots::open(&path).unwrap()).unwrap();
        assert_eq!(state, None);
        for s in ["one", "two", "three"] {
            j.save(&s).unwrap();
        }
        drop(j);
        let (mut j, state) = Journal::open::<String>(FileSlots::open(&path).unwrap()).unwrap();
        assert_eq!(state.as_deref(), Some("three"));
        j.slots.write(1, b"PSLIDE01 torn write").unwrap(); // "three" had an odd sequence number
        drop(j);
        let (j, state) = Journal::open::<String>(FileSlots::open(&path).unwrap()).unwrap();
        assert_eq!(state.as_deref(), Some("two"));
        drop(j);
        std::fs::remove_file(&path).unwrap();
    }

    proptest! {
        #[test]
        fn decode_never_panics(mut b in proptest::collection::vec(any::<u8>(), 0..200), magic: bool) {
            if magic && b.len() >= 8 { b[..8].copy_from_slice(MAGIC); }
            let _ = decode(&b);
        }
    }
}
