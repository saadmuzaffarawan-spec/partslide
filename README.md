![C: is full, D: is not. PartSlide moves free space from one partition to another.](docs/images/banner.png)

# PartSlide

Moves free space from one partition to another on the same disk, on Windows 10 and 11. Free, open source, no
installer, no account, no network access.

Say your C: is full and D: has 60 GB to spare. Windows can shrink D:, but the freed space ends up *behind* D:,
where C: cannot use it. PartSlide shrinks D:, slides it over, and grows C: into the space. If other partitions
are in between, it moves them as well.

Is the free space on another physical disk? Partitions cannot grow across disks, but a folder can live there: PartSlide
copies it over, compares every file, and leaves a link in the old place so programs still find it. It also shows what
your disks report about their health.

> [!WARNING]
> **This is early software. Back up first.** It has been tested on virtual disks only, not on physical ones, and
> nobody has audited it. A mistake in a partition tool can cost you everything on the disk.
> [What was tested](#what-was-tested) has the details.

![PartSlide giving 2.8 GB to a full drive, past a partition in between](docs/images/demo.gif)

*The real program on a virtual disk. The copying part is sped up 2.5 times.*

## Install

1. Download the zip from [Releases](../../releases) and unpack it.
2. Start `partslide.exe` and choose **Continue as administrator**.

The program is not code-signed, so Windows SmartScreen may warn you. `SHA256SUMS.txt` in the release lets you check
the download with `Get-FileHash`. Building it yourself takes one command, [see below](#build-from-source).

## Use

1. PartSlide suggests which drive gets space and which one gives it. Change either by clicking the map or in the boxes.
2. Drag the map or the slider until the amount is right.
3. Compare **Now** and **After** and the list of steps. Nothing has been changed so far.
4. Choose **Review and start**, confirm that you have a backup, and type `MOVE`.

![The plan with the layout now and after, and three numbered steps](docs/images/plan.png)

*The plan, shown here with made-up disks. Nothing is changed until you confirm it.*

The [step-by-step guide](docs/GUIDE.md) covers preparation, interruptions, the command line, error messages, and how
to practise on a virtual disk.

## Safety

- **Preview first.** Every step is listed before you start, and checked again against the disk when you do.
- **Interruptions.** Progress is journaled. After a power cut or crash, start PartSlide again and it goes on where it
  stopped. While the original is still complete, it can also go back.
- **Every copied byte is read back** and compared before it counts.
- **No half-moved drive is ever mounted.** Until a move ends, the area has a partition type that Windows leaves alone.
- **Drives in use are not forced.** If a program has files open on a drive that must move, PartSlide stops.
- **The partition table is backed up** before the first change.

It refuses BitLocker drives, file systems other than NTFS, damaged volumes, MBR disks, dynamic disks, Storage Spaces,
USB and SD drives, and real disks in a laptop on battery. It does not move the EFI partition, the running Windows, or the recovery
partition of the running Windows. [Why](docs/DESIGN.md#what-is-refused).

## What was tested

| Tested | How |
|---|---|
| Moving, on a simulated disk | The power fails at every single write, flush and journal update, then again during recovery. Unflushed sectors are lost at random. Afterwards the partition and its neighbours must match byte for byte. |
| Planner and parsers | Property tests with random layouts and random or damaged input; fuzzing in CI. |
| The whole program on VHDX disks | Real NTFS volumes with 512-byte and 4K sectors. File hashes, sizes, drive letters and `chkdsk` are compared before and after. |
| The window | One full job on a virtual disk, the one in the film above. |
| A folder to another disk and back | One folder with a large, an empty and a read-only file, moved between the system drive and a virtual disk. |
| Interruptions on VHDX disks | The program is killed several times during a copy and the disk is pulled each time, then the job is resumed. |

The [virtual disk tests](.github/workflows/ci.yml) run on GitHub's Windows Server machines for every change. On Windows 11,
only some of them have been run, on development builds.

| Not tested | |
|---|---|
| Physical disks | None so far. |
| Growing the C: that Windows is running from | It uses the same Windows function as the tested volumes. |
| A real power cut | Only simulated, and by killing the program. |
| Windows 10, ARM, disks over 2 TB | |

## Questions

**Can it move space from one physical disk to another?** No. Partitions on different disks cannot share space. Move
files instead, or get a larger disk.

**How long does it take?** The whole moved partition is copied, free space included, and each part is read back. Count
on minutes on an SSD and hours for a large partition on a hard disk.

**Will I lose files?** The program is built so that you do not, but see the warning above.

**Can I use the PC meanwhile?** Yes, except for the drive being moved. Do not shut down or unplug it.

**My C: has BitLocker or device encryption.** PartSlide refuses such drives. You would have to decrypt them first.

**Why not GParted?** GParted is mature and does much more. It needs a USB stick and a restart. If you are comfortable
with that, it is the better-proven choice. The [design notes](docs/DESIGN.md#what-already-exists) list other tools too.

## How it works

Windows resizes the file systems and writes the partition table. PartSlide does the part Windows has no function for:
moving a partition in place. It copies in batches that are never larger than the distance moved, starting at the
leading end, so a batch cannot overwrite data that is not yet safe in its new place. Each batch is flushed, read back
and recorded in a journal before the next one begins.

The [design notes](docs/DESIGN.md) explain the rest, with sources. The move itself is in [`src/mover.rs`](src/mover.rs).

## Build from source

You need [Rust](https://rustup.rs) 1.95 or newer and the Visual Studio C++ build tools.

```powershell
cargo build --release
```

This gives you `partslide.exe` and `partslide-cli.exe` in `target\release`. See [CONTRIBUTING](CONTRIBUTING.md) for the
tests.

## Licence

[MIT](LICENSE). It comes without any warranty. Report security problems as described in [SECURITY](SECURITY.md).
PartSlide is not affiliated with Microsoft or any maker of partition software.
