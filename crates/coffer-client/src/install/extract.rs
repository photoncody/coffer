//! Unpacking `.zip`, `.7z` and `.rar` archives.
//!
//! Entries whose path would land outside the destination folder (`..`,
//! absolute paths) are refused, so a malicious archive cannot write
//! anywhere else on the disk.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use coffer_core::filename::ArchiveFormat;

/// Reports (bytes written, total bytes) from the extracting thread.
pub type Progress<'a> = &'a mut (dyn FnMut(u64, u64) + Send);

/// Extracts `archive` into `dest` (created if needed). Blocking: run it on a
/// blocking thread.
pub fn extract(
    archive: &Path,
    format: ArchiveFormat,
    dest: &Path,
    cancel: &Arc<AtomicBool>,
    progress: Progress<'_>,
) -> Result<()> {
    std::fs::create_dir_all(dest).with_context(|| format!("cannot create {}", dest.display()))?;
    match format {
        ArchiveFormat::Zip => extract_zip(archive, dest, cancel, progress),
        ArchiveFormat::SevenZip => extract_7z(archive, dest, cancel, progress),
        ArchiveFormat::Rar => extract_rar(archive, dest, cancel, progress),
    }
}

/// A relative path that stays inside the destination, or `None`.
fn safe_relative(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(name.replace('\\', "/"));
    let ok = !name.is_empty() && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    ok.then_some(path)
}

fn copy_with_progress(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    done: &mut u64,
    total: u64,
    cancel: &AtomicBool,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<()> {
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        writer.write_all(&buf[..n]).context("writing extracted files failed (is the disk full?)")?;
        *done += n as u64;
        progress(*done, total);
    }
}

fn extract_zip(archive: &Path, dest: &Path, cancel: &AtomicBool, progress: Progress<'_>) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).context("not a valid zip archive")?;
    let total: u64 = (0..zip.len()).filter_map(|i| zip.by_index_raw(i).ok().map(|f| f.size())).sum();
    let mut done = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            bail!("the archive contains an unsafe path: {}", entry.name());
        };
        let out = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut writer = std::io::BufWriter::new(
            std::fs::File::create(&out).with_context(|| format!("cannot create {}", out.display()))?,
        );
        copy_with_progress(&mut entry, &mut writer, &mut done, total, cancel, progress)?;
        writer.flush()?;
    }
    progress(total, total);
    Ok(())
}

fn extract_7z(archive: &Path, dest: &Path, cancel: &AtomicBool, progress: Progress<'_>) -> Result<()> {
    let listing = sevenz_rust2::Archive::open(archive).map_err(|e| anyhow!("not a valid 7z archive: {e}"))?;
    let total: u64 = listing.files.iter().map(|f| f.size).sum();
    drop(listing);
    let mut done = 0u64;
    let mut unsafe_name: Option<String> = None;
    let result = sevenz_rust2::decompress_file_with_extract_fn(archive, dest, |entry, reader, path| {
        if cancel.load(Ordering::Relaxed) {
            return Err(sevenz_rust2::Error::Other("cancelled".into()));
        }
        if safe_relative(&entry.name).is_none() {
            unsafe_name = Some(entry.name.clone());
            return Err(sevenz_rust2::Error::Other("unsafe path".into()));
        }
        let mut counting = CountingReader { inner: reader, done: &mut done, total, cancel, progress: &mut *progress };
        sevenz_rust2::default_entry_extract_fn(entry, &mut counting, path)
    });
    if let Some(name) = unsafe_name {
        bail!("the archive contains an unsafe path: {name}");
    }
    if cancel.load(Ordering::Relaxed) && result.is_err() {
        bail!("cancelled");
    }
    match result {
        Err(sevenz_rust2::Error::Other(msg)) if msg == "cancelled" => bail!("cancelled"),
        Err(e) => Err(anyhow!("extracting the 7z archive failed: {e}")),
        Ok(()) => {
            progress(total, total);
            Ok(())
        }
    }
}

/// Counts bytes as the 7z library reads them, for progress.
struct CountingReader<'a> {
    inner: &'a mut dyn Read,
    done: &'a mut u64,
    total: u64,
    cancel: &'a AtomicBool,
    progress: &'a mut (dyn FnMut(u64, u64) + Send),
}

impl Read for CountingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = self.inner.read(buf)?;
        *self.done += n as u64;
        if n > 0 && (*self.done % (4 << 20) < n as u64) {
            (self.progress)(*self.done, self.total);
        }
        Ok(n)
    }
}

