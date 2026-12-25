# Research and decisions

What was looked up before and during the work, what was decided, and why. Checked in December 2026.

## The problem

Windows can shrink a partition and can grow one into free space **directly after** it. When D: is
shrunk, the free space appears behind D:, not behind C:. Something has to move D: over, and neither
Disk Management nor `diskpart` can do that. Paid tools ask money for this one step.

For the person with a full C: drive, value means:

1. It works out the steps. Nobody should have to know that a partition in between has to move.
2. They see the result and every step before anything changes.
3. A power cut does not cost them the drive.
4. It says no, with a reason, when it cannot do the job safely.

Formatting, cloning, file recovery and the rest of a "partition manager" were left out. Each would
add code that can destroy data without helping with the job above.

## What already exists

| Tool | Notes from its own documentation |
|---|---|
| [GParted](https://gparted.org/), [KDE Partition Manager](https://apps.kde.org/partitionmanager/) | Mature and far more capable. They need Linux or a live USB stick. The first choice when Windows itself cannot be used. |
| [Rust Partition Manager](https://github.com/Q8Xbox/Rust-Partition-Manager) | The closest relative: moves with a journal and read-back checks, plus cloning, imaging, backups and BitLocker. Pick it if you want a full suite. |
| [inalto/partition-manager](https://github.com/inalto/partition-manager) | Moves, clones, images and recovers, on three systems. |
| [OpenPart](https://github.com/Mahmadabid/OpenPart) | Resizes and moves; compares checksums of sampled regions. |
| [FreePartition](https://github.com/rfiori/FreePartition) | File recovery and partitions; says a move loses data if interrupted. |
| [WParted](https://github.com/jtracht/WParted) | GParted-style; writing to real disks is locked for now. |
| [Windows Partition Manager](https://github.com/kylehesi/windows-partition-manager) | Uses Windows functions only, so it does not move partitions. |

So PartSlide is not the first. What it adds is focus: one job, a planner that finds the chain of
moves itself, a core small enough to read in an evening, and a test suite that cuts the power at
every single write.

No code was taken from any of them. PartSlide is MIT licensed and contains no GPL code.

## AOMEI Partition Assistant

A copy was available as a reference. Its [licence](https://www.aomeitech.com/company/eula/aomei-partition-assistant.html)
(section 3.1) forbids reverse engineering, including attempts to discover its algorithms, file formats
or protocols. It was therefore not decompiled, traced or debugged, and none of its disk operations were
run. Everything here comes from public documentation and published formats.

## What Windows does, and what PartSlide does

| Job | Done by | Reason |
|---|---|---|
| Shrink NTFS | Windows, `Resize-Partition` | [`FSCTL_SHRINK_VOLUME`](https://learn.microsoft.com/windows/win32/api/winioctl/ni-winioctl-fsctl_shrink_volume) leaves moving the files to the caller. The storage service already does all of it. |
| Grow NTFS | Windows, `Resize-Partition` | Works while the volume is in use, also for C:. |
| Change the partition table | Windows, `IOCTL_DISK_SET_DRIVE_LAYOUT_EX` | The kernel writes both copies and keeps its own view in step. |
| Check a file system | Windows, `chkdsk /scan` | Works while the drive is in use. It repairs small problems on the way, so it is not read-only. |
| Move a partition | PartSlide | Windows has no function for it. |

NTFS stores positions relative to the start of its volume. The only field that knows where the
partition starts is "hidden sectors" in the boot sector and its spare copy, used by BIOS boot code.
A move copies everything else byte for byte.

## Moving without losing data

The order of operations is described at the top of [`src/mover.rs`](../src/mover.rs). The ideas:

- **Nothing may mount a half-moved partition.** Windows would try to repair it. Before the first byte is
  copied, the first and last sector are saved in the journal and replaced by a marker, and one partition
  entry with PartSlide's own type covers the old and the new place. It has its own id, so Windows does
  not give it the old drive letter and offer to format it.
- **A batch is never larger than the distance moved.** Its target then cannot overlap its own source. It
  overlaps only batches that are complete, read back, and recorded.
- **The journal comes after the data.** Copy, flush, read back, compare, then record. After a crash the
  last batch is simply repeated.
- **The journal has two slots** with checksums, written in turn. A torn write damages the older one.
- **All sectors are read once before the move**, so a bad sector stops the job while it is still harmless.
- **Going back** is possible until the first original byte has been overwritten.

Microsoft documents when raw writes are allowed: to unallocated space, to a locked or dismounted
volume, or to one without a file system ([`WriteFile`, remarks](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-writefile)).
Each write in a move falls into one of these. PartSlide never forces a volume that is in use to close.

The journal is in `C:\Program Files\PartSlide\state`, because only administrators can write there. A
journal that any program could plant would be a way to make PartSlide write where it should not.

## What is refused

| Case | Why |
|---|---|
| BitLocker | Its metadata has positions of its own, and this has not been tested. |
| Volumes marked dirty, or where a second `chkdsk /scan` still finds errors | A move would carry the damage along. |
| Anything but NTFS | Windows can only shrink NTFS (and grow ReFS). |
| MBR disks | Drive letters and boot code depend on the start position there. |
| Dynamic disks, Storage Spaces, USB and SD | Other layouts, or a cable that can be pulled. |
| Moving the EFI partition | The firmware's boot entry stores its position. |
| Moving the running Windows | It cannot be locked. It can still grow, and can give space away. |
| Moving the recovery partition of the running Windows | Windows RE has to be re-registered (`reagentc`). Planned, needs tests in a virtual machine. |
| GPT copies that are damaged or disagree | Something else is wrong with that disk. |
| Real disks while the PC runs on battery | A long move should not depend on it. Virtual disks are exempt. |

## The window

| Principle | In PartSlide |
|---|---|
| Show the consequence before asking ([Nielsen Norman Group on confirmation dialogs](https://www.nngroup.com/articles/confirmation-dialog/)) | The result is the headline, with the disk now and after below it. |
| Buttons say what they do, and a dangerous action has no default "yes" (same source) | "Give 20 GB" and "Change nothing". Starting needs a typed word, used nowhere else. |
| Long work shows percent done and a rough time ([progress indicators](https://www.nngroup.com/articles/progress-indicators/)) | Percent, amount, time left in this part, and the numbered steps. |
| The way out of a dialog is the safe one ([Windows dialog guidance](https://learn.microsoft.com/windows/apps/develop/ui/controls/dialogs-and-flyouts/dialogs)) | Escape or a click outside the dialog changes nothing. |
| Regular and semibold Segoe UI, sentence case, nothing below 12 px ([Windows typography](https://learn.microsoft.com/windows/apps/design/signature-experiences/typography)) | One typeface, two weights, smallest size 13. |

Colour never carries a meaning alone: every state also has a word or a number. No users have tested the window yet.

## Choices in the code

- `unsafe` is only in [`src/win/sys.rs`](../src/win/sys.rs). Buffers for control codes are plain bytes that are
  parsed with bounds checks, so no structure is cast from a pointer.
- Release builds keep integer overflow checks on.
- PowerShell is started from System32 with module paths fixed to Windows' own, and only numbers, GUIDs
  and one drive letter are ever put into a script.
- `egui` draws the window. It needs no installer, browser engine or runtime.
