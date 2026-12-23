<#
End-to-end test on virtual disks. Run as administrator after `cargo build --release`.

It creates its own VHDX files below -Work, attaches them, and gives PartSlide only the disk
numbers of those files. The program is never started with --real-disk, so it refuses any other
disk by itself as well. Everything is detached and deleted at the end.
#>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Work,
    [string[]] $Only = @('neighbour', 'between', 'left', 'gap', '4k', 'kill', 'undo', 'refuse')
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$ConfirmPreference = 'None'
$Exe = (Resolve-Path $Exe).Path
$state = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PartSlide\state'
if (Test-Path (Split-Path $state)) { throw "PartSlide was used on this PC before ($state exists). Not touching it." }
New-Item -ItemType Directory -Force $Work | Out-Null

Add-Type @'
using System; using System.IO; using System.Runtime.InteropServices; using System.Security.Cryptography;
public static class Vhd {
    [StructLayout(LayoutKind.Sequential)] struct StorageType { public uint Id; public Guid Vendor; }
    [StructLayout(LayoutKind.Sequential)] struct Params {
        public int Version; public Guid Id; public ulong Size; public uint Block; public uint Sector;
        public uint PhysicalSector; public IntPtr Parent; public IntPtr Source; public int OpenFlags;
        public StorageType ParentType; public StorageType SourceType; public Guid Resiliency; }
    [DllImport("virtdisk.dll", CharSet = CharSet.Unicode)]
    static extern int CreateVirtualDisk(ref StorageType type, string path, int access, IntPtr security,
        int flags, int providerFlags, ref Params p, IntPtr overlapped, out IntPtr handle);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    public static void Create(string path, ulong size, uint sector) {
        var type = new StorageType { Id = 3, Vendor = new Guid("EC984AEC-A0F9-47e9-901F-71415A66345B") };
        var p = new Params { Version = 2, Size = size, Sector = sector, PhysicalSector = 4096 };
        IntPtr h; int e = CreateVirtualDisk(ref type, path, 0, IntPtr.Zero, 0, 0, ref p, IntPtr.Zero, out h);
        if (e != 0) throw new System.ComponentModel.Win32Exception(e);
        CloseHandle(h);
    }
    public static void Fill(string dir, int seed, int small, int bigMb) {
        var r = new Random(seed); Directory.CreateDirectory(dir);
        for (int i = 0; i < small; i++) {
            var sub = Path.Combine(dir, "d" + i % 20); Directory.CreateDirectory(sub);
            var b = new byte[r.Next(0, 40000)]; r.NextBytes(b); File.WriteAllBytes(Path.Combine(sub, "f" + i), b); }
        var m = new byte[1 << 20];
        using (var f = File.Create(Path.Combine(dir, "big.bin")))
            for (int i = 0; i < bigMb; i++) { r.NextBytes(m); f.Write(m, 0, m.Length); }
    }
    public static string Hash(string dir) {
        var files = Directory.GetFiles(dir, "*", SearchOption.AllDirectories); Array.Sort(files, StringComparer.Ordinal);
        using (var all = IncrementalHash.CreateHash(HashAlgorithmName.SHA256)) using (var one = SHA256.Create()) {
            foreach (var f in files) using (var s = File.OpenRead(f)) {
                all.AppendData(System.Text.Encoding.UTF8.GetBytes(f.Substring(dir.Length))); all.AppendData(one.ComputeHash(s)); }
            return files.Length + " files " + BitConverter.ToString(all.GetHashAndReset()).Replace("-", "").Substring(0, 16); }
    }
}
'@

$MB = 1MB
$images = @()
$results = @()

function Get-Letter {
    $used = [IO.DriveInfo]::GetDrives().Name | ForEach-Object { $_[0] }
    [char[]](90..71) | Where-Object { $_ -notin $used } | Select-Object -First 1
}