fn extract_rar(archive: &Path, dest: &Path, cancel: &AtomicBool, progress: Progress<'_>) -> Result<()> {
    let total: u64 = unrar::Archive::new(archive)
        .open_for_listing()
        .map_err(|e| anyhow!("not a valid rar archive: {e}"))?
        .filter_map(Result::ok)
        .map(|h| h.unpacked_size)
        .sum();
    let mut done = 0u64;
    let mut open =
        unrar::Archive::new(archive).open_for_processing().map_err(|e| anyhow!("not a valid rar archive: {e}"))?;
    while let Some(header) = open.read_header().map_err(|e| anyhow!("reading the rar archive failed: {e}"))? {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let entry = header.entry();
        let name = entry.filename.to_string_lossy().into_owned();
        if safe_relative(&name).is_none() {
            bail!("the archive contains an unsafe path: {name}");
        }
        let size = entry.unpacked_size;
        open = if entry.is_file() {
            header.extract_with_base(dest).map_err(|e| anyhow!("extracting {name} failed: {e}"))?
        } else {
            header.skip().map_err(|e| anyhow!("reading the rar archive failed: {e}"))?
        };
        done += size;
        progress(done, total);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_progress() -> impl FnMut(u64, u64) + Send {
        |_, _| {}
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    #[test]
    fn safe_paths() {
        assert!(safe_relative("Game/bin/game.exe").is_some());
        assert!(safe_relative("Game\\bin\\game.exe").is_some());
        assert!(safe_relative("../evil.exe").is_none());
        assert!(safe_relative("Game/../../evil.exe").is_none());
        assert!(safe_relative("/etc/passwd").is_none());
        assert!(safe_relative("").is_none());
    }

    #[test]
    fn extracts_zip_with_progress() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("game.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            w.add_directory("Game/", opts).unwrap();
            w.start_file("Game/game.exe", opts).unwrap();
            w.write_all(&vec![7u8; 300_000]).unwrap();
            w.start_file("Game/data/level1.pak", opts).unwrap();
            w.write_all(b"level").unwrap();
            w.finish().unwrap();
        }
        let out = dir.path().join("out");
        let mut last = (0, 0);
        let mut progress = |d, t| last = (d, t);
        extract(&archive, ArchiveFormat::Zip, &out, &Arc::new(AtomicBool::new(false)), &mut progress).unwrap();
        assert_eq!(std::fs::read(out.join("Game/game.exe")).unwrap().len(), 300_000);
        assert_eq!(std::fs::read(out.join("Game/data/level1.pak")).unwrap(), b"level");
        assert_eq!(last, (300_005, 300_005));
    }

    #[test]
    fn refuses_zip_slip() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("evil.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            w.start_file("../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"x").unwrap();
            w.finish().unwrap();
        }
        let out = dir.path().join("out");
        let err = extract(&archive, ArchiveFormat::Zip, &out, &Arc::new(AtomicBool::new(false)), &mut no_progress());
        assert!(err.unwrap_err().to_string().contains("unsafe path"));
        assert!(!dir.path().join("evil.txt").exists());
    }

    #[test]
    fn cancel_stops_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("game.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            w.start_file("a.bin", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"abc").unwrap();
            w.finish().unwrap();
        }
        let cancel = Arc::new(AtomicBool::new(true));
        let err = extract(&archive, ArchiveFormat::Zip, &dir.path().join("o"), &cancel, &mut no_progress());
        assert_eq!(err.unwrap_err().to_string(), "cancelled");
    }

    #[test]
    fn extracts_7z() {
        let dir = tempfile::tempdir().unwrap();
        extract(
            &fixture("sample.7z"),
            ArchiveFormat::SevenZip,
            dir.path(),
            &Arc::new(AtomicBool::new(false)),
            &mut no_progress(),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("Sample Game/readme.txt")).unwrap(), "hello from 7z\n");
        assert!(dir.path().join("Sample Game/bin/game.exe").is_file());
    }

    #[test]
    fn cancel_stops_7z_and_counting_reader() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        let err = extract(&fixture("sample.7z"), ArchiveFormat::SevenZip, dir.path(), &cancel, &mut no_progress());
        assert_eq!(err.unwrap_err().to_string(), "cancelled");

        let mut cursor = std::io::Cursor::new(b"data".as_slice());
        let mut done = 0u64;
        let mut progress = no_progress();
        let mut reader =
            CountingReader { inner: &mut cursor, done: &mut done, total: 4, cancel: &cancel, progress: &mut progress };
        let mut buf = [0u8; 4];
        let err = reader.read(&mut buf).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    }

    #[test]
    fn extracts_rar() {
        let dir = tempfile::tempdir().unwrap();
        extract(
            &fixture("sample.rar"),
            ArchiveFormat::Rar,
            dir.path(),
            &Arc::new(AtomicBool::new(false)),
            &mut no_progress(),
        )
        .unwrap();
        let files: Vec<_> = walk(dir.path());
        assert!(!files.is_empty(), "nothing extracted");
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            if e.file_type().unwrap().is_dir() {
                out.extend(walk(&e.path()));
            } else {
                out.push(e.path());
            }
        }
        out
    }
}
