use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Power::{
    GetPwrCapabilities, POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
    PowerRequestSystemRequired, PowerSetRequest, SYSTEM_POWER_CAPABILITIES,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, OpenProcess, POWER_REQUEST_CONTEXT_SIMPLE_STRING, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, REASON_CONTEXT, REASON_CONTEXT_0,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_Profile, FOLDERID_ProgramData,
    FOLDERID_Public, FOLDERID_RoamingAppData, FOLDERID_Windows, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN, SW_SHOWNORMAL};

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

/// Whether Windows is shutting down or the user is signing out.
pub fn shutting_down() -> bool {
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// Free bytes on the disk holding `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let w = wide(existing.as_os_str());
    let mut available = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(available)
}

/// Stops Windows from putting the computer to sleep on its own while this
/// is alive. Windows shows `reason` in `powercfg /requests`. Sleep the user
/// asks for (closing the lid, the power button, Start > Sleep) still happens.
pub struct KeepAwake {
    handle: HANDLE,
    kinds: Vec<POWER_REQUEST_TYPE>,
}

// The request handle is not tied to a thread.
unsafe impl Send for KeepAwake {}
unsafe impl Sync for KeepAwake {}

/// Keeps the computer awake until the returned value is dropped. `None` when
/// Windows refused; the work then goes on without it.
pub fn keep_awake(reason: &str) -> Option<KeepAwake> {
    let mut text = wide(OsStr::new(reason));
    let context = REASON_CONTEXT {
        Version: 0, // POWER_REQUEST_CONTEXT_VERSION
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 { SimpleReasonString: text.as_mut_ptr() },
    };
    let handle = unsafe { PowerCreateRequest(&context) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut awake = KeepAwake { handle, kinds: Vec::new() };
    // On Modern Standby laptops running on battery, Windows ends a "system
    // required" request 5 minutes after the sleep timeout, then sleeps when
    // the screen turns off. Keeping the screen on is the only way to keep
    // such a laptop awake for a long download.
    let mut kinds = vec![PowerRequestSystemRequired];
    if modern_standby() {
        kinds.push(PowerRequestDisplayRequired);
    }
    for kind in kinds {
        if unsafe { PowerSetRequest(handle, kind) } != 0 {
            awake.kinds.push(kind);
        }
    }
    (!awake.kinds.is_empty()).then_some(awake)
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        unsafe {
            for &kind in &self.kinds {
                PowerClearRequest(self.handle, kind);
            }
            CloseHandle(self.handle);
        }
    }
}

/// Whether this computer uses Modern Standby (S0 low power idle) instead
/// of traditional sleep.
fn modern_standby() -> bool {
    let mut caps: SYSTEM_POWER_CAPABILITIES = unsafe { std::mem::zeroed() };
    unsafe { GetPwrCapabilities(&mut caps) != 0 && caps.AoAc != 0 }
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

fn registry_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(OsStr::new(key)), wide(OsStr::new(value)));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len])).filter(|s| !s.is_empty())
}

fn registry_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let (key, value) = (wide(OsStr::new(key)), wide(OsStr::new(value)));
    let mut data = 0u32;
    let mut size = 4u32;
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(data)
}

/// Steam's folder and program, from the registry.
pub fn steam_install() -> Option<(PathBuf, PathBuf)> {
    let root = registry_string(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath")
        .or_else(|| registry_string(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"))
        .or_else(|| registry_string(HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())?;
    let exe = registry_string(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamExe")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .unwrap_or_else(|| root.join("steam.exe"));
    Some((root, exe))
}

/// The program of a running process.
fn process_image(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut code = 0u32;
        let alive = GetExitCodeProcess(handle, &mut code) != 0 && code == 259; // STILL_ACTIVE
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let named = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size) != 0;
        CloseHandle(handle);
        (alive && named).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..size as usize])))
    }
}

/// The process id of the running Steam. Steam records it in the registry
/// while it runs; the process is checked too, in case Steam crashed.
pub fn steam_pid() -> Option<u32> {
    let pid = registry_dword(HKEY_CURRENT_USER, r"Software\Valve\Steam\ActiveProcess", "pid")?;
    (pid != 0 && is_steam(pid)).then_some(pid)
}

fn is_steam(pid: u32) -> bool {
    process_image(pid)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("steam.exe")))
        .unwrap_or(false)
}

pub fn steam_running() -> bool {
    steam_pid().is_some()
}

/// Whether the Steam process with this id is still running.
pub fn process_alive(pid: u32) -> bool {
    is_steam(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_awake_takes_and_releases_a_request() {
        let awake = keep_awake("Coffer test").expect("Windows refused the power request");
        assert!(awake.kinds.contains(&PowerRequestSystemRequired));
        drop(awake);
        // A second one works after the first is released.
        assert!(keep_awake("Coffer test").is_some());
    }
}
