use crate::{config, state::lock};
use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileStamp {
    Missing,
    Present {
        dev: u64,
        ino: u64,
        len: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    },
}

impl From<Metadata> for FileStamp {
    fn from(m: Metadata) -> Self {
        Self::Present {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}

fn regular(metadata: Metadata) -> io::Result<Metadata> {
    if metadata.is_file() {
        Ok(metadata)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ))
    }
}

pub(crate) fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    // The path could become a FIFO between stat and open.
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let metadata = regular(file.metadata()?)?;
    Ok((file, metadata))
}

pub(crate) async fn read_regular(path: PathBuf, limit: usize) -> io::Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        let (file, metadata) = open_regular(&path)?;
        let too_large = || io::Error::new(io::ErrorKind::FileTooLarge, "file exceeds size limit");
        if metadata.len() > limit as u64 {
            return Err(too_large());
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(too_large());
        }
        Ok(bytes)
    })
    .await?
}

impl FileStamp {
    fn at(path: &Path) -> io::Result<Self> {
        match fs::metadata(path) {
            Ok(m) => Ok(regular(m)?.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::Missing),
            Err(e) => Err(e),
        }
    }
}

struct Entry<T> {
    path: PathBuf,
    stamp: FileStamp,
    value: Arc<T>,
}

struct Slot<T> {
    revision: u64,
    entry: Option<Entry<T>>,
}

impl<T> Slot<T> {
    fn lookup(&self, path: &Path, stamp: FileStamp) -> Option<Arc<T>> {
        self.entry
            .as_ref()
            .filter(|e| e.path == path && e.stamp == stamp)
            .map(|e| e.value.clone())
    }

    fn replace(&mut self, entry: Option<Entry<T>>) {
        self.entry = entry;
        self.revision = self.revision.wrapping_add(1);
    }
}

pub struct FileCache<T>(Mutex<Slot<T>>);

impl<T: Default> FileCache<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(Slot {
            revision: 0,
            entry: None,
        }))
    }

    pub fn get(&self, path: &Path, parse: impl Fn(File) -> Result<T>) -> Result<Arc<T>> {
        loop {
            let stamp = FileStamp::at(path)?;
            if let Some(hit) = lock(&self.0).lookup(path, stamp) {
                return Ok(hit);
            }
            let (stamp, value) = if stamp == FileStamp::Missing {
                (stamp, T::default())
            } else {
                let (file, metadata) = match open_regular(path) {
                    Ok(opened) => opened,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                let stamp = metadata.into();
                match parse(file) {
                    Ok(value) => (stamp, value),
                    Err(_) if FileStamp::at(path)? != stamp => continue,
                    Err(error) => return Err(error),
                }
            };
            if let Some(value) = self.publish_if_current(path, stamp, Arc::new(value))? {
                return Ok(value);
            }
        }
    }

    fn publish_if_current(
        &self,
        path: &Path,
        stamp: FileStamp,
        value: Arc<T>,
    ) -> io::Result<Option<Arc<T>>> {
        loop {
            let revision = lock(&self.0).revision;
            if FileStamp::at(path)? != stamp {
                return Ok(None);
            }
            // A concurrent publication between stat and locking requires a fresh stat.
            let mut slot = lock(&self.0);
            if slot.revision != revision {
                continue;
            }
            if let Some(hit) = slot.lookup(path, stamp) {
                return Ok(Some(hit));
            }
            slot.replace(Some(Entry {
                path: path.to_owned(),
                stamp,
                value: value.clone(),
            }));
            return Ok(Some(value));
        }
    }

    pub fn invalidate(&self) {
        lock(&self.0).replace(None);
    }
}

pub struct Catalog<T> {
    path: PathBuf,
    cache: FileCache<Vec<T>>,
}

