//! Cancellation and completion ownership for lane startups, including scheduled retries.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{Notify, watch};

use super::Lanes;
use crate::host::{Control as _, Runtime};
use crate::worker::Place;

#[derive(Default)]
pub(super) struct Starts {
    pub(super) stopping: AtomicBool,
    active: Mutex<HashMap<String, (String, watch::Sender<bool>)>>,
    /// From admission (before thread creation) until the live session takes over.
    pending: Mutex<HashMap<Arc<str>, Place>>,
    finished: Notify,
}

pub(super) struct Slot<'a> {
    starts: &'a Starts,
    key: Arc<str>,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.starts
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl<R: Runtime> Lanes<R> {
    /// Check and claim under one lock. A probe has no key and claims nothing. Count the
    /// union by key: an owner restart replaces a live session, and a successful start
    /// publishes its session before dropping its slot.
    pub(super) fn reserve_slot(
        &self,
        key: Option<&str>,
        place: Place,
        check: impl FnOnce(usize) -> Result<(), String>,
    ) -> Result<Option<Slot<'_>>, String> {
        let mut pending = self
            .starts
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = key
            && pending.contains_key(key)
        {
            return Err(format!("busy: lane {key} is already starting"));
        }
        let live = self
            .live_map()
            .iter()
            .filter(|(key, s)| {
                !pending.contains_key(key.as_str()) && s.alive() && s.place() == place
            })
            .count();
        check(live + pending.values().filter(|p| **p == place).count())?;
        Ok(key.map(|key| {
            let key = Arc::<str>::from(key);
            pending.insert(Arc::clone(&key), place);
            Slot {
                starts: &self.starts,
                key,
            }
        }))
    }
}

pub(super) struct Starting<'a> {
    starts: &'a Starts,
    key: String,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        self.starts
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
        self.starts.finished.notify_waiters();
    }
}

impl Starts {
    pub(super) fn enter(
        &self,
        key: &str,
        run: &str,
    ) -> Result<(Starting<'_>, watch::Receiver<bool>), String> {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopping.load(Ordering::Acquire) {
            return Err("the hub is stopping; work session startup is held".into());
        }
        if active.contains_key(key) {
            return Err("another startup still owns this work session".into());
        }
        let (send, receive) = watch::channel(false);
        active.insert(key.to_string(), (run.to_string(), send));
        Ok((
            Starting {
                starts: self,
                key: key.to_string(),
            },
            receive,
        ))
    }

    pub(super) fn cancel(&self, key: &str, run: Option<&str>) {
        if let Some((_, send)) = self
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .filter(|(current, _)| run.is_none_or(|run| run == current))
        {
            send.send_replace(true);
        }
    }

    pub(super) async fn cancel_all(&self) {
        self.stopping.store(true, Ordering::Release);
        {
            let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            for (_, send) in active.values() {
                send.send_replace(true);
            }
        }
        self.wait(None).await;
    }

    pub(super) async fn wait(&self, key: Option<&str>) {
        loop {
            // Register before checking so the last guard's completion cannot be missed.
            let finished = self.finished.notified();
            tokio::pin!(finished);
            finished.as_mut().enable();
            let done = {
                let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
                key.map_or_else(|| active.is_empty(), |key| !active.contains_key(key))
            };
            if done {
                return;
            }
            finished.await;
        }
    }
}
