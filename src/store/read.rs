//! Typed reads over a read-only connection.

use rusqlite::{Connection, OptionalExtension, Row, params};
use tokio::sync::oneshot;

use super::{DeliveryAttempt, EventRecord, EventSummary, FollowPage, JobRow, RunRecord};

#[cfg(test)]
mod delivery_tests;

pub(crate) const JOB_COLUMNS: &str =
    "name, kind, trigger, held, consumed, needs_ack, next_due_ms, skipped, created_ms";
pub(crate) const RUN_COLUMNS: &str = "id, job, dry, scheduled_ms, started_ms, pid, ended_ms, exit_code, signal, \
     timed_out, state, outcome, stdout_path, stderr_path, bytes, output_hash, kept";
const EVENT_COLUMNS: &str =
    "id, at_ms, job, subject, kind, severity, text, body, body_path, urgent, dry";
const AFTER_ID: &str = "WHERE id > ?1 ORDER BY id LIMIT ?2";
const SINCE_TIME: &str = "WHERE at_ms >= ?1 ORDER BY id LIMIT ?2";
// Unary + keeps SQLite from walking the table to satisfy the inner ORDER BY. Sort only
// IDs from the covering time index, then fetch the limited page in stream order.
const SPARSE_TIME: &str = "WHERE id IN (SELECT id FROM events WHERE at_ms >= ?1 \
     ORDER BY +id LIMIT ?2) ORDER BY id";
// The oldest matching ID comes from the covering time index (unary + again, so SQLite scans
// matching entries rather than walking the table). Every match has an ID at or above it, so
// reapplying the time filter from there selects exactly the matches, in any clock order.
const SEEK_TIME: &str = "WHERE id >= (SELECT MIN(+id) FROM events INDEXED BY events_at \
     WHERE at_ms >= ?1) AND at_ms >= ?1 ORDER BY id LIMIT ?2";

// The states are disjoint. Merge the two ordered partial indexes with one page limit,
// rather than walking past every settled destination in the primary key.
const WAITING_DELIVERIES: &str = "SELECT event_id, destination, 0 AS uncertain, retry_done, attempted_ms, NULL \
     FROM event_deliveries WHERE state = 'waiting' \
     UNION ALL \
     SELECT event_id, destination, 1, retry_done, attempted_ms, detail \
     FROM event_deliveries WHERE state = 'uncertain' AND retry_done = 0 \
     ORDER BY event_id, destination LIMIT ?1";

/// The router and followers release the read snapshot before awaiting a delivery. Bound the
/// batch by payload as well as rows, so a slow reader cannot pin hundreds of large bodies.
const BATCH_ROWS: u32 = 256;
const BATCH_BYTES: usize = 1024 * 1024;
/// Each follower may hold the page being sent and one speculative read,
/// plus the row that crossed each byte threshold.
const REPLAY_BYTES: usize = BATCH_BYTES / 8;

pub(crate) struct EventBatch {
    pub(crate) events: Vec<EventRecord>,
    /// Includes rows skipped by the router. A page of skipped rows must still advance.
    pub(crate) through: Option<i64>,
    /// Another read is needed before waiting for a wake-up.
    pub(crate) full: bool,
}

fn event_batch(
    mut rows: rusqlite::Rows<'_>,
    byte_limit: usize,
    mut first: Option<oneshot::Sender<EventRecord>>,
    mut spare: Vec<String>,
) -> rusqlite::Result<EventBatch> {
    let mut batch = EventBatch {
        events: Vec::new(),
        through: None,
        full: false,
    };
    let mut bytes = 0;
    let mut scanned = 0;
    while let Some(row) = rows.next()? {
        scanned += 1;
        // at_ms is NOT NULL except for the unmatched side of the router's left join.
        if matches!(row.get_ref(1)?, rusqlite::types::ValueRef::Null) {
            batch.through = Some(row.get(0)?);
        } else {
            let event = if spare.is_empty() {
                event_from_row(row)?
            } else {
                let body = row.get_ref(7)?.as_str_or_null()?.map(|text| {
                    // Don't carry a large allocation forward on a page of short rows.
                    if let Some(mut buf) = spare.pop_if(|buf| {
                        text.len() <= buf.capacity() && buf.capacity() <= 2 * text.len()
                    }) {
                        text.clone_into(&mut buf);
                        buf
                    } else {
                        text.to_owned()
                    }
                });
                event_with_body(row, body)?
            };
            batch.through = Some(event.id);
            bytes += event.job.len()
                + event.subject.len()
                + event.kind.len()
                + event.severity.len()
                + event.text.len()
                + event.body.as_ref().map_or(0, String::len)
                + event.body_path.as_ref().map_or(0, String::len)
                + event.fields.as_ref().map_or(0, String::len);
            // Count the head against the page and cursor even though it is
            // already in flight. Yield the warm reader after one large head.
            if let Some(head) = first.take() {
                if head.send(event).is_err() || bytes >= REPLAY_BYTES / 4 {
                    batch.full = true;
                    break;
                }
            } else {
                batch.events.push(event);
            }
        }
        // Include the crossing row: even a single large event advances the cursor, and the
        // next page never has to read that body a second time.
        if scanned == BATCH_ROWS || bytes >= byte_limit {
            batch.full = true;
            break;
        }
    }
    Ok(batch)
}

