# Makes a virtual disk to practise on: one full drive and one with room, 4 GB together. Run as administrator.
# It is a single file. Nothing else on the PC is changed. -Remove detaches and deletes it.
param([string] $Folder = $PSScriptRoot, [switch] $Remove)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$ConfirmPreference = 'None'
$image = Join-Path (Resolve-Path $Folder).ProviderPath 'practice-disk.vhdx'

if ($Remove) {
    if (-not (Test-Path $image)) { 'There is no practice disk.'; return }
    Dismount-DiskImage $image | Out-Null
    Remove-Item $image
    'The practice disk is gone.'
    return
}
if (Test-Path $image) {
    if (-not (Get-DiskImage $image).Attached) { Mount-DiskImage $image | Out-Null }
    'The practice disk is ready.'
    return
}
if ((Get-PSDrive (Split-Path $image -Qualifier).TrimEnd(':')).Free -lt 6GB) { throw 'This needs 6 GB of free space.' }
"create vdisk file=`"$image`" maximum=4100 type=expandable" | diskpart | Out-Null
try {
    Mount-DiskImage $image -NoDriveLetter | Out-Null
    $disk = Get-DiskImage $image | Get-Disk
    if (@($disk).Count -ne 1 -or $disk.BusType -ne 'File Backed Virtual' -or $disk.Location -ne $image -or
        $disk.PartitionStyle -ne 'RAW') { throw 'This is not the new practice disk. Nothing was changed.' }
    Initialize-Disk $disk.Number -PartitionStyle GPT
    Get-Partition -DiskNumber $disk.Number -ErrorAction SilentlyContinue | Remove-Partition -Confirm:$false
    $at = 1MB
    foreach ($p in @('Nearly full', 1GB, 850MB), @('Has room', 3GB, 300MB)) {
        $new = New-Partition -DiskNumber $disk.Number -Offset $at -Size $p[1]
        $new | Format-Volume -FileSystem NTFS -NewFileSystemLabel $p[0] -Confirm:$false | Out-Null
        $new | Add-PartitionAccessPath -AssignDriveLetter
        $letter = ($new | Get-Partition).DriveLetter
        'If you can still read this after the move, your files survived.' | Set-Content "${letter}:\READ ME.txt"
        fsutil file createnew "${letter}:\filler.bin" $p[2] | Out-Null
        "${letter}: $($p[0])"
        $at += $p[1]
    }
} catch {
    Dismount-DiskImage $image -ErrorAction SilentlyContinue | Out-Null
    Remove-Item $image -ErrorAction SilentlyContinue
    throw
}
