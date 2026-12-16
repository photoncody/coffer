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

/// Not implemented outside Windows yet; the disk-space check is skipped.
pub fn free_space(_path: &Path) -> Option<u64> {
    None
}
