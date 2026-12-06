use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};

use crate::Converter;

/// Identifies one conversion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl CacheKey {
    pub fn new(converter: &dyn Converter, input: &[u8]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(converter.id().as_bytes());
        h.update(&[0]);
        h.update(&converter.version().to_le_bytes());
        h.update(input);
        CacheKey(h.finalize())
    }

    pub fn to_hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}

/// Content-addressed store under the user's cache directory.
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// Opens (creating) a cache at `root`. Refuses locations inside the repo.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        larp_core::ensure_outside_repo(&root)?;
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Cache { root })
    }

    pub fn path_for(&self, key: &CacheKey) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// Returns the cached output for `input`, converting it first if needed.
    pub fn get_or_convert(&self, converter: &dyn Converter, input: &[u8]) -> Result<PathBuf> {
        let looking = larp_tracy::zone!("cache: look up");
        let key = CacheKey::new(converter, input);
        let path = self.path_for(&key);
        let found = path.is_file();
        drop(looking);
        if found {
            tracing::trace!(converter = converter.id(), key = %key.to_hex(), "cache: hit");
            return Ok(path);
        }
        // Skip the registry on hits; coalesce only concurrent misses for this path.
        let flight = Flight::new(&path);
        let _guard = flight.lock().lock().unwrap_or_else(|e| e.into_inner());
        if path.is_file() {
            return Ok(path.clone());
        }
        let output = converter
            .convert(input)
            .with_context(|| format!("converter {} v{}", converter.id(), converter.version()))?;
        let _zone = larp_tracy::zone!("cache: write");
        let dir = path.parent().expect("hashed path has a parent");
        std::fs::create_dir_all(dir)?;
        // Write-then-rename so readers never see partial output. A stale
        // `.tmp-*` leftover from a previously crashed process must not
        // poison the conversion: retry with a fresh name on AlreadyExists.
        let tmp;
        let mut file = loop {
            let candidate = tempfile_in(dir);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    tmp = candidate;
                    break file;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let written = file.write_all(&output);
        drop(file);
        let published = written.and_then(|()| std::fs::rename(&tmp, &path));
        if published.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        published?;
        Ok(path.clone())
    }
}

type FlightMap = HashMap<PathBuf, Arc<Mutex<()>>>;

fn flights() -> &'static Mutex<FlightMap> {
    static FLIGHTS: OnceLock<Mutex<FlightMap>> = OnceLock::new();
    FLIGHTS.get_or_init(Mutex::default)
}

struct Flight<'a> {
    path: &'a Path,
    lock: Option<Arc<Mutex<()>>>,
}

impl<'a> Flight<'a> {
    fn new(path: &'a Path) -> Self {
        let mut active = flights().lock().unwrap_or_else(|e| e.into_inner());
        let lock = match active.get(path) {
            Some(lock) => Arc::clone(lock),
            None => Arc::clone(active.entry(path.to_path_buf()).or_default()),
        };
        Self {
            path,
            lock: Some(lock),
        }
    }

