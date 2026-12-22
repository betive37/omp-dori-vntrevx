//! Link a work commitment to each named lane and check each trigger independently.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::{
    CoordWrite, Doc, Kept, PROMISE, PostedPart, Schedule, Step, Store, UNKNOWN_WAIT_MS, WATCH_MS,
    WorkRun, lane_words, named, origin_id, put, replace, when,
};
use crate::relay::pipeline::promise_outbox;
use crate::store::relay::PROGRESS_SUFFIX;

/// Keep the word set from the whole masked answer, not the clipped sentence shown in a wake.
/// `seen` survives the consumption of individual watches, including across a restart.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Find {
    words: Vec<String>,
    explicit: bool,
    seen: BTreeSet<String>,
}

impl Find {
    fn new(text: &str) -> Self {
        let words = lane_words(text).collect::<BTreeSet<_>>();
        Self {
            words: words.into_iter().map(str::to_owned).collect(),
            explicit: false,
            seen: BTreeSet::new(),
        }
    }

    pub(super) fn linked(&self) -> bool {
        !self.seen.is_empty()
    }

    async fn discover(
        &mut self,
        store: &Store,
        post: &PostedPart,
        said: &str,
    ) -> Result<Vec<(String, String)>, String> {
        if self.explicit && self.words.is_empty() {
            return Ok(Vec::new());
        }
        let since = post.at_ms;
        let until = since.saturating_add(WATCH_MS);
        let origin = (!self.explicit).then(|| origin_id(&post.relay, &post.room, &post.message));
        let thread = (!self.linked()).then(|| format!("{}:{}", post.relay, post.destination));
        let words = std::mem::take(&mut self.words);
        let (words, explicit, lanes) = store
            .read(move |r| {
                let named = r.named_lanes(&words, since, until)?;
                if named.is_empty()
                    && let Some(origin) = origin
                {
                    let inferred = r.inferred_lanes(&origin, thread.as_deref(), since, until)?;
                    return Ok((words, false, inferred));
                }
                Ok((words, true, named))
            })
            .await
            .map_err(|e| e.to_string())?;
        self.words = words;
        self.explicit = explicit;
        let mut watches = Vec::new();
        let before = self.seen.len();
        for (key, run) in lanes {
            if self.seen.contains(&key) {
                continue;
            }
            self.seen.insert(key.clone());
            let watch = Schedule::When {
                key: Some(key),
                told: false,
                run: Some(run),
                find: None,
            };
            if let Some(watch) = put(store, &Kept::new(post, said, watch)).await? {
                watches.push(watch);
            }
        }
        if explicit && self.seen.len() != before {
            self.words.retain(|word| !self.seen.contains(word));
        }
        Ok(watches)
    }
}

pub(super) async fn register(
    store: &Store,
    post: &PostedPart,
    text: &str,
    said: &str,
    watches: &mut Vec<(String, String)>,
) -> Result<Schedule, String> {
    let mut find = Find::new(text);
    watches.extend(find.discover(store, post, said).await?);
    Ok(Schedule::When {
        key: None,
        told: find.linked(),
        run: None,
        find: Some(find),
    })
}

