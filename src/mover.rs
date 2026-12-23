//! Moves one partition along its disk, in place, so that a crash at any moment is recoverable.
//!
//! 1. **Seal.** Save the first and last sector in the journal, overwrite them on disk with a
//!    marker, and give the whole area (old and new place together) one table entry of our own
//!    type. From here on no system sees a file system there, so nothing mounts or "repairs" it.
//! 2. **Copy** in batches no larger than the distance moved, starting at the leading end. A
//!    batch then never overwrites its own source, only sources of batches already recorded as
//!    done. Each batch is flushed and read back before the journal records it, so repeating the
//!    batch that was running when the power went is always safe.
//! 3. **Finish.** Write the two saved sectors at the new place and set the final table entry.

use crate::layout::{Entry, Guid, TYPE_MOVING, Table};
use crate::ntfs;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

pub const BATCH: u64 = 32 << 20;

/// No automatic drive letter, hidden, read-only, and "required": diskpart will not delete it.
const MOVING_ATTRS: u64 = 1 << 63 | 1 << 62 | 1 << 60 | 1;

/// What a move needs from a disk. Offsets are absolute and sector aligned.
pub trait Disk {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write(&mut self, at: u64, buf: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
    fn table(&mut self) -> io::Result<Table>;
    fn set_table(&mut self, table: &Table) -> io::Result<()>;
    /// Gains exclusive use of the volume in this partition until the next `set_table`.
    fn claim(&mut self, entry: &Entry) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Seal,
    Copy,
    Finish,
    Undo,
}

/// Everything needed to continue a move. This is what the journal stores.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Move {
    pub from: Entry,
    pub to: u64,
    pub phase: Phase,
    /// Bytes copied, verified and safe, counted from the leading end.
    pub done: u64,
    batch: u64,
    sector: u64,
    temp_id: Guid,
    head: Vec<u8>,
    tail: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Checking,
    Copying,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Paused,
}

