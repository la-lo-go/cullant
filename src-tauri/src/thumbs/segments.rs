//! The cache of generated JPEGs. Many small files are slow to create on an
//! external disk, so the JPEGs go into append-only segment files.
//!
//! `pack/index.log` maps a key to a range of a segment. Each record holds the
//! hash of its key and of its data. Thus a damaged or stale index gives a miss
//! and never the picture of another photo.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use xxhash_rust::xxh3::xxh3_64;

use super::{cache_listing, cached_artifact_path, cached_jpeg_dimensions, read_cached_jpeg};

const SEGMENT_LIMIT: u64 = 64 << 20;
const HEADER: u64 = 16;
const COMPACT_PER_PRUNE: usize = 4;

/// `t` holds grid thumbnails and `p` holds all other kinds, so that a change of
/// the preview size leaves whole segments dead.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Segment {
    prefix: char,
    number: u32,
}

impl Segment {
    fn name(self) -> String {
        format!("{}-{}.dat", self.prefix, self.number)
    }

    fn parse(name: &str) -> Option<Segment> {
        let (prefix, number) = name.strip_suffix(".dat")?.split_once('-')?;
        let prefix = match prefix {
            "t" => 't',
            "p" => 'p',
            _ => return None,
        };
        Some(Segment {
            prefix,
            number: number.parse().ok()?,
        })
    }
}

#[derive(Clone, Copy)]
struct Entry {
    segment: Segment,
    offset: u64,
    len: u64,
    /// Written by this store. Its database row can still be on its way, so
    /// prune keeps it.
    fresh: bool,
}

impl Entry {
    fn line(&self, key: &str) -> String {
        let Entry {
            segment,
            offset,
            len,
            ..
        } = self;
        format!("+ {} {offset} {len} {key}\n", segment.name())
    }
}

fn parse_line(line: &str) -> Option<(&str, Option<Entry>)> {
    let fields: Vec<_> = line.split(' ').collect();
    let parsed = match fields[..] {
        ["-", key] => (key, None),
        ["+", segment, offset, len, key] => (
            key,
            Some(Entry {
                segment: Segment::parse(segment)?,
                offset: offset.parse().ok().filter(|&offset| offset >= HEADER)?,
                len: len.parse().ok()?,
                fresh: false,
            }),
        ),
        _ => return None,
    };
    // A torn line has a key without its end.
    parsed.0.ends_with(".jpg").then_some(parsed)
}

struct Writer {
    segment: Segment,
    file: File,
    len: u64,
}

struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Windows can release the lock of a closed file late.
        let _ = self.0.unlock();
    }
}

#[derive(Default)]
struct State {
    loaded: bool,
    index: HashMap<String, Entry>,
    lines: usize,
    readers: HashMap<Segment, Arc<File>>,
    writers: Vec<Writer>,
    log: Option<File>,
    /// Last, so that it is released after the other handles are closed.
    lock: Option<Lock>,
}

impl State {
    fn log_line(&mut self, line: &str) -> io::Result<()> {
        let log = self.log.as_mut().ok_or(io::ErrorKind::NotFound)?;
        log.write_all(line.as_bytes())?;
        self.lines += 1;
        Ok(())
    }

    fn forget(&mut self, key: &str) -> io::Result<()> {
        self.index.remove(key);
        self.log_line(&format!("- {key}\n"))
    }
}

pub struct CacheStore {
    /// The data directory of the project, which holds `.cullant`.
    root: PathBuf,
    state: Mutex<State>,
}

impl CacheStore {
    /// Opens nothing and creates nothing. A store that only reads takes no lock.
    pub fn new(root: &Path) -> CacheStore {
        CacheStore {
            root: root.to_path_buf(),
            state: Mutex::default(),
        }
    }

