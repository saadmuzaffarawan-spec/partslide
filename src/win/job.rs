//! Runs a plan step by step and can pick it up again after a crash.

use super::disk::{Access, RawDisk};
use super::{inventory, sys, tools};
use crate::journal::{FileSlots, Journal};
use crate::layout::{Guid, Table};
use crate::mover::{BATCH, Disk, Move, Outcome, Stage};
use crate::plan::{DiskInfo, Plan, Step};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// A plan being carried out. Stored in the journal after every bit of progress.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub disk_len: u64,
    /// What the user allowed when the job was started. Resuming never allows more.
    pub access: Access,
    pub steps: Vec<Step>,
    /// Drive letters, to give them back after a move.
    letters: Vec<(Guid, char)>,
    pub tables: Vec<Table>,
    /// One sentence per step.
    pub text: Vec<String>,
    /// Step being worked on.
    pub at: usize,
    pub moving: Option<Move>,
}

impl Job {
    pub fn can_undo(&self) -> bool {
        self.moving.as_ref().is_none_or(Move::can_undo)
    }

    fn disk_id(&self) -> Guid {
        self.tables[0].disk_id
    }
}

pub enum Event<'a> {
    /// How many steps are done, and what happens right now.
    Step(usize, &'a str),
    Progress(Stage, u64, u64),
}

pub struct Runner {
    journal: Journal<FileSlots>,
    pub job: Option<Job>,
}

/// Only administrators can write below Program Files, so nobody else can plant a journal.
pub fn state_dir() -> io::Result<PathBuf> {
    Ok(sys::program_files()?.join("PartSlide").join("state"))
}

type Result<T> = std::result::Result<T, String>;

fn context<T>(what: &str, r: io::Result<T>) -> Result<T> {
    r.map_err(|e| format!("{what}: {e}"))
}

impl Runner {
    /// Opens the journal. A second PartSlide cannot open it at the same time.
    pub fn open() -> Result<Self> {
        let dir = context("cannot find Program Files", state_dir())?;
        context("cannot create the state folder", std::fs::create_dir_all(&dir))?;
        let slots =
            context("cannot open the journal (is PartSlide already running?)", FileSlots::open(&dir.join("job.bin")))?;
        let (journal, job) = context("cannot read the journal", Journal::open::<Option<Job>>(slots))?;
        Ok(Self { journal, job: job.flatten() })
    }

    /// Starts a new job. Everything is checked again against the disk as it is now.
    pub fn start(
        &mut self,
        disk: &DiskInfo,
        plan: Plan,
        access: Access,
        cancel: &AtomicBool,
        event: &mut dyn FnMut(Event),
    ) -> Result<Outcome> {
        if self.job.is_some() {
            return Err("an earlier job has to be finished first".into());
        }
        check_power(access)?;
        let mut raw = context("cannot open the disk", RawDisk::open_rw(disk.number, access))?;
        let (table, _) = context("cannot read the partition table", raw.checked_table())?;
        if table != plan.tables[0] {
            return Err("the partitions changed since the plan was made; refresh and plan again".into());
        }
        let state = context("cannot find Program Files", state_dir())?;
        let state_letter = state.to_string_lossy().chars().next();
        for step in &plan.steps {
            let volume = disk.volumes.get(&step.id()).ok_or("unknown volume")?;
            if matches!(step, Step::Move { .. }) && volume.letter.is_some() && volume.letter == state_letter {
                return Err("the drive that holds Program Files cannot be moved".into());
            }
        }
        // Better to hear now than halfway that a drive is in use. The lock is released again at once.
        for step in &plan.steps {
            if let Step::Move { id, .. } = step
                && let Some(entry) = table.get(*id)
            {
                let name = disk.name_of(*id);
                let root = disk.volumes.get(id).and_then(|v| v.letter).map(|l| format!("{l}:\\"));
                let files = root.and_then(|r| std::fs::read_dir(r).ok()).into_iter().flatten().flatten();
                if files.map(|f| f.file_name()).any(|f| f.eq_ignore_ascii_case("pagefile.sys")) {
                    return Err(format!(
                        "Windows keeps its page file on {name}, so it cannot be moved. Move the page file to another \
                         drive in the virtual memory settings, restart, and try again"
                    ));
                }
                let what = format!("{name} is in use, close every program that has files open on it");
                context(&what, raw.claim(entry))?;
                raw.release();
            }
        }
        let mut checked: Vec<Guid> = Vec::new();
        for id in plan.steps.iter().map(Step::id) {
            if !checked.contains(&id) {
                event(Event::Step(0, &format!("Checking {}", disk.name_of(id))));
                let path = target(disk, id);
                tools::check_volume(&path, true).map_err(|e| format!("{} {e}", disk.name_of(id)))?;
                checked.push(id);
            }
        }
        if let Some(Step::Shrink { id, len }) = plan.steps.first() {
            let min =
                context("cannot ask Windows how far the partition can shrink", tools::min_size(disk.number, *id))?;
            if *len < min {
                return Err(format!(
                    "Windows can shrink {} only to {}; files it cannot move are in the way",
                    disk.name_of(*id),
                    crate::layout::human(min)
                ));
            }
        }
        self.backup(&mut raw, &table)?;
        drop(raw);
        let text = disk.describe(&plan);
        let letters = disk.volumes.iter().filter_map(|(id, v)| Some((*id, v.letter?))).collect();
        self.job = Some(Job {
            letters,
            disk_len: disk.len,
            access,
            steps: plan.steps,
            tables: plan.tables,
            text,
            at: 0,
            moving: None,
        });
        self.save()?;
        self.resume(cancel, event)
    }

