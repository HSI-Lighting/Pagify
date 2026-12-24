//! Ownership of open documents across the JNI boundary.
//!
//! Kotlin only ever holds an opaque `jlong`. Handles are monotonically increasing
//! and never reused, so a stale handle from a double-close or a leaked reference
//! reliably reports `InvalidHandle` instead of silently addressing whatever
//! document happens to occupy that slot now — which reuse would allow.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::command::CommandHistory;
use crate::document::Document;
use crate::error::{PdfError, Result};
use crate::render::{PageCache, DEFAULT_CACHE_BUDGET_BYTES};

/// A document plus everything owned alongside it for its lifetime.
pub struct DocumentSession {
    pub document: Box<dyn Document>,
    pub cache: PageCache,
    /// Undo/redo for this document. Per-session rather than global: two open
    /// documents must not share a history, or undo in one would try to revert a
    /// command against the other.
    pub history: CommandHistory,
}

impl DocumentSession {
    pub fn new(document: Box<dyn Document>) -> Self {
        DocumentSession {
            document,
            cache: PageCache::new(DEFAULT_CACHE_BUDGET_BYTES),
            history: CommandHistory::default(),
        }
    }
}

static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);

fn sessions() -> &'static Mutex<HashMap<i64, DocumentSession>> {
    static SESSIONS: std::sync::OnceLock<Mutex<HashMap<i64, DocumentSession>>> =
        std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How many are waiting whom a long job should give way to — see [`Turn`].
static WANTED: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static HURRIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Somebody at the window wants the engine. While one of these is held, [`wanted`] says so to a
/// render that can stop, and [`give_way`] holds back the threads that have not started.
///
/// **Reported from use: a CAD page of 1.5 million shapes, 10 to 19 s to draw, froze the window
/// for as long**, because whatever was clicked meanwhile waited for this one lock.
pub struct Turn(());

impl Turn {
    pub fn ask() -> Self {
        WANTED.fetch_add(1, Ordering::Relaxed);
        Turn(())
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        WANTED.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether somebody at the window is waiting for the engine.
pub fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed) > 0
}

/// Whether the lock could be had this instant.
pub fn is_free() -> bool {
    !matches!(sessions().try_lock(), Err(std::sync::TryLockError::WouldBlock))
}

/// For a background thread about to start something long: wait while the engine is [`wanted`].
/// Not for ever, in case whoever asked is a window that no longer draws.
pub fn give_way() {
    let from = std::time::Instant::now();
    while wanted() && from.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// This thread draws a window: from now on, whenever it has to wait for the lock it asks for
/// its [`Turn`] too.
pub fn hurry_this_thread() {
    HURRIED.set(true);
}

/// A panic while a document was borrowed poisons the registry. Recovering the
/// guard is the right call here: the alternative is that one malformed page
/// bricks every document in the app until it is restarted.
#[track_caller]
fn lock() -> MutexGuard<'static, HashMap<i64, DocumentSession>> {
    let waited_from = std::time::Instant::now();
    let turn = (HURRIED.get() && !is_free()).then(Turn::ask);
    let held = sessions().lock().unwrap_or_else(PoisonError::into_inner);
    drop(turn);
    // **Who waited, written down — when asked to.** One lock covers every use of
    // PDFium, so a long wait on it is whatever else was using it at the time, and
    // "the window froze" cannot say which call it was. With `PAGIFY_TRACE_LOCK`
    // set, any wait of 30 ms or more prints the thread and the call that waited.
    if waited_from.elapsed() >= std::time::Duration::from_millis(30)
        && std::env::var_os("PAGIFY_TRACE_LOCK").is_some()
    {
        eprintln!(
            "waited {:?} for the PDFium lock: thread {:?}, at {}",
            waited_from.elapsed(),
            std::thread::current().name(),
            std::panic::Location::caller()
        );
    }
    held
}

/// Run something that uses PDFium directly, without a session, while nothing
/// else can.
///
/// **PDFium is not thread-safe, and the registry lock is what keeps every
/// session's use of it apart.** Code that opens a `PdfiumDocument` of its own
/// — a test checking what a save wrote, a probe — runs outside that lock and
/// races with everything inside it. Measured in the desktop test suite: one
/// run in three died of a SIGSEGV six tests in, when a test working an
/// engine document directly overlapped the others opening theirs. Holding the
/// lock for the duration puts it in the same queue.
///
/// `f` must not touch any session: the lock is not re-entrant, and
/// [`with_session`] inside it would wait for itself.
pub fn exclusive<T>(f: impl FnOnce() -> T) -> T {
    let _held = lock();
    f()
}

