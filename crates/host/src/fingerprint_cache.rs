//! Object fingerprints kept across calls (#357, review of #396). Reading a board through an EDA
//! plugin takes tens of seconds, and `workspace_status` is polled every few seconds and before every
//! local command. So a plugin is asked at most once per (file content, plugin version) for a given
//! set of objects, on a worker thread that holds no workspace lock; until it answers, listings judge
//! the evidence by whole files and say the objects are still being checked.
//!
//! - **Key**: project-relative file, that file's SHA-256 and the plugin's version
//!   ([`ObjectFingerprinter::version`]). New content or a new plugin build is a new key, so it is
//!   read again; the old entry is never consulted for it.
//! - **Answers**: a fingerprint or a reason it cannot be given (`unknown`), both kept: "cannot
//!   read it" is an answer too.
//! - **Failures**: the plugin errored or timed out. Retried after a backoff that doubles from
//!   [`FingerprintCache::with_backoff`]'s base up to its cap, never on every poll and never written
//!   off for good.
//! - **Worker**: one thread, one plugin call at a time. It checks the file's hash before and after
//!   the call and drops the answer if the file changed in between.

use crate::evidence_deps::ObjectFingerprinter;
use anyhow::Result;
use nexteda_plugin_sdk::ObjectFingerprintResponse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Shown in a listing for evidence whose objects the plugin has not answered for yet.
pub const PENDING: &str = "objects are still being checked";

/// Entries kept; the oldest go first (old file contents nobody asks about any more).
const MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct FileKey {
    file: String,
    hash: String,
    version: String,
}

#[derive(Debug, Clone)]
enum Answer {
    Fingerprint(String),
    Unknown(String),
}

#[derive(Debug, Clone)]
struct Failure {
    error: String,
    at: Instant,
    attempts: u32,
}

#[derive(Debug, Default)]
struct Entry {
    answers: BTreeMap<String, Answer>,
    /// Every object any caller wanted for this file: asked together in one call.
    wanted: BTreeSet<String>,
    failure: Option<Failure>,
    queued: bool,
    born: u64,
}

#[derive(Default)]
struct State {
    entries: HashMap<FileKey, Entry>,
    queue: VecDeque<(PathBuf, FileKey)>,
    busy: bool,
    worker: bool,
    clock: u64,
    calls: u64,
}

/// What a lookup found.
#[derive(Debug, Clone)]
pub enum Lookup {
    Ready(ObjectFingerprintResponse),
    /// The plugin failed lately; this is its error. Tried again after the backoff.
    Failed(String),
    /// Not answered yet; queued when the caller allowed it.
    Pending,
}

/// Where the pause after a failure reads the time.
type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

pub struct FingerprintCache {
    inner: Arc<dyn ObjectFingerprinter>,
    state: Mutex<State>,
    changed: Condvar,
    backoff_base: Duration,
    backoff_max: Duration,
    now: Clock,
}

impl FingerprintCache {
    pub fn new(inner: Arc<dyn ObjectFingerprinter>) -> Arc<Self> {
        Self::with_backoff(inner, Duration::from_secs(30), Duration::from_secs(15 * 60))
    }

    pub fn with_backoff(
        inner: Arc<dyn ObjectFingerprinter>,
        base: Duration,
        max: Duration,
    ) -> Arc<Self> {
        Self::with_clock(inner, base, max, Box::new(Instant::now))
    }

