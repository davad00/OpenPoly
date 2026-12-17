//! File watcher: `notify` per library root plus a quiet-window coalescer.

use crossbeam_channel::{Receiver, Sender, unbounded};
use notify::{RecursiveMode, Watcher as _};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Flushes a batch once no event arrived for `quiet`, or `cap` after the
/// first event of the batch. Time is passed in, so tests drive a fake clock.
#[derive(Debug)]
pub struct Coalescer {
    quiet: Duration,
    cap: Duration,
    first: Option<Instant>,
    last: Option<Instant>,
    paths: BTreeSet<PathBuf>,
}

impl Coalescer {
    pub fn new(quiet: Duration, cap: Duration) -> Self {
        Self { quiet, cap, first: None, last: None, paths: BTreeSet::new() }
    }

    pub fn push(&mut self, path: PathBuf, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
        self.paths.insert(path);
    }

    /// The batch, if it is due at `now`.
    pub fn poll(&mut self, now: Instant) -> Option<Vec<PathBuf>> {
        let (first, last) = (self.first?, self.last?);
        if now.duration_since(last) >= self.quiet || now.duration_since(first) >= self.cap {
            self.first = None;
            self.last = None;
            return Some(std::mem::take(&mut self.paths).into_iter().collect());
        }
        None
    }
}

/// Directory affected by an event path: itself if a folder, else its parent.
fn affected_dir(path: &Path) -> PathBuf {
    if path.is_dir() { path.to_path_buf() } else { path.parent().unwrap_or(path).to_path_buf() }
}

/// Watches library roots and hands coalesced batches of directories to `sink`.
pub struct Watcher {
    inner: Option<notify::RecommendedWatcher>,
    stop: Sender<()>,
}

impl Watcher {
    pub fn start(
        roots: &[PathBuf],
        quiet: Duration,
        cap: Duration,
        tick: Duration,
        sink: impl Fn(Vec<PathBuf>) + Send + 'static,
    ) -> Self {
        let (tx, rx): (Sender<PathBuf>, Receiver<PathBuf>) = unbounded();
        let (stop, stop_rx) = unbounded::<()>();
        let inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(ev) => {
                for p in ev.paths {
                    let _ = tx.send(p);
                }
            }
            Err(err) => tracing::warn!("file watcher error: {err}"),
        });
        let inner = match inner {
            Ok(mut w) => {
                for root in roots {
                    if let Err(err) = w.watch(root, RecursiveMode::Recursive) {
                        tracing::warn!("cannot watch {}: {err}", root.display());
                    }
                }
                Some(w)
            }
            Err(err) => {
                tracing::warn!("file watcher unavailable: {err}");
                None
            }
        };
        std::thread::Builder::new()
            .name("watcher".into())
            .spawn(move || {
                let mut c = Coalescer::new(quiet, cap);
                loop {
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    match rx.recv_timeout(tick) {
                        Ok(p) => c.push(affected_dir(&p), Instant::now()),
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    }
                    while let Ok(p) = rx.try_recv() {
                        c.push(affected_dir(&p), Instant::now());
                    }
                    if let Some(batch) = c.poll(Instant::now()) {
                        sink(batch);
                    }
                }
            })
            .expect("spawn watcher thread");
        Self { inner, stop }
    }

    pub fn watch(&mut self, root: &Path) {
        if let Some(w) = &mut self.inner {
            if let Err(err) = w.watch(root, RecursiveMode::Recursive) {
                tracing::warn!("cannot watch {}: {err}", root.display());
            }
        }
    }

    pub fn unwatch(&mut self, root: &Path) {
        if let Some(w) = &mut self.inner {
            let _ = w.unwatch(root);
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        self.inner.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescer_quiet_window_and_cap() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut c = Coalescer::new(s(2), s(30));
        assert_eq!(c.poll(t0), None);
        c.push("a".into(), t0);
        c.push("b".into(), t0 + s(1));
        c.push("a".into(), t0 + s(1));
        assert_eq!(c.poll(t0 + s(2)), None);
        assert_eq!(c.poll(t0 + s(3)), Some(vec![PathBuf::from("a"), PathBuf::from("b")]));
        assert_eq!(c.poll(t0 + s(10)), None);
        // A steady stream of events is flushed by the starvation cap.
        let t1 = t0 + s(100);
        for i in 0..40 {
            c.push(format!("p{i}").into(), t1 + s(i));
            if let Some(batch) = c.poll(t1 + s(i)) {
                assert_eq!(i, 30);
                assert_eq!(batch.len(), 31);
                return;
            }
        }
        panic!("starvation cap never fired");
    }
}