# Parts: @{ MB; Fs = NTFS|exFAT|FAT32; Kind = basic|recovery; Files; Big }, or a number for a gap in MB.
function New-TestDisk([string] $name, [int] $sector, [object[]] $parts) {
    $path = Join-Path $Work "$name.vhdx"
    if (Test-Path $path) { Remove-Item $path }
    $total = 64 + ($parts | ForEach-Object { if ($_ -is [int]) { $_ } else { $_.MB } } | Measure-Object -Sum).Sum
    [Vhd]::Create($path, [uint64]$total * $MB, $sector)
    $script:images += $path
    Mount-DiskImage $path -NoDriveLetter | Out-Null
    $n = Get-Number $path
    Initialize-Disk $n -PartitionStyle GPT
    Get-Partition -DiskNumber $n -ErrorAction SilentlyContinue | Remove-Partition -Confirm:$false
    $at = 1 * $MB
    $made = @()
    foreach ($p in $parts) {
        if ($p -is [int]) { $at += $p * $MB; continue }
        $q = New-Partition -DiskNumber $n -Offset $at -Size ($p.MB * $MB)
        $fs = if ($p.Fs) { $p.Fs } else { 'NTFS' }
        $q | Format-Volume -FileSystem $fs -NewFileSystemLabel "P$($made.Count + 1)" -Confirm:$false | Out-Null
        $letter = Get-Letter
        $q | Add-PartitionAccessPath -AccessPath "${letter}:"
        if ($p.Files) { [Vhd]::Fill("${letter}:\data", $made.Count + 7, $p.Files, $p.Big) }
        $made += [pscustomobject]@{ Letter = $letter; Guid = $q.Guid; Size = [uint64]$p.MB * $MB; Hash = $null; Fs = $fs }
        if ($p.Kind -eq 'recovery') { $q | Set-Partition -GptType '{de94bba4-06d1-4d40-a16a-bfd50179d6ac}' }
        $at += $p.MB * $MB
    }
    foreach ($m in $made) { if (Test-Path "$($m.Letter):\data") { $m.Hash = [Vhd]::Hash("$($m.Letter):\data") } }
    @{ Path = $path; Parts = $made }
}

# The number of an attached image, after making sure that it really is our file.
function Get-Number([string] $path) {
    $disk = Get-DiskImage $path | Get-Disk
    if ($disk.BusType -ne 'File Backed Virtual' -or $disk.Location -ne $path) { throw "disk $($disk.Number) is not $path" }
    $disk.Number
}

function Get-Args($disk, [string] $verb, [string] $from, [string] $to, [string] $size) {
    @($verb, '--disk', (Get-Number $disk.Path), '--from', $from, '--to', $to, '--size', $size, '--yes')
}

function Invoke-Tool([string[]] $arguments) {
    $old = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $out = & $Exe @arguments 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE; $ErrorActionPreference = $old
    [pscustomobject]@{ Code = $code; Text = ($out | Where-Object { $_ -notmatch '^\s+(Checking|Copying) ' }) -join "`n" }
}

# Changes: MB each partition gained (or lost). Sizes, letters, hashes and chkdsk must all agree.
function Assert-Disk($disk, [int[]] $changes) {
    $n = Get-Number $disk.Path
    Update-HostStorageCache
    for ($i = 0; $i -lt $disk.Parts.Count; $i++) {
        $m = $disk.Parts[$i]
        $p = Get-Partition -DiskNumber $n | Where-Object Guid -eq $m.Guid
        if (-not $p) { throw "partition $($i + 1) is missing" }
        $want = $m.Size + $changes[$i] * $MB
        if ($p.Size -ne $want) { throw "partition $($i + 1) has $($p.Size) bytes, expected $want" }
        if ("$($p.DriveLetter)" -ne "$($m.Letter)") { throw "partition $($i + 1) lost its letter $($m.Letter): '$($p.DriveLetter)'" }
        $v = Get-Volume -DriveLetter $m.Letter
        if ($m.Fs -eq 'NTFS' -and [math]::Abs($v.Size - $want) -gt 70KB) { throw "file system $($i + 1) has $($v.Size) bytes" }
        if ($m.Hash -and [Vhd]::Hash("$($m.Letter):\data") -ne $m.Hash) { throw "files on partition $($i + 1) changed" }
        chkdsk "$($m.Letter):" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "chkdsk code $LASTEXITCODE on partition $($i + 1)" }
    }
}

