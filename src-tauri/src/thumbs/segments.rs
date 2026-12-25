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

/// The segment that takes the next record.
struct Tail {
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

/// What readers need. Its lock is short.
#[derive(Default)]
struct Index {
    loaded: bool,
    entries: HashMap<String, Entry>,
    readers: HashMap<Segment, Arc<File>>,
}

/// What only the one writer of the folder needs.
#[derive(Default)]
struct Writer {
    tails: Vec<Tail>,
    log: Option<File>,
    lines: usize,
    /// Last, so that it is released after the other handles are closed.
    lock: Option<Lock>,
}

impl Writer {
    fn log_line(&mut self, line: &str) -> io::Result<()> {
        let log = self.log.as_mut().ok_or(io::ErrorKind::NotFound)?;
        log.write_all(line.as_bytes())?;
        self.lines += 1;
        Ok(())
    }
}

/// Lock order: `writer`, then `index`. Do not write to the disk and do not read
/// picture data while `index` is locked, so that readers never wait for those.
pub struct CacheStore {
    /// The data directory of the project, which holds `.cullant`.
    root: PathBuf,
    writer: Mutex<Writer>,
    index: Mutex<Index>,
    /// The next record write stops in the middle, as on a full disk.
    #[cfg(test)]
    torn_write: std::sync::atomic::AtomicBool,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A project folder can come from another person. Do not write through a link.
fn plain_file_or_absent(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err(io::Error::other("not a plain file")),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl CacheStore {
    /// Opens nothing and creates nothing. A store that only reads takes no lock.
    pub fn new(root: &Path) -> CacheStore {
        CacheStore {
            root: root.to_path_buf(),
            writer: Mutex::default(),
            index: Mutex::default(),
            #[cfg(test)]
            torn_write: Default::default(),
        }
    }

    fn pack(&self) -> PathBuf {
        self.root.join(".cullant/thumbs/pack")
    }

    /// Close every file and release the lock.
    pub fn close(&self) {
        let mut writer = locked(&self.writer);
        self.reset(&mut writer);
    }

    fn reset(&self, writer: &mut Writer) {
        *writer = Writer::default();
        *locked(&self.index) = Index::default();
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.packed(key)
            .or_else(|| read_cached_jpeg(&cached_artifact_path(&self.root, key)?))
    }

    /// True when the key has a cached JPEG. A packed key costs no file access.
    pub fn ready(&self, key: &str) -> bool {
        self.loaded().entries.contains_key(key)
            || cached_artifact_path(&self.root, key)
                .is_some_and(|path| cached_jpeg_dimensions(&path).is_some())
    }

    /// Every cached key, packed or loose.
    pub fn listing(&self) -> HashSet<String> {
        let mut listing = cache_listing(&self.root);
        let writer = locked(&self.writer);
        let mut index = locked(&self.index);
        // Another store holds the lock and can have added keys.
        if writer.lock.is_none() {
            index.loaded = false;
        }
        self.load(&mut index);
        listing.extend(index.entries.keys().cloned());
        listing
    }

    pub fn put(&self, key: &str, jpeg: &[u8]) -> io::Result<()> {
        if jpeg.len() as u64 <= SEGMENT_LIMIT {
            match self.with_writer(|writer| self.append(writer, key, jpeg)) {
                Ok(()) => return Ok(()),
                Err(error) => tracing::debug!("{key} goes to a loose file: {error}"),
            }
        }
        self.put_loose(key, jpeg)
    }

    /// True when something was removed.
    pub fn remove(&self, key: &str) -> bool {
        let packed = self.loaded().entries.contains_key(key)
            && self.with_writer(|writer| self.forget(writer, key)).is_ok();
        let loose = cached_artifact_path(&self.root, key)
            .is_some_and(|path| std::fs::remove_file(path).is_ok());
        packed || loose
    }

    /// Reset the store when somebody deleted its files.
    pub fn validate(&self) {
        let mut writer = locked(&self.writer);
        let segments: HashSet<Segment> = locked(&self.index)
            .entries
            .values()
            .map(|e| e.segment)
            .collect();
        let gone = !self.pack().join("index.log").exists()
            || segments
                .iter()
                .any(|segment| !self.pack().join(segment.name()).exists());
        if gone {
            self.reset(&mut writer);
        }
    }

    fn loaded(&self) -> MutexGuard<'_, Index> {
        let mut index = locked(&self.index);
        self.load(&mut index);
        index
    }

    /// Returns the number of lines and the keys that point outside their segment.
    fn load(&self, index: &mut Index) -> (usize, Vec<String>) {
        if index.loaded {
            return (0, Vec::new());
        }
        index.loaded = true;
        index.entries.clear();
        let mut lines = 0;
        let log = std::fs::read(self.pack().join("index.log")).unwrap_or_default();
        for line in log.split_inclusive(|&byte| byte == b'\n') {
            lines += 1;
            let line = line
                .strip_suffix(b"\n")
                .and_then(|l| std::str::from_utf8(l).ok());
            match line.and_then(parse_line) {
                Some((key, Some(entry))) => index.entries.insert(key.to_string(), entry),
                Some((key, None)) => index.entries.remove(key),
                None => None,
            };
        }
        let mut lengths = HashMap::new();
        let mut dropped = Vec::new();
        index.entries.retain(|key, entry| {
            let length = *lengths.entry(entry.segment).or_insert_with(|| {
                std::fs::metadata(self.pack().join(entry.segment.name())).map_or(0, |m| m.len())
            });
            // The bound on `len` also bounds the memory that a read takes.
            let inside = entry.len <= SEGMENT_LIMIT
                && entry
                    .offset
                    .checked_add(entry.len)
                    .is_some_and(|end| end <= length);
            if !inside {
                dropped.push(key.clone());
            }
            inside
        });
        (lines, dropped)
    }

    /// Run `op` as the one writer of the folder. An error leaves the lengths and
    /// handles unknown, so the store then starts again.
    fn with_writer<T>(&self, op: impl FnOnce(&mut Writer) -> io::Result<T>) -> io::Result<T> {
        let mut writer = locked(&self.writer);
        self.refuse_linked_pack()?;
        let ready = if writer.lock.is_some() {
            Ok(())
        } else {
            self.take_lock(&mut writer)
        };
        let done = ready.and_then(|()| op(&mut writer));
        // Without the lock, the index that was read stays valid.
        if done.is_err() && writer.lock.is_some() {
            self.reset(&mut writer);
        }
        done
    }

    fn refuse_linked_pack(&self) -> io::Result<()> {
        let pack = self.pack();
        // `pack`, `thumbs` and `.cullant`.
        for directory in pack.ancestors().take(3) {
            match std::fs::symlink_metadata(directory) {
                Ok(metadata) if !metadata.is_dir() => {
                    return Err(io::Error::other("the cache directory is a link"))
                }
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    fn take_lock(&self, writer: &mut Writer) -> io::Result<()> {
        std::fs::create_dir_all(self.pack())?;
        let lock = self.pack().join("lock");
        let path = self.pack().join("index.log");
        plain_file_or_absent(&lock)?;
        plain_file_or_absent(&path)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock)?;
        file.try_lock()?;
        writer.lock = Some(Lock(file));
        let (lines, dropped) = {
            let mut index = locked(&self.index);
            *index = Index::default();
            self.load(&mut index)
        };
        writer.lines = lines;
        let torn = std::fs::read(&path).is_ok_and(|log| log.last().is_some_and(|&b| b != b'\n'));
        let mut log = OpenOptions::new().append(true).create(true).open(path)?;
        if torn {
            log.write_all(b"\n")?;
        }
        writer.log = Some(log);
        // A later append can make the range of a dropped key look valid again.
        for key in dropped {
            self.forget(writer, &key)?;
        }
        Ok(())
    }

    fn forget(&self, writer: &mut Writer, key: &str) -> io::Result<()> {
        locked(&self.index).entries.remove(key);
        writer.log_line(&format!("- {key}\n"))
    }

    fn segments(&self) -> io::Result<Vec<Segment>> {
        let mut segments = Vec::new();
        for entry in std::fs::read_dir(self.pack())? {
            segments.extend(entry?.file_name().to_str().and_then(Segment::parse));
        }
        Ok(segments)
    }

    /// `fresh` forces a new segment.
    fn tail<'a>(
        &self,
        writer: &'a mut Writer,
        prefix: char,
        fresh: bool,
    ) -> io::Result<&'a mut Tail> {
        let open = writer.tails.iter().position(|t| t.segment.prefix == prefix);
        let full = open.is_some_and(|i| writer.tails[i].len >= SEGMENT_LIMIT);
        if let Some(i) = open.filter(|_| !full && !fresh) {
            return Ok(&mut writer.tails[i]);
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
            number = number.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
        }
        let segment = Segment { prefix, number };
        let path = self.pack().join(segment.name());
        plain_file_or_absent(&path)?;
        let file = OpenOptions::new()
            .append(true)
            .create_new(last != Some(number))
            .open(&path)?;
        let len = file.metadata()?.len();
        writer.tails.retain(|t| t.segment.prefix != prefix);
        writer.tails.push(Tail { segment, file, len });
        Ok(writer.tails.last_mut().expect("pushed above"))
    }

    fn append(&self, writer: &mut Writer, key: &str, jpeg: &[u8]) -> io::Result<()> {
        let prefix = if key.ends_with("_t.jpg") { 't' } else { 'p' };
        let tail = self.tail(writer, prefix, false)?;
        let mut record = Vec::with_capacity(HEADER as usize + jpeg.len());
        record.extend(xxh3_64(key.as_bytes()).to_le_bytes());
        record.extend(xxh3_64(jpeg).to_le_bytes());
        record.extend(jpeg);
        if let Err(error) = self.write_record(&mut tail.file, &record) {
            // An append handle cannot cut a file on Windows.
            let path = self.pack().join(tail.segment.name());
            let cut = OpenOptions::new().write(true).open(path);
            let _ = cut.and_then(|file| file.set_len(tail.len));
            return Err(error);
        }
        let entry = Entry {
            segment: tail.segment,
            offset: tail.len + HEADER,
            len: jpeg.len() as u64,
            fresh: true,
        };
        tail.len += record.len() as u64;
        writer.log_line(&entry.line(key))?;
        locked(&self.index).entries.insert(key.to_string(), entry);
        Ok(())
    }

    fn write_record(&self, file: &mut File, record: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if self.torn_write.swap(false, Ordering::Relaxed) {
            file.write_all(&record[..8])?;
            return Err(io::ErrorKind::StorageFull.into());
        }
        file.write_all(record)
    }

    fn packed(&self, key: &str) -> Option<Vec<u8>> {
        loop {
            let (entry, file) = {
                let mut index = self.loaded();
                let entry = *index.entries.get(key)?;
                let file = match index.readers.get(&entry.segment) {
                    Some(file) => file.clone(),
                    None => {
                        let path = self.pack().join(entry.segment.name());
                        let file = Arc::new(File::open(path).ok()?);
                        index.readers.insert(entry.segment, file.clone());
                        file
                    }
                };
                (entry, file)
            };
            if let Some(jpeg) = read_record(&file, key, &entry) {
                return Some(jpeg);
            }
            let mut index = locked(&self.index);
            let now = index.entries.get(key)?;
            // Compaction can move an entry during the read. Then read again.
            if (now.segment, now.offset) == (entry.segment, entry.offset) {
                index.entries.remove(key);
                return None;
            }
        }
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
        if self.refuse_linked_pack().is_err() || !self.pack().is_dir() {
            return Ok(0);
        }
        let pruned = self.with_writer(|writer| {
            let dead: Vec<String> = locked(&self.index)
                .entries
                .iter()
                .filter(|(key, entry)| !entry.fresh && !referenced.contains(*key))
                .map(|(key, _)| key.clone())
                .collect();
            for key in &dead {
                self.forget(writer, key)?;
            }
            self.reclaim(writer)?;
            if writer.lines > 2 * locked(&self.index).entries.len() {
                self.rewrite_log(writer)?;
            }
            Ok(dead.len())
        });
        match pruned {
            // Another store holds the lock.
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(0),
            other => other,
        }
    }

    /// Delete dead segments. Compact some segments that are mostly dead.
    fn reclaim(&self, writer: &mut Writer) -> io::Result<()> {
        let mut live: HashMap<Segment, u64> = HashMap::new();
        for entry in locked(&self.index).entries.values() {
            *live.entry(entry.segment).or_default() += HEADER + entry.len;
        }
        let mut sparse = Vec::new();
        for segment in self.segments()? {
            let size = std::fs::metadata(self.pack().join(segment.name()))?.len();
            match live.get(&segment) {
                None => self.delete_segment(writer, segment)?,
                Some(&live) if live.saturating_mul(2) < size => sparse.push(segment),
                Some(_) => {}
            }
        }
        sparse.truncate(COMPACT_PER_PRUNE);
        // A new segment takes the moved records, so that none goes into a
        // segment that this loop deletes.
        for prefix in ['t', 'p'] {
            if sparse.iter().any(|segment| segment.prefix == prefix) {
                self.tail(writer, prefix, true)?;
            }
        }
        for segment in sparse {
            self.move_entries(writer, segment)?;
            self.delete_segment(writer, segment)?;
        }
        Ok(())
    }

    fn move_entries(&self, writer: &mut Writer, from: Segment) -> io::Result<()> {
        let file = File::open(self.pack().join(from.name()))?;
        let moved: Vec<(String, Entry)> = locked(&self.index)
            .entries
            .iter()
            .filter(|(_, entry)| entry.segment == from)
            .map(|(key, entry)| (key.clone(), *entry))
            .collect();
        for (key, entry) in moved {
            match read_record(&file, &key, &entry) {
                Some(jpeg) => self.append(writer, &key, &jpeg)?,
                None => self.forget(writer, &key)?,
            }
        }
        Ok(())
    }

    fn delete_segment(&self, writer: &mut Writer, segment: Segment) -> io::Result<()> {
        writer.tails.retain(|t| t.segment != segment);
        std::fs::remove_file(self.pack().join(segment.name()))?;
        // After the removal, so that no reader can open the old file again.
        locked(&self.index).readers.remove(&segment);
        Ok(())
    }

    fn rewrite_log(&self, writer: &mut Writer) -> io::Result<()> {
        let path = self.pack().join("index.log");
        let tmp = self.pack().join("index.tmp");
        let (count, lines) = {
            let index = locked(&self.index);
            let lines: String = index.entries.iter().map(|(k, e)| e.line(k)).collect();
            (index.entries.len(), lines)
        };
        // A link with this name goes away here. `create_new` follows none.
        match std::fs::remove_file(&tmp) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(lines.as_bytes())?;
        file.sync_all()?;
        drop(file);
        writer.log = None;
        std::fs::rename(&tmp, &path)?;
        writer.log = Some(OpenOptions::new().append(true).open(path)?);
        writer.lines = count;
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

    fn outside(dir: &Path) -> PathBuf {
        let target = dir.join("outside.txt");
        std::fs::write(&target, b"keep me").unwrap();
        target
    }

    /// False when the system does not let this user make links.
    fn link(target: &Path, at: &Path) -> bool {
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, at);
        #[cfg(windows)]
        let made = if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, at)
        } else {
            std::os::windows::fs::symlink_file(target, at)
        };
        if cfg!(unix) {
            made.as_ref().unwrap();
        }
        made.map_err(|error| eprintln!("skipped: cannot make a link: {error}"))
            .is_ok()
    }

