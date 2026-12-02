use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

pub(super) struct Store {
    pub(super) directory: PathBuf,
    #[cfg(unix)]
    pub(super) uid: u32,
}
impl Store {
    fn check_path(&self, path: &Path) -> Result<()> {
        let mut part = PathBuf::new();
        for component in path.components() {
            part.push(component);
            // A Windows prefix (for example \\?\C:) is not an independently
            // addressable path. Check metadata after the following root component.
            if matches!(component, std::path::Component::Prefix(_)) {
                continue;
            }
            match fs::symlink_metadata(&part) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    bail!("Refusing symlink in system-proxy state path")
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
    fn check_private(&self, path: &Path, directory: bool) -> Result<()> {
        self.check_path(path)?;
        let metadata = fs::symlink_metadata(path)?;
        if directory != metadata.is_dir() || (!directory && !metadata.is_file()) {
            bail!("Unexpected system-proxy state file type");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != self.uid
                || metadata.mode() & 0o077 != 0
                || (!directory && metadata.nlink() != 1)
            {
                bail!("System-proxy state must be privately owned by the current user");
            }
        }
        Ok(())
    }
    pub(super) fn lock(&self) -> Result<File> {
        self.check_path(&self.directory)?;
        if !self.directory.try_exists()? {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&self.directory)?;
            }
            #[cfg(not(unix))]
            fs::create_dir_all(&self.directory)?;
        }
        self.check_private(&self.directory, true)?;
        let path = self.directory.join("lock");
        self.check_path(&path)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
        }
        let file = options.open(&path)?;
        self.check_private(&path, false)?;
        fs2::FileExt::try_lock_exclusive(&file)
            .context("Another system-proxy operation is in progress for this user")?;
        Ok(file)
    }
    pub(super) fn load(&self) -> Result<Option<Value>> {
        self.check_path(&self.directory)?;
        if !self.directory.try_exists()? {
            return Ok(None);
        }
        self.check_private(&self.directory, true)?;
        let path = self.directory.join("snapshot.json");
        self.check_path(&path)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        self.check_private(&path, false)?;
        Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
    }
    pub(super) fn save(&self, value: &Value) -> Result<()> {
        self.check_private(&self.directory, true)?;
        let path = self.directory.join("snapshot.json");
        self.check_path(&path)?;
        if path.try_exists()? {
            self.check_private(&path, false)?;
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        file.write_all(&serde_json::to_vec(value)?)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
    pub(super) fn remove(&self) -> Result<()> {
        let path = self.directory.join("snapshot.json");
        self.check_private(&path, false)?;
        fs::remove_file(path)?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn canonical_windows_path_accepts_verbatim_prefix() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let canonical = fs::canonicalize(directory.path())?;
        assert!(matches!(
            canonical.components().next(),
            Some(std::path::Component::Prefix(_))
        ));
        let store = Store {
            directory: canonical.join("system-proxy"),
        };
        let lock = store.lock()?;
        store.save(&serde_json::json!({"test":true}))?;
        assert_eq!(store.load()?, Some(serde_json::json!({"test":true})));
        drop(lock);
        Ok(())
    }
}
