//! Work that Windows itself does better: resizing NTFS and checking it.

use super::sys;
use crate::layout::Guid;
use std::io;
use std::os::windows::process::CommandExt;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Runs a program from System32 and returns its exit code and output.
fn run(program: &str, args: &[&str]) -> io::Result<(i32, String)> {
    let dir = sys::system_dir();
    let out = Command::new(dir.join(program))
        .args(args)
        .current_dir(&dir)
        // Load PowerShell modules from Windows only, never from a user's folder.
        .env("PSModulePath", dir.join(r"WindowsPowerShell\v1.0\Modules"))
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok((out.status.code().unwrap_or(-1), text))
}

/// Runs a Storage module script with `$p` set to the partition. Only numbers and GUIDs are ever
/// inserted into scripts. After a change to the table, Windows needs a moment to list it again.
fn with_partition(disk: u32, id: Guid, script: &str) -> io::Result<String> {
    let script = format!(
        "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
         try {{ for($i=0; ; $i++) {{ Update-HostStorageCache; \
         $p=@(Get-Partition -DiskNumber {disk} -ErrorAction SilentlyContinue | Where-Object Guid -eq '{{{id}}}'); \
         if($p.Count -eq 1){{break}}; if($i -ge 40){{throw 'Windows does not list the partition'}}; \
         Start-Sleep -Milliseconds 500 }}; $p=$p[0]; {script} }} \
         catch {{ [Console]::Out.Write($_.Exception.Message); exit 1 }}"
    );
    let args = ["-NoProfile", "-NonInteractive", "-Command", &script];
    let (code, text) = run(r"WindowsPowerShell\v1.0\powershell.exe", &args)?;
    if code == 0 { Ok(text) } else { Err(io::Error::other(text.trim().to_owned())) }
}

/// The smallest size Windows can shrink this partition to right now.
pub fn min_size(disk: u32, id: Guid) -> io::Result<u64> {
    let text = with_partition(disk, id, "[Console]::Out.Write(($p | Get-PartitionSupportedSize).SizeMin)")?;
    text.trim().parse().map_err(|_| io::Error::other("Windows did not report a minimum size"))
}

/// Resizes the partition and its file system.
pub fn resize(disk: u32, id: Guid, len: u64) -> io::Result<()> {
    with_partition(disk, id, &format!("$p | Resize-Partition -Size {len}")).map(drop)
}

/// Gives the partition this drive letter, unless it has it already. Windows usually remembers the
/// letter of a partition that comes back, but not always.
pub fn set_letter(disk: u32, id: Guid, letter: char) -> io::Result<()> {
    if !letter.is_ascii_uppercase() {
        return Err(io::Error::other("not a drive letter"));
    }
    let script = format!("if($p.DriveLetter -ne '{letter}'){{ $p | Set-Partition -NewDriveLetter {letter} }}");
    with_partition(disk, id, &script).map(drop)
}

/// Checks an NTFS volume. With `online` it also works while files are open, and Windows repairs small
/// problems on the way. Then only a second, clean check counts.
pub fn check_volume(path: &str, online: bool) -> io::Result<()> {
    let args: &[&str] = if online { &[path, "/scan"] } else { &[path] };
    for _ in 0..if online { 2 } else { 1 } {
        if run("chkdsk.exe", args)?.0 == 0 {
            return Ok(());
        }
    }
    Err(io::Error::other(format!("has file system errors that are still there. Run chkdsk {path} /f, then try again")))
}

fn powershell(script: &str) -> io::Result<String> {
    let script = format!(
        "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; try {{ {script} }} \
         catch {{ [Console]::Out.Write($_.Exception.Message); exit 1 }}"
    );
    let (code, text) =
        run(r"WindowsPowerShell\v1.0\powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &script])?;
    if code == 0 { Ok(text) } else { Err(io::Error::other(text.trim().to_owned())) }
}

const MEMORY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";

/// Letters of the drives whose page file is in use right now.
pub fn page_files() -> Vec<char> {
    let text = run("reg.exe", &["query", MEMORY, "/v", "ExistingPageFiles"]).map(|r| r.1).unwrap_or_default();
    text.split(r"\??\").skip(1).filter_map(|t| t.chars().next()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Moves the page file from one drive to another. Windows does it at the next restart.
pub fn move_page_file(from: char, to: char) -> io::Result<()> {
    if !from.is_ascii_uppercase() || !to.is_ascii_uppercase() {
        return Err(io::Error::other("not a drive letter"));
    }
    powershell(&format!(
        "$k='Registry::{MEMORY}'; $v=@((Get-ItemProperty $k).PagingFiles | \
         Where-Object {{ $_ -and $_ -notmatch '^[{from}{to}?]:' }}) + '{to}:\\pagefile.sys 0 0'; \
         Set-ItemProperty $k PagingFiles ([string[]]$v) -Type MultiString"
    ))
    .map(drop)
}

pub fn free_space(letter: char) -> io::Result<u64> {
    if !letter.is_ascii_alphabetic() {
        return Err(io::Error::other("not a drive letter"));
    }
    let script = format!(
        "$v=Get-Volume {letter}; if($v.FileSystemType -ne 'NTFS' -or $v.DriveType -ne 'Fixed'){{throw 'this needs a \
         built-in NTFS drive'}}; [Console]::Out.Write($v.SizeRemaining)"
    );
    powershell(&script)?.trim().parse().map_err(|_| io::Error::other("Windows did not report the free space"))
}

/// Copies a folder with times, permissions and owners.
pub fn robocopy(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
    let (Some(from), Some(to)) = (from.to_str(), to.to_str()) else {
        return Err(io::Error::other("this name is not supported"));
    };
    let options = "/E /COPY:DATSO /DCOPY:DAT /R:1 /W:1 /J /XJ /NP /NFL /NDL /NJH /NJS";
    let mut args = vec![from, to];
    args.extend(options.split(' '));
    // Below 8 means that everything was copied.
    match run("robocopy.exe", &args)? {
        (0..8, _) => Ok(()),
        (_, text) => Err(io::Error::other(format!("Windows could not copy everything. {}", text.trim()))),
    }
}

/// What a disk says about itself. Not every disk reports every value.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Health {
    pub number: String,
    pub name: String,
    pub media: String,
    pub health: String,
    pub temperature: Option<u64>,
    pub wear: Option<u64>,
    pub hours: Option<u64>,
    pub read_errors: Option<u64>,
    pub write_errors: Option<u64>,
}

pub fn health() -> io::Result<Vec<Health>> {
    let text = powershell(
        "$d=@(Get-PhysicalDisk | Sort-Object DeviceId | ForEach-Object { \
         $r=$_ | Get-StorageReliabilityCounter -ErrorAction SilentlyContinue; \
         [pscustomobject]@{number=[string]$_.DeviceId; name=[string]$_.FriendlyName; media=[string]$_.MediaType; \
         health=[string]$_.HealthStatus; temperature=$r.Temperature; wear=$r.Wear; hours=$r.PowerOnHours; \
         read_errors=$r.ReadErrorsUncorrected; write_errors=$r.WriteErrorsUncorrected} }); \
         [Console]::Out.Write((ConvertTo-Json -InputObject $d -Compress))",
    )?;
    serde_json::from_str(&text).map_err(io::Error::other)
}