    #[test]
    fn a_linked_pack_directory_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let target = outside(other.path());
        std::fs::write(other.path().join("index.log"), b"keep me").unwrap();
        std::fs::create_dir_all(dir.path().join(".cullant/thumbs")).unwrap();
        if !link(other.path(), &pack(dir.path())) {
            return;
        }
        let store = CacheStore::new(dir.path());
        store.put(&key(1), &jpeg(1)).unwrap();
        store.prune(&HashSet::new()).unwrap();
        assert_eq!(store.get(&key(1)).unwrap(), jpeg(1));
        assert_eq!(std::fs::read_dir(other.path()).unwrap().count(), 2);
        assert_eq!(
            std::fs::read(other.path().join("index.log")).unwrap(),
            b"keep me"
        );
        assert_eq!(std::fs::read(target).unwrap(), b"keep me");
    }

    #[test]
    fn a_linked_pack_file_is_not_written() {
        for name in ["t-1.dat", "index.log", "index.tmp", "lock"] {
            let dir = tempfile::tempdir().unwrap();
            let target = outside(dir.path());
            std::fs::create_dir_all(pack(dir.path())).unwrap();
            if !link(&target, &pack(dir.path()).join(name)) {
                return;
            }
            let store = CacheStore::new(dir.path());
            store.put(&key(1), &jpeg(1)).unwrap();
            store.put(&key(1), &jpeg(2)).unwrap();
            store.put(&key(1), &jpeg(3)).unwrap();
            assert_eq!(store.get(&key(1)).unwrap(), jpeg(3), "{name}");
            drop(store);
            // The prune of a new store rewrites the index.
            let store = CacheStore::new(dir.path());
            let _ = store.prune(&HashSet::from([key(1)]));
            assert_eq!(std::fs::read(&target).unwrap(), b"keep me", "{name}");
        }
    }

    #[test]
    fn a_write_error_in_put_writes_a_loose_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        store.put(&key(1), &jpeg(1)).unwrap();
        let segment = files(dir.path(), "t-").remove(0);
        let good = std::fs::metadata(&segment).unwrap().len();
        store.torn_write.store(true, Ordering::Relaxed);
        store.put(&key(2), &jpeg(2)).unwrap();
        assert_eq!(std::fs::metadata(&segment).unwrap().len(), good);
        assert_eq!(store.get(&key(2)).unwrap(), jpeg(2));
        store.put(&key(3), &jpeg(3)).unwrap();
        drop(store);

        let read_only = |yes| {
            let mut permissions = std::fs::metadata(&segment).unwrap().permissions();
            permissions.set_readonly(yes);
            std::fs::set_permissions(&segment, permissions).unwrap();
        };
        read_only(true);
        let store = CacheStore::new(dir.path());
        let put = store.put(&key(4), &jpeg(4));
        read_only(false);
        put.unwrap();
        for n in 1..=4 {
            assert_eq!(store.get(&key(n)).unwrap(), jpeg(n as u8));
        }
    }

    #[test]
    fn a_write_error_in_prune_keeps_later_records_readable() {
        let dir = tempfile::tempdir().unwrap();
        let store = CacheStore::new(dir.path());
        for n in 1..=3 {
            store.put(&key(n), &[n as u8; 1000]).unwrap();
        }
        drop(store);
        let store = CacheStore::new(dir.path());
        store.torn_write.store(true, Ordering::Relaxed);
        assert!(store.prune(&HashSet::from([key(1)])).is_err());
        store.put(&key(4), b"four").unwrap();
        store.put(&key(5), b"five").unwrap();
        drop(store);
        let store = CacheStore::new(dir.path());
        assert_eq!(store.get(&key(1)).unwrap(), [1; 1000]);
        assert_eq!(store.get(&key(4)).unwrap(), b"four");
        assert_eq!(store.get(&key(5)).unwrap(), b"five");
    }

    #[test]
    fn readers_do_not_wait_for_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(CacheStore::new(dir.path()));
        store.put(&key(1), b"one").unwrap();
        let writing = store.writer.lock().unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let reader = store.clone();
        std::thread::spawn(move || done.send((reader.ready(&key(1)), reader.get(&key(1)))));
        let read = result.recv_timeout(std::time::Duration::from_secs(5));
        drop(writing);
        assert_eq!(read.unwrap(), (true, Some(b"one".to_vec())));
    }

    #[test]
    fn a_length_above_the_segment_limit_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pack(dir.path())).unwrap();
        let segment = std::fs::File::create(pack(dir.path()).join("t-1.dat")).unwrap();
        segment.set_len(SEGMENT_LIMIT + 100).unwrap();
        drop(segment);
        let log = format!(
            "+ t-1.dat 16 {} {}\n+ t-1.dat 18446744073709551615 3 {}\n",
            SEGMENT_LIMIT + 1,
            key(1),
            key(2)
        );
        std::fs::write(pack(dir.path()).join("index.log"), log).unwrap();
        let store = CacheStore::new(dir.path());
        assert!(!store.ready(&key(1)));
        assert!(!store.ready(&key(2)));
    }

    #[test]
    fn the_last_segment_number_does_not_overflow() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pack(dir.path())).unwrap();
        let name = format!("t-{}.dat", u32::MAX);
        let segment = std::fs::File::create(pack(dir.path()).join(name)).unwrap();
        segment.set_len(SEGMENT_LIMIT).unwrap();
        drop(segment);
        let store = CacheStore::new(dir.path());
        store.put(&key(1), &jpeg(1)).unwrap();
        assert_eq!(store.get(&key(1)).unwrap(), jpeg(1));
    }
}
