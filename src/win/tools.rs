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

/// Checks an NTFS volume without changing it. `online` also works while files are open.
pub fn check_volume(path: &str, online: bool) -> io::Result<()> {
    let args: &[&str] = if online { &[path, "/scan"] } else { &[path] };
    let (code, text) = run("chkdsk.exe", args)?;
    if code == 0 {
        return Ok(());
    }
    let lines: Vec<_> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" ");
    Err(io::Error::other(format!("chkdsk is not satisfied (code {code}): {tail}")))
}
