//! Turns "give 20 GB from D: to C:" into an ordered list of steps, or explains why not.

use crate::layout::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Everything is moved and sized in whole MiB, which keeps partitions aligned.
pub const ALIGN: u64 = MIB;
/// Smaller amounts are not worth the risk, and make moves slow (a batch is at most the distance).
pub const MIN_AMOUNT: u64 = 64 * MIB;

/// What is known about the volume inside a partition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    /// `\\?\Volume{...}` without the trailing backslash.
    pub path: String,
    pub letter: Option<char>,
    pub label: String,
    pub fs: String,
    pub free: u64,
    pub bitlocker: bool,
    pub dirty: bool,
    /// The running Windows lives here.
    pub windows: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskInfo {
    pub number: u32,
    pub model: String,
    pub len: u64,
    /// A file-backed (VHD or VHDX) disk.
    pub is_virtual: bool,
    /// Why this disk may not be changed at all, if so.
    pub blocked: Option<String>,
    pub table: Option<Table>,
    pub volumes: HashMap<Guid, Volume>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Partition(Guid),
    /// Unallocated space, named by where it starts.
    Gap(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Shrink { id: Guid, len: u64 },
    Move { id: Guid, to: u64 },
    Grow { id: Guid, len: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// The table after every step; `tables[0]` is the starting point.
    pub tables: Vec<Table>,
    pub amount: u64,
}

impl Step {
    pub fn id(&self) -> Guid {
        match self {
            Step::Shrink { id, .. } | Step::Move { id, .. } | Step::Grow { id, .. } => *id,
        }
    }

    pub fn apply(&self, table: &Table) -> Result<Table, String> {
        let mut e = table.get(self.id()).ok_or("the partition is gone")?.clone();
        match self {
            Step::Shrink { len, .. } | Step::Grow { len, .. } => e.len = *len,
            Step::Move { to, .. } => e.start = *to,
        }
        table.with(e.id, e)
    }
}

impl DiskInfo {
    /// "D: (Data)" or a description for partitions without a letter.
    pub fn name_of(&self, id: Guid) -> String {
        let kind = self.table.as_ref().and_then(|t| t.get(id)).map(|e| e.kind);
        match (self.volumes.get(&id), kind) {
            (Some(Volume { letter: Some(l), label, .. }), _) if label.is_empty() => format!("{l}:"),
            (Some(Volume { letter: Some(l), label, .. }), _) => format!("{l}: ({label})"),
            (_, Some(TYPE_EFI)) => "EFI system partition".into(),
            (_, Some(TYPE_MSR)) => "Microsoft reserved partition".into(),
            (_, Some(TYPE_RECOVERY)) => "recovery partition".into(),
            (_, Some(TYPE_MOVING)) => "unfinished PartSlide move".into(),
            (Some(Volume { label, .. }), _) if !label.is_empty() => format!("partition \"{label}\""),
            _ => "partition without a drive letter".into(),
        }
    }

    pub fn has_windows(&self) -> bool {
        self.volumes.values().any(|v| v.windows)
    }

    /// Why this partition can neither be resized nor moved, if so.
    fn unusable(&self, e: &Entry) -> Option<String> {
        let name = self.name_of(e.id);
        let v = self.volumes.get(&e.id);
        Some(match (e.kind, v) {
            (TYPE_EFI, _) => format!("the {name} holds the boot files; the firmware remembers where it is"),
            (TYPE_MSR, _) => format!("the {name} belongs to Windows and is left alone"),
            (TYPE_BASIC | TYPE_RECOVERY, Some(v)) if v.bitlocker => {
                format!("{name} is protected by BitLocker; decrypt it first")
            }
            (TYPE_BASIC | TYPE_RECOVERY, Some(v)) if v.fs != "NTFS" => {
                let fs = if v.fs.is_empty() { "an unknown file system" } else { &v.fs };
                format!("{name} uses {fs}; only NTFS is supported")
            }
            (TYPE_BASIC | TYPE_RECOVERY, Some(v)) if v.dirty => {
                format!("{name} is marked as damaged; run chkdsk with /f on it first")
            }
            (TYPE_BASIC | TYPE_RECOVERY, Some(_)) => return None,
            _ => format!("the {name} is of a type PartSlide does not know"),
        })
    }

    pub fn why_not_resize(&self, e: &Entry) -> Option<String> {
        if e.kind == TYPE_RECOVERY {
            return Some("a recovery partition is not resized".into());
        }
        self.unusable(e)
    }

    pub fn why_not_move(&self, e: &Entry) -> Option<String> {
        let name = self.name_of(e.id);
        if self.volumes.get(&e.id).is_some_and(|v| v.windows) {
            return Some(format!("{name} holds the running Windows and cannot be moved while it runs"));
        }
        if e.kind == TYPE_RECOVERY && self.has_windows() {
            return Some(format!(
                "the {name} is in the way, and moving the one this Windows uses is not supported yet"
            ));
        }
        self.unusable(e)
            .or_else(|| (!e.start.is_multiple_of(ALIGN)).then(|| format!("{name} does not start on a 1 MB boundary")))
    }

    /// Plans moving `amount` bytes (rounded down to whole MiB) from `source` to `receiver`.
    pub fn plan(&self, source: Source, receiver: Guid, amount: u64) -> Result<Plan, String> {
        if let Some(why) = &self.blocked {
            return Err(why.clone());
        }
        let table = self.table.as_ref().ok_or("this disk has no partition table PartSlide can use")?;
        table.check()?;
        let amount = amount / ALIGN * ALIGN;
        if amount < MIN_AMOUNT {
            return Err(format!("choose at least {}", human(MIN_AMOUNT)));
        }
        let to = table.index(receiver).ok_or("the receiving partition is gone")?;
        if let Some(why) = self.why_not_resize(&table.entries[to]) {
            return Err(why);
        }
        let mut steps = Vec::new();
        // Entries in `passed` lie between the source and the receiver and have to move over.
        // `ahead` tells whether the free space lies after the receiver.
        let (ahead, passed) = match source {
            Source::Partition(id) => {
                let from = table.index(id).ok_or("the source partition is gone")?;
                if from == to {
                    return Err("choose two different partitions".into());
                }
                let e = &table.entries[from];
                if let Some(why) = self.why_not_resize(e) {
                    return Err(why);
                }
                let free = self.volumes.get(&id).map_or(0, |v| v.free);
                if amount >= free.min(e.len) {
                    return Err(format!("{} has only {} free", self.name_of(id), human(free)));
                }
                steps.push(Step::Shrink { id, len: e.len - amount });
                // The space appears at the end of the source, so a source behind the receiver
                // has to slide over as well.
                if from > to { (true, to + 1..from + 1) } else { (false, from + 1..to) }
            }
            Source::Gap(start) => {
                let (_, len) = *table.gaps().iter().find(|g| g.0 == start).ok_or("the unallocated space is gone")?;
                let slack = start.next_multiple_of(ALIGN) - start;
                if amount > len.saturating_sub(slack) {
                    return Err(format!("the unallocated space is only {}", human(len)));
                }
                let next = table.entries.partition_point(|e| e.start < start);
                if next > to { (true, to + 1..next) } else { (false, next..to) }
            }
        };
        let passed = &table.entries[passed];
        if ahead {
            steps.extend(passed.iter().rev().map(|e| Step::Move { id: e.id, to: e.start + amount }));
        } else {
            let passed = passed.iter().chain([&table.entries[to]]);
            steps.extend(passed.map(|e| Step::Move { id: e.id, to: e.start - amount }));
        }
        steps.push(Step::Grow { id: receiver, len: table.entries[to].len + amount });

        let mut tables = vec![table.clone()];
        for step in &steps {
            if let Step::Move { id, .. } = step
                && let Some(why) = table.get(*id).and_then(|e| self.why_not_move(e))
            {
                return Err(why);
            }
            let next = step.apply(tables.last().unwrap_or(table))?;
            tables.push(next);
        }
        Ok(Plan { steps, tables, amount })
    }

    /// One sentence per step, for the preview.
    pub fn describe(&self, plan: &Plan) -> Vec<String> {
        let line = |(step, before): (&Step, &Table)| {
            let name = self.name_of(step.id());
            let old = before.get(step.id());
            match step {
                Step::Shrink { len, .. } => {
                    format!("Shrink {name} from {} to {}", human(old.map_or(0, |e| e.len)), human(*len))
                }
                Step::Grow { len, .. } => {
                    format!("Grow {name} from {} to {}", human(old.map_or(0, |e| e.len)), human(*len))
                }
                Step::Move { to, .. } => format!(
                    "Move {name} by {} to the {} (copies {})",
                    human(plan.amount),
                    if old.is_some_and(|e| e.start < *to) { "right" } else { "left" },
                    human(old.map_or(0, |e| e.len)),
                ),
            }
        };
        plan.steps.iter().zip(&plan.tables).map(line).collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    pub fn id(n: u8) -> Guid {
        Guid([n; 16])
    }

    /// Partitions as `(kind, gap before in MiB, length in MiB)`; ids count from 1.
    pub fn disk(parts: &[(Guid, u64, u64)]) -> DiskInfo {
        let mut at = MIB;
        let mut volumes = HashMap::new();
        let mut entries = Vec::new();
        for (i, (kind, gap, len)) in parts.iter().enumerate() {
            let id = id(i as u8 + 1);
            entries.push(Entry {
                id,
                kind: *kind,
                attrs: 0,
                name: String::new(),
                start: at + gap * MIB,
                len: len * MIB,
            });
            at += (gap + len) * MIB;
            if *kind != TYPE_MSR {
                let letter = (*kind == TYPE_BASIC).then_some((b'C' + i as u8) as char);
                volumes.insert(id, Volume { letter, fs: "NTFS".into(), free: len * MIB / 2, ..Default::default() });
            }
        }
        let table = Table { disk_id: id(99), sector: 512, usable: (MIB, at + 100 * GIB), entries };
        DiskInfo { len: at + 101 * GIB, table: Some(table), volumes, ..Default::default() }
    }

    const B: Guid = TYPE_BASIC;

    #[test]
    fn neighbour_on_the_right_shrinks_and_slides() {
        let d = disk(&[(B, 0, 1000), (B, 0, 2000)]);
        let p = d.plan(Source::Partition(id(2)), id(1), 500 * MIB).unwrap();
        assert_eq!(
            p.steps,
            [
                Step::Shrink { id: id(2), len: 1500 * MIB },
                Step::Move { id: id(2), to: 1501 * MIB },
                Step::Grow { id: id(1), len: 1500 * MIB },
            ]
        );
        assert_eq!(d.describe(&p)[1], "Move D: by 500 MB to the right (copies 1.5 GB)");
    }

    #[test]
    fn partitions_in_between_move_too() {
        let d = disk(&[(B, 0, 1000), (TYPE_RECOVERY, 0, 600), (B, 0, 2000)]);
        let right = d.plan(Source::Partition(id(3)), id(1), 500 * MIB).unwrap();
        let ids: Vec<_> = right.steps.iter().map(Step::id).collect();
        assert_eq!(ids, [id(3), id(3), id(2), id(1)]);
        let left = d.plan(Source::Partition(id(1)), id(3), 100 * MIB).unwrap();
        let ids: Vec<_> = left.steps.iter().map(Step::id).collect();
        assert_eq!(ids, [id(1), id(2), id(3), id(3)]);
    }

    #[test]
    fn unallocated_space_can_be_given_away() {
        let d = disk(&[(B, 0, 1000), (B, 300, 1000)]);
        let gap = Source::Gap(1001 * MIB);
        assert_eq!(d.plan(gap, id(1), 300 * MIB).unwrap().steps, [Step::Grow { id: id(1), len: 1300 * MIB }]);
        assert_eq!(d.plan(gap, id(2), 300 * MIB).unwrap().steps.len(), 2);
        assert!(d.plan(gap, id(1), 301 * MIB).is_err());
    }

    #[test]
    fn refuses_what_it_cannot_do_safely() {
        let ask = |d: &DiskInfo| d.plan(Source::Partition(id(3)), id(1), 100 * MIB).unwrap_err();
        let base = disk(&[(B, 0, 1000), (B, 0, 600), (B, 0, 2000)]);
        assert!(base.plan(Source::Partition(id(3)), id(1), 100 * MIB).is_ok());
        assert!(base.plan(Source::Partition(id(3)), id(1), 1500 * MIB).unwrap_err().contains("free"));
        assert!(base.plan(Source::Partition(id(1)), id(1), 100 * MIB).is_err());
        assert!(base.plan(Source::Partition(id(3)), id(1), MIB).is_err());
        for (kind, word) in [(TYPE_EFI, "boot files"), (TYPE_MSR, "left alone"), (Guid([5; 16]), "does not know")] {
            assert!(ask(&disk(&[(B, 0, 1000), (kind, 0, 100), (B, 0, 2000)])).contains(word));
        }
        type Edit = fn(&mut Volume);
        let edits: [(Edit, &str); 4] = [
            (|v| v.bitlocker = true, "BitLocker"),
            (|v| v.fs = "ReFS".into(), "ReFS"),
            (|v| v.dirty = true, "chkdsk"),
            (|v| v.windows = true, "running Windows"),
        ];
        for (edit, word) in edits {
            let mut d = base.clone();
            edit(d.volumes.get_mut(&id(2)).unwrap());
            assert!(ask(&d).contains(word), "{}", ask(&d));
        }
        let mut d = disk(&[(B, 0, 1000), (TYPE_RECOVERY, 0, 600), (B, 0, 2000)]);
        d.volumes.get_mut(&id(1)).unwrap().windows = true;
        assert!(ask(&d).contains("not supported yet"));
        d.blocked = Some("dynamic disk".into());
        assert_eq!(ask(&d), "dynamic disk");
    }

    proptest! {
        #[test]
        fn plans_are_sound(parts in proptest::collection::vec((0u64..200, 200u64..5000), 2..8),
                           from in 0usize..8, to in 0usize..8, gap: bool, amount in 64u64..3000) {
            let n = parts.len();
            let parts: Vec<_> = parts.into_iter().map(|(g, l)| (B, g, l)).collect();
            let d = disk(&parts);
            let table = d.table.clone().unwrap();
            let source = match table.gaps().get(from) {
                Some(g) if gap => Source::Gap(g.0),
                _ => Source::Partition(id((from % n) as u8 + 1)),
            };
            let receiver = id((to % n) as u8 + 1);
            let Ok(p) = d.plan(source, receiver, amount * MIB) else { return Ok(()) };
            let last = p.tables.last().unwrap();
            prop_assert_eq!(p.tables.len(), p.steps.len() + 1);
            for e in &table.entries {
                let new = last.get(e.id).unwrap();
                let change = new.len as i64 - e.len as i64;
                let expect = if e.id == receiver { p.amount as i64 }
                    else if source == Source::Partition(e.id) { -(p.amount as i64) } else { 0 };
                prop_assert_eq!(change, expect);
            }
            // Order on disk never changes, and every intermediate table is valid.
            prop_assert!(p.tables.iter().all(|t| t.check().is_ok()));
            let order = |t: &Table| t.entries.iter().map(|e| e.id).collect::<Vec<_>>();
            prop_assert!(p.tables.iter().all(|t| order(t) == order(&table)));
        }
    }
}
