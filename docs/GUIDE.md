# Step-by-step guide

The example gives C: more room with space from D:.

## Before you start

1. **Back up** what you cannot lose, to another disk or the cloud. A partition on the same disk is not a backup.
2. Check that both drives are on the **same physical disk**. PartSlide shows each disk on its own. Partition
   space cannot cross disks; for that, see [Use another disk](#use-another-disk).
3. Plug in the laptop.
4. Close programs that use the drive that will move. Games, sync clients and open Explorer windows count.
5. If the drive is encrypted with BitLocker or Windows device encryption, PartSlide will refuse it.
   Settings > Privacy & security > Device encryption shows whether that is the case.

## With the window

1. Start `partslide.exe` and choose **Continue as administrator**.
2. Pick the disk on the left. The map shows its partitions; dark is used, light is free, red is a nearly full drive.
3. PartSlide starts with a suggestion. To change it, click another drive on the map to take space from it, or
   click the giving drive to swap the two. The boxes **Take from** and **Add to** do the same, and also offer
   unallocated space.
4. Drag the **After** map or the slider, or click the amount and type. The limit comes from Windows: it knows which files at the end of D: cannot be moved.
5. Read **After** and **What will happen**. Nothing has been changed so far.
6. Choose **Review and start**, confirm the backup and type `MOVE`.
7. Wait. Moving copies the whole drive, including its free space, and reads everything back. A hard disk needs
   hours for a large partition; an SSD needs minutes.

The moved drive is offline until its move ends. Its letter comes back by itself.

## If it is interrupted

Start PartSlide again. It says that an earlier job is not finished and offers:

- **Finish the job**: goes on where it stopped.
- **Put it back**: only while the original is still complete. Steps that were done stay done.

Until then the drive looks empty or unknown to Windows. **Do not format it, delete it, or run repair tools on
it.** Do not delete `C:\Program Files\PartSlide\state` either; it holds the only record of how far the move got.

**Stop at a safe point** in the window does the same on purpose.

## Use another disk

A partition lives on one physical disk and cannot grow into another. A folder can move, though:

1. Choose **Use another disk**, pick the drive to free up and the drive to move to, then **Find big folders**.
2. Choose a folder, or type its path. Folders that Windows needs are refused.
3. Close programs that use it, confirm that you have a backup, and move it.

PartSlide copies the folder, compares every file, puts a link in the old place, and only then deletes the original.
Programs keep using the old path. The files are in `PartSlide folders` on the other drive, so do not rename or
delete that. **Bring back** appears after the next search and undoes it. Folders with links, encrypted files or
online-only files (OneDrive) are refused.

If the PC goes off in the middle, nothing is lost, but look beside the old place for a folder ending in
`.partslide-old`: that is your original. Remove the link if there is one and rename the folder back.

## Disk health

Shows what each disk reports: temperature, wear, hours and errors. Not every disk reports everything. **Check for
errors** runs `chkdsk /scan`, which also repairs small problems it finds.

## With the command line

From a terminal that was started as administrator:

```powershell
.\partslide-cli.exe list
.\partslide-cli.exe plan  --disk 0 --from D --to C --size 20G
.\partslide-cli.exe apply --disk 0 --from D --to C --size 20G --real-disk
.\partslide-cli.exe resume
.\partslide-cli.exe undo
```

`plan` never changes anything. `apply` refuses real disks without `--real-disk`. Partitions without a letter go by
their number in `list`, unallocated space by `gap1`, `gap2` and so on.

## Try it on a virtual disk first

[`tools/practice-disk.ps1`](../tools/practice-disk.ps1) makes one: a 4 GB disk in a single file, with a drive that is
nearly full and one that has room. From a terminal that was started as administrator:

```powershell
powershell -ExecutionPolicy Bypass -File tools\practice-disk.ps1
```

Start PartSlide and pick the disk called "Virtual disk". Each drive has a `READ ME.txt` to look at before and after.
When you are done, run the same command with `-Remove`.

## Messages

| Message | What to do |
|---|---|
| ... is in use | Close programs on that drive. A page file on it also counts: PartSlide offers to move it, then restart. |
| Windows can shrink ... only to ... | Files that cannot be moved sit near the end: page file, hibernation file or restore points. Give less space, or turn those off for that drive. |
| marked as damaged / has file system errors | Run `chkdsk D: /f`, then try again. |
| the recovery partition is in the way | Not supported on the disk Windows runs from yet. |
| the partitions changed since the plan was made | Choose **Read disks again** and plan again. |
