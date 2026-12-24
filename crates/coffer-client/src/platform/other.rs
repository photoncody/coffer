use std::io;
use std::path::Path;

/// A started process.
pub struct Process(std::process::Child);

impl Process {
    pub fn wait(mut self) -> io::Result<u32> {
        let status = self.0.wait()?;
        Ok(status.code().unwrap_or(1) as u32)
    }
}

/// Starts a program. Arguments are split on whitespace; there is no shell
/// quoting here yet (the Linux client is not built).
pub fn start(program: &Path, args: &str, working_dir: Option<&Path>) -> io::Result<Process> {
    let mut command = std::process::Command::new(program);
    command.args(args.split_whitespace());
    if let Some(dir) = working_dir {
        command.current_dir(dir);
    }
    command.spawn().map(Process)
}

/// Keeps the computer awake while alive. Only implemented on Windows so far.
pub struct KeepAwake;

pub fn keep_awake(_reason: &str) -> Option<KeepAwake> {
    None
}

/// Whether the computer is shutting down or the user is signing out. Only
/// checked on Windows so far.
pub fn shutting_down() -> bool {
    false
}

/// Not implemented outside Windows yet; the disk-space check is skipped.
pub fn free_space(_path: &Path) -> Option<u64> {
    None
}

/// The folders save paths are resolved against, for a game installed in
/// `install_dir` (Linux layout; the Linux client is not built yet).
pub fn save_environment(install_dir: &Path) -> coffer_core::saves::SaveEnvironment {
    use coffer_core::saves::{Os, SaveEnvironment, Store};
    let home = std::env::var("HOME").unwrap_or_default();
    let xdg = |var: &str, fallback: &str| std::env::var(var).ok().or_else(|| Some(format!("{home}/{fallback}")));
    SaveEnvironment {
        os: Os::Linux,
        stores: vec![Store::Gog],
        root: install_dir.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        game_dir: install_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        user_name: std::env::var("USER").unwrap_or_default(),
        xdg_data: xdg("XDG_DATA_HOME", ".local/share"),
        xdg_config: xdg("XDG_CONFIG_HOME", ".config"),
        home,
        win_app_data: None,
        win_local_app_data: None,
        win_local_app_data_low: None,
        win_documents: None,
        win_public: None,
        win_program_data: None,
        win_dir: None,
    }
}

/// Steam's folder and program. Only looked up on Windows so far.
pub fn steam_install() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    None
}

/// Whether Steam is running. Only checked on Windows so far.
pub fn steam_running() -> bool {
    false
}

pub fn steam_pid() -> Option<u32> {
    None
}

pub fn process_alive(_pid: u32) -> bool {
    false
}