/// A pooled read-only connection with the store's queries.
pub(crate) struct Reads(pub(crate) Connection);

pub(crate) fn job_from_row(r: &Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        name: r.get(0)?,
        kind: r.get(1)?,
        trigger: r.get(2)?,
        held: r.get(3)?,
        consumed: r.get(4)?,
        needs_ack: r.get(5)?,
        next_due_ms: r.get(6)?,
        skipped: r.get(7)?,
        created_ms: r.get(8)?,
    })
}

pub(crate) fn run_from_row(r: &Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        id: r.get(0)?,
        job: r.get(1)?,
        dry: r.get(2)?,
        scheduled_ms: r.get(3)?,
        started_ms: r.get(4)?,
        pid: r.get(5)?,
        ended_ms: r.get(6)?,
        exit_code: r.get(7)?,
        signal: r.get(8)?,
        timed_out: r.get(9)?,
        state: r.get(10)?,
        outcome: r.get(11)?,
        stdout_path: r.get(12)?,
        stderr_path: r.get(13)?,
        bytes: r.get(14)?,
        output_hash: r.get(15)?,
        kept: r.get(16)?,
    })
}

fn event_from_row(r: &Row<'_>) -> rusqlite::Result<EventRecord> {
    event_with_body(r, r.get(7)?)
}

fn event_with_body(r: &Row<'_>, body: Option<String>) -> rusqlite::Result<EventRecord> {
    Ok(EventRecord {
        id: r.get(0)?,
        at_ms: r.get(1)?,
        job: r.get(2)?,
        subject: r.get(3)?,
        kind: r.get(4)?,
        severity: r.get(5)?,
        text: r.get(6)?,
        body,
        body_path: r.get(8)?,
        urgent: r.get(9)?,
        dry: r.get(10)?,
        fields: r.get(11)?,
    })
}

