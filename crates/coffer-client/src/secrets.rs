//! Where the device token is kept: Windows Credential Manager on Windows,
//! a private file elsewhere (the Linux client is not built yet).

use std::path::PathBuf;

use anyhow::Result;

pub struct SecretStore {
    #[cfg_attr(windows, allow(dead_code))]
    dir: PathBuf,
}

impl SecretStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

#[cfg(windows)]
impl SecretStore {
    const SERVICE: &'static str = "Coffer";

    fn entry(server: &str) -> Result<keyring::Entry> {
        Ok(keyring::Entry::new(Self::SERVICE, &format!("device-token:{server}"))?)
    }

    pub fn load(&self, server: &str) -> Option<String> {
        Self::entry(server).ok()?.get_password().ok()
    }

    pub fn store(&self, server: &str, token: &str) -> Result<()> {
        Self::entry(server)?.set_password(token)?;
        Ok(())
    }

    pub fn delete(&self, server: &str) {
        if let Ok(entry) = Self::entry(server) {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(not(windows))]
impl SecretStore {
    fn file(&self, server: &str) -> PathBuf {
        let safe: String = server.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        self.dir.join(format!("token-{safe}"))
    }

    pub fn load(&self, server: &str) -> Option<String> {
        std::fs::read_to_string(self.file(server)).ok().map(|s| s.trim().to_string())
    }

    pub fn store(&self, server: &str, token: &str) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::create_dir_all(&self.dir)?;
        let mut file =
            std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(self.file(server))?;
        file.write_all(token.as_bytes())?;
        Ok(())
    }

    pub fn delete(&self, server: &str) {
        let _ = std::fs::remove_file(self.file(server));
    }
}