    fn pack(&self) -> PathBuf {
        self.root.join(".cullant/thumbs/pack")
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Close every file and release the lock.
    pub fn close(&self) {
        *self.state() = State::default();
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.packed(key)
            .or_else(|| read_cached_jpeg(&cached_artifact_path(&self.root, key)?))
    }

    /// True when the key has a cached JPEG. A packed key costs no file access.
    pub fn ready(&self, key: &str) -> bool {
        self.loaded().index.contains_key(key)
            || cached_artifact_path(&self.root, key)
                .is_some_and(|path| cached_jpeg_dimensions(&path).is_some())
    }

    /// Every cached key, packed or loose.
    pub fn listing(&self) -> HashSet<String> {
        let mut listing = cache_listing(&self.root);
        let mut state = self.state();
        // Another store holds the lock and can have added keys.
        if state.lock.is_none() {
            state.loaded = false;
        }
        self.load(&mut state);
        listing.extend(state.index.keys().cloned());
        listing
    }

    pub fn put(&self, key: &str, jpeg: &[u8]) -> io::Result<()> {
        {
            let mut state = self.state();
            if self.take_lock(&mut state) {
                let written = self.append(&mut state, key, jpeg);
                if written.is_err() {
                    // The next put reads the true lengths again.
                    *state = State::default();
                }
                return written;
            }
        }
        self.put_loose(key, jpeg)
    }

    /// True when something was removed.
    pub fn remove(&self, key: &str) -> bool {
        let packed = {
            let mut state = self.loaded();
            state.index.contains_key(key) && self.take_lock(&mut state) && state.forget(key).is_ok()
        };
        let loose = cached_artifact_path(&self.root, key)
            .is_some_and(|path| std::fs::remove_file(path).is_ok());
        packed || loose
    }

    /// Reset the store when somebody deleted its files.
    pub fn validate(&self) {
        let mut state = self.state();
        let segments: HashSet<Segment> = state.index.values().map(|e| e.segment).collect();
        let gone = !self.pack().join("index.log").exists()
            || segments
                .iter()
                .any(|segment| !self.pack().join(segment.name()).exists());
        if gone {
            *state = State::default();
        }
    }

    fn loaded(&self) -> MutexGuard<'_, State> {
        let mut state = self.state();
        self.load(&mut state);
        state
    }

    /// Returns the keys that point outside their segment.
    fn load(&self, state: &mut State) -> Vec<String> {
        if state.loaded {
            return Vec::new();
        }
        state.loaded = true;
        state.index.clear();
        state.lines = 0;
        let log = std::fs::read(self.pack().join("index.log")).unwrap_or_default();
        for line in log.split_inclusive(|&byte| byte == b'\n') {
            state.lines += 1;
            let line = line
                .strip_suffix(b"\n")
                .and_then(|l| std::str::from_utf8(l).ok());
            match line.and_then(parse_line) {
                Some((key, Some(entry))) => state.index.insert(key.to_string(), entry),
                Some((key, None)) => state.index.remove(key),
                None => None,
            };
        }
        let mut lengths = HashMap::new();
        let mut dropped = Vec::new();
        state.index.retain(|key, entry| {
            let length = *lengths.entry(entry.segment).or_insert_with(|| {
                std::fs::metadata(self.pack().join(entry.segment.name())).map_or(0, |m| m.len())
            });
            let inside = entry.offset.saturating_add(entry.len) <= length;
            if !inside {
                dropped.push(key.clone());
            }
            inside
        });
        dropped
    }

