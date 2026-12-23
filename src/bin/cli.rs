//! Command line front end. Previews by default; `apply` asks before it changes anything.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match app::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("partslide: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PartSlide runs on Windows only.");
    std::process::exit(1);
}

#[cfg(windows)]
mod app {
    use partslide::layout::{GIB, Guid, MIB, human};
    use partslide::mover::Outcome;
    use partslide::plan::{DiskInfo, Plan, Source};
    use partslide::win::{self, Access, Event, Runner};
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    const HELP: &str = "\
Move free space between partitions of one disk.

  partslide-cli list
  partslide-cli plan  --disk N --from X --to Y --size 20G    show the steps, change nothing
  partslide-cli apply --disk N --from X --to Y --size 20G    show the steps, ask, then run them
  partslide-cli resume                                       finish an interrupted job
  partslide-cli undo                                         take back an interrupted move, if still possible

  X and Y are drive letters, partition numbers from `list`, or `gapN` for unallocated space (only X).
  --size takes M, G or T (1G = 1024M).
  --real-disk   allow disks that are not VHD or VHDX files. Back up first.
  --yes         do not ask";

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let flag = |name: &str| args.iter().any(|a| a == name);
        let command = args.first().map_or("help", String::as_str);
        if !matches!(command, "list" | "plan" | "apply" | "resume" | "undo") {
            println!("{HELP}");
            return Ok(());
        }
        if !win::is_elevated() {
            return Err("run this from a terminal that was started as administrator".into());
        }
        let access = if flag("--real-disk") { Access::AnyDisk } else { Access::VirtualOnly };
        let cancel = AtomicBool::new(false);
        match command {
            "list" => {
                win::list_disks().iter().for_each(show);
                Ok(())
            }
            "plan" | "apply" => {
                let (disk, plan) = request(&args)?;
                println!("Disk {}: {} {}", disk.number, disk.model, human(disk.len));
                for (i, line) in disk.describe(&plan).iter().enumerate() {
                    println!("  {}. {line}", i + 1);
                }
                if command == "plan" {
                    println!("Nothing was changed.");
                    return Ok(());
                }
                if !disk.is_virtual && access == Access::VirtualOnly {
                    return Err("this is a real disk. Back up first, then add --real-disk".into());
                }
                if !flag("--yes") && !confirm("Back up first. This changes the disk. Type MOVE to start: ")? {
                    return Err("nothing was changed".into());
                }
                report(Runner::open()?.start(&disk, plan, access, &cancel, &mut print))
            }
            "resume" => report(Runner::open()?.resume(&cancel, &mut print)),
            _ => report(Runner::open()?.undo(&mut print)),
        }
    }

    fn request(args: &[String]) -> Result<(DiskInfo, Plan), String> {
        let value = |name: &str| {
            let at = args.iter().position(|a| a == name).ok_or(format!("{name} is missing"))?;
            args.get(at + 1).map(String::as_str).ok_or(format!("{name} needs a value"))
        };
        let number: u32 = value("--disk")?.parse().map_err(|_| "--disk needs a number")?;
        let size = size(value("--size")?).ok_or("--size needs a value like 500M or 20G")?;
        let disk = win::list_disks().into_iter().find(|d| d.number == number).ok_or("no such disk")?;
        let from = value("--from")?;
        let source = match from.strip_prefix("gap") {
            Some(n) => {
                let gaps = disk.table.as_ref().map(|t| t.gaps()).unwrap_or_default();
                let at = n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|n| gaps.get(n));
                Source::Gap(at.ok_or("no such unallocated space")?.0)
            }
            None => Source::Partition(partition(&disk, from)?),
        };
        let plan = disk.plan(source, partition(&disk, value("--to")?)?, size)?;
        Ok((disk, plan))
    }

    fn partition(disk: &DiskInfo, name: &str) -> Result<Guid, String> {
        let entries = disk.table.as_ref().map(|t| &t.entries[..]).unwrap_or_default();
        let name = name.trim_end_matches(':');
        let found = match name.parse::<usize>() {
            Ok(n) => n.checked_sub(1).and_then(|n| entries.get(n)),
            Err(_) => entries.iter().find(|e| {
                disk.volumes
                    .get(&e.id)
                    .and_then(|v| v.letter)
                    .is_some_and(|l| name.eq_ignore_ascii_case(&l.to_string()))
            }),
        };
        found.map(|e| e.id).ok_or(format!("partition {name} is not on disk {}", disk.number))
    }

    fn size(text: &str) -> Option<u64> {
        let (n, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
        let unit = match unit {
            "M" | "m" => MIB,
            "G" | "g" => GIB,
            "T" | "t" => 1024 * GIB,
            _ => return None,
        };
        n.parse::<u64>().ok()?.checked_mul(unit)
    }

    fn confirm(question: &str) -> Result<bool, String> {
        print!("{question}");
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
        Ok(line.trim() == "MOVE")
    }

    fn print(event: Event) {
        match event {
            Event::Step(_, text) => println!("{text}"),
            Event::Progress(stage, done, total) => {
                println!("  {stage:?} {:.1}%  {} of {}", done as f64 * 100.0 / total as f64, human(done), human(total));
            }
        }
    }

    fn report(result: Result<Outcome, String>) -> Result<(), String> {
        match result? {
            Outcome::Done => println!("Done."),
            Outcome::Paused => println!("Paused. Run `partslide-cli resume` to continue."),
        }
        Ok(())
    }

    fn show(disk: &DiskInfo) {
        println!("Disk {}: {} {}", disk.number, disk.model, human(disk.len));
        if let Some(why) = &disk.blocked {
            println!("  cannot be changed: {why}");
        }
        let Some(table) = &disk.table else { return };
        for (i, e) in table.entries.iter().enumerate() {
            let v = disk.volumes.get(&e.id).cloned().unwrap_or_default();
            println!(
                "  {}  {:<30} {:>9}  {:>9} free  {}",
                i + 1,
                disk.name_of(e.id),
                human(e.len),
                human(v.free),
                v.fs
            );
        }
        for (i, (_, len)) in table.gaps().iter().enumerate() {
            println!("  gap{}  unallocated {:>28}", i + 1, human(*len));
        }
    }
}