    fn with_clock(
        inner: Arc<dyn ObjectFingerprinter>,
        base: Duration,
        max: Duration,
        now: Clock,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            backoff_base: base,
            backoff_max: max,
            now,
        })
    }

    pub fn handles(&self, file: &str) -> bool {
        self.inner.handles(file)
    }

    /// Plugin calls made so far (for tests and diagnostics).
    pub fn calls(&self) -> u64 {
        self.lock().calls
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn backoff(&self, attempts: u32) -> Duration {
        let factor = 1u32
            .checked_shl(attempts.saturating_sub(1).min(16))
            .unwrap_or(u32::MAX);
        self.backoff_base
            .checked_mul(factor)
            .unwrap_or(self.backoff_max)
            .min(self.backoff_max)
    }

    /// The answer for `objects` in `file` whose content hashes to `hash`, without calling the
    /// plugin. `also` names objects to ask for in the same call should one be queued (every object
    /// a listing will want from this file). With `enqueue`, a missing answer is queued for the
    /// worker; without it (the user is editing) nothing is started.
    pub fn lookup(
        self: &Arc<Self>,
        root: &Path,
        file: &str,
        hash: &str,
        objects: &[String],
        also: &[String],
        enqueue: bool,
    ) -> Lookup {
        let key = FileKey {
            file: file.to_owned(),
            hash: hash.to_owned(),
            version: self.inner.version(file),
        };
        let mut state = self.lock();
        state.clock += 1;
        let born = state.clock;
        let entry = state.entries.entry(key.clone()).or_insert_with(|| Entry {
            born,
            ..Entry::default()
        });
        if objects.iter().all(|o| entry.answers.contains_key(o)) {
            let mut response = ObjectFingerprintResponse::default();
            for o in objects {
                match &entry.answers[o] {
                    Answer::Fingerprint(fp) => response.objects.insert(o.clone(), fp.clone()),
                    Answer::Unknown(why) => response.unknown.insert(o.clone(), why.clone()),
                };
            }
            return Lookup::Ready(response);
        }
        entry.wanted.extend(objects.iter().cloned());
        entry.wanted.extend(also.iter().cloned());
        if let Some(f) = &entry.failure
            && (self.now)().saturating_duration_since(f.at) < self.backoff(f.attempts)
        {
            return Lookup::Failed(f.error.clone());
        }
        if enqueue && !entry.queued {
            entry.queued = true;
            state.queue.push_back((root.to_owned(), key));
            self.evict(&mut state);
            self.start_worker(&mut state);
            self.changed.notify_all();
        }
        Lookup::Pending
    }

    /// Wait until the worker has nothing queued or running, at most `timeout`. True when idle.
    /// Callers must not hold the workspace lock while waiting.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while state.busy || !state.queue.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        true
    }

    fn evict(&self, state: &mut State) {
        while state.entries.len() > MAX_ENTRIES {
            let Some(oldest) = state
                .entries
                .iter()
                .filter(|(_, e)| !e.queued)
                .min_by_key(|(_, e)| e.born)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            state.entries.remove(&oldest);
        }
    }

    fn start_worker(self: &Arc<Self>, state: &mut State) {
        if state.worker {
            return;
        }
        state.worker = true;
        let me = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("nexteda-fingerprints".to_owned())
            .spawn(move || me.work());
        if spawned.is_err() {
            // No thread: nothing will answer. Drop the queue so nobody waits for it; callers
            // judge by whole files and the next lookup tries to start a worker again.
            state.worker = false;
            for (_, key) in std::mem::take(&mut state.queue) {
                if let Some(e) = state.entries.get_mut(&key) {
                    e.queued = false;
                }
            }
        }
    }

    fn work(self: Arc<Self>) {
        loop {
            let (root, key, wanted) = {
                let mut state = self.lock();
                loop {
                    if let Some((root, key)) = state.queue.pop_front() {
                        let wanted: Vec<String> = state
                            .entries
                            .get(&key)
                            .map(|e| {
                                e.wanted
                                    .iter()
                                    .filter(|o| !e.answers.contains_key(*o))
                                    .cloned()
                                    .collect()
                            })
                            .unwrap_or_default();
                        state.busy = true;
                        break (root, key, wanted);
                    }
                    state = self.changed.wait(state).unwrap_or_else(|p| p.into_inner());
                }
            };
            let outcome = if wanted.is_empty() {
                None
            } else {
                Some(self.ask(&root, &key, &wanted))
            };
            // `Some(None)`: the file no longer has this content.
            let current_content = !matches!(outcome, Some(None));
            let mut state = self.lock();
            if let Some(outcome) = outcome
                && let Some(entry) = state.entries.get_mut(&key)
            {
                match outcome {
                    // The file changed during the call: the answer is about something else.
                    None => {}
                    Some(Ok(response)) => {
                        for o in &wanted {
                            let answer = match (response.objects.get(o), response.unknown.get(o)) {
                                (Some(fp), None) => Answer::Fingerprint(fp.clone()),
                                (_, Some(why)) => Answer::Unknown(why.clone()),
                                (None, None) => {
                                    Answer::Unknown("the plugin did not answer".to_owned())
                                }
                            };
                            entry.answers.insert(o.clone(), answer);
                        }
                        entry.failure = None;
                    }
                    Some(Err(error)) => {
                        let attempts = entry.failure.as_ref().map_or(0, |f| f.attempts) + 1;
                        entry.failure = Some(Failure {
                            error,
                            at: (self.now)(),
                            attempts,
                        });
                    }
                }
            }
            // Keys asked for while this read was running were added to `wanted` but not queued
            // again (the entry was still queued): read them now, so a caller waiting for the queue
            // to empty gets them. Not after a failure (that waits out its pause) or when the content
            // changed mid-read (callers then ask under the new hash).
            let again = state.entries.get_mut(&key).is_some_and(|entry| {
                let missing = entry.failure.is_none()
                    && current_content
                    && entry.wanted.iter().any(|o| !entry.answers.contains_key(o));
                entry.queued = missing;
                missing
            });
            if again {
                state.queue.push_back((root, key));
            }
            state.busy = false;
            self.changed.notify_all();
        }
    }

    /// One plugin call, the file's hash checked on both sides. `None` when the file is not the
    /// content the key names (changed before or during the call).
    fn ask(
        &self,
        root: &Path,
        key: &FileKey,
        wanted: &[String],
    ) -> Option<Result<ObjectFingerprintResponse, String>> {
        let current =
            |root: &Path| crate::workspace::hash_file_streaming(&root.join(&key.file)).ok();
        if current(root).as_deref() != Some(key.hash.as_str()) {
            return None;
        }
        self.lock().calls += 1;
        let answer = self
            .inner
            .fingerprint(root, &key.file, wanted)
            .map_err(|e| format!("{e:#}"));
        (current(root).as_deref() == Some(key.hash.as_str())).then_some(answer)
    }
}

