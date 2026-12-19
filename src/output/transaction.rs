use super::{absolute, parent, publish_new};
use crate::{limits, model::Result};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

pub fn path_key(path: &Path) -> Result<PathBuf> {
    Ok(canonical_key(absolute(path)?))
}

/// Normalize an already resolved input without another filesystem lookup.
pub fn canonical_key(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    let path = PathBuf::from(path.to_string_lossy().to_lowercase());
    path
}

struct Temp(PathBuf);

impl Temp {
    fn disarm(&mut self) {
        self.0.clear();
    }

    fn name(target: &Path) -> PathBuf {
        parent(target).join(format!(
            ".rdocs2md-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn create(target: &Path) -> io::Result<(Self, fs::File)> {
        loop {
            let path = Self::name(target);
            if path == target {
                continue;
            }
            match OpenOptions::new().create_new(true).write(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn backup(target: &Path) -> io::Result<Self> {
        let path = Self::name(target);
        if fs::hard_link(target, &path).is_ok() {
            return Ok(Self(path));
        }
        // Volumes without hard links still support replacement.
        let (backup, mut file) = Self::create(target)?;
        io::copy(&mut fs::File::open(target)?, &mut file)?;
        file.flush()?;
        Ok(backup)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

struct Pending {
    target: PathBuf,
    temp: Temp,
    exclusive: bool,
    backup: Option<Temp>,
}

/// Stage a document beside its destinations. Dropping before commit discards
/// staged bytes. Publication is atomic per file, with best-effort rollback.
#[derive(Default)]
pub struct Transaction {
    paths: HashSet<PathBuf>,
    files: Vec<Pending>,
}

impl Transaction {
    pub(super) fn reserve(&mut self, path: &Path) -> Result<()> {
        if !self.paths.insert(path_key(path)?) {
            return Err(format!("output path collision: {}", path.display()).into());
        }
        Ok(())
    }

    pub fn stage(&mut self, target: &Path, bytes: &[u8], exclusive: bool) -> Result<()> {
        limits::check_request()?;
        self.reserve(target)?;
        let (temp, mut file) = Temp::create(target)?;
        file.write_all(bytes)?;
        file.flush()?;
        self.files.push(Pending {
            target: target.to_owned(),
            temp,
            exclusive,
            backup: None,
        });
        Ok(())
    }

    pub fn commit(mut self) -> Result<()> {
        let count = self.files.len();
        for (index, item) in self.files.iter_mut().enumerate() {
            limits::check_request()?;
            match fs::symlink_metadata(&item.target) {
                Ok(meta) => {
                    if item.exclusive || !meta.is_file() || meta.permissions().readonly() {
                        return Err(
                            format!("cannot replace output: {}", item.target.display()).into()
                        );
                    }
                    // No later publication can fail after the final rename.
                    if index + 1 < count {
                        item.backup = Some(Temp::backup(&item.target)?);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => item.exclusive = true,
                Err(e) => return Err(e.into()),
            }
        }
        for (index, item) in self.files.iter_mut().enumerate() {
            let result = limits::check_request().and_then(|()| {
                if item.exclusive {
                    publish_new(&item.temp.0, &item.target)?;
                } else {
                    fs::rename(&item.temp.0, &item.target)?;
                }
                if cfg!(windows) || !item.exclusive {
                    item.temp.disarm();
                }
                Ok(())
            });
            if let Err(e) = result {
                let mut message = format!("{}: {e}", item.target.display());
                for previous in self.files[..index].iter_mut().rev() {
                    if let Some(mut backup) = previous.backup.take() {
                        if let Err(err) = fs::rename(&backup.0, &previous.target) {
                            message.push_str(&format!(
                                "; restore {} from {}: {err}",
                                previous.target.display(),
                                backup.0.display()
                            ));
                        }
                        backup.disarm();
                    } else if let Err(err) = fs::remove_file(&previous.target) {
                        message.push_str(&format!("; remove {}: {err}", previous.target.display()));
                    }
                }
                return Err(message.into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_failure_restores_replaced_files_and_removes_only_new_outputs() {
        let dir = Temp::name(&std::env::temp_dir().join("rollback"));
        fs::create_dir(&dir).unwrap();
        let existing = dir.join("existing.json");
        let fresh = dir.join("new.csv");
        let last = dir.join("last.csv");
        fs::write(&existing, b"old").unwrap();
        let mut tx = Transaction::default();
        tx.stage(&existing, b"updated", false).unwrap();
        tx.stage(&fresh, b"first", true).unwrap();
        tx.stage(&last, b"second", true).unwrap();
        // Force a failure after preflight, during the final publish.
        fs::remove_file(&tx.files[2].temp.0).unwrap();
        assert!(tx.commit().unwrap_err().to_string().contains("last.csv"));
        assert_eq!(fs::read(&existing).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_file(existing).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