/// Register an already-constructed document.
///
/// Prefer [`insert_with`] for anything backed by PDFium: constructing the document
/// *outside* the lock is the bug that one documents. This entry point remains for
/// tests, whose fake documents have no engine state to race over.
pub fn insert(document: Box<dyn Document>) -> i64 {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    lock().insert(handle, DocumentSession::new(document));
    handle
}

/// Open a document **with the registry lock already held**, then register it.
///
/// The lock has to cover the open itself, not just the insertion. PDFium hands out
/// document and page addresses that it recycles freely, and `pdfium-render` keys a
/// process-global page-index cache on those raw addresses with no purge when a
/// document closes. While one document is being built or torn down, another
/// arriving at the same address shares its key space — and a page lookup can be
/// answered with the wrong document's page.
///
/// This is not theoretical, and it is not only a write-path concern. Two threads
/// cycling open → read → close over two different files, measured with
/// `examples/handle_race_probe.rs`:
///
/// ```text
///                    opens failed    wrong page geometry
///   unserialised     771 of 800      3 of the 29 reads that got through
///   serialised         0 of 800      0 of 800
/// ```
///
/// One of the corrupt reads reproduced `[200, 612, 612, 612]` exactly — the
/// failure that first appeared in the round-trip suite, one correct page followed
/// by three reporting US Letter, which is what PDFium falls back to when it cannot
/// find a page's geometry.
///
/// The app reaches this shape without editing anything: documents open on
/// `Dispatchers.IO` while renders run on `Dispatchers.Default`, so opening a second
/// file while the first is still drawing is exactly the two-thread case above.
///
/// Note what this costs: opening a large document now blocks renders of any other
/// open document until it completes. That is the right trade — PDFium's open is
/// lazy, and the alternative is a page cache that occasionally serves pages from
/// the wrong file.
#[track_caller]
pub fn insert_with(open: impl FnOnce() -> Result<Box<dyn Document>>) -> Result<i64> {
    let mut guard = lock();
    let _held = Held::new();
    // Failing here drops the guard on the way out, so a failed open never leaves
    // the registry locked. Opening parses the file, which is where a crafted
    // one does its work, so it is contained like every other call.
    let document = contained(open)?;
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    guard.insert(handle, DocumentSession::new(document));
    Ok(handle)
}

/// Run `f` against the session for `handle`.
///
/// The registry lock is held for the duration. That serialises concurrent renders
/// of the *same* process, which is acceptable because PDFium is itself serialised
/// by pdfium-render's `thread_safe` feature — a finer-grained lock here would buy
/// no parallelism while adding a second way to deadlock.
#[track_caller]
pub fn with_session<T>(
    handle: i64,
    f: impl FnOnce(&mut DocumentSession) -> Result<T>,
) -> Result<T> {
    let mut guard = lock();
    let held = Held::new();
    keep_a_page_of(&mut guard, handle);
    let session = guard
        .get_mut(&handle)
        .ok_or(PdfError::InvalidHandle(handle))?;
    let outcome = contained(|| f(session));
    drop(held);
    outcome
}

/// The document about to be used may keep the page it reads loaded, and no other may: a page
/// of a heavy drawing takes hundreds of megabytes, so there is one at a time.
fn keep_a_page_of(sessions: &mut HashMap<i64, DocumentSession>, handle: i64) {
    for (other, session) in sessions {
        session.document.keep_read_page(*other == handle);
    }
}

/// The other half of what `PAGIFY_TRACE_LOCK` prints: who **held** the lock for 30 ms or
/// more, which is what everybody else was waiting for.
struct Held(std::time::Instant, &'static std::panic::Location<'static>);

impl Held {
    #[track_caller]
    fn new() -> Self {
        Held(std::time::Instant::now(), std::panic::Location::caller())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.0.elapsed() >= std::time::Duration::from_millis(30) && std::env::var_os("PAGIFY_TRACE_LOCK").is_some() {
            eprintln!("held the PDFium lock {:?}: thread {:?}, at {}", self.0.elapsed(), std::thread::current().name(), self.1);
        }
    }
}

