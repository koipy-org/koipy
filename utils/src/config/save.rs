//! Persists configuration files and their backups.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;

use crate::{Error, Result};

pub(super) fn write_config(path: &Path, content: &[u8]) -> Result<()> {
    // Serialize the backup and replacement across bot and Web API saves.
    static SAVE: Mutex<()> = Mutex::new(());
    let _guard = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let original = match fs::read(path) {
        Ok(bytes) => {
            let mut backup = path.as_os_str().to_owned();
            backup.push(".backup");
            replace(Path::new(&backup), &bytes, None)?;
            Some(bytes)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(Error::io(path, e)),
    };
    replace(path, content, original.as_deref())
}

fn replace(path: &Path, content: &[u8], original: Option<&[u8]>) -> Result<()> {
    let tmp = path.with_file_name(format!(".koipy.tmp-{:016x}", rand::random::<u64>()));
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp).map_err(|e| Error::io(&tmp, e))?;
    let staged = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    let result = staged
        .map_err(|e| Error::io(&tmp, e))
        .and_then(|()| install(&tmp, path, content, original).map_err(|e| Error::io(path, e)));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn install(tmp: &Path, path: &Path, _content: &[u8], _original: Option<&[u8]>) -> io::Result<()> {
    let result = fs::rename(tmp, path);
    #[cfg(target_os = "linux")]
    if let Err(ref error) = result
        && error.kind() == io::ErrorKind::ResourceBusy
        && let Some(previous) = _original
        && path.symlink_metadata()?.is_file()
    {
        let mut file = File::options().read(true).write(true).open(path)?;
        if is_file_mount(path, &file) {
            fs::remove_file(tmp)?;
            return update_mount(&mut file, _content, previous);
        }
    }
    result
}

#[cfg(target_os = "linux")]
fn is_file_mount(path: &Path, file: &File) -> bool {
    use std::os::fd::AsRawFd;

    fn mount_id(file: &File) -> Option<u64> {
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd())).ok()?;
        info.lines()
            .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent_id = File::open(parent).ok().and_then(|dir| mount_id(&dir));
    matches!((mount_id(file), parent_id), (Some(a), Some(b)) if a != b)
}

#[cfg(any(target_os = "linux", test))]
fn update_mount(file: &mut File, content: &[u8], previous: &[u8]) -> io::Result<()> {
    use std::io::Seek;

    // Keep the mounted inode and truncate only after the new bytes are written.
    overwrite_with_rollback(content, previous, |data| {
        file.rewind()?;
        file.write_all(data)?;
        file.set_len(data.len() as u64)?;
        file.sync_all()
    })
}

#[cfg(any(target_os = "linux", test))]
fn overwrite_with_rollback(
    content: &[u8],
    previous: &[u8],
    mut overwrite: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    if let Err(err) = overwrite(content) {
        if let Err(rollback) = overwrite(previous) {
            tracing::error!(%rollback, "Config restore failed; recover from the backup");
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_failure_preserves_config_and_cleans_staging_file() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("koipy-backup-{}", rand::random::<u64>()));
        fs::create_dir(&root)?;
        let path = root.join("config.yaml");
        let backup = root.join("config.yaml.backup");
        fs::write(&path, "original")?;
        fs::create_dir(&backup)?;
        assert!(write_config(&path, b"new").is_err());
        assert_eq!(fs::read_to_string(&path)?, "original");
        fs::remove_dir(backup)?;
        fs::remove_file(path)?;
        fs::remove_dir(root)
    }

    #[test]
    fn interrupted_mount_write_restores_previous_bytes() {
        let mut data = b"old".to_vec();
        let result = overwrite_with_rollback(b"new", b"old", |bytes| {
            if bytes == b"new" {
                data[0] = bytes[0];
                return Err(io::Error::other("interrupted write"));
            }
            data.copy_from_slice(bytes);
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(data, b"old");
    }

    #[test]
    fn mounted_update_preserves_inode_and_removes_old_tail() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!("koipy-mount-{}", rand::random::<u64>()));
        let original = b"original: long value\n";
        fs::write(&path, original)?;
        let mut reader = File::open(&path)?;
        let mut writer = File::options().write(true).open(&path)?;
        update_mount(&mut writer, b"{}\n", original)?;
        assert_eq!(io::read_to_string(&mut reader)?, "{}\n");
        #[cfg(target_os = "linux")]
        assert!(!is_file_mount(&path, &reader));
        fs::remove_file(path)
    }
}