    /// Continues the job in the journal.
    pub fn resume(&mut self, cancel: &AtomicBool, event: &mut dyn FnMut(Event)) -> Result<Outcome> {
        let _awake = sys::StayAwake::new();
        if let Some(job) = &self.job {
            check_power(job.access)?;
        }
        while let Some(job) = &self.job {
            let Some(step) = job.steps.get(job.at).cloned() else {
                self.finish(event)?;
                return Ok(Outcome::Done);
            };
            if cancel.load(Ordering::Relaxed) {
                return Ok(Outcome::Paused);
            }
            let (number, mut raw) = find(job)?;
            let (before, after) = (job.tables[job.at].clone(), job.tables[job.at + 1].clone());
            let now = context("cannot read the partition table", raw.table())?;
            event(Event::Step(job.at, &job.text[job.at]));
            if now != after {
                match step {
                    Step::Shrink { id, len } | Step::Grow { id, len } => {
                        if now != before {
                            return Err("the partitions changed since the plan was made".into());
                        }
                        drop(raw);
                        context("Windows could not resize the partition", tools::resize(number, id, len))?;
                    }
                    Step::Move { id, to } => {
                        let mut mv = match &job.moving {
                            Some(mv) => mv.clone(),
                            None => {
                                let temp = context("cannot create an id", sys::new_guid())?;
                                Move::new(&before, id, to, temp, BATCH).map_err(|e| e.to_string())?
                            }
                        };
                        let undoing = mv.phase == crate::mover::Phase::Undo;
                        let (journal, job) = (&mut self.journal, &mut self.job);
                        let mut save = |mv: &Move| {
                            if let Some(job) = job {
                                job.moving = Some(mv.clone());
                            }
                            journal.save(&*job)
                        };
                        let outcome = mv
                            .run(&mut raw, &mut save, &mut |s, a, b| event(Event::Progress(s, a, b)), cancel)
                            .map_err(|e| e.to_string())?;
                        if outcome == Outcome::Paused {
                            return Ok(Outcome::Paused);
                        }
                        if undoing {
                            self.restore_letter(number, id)?;
                            self.job = None;
                            self.save()?;
                            return Ok(Outcome::Done);
                        }
                    }
                }
                let (_, mut raw) = find(self.job.as_ref().ok_or("the job is gone")?)?;
                if context("cannot read the partition table", raw.table())? != after {
                    return Err("the disk does not look as planned after this step".into());
                }
            }
            if let Step::Move { id, .. } = step {
                self.restore_letter(number, id)?;
            }
            if let Some(job) = &mut self.job {
                job.moving = None;
                job.at += 1;
            }
            self.save()?;
        }
        Err("there is nothing to resume".into())
    }