/// [`with_session`] that does not wait: `None` at once if something else holds the
/// lock — typically a page render, which holds it for as long as the page takes to
/// draw (2-3 s for a drawing of 700,000 lines).
///
/// For a read the UI thread makes on every frame and can do without for a frame
/// or two. Anything the user asked for goes through [`with_session`].
pub fn try_with_session<T>(
    handle: i64,
    f: impl FnOnce(&mut DocumentSession) -> Result<T>,
) -> Option<Result<T>> {
    let mut guard = match sessions().try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    keep_a_page_of(&mut guard, handle);
    let Some(session) = guard.get_mut(&handle) else {
        return Some(Err(PdfError::InvalidHandle(handle)));
    };
    Some(contained(|| f(session)))
}

/// Run engine code with a panic turned into an error.
///
/// **A crafted document must not end the program.** The JNI and C boundaries
/// have always caught panics, because a panic across them takes the host app
/// down; the desktop calls the engine as a library, and nothing stood between
/// a bad slice in a page's marks and the process — with every unsaved edit in
/// it. Found by audit. The registry's own lock is released as the panic
/// unwinds and recovered from poisoning on the next take, so the document is
/// still there afterwards; what it holds is whatever the interrupted call
/// left, which is the same as at the C boundary and is why the error says
/// what happened.
fn contained<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(outcome) => outcome,
        Err(payload) => {
            let message = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic payload".to_string()
            };
            Err(PdfError::Panic(message))
        }
    }
}

/// Run `f` against two sessions at once: one to change, one to read from.
///
/// Importing pages needs both documents open, and the registry is behind a single
/// mutex — so the obvious spelling, a `with_session` inside a `with_session`,
/// deadlocks rather than failing. One lock, two borrows, taken here so no caller
/// has to know that.
///
/// Importing a document into itself is refused. PDFium makes no promise about
/// what `FPDF_ImportPagesByIndex` does when handed the same document twice, and
/// "duplicate these pages" is a different feature that deserves its own path.
pub fn with_two_sessions<T>(
    target: i64,
    source: i64,
    f: impl FnOnce(&mut DocumentSession, &mut DocumentSession) -> Result<T>,
) -> Result<T> {
    if target == source {
        return Err(PdfError::InvalidArgument(
            "a document cannot import from itself".into(),
        ));
    }

    let mut guard = lock();
    let [target_session, source_session] = guard
        .get_disjoint_mut([&target, &source]);
    let target_session = target_session.ok_or(PdfError::InvalidHandle(target))?;
    let source_session = source_session.ok_or(PdfError::InvalidHandle(source))?;
    contained(|| f(target_session, source_session))
}

/// Close a document, returning whether a live document was actually closed.
/// A `false` return means a double close, which the Kotlin side logs but tolerates.
pub fn remove(handle: i64) -> bool {
    lock().remove(&handle).is_some()
}

pub fn open_count() -> usize {
    lock().len()
}

/// Drop every open document. Wired to `onTrimMemory(TRIM_MEMORY_COMPLETE)`.
pub fn clear_all() {
    lock().clear();
}

