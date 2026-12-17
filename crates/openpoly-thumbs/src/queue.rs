use crate::cache::{ThumbCache, ThumbError};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub type Completion = Arc<dyn Fn(PathBuf, Result<PathBuf, ThumbError>) + Send + Sync>;

struct Pending {
    stack: Vec<(PathBuf, u32)>,
    queued: HashSet<PathBuf>,
}

/// LIFO thumbnail requests on a rayon pool of `max(1, cores/2)` threads:
/// the most recent request (latest scroll position) is decoded first.
pub struct ThumbQueue {
    cache: Arc<ThumbCache>,
    pool: rayon::ThreadPool,
    pending: Arc<Mutex<Pending>>,
    done: Completion,
}

impl ThumbQueue {
    pub fn new(cache: Arc<ThumbCache>, done: Completion) -> Self {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads((cores / 2).max(1))
            .thread_name(|i| format!("thumbs-{i}"))
            .build()
            .expect("thumbnail pool");
        Self { cache, pool, pending: Arc::new(Mutex::new(Pending { stack: Vec::new(), queued: HashSet::new() })), done }
    }

    pub fn request(&self, src: PathBuf, size: u32) {
        {
            let mut p = self.pending.lock().unwrap();
            if !p.queued.insert(src.clone()) {
                return;
            }
            p.stack.push((src, size));
        }
        let pending = self.pending.clone();
        let cache = self.cache.clone();
        let done = self.done.clone();
        self.pool.spawn(move || {
            let Some((src, size)) = pending.lock().unwrap().stack.pop() else { return };
            let result = cache.get_or_create(&src, size);
            pending.lock().unwrap().queued.remove(&src);
            done(src, result);
        });
    }

    /// Drops requests that have not started (e.g. cards scrolled away).
    pub fn clear_pending(&self) {
        let mut p = self.pending.lock().unwrap();
        let stale: Vec<PathBuf> = p.stack.drain(..).map(|(s, _)| s).collect();
        for s in stale {
            p.queued.remove(&s);
        }
    }
}