function Assert-Ok($r) { if ($r.Code -ne 0) { throw "PartSlide failed: $($r.Text)" } }

# Kills PartSlide `ms` after it reports copying, then detaches the disk, like a power cut.
function Invoke-Kill($disk, [string[]] $arguments, [int] $ms) {
    $log = Join-Path $Work 'kill.log'
    $p = Start-Process $Exe -ArgumentList $arguments -RedirectStandardOutput $log -PassThru -WindowStyle Hidden
    while (-not $p.HasExited -and -not (Select-String -Path $log -Pattern 'Copying' -Quiet)) { Start-Sleep -Milliseconds 5 }
    Start-Sleep -Milliseconds $ms
    $running = -not $p.HasExited
    if ($running) { $p.Kill() }
    $p.WaitForExit()
    Dismount-DiskImage $disk.Path -Confirm:$false | Out-Null
    Mount-DiskImage $disk.Path | Out-Null
    $running
}

$tests = [ordered]@{
    neighbour = {
        $d = New-TestDisk 'neighbour' 512 @{ MB = 400; Files = 200; Big = 50 }, @{ MB = 900; Files = 600; Big = 250 }
        Assert-Ok (Invoke-Tool (Get-Args $d apply $d.Parts[1].Letter $d.Parts[0].Letter 300M))
        Assert-Disk $d 300, -300
    }
    between = {
        $d = New-TestDisk 'between' 512 @{ MB = 300; Files = 100; Big = 20 }, @{ MB = 200; Files = 100; Big = 60; Kind = 'recovery' }, @{ MB = 800; Files = 400; Big = 200 }
        # Setting the recovery type takes the letter away, so ask for the partition by number.
        $r = Invoke-Tool (Get-Args $d apply $d.Parts[2].Letter $d.Parts[0].Letter 200M)
        Assert-Ok $r
        $n = Get-Number $d.Path
        $p = Get-Partition -DiskNumber $n | Where-Object Guid -eq $d.Parts[1].Guid
        if ($p.Type -ne 'Recovery') { throw 'the recovery partition lost its type' }
        $p | Set-Partition -GptType '{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}'
        if (-not (Get-Partition -DiskNumber $n | Where-Object Guid -eq $d.Parts[1].Guid).DriveLetter) {
            Get-Partition -DiskNumber $n | Where-Object Guid -eq $d.Parts[1].Guid | Add-PartitionAccessPath -AccessPath "$($d.Parts[1].Letter):"
        }
        Assert-Disk $d 200, 0, -200
    }
    left = {
        $d = New-TestDisk 'left' 512 @{ MB = 800; Files = 300; Big = 200 }, @{ MB = 300; Files = 200; Big = 80 }, @{ MB = 300; Files = 200; Big = 80 }
        Assert-Ok (Invoke-Tool (Get-Args $d apply $d.Parts[0].Letter $d.Parts[2].Letter 150M))
        Assert-Disk $d -150, 0, 150
    }
    gap = {
        $d = New-TestDisk 'gap' 512 @{ MB = 300; Files = 100; Big = 50 }, @{ MB = 300; Files = 100; Big = 50 }, 400
        Assert-Ok (Invoke-Tool (Get-Args $d apply gap1 $d.Parts[0].Letter 350M))
        Assert-Disk $d 350, 0
    }
    '4k' = {
        $d = New-TestDisk 'sector4k' 4096 @{ MB = 400; Files = 200; Big = 50 }, @{ MB = 700; Files = 400; Big = 200 }
        Assert-Ok (Invoke-Tool (Get-Args $d apply $d.Parts[1].Letter $d.Parts[0].Letter 200M))
        Assert-Disk $d 200, -200
    }
    kill = {
        # A small distance makes the copy long and forces many overlapping batches.
        $d = New-TestDisk 'kill' 512 @{ MB = 300; Files = 100; Big = 20 }, @{ MB = 1600; Files = 800; Big = 700 }
        $kills = 0
        if (Invoke-Kill $d (Get-Args $d apply $d.Parts[1].Letter $d.Parts[0].Letter 64M) 150) { $kills++ }
        foreach ($ms in 0, 90, 260, 30, 170) { if (Invoke-Kill $d @('resume') $ms) { $kills++ } }
        if ($kills -lt 2) { throw "only $kills interruptions hit the copy" }
        $r = Invoke-Tool @('resume')
        if ($r.Code -ne 0 -and $r.Text -notmatch 'nothing to resume') { throw $r.Text }
        Write-Host "    interrupted $kills times"
        Assert-Disk $d 64, -64
    }
    undo = {
        # Moving further than the partition is long keeps the original intact all the way.
        $d = New-TestDisk 'undo' 512 @{ MB = 300; Files = 100; Big = 20 }, @{ MB = 700; Files = 300; Big = 400 }, 900
        if (-not (Invoke-Kill $d (Get-Args $d apply gap1 $d.Parts[0].Letter 800M) 20)) { throw 'finished before it could be interrupted' }
        Assert-Ok (Invoke-Tool @('undo'))
        Assert-Disk $d 0, 0
    }
    refuse = {
        $d = New-TestDisk 'refuse' 512 @{ MB = 300; Files = 50; Big = 10 }, @{ MB = 300; Fs = 'exFAT'; Files = 50; Big = 10 }, @{ MB = 600; Files = 50; Big = 10 }
        $r = Invoke-Tool (Get-Args $d apply $d.Parts[2].Letter $d.Parts[0].Letter 100M)
        if ($r.Code -eq 0 -or $r.Text -notmatch 'exFAT') { throw "exFAT was not refused: $($r.Text)" }
        Assert-Disk $d 0, 0, 0
        $e = New-TestDisk 'inuse' 512 @{ MB = 300; Files = 50; Big = 10 }, @{ MB = 300; Files = 50; Big = 10 }, 200
        $open = [IO.File]::Open("$($e.Parts[1].Letter):\data\big.bin", 'Open', 'Read', 'ReadWrite')
        try { $r = Invoke-Tool (Get-Args $e apply gap1 $e.Parts[0].Letter 150M) } finally { $open.Dispose() }
        if ($r.Code -eq 0 -or $r.Text -notmatch 'in use') { throw "a volume in use was not refused: $($r.Text)" }
        if ((Invoke-Tool @('undo')).Text -notmatch 'nothing to undo') { throw 'a refused job left something behind' }
        Assert-Disk $e 0, 0
    }
}

$failed = 0
try {
    foreach ($name in $tests.Keys | Where-Object { $_ -in $Only }) {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        try {
            & $tests[$name]
            Write-Host ("PASS {0} ({1:n0} s)" -f $name, $clock.Elapsed.TotalSeconds)
        } catch {
            $failed++
            Write-Host ("FAIL {0}: {1} (line {2})" -f $name, $_.Exception.Message, $_.InvocationInfo.ScriptLineNumber)
        }
        # A failed test may leave a job behind; the next test must start clean.
        foreach ($i in $images) { Dismount-DiskImage $i -Confirm:$false -ErrorAction SilentlyContinue | Out-Null; Remove-Item $i -ErrorAction SilentlyContinue }
        $images = @()
        Remove-Item (Join-Path $state '*') -Recurse -Force -ErrorAction SilentlyContinue
    }
} finally {
    foreach ($i in $images) { Dismount-DiskImage $i -Confirm:$false -ErrorAction SilentlyContinue | Out-Null; Remove-Item $i -ErrorAction SilentlyContinue }
    if (Test-Path $state) { Remove-Item (Split-Path $state) -Recurse -Force }
}
if ($failed) { Write-Host "$failed failed"; exit 1 }
Write-Host 'All end-to-end tests passed.'