/// The cache seen by one listing or record: file hashes as the workspace scanned them, and whether
/// a miss may start a plugin call. (A listing asks each file once for all its objects already.)
pub struct CacheView<'a> {
    pub cache: &'a Arc<FingerprintCache>,
    pub hashes: &'a BTreeMap<String, String>,
    pub enqueue: bool,
}

impl ObjectFingerprinter for CacheView<'_> {
    fn handles(&self, file: &str) -> bool {
        self.cache.handles(file)
    }

    fn fingerprint(
        &self,
        root: &Path,
        file: &str,
        objects: &[String],
    ) -> Result<ObjectFingerprintResponse> {
        let hash = self
            .hashes
            .get(file)
            .ok_or_else(|| anyhow::anyhow!("{file} is not in the project"))?;
        match self
            .cache
            .lookup(root, file, hash, objects, &[], self.enqueue)
        {
            Lookup::Ready(response) => Ok(response),
            Lookup::Failed(error) => Err(anyhow::anyhow!(error)),
            Lookup::Pending => Err(anyhow::anyhow!(PENDING)),
        }
    }
}

/// A cache whose pauses pass only when the test says so, so that a slow machine cannot end one.
#[cfg(test)]
pub(crate) fn with_test_clock(
    inner: Arc<dyn ObjectFingerprinter>,
    base: Duration,
    max: Duration,
) -> (Arc<FingerprintCache>, impl Fn(Duration)) {
    let time = Arc::new(Mutex::new(Instant::now()));
    let read = Arc::clone(&time);
    let cache =
        FingerprintCache::with_clock(inner, base, max, Box::new(move || *read.lock().unwrap()));
    (cache, move |by| *time.lock().unwrap() += by)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    /// A board is JSON `{ "R5": "10k" }`; `part:R5` hashes the value. It can be made slow, made to
    /// fail its first calls, and given a new version.
    #[derive(Default)]
    struct Fake {
        calls: AtomicU64,
        fail_first: AtomicU32,
        version: AtomicU32,
        delay_ms: AtomicU64,
    }

    impl ObjectFingerprinter for Fake {
        fn handles(&self, file: &str) -> bool {
            file.ends_with(".board")
        }
        fn version(&self, _file: &str) -> String {
            format!("v{}", self.version.load(Ordering::SeqCst))
        }
        fn fingerprint(
            &self,
            root: &Path,
            file: &str,
            objects: &[String],
        ) -> Result<ObjectFingerprintResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(self.delay_ms.load(Ordering::SeqCst)));
            if self.fail_first.load(Ordering::SeqCst) > 0 {
                self.fail_first.fetch_sub(1, Ordering::SeqCst);
                anyhow::bail!("editor crashed");
            }
            let board: BTreeMap<String, String> =
                serde_json::from_slice(&std::fs::read(root.join(file))?)?;
            let mut out = ObjectFingerprintResponse::default();
            for o in objects {
                match board.get(o.trim_start_matches("part:")) {
                    Some(v) => out
                        .objects
                        .insert(o.clone(), nexteda_plugin_sdk::hex_sha256(v.as_bytes())),
                    None => out.unknown.insert(o.clone(), "no such part".to_owned()),
                };
            }
            Ok(out)
        }
    }

    fn setup(board: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.board"), board).unwrap();
        let hash = crate::workspace::hash_file_streaming(&dir.path().join("main.board")).unwrap();
        (dir, hash)
    }

    fn keys(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_board_is_read_once_however_often_it_is_asked() {
        let (dir, hash) = setup(r#"{"R5":"10k","R6":"5k1"}"#);
        let fake = Arc::new(Fake::default());
        fake.delay_ms.store(50, Ordering::SeqCst);
        let cache = FingerprintCache::new(fake.clone());
        let ask = |o: &[&str]| {
            cache.lookup(
                dir.path(),
                "main.board",
                &hash,
                &keys(o),
                &keys(&["part:R6"]),
                true,
            )
        };
        // The first look returns at once, before the slow plugin answers.
        let started = Instant::now();
        assert!(matches!(ask(&["part:R5"]), Lookup::Pending));
        assert!(started.elapsed() < Duration::from_millis(40));
        for _ in 0..5 {
            let _ = ask(&["part:R5"]);
        }
        assert!(cache.wait_idle(Duration::from_secs(5)));
        assert!(matches!(ask(&["part:R5"]), Lookup::Ready(_)));
        // R6 was asked in the same call; an unknown part is an answer too.
        assert!(matches!(ask(&["part:R6"]), Lookup::Ready(_)));
        // Part of a request answered is not an answer to it.
        assert!(matches!(ask(&["part:R5", "part:R9"]), Lookup::Pending));
        assert!(matches!(ask(&["part:R9"]), Lookup::Pending));
        assert!(cache.wait_idle(Duration::from_secs(5)));
        let Lookup::Ready(r) = ask(&["part:R9"]) else {
            panic!("R9 answered")
        };
        assert_eq!(r.unknown["part:R9"], "no such part");
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            2,
            "R5 and R6 together, then R9"
        );
        for _ in 0..5 {
            assert!(matches!(ask(&["part:R9", "part:R5"]), Lookup::Ready(_)));
        }
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn new_content_or_a_new_plugin_build_is_read_again() {
        let (dir, hash) = setup(r#"{"R5":"10k"}"#);
        let fake = Arc::new(Fake::default());
        let cache = FingerprintCache::new(fake.clone());
        let r5 = keys(&["part:R5"]);
        let _ = cache.lookup(dir.path(), "main.board", &hash, &r5, &[], true);
        assert!(cache.wait_idle(Duration::from_secs(5)));
        let Lookup::Ready(before) = cache.lookup(dir.path(), "main.board", &hash, &r5, &[], true)
        else {
            panic!()
        };

        std::fs::write(dir.path().join("main.board"), r#"{"R5":"22k"}"#).unwrap();
        let new_hash =
            crate::workspace::hash_file_streaming(&dir.path().join("main.board")).unwrap();
        assert!(matches!(
            cache.lookup(dir.path(), "main.board", &new_hash, &r5, &[], true),
            Lookup::Pending
        ));
        assert!(cache.wait_idle(Duration::from_secs(5)));
        let Lookup::Ready(after) =
            cache.lookup(dir.path(), "main.board", &new_hash, &r5, &[], true)
        else {
            panic!()
        };
        assert_ne!(before.objects["part:R5"], after.objects["part:R5"]);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);

        fake.version.store(1, Ordering::SeqCst);
        assert!(matches!(
            cache.lookup(dir.path(), "main.board", &new_hash, &r5, &[], true),
            Lookup::Pending
        ));
        assert!(cache.wait_idle(Duration::from_secs(5)));
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            3,
            "a new plugin build reads again"
        );
    }

    #[test]
    fn a_failure_waits_out_its_backoff_then_recovers() {
        let (dir, hash) = setup(r#"{"R5":"10k"}"#);
        let fake = Arc::new(Fake::default());
        fake.fail_first.store(1, Ordering::SeqCst);
        let (cache, pass) = with_test_clock(
            fake.clone(),
            Duration::from_secs(30),
            Duration::from_secs(60),
        );
        let r5 = keys(&["part:R5"]);
        let ask = || cache.lookup(dir.path(), "main.board", &hash, &r5, &[], true);
        let _ = ask();
        assert!(cache.wait_idle(Duration::from_secs(5)));
        // Within the backoff: the error, and no new call however often it is asked.
        for _ in 0..5 {
            assert!(matches!(ask(), Lookup::Failed(e) if e.contains("editor crashed")));
        }
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        pass(Duration::from_secs(29));
        assert!(matches!(ask(), Lookup::Failed(_)), "still paused");
        pass(Duration::from_secs(1));
        assert!(
            matches!(ask(), Lookup::Pending),
            "tried again after the backoff"
        );
        assert!(cache.wait_idle(Duration::from_secs(5)));
        assert!(matches!(ask(), Lookup::Ready(_)));
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    }

    /// An answer clears the failure, so the next failure pauses for the base again, not double.
    #[test]
    fn an_answer_resets_the_pause() {
        let (dir, hash) = setup(r#"{"R5":"10k","R6":"5k1"}"#);
        let fake = Arc::new(Fake::default());
        let base = Duration::from_secs(30);
        let (cache, pass) = with_test_clock(fake.clone(), base, Duration::from_secs(300));
        let ask = |o: &[&str]| cache.lookup(dir.path(), "main.board", &hash, &keys(o), &[], true);
        fake.fail_first.store(1, Ordering::SeqCst);
        let _ = ask(&["part:R5"]);
        assert!(cache.wait_idle(Duration::from_secs(5)));
        pass(base);
        let _ = ask(&["part:R5"]);
        assert!(cache.wait_idle(Duration::from_secs(5)));
        assert!(matches!(ask(&["part:R5"]), Lookup::Ready(_)));
        // R6 fails once now: paused for the base, after which it is asked again.
        fake.fail_first.store(1, Ordering::SeqCst);
        let _ = ask(&["part:R6"]);
        assert!(cache.wait_idle(Duration::from_secs(5)));
        pass(base);
        assert!(
            matches!(ask(&["part:R6"]), Lookup::Pending),
            "not paused twice as long"
        );
        assert!(cache.wait_idle(Duration::from_secs(5)));
        assert!(matches!(ask(&["part:R6"]), Lookup::Ready(_)));
    }

    #[test]
    fn nothing_starts_without_leave_and_a_board_changed_mid_call_is_not_cached() {
        let (dir, hash) = setup(r#"{"R5":"10k"}"#);
        let fake = Arc::new(Fake::default());
        let cache = FingerprintCache::new(fake.clone());
        let r5 = keys(&["part:R5"]);
        assert!(matches!(
            cache.lookup(dir.path(), "main.board", &hash, &r5, &[], false),
            Lookup::Pending
        ));
        assert!(cache.wait_idle(Duration::from_millis(100)));
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            0,
            "the user is editing: no read"
        );

        fake.delay_ms.store(100, Ordering::SeqCst);
        let _ = cache.lookup(dir.path(), "main.board", &hash, &r5, &[], true);
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.path().join("main.board"), r#"{"R5":"47k"}"#).unwrap();
        assert!(cache.wait_idle(Duration::from_secs(5)));
        assert!(
            matches!(
                cache.lookup(dir.path(), "main.board", &hash, &r5, &[], false),
                Lookup::Pending
            ),
            "the answer was about content that is gone"
        );
    }
}