impl Reads {
    pub(crate) fn model_change(&self, key: &str) -> rusqlite::Result<Option<(String, String)>> {
        self.0
            .query_row(
                "SELECT id, payload FROM model_changes WHERE key = ?1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    }

    /// A consistent copy of the whole store at `path` through SQLite's online backup, for the home
    /// backup (owner decision 16): never the live file, its WAL or its journal.
    pub(crate) fn snapshot_into(&self, path: &std::path::Path) -> rusqlite::Result<()> {
        self.0.backup(
            rusqlite::MAIN_DB,
            path,
            None::<fn(rusqlite::backup::Progress)>,
        )
    }

    /// Full records for tests of the stored stream, including dry events and private fields.
    #[cfg(test)]
    pub(crate) fn events_after(
        &self,
        after: i64,
        limit: u32,
    ) -> rusqlite::Result<Vec<EventRecord>> {
        let mut stmt = self.0.prepare_cached(&format!(
            "SELECT {EVENT_COLUMNS}, fields FROM events {AFTER_ID}"
        ))?;
        stmt.query_map(params![after, limit], event_from_row)?
            .collect()
    }

    /// Keep the cursor of every row but fetch payloads only for non-dry candidates. A single
    /// statement keeps both sides on the same snapshot across concurrent commits and pruning.
    pub(crate) fn route_batch(&self, after: i64, kinds: &str) -> rusqlite::Result<EventBatch> {
        let mut stmt = self.0.prepare_cached(
            "SELECT p.id, e.at_ms, e.job, e.subject, e.kind, e.severity, e.text, e.body, \
             e.body_path, e.urgent, e.dry, e.fields FROM events p LEFT JOIN events e \
             ON e.id = p.id AND p.dry = 0 AND p.kind IN (SELECT value FROM json_each(?2)) \
             WHERE p.id > ?1 ORDER BY p.id",
        )?;
        event_batch(
            stmt.query(params![after, kinds])?,
            BATCH_BYTES,
            None,
            Vec::new(),
        )
    }

    /// Each followed event gets its own frame; private fields never go on the wire.
    pub(crate) fn follow_batch(
        &self,
        after: i64,
        page: FollowPage,
    ) -> rusqlite::Result<EventBatch> {
        // A redundant LIMIT makes SQLite recompile this cached statement on every execution.
        let mut stmt = self.0.prepare_cached(
            "SELECT id, at_ms, job, subject, kind, severity, text, body, body_path, urgent, dry, \
             NULL FROM events WHERE id > ?1 ORDER BY id",
        )?;
        let (budget, first, spare) = match page {
            FollowPage::Start(head) => (REPLAY_BYTES / 2, Some(head), Vec::new()),
            FollowPage::FirstLookahead(spare) => (REPLAY_BYTES / 2, None, spare),
            FollowPage::Steady(spare) => (REPLAY_BYTES, None, spare),
        };
        event_batch(stmt.query([after])?, budget, first, spare)
    }

    /// Stream by ID if there are few old rows to skip or the head is dense. Sort IDs if the
    /// result is small. A large result is scanned by ID if matches are dense an eighth of the
    /// way into the IDs, else read from its oldest matching ID. No plan assumes timestamps
    /// increase with ID; the probe picks only the cost, never which rows match.
    fn since_time<T>(
        &self,
        at_ms: i64,
        read: impl FnOnce(&str) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        // Sorting IDs costs more than a short scan. Probe the covering index only up to
        // the crossover, without fetching payloads or counting the entire history.
        let mut probe = self.0.prepare_cached(
            "SELECT CASE \
             WHEN NOT EXISTS(SELECT 1 FROM events WHERE at_ms < ?1 LIMIT 1 OFFSET 127) THEN 1 \
             WHEN (SELECT sum(at_ms >= ?1) FROM \
             (SELECT at_ms FROM events ORDER BY id LIMIT 8)) >= 4 THEN 1 \
             WHEN NOT EXISTS(SELECT 1 FROM events WHERE at_ms >= ?1 LIMIT 1 OFFSET 2048) THEN 0 \
             WHEN (SELECT sum(at_ms >= ?1) FROM (SELECT at_ms FROM events WHERE id >= \
             (SELECT MIN(id) FROM events) + ((SELECT MAX(id) FROM events) - \
             (SELECT MIN(id) FROM events)) / 8 ORDER BY id LIMIT 8)) >= 4 THEN 1 \
             ELSE 2 END",
        )?;
        // Keep the probe row active so the selected query sees the same snapshot.
        probe.query_row([at_ms], |row| {
            read(match row.get::<_, i64>(0)? {
                0 => SPARSE_TIME,
                1 => SINCE_TIME,
                _ => SEEK_TIME,
            })
        })
    }

    /// The away digest lists event previews in ID order, never bodies or submission proof.
    pub(crate) fn event_summaries_since(
        &self,
        at_ms: i64,
        limit: u32,
    ) -> rusqlite::Result<Vec<EventSummary>> {
        self.since_time(at_ms, |selection| {
            let mut stmt = self.0.prepare_cached(&format!(
                "SELECT at_ms, kind, severity, text FROM events {selection}"
            ))?;
            stmt.query_map(params![at_ms, limit], |r| {
                Ok(EventSummary {
                    at_ms: r.get(0)?,
                    kind: r.get(1)?,
                    severity: r.get(2)?,
                    text: r.get(3)?,
                })
            })?
            .collect()
        })
    }

    /// Control-socket events, in ID order. Stop at the first event that does not fit and return
    /// the `after` cursor for omitted events, without loading the rest of their bodies.
    pub(crate) fn event_page(
        &self,
        after: Option<i64>,
        since_ms: Option<i64>,
        limit: u32,
        fits: impl FnMut(&EventRecord) -> bool,
    ) -> rusqlite::Result<(Vec<EventRecord>, Option<i64>)> {
        let page = |selection: &str| self.selected_page(selection, after.or(since_ms), limit, fits);
        match (after, since_ms) {
            (Some(_), _) => page(AFTER_ID),
            (None, Some(ms)) => self.since_time(ms, page),
            (None, None) => page("ORDER BY id DESC LIMIT ?1"),
        }
    }

    fn selected_page(
        &self,
        selection: &str,
        cursor: Option<i64>,
        limit: u32,
        mut fits: impl FnMut(&EventRecord) -> bool,
    ) -> rusqlite::Result<(Vec<EventRecord>, Option<i64>)> {
        // `fields` is never serialized. Leave large proofs in SQLite until `events.body`.
        let mut stmt = self.0.prepare_cached(&format!(
            "SELECT {EVENT_COLUMNS}, NULL FROM events {selection}"
        ))?;
        let mut rows = match cursor {
            Some(start) => stmt.query(params![start, limit])?,
            None => stmt.query([limit])?,
        };
        let mut events = Vec::new();
        let mut more = None;
        while let Some(row) = rows.next()? {
            let event = event_from_row(row)?;
            if fits(&event) {
                events.push(event);
                continue;
            }
            more = if cursor.is_some() {
                events.last().map(|e| e.id)
            } else {
                // Replay the selected range from its oldest ID. IDs can have gaps. Keep `rows`
                // active so this ID-only query sees the same snapshot even across a prune.
                let oldest: i64 = self
                    .0
                    .prepare_cached(
                        "SELECT MIN(id) FROM (SELECT id FROM events ORDER BY id DESC LIMIT ?1)",
                    )?
                    .query_row([limit], |r| r.get(0))?;
                Some(oldest - 1)
            };
            break;
        }
        if cursor.is_none() {
            events.reverse();
        }
        Ok((events, more))
    }

    /// The room recorded by the due event that named the answer ID for this owner message (empty
    /// for a timer's, which names none), or `None` when no such event exists. Only events since
    /// the timer was set or the promising answer posted are read.
    pub(crate) fn answer_occurrence(
        &self,
        kind: crate::jobs::event::EventKind,
        since_ms: i64,
        subject: Option<&str>,
        id: &str,
        reference: &str,
    ) -> rusqlite::Result<Option<String>> {
        self.0
            .prepare_cached(
                "SELECT COALESCE(json_extract(fields, '$.room'), '') FROM events WHERE at_ms >= ?1 AND kind = ?2 \
                 AND (?3 IS NULL OR subject = ?3) \
                 AND CASE WHEN json_valid(fields) THEN json_extract(fields, '$.id') = ?4 \
                 AND json_extract(fields, '$.answers') = ?5 END LIMIT 1",
            )?
            .query_row(
                params![since_ms, kind.name(), subject, id, reference],
                |r| r.get::<_, String>(0),
            )
            .optional()
    }

    /// Reports name their run. Lifecycle notices name only the key, so stop at a reopen
    /// and never treat the replacement's close as the end of the promised run.
    pub(crate) fn work_end_after(
        &self,
        key: &str,
        run: Option<&super::promise::WorkRun>,
        since: i64,
        until: i64,
    ) -> rusqlite::Result<Option<(i64, String)>> {
        use crate::jobs::event::EventKind;
        self.0
            .prepare_cached(
                "WITH lane AS (SELECT opened_ms, closed_ms, json_extract(record, '$.run_id') AS run \
                     FROM lanes WHERE key = ?1), \
                 bounds AS (SELECT MAX(?2, COALESCE(?4, opened_ms)) AS start, \
                     CASE WHEN ?4 IS NULL OR (opened_ms = ?4 AND run IS ?5) \
                          THEN ?3 ELSE MIN(?3, opened_ms) END AS finish, \
                     CASE WHEN ?4 IS NULL THEN run ELSE ?5 END AS promised FROM lane) \
                 SELECT at_ms, kind FROM ( \
                     SELECT at_ms, kind FROM bounds JOIN events ON subject = ?1 \
                       AND at_ms >= start AND at_ms < finish AND kind IN (?6, ?7) AND NOT dry \
                     UNION ALL \
                     SELECT at_ms, 'work.report' FROM bounds JOIN reports ON key = ?1 \
                       AND at_ms >= start AND at_ms < finish AND (promised IS NULL OR run_id = promised) \
                     UNION ALL \
                     SELECT closed_ms, 'work.closed' FROM lane, bounds \
                       WHERE closed_ms >= start AND closed_ms < finish \
                 ) ORDER BY at_ms LIMIT 1",
            )?
            .query_row(
                params![
                    key,
                    since,
                    until,
                    run.map(|r| r.opened_ms),
                    run.and_then(|r| r.run_id.as_deref()),
                    EventKind::WorkSubmitted.name(),
                    EventKind::WorkEnded.name(),
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    /// Whether Cataly was told that the owner answered decision `key` as asked the time `ask`
    /// names: the told event and the decision's record are written apart, so the event is the
    /// record that it went out.
    pub(crate) fn decision_told(&self, key: &str, ask: &str) -> rusqlite::Result<bool> {
        self.0
            .prepare_cached(
                "SELECT 1 FROM events WHERE kind = ?1 AND subject = ?2 \
                 AND CASE WHEN json_valid(fields) THEN json_extract(fields, '$.ask') = ?3 END \
                 LIMIT 1",
            )?
            .exists(params![
                crate::jobs::event::EventKind::DecisionReplied.name(),
                key,
                ask
            ])
    }

    pub(crate) fn last_event_id(&self) -> rusqlite::Result<i64> {
        self.0
            .query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0))
    }

    pub(crate) fn event(&self, id: i64) -> rusqlite::Result<Option<EventRecord>> {
        self.0
            .query_row(
                &format!("SELECT {EVENT_COLUMNS}, fields FROM events WHERE id = ?1"),
                [id],
                event_from_row,
            )
            .optional()
    }

    /// New destinations and uncertain destinations whose one retry decision is still open.
    pub(crate) fn waiting_deliveries(&self, limit: u32) -> rusqlite::Result<Vec<DeliveryAttempt>> {
        let mut stmt = self.0.prepare_cached(WAITING_DELIVERIES)?;
        stmt.query_map([limit], |r| {
            Ok(DeliveryAttempt {
                event_id: r.get(0)?,
                destination: r.get(1)?,
                uncertain: r.get(2)?,
                retry_done: r.get(3)?,
                attempted_ms: r.get(4)?,
                proof: r.get(5)?,
            })
        })?
        .collect()
    }

    /// Delivery states of one event: (destination, state, detail).
    #[cfg(test)]
    pub(crate) fn deliveries(
        &self,
        event_id: i64,
    ) -> rusqlite::Result<Vec<(String, String, Option<String>)>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT destination, state, detail FROM event_deliveries WHERE event_id = ?1 ORDER BY destination",
        )?;
        stmt.query_map([event_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }

    pub(crate) fn jobs(&self) -> rusqlite::Result<Vec<JobRow>> {
        let mut stmt = self
            .0
            .prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs ORDER BY name"))?;
        stmt.query_map([], job_from_row)?.collect()
    }

    pub(crate) fn job(&self, name: &str) -> rusqlite::Result<Option<JobRow>> {
        self.0
            .prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs WHERE name = ?1"))?
            .query_row([name], job_from_row)
            .optional()
    }

    /// The account a relay's intake state is bound to (Slack: `<workspace>/<account>`).
    pub(crate) fn binding(&self, relay: &str) -> rusqlite::Result<Option<String>> {
        self.0
            .query_row(
                "SELECT account FROM bindings WHERE relay = ?1",
                [relay],
                |r| r.get(0),
            )
            .optional()
    }

    /// Transition memory of one job: (subject, condition) to value.
    pub(crate) fn memory(
        &self,
        job: &str,
        dry: bool,
    ) -> rusqlite::Result<Vec<(String, String, String)>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT subject, condition, value FROM job_memory WHERE job = ?1 AND dry = ?2 ORDER BY subject, condition",
        )?;
        stmt.query_map(params![job, dry], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }

    /// A single transition-memory value, addressed by its primary key.
    pub(crate) fn memory_value(
        &self,
        job: &str,
        subject: &str,
        condition: &str,
        dry: bool,
    ) -> rusqlite::Result<Option<String>> {
        self.0
            .prepare_cached(
                "SELECT value FROM job_memory WHERE job = ?1 AND subject = ?2 AND condition = ?3 AND dry = ?4",
            )?
            .query_row(params![job, subject, condition, dry], |r| r.get(0))
            .optional()
    }

    /// The end of the newest completed live run without an execution error.
    /// A nonzero exit is still a good tick for health: the command ran.
    pub(crate) fn last_good_run(&self, job: &str) -> rusqlite::Result<Option<i64>> {
        self.0
            .prepare_cached(
                "SELECT ended_ms FROM job_runs WHERE job = ?1 AND dry = 0 \
                 AND ended_ms IS NOT NULL AND outcome NOT GLOB 'error*' ORDER BY id DESC LIMIT 1",
            )?
            .query_row([job], |r| r.get(0))
            .optional()
    }

    /// The newest run in the job's (job, id) index range, including dry and unfinished runs.
    pub(crate) fn last_run(&self, job: &str) -> rusqlite::Result<Option<RunRecord>> {
        self.0
            .prepare_cached(&format!(
                "SELECT {RUN_COLUMNS} FROM job_runs WHERE job = ?1 ORDER BY id DESC LIMIT 1"
            ))?
            .query_row([job], run_from_row)
            .optional()
    }

    /// Tests inspect all recorded jobs, including ones absent from the current configuration.
    #[cfg(test)]
    pub(crate) fn last_runs(&self) -> rusqlite::Result<Vec<RunRecord>> {
        let mut stmt = self.0.prepare_cached(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs WHERE id IN (SELECT MAX(id) FROM job_runs GROUP BY job) ORDER BY job"
        ))?;
        stmt.query_map([], run_from_row)?.collect()
    }

    /// Earlier runs of a job that ended badly and still have output on disk.
    pub(crate) fn kept_bad_runs(
        &self,
        job: &str,
        dry: bool,
        before: i64,
    ) -> rusqlite::Result<Vec<RunRecord>> {
        let mut stmt = self.0.prepare_cached(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs WHERE job = ?1 AND dry = ?2 AND id < ?3 AND kept = 1 \
             AND outcome IS NOT NULL AND outcome NOT IN ('succeeded', 'fired') ORDER BY id"
        ))?;
        stmt.query_map(params![job, dry, before], run_from_row)?
            .collect()
    }
}

