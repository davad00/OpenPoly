//! Background work helpers: `run_backend` (background thread + UI update)
//! and the thumbnail loader (visible ids only, newest request first).

use gpui::{AppContext, Context, Task};
use openpoly_server::Backend;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::workspace::Workspace;

/// Runs `f` on the background executor, then `done` on the UI thread. The
/// returned task cancels the update when dropped, so storing it in a field
/// makes a newer request replace a stale one.
pub fn run_backend<R: Send + 'static>(
    backend: &Backend,
    cx: &mut Context<Workspace>,
    f: impl FnOnce(&Backend) -> R + Send + 'static,
    done: impl FnOnce(&mut Workspace, R, &mut Context<Workspace>) + 'static,
) -> Task<()> {
    let backend = backend.clone();
    let task = cx.background_spawn(async move { f(&backend) });
    cx.spawn(async move |this, cx| {
        let r = task.await;
        let _ = this.update(cx, |this, cx| {
            done(this, r, cx);
            cx.notify();
        });
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum ThumbState {
    Pending,
    Ready(PathBuf),
    Failed,
}

pub const MAX_THUMB_WORKERS: usize = 4;

#[derive(Default)]
pub struct ThumbLoader {
    states: HashMap<(String, u32), ThumbState>,
    stack: Vec<(String, u32)>,
    active: usize,
}

impl ThumbLoader {
    /// Forget everything (after a reset or a setting change).
    pub fn clear(&mut self) {
        self.states.clear();
        self.stack.clear();
    }
    /// Drop queued requests that are no longer visible.
    pub fn clear_pending(&mut self) {
        for key in self.stack.drain(..) {
            self.states.remove(&key);
        }
    }
}

impl Workspace {
    /// Returns the thumbnail state for `src`, queuing it when unknown.
    pub fn thumb(&mut self, src: &str, size: u32, cx: &mut Context<Self>) -> ThumbState {
        if src.is_empty() {
            return ThumbState::Failed;
        }
        let key = (src.to_string(), size);
        if let Some(s) = self.thumbs.states.get(&key) {
            return s.clone();
        }
        self.thumbs.states.insert(key.clone(), ThumbState::Pending);
        self.thumbs.stack.push(key);
        self.pump_thumbs(cx);
        ThumbState::Pending
    }

    fn pump_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.thumbs.active < MAX_THUMB_WORKERS {
            // LIFO: the most recently requested (visible) thumbnail first.
            let Some(key) = self.thumbs.stack.pop() else { break };
            self.thumbs.active += 1;
            let cache = self.backend.thumbs().clone();
            let (src, size) = key.clone();
            let task = cx.background_spawn(async move { cache.get_or_create(std::path::Path::new(&src), size) });
            cx.spawn(async move |this, cx| {
                let r = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.thumbs.active -= 1;
                    let state = match r {
                        Ok(p) => ThumbState::Ready(p),
                        Err(err) => {
                            tracing::debug!("thumbnail failed for {}: {err}", key.0);
                            ThumbState::Failed
                        }
                    };
                    this.thumbs.states.insert(key, state);
                    this.pump_thumbs(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }
}