    /// True when this store is the one writer of the folder.
    fn take_lock(&self, state: &mut State) -> bool {
        if state.lock.is_some() {
            return true;
        }
        match self.try_take_lock(state) {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!("no lock on the cache pack: {error}");
                // A failure before the lock keeps the index that was read.
                if state.lock.is_some() {
                    *state = State::default();
                }
                false
            }
        }
    }

    fn try_take_lock(&self, state: &mut State) -> io::Result<()> {
        std::fs::create_dir_all(self.pack())?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.pack().join("lock"))?;
        file.try_lock()?;
        *state = State::default();
        state.lock = Some(Lock(file));
        let dropped = self.load(state);
        let path = self.pack().join("index.log");
        let torn = std::fs::read(&path).is_ok_and(|log| log.last().is_some_and(|&b| b != b'\n'));
        let mut log = OpenOptions::new().append(true).create(true).open(path)?;
        if torn {
            log.write_all(b"\n")?;
        }
        state.log = Some(log);
        // A later append can make the range of a dropped key look valid again.
        for key in dropped {
            state.forget(&key)?;
        }
        Ok(())
    }

    fn segments(&self) -> io::Result<Vec<Segment>> {
        let mut segments = Vec::new();
        for entry in std::fs::read_dir(self.pack())? {
            segments.extend(entry?.file_name().to_str().and_then(Segment::parse));
        }
        Ok(segments)
    }

    /// The segment that takes the next record. `fresh` forces a new one.
    fn writer<'a>(
        &self,
        state: &'a mut State,
        prefix: char,
        fresh: bool,
    ) -> io::Result<&'a mut Writer> {
        let open = state
            .writers
            .iter()
            .position(|w| w.segment.prefix == prefix);
        let full = open.is_some_and(|i| state.writers[i].len >= SEGMENT_LIMIT);
        if let Some(i) = open.filter(|_| !full && !fresh) {
            return Ok(&mut state.writers[i]);
        }
        let last = self
            .segments()?
            .into_iter()
            .filter(|s| s.prefix == prefix)
            .map(|s| s.number)
            .max();
        let mut number = last.unwrap_or(1);
        let length = |number| {
            let path = self.pack().join(Segment { prefix, number }.name());
            std::fs::metadata(path).map_or(0, |m| m.len())
        };
        if last.is_some() && (fresh || length(number) >= SEGMENT_LIMIT) {
            number += 1;
        }
        let segment = Segment { prefix, number };
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.pack().join(segment.name()))?;
        let len = file.metadata()?.len();
        state.writers.retain(|w| w.segment.prefix != prefix);
        state.writers.push(Writer { segment, file, len });
        Ok(state.writers.last_mut().expect("pushed above"))
    }

    fn append(&self, state: &mut State, key: &str, jpeg: &[u8]) -> io::Result<()> {
        let prefix = if key.ends_with("_t.jpg") { 't' } else { 'p' };
        let writer = self.writer(state, prefix, false)?;
        let mut record = Vec::with_capacity(HEADER as usize + jpeg.len());
        record.extend(xxh3_64(key.as_bytes()).to_le_bytes());
        record.extend(xxh3_64(jpeg).to_le_bytes());
        record.extend(jpeg);
        writer.file.write_all(&record)?;
        let entry = Entry {
            segment: writer.segment,
            offset: writer.len + HEADER,
            len: jpeg.len() as u64,
            fresh: true,
        };
        writer.len += record.len() as u64;
        state.log_line(&entry.line(key))?;
        state.index.insert(key.to_string(), entry);
        Ok(())
    }

    fn packed(&self, key: &str) -> Option<Vec<u8>> {
        let (entry, file) = {
            let mut state = self.loaded();
            let entry = *state.index.get(key)?;
            let file = match state.readers.get(&entry.segment) {
                Some(file) => file.clone(),
                None => {
                    let path = self.pack().join(entry.segment.name());
                    let file = Arc::new(File::open(path).ok()?);
                    state.readers.insert(entry.segment, file.clone());
                    file
                }
            };
            (entry, file)
        };
        let jpeg = read_record(&file, key, &entry);
        if jpeg.is_none() {
            let mut state = self.state();
            if state
                .index
                .get(key)
                .is_some_and(|now| now.segment == entry.segment && now.offset == entry.offset)
            {
                state.index.remove(key);
            }
        }
        jpeg
    }

    fn put_loose(&self, key: &str, jpeg: &[u8]) -> io::Result<()> {
        let path = cached_artifact_path(&self.root, key).ok_or(io::ErrorKind::InvalidInput)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Write via temp file + rename so a crashed worker never leaves a
        // truncated JPEG in the cache.
        static TEMP_ID: AtomicU64 = AtomicU64::new(0);
        let tmp = path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| -> io::Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            file.write_all(jpeg)?;
            drop(file);
            match std::fs::rename(&tmp, &path) {
                Ok(()) => Ok(()),
                Err(_) if cached_jpeg_dimensions(&path).is_some() => std::fs::remove_file(&tmp),
                Err(_) if path.is_file() => {
                    std::fs::remove_file(&path)?;
                    std::fs::rename(&tmp, &path)
                }
                Err(error) => Err(error),
            }
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }

    /// Drop the entries that no row references and give their space back.
    /// Returns the number of dropped entries.
    pub fn prune(&self, referenced: &HashSet<String>) -> io::Result<usize> {
        if !self.pack().is_dir() {
            return Ok(0);
        }
        let mut state = self.state();
        if !self.take_lock(&mut state) {
            return Ok(0);
        }
        let dead: Vec<String> = state
            .index
            .iter()
            .filter(|(key, entry)| !entry.fresh && !referenced.contains(*key))
            .map(|(key, _)| key.clone())
            .collect();
        for key in &dead {
            state.forget(key)?;
        }
        self.reclaim(&mut state)?;
        if state.lines > 2 * state.index.len() {
            self.rewrite_log(&mut state)?;
        }
        Ok(dead.len())
    }

    /// Delete dead segments. Compact some segments that are mostly dead.
    fn reclaim(&self, state: &mut State) -> io::Result<()> {
        let mut live: HashMap<Segment, u64> = HashMap::new();
        for entry in state.index.values() {
            *live.entry(entry.segment).or_default() += HEADER + entry.len;
        }
        let mut sparse = Vec::new();
        for segment in self.segments()? {
            let size = std::fs::metadata(self.pack().join(segment.name()))?.len();
            match live.get(&segment) {
                None => self.delete_segment(state, segment)?,
                Some(&live) if live * 2 < size => sparse.push(segment),
                Some(_) => {}
            }
        }
        sparse.truncate(COMPACT_PER_PRUNE);
        // A new segment takes the moved records, so that none goes into a
        // segment that this loop deletes.
        for prefix in ['t', 'p'] {
            if sparse.iter().any(|segment| segment.prefix == prefix) {
                self.writer(state, prefix, true)?;
            }
        }
        for segment in sparse {
            self.move_entries(state, segment)?;
            self.delete_segment(state, segment)?;
        }
        Ok(())
    }

    fn move_entries(&self, state: &mut State, from: Segment) -> io::Result<()> {
        let file = File::open(self.pack().join(from.name()))?;
        let moved: Vec<(String, Entry)> = state
            .index
            .iter()
            .filter(|(_, entry)| entry.segment == from)
            .map(|(key, entry)| (key.clone(), *entry))
            .collect();
        for (key, entry) in moved {
            match read_record(&file, &key, &entry) {
                Some(jpeg) => self.append(state, &key, &jpeg)?,
                None => state.forget(&key)?,
            }
        }
        Ok(())
    }

    fn delete_segment(&self, state: &mut State, segment: Segment) -> io::Result<()> {
        state.readers.remove(&segment);
        state.writers.retain(|w| w.segment != segment);
        std::fs::remove_file(self.pack().join(segment.name()))
    }

    fn rewrite_log(&self, state: &mut State) -> io::Result<()> {
        let path = self.pack().join("index.log");
        let tmp = self.pack().join("index.tmp");
        let lines: String = state.index.iter().map(|(key, e)| e.line(key)).collect();
        std::fs::write(&tmp, lines)?;
        state.log = None;
        std::fs::rename(&tmp, &path)?;
        state.log = Some(OpenOptions::new().append(true).open(path)?);
        state.lines = state.index.len();
        Ok(())
    }
}

