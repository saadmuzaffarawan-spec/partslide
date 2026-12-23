# Films the real program on a virtual disk. Run as administrator.
# cargo build --release --features record; tools\record-demo.ps1 -Exe ... -Work ... -Ffmpeg ... -Out demo.mp4
param([Parameter(Mandatory)] $Exe, [Parameter(Mandatory)] $Work, [Parameter(Mandatory)] $Ffmpeg, [Parameter(Mandatory)] $Out)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$ConfirmPreference = 'None'
$state = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PartSlide'
if (Test-Path $state) { throw "PartSlide was used on this PC before ($state exists). Not touching it." }
New-Item -ItemType Directory -Force $Work | Out-Null
$image = Join-Path $Work 'demo.vhdx'
if (Test-Path $image) { Remove-Item $image }
"create vdisk file=`"$image`" maximum=9400 type=expandable" | diskpart | Out-Null
Mount-DiskImage $image -NoDriveLetter | Out-Null
try {
    $disk = Get-DiskImage $image | Get-Disk
    if ($disk.BusType -ne 'File Backed Virtual' -or $disk.Location -ne $image) { throw 'not our disk' }
    Initialize-Disk $disk.Number -PartitionStyle GPT
    Get-Partition -DiskNumber $disk.Number -ErrorAction SilentlyContinue | Remove-Partition -Confirm:$false
    $at = 1MB
    $letters = [char[]](80..89) | Where-Object { -not (Test-Path "${_}:\") } | Select-Object -First 3
    $i = 0
    foreach ($p in @('Windows', 2048, 1800), @('Photos', 1024, 600), @('Games', 6144, 900)) {
        $q = New-Partition -DiskNumber $disk.Number -Offset $at -Size ($p[1] * 1MB)
        $q | Format-Volume -FileSystem NTFS -NewFileSystemLabel $p[0] -Confirm:$false | Out-Null
        $q | Add-PartitionAccessPath -AccessPath "$($letters[$i]):"
        fsutil file createnew "$($letters[$i]):\data.bin" ($p[2] * 1MB) | Out-Null
        $at += $p[1] * 1MB; $i++
    }
    $env:PARTSLIDE_RECORD = $Out
    $env:PARTSLIDE_FFMPEG = $Ffmpeg
    $p = Start-Process $Exe -PassThru
    if (-not $p.WaitForExit(240000)) { $p.Kill(); throw 'the recording did not finish' }
} finally {
    Dismount-DiskImage $image -Confirm:$false | Out-Null
    Remove-Item $image
    if (Test-Path $state) { Remove-Item $state -Recurse -Force }
}
