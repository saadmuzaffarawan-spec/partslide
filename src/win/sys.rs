//! Thin safe wrappers around the Win32 calls PartSlide needs.
//!
//! Control-code buffers are passed as plain bytes and parsed by the callers with bounds checks,
//! so no Windows structure is ever cast from or to a pointer.

use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, GetDriveTypeW, GetVolumeInformationByHandleW,
};
use windows::Win32::System::Com::{CoCreateGuid, CoTaskMemFree};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_SYSTEM_REQUIRED, GetSystemPowerStatus, SYSTEM_POWER_STATUS, SetThreadExecutionState,
};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, IsUserAnAdmin, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

fn err(e: windows::core::Error) -> io::Error {
    // Win32 errors come wrapped as HRESULT 0x8007xxxx; unwrap them for a familiar message.
    let code = e.code().0 as u32;
    if code >> 16 == 0x8007 { io::Error::from_raw_os_error((code & 0xFFFF) as i32) } else { io::Error::other(e) }
}

/// Opens a disk or volume device, shared with everybody else.
pub fn open_device(path: &str, write: bool) -> io::Result<File> {
    let flags = if write { FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_WRITE_THROUGH.0 } else { FILE_FLAG_NO_BUFFERING.0 };
    std::fs::OpenOptions::new().read(true).write(write).share_mode(3).custom_flags(flags).open(path)
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

/// Sends a control code that uses plain input and output buffers (no embedded pointers).
/// Returns the number of bytes written to `output`.
pub fn ioctl(file: &File, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
    let mut returned = 0;
    let (in_len, out_len) = (input.len() as u32, output.len() as u32);
    // SAFETY: the handle is open for the duration of the call, both buffers are valid for the
    // lengths given, and without OVERLAPPED the kernel is finished with them on return.
    unsafe {
        DeviceIoControl(
            handle(file),
            code,
            (in_len > 0).then_some(input.as_ptr().cast()),
            in_len,
            (out_len > 0).then_some(output.as_mut_ptr().cast()),
            out_len,
            Some(&mut returned),
            None,
        )
    }
    .map_err(err)?;
    Ok(returned as usize)
}

/// Label and file system name of a mounted volume.
pub fn volume_info(file: &File) -> io::Result<(String, String)> {
    let (mut label, mut fs) = ([0u16; 261], [0u16; 261]);
    // SAFETY: the handle is open and the buffers are passed with their real lengths.
    unsafe { GetVolumeInformationByHandleW(handle(file), Some(&mut label), None, None, None, Some(&mut fs)) }
        .map_err(err)?;
    Ok((text(&label), text(&fs)))
}

pub fn text(wide: &[u16]) -> String {
    String::from_utf16_lossy(wide.split(|c| *c == 0).next().unwrap_or_default())
}

pub fn is_fixed_drive(letter: char) -> bool {
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: the string is null-terminated and lives until the call returns.
    unsafe { GetDriveTypeW(&HSTRING::from(format!("{letter}:\\"))) == DRIVE_FIXED }
}

pub fn system_dir() -> PathBuf {
    let mut buf = [0u16; 261];
    // SAFETY: the buffer is passed with its real length.
    unsafe { GetSystemDirectoryW(Some(&mut buf)) };
    text(&buf).into()
}

/// Drive letter of the running Windows.
pub fn windows_letter() -> Option<char> {
    let mut buf = [0u16; 261];
    // SAFETY: the buffer is passed with its real length.
    unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) };
    text(&buf).chars().next()
}

pub fn fonts_dir() -> PathBuf {
    system_dir().with_file_name("Fonts")
}

/// `C:\Program Files`, asked from Windows rather than from an environment variable.
pub fn program_files() -> io::Result<PathBuf> {
    // SAFETY: the call returns a null-terminated string that we copy and then free once.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).map_err(err)?;
        let path = p.to_string();
        CoTaskMemFree(Some(p.0.cast()));
        path.map(PathBuf::from).map_err(io::Error::other)
    }
}

pub fn new_guid() -> io::Result<crate::layout::Guid> {
    // SAFETY: no preconditions.
    let g = unsafe { CoCreateGuid() }.map_err(err)?;
    Ok(crate::layout::Guid::new(g.data1, g.data2, g.data3, u64::from_be_bytes(g.data4)))
}

pub fn is_elevated() -> bool {
    // SAFETY: no preconditions.
    unsafe { IsUserAnAdmin() }.as_bool()
}

pub fn on_battery() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: the pointer is valid for the call.
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.ACLineStatus == 0
}

/// Keeps the PC from going to sleep on its own while the value exists (on the same thread).
pub struct StayAwake;

impl StayAwake {
    pub fn new() -> Self {
        // SAFETY: no preconditions.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        Self
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        // SAFETY: no preconditions.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Starts this program again with administrator rights (Windows asks the user).
pub fn relaunch_as_admin() -> io::Result<()> {
    let exe = HSTRING::from(std::env::current_exe()?.as_path());
    // SAFETY: all strings are null-terminated and live until the call returns.
    let r = unsafe { ShellExecuteW(None, w!("runas"), &exe, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    if r.0 as usize > 32 { Ok(()) } else { Err(io::Error::last_os_error()) }
}