/// The JPEG of an entry, or `None` when the record is not the one of `key`.
fn read_record(file: &File, key: &str, entry: &Entry) -> Option<Vec<u8>> {
    let mut record = vec![0; usize::try_from(HEADER + entry.len).ok()?];
    read_exact_at(file, &mut record, entry.offset - HEADER).ok()?;
    let jpeg = record.split_off(HEADER as usize);
    let key_matches = record[..8] == xxh3_64(key.as_bytes()).to_le_bytes();
    (key_matches && record[8..] == xxh3_64(&jpeg).to_le_bytes()).then_some(jpeg)
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            read => {
                buf = &mut buf[read..];
                offset += read as u64;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn key(n: u32) -> String {
        format!("00/{n}_1_1_r2_t.jpg")
    }

    fn jpeg(shade: u8) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(16, 16, image::Rgb([shade; 3]));
        crate::thumbs::encode_jpeg(&image::DynamicImage::ImageRgb8(image), 90).unwrap()
    }

    fn pack(root: &Path) -> PathBuf {
        root.join(".cullant/thumbs/pack")
    }

    fn files(root: &Path, prefix: &str) -> Vec<PathBuf> {
        let mut files: Vec<_> = std::fs::read_dir(pack(root))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(prefix)
            })
            .collect();
        files.sort();
        files
    }

    fn append(path: &Path, bytes: &[u8]) {
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(bytes).unwrap();
    }

    #[test]
    fn a_new_store_makes_no_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        assert!(store.get(&key(1)).is_none());
        assert!(!store.ready(&key(1)));
        store.prune(&HashSet::new()).unwrap();
        store.validate();
        assert!(!dir.path().join(".cullant").exists());
    }

    #[test]
    fn a_torn_index_line_is_skipped_and_later_puts_survive() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        store.put(&key(1), b"one").unwrap();
        drop(store);
        append(
            &pack(dir.path()).join("index.log"),
            b"+ t-1.dat 16 3 00/9_1_1_r2",
        );
        let store = CacheStore::new(dir.path());
        store.put(&key(2), b"two").unwrap();
        drop(store);
        let store = CacheStore::new(dir.path());
        assert_eq!(store.get(&key(1)).unwrap(), b"one");
        assert_eq!(store.get(&key(2)).unwrap(), b"two");
    }

    #[test]
    fn a_truncated_segment_never_gives_the_data_of_a_later_put() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        store.put(&key(1), b"one").unwrap();
        store.put(&key(2), b"two").unwrap();
        drop(store);
        let segment = files(dir.path(), "t-").remove(0);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(segment)
            .unwrap();
        file.set_len(16 + 3 + 16 + 1).unwrap();
        drop(file);
        let store = CacheStore::new(dir.path());
        store.put(&key(3), b"3333333333333333").unwrap();
        drop(store);
        let store = CacheStore::new(dir.path());
        assert!(!store.ready(&key(2)));
        assert!(store.get(&key(2)).is_none());
        assert_eq!(store.get(&key(1)).unwrap(), b"one");
        assert_eq!(store.get(&key(3)).unwrap(), b"3333333333333333");
    }

    #[test]
    fn a_wrong_or_damaged_record_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        store.put(&key(1), b"one").unwrap();
        store.put(&key(2), b"two").unwrap();
        drop(store);
        // Key 3 points at the record of key 1, as after a reused segment name.
        append(
            &pack(dir.path()).join("index.log"),
            format!("+ t-1.dat 16 3 {}\n+ ../../x 16 3 {}\n", key(3), key(4)).as_bytes(),
        );
        let segment = files(dir.path(), "t-").remove(0);
        let mut bytes = std::fs::read(&segment).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&segment, bytes).unwrap();
        let store = CacheStore::new(dir.path());
        assert!(store.get(&key(2)).is_none(), "damaged data");
        assert!(store.get(&key(3)).is_none(), "record of another key");
        assert!(
            store.get(&key(4)).is_none(),
            "segment name outside the pack"
        );
        assert_eq!(store.get(&key(1)).unwrap(), b"one");
    }

    #[test]
    fn a_removed_key_stays_removed() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        store.put(&key(1), b"one").unwrap();
        assert!(store.remove(&key(1)));
        assert!(store.get(&key(1)).is_none());
        drop(store);
        assert!(CacheStore::new(dir.path()).get(&key(1)).is_none());
    }

    #[test]
    fn a_second_store_writes_loose_files_until_it_gets_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let first = CacheStore::new(dir.path());
        first.put(&key(1), &jpeg(1)).unwrap();
        let second = CacheStore::new(dir.path());
        second.put(&key(2), &jpeg(2)).unwrap();
        assert!(dir.path().join(".cullant/thumbs").join(key(2)).is_file());
        assert_eq!(second.get(&key(1)).unwrap(), jpeg(1));
        assert_eq!(first.get(&key(2)).unwrap(), jpeg(2));
        assert_eq!(second.prune(&HashSet::new()).unwrap(), 0);
        first.put(&key(3), &jpeg(3)).unwrap();
        assert!(second.listing().contains(&key(3)));
        drop(first);
        second.put(&key(4), &jpeg(4)).unwrap();
        assert!(!dir.path().join(".cullant/thumbs").join(key(4)).exists());
        for n in 1..=4 {
            assert_eq!(second.get(&key(n)).unwrap(), jpeg(n as u8));
        }
    }

    #[test]
    fn the_project_data_can_be_deleted_right_after_the_db_closes() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path()).unwrap();
        db.cache().put(&key(1), b"one").unwrap();
        db.cache().get(&key(1)).unwrap();
        drop(db);
        std::fs::remove_dir_all(dir.path().join(".cullant")).unwrap();
        assert!(!dir.path().join(".cullant").exists());
    }

    #[test]
    fn a_folder_deleted_while_open_resets_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        store.put(&key(1), b"one").unwrap();
        store.get(&key(1)).unwrap();
        std::fs::remove_dir_all(dir.path().join(".cullant/thumbs")).unwrap();
        store.validate();
        assert!(store.listing().is_empty());
        store.put(&key(2), b"two").unwrap();
        drop(store);
        assert_eq!(CacheStore::new(dir.path()).get(&key(2)).unwrap(), b"two");
    }

    #[test]
    fn sixteen_threads_write_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        std::thread::scope(|scope| {
            for thread in 0..16u32 {
                let store = &store;
                scope.spawn(move || {
                    for n in 0..20 {
                        let id = thread * 100 + n;
                        let data = id.to_le_bytes().repeat(500);
                        store.put(&key(id), &data).unwrap();
                        assert_eq!(store.get(&key(id)).unwrap(), data);
                    }
                });
            }
        });
        drop(store);
        let store = CacheStore::new(dir.path());
        assert_eq!(store.listing().len(), 320);
        assert_eq!(
            store.get(&key(1519)).unwrap(),
            1519u32.to_le_bytes().repeat(500)
        );
    }

    #[test]
    fn a_loose_file_from_an_old_cache_is_read_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".cullant/thumbs").join(key(1));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, jpeg(9)).unwrap();
        let store = CacheStore::new(dir.path());
        assert!(store.ready(&key(1)));
        assert_eq!(store.get(&key(1)).unwrap(), jpeg(9));
        assert!(store.listing().contains(&key(1)));
        assert!(store.remove(&key(1)));
        assert!(!path.exists());
        assert!(!pack(dir.path()).exists());
    }

    #[test]
    fn prune_drops_compacts_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        for n in 1..=4 {
            store.put(&key(n), &[n as u8; 1000]).unwrap();
        }
        let preview = "00/1_1_1_r2_p1600.jpg";
        store.put(preview, b"preview").unwrap();
        // This session wrote every entry. A row can still be on its way.
        store.prune(&HashSet::new()).unwrap();
        assert_eq!(store.listing().len(), 5);
        drop(store);

        let old = files(dir.path(), "t-").remove(0);
        let store = CacheStore::new(dir.path());
        store.prune(&HashSet::from([key(2)])).unwrap();
        assert!(!old.exists(), "the mostly dead segment is compacted");
        assert!(
            files(dir.path(), "p-").is_empty(),
            "a dead segment is deleted"
        );
        assert_eq!(store.get(&key(2)).unwrap(), [2; 1000]);
        store.put(&key(5), b"five").unwrap();
        drop(store);

        let log = std::fs::read_to_string(pack(dir.path()).join("index.log")).unwrap();
        assert_eq!(log.lines().count(), 2, "the index is rewritten: {log}");
        let store = CacheStore::new(dir.path());
        assert_eq!(store.get(&key(2)).unwrap(), [2; 1000]);
        assert_eq!(store.get(&key(5)).unwrap(), b"five");
        assert!(store.get(&key(1)).is_none());
    }

    #[test]
    fn a_full_segment_starts_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        let data = vec![7; 1 << 20];
        for n in 0..66 {
            store.put(&key(n), &data).unwrap();
        }
        assert_eq!(files(dir.path(), "t-").len(), 2);
        drop(store);
        let store = CacheStore::new(dir.path());
        store.put(&key(100), b"next").unwrap();
        assert_eq!(files(dir.path(), "t-").len(), 2);
        assert_eq!(store.get(&key(0)).unwrap(), data);
        assert_eq!(store.get(&key(65)).unwrap(), data);
    }
}