impl<T: DeserializeOwned + Serialize> Catalog<T> {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            cache: FileCache::new(),
        }
    }

    pub fn get(&self) -> Result<Arc<Vec<T>>> {
        self.cache
            .get(&self.path, |mut file| {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                Ok(serde_json::from_slice(&bytes)?)
            })
            .with_context(|| format!("无法读取 {}", self.path.display()))
    }

    pub fn save(&self, items: Arc<Vec<T>>) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(items.as_ref())?;
        let temp = config::write_temp(&self.path, &bytes)?;
        let written = temp.as_file().metadata()?;
        let file = temp.persist(&self.path)?;
        // An external in-place edit at commit, or a failed stat, invalidates the
        // snapshot. The successful rename still committed the media files.
        if let Some(metadata) = file.metadata().ok().filter(|m| {
            m.len() == written.len()
                && (m.mtime(), m.mtime_nsec()) == (written.mtime(), written.mtime_nsec())
        }) {
            let _ = self
                .cache
                .publish_if_current(&self.path, metadata.into(), items);
        } else {
            self.cache.invalidate();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Inner;
    use serde_json::json;
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    fn a_slow_read_cannot_block_or_overwrite_a_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("index");
        fs::write(&path, "old")?;
        let cache = FileCache::<String>::new();
        let (cache, path) = (&cache, path.as_path());
        thread::scope(|scope| -> Result<()> {
            let (ready, started) = mpsc::channel();
            let (resume, paused) = mpsc::channel();
            let old = scope.spawn(move || {
                cache.get(path, |file| {
                    ready.send(())?;
                    paused.recv_timeout(Duration::from_secs(5))?;
                    Ok(io::read_to_string(file)?)
                })
            });
            started.recv_timeout(Duration::from_secs(2))?;
            config::atomic(path, b"restored")?;
            let (send, result) = mpsc::channel();
            scope.spawn(move || {
                let _ = send.send(cache.get(path, |file| Ok(io::read_to_string(file)?)));
            });
            let restored = result.recv_timeout(Duration::from_secs(1));
            resume.send(())?;
            let restored = restored??;
            assert_eq!(&*restored, "restored");
            assert!(Arc::ptr_eq(&old.join().unwrap()?, &restored));
            assert!(Arc::ptr_eq(
                &cache.get(path, |_| panic!("unnecessary reread"))?,
                &restored
            ));
            Ok(())
        })
    }

    #[test]
    fn device_and_directory_entries_fail_before_parsing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = FileCache::<String>::new();
        for path in [dir.path(), Path::new("/dev/null")] {
            assert!(
                cache
                    .get(path, |_| panic!("expected a regular file"))
                    .is_err()
            );
            assert!(open_regular(path).is_err());
        }
        Ok(())
    }

    #[test]
    fn hits_skip_reading_and_parsing_even_for_a_missing_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("index");
        let cache = FileCache::<String>::new();
        let unexpected = |_: File| -> Result<String> { panic!("unexpected file read") };
        let missing = cache.get(&path, unexpected)?;
        assert!(Arc::ptr_eq(&missing, &cache.get(&path, unexpected)?));
        fs::write(&path, "first")?;
        let read = cache.get(&path, |file| Ok(io::read_to_string(file)?))?;
        assert_eq!(&*read, "first");
        assert!(Arc::ptr_eq(&read, &cache.get(&path, unexpected)?));
        // Different path with the very same inode and timestamps.
        let other = dir.path().join("other");
        fs::hard_link(&path, &other)?;
        let here = cache.get(&path, |file| Ok(io::read_to_string(file)?))?;
        let there = cache.get(&other, |file| Ok(io::read_to_string(file)?))?;
        assert!(!Arc::ptr_eq(&here, &there));
        Ok(())
    }

    #[test]
    fn all_three_catalogs_follow_external_edits_and_publish_only_committed_snapshots() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let app = Inner::new(dir.path().into())?;
        check_catalog(&app.tracks)?;
        check_catalog(&app.bgm)?;
        check_catalog(&app.dances)
    }

    fn check_catalog<T: DeserializeOwned + Serialize>(catalog: &Catalog<T>) -> Result<()> {
        let path = &catalog.path;
        assert!(catalog.get()?.is_empty());
        let id = uuid::Uuid::new_v4();
        let record =
            |title| json!([{"id":id,"title":title,"duration_ms":1200,"ext":"mp4","duration":1.2}]);
        config::write_json(path, &record("A"))?;
        let first = catalog.get()?;
        assert!(Arc::ptr_eq(&first, &catalog.get()?));
        // Atomic replacement of the same size, then an in-place edit.
        config::write_json(path, &record("B"))?;
        assert_eq!(json!(catalog.get()?)[0]["title"], "B");
        std::fs::write(path, serde_json::to_vec_pretty(&record("C"))?)?;
        let third = catalog.get()?;
        assert_eq!(json!(third)[0]["title"], "C");
        fs::write(path, "[")?;
        assert!(catalog.get().is_err());
        assert!(catalog.get().is_err());
        assert!(Arc::ptr_eq(
            &lock(&catalog.cache.0).entry.as_ref().unwrap().value,
            &third
        ));
        assert_eq!(json!(first)[0]["title"], "A");
        fs::remove_file(path)?;
        assert!(catalog.get()?.is_empty());
        catalog.save(first.clone())?;
        assert!(Arc::ptr_eq(&first, &catalog.get()?));
        assert_eq!(
            config::read_json::<serde_json::Value>(path)?[0]["title"],
            "A"
        );
        Ok(())
    }
}
