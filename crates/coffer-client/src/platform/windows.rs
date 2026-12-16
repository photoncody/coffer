use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_Profile, FOLDERID_ProgramData,
    FOLDERID_Public, FOLDERID_RoamingAppData, FOLDERID_Windows, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// A started process. Waiting consumes it; dropping it closes the handle.
pub struct Process(HANDLE);

// The handle is only used from one thread at a time.
unsafe impl Send for Process {}

impl Process {
    /// Blocks until the process exits and returns its exit code.
    pub fn wait(self) -> io::Result<u32> {
        unsafe {
            WaitForSingleObject(self.0, INFINITE);
            let mut code = 0u32;
            if GetExitCodeProcess(self.0, &mut code) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(code)
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Starts a program the way Explorer would. Programs that need
/// administrator rights (most installers) get the Windows UAC prompt instead
/// of failing.
pub fn start(program: &Path, args: &str, working_dir: Option<&Path>) -> io::Result<Process> {
    let file = wide(program.as_os_str());
    let params = wide(OsStr::new(args));
    let dir = working_dir.map(|d| wide(d.as_os_str()));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.lpDirectory = dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "it needs administrator rights and the Windows prompt was declined",
            ));
        }
        return Err(err);
    }
    if info.hProcess.is_null() {
        return Err(io::Error::other("Windows did not return a process to wait for"));
    }
    Ok(Process(info.hProcess))
}

/// Free bytes on the disk holding `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let w = wide(existing.as_os_str());
    let mut available = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(available)
}

/// A Windows known folder, e.g. Documents. Unlike environment variables
/// this follows redirection (Documents moved to OneDrive or another disk).
fn known_folder(id: &windows_sys::core::GUID) -> Option<String> {
    let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) };
    let result = (hr == 0 && !raw.is_null()).then(|| {
        let len = (0..).take_while(|&i| unsafe { *raw.add(i) } != 0).count();
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(raw, len) })
    });
    unsafe { CoTaskMemFree(raw as *const std::ffi::c_void) };
    result
}

/// The folders save paths are resolved against, for a game installed in
/// `install_dir`.
pub fn save_environment(install_dir: &Path) -> coffer_core::saves::SaveEnvironment {
    use coffer_core::saves::{Os, SaveEnvironment, Store};
    let env = |name: &str| std::env::var(name).ok();
    SaveEnvironment {
        os: Os::Windows,
        stores: vec![Store::Gog],
        root: install_dir.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        game_dir: install_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        home: known_folder(&FOLDERID_Profile).or_else(|| env("USERPROFILE")).unwrap_or_default(),
        user_name: env("USERNAME").unwrap_or_default(),
        win_app_data: known_folder(&FOLDERID_RoamingAppData).or_else(|| env("APPDATA")),
        win_local_app_data: known_folder(&FOLDERID_LocalAppData).or_else(|| env("LOCALAPPDATA")),
        win_local_app_data_low: known_folder(&FOLDERID_LocalAppDataLow),
        win_documents: known_folder(&FOLDERID_Documents),
        win_public: known_folder(&FOLDERID_Public).or_else(|| env("PUBLIC")),
        win_program_data: known_folder(&FOLDERID_ProgramData).or_else(|| env("PROGRAMDATA")),
        win_dir: known_folder(&FOLDERID_Windows).or_else(|| env("WINDIR")),
        xdg_data: None,
        xdg_config: None,
    }
}