/// Save newly linked watches before recording their keys, and record the keys before firing.
/// A crash before the latter can only repeat a `put`, which skips existing or newer watches.
pub(super) async fn resolved(store: &Store) -> Result<Vec<(Doc, Kept)>, String> {
    loop {
        let docs = store
            .read(|r| r.coord_all(PROMISE))
            .await
            .map_err(|e| e.to_string())?;
        let mut active = Vec::new();
        let mut rebound = false;
        let mut latest = HashMap::new();
        for doc in docs {
            let Ok(mut kept) = serde_json::from_str::<Kept>(&doc.body) else {
                replace(store, PROMISE, doc, None).await?;
                continue;
            };
            if let Schedule::When {
                key: None,
                told,
                find,
                ..
            } = &mut kept.watch
            {
                // Older unbound watches predate the word set.
                let find = find.get_or_insert_with(|| Find::new(&kept.said));
                let before = (find.seen.len(), find.explicit);
                for (id, doc) in find.discover(store, &kept.anchor, &kept.said).await? {
                    store
                        .coord(CoordWrite::Put {
                            kind: PROMISE.into(),
                            id,
                            doc,
                            expect: None,
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                }
                if before != (find.seen.len(), find.explicit) {
                    *told = true;
                    replace(store, PROMISE, doc, Some(&kept)).await?;
                    rebound = true;
                    continue;
                }
            }
            if let Schedule::When {
                find: Some(find), ..
            } = &kept.watch
            {
                for key in &find.seen {
                    let mark = latest
                        .entry(format!("{}:{key}", kept.base_id()))
                        .or_insert(kept.anchor.id);
                    *mark = (*mark).max(kept.anchor.id);
                }
            }
            active.push((doc, kept));
        }
        if !rebound {
            // An older classifier may finish after a renewal has already been discharged.
            for (doc, _) in active.extract_if(.., |(_, kept)| {
                kept.work_key().is_some_and(|key| {
                    latest
                        .get(&format!("{}:{key}", kept.base_id()))
                        .is_some_and(|id| *id > kept.anchor.id)
                })
            }) {
                replace(store, PROMISE, doc, None).await?;
            }
            return Ok(active);
        }
    }
}

/// A due event consumes its one-off watch atomically. A post bound to any such occurrence
/// therefore belongs to a *different* obligation, even if it mentions this lane too.
pub(super) async fn answered(
    store: &Store,
    post: &PostedPart,
    trigger: Option<(&str, i64)>,
) -> Result<bool, String> {
    let post = post.clone();
    let lane = trigger.map(|(key, _)| key.to_owned());
    let since = trigger.map(|(_, at)| at);
    store
        .read(move |r| {
            r.followed_answer(&post, since, |suffix, text| {
                if promise_outbox(suffix) || suffix.starts_with(PROGRESS_SUFFIX) {
                    return Ok(false);
                }
                let Some(key) = lane.as_deref() else {
                    return Ok(true);
                };
                // A summary mentioning both finished and pending lanes cannot settle either by
                // inference. The lead can answer each due occurrence with its own ID.
                if !named(text, key) {
                    return Ok(false);
                }
                let keys = r.named_lanes(
                    &lane_words(text).collect::<Vec<_>>(),
                    post.at_ms,
                    post.at_ms.saturating_add(WATCH_MS),
                )?;
                Ok(matches!(keys.as_slice(), [(only, _)] if only == key))
            })
        })
        .await
        .map_err(|e| e.to_string())
}

pub(super) async fn step(
    store: &Store,
    post: &PostedPart,
    key: Option<&str>,
    run: Option<&WorkRun>,
    told: &mut bool,
    now: i64,
) -> Result<Step, String> {
    let expired = now.saturating_sub(post.at_ms) >= WATCH_MS;
    let Some(lane) = key else {
        if expired {
            return Ok(Step::Done);
        }
        if *told || now.saturating_sub(post.at_ms) < UNKNOWN_WAIT_MS {
            return Ok(Step::Wait);
        }
        *told = true;
        return Ok(if answered(store, post, None).await? {
            Step::Save
        } else {
            Step::Wake {
                why: "no work session linked yet and no follow-up to this request for an hour"
                    .into(),
                again: true,
                slot: "when:check".into(),
            }
        });
    };
    let since = post.at_ms;
    let k = lane.to_owned();
    let run = run.cloned();
    let trigger = store
        .read(move |r| r.work_end_after(&k, run.as_ref(), since, since.saturating_add(WATCH_MS)))
        .await
        .map_err(|e| e.to_string())?;
    if let Some((at, how)) = trigger.filter(|(at, _)| *at <= now) {
        return Ok(if answered(store, post, Some((lane, at))).await? {
            Step::Done
        } else {
            Step::Wake {
                why: format!(
                    "work session {lane}: {how} at {}, with no follow-up",
                    when(at)
                ),
                again: false,
                slot: format!("when:report:{lane}"),
            }
        });
    }
    Ok(if expired { Step::Done } else { Step::Wait })
}