    fn restore_letter(&self, disk: u32, id: Guid) -> Result<()> {
        match self.job.iter().flat_map(|j| &j.letters).find(|l| l.0 == id) {
            Some((_, l)) => {
                context("the data is in place, but the drive letter is not", tools::set_letter(disk, id, *l))
            }
            None => Ok(()),
        }
    }

    /// Takes back a move that has not passed the point of no return, and drops the job.
    /// Steps that are complete stay as they are.
    pub fn undo(&mut self, event: &mut dyn FnMut(Event)) -> Result<Outcome> {
        let job = self.job.as_mut().ok_or("there is nothing to undo")?;
        match &mut job.moving {
            Some(mv) => mv.undo().map_err(|e| e.to_string())?,
            None => self.job = None,
        }
        self.save()?;
        if self.job.is_none() { Ok(Outcome::Done) } else { self.resume(&AtomicBool::new(false), event) }
    }

    fn save(&mut self) -> Result<()> {
        context("cannot write the journal", self.journal.save(&self.job))
    }

    /// Checks every volume that was moved, then forgets the job.
    fn finish(&mut self, event: &mut dyn FnMut(Event)) -> Result<()> {
        let Some(job) = self.job.take() else { return Ok(()) };
        let (number, _) = find(&job)?;
        self.save()?;
        let disks = inventory::list_disks();
        let disk = disks.iter().find(|d| d.number == number).ok_or("the disk is gone")?;
        let mut problems = Vec::new();
        for step in &job.steps {
            if let Step::Move { id, .. } = step {
                event(Event::Step(job.steps.len(), &format!("Checking {}", disk.name_of(*id))));
                if let Err(e) = tools::check_volume(&target(disk, *id), true) {
                    problems.push(format!("{}: {e}", disk.name_of(*id)));
                }
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(format!("all steps are done, but {}", problems.join("; "))) }
    }

    /// Saves both raw copies of the partition table and a readable one next to the journal.
    fn backup(&self, raw: &mut RawDisk, table: &Table) -> Result<()> {
        let save = || -> io::Result<()> {
            let (head, tail) = raw.raw_gpt()?;
            let secs = std::time::SystemTime::UNIX_EPOCH.elapsed().map_err(io::Error::other)?.as_secs();
            let base = state_dir()?.join(format!("table-{secs}"));
            std::fs::write(base.with_extension("first.bin"), head)?;
            std::fs::write(base.with_extension("last.bin"), tail)?;
            std::fs::write(base.with_extension("json"), serde_json::to_vec_pretty(table)?)
        };
        context("cannot back up the partition table", { save }())
    }
}

/// A real disk is not touched on battery. For a virtual disk the journal is protection enough.
fn check_power(access: Access) -> Result<()> {
    if access == Access::AnyDisk && sys::on_battery() {
        return Err("the PC runs on battery; plug it in first".into());
    }
    Ok(())
}

/// chkdsk wants a drive letter or a volume name.
fn target(disk: &DiskInfo, id: Guid) -> String {
    match disk.volumes.get(&id) {
        Some(v) => v.letter.map_or(v.path.clone(), |l| format!("{l}:")),
        None => String::new(),
    }
}

/// Finds the job's disk by its GPT id and size, wherever Windows lists it today.
fn find(job: &Job) -> Result<(u32, RawDisk)> {
    let mut found = Vec::new();
    for number in 0..64 {
        if let Ok(mut disk) = RawDisk::open(number)
            && disk.len() == job.disk_len
            && disk.table().is_ok_and(|t| t.disk_id == job.disk_id())
        {
            found.push(number);
        }
    }
    match found[..] {
        [number] => Ok((number, context("cannot open the disk", RawDisk::open_rw(number, job.access))?)),
        [] => Err("the disk of the unfinished job is not connected".into()),
        _ => Err("two disks have the same id; disconnect the copy".into()),
    }
}