    fn lock(&self) -> &Mutex<()> {
        self.lock.as_deref().expect("live flight")
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut active = flights().lock().unwrap_or_else(|e| e.into_inner());
        // Release our Arc under the registry lock, otherwise two departing callers
        // could both see a remaining caller and neither remove the entry.
        drop(self.lock.take());
        if active
            .get(self.path)
            .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            active.remove(self.path);
        }
    }
}

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn tempfile_in(dir: &Path) -> PathBuf {
    use std::sync::atomic::Ordering;
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".tmp-{}-{n}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Barrier, Condvar};
    use std::time::Duration;

    struct TestDir(Cache);

    impl TestDir {
        fn new() -> Self {
            let root = tempfile_in(&std::env::temp_dir());
            std::fs::create_dir(&root).unwrap();
            Self(Cache { root })
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.root);
        }
    }

    struct TestConverter<F>(F);

    impl<F: Fn(&[u8]) -> Result<Vec<u8>> + Send + Sync> Converter for TestConverter<F> {
        fn id(&self) -> &'static str {
            "test.cache"
        }
        fn version(&self) -> u32 {
            1
        }
        fn convert(&self, input: &[u8]) -> Result<Vec<u8>> {
            (self.0)(input)
        }
    }

    #[test]
    fn one_cold_conversion_for_concurrent_requests() {
        const WORKERS: usize = 16;
        let dir = TestDir::new();
        let cache = &dir.0;
        let start = Barrier::new(WORKERS);
        let calls = AtomicUsize::new(0);
        let converter = TestConverter(|input: &[u8]| {
            calls.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(50));
            Ok(input.iter().rev().copied().collect())
        });
        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                let (start, converter) = (&start, &converter);
                scope.spawn(move || {
                    start.wait();
                    let path = cache.get_or_convert(converter, b"test").unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), b"tset");
                });
            }
        });
        let warm = cache.get_or_convert(&converter, b"test").unwrap();
        assert_eq!(std::fs::read(&warm).unwrap(), b"tset");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(!flights().lock().unwrap().contains_key(&warm));
    }

    #[test]
    fn different_keys_can_convert_in_parallel() {
        let dir = TestDir::new();
        let cache = &dir.0;
        let entered = (Mutex::new(0usize), Condvar::new());
        let converter = TestConverter(|input: &[u8]| {
            let (count, ready) = &entered;
            let mut count = count.lock().unwrap();
            *count += 1;
            ready.notify_all();
            let (_count, deadline) = ready
                .wait_timeout_while(count, Duration::from_secs(3), |n| *n < 2)
                .unwrap();
            assert!(!deadline.timed_out(), "independent keys were serialized");
            Ok(input.to_vec())
        });
        std::thread::scope(|scope| {
            for input in [b"one", b"two"] {
                let converter = &converter;
                scope.spawn(move || {
                    let path = cache.get_or_convert(converter, input).unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), input);
                });
            }
        });
    }

    #[test]
    fn stale_tmp_file_does_not_poison_conversion() {
        let dir = TestDir::new();
        let cache = &dir.0;
        let converter = TestConverter(|input: &[u8]| Ok(input.to_vec()));
        let key = CacheKey::new(&converter, b"stale-tmp");
        let path = cache.path_for(&key);
        let out_dir = path.parent().unwrap();
        std::fs::create_dir_all(out_dir).unwrap();
        // Occupy the next batch of temp names this process would generate so
        // the write path is guaranteed to hit a stale `.tmp-*` file.
        let base = TMP_COUNTER.load(Ordering::Relaxed);
        for i in base..base + 64 {
            let stale = out_dir.join(format!(".tmp-{}-{i}", std::process::id()));
            std::fs::write(&stale, b"junk").unwrap();
        }
        let published = cache
            .get_or_convert(&converter, b"stale-tmp")
            .expect("stale .tmp file must not fail the conversion");
        assert_eq!(std::fs::read(&published).unwrap(), b"stale-tmp");
    }

    #[test]
    fn failed_conversion_can_be_retried() {
        let dir = TestDir::new();
        let calls = AtomicUsize::new(0);
        let converter = TestConverter(|input: &[u8]| {
            anyhow::ensure!(calls.fetch_add(1, Ordering::Relaxed) != 0, "first attempt");
            Ok(input.to_vec())
        });
        assert!(dir.0.get_or_convert(&converter, b"retry").is_err());
        let path = dir.0.get_or_convert(&converter, b"retry").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"retry");
        assert!(!flights().lock().unwrap().contains_key(&path));
    }
}