#[derive(Debug)]
pub enum Error {
    Io(&'static str, io::Error),
    /// The disk is not in a state this move can start from or continue from.
    State(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(what, e) => write!(f, "{what}: {e}"),
            Error::State(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

fn io_as<T>(what: &'static str, r: io::Result<T>) -> Result<T> {
    r.map_err(|e| Error::Io(what, e))
}

fn state<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::State(message.into()))
}

impl Move {
    pub fn new(table: &Table, id: Guid, to: u64, temp_id: Guid, max_batch: u64) -> Result<Self> {
        let from = table.get(id).ok_or_else(|| Error::State(format!("partition {id} not found")))?.clone();
        let sector = table.sector;
        let batch = max_batch.min(from.start.abs_diff(to)) / sector * sector;
        if batch == 0 || !to.is_multiple_of(sector) || from.len < 2 * sector || table.get(temp_id).is_some() {
            return state("this move is not possible");
        }
        let mv = Self { from, to, phase: Phase::Seal, done: 0, batch, sector, temp_id, head: vec![], tail: vec![] };
        for entry in [mv.moving(), mv.target()] {
            table.with(id, entry).map_err(Error::State)?;
        }
        Ok(mv)
    }

    pub fn target(&self) -> Entry {
        Entry { start: self.to, ..self.from.clone() }
    }

    /// The temporary entry covering the old and the new place.
    fn moving(&self) -> Entry {
        let start = self.from.start.min(self.to);
        Entry {
            id: self.temp_id,
            kind: TYPE_MOVING,
            attrs: MOVING_ATTRS,
            name: "PartSlide: move in progress".into(),
            start,
            len: self.from.start.max(self.to) - start + self.from.len,
        }
    }

    fn distance(&self) -> u64 {
        self.from.start.abs_diff(self.to)
    }

    /// True while the original data is still complete, so the move can be taken back.
    pub fn can_undo(&self) -> bool {
        match self.phase {
            Phase::Seal | Phase::Undo => true,
            Phase::Copy => self.done + self.batch <= self.distance(),
            Phase::Finish => false,
        }
    }

    pub fn undo(&mut self) -> Result<()> {
        if !self.can_undo() {
            return state("too much has been moved to go back; the move can only be finished");
        }
        self.phase = Phase::Undo;
        Ok(())
    }

    fn marker(&self) -> Vec<u8> {
        let text = format!(
            "PartSlide is moving the partition that belongs here. Do not format or delete it. \
             Start PartSlide on this PC to finish the move. Job {}\r\n",
            self.temp_id
        );
        let mut sector = text.into_bytes();
        sector.resize(self.sector as usize, 0);
        sector
    }

    /// Runs or continues the move. `save` must make the state durable before it returns.
    pub fn run(
        &mut self,
        disk: &mut dyn Disk,
        save: &mut dyn FnMut(&Move) -> io::Result<()>,
        progress: &mut dyn FnMut(Stage, u64, u64),
        cancel: &AtomicBool,
    ) -> Result<Outcome> {
        let mut save = |mv: &Move| io_as("cannot write the journal", save(mv));
        if self.phase == Phase::Seal {
            if !self.seal(disk, &mut save, progress, cancel)? {
                return Ok(Outcome::Paused);
            }
            self.phase = Phase::Copy;
            save(self)?;
        }
        if self.phase == Phase::Copy {
            if !self.copy(disk, &mut save, progress, cancel)? {
                return Ok(Outcome::Paused);
            }
            self.phase = Phase::Finish;
            save(self)?;
        }
        let end = if self.phase == Phase::Undo { self.from.clone() } else { self.target() };
        self.settle(disk, &end)?;
        Ok(Outcome::Done)
    }

    fn seal(
        &mut self,
        disk: &mut dyn Disk,
        save: &mut dyn FnMut(&Move) -> Result<()>,
        progress: &mut dyn FnMut(Stage, u64, u64),
        cancel: &AtomicBool,
    ) -> Result<bool> {
        let table = io_as("cannot read the partition table", disk.table())?;
        if table.get(self.temp_id) == Some(&self.moving()) {
            return Ok(true);
        }
        if table.get(self.from.id) != Some(&self.from) {
            return state("the partition layout changed since the move was planned");
        }
        io_as("the volume is in use, close every program that has files open on it", disk.claim(&self.from))?;
        // A sector that cannot be read must be found now, not halfway through.
        let mut buf = vec![0; self.batch as usize];
        let mut at = 0;
        while at < self.from.len {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let n = self.batch.min(self.from.len - at);
            io_as("the partition has unreadable sectors", disk.read(self.from.start + at, &mut buf[..n as usize]))?;
            at += n;
            progress(Stage::Checking, at, self.from.len);
        }
        // After a crash in this phase one of the sectors may already hold the marker, and then
        // the journal has the original. Otherwise the disk is right: the volume may have been used.
        let marker = self.marker();
        let mut sector = vec![0; self.sector as usize];
        for (at, saved) in [(self.from.start, &mut self.head), (self.from.end() - self.sector, &mut self.tail)] {
            io_as("cannot read the boot sector", disk.read(at, &mut sector))?;
            if sector != marker {
                saved.clone_from(&sector);
            } else if saved.len() != marker.len() {
                return state("the journal does not hold the original boot sector");
            }
        }
        save(self)?;
        let moving = self.moving();
        for at in [moving.start, moving.end() - self.sector] {
            io_as("cannot write the marker", disk.write(at, &marker))?;
        }
        io_as("cannot flush the disk", disk.flush())?;
        self.set_entry(disk, &table, self.from.id, moving)?;
        Ok(true)
    }

    fn copy(
        &mut self,
        disk: &mut dyn Disk,
        save: &mut dyn FnMut(&Move) -> Result<()>,
        progress: &mut dyn FnMut(Stage, u64, u64),
        cancel: &AtomicBool,
    ) -> Result<bool> {
        let table = io_as("cannot read the partition table", disk.table())?;
        if table.get(self.temp_id) != Some(&self.moving()) {
            return state("the partition layout changed during the move");
        }
        let len = self.from.len;
        if self.batch == 0 || self.batch > self.distance() || self.done > len {
            return state("the journal is not consistent");
        }
        let marker = self.marker();
        let sector = marker.len();
        let mut data = vec![0; self.batch as usize];
        let mut check = vec![0; self.batch as usize];
        while self.done < len {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let n = self.batch.min(len - self.done);
            let at = if self.to > self.from.start { len - self.done - n } else { self.done };
            let (data, check) = (&mut data[..n as usize], &mut check[..n as usize]);
            io_as("cannot read the partition", disk.read(self.from.start + at, data))?;
            if at == 0 {
                data[..sector].copy_from_slice(&marker);
            }
            if at + n == len {
                data[n as usize - sector..].copy_from_slice(&marker);
            }
            io_as("cannot write the partition", disk.write(self.to + at, data))?;
            io_as("cannot flush the disk", disk.flush())?;
            io_as("cannot read back the copy", disk.read(self.to + at, check))?;
            if data != check {
                return state("the disk returned different data than was written; it may be failing");
            }
            self.done += n;
            save(self)?;
            progress(Stage::Copying, self.done, len);
        }
        Ok(true)
    }

    /// Puts the boot sectors in place and gives the partition its final (or original) entry.
    fn settle(&self, disk: &mut dyn Disk, end: &Entry) -> Result<()> {
        let table = io_as("cannot read the partition table", disk.table())?;
        let old = if table.get(self.temp_id).is_some() {
            self.temp_id
        } else if self.phase == Phase::Undo && table.get(end.id) == Some(end) {
            io_as("the volume is in use", disk.claim(end))?;
            end.id
        } else if table.get(end.id) == Some(end) {
            return Ok(()); // the crash came after the last step
        } else {
            return state("the partition layout changed during the move");
        };
        if self.head.len() as u64 == self.sector && self.tail.len() as u64 == self.sector {
            for (at, saved) in [(end.start, &self.head), (end.end() - self.sector, &self.tail)] {
                let mut boot = saved.clone();
                if end.start != self.from.start {
                    ntfs::set_start(&mut boot, end.start);
                }
                let mut check = vec![0; boot.len()];
                io_as("cannot write the boot sector", disk.write(at, &boot))?;
                io_as("cannot flush the disk", disk.flush())?;
                io_as("cannot read back the boot sector", disk.read(at, &mut check))?;
                if boot != check {
                    return state("the boot sector did not read back correctly");
                }
            }
        } else if old == self.temp_id {
            return state("the journal does not hold the original boot sector");
        }
        self.set_entry(disk, &table, old, end.clone())
    }

    fn set_entry(&self, disk: &mut dyn Disk, table: &Table, old: Guid, new: Entry) -> Result<()> {
        let table = table.with(old, new).map_err(Error::State)?;
        io_as("cannot write the partition table", disk.set_table(&table))?;
        io_as("cannot flush the disk", disk.flush())?;
        if io_as("cannot read the partition table", disk.table())? != table {
            return state("Windows did not store the partition table as requested");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{Journal, Slots};
    use crate::layout::TYPE_BASIC;
    use proptest::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const S: usize = 512;

    /// A disk and a journal that share one power switch.
    #[derive(Clone)]
    struct Sim {
        /// What is really on the platter, and what a reader sees (platter plus write cache).
        disk: Vec<u8>,
        seen: Vec<u8>,
        dirty: std::collections::BTreeSet<usize>,
        table: Table,
        seen_table: Table,
        slots: [Vec<u8>; 2],
        /// Operations left until the power fails.
        fuse: Option<usize>,
        ops: usize,
        rng: u64,
        /// Sectors that a move may write.
        allowed: std::ops::Range<usize>,
    }

    impl Sim {
        fn rand(&mut self) -> u64 {
            self.rng = self.rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.rng >> 33
        }

        /// Counts one operation; returns true if the power fails during it.
        fn tick(&mut self) -> bool {
            self.ops += 1;
            match &mut self.fuse {
                Some(0) => true,
                Some(n) => {
                    *n -= 1;
                    *n == 0
                }
                None => false,
            }
        }

        /// Power failure: every unflushed sector (and table change) independently survives or not.
        fn crash(&mut self) -> io::Error {
            self.fuse = Some(0);
            for s in std::mem::take(&mut self.dirty) {
                if self.rand().is_multiple_of(2) {
                    self.disk[s * S..][..S].copy_from_slice(&self.seen[s * S..][..S]);
                }
            }
            if self.rand().is_multiple_of(2) {
                self.table = self.seen_table.clone();
            }
            io::Error::other("power failure")
        }

        fn reboot(&mut self) {
            self.fuse = None;
            self.seen.clone_from(&self.disk);
            self.seen_table = self.table.clone();
        }
    }

    struct SimDisk(Rc<RefCell<Sim>>);
    struct SimSlots(Rc<RefCell<Sim>>);

    impl Disk for SimDisk {
        fn read(&mut self, at: u64, buf: &mut [u8]) -> io::Result<()> {
            let s = self.0.borrow();
            if s.fuse == Some(0) {
                return Err(io::Error::other("no power"));
            }
            buf.copy_from_slice(&s.seen[at as usize..][..buf.len()]);
            Ok(())
        }

        fn write(&mut self, at: u64, buf: &[u8]) -> io::Result<()> {
            let mut s = self.0.borrow_mut();
            let at = at as usize;
            assert!(at.is_multiple_of(S) && buf.len().is_multiple_of(S));
            assert!(s.allowed.contains(&at) && at + buf.len() <= s.allowed.end, "write outside the move");
            s.seen[at..at + buf.len()].copy_from_slice(buf);
            s.dirty.extend(at / S..(at + buf.len()) / S);
            if s.tick() { Err(s.crash()) } else { Ok(()) }
        }

        fn flush(&mut self) -> io::Result<()> {
            let mut s = self.0.borrow_mut();
            if s.tick() {
                return Err(s.crash());
            }
            for i in std::mem::take(&mut s.dirty) {
                let sector: [u8; S] = s.seen[i * S..][..S].try_into().unwrap();
                s.disk[i * S..][..S].copy_from_slice(&sector);
            }
            s.table = s.seen_table.clone();
            Ok(())
        }

        fn table(&mut self) -> io::Result<Table> {
            Ok(self.0.borrow().seen_table.clone())
        }

        fn set_table(&mut self, table: &Table) -> io::Result<()> {
            let mut s = self.0.borrow_mut();
            table.check().unwrap();
            s.seen_table = table.clone();
            if s.tick() { Err(s.crash()) } else { Ok(()) }
        }

        fn claim(&mut self, _: &Entry) -> io::Result<()> {
            Ok(())
        }
    }

    impl Slots for SimSlots {
        fn read(&mut self, slot: u64) -> io::Result<Vec<u8>> {
            Ok(self.0.borrow().slots[slot as usize].clone())
        }

        fn write(&mut self, slot: u64, data: &[u8]) -> io::Result<()> {
            let mut s = self.0.borrow_mut();
            let crash = s.tick();
            let keep = if crash { s.rand() as usize % (data.len() + 1) } else { data.len() };
            let old = &mut s.slots[slot as usize];
            if old.len() < data.len() {
                old.resize(data.len(), 0);
            }
            old[..keep].copy_from_slice(&data[..keep]);
            if crash { Err(s.crash()) } else { Ok(()) }
        }
    }

    const ID: Guid = Guid([2; 16]);
    const TEMP: Guid = Guid([7; 16]);

    /// Neighbour, partition of `len` sectors, free room of `room` sectors on both sides, neighbour.
    fn sim(len: usize, room: usize, seed: u64) -> Sim {
        let e = |n: u8, start: usize, len: usize| Entry {
            id: Guid([n; 16]),
            kind: TYPE_BASIC,
            attrs: 0,
            name: format!("p{n}"),
            start: (start * S) as u64,
            len: (len * S) as u64,
        };
        let total = 16 + room + len + room + 16;
        let entries = vec![e(1, 8, 8), e(2, 16 + room, len), e(3, 16 + room * 2 + len, 8)];
        let table =
            Table { disk_id: Guid([9; 16]), sector: S as u64, usable: (4096, ((total - 8) * S) as u64), entries };
        table.check().unwrap();
        let mut s = Sim {
            disk: vec![0; total * S],
            seen: vec![],
            dirty: Default::default(),
            seen_table: table.clone(),
            table,
            slots: [vec![], vec![]],
            fuse: None,
            ops: 0,
            rng: seed | 1,
            allowed: 16 * S..(16 + room * 2 + len) * S,
        };
        for i in 0..s.disk.len() {
            s.disk[i] = s.rand() as u8;
        }
        let boot = ntfs::sample(S as u16, len as u64 - 1);
        for at in [16 + room, 16 + room + len - 1] {
            s.disk[at * S..][..S].copy_from_slice(&boot);
        }
        s.seen.clone_from(&s.disk);
        s
    }

    /// One session of the program: open the journal, continue or start the move.
    fn session(sim: &Rc<RefCell<Sim>>, to: u64, batch: u64, undo: bool) -> std::result::Result<Outcome, String> {
        let mut disk = SimDisk(sim.clone());
        let (journal, saved) = Journal::open::<Option<Move>>(SimSlots(sim.clone())).map_err(|e| e.to_string())?;
        let journal = RefCell::new(journal);
        let mut mv = match saved.flatten() {
            Some(mv) => mv,
            None => Move::new(&disk.table().unwrap(), ID, to, TEMP, batch).map_err(|e| e.to_string())?,
        };
        if undo && mv.can_undo() {
            mv.undo().unwrap();
            journal.borrow_mut().save(&Some(&mv)).map_err(|e| e.to_string())?;
        }
        mv.run(&mut disk, &mut |m| journal.borrow_mut().save(&Some(m)), &mut |_, _, _| {}, &AtomicBool::new(false))
            .map_err(|e| e.to_string())
    }

    fn assert_moved(before: &Sim, after: &Sim, to: u64) {
        let from = before.table.get(ID).unwrap();
        let at = after.table.get(ID).expect("the partition is back in the table");
        assert_eq!((at.start, at.len, after.table.entries.len()), (to, from.len, 3));
        assert_eq!(at.kind, TYPE_BASIC);
        let mut expect = before.disk[from.start as usize..from.end() as usize].to_vec();
        let last = expect.len() - S;
        if to != from.start {
            ntfs::set_start(&mut expect[..S], to);
            ntfs::set_start(&mut expect[last..], to);
        }
        assert!(expect == after.disk[to as usize..][..expect.len()], "partition contents changed");
        let a = &before.allowed;
        assert!(before.disk[..a.start] == after.disk[..a.start], "left neighbour changed");
        assert!(before.disk[a.end..] == after.disk[a.end..], "right neighbour changed");
    }

    /// Fails the power at every operation in turn, then again during recovery, then finishes.
    fn crash_everywhere(len: usize, room: usize, to: i64, batch: usize, seed: u64, undo: bool) {
        let start = sim(len, room, seed);
        let to = (start.table.get(ID).unwrap().start as i64 + to * S as i64) as u64;
        let batch = (batch * S) as u64;
        let clean = Rc::new(RefCell::new(start.clone()));
        assert_eq!(session(&clean, to, batch, false), Ok(Outcome::Done));
        clean.borrow_mut().reboot();
        assert_moved(&start, &clean.borrow(), to);
        let ops = clean.borrow().ops;
        for first in 1..=ops {
            let mut s = start.clone();
            s.fuse = Some(first);
            s.rng ^= (first as u64) << 20;
            let s = Rc::new(RefCell::new(s));
            assert!(session(&s, to, batch, false).is_err());
            for second in [first % 7 + 1, first % 3 + 1] {
                s.borrow_mut().reboot();
                s.borrow_mut().fuse = Some(second);
                let _ = session(&s, to, batch, undo);
            }
            s.borrow_mut().reboot();
            let r = session(&s, to, batch, undo);
            s.borrow_mut().reboot();
            let s = s.borrow();
            let at = s.table.get(ID).map(|e| e.start);
            assert!(undo || r == Ok(Outcome::Done), "crash at {first}/{ops}: {r:?}");
            assert!(at == Some(to) || undo && at == Some(start.table.get(ID).unwrap().start), "at {at:?}: {r:?}");
            assert_moved(&start, &s, at.unwrap());
        }
    }

    #[test]
    fn survives_a_crash_at_every_operation() {
        for to in [-24, -5, -1, 1, 5, 24] {
            crash_everywhere(40, 24, to, 8, 1, false);
        }
    }

    #[test]
    fn a_move_past_its_own_length_works() {
        crash_everywhere(10, 30, 30, 4, 3, false);
        crash_everywhere(10, 30, -30, 64, 4, false);
    }

    #[test]
    fn undo_restores_the_original_from_every_early_crash() {
        for to in [-24, 24] {
            crash_everywhere(40, 24, to, 8, 5, true);
        }
    }

    #[test]
    fn refuses_overlap_with_a_neighbour() {
        let s = sim(40, 8, 1);
        let start = s.table.get(ID).unwrap().start;
        for to in [start + 9 * S as u64, start - 9 * S as u64, start, start + 100] {
            assert!(Move::new(&s.table, ID, to, TEMP, BATCH).is_err());
        }
    }

    #[test]
    fn stops_if_the_layout_is_not_the_planned_one() {
        let s = Rc::new(RefCell::new(sim(40, 8, 1)));
        let mut disk = SimDisk(s.clone());
        let start = disk.table().unwrap().get(ID).unwrap().start;
        let mut mv = Move::new(&disk.table().unwrap(), ID, start + 512, TEMP, BATCH).unwrap();
        s.borrow_mut().seen_table.entries[1].len -= 512;
        let r = mv.run(&mut disk, &mut |_| Ok(()), &mut |_, _, _| {}, &AtomicBool::new(false));
        assert!(matches!(r, Err(Error::State(_))));
        assert_eq!(s.borrow().ops, 0, "nothing may be written");
    }

    #[test]
    fn a_disk_that_lies_is_caught() {
        struct Liar(SimDisk);
        impl Disk for Liar {
            fn read(&mut self, at: u64, buf: &mut [u8]) -> io::Result<()> {
                self.0.read(at, buf)
            }
            fn write(&mut self, at: u64, buf: &[u8]) -> io::Result<()> {
                let mut bad = buf.to_vec();
                if bad.len() > 2 * S {
                    bad[S + 3] ^= 4;
                }
                self.0.write(at, &bad)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.flush()
            }
            fn table(&mut self) -> io::Result<Table> {
                self.0.table()
            }
            fn set_table(&mut self, t: &Table) -> io::Result<()> {
                self.0.set_table(t)
            }
            fn claim(&mut self, e: &Entry) -> io::Result<()> {
                self.0.claim(e)
            }
        }
        let mut disk = Liar(SimDisk(Rc::new(RefCell::new(sim(40, 24, 1)))));
        let table = disk.table().unwrap();
        let mut mv = Move::new(&table, ID, table.get(ID).unwrap().start + 24 * 512, TEMP, 8 * 512).unwrap();
        let r = mv.run(&mut disk, &mut |_| Ok(()), &mut |_, _, _| {}, &AtomicBool::new(false));
        assert!(matches!(r, Err(Error::State(_))) && mv.done == 0);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn random_moves_survive_crashes(len in 2usize..60, room in 1usize..40, pick in 1i64..40, left: bool,
                                        batch in 1usize..20, seed: u64, undo: bool) {
            let d = pick.min(room as i64);
            crash_everywhere(len, room, if left { -d } else { d }, batch, seed, undo);
        }
    }
}
