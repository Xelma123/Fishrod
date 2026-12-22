//! Writing files so that an interruption never leaves a broken one.

use std::fs::{self, File};
use std::io::{self, BufWriter, IntoInnerError};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// How often, and how long apart, moving a file into place is tried.
const ATTEMPTS: u32 = 20;
const PAUSE: Duration = Duration::from_millis(100);

/// `path` with `suffix` added to its name.
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Writes a file under a temporary name and moves it to `path` once it is
/// complete, in place of any older file.
pub fn write_whole(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    let temporary = with_suffix(path, ".tmp");
    let mut out = BufWriter::new(File::create(&temporary)?);
    write(&mut out)?;
    let file = out.into_inner().map_err(IntoInnerError::into_error)?;
    file.sync_all()?;
    drop(file);
    // On Windows a program that is just reading the old file, such as a virus
    // scanner, keeps it from being replaced for a moment.
    for _ in 1..ATTEMPTS {
        if fs::rename(&temporary, path).is_ok() {
            return Ok(());
        }
        thread::sleep(PAUSE);
    }
    fs::rename(&temporary, path)
}

/// A new, empty folder for a test, unlike that of any other test.
#[cfg(test)]
pub fn test_folder(name: &str) -> PathBuf {
    let folder =
        std::env::temp_dir().join(format!("fishrod-trainer-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_failed_write_leaves_the_old_file() {
        let folder = test_folder("files");
        let path = folder.join("file.bin");
        write_whole(&path, |out| out.write_all(b"old")).unwrap();
        let failed = write_whole(&path, |out| {
            out.write_all(b"half of the ne")?;
            Err(io::Error::other("interrupted"))
        });
        assert!(failed.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        write_whole(&path, |out| out.write_all(b"new")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!with_suffix(&path, ".tmp").exists());
        fs::remove_dir_all(&folder).unwrap();
    }
}