/// Release cached rasters everywhere without closing anything. Wired to the
/// milder `onTrimMemory` levels, where the goal is to free memory but keep the
/// user's document open.
pub fn trim_caches() {
    for session in lock().values_mut() {
        session.cache.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::metadata::DocumentMetadata;
    use crate::document::Page;

    struct FakeDocument {
        pages: usize,
    }

    impl Document for FakeDocument {
        fn page_count(&self) -> usize {
            self.pages
        }
        fn metadata(&self) -> Result<DocumentMetadata> {
            Ok(DocumentMetadata {
                page_count: self.pages,
                ..Default::default()
            })
        }
        fn page(&self, index: usize) -> Result<Box<dyn Page + '_>> {
            self.validate_page_index(index)?;
            unreachable!("no test needs a real page object")
        }
    }

    fn insert_fake(pages: usize) -> i64 {
        insert(Box::new(FakeDocument { pages }))
    }

    /// **A panic inside a call is that call's error, and the document is
    /// still there.** Found by audit: the desktop had no such boundary, and
    /// a crafted document ended the program with every unsaved edit in it.
    #[test]
    fn a_panic_in_the_engine_is_an_error_and_the_session_survives() {
        let handle = insert_fake(2);
        let outcome: Result<()> = with_session(handle, |_| panic!("a bad slice in a mark"));
        match outcome {
            Err(PdfError::Panic(message)) => assert!(message.contains("bad slice"), "{message}"),
            other => panic!("the panic was not contained: {other:?}"),
        }
        // Still open, still usable.
        let pages = with_session(handle, |s| Ok(s.document.page_count())).expect("still there");
        assert_eq!(pages, 2);
        remove(handle);
    }

    #[test]
    fn a_handle_resolves_to_its_own_document() {
        let a = insert_fake(3);
        let b = insert_fake(7);

        let a_pages = with_session(a, |s| Ok(s.document.page_count())).unwrap();
        let b_pages = with_session(b, |s| Ok(s.document.page_count())).unwrap();

        assert_eq!(a_pages, 3);
        assert_eq!(b_pages, 7);

        remove(a);
        remove(b);
    }

    #[test]
    fn using_a_closed_handle_is_an_error_not_a_wrong_document() {
        let handle = insert_fake(1);
        assert!(remove(handle));

        let result = with_session(handle, |_| Ok(()));
        assert!(matches!(result, Err(PdfError::InvalidHandle(h)) if h == handle));
    }

    /// **A read that must not wait gives up at once while a render holds the lock**, and
    /// works when nothing does. The UI thread reads the lock badges this way on every
    /// frame; waiting was a frozen window for as long as a heavy page took to draw.
    #[test]
    fn a_read_that_does_not_wait_gives_up_while_the_lock_is_held() {
        let handle = insert_fake(1);
        let (taken, got) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            exclusive(|| {
                taken.send(()).ok();
                std::thread::sleep(std::time::Duration::from_millis(300));
            })
        });
        got.recv().expect("the holder never took the lock");
        let started = std::time::Instant::now();
        assert!(try_with_session(handle, |_| Ok(())).is_none(), "it waited for the lock instead of giving up");
        assert!(started.elapsed() < std::time::Duration::from_millis(200), "it waited {:?}", started.elapsed());
        holder.join().expect("holder");

        // Free now — other tests share the lock, so allow for one of them having it.
        let mut answered = None;
        for _ in 0..500 {
            answered = try_with_session(handle, |s| Ok(s.document.page_count()));
            if answered.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(answered, Some(Ok(1))), "{answered:?}");
        remove(handle);
    }

    /// A thread that draws a window says that it waits, so that a render can stop for it, and
    /// takes that back once it has the lock.
    #[test]
    fn a_hurried_thread_asks_for_its_turn_while_it_waits() {
        let handle = insert_fake(1);
        let (taken, got) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            exclusive(|| {
                taken.send(()).ok();
                let from = std::time::Instant::now();
                while !wanted() && from.elapsed() < std::time::Duration::from_secs(10) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                wanted()
            })
        });
        got.recv().expect("the holder never took the lock");
        std::thread::spawn(move || {
            hurry_this_thread();
            with_session(handle, |s| Ok(s.document.page_count())).expect("read");
        })
        .join()
        .expect("the window's thread");
        assert!(holder.join().expect("holder"), "nobody said the window was waiting");
        assert!(!wanted(), "still asking once it had its turn");
        remove(handle);
    }

    #[test]
    fn closing_twice_reports_that_nothing_was_closed() {
        let handle = insert_fake(1);
        assert!(remove(handle));
        assert!(!remove(handle), "the second close must be detectable");
    }

    #[test]
    fn handles_are_never_recycled() {
        // The danger this guards against: close a document, open another, and have
        // a stale Kotlin reference silently address the new one.
        let first = insert_fake(1);
        remove(first);
        let second = insert_fake(1);

        assert_ne!(first, second);
        assert!(with_session(first, |_| Ok(())).is_err());
        remove(second);
    }

    #[test]
    fn out_of_range_pages_are_rejected_with_the_real_page_count() {
        let handle = insert_fake(5);
        let result = with_session(handle, |s| s.document.page(9).map(|_| ()));
        assert!(matches!(
            result,
            Err(PdfError::PageOutOfRange { index: 9, count: 5 })
        ));
        remove(handle);
    }

    #[test]
    fn trimming_caches_frees_memory_without_closing_documents() {
        use crate::render::bitmap::{Bitmap, PixelOrder};
        use crate::render::CacheKey;

        let handle = insert_fake(2);
        with_session(handle, |s| {
            s.cache.put(
                CacheKey::new(0, 1.0, 0),
                Bitmap::new(16, 16, PixelOrder::Rgba).unwrap(),
            );
            Ok(())
        })
        .unwrap();

        trim_caches();

        let (entries, still_open) =
            with_session(handle, |s| Ok((s.cache.len(), s.document.page_count()))).unwrap();
        assert_eq!(entries, 0, "cached rasters were released");
        assert_eq!(still_open, 2, "the document itself stayed open");

        remove(handle);
    }
}