#[cfg(test)]
mod event_tests {
    use super::{Connection, Reads, SEEK_TIME, SINCE_TIME, SPARSE_TIME};
    use crate::store::{EventRecord, StoreError, schema};
    use rusqlite::params;

    /// `n` events with holes between IDs. The newest `matching` have tied, unordered times
    /// from 10 to 12; the rest have times below 10, also out of order.
    fn late(n: i64, matching: i64) -> Vec<(i64, i64)> {
        (1..=n)
            .map(|i| {
                (
                    3 * i + i / 7,
                    if i > n - matching { 10 + i % 3 } else { i % 5 },
                )
            })
            .collect()
    }

    fn insert(db: &mut Connection, rows: &[(i64, i64)]) -> Result<(), StoreError> {
        let tx = db.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO events (id, at_ms, job, subject, kind, severity, text, body, urgent, dry)
                 VALUES (?1, ?2, 'j', 'j', 'run.done', 'info', 'event '||?1, 'body '||?1, 0, ?1 % 2)",
            )?;
            for &(id, at_ms) in rows {
                stmt.execute(params![id, at_ms])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every stored event in ID order, as a page reads it.
    fn ordered(reads: &Reads) -> Result<Vec<EventRecord>, StoreError> {
        let mut all = reads.events_after(i64::MIN, u32::MAX)?;
        for event in &mut all {
            event.fields = None;
        }
        Ok(all)
    }

    #[test]
    fn every_since_plan_matches_an_ordered_reference() -> Result<(), StoreError> {
        let dir = crate::sys::fs::tests::scratch("since-plans");
        let mut early = late(8192, 2049);
        // One isolated early ID with the newest clock defeats the sample, not the result.
        early[19].1 = 100;
        let mut eighth = late(8192, 0);
        for row in &mut eighth[1000..] {
            row.1 = 10 + row.0 % 3;
        }
        // Expected plan at 10: 2,048 matches still sort; the 2,049th seeks unless the IDs an
        // eighth of the way in already match.
        let fixtures = [
            (late(8192, 2047), SPARSE_TIME),
            (late(8192, 2048), SPARSE_TIME),
            (late(8192, 2049), SEEK_TIME),
            (late(8192, 2050), SEEK_TIME),
            (early, SEEK_TIME),
            (eighth, SINCE_TIME),
        ];
        for (rows, plan) in fixtures {
            let mut db = Connection::open_in_memory()?;
            schema::migrate(&mut db, &dir.join("backup"))?;
            insert(&mut db, &rows)?;
            let reads = Reads(db);
            assert_eq!(reads.since_time(10, |s| Ok(s.to_owned()))?, plan);
            let all = ordered(&reads)?;
            // 13 and 101 match nothing; 0 matches everything.
            for since in [0, 10, 11, 12, 13, 100, 101] {
                let matches = all.iter().filter(|e| e.at_ms >= since);
                for limit in [0, 1, 20, 2049] {
                    let expected = matches.clone().take(limit as usize);
                    // The probe chooses only the cost: each selection returns the same rows.
                    for selection in [SINCE_TIME, SPARSE_TIME, SEEK_TIME] {
                        let (page, more) =
                            reads.selected_page(selection, Some(since), limit, |_| true)?;
                        assert!(page.iter().eq(expected.clone()), "{selection} at {since}");
                        assert_eq!(more, None);
                    }
                    let (page, more) = reads.event_page(None, Some(since), limit, |_| true)?;
                    assert!(page.iter().eq(expected.clone()));
                    assert_eq!(more, None);
                    let summaries = reads.event_summaries_since(since, limit)?;
                    assert!(
                        summaries
                            .iter()
                            .map(|e| (e.at_ms, &e.kind, &e.severity, &e.text))
                            .eq(expected.map(|e| (e.at_ms, &e.kind, &e.severity, &e.text)))
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_seek_keeps_its_snapshot_across_a_prune_and_resumes_after_the_cut() -> Result<(), StoreError>
    {
        let dir = crate::sys::fs::tests::scratch("since-seek-snapshot");
        let path = dir.join("cataly.db");
        let mut writer = Connection::open(&path)?;
        writer.pragma_update(None, "journal_mode", "WAL")?;
        schema::migrate(&mut writer, &dir.join("backup"))?;
        insert(&mut writer, &late(4096, 2049))?;
        let reads = Reads(Connection::open(&path)?);
        assert_eq!(reads.since_time(10, |s| Ok(s.to_owned()))?, SEEK_TIME);
        let before = ordered(&reads)?;
        let matches: Vec<_> = before.iter().filter(|e| e.at_ms >= 10).collect();
        let pruned = matches[1].id;
        let mut seen = 0;
        let (page, more) = reads.event_page(None, Some(10), 20, |_| {
            if seen == 0 {
                writer
                    .execute("DELETE FROM events WHERE id = ?1", [pruned])
                    .unwrap();
                writer
                    .execute_batch(
                        "INSERT INTO events (id, at_ms, job, subject, kind, severity, text, urgent, dry)
                         VALUES (100000, 11, 'j', 'j', 'run.done', 'info', 'new', 0, 0)",
                    )
                    .unwrap();
            }
            seen += 1;
            seen <= 3
        })?;
        // The page still holds the pruned row and stops at the first event that did not fit.
        assert!(page.iter().eq(matches[..3].iter().copied()));
        assert_eq!(more, Some(matches[2].id));
        // An explicit ID supersedes the time filter, so the next page resumes by ID alone.
        let (next, _) = reads.event_page(more, Some(10), 1, |_| true)?;
        let after = before.iter().find(|e| e.id > matches[2].id).map(|e| e.id);
        assert_eq!(next.first().map(|e| e.id), after);
        // A fresh read sees the prune and the newer row.
        let now = ordered(&reads)?;
        let (fresh, _) = reads.event_page(None, Some(10), 2049, |_| true)?;
        assert!(fresh.iter().eq(now.iter().filter(|e| e.at_ms >= 10)));
        assert!(fresh.iter().all(|e| e.id != pruned));
        assert_eq!(fresh.last().map(|e| e.id), Some(100_000));
        Ok(())
    }

    #[test]
    fn since_pages_and_digests_limit_in_id_order() -> Result<(), StoreError> {
        let dir = crate::sys::fs::tests::scratch("since-order");
        let mut db = Connection::open_in_memory()?;
        schema::migrate(&mut db, &dir.join("backup"))?;
        // Gaps, ties and a clock jump: the first ID has the newest timestamp.
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 2500)
             INSERT INTO events (id, at_ms, job, subject, kind, severity, text, urgent, dry, fields)
             SELECT 3*i, CASE WHEN i=1 THEN 300 WHEN i%100=0 THEN 200 WHEN i%10=0 THEN 100
                              WHEN i%10=9 THEN 0 WHEN i<=8 THEN 1 ELSE 2 END,
                    'j', 'j', 'run.done', 'info', 'event '||i, 0, i%2, '{}' FROM n;",
        )?;
        let reads = Reads(db);
        let mut all = reads.events_after(0, 2500)?;
        for event in &mut all {
            event.fields = None;
        }
        for since in [301, 300, 200, 100, 2, 1] {
            let matches = all.iter().filter(|e| e.at_ms >= since);
            for limit in [0, 1, 20, 1000] {
                let (page, more) = reads.event_page(None, Some(since), limit, |_| true)?;
                assert!(page.iter().eq(matches.clone().take(limit as usize)));
                assert_eq!(more, None);
            }
            for limit in [1, 20, 2001] {
                let summaries = reads.event_summaries_since(since, limit)?;
                let expected = matches
                    .clone()
                    .take(limit as usize)
                    .map(|e| (e.at_ms, &e.kind, &e.severity, &e.text));
                assert!(
                    summaries
                        .iter()
                        .map(|e| (e.at_ms, &e.kind, &e.severity, &e.text))
                        .eq(expected)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn since_byte_cut_keeps_snapshot_and_resumes_after_last_fit() -> Result<(), StoreError> {
        // One row is already expired: exercise both sides of the short-scan threshold.
        for extra_old in [0, 126, 127] {
            check_since_snapshot(extra_old)?;
        }
        Ok(())
    }

    fn check_since_snapshot(extra_old: i64) -> Result<(), StoreError> {
        let dir = crate::sys::fs::tests::scratch("since-snapshot");
        let path = dir.join("cataly.db");
        let mut writer = Connection::open(&path)?;
        writer.pragma_update(None, "journal_mode", "WAL")?;
        schema::migrate(&mut writer, &dir.join("backup"))?;
        writer.execute_batch(
            "INSERT INTO events (id, at_ms, job, subject, kind, severity, text, body, urgent, dry)
             VALUES (10, 5, 'j', 'j', 'run.done', 'info', 'a', 'aa', 0, 0),
                    (40, 3, 'j', 'j', 'run.done', 'info', 'b', 'bb', 0, 0),
                    (70, 1, 'j', 'j', 'run.done', 'info', 'c', 'cc', 0, 0),
                    (90, 4, 'j', 'j', 'run.done', 'info', 'd', 'dd', 0, 0);",
        )?;
        writer.execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < ?1)
             INSERT INTO events (id, at_ms, job, subject, kind, severity, text, urgent, dry)
             SELECT 120+i, 1, 'j', 'j', 'run.done', 'info', 'old', 0, 0 FROM n WHERE i <= ?1",
            [extra_old],
        )?;
        let reads = Reads(Connection::open(&path)?);
        let mut bytes = 0;
        let (page, more) = reads.event_page(None, Some(3), 20, |event| {
            if event.id == 10 {
                writer
                    .execute_batch(
                        "DELETE FROM events WHERE id = 40;
                         INSERT INTO events (id, at_ms, job, subject, kind, severity, text, urgent, dry)
                         VALUES (120, 3, 'j', 'j', 'run.done', 'info', 'new', 0, 0);",
                    )
                    .unwrap();
            }
            bytes += event.body.as_ref().unwrap().len();
            bytes <= 4
        })?;
        assert!(page.iter().map(|e| e.id).eq([10, 40]));
        assert_eq!(more, Some(40));
        // An explicit ID supersedes the time filter, even for a row with an older clock.
        let (next, _) = reads.event_page(more, Some(3), 1, |_| true)?;
        assert!(next.iter().map(|e| e.id).eq([70]));
        let (fresh, _) = reads.event_page(None, Some(3), 20, |_| true)?;
        assert!(fresh.iter().map(|e| e.id).eq([10, 90, 120]));
        Ok(())
    }
}
