//! The operating-system specific part of the client: starting installers
//! and games, and free disk space. Windows is implemented; other systems get
//! a minimal version so the client builds and its tests run there, and a
//! Linux client can be added by filling this module in.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(not(windows))]
mod other;
#[cfg(not(windows))]
pub use self::other::*;

/// Whether installers built for Windows can run here.
pub const RUNS_WINDOWS_INSTALLERS: bool = cfg!(windows);