#[cfg(test)]
mod reclaim_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    struct TestConverter {
        id: &'static str,
        version: u32,
        calls: AtomicUsize,
        mask: u8,
    }

    impl TestConverter {
        fn new(id: &'static str, version: u32) -> Self {
            Self {
                id,
                version,
                calls: AtomicUsize::new(0),
                mask: 0x5a,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Converter for TestConverter {
        fn id(&self) -> &'static str {
            self.id
        }

        fn version(&self) -> u32 {
            self.version
        }

        fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(input.iter().map(|byte| byte ^ self.mask).collect())
        }
    }

    /// A unique directory under the OS temp directory, removed on drop.
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "larp-pipeline-cache-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn converted(input: &[u8], mask: u8) -> Vec<u8> {
        input.iter().map(|byte| byte ^ mask).collect()
    }

    #[test]
    fn keys_are_stable_for_converter_id_version_and_input() {
        let first = TestConverter::new("pipeline.test", 1);
        let second = TestConverter::new("pipeline.test", 1);
        let newer = TestConverter::new("pipeline.test", 2);
        let other = TestConverter::new("pipeline.other", 1);
        let input = b"same input";

        let key = CacheKey::new(&first, input);
        assert_eq!(key, CacheKey::new(&second, input));
        assert_eq!(key.to_hex(), CacheKey::new(&second, input).to_hex());
        assert_ne!(key, CacheKey::new(&newer, input));
        assert_ne!(key, CacheKey::new(&other, input));
        assert_ne!(key, CacheKey::new(&first, b"different input"));

        // Constructing keys in either order yields the same values.
        let forward = [CacheKey::new(&first, input), CacheKey::new(&newer, input)];
        let reverse = [CacheKey::new(&newer, input), CacheKey::new(&first, input)];
        assert_eq!(forward, [reverse[1], reverse[0]]);
    }

    #[test]
    fn hit_returns_stored_bytes_without_reconverting() {
        let root = TempRoot::new("hit");
        let cache = Cache::open(root.path()).unwrap();
        let converter = TestConverter::new("pipeline.hit", 1);
        let input = b"cache me";

        let path = cache.get_or_convert(&converter, input).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), converted(input, converter.mask));
        assert_eq!(converter.calls(), 1);

        let again = cache.get_or_convert(&converter, input).unwrap();
        assert_eq!(again, path);
        assert_eq!(std::fs::read(&again).unwrap(), converted(input, converter.mask));
        assert_eq!(converter.calls(), 1, "a hit must not run the converter");
    }

    #[test]
    fn changed_input_id_or_version_misses_the_existing_entry() {
        let root = TempRoot::new("miss");
        let cache = Cache::open(root.path()).unwrap();
        let original = TestConverter::new("pipeline.miss", 1);
        let newer = TestConverter::new("pipeline.miss", 2);
        let other = TestConverter::new("pipeline.other", 1);

        let first = cache.get_or_convert(&original, b"input").unwrap();
        assert_eq!(original.calls(), 1);

        let new_version_key = CacheKey::new(&newer, b"input");
        assert_ne!(new_version_key, CacheKey::new(&original, b"input"));
        assert!(!cache.path_for(&new_version_key).exists());
        let new_version = cache.get_or_convert(&newer, b"input").unwrap();
        assert_ne!(new_version, first);

        let new_input = cache.get_or_convert(&original, b"other input").unwrap();
        let new_id = cache.get_or_convert(&other, b"input").unwrap();
        assert_ne!(new_input, first);
        assert_ne!(new_id, first);
        assert_eq!(original.calls(), 2);
        assert_eq!(newer.calls(), 1);
        assert_eq!(other.calls(), 1);
    }

    #[test]
    fn two_cache_instances_agree_on_paths_and_output() {
        let first_root = TempRoot::new("instance-a");
        let second_root = TempRoot::new("instance-b");
        let first_cache = Cache::open(first_root.path()).unwrap();
        let second_cache = Cache::open(second_root.path()).unwrap();
        let first_converter = TestConverter::new("pipeline.det", 3);
        let second_converter = TestConverter::new("pipeline.det", 3);
        let input = b"deterministic";

        let key = CacheKey::new(&first_converter, input);
        let first_path = first_cache.get_or_convert(&first_converter, input).unwrap();
        let second_path = second_cache.get_or_convert(&second_converter, input).unwrap();

        assert_eq!(
            first_path.strip_prefix(first_root.path()).unwrap(),
            second_path.strip_prefix(second_root.path()).unwrap()
        );
        assert_eq!(first_path, first_cache.path_for(&key));
        assert_eq!(second_path, second_cache.path_for(&key));
        assert_eq!(
            std::fs::read(&first_path).unwrap(),
            std::fs::read(&second_path).unwrap()
        );
        assert_eq!(first_converter.calls(), 1);
        assert_eq!(second_converter.calls(), 1);

        let first_root_path = first_root.path().to_path_buf();
        let second_root_path = second_root.path().to_path_buf();
        drop(first_cache);
        drop(second_cache);
        drop(first_root);
        drop(second_root);
        assert!(!first_root_path.exists(), "first temp cache dir not cleaned up");
        assert!(!second_root_path.exists(), "second temp cache dir not cleaned up");
    }
}
