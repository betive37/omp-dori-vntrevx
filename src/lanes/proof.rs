//! A submission is durable before proof runs. Only its current run can settle it, and the
//! Discord receipt belongs to the submission, not the next run of the same lane.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::checks::Outcome;
use super::record::{Record, State};
use super::{Lanes, evidence, git};
use crate::config::Language;
use crate::host::{Control, Runtime};
use crate::jobs::event::{Emit, EventKind, Severity};
use crate::sys::now_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ProofRender {
    Review,
    Waiting,
    Closing,
    /// A terminal display, not necessarily a passing proof.
    Result,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProofReceipt {
    pub(crate) channel: String,
    pub(crate) message: String,
    pub(crate) render: ProofRender,
}

/// The submission's current display state, independent of the recorded Discord render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProofStatus {
    Review,
    Finished,
    Closing,
    Progress,
    Superseded,
}

pub(crate) struct ProofCard {
    pub(crate) key: String,
    pub(crate) run: String,
    pub(crate) id: String,
    pub(crate) thread: Option<String>,
    pub(crate) body: String,
    pub(crate) status: ProofStatus,
    pub(crate) created_at_ms: i64,
    pub(crate) attempt_room: Option<String>,
    pub(crate) receipt: Option<ProofReceipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Queued,
    Checking,
    Owner,
    Ready,
    Return,
    Returned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Submission {
    id: String,
    run: String,
    created_at_ms: i64,
    note: String,
    phase: Phase,
    results: Vec<Outcome>,
    attempt_room: Option<String>,
    receipt: Option<ProofReceipt>,
    /// What the work session says it did not check, masked; shown, never judged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unchecked: Vec<String>,
}

/// The most items a submission's `unchecked` list holds, and the characters of each.
const UNCHECKED_ITEMS: usize = 8;
const UNCHECKED_CHARS: usize = 200;

/// The non-blank items of a submission's `unchecked` list, trimmed and masked for the thread; a
/// list over its bounds is refused, as over-long evidence is.
fn unchecked_items(list: &[String]) -> Result<Vec<String>, String> {
    let items: Vec<&str> = list
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .collect();
    if items.len() > UNCHECKED_ITEMS {
        return Err(format!("unchecked lists at most {UNCHECKED_ITEMS} items"));
    }
    if items
        .iter()
        .any(|item| item.chars().count() > UNCHECKED_CHARS)
    {
        return Err(format!(
            "an unchecked item exceeds {UNCHECKED_CHARS} characters"
        ));
    }
    Ok(items.into_iter().map(evidence::thread_text).collect())
}

/// The checks' results for the lead, the work session and the close note: English marks.
pub(super) fn lines(results: &[Outcome]) -> Vec<String> {
    marked(results, Language::English)
}

/// The checks' results, each marked pass, owner or fail in `language`.
fn marked(results: &[Outcome], language: Language) -> Vec<String> {
    results
        .iter()
        .map(|o| {
            let mark = match (language, o.pass, o.owner) {
                (Language::English, true, _) => "pass",
                (Language::English, false, true) => "owner",
                (Language::English, false, false) => "fail",
                (Language::Korean, true, _) => "통과",
                (Language::Korean, false, true) => "주인님 확인",
                (Language::Korean, false, false) => "실패",
            };
            format!(
                "{mark} {}: {}",
                evidence::thread_text(&o.signal),
                evidence::thread_text(&o.detail)
            )
        })
        .collect()
}

impl Submission {
    fn new(run: String, note: &str, unchecked: Vec<String>) -> Self {
        Self {
            id: crate::host::random_hex(16),
            run,
            created_at_ms: now_ms(),
            note: evidence::thread_text(note),
            phase: Phase::Queued,
            results: Vec::new(),
            attempt_room: None,
            receipt: None,
            unchecked,
        }
    }

    fn body(&self) -> String {
        self.body_in(Language::English)
    }

    /// The results, the note and what was not checked; the owner's card marks the results and
    /// labels the unchecked line in his language.
    fn body_in(&self, language: Language) -> String {
        let mut body = marked(&self.results, language).join("\n");
        if !self.note.is_empty() {
            body.push('\n');
            body.push_str(&self.note);
        }
        if !self.unchecked.is_empty() {
            body.push('\n');
            body.push_str(match language {
                Language::English => "Not checked: ",
                Language::Korean => "확인하지 않은 것: ",
            });
            body.push_str(&self.unchecked.join("; "));
        }
        body
    }
}

impl Record {
    fn needs_proof_card(&self) -> bool {
        self.submissions.iter().any(|s| self.shows_card(s))
    }

    fn current_submission(&self, s: &Submission) -> bool {
        s.run == self.run_id && self.submissions.last().is_some_and(|last| last.id == s.id)
    }

    /// A work session without a thread posts no proof result in the owner's home room: Cataly
    /// hears it (`work.submitted`). Only a card the owner must answer goes there, and a card
    /// already posted (or whose create was attempted) is kept up to date.
    fn shows_card(&self, s: &Submission) -> bool {
        !matches!(s.phase, Phase::Queued | Phase::Checking)
            && !s
                .receipt
                .as_ref()
                .is_some_and(|r| r.render == ProofRender::Result)
            && (self.thread.is_some()
                || s.receipt.is_some()
                || s.attempt_room.is_some()
                || (s.phase == Phase::Owner && self.current_submission(s)))
    }

    fn submission(&mut self) -> Result<&mut Submission, String> {
        self.submissions
            .last_mut()
            .filter(|s| s.run == self.run_id)
            .ok_or_else(|| "no submission for the current run".into())
    }
}

fn failure(signal: &str, detail: &str) -> Outcome {
    Outcome {
        signal: signal.into(),
        pass: false,
        owner: false,
        detail: evidence::cut(&evidence::thread_text(detail), 300),
    }
}

impl<R: Runtime> Lanes<R> {
    pub(super) async fn submit(
        &self,
        key: &str,
        run: Option<&str>,
        note: Option<&str>,
        unchecked: &[String],
    ) -> Result<String, String> {
        let note = note.unwrap_or_default();
        if note.chars().count() > 4000 {
            return Err("submission evidence exceeds 4000 characters".into());
        }
        let unchecked = unchecked_items(unchecked)?;
        let _turn = self.turn(key).await?;
        let (mut rec, rev) = self.load(key).await?;
        if run.is_some_and(|r| r != rec.run_id)
            || rec.intent.is_some()
            || !matches!(rec.state, State::Running | State::Rejected)
        {
            return Err(format!(
                "a {} work session cannot submit this run",
                rec.state.name()
            ));
        }
        rec.submissions.retain(|s| {
            !s.receipt
                .as_ref()
                .is_some_and(|r| r.render == ProofRender::Result)
        });
        rec.submissions
            .push(Submission::new(rec.run_id.clone(), note, unchecked));
        rec.state = State::Claimed;
        rec.claim = None;
        rec.objection.clear();
        self.save(&rec, Some(rev), Some("submitted for proof".into()))
            .await?;
        self.nudge.notify_one();
        Ok("submitted for proof".into())
    }

    async fn unsent_items(&self, rec: &Record) -> Vec<Outcome> {
        // An empty workspace keeps its files on the worker; only its identity must still hold.
        if rec.empty_workspace.is_some() {
            return match self.verify_empty_workspace(rec).await {
                Ok(()) => Vec::new(),
                Err(why) => vec![failure("empty workspace", &why)],
            };
        }
        let place = rec.place();
        let mut issues = Vec::new();
        for dir in if rec.worktrees.is_empty() {
            std::slice::from_ref(&rec.cwd)
        } else {
            &rec.worktrees
        } {
            if let Some(detail) = git::unsent(&place, Path::new(dir)).await {
                issues.push(failure("unsent work", &detail));
            }
        }
        issues
    }

    pub(super) async fn proof_results(&self, rec: &Record) -> Vec<Outcome> {
        let unsent = self.unsent_items(rec).await;
        let mut results = self.read_checks(rec).await;
        results.extend(unsent);
        results
    }

    pub(super) async fn ready_to_close(&self, rec: &Record) -> bool {
        rec.lost.is_none()
            && self.undelivered(&rec.key).await == 0
            && self.session(&rec.key).is_some_and(|s| {
                let snap = s.snapshot();
                snap.settled_idle() && snap.dialogs.is_empty()
            })
    }

    pub(super) fn start_proof(self: &std::sync::Arc<Self>, rec: &Record) {
        if rec
            .submissions
            .last()
            .is_some_and(|s| s.run == rec.run_id && s.phase == Phase::Owner)
        {
            return;
        }
        let key = rec.key.clone();
        if !self
            .proving
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone())
        {
            return;
        }
        let lanes = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = lanes.advance_submission(&key).await {
                crate::log::warn(
                    "submission not settled",
                    &[("lane", &key), ("error", &error)],
                );
            }
            lanes
                .proving
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
        });
    }

    pub(super) async fn advance_submission(&self, key: &str) -> Result<(), String> {
        let mut turn = self.turn(key).await?;
        let (mut rec, mut rev) = self.load(key).await?;
        if rec.state != State::Claimed || rec.intent.is_some() {
            return Ok(());
        }
        if rec.submissions.last().is_none_or(|s| s.run != rec.run_id) {
            // Finish a submission that was pending when the hub was upgraded.
            let note = rec.claim.take().map_or_else(String::new, |c| c.evidence);
            rec.submissions
                .push(Submission::new(rec.run_id.clone(), &note, Vec::new()));
        }
        let phase = rec.submission()?.phase;
        if matches!(phase, Phase::Queued | Phase::Checking) {
            let results = if phase == Phase::Queued {
                let pending = rec.submission()?;
                let id = pending.id.clone();
                pending.phase = Phase::Checking;
                self.save(&rec, Some(rev), None).await?;
                drop(turn);
                let results = self.proof_results(&rec).await;
                turn = self.turn(key).await?;
                (rec, rev) = self.load(key).await?;
                if rec.state != State::Claimed || rec.intent.is_some() || rec.submission()?.id != id
                {
                    return Ok(());
                }
                results
            } else {
                // A command may already have run; never repeat its effects on restart.
                vec![failure(
                    "proof interrupted",
                    "The hub stopped before recording the result. Inspect the work before submitting again.",
                )]
            };
            let s = rec.submission()?;
            s.phase = if results.iter().any(|o| !o.pass && !o.owner) {
                Phase::Return
            } else if results.iter().any(|o| o.owner && !o.pass) {
                Phase::Owner
            } else {
                Phase::Ready
            };
            s.results = results;
            let body = s.body();
            rev = self
                .save(&rec, Some(rev), Some("proof recorded".into()))
                .await?;
            self.emit(
                Emit::new(EventKind::WorkSubmitted, Severity::Info, true, key)
                    .with("lane", key)
                    .with("proof", body),
            );
            self.status_word(&rec).await;
            self.approvals.notify_one();
        }
        if rec.submission()?.phase == Phase::Ready && self.ready_to_close(&rec).await {
            let unsent = self.unsent_items(&rec).await;
            if unsent.is_empty() {
                let receipt = lines(&rec.submission()?.results);
                self.commit_close(rec, rev, "proof passed", receipt).await?;
                self.approvals.notify_one();
                return Ok(());
            }
            let pending = rec.submission()?;
            pending.results.extend(unsent);
            pending.phase = Phase::Return;
            rev = self
                .save(&rec, Some(rev), Some("work changed before close".into()))
                .await?;
        }
        if rec.submission()?.phase == Phase::Return {
            self.return_submission(key, rec, rev).await?;
        }
        drop(turn);
        Ok(())
    }

    async fn return_submission(
        &self,
        key: &str,
        mut rec: Record,
        rev: super::Revision,
    ) -> Result<(), String> {
        let s = rec.submission()?;
        let text = format!(
            "[proof] Continue this work before submitting again:\n{}",
            s.body()
        );
        let id = format!("proof:{}", s.id);
        let message = crate::host::inbox::Message {
            sender: crate::host::inbox::LEAD.into(),
            text,
            urgent: true,
            owner: false,
            identity: None,
            request_id: Some(id),
        };
        let session = self.session(key);
        if let Some(session) = session.as_deref() {
            self.resume_for_answer(key, session, true, true).await;
        }
        let (_, _, notes) = self
            .inboxes
            .deliver(&self.mailbox(key), &message, session.as_deref())
            .await?;
        rec.state = State::Rejected;
        rec.submission()?.phase = Phase::Returned;
        self.save(&rec, Some(rev), Some("returned to work".into()))
            .await?;
        self.noted(key, notes, true).await;
        self.status_word(&rec).await;
        self.approvals.notify_one();
        Ok(())
    }

    pub(super) async fn track_proof(&self, rec: &Record) {
        if let Some(keys) = self.proof_queue.lock().await.as_mut() {
            if rec.needs_proof_card() {
                keys.insert(rec.key.clone());
            } else {
                keys.remove(&rec.key);
            }
        }
    }

    pub(crate) async fn proof_cards(&self) -> Vec<ProofCard> {
        let mut queue = self.proof_queue.lock().await;
        let rows = if let Some(keys) = queue.as_ref() {
            let keys = keys.clone();
            drop(queue);
            if keys.is_empty() {
                return Vec::new();
            }
            self.env
                .store
                .read(move |r| {
                    let mut rows = Vec::new();
                    for key in keys {
                        if let Some(row) = r.lane(&key)? {
                            rows.push(row);
                        }
                    }
                    Ok(rows)
                })
                .await
        } else {
            let rows = self.env.store.read(|r| r.lanes(false)).await;
            if let Ok(rows) = &rows {
                *queue = Some(
                    rows.iter()
                        .filter_map(|row| {
                            let rec: Record = serde_json::from_str(&row.record).ok()?;
                            rec.needs_proof_card().then_some(rec.key)
                        })
                        .collect(),
                );
            }
            rows
        };
        let Ok(rows) = rows else {
            return Vec::new();
        };
        let mut cards = Vec::new();
        let language = self.cfg().hub.language;
        for row in rows {
            let Ok(rec) = serde_json::from_str::<Record>(&row.record) else {
                continue;
            };
            for s in &rec.submissions {
                if !rec.shows_card(s) {
                    continue;
                }
                let status = if !rec.current_submission(s) {
                    ProofStatus::Superseded
                } else if rec.state == State::Claimed
                    && rec.intent.is_none()
                    && s.phase == Phase::Owner
                {
                    ProofStatus::Review
                } else if rec.state == State::Closed {
                    ProofStatus::Finished
                } else if s.phase == Phase::Ready {
                    ProofStatus::Closing
                } else {
                    ProofStatus::Progress
                };
                cards.push(ProofCard {
                    key: rec.key.clone(),
                    run: s.run.clone(),
                    id: s.id.clone(),
                    thread: rec.thread.clone(),
                    body: s.body_in(language),
                    status,
                    created_at_ms: s.created_at_ms,
                    attempt_room: s.attempt_room.clone(),
                    receipt: s.receipt.clone(),
                });
            }
        }
        cards
    }

    pub(crate) async fn proof_room(
        &self,
        key: &str,
        id: &str,
        channel: &str,
    ) -> Result<(), String> {
        let _turn = self.turn(key).await?;
        let (mut rec, rev) = self.load(key).await?;
        let proof = rec
            .submissions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or("unknown submission")?;
        if let Some(bound) = &proof.attempt_room {
            return if bound == channel {
                Ok(())
            } else {
                Err("submission belongs to another room".into())
            };
        }
        proof.attempt_room = Some(channel.into());
        self.save(&rec, Some(rev), None).await.map(|_| ())
    }

    pub(crate) async fn proof_posted(
        &self,
        key: &str,
        id: &str,
        receipt: ProofReceipt,
    ) -> Result<(), String> {
        let _turn = self.turn(key).await?;
        let (mut rec, rev) = self.load(key).await?;
        let proof = rec
            .submissions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or("unknown submission")?;
        if proof.attempt_room.as_ref() != Some(&receipt.channel)
            || proof.receipt.as_ref().is_some_and(|r| {
                r.message != receipt.message
                    || r.render == ProofRender::Result && receipt.render != ProofRender::Result
            })
        {
            return Err("submission receipt mismatch".into());
        }
        proof.receipt = Some(receipt);
        self.save(&rec, Some(rev), None).await.map(|_| ())
    }

    pub(crate) async fn answer_proof(
        &self,
        key: &str,
        id: &str,
        finish: bool,
    ) -> Result<String, String> {
        let _turn = self.turn(key).await?;
        let (mut rec, rev) = self.load(key).await?;
        let s = rec
            .submissions
            .last_mut()
            .filter(|s| s.id == id && s.run == rec.run_id && s.phase == Phase::Owner)
            .ok_or("this submission is no longer awaiting confirmation")?;
        if rec.intent.is_some() || rec.state != State::Claimed {
            return Err("this submission is closed".into());
        }
        let outcome = if finish {
            for o in s.results.iter_mut().filter(|o| o.owner) {
                o.pass = true;
            }
            s.phase = Phase::Ready;
            "confirmed by owner"
        } else {
            s.results
                .push(failure("owner review", "The owner asked to continue."));
            s.phase = Phase::Return;
            "owner requested more work"
        };
        self.save(&rec, Some(rev), Some(outcome.into())).await?;
        self.dialogs_changed();
        Ok(outcome.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn the_unchecked_list_is_bounded_trimmed_and_masked() {
        assert_eq!(
            unchecked_items(&texts(&[
                "  the Windows build ",
                "",
                " ",
                "/srv/app/run.log"
            ])),
            Ok(texts(&["the Windows build", "[path removed]"]))
        );
        // Blank items do not count toward the bound.
        let mut eight = vec!["x".to_string(); UNCHECKED_ITEMS];
        eight.push(" ".into());
        assert_eq!(
            unchecked_items(&eight).map(|v| v.len()),
            Ok(UNCHECKED_ITEMS)
        );
        eight.push("y".into());
        assert!(unchecked_items(&eight).is_err());
        let long = "z".repeat(UNCHECKED_CHARS);
        assert!(unchecked_items(std::slice::from_ref(&long)).is_ok());
        assert!(unchecked_items(&[format!("{long}z")]).is_err());
    }

    #[test]
    fn the_body_names_what_was_not_checked_in_the_owners_language() {
        let s = Submission::new("run".into(), "tests ran", texts(&["docs", "macOS"]));
        assert_eq!(s.body(), "\ntests ran\nNot checked: docs; macOS");
        assert_eq!(
            s.body_in(Language::Korean),
            "\ntests ran\n확인하지 않은 것: docs; macOS"
        );
        let none = Submission::new("run".into(), "tests ran", Vec::new());
        assert_eq!(none.body(), "\ntests ran");
    }

    /// A submission without the list is stored as before, so the two previous releases read it,
    /// and one stored by them reads here.
    #[test]
    fn a_submission_without_the_list_is_stored_as_before() {
        let s = Submission::new("run".into(), "tests ran", Vec::new());
        let stored = serde_json::to_value(&s).unwrap();
        assert!(stored.get("unchecked").is_none(), "{stored}");
        let mut old = stored.as_object().unwrap().clone();
        old.remove("unchecked");
        let read: Submission = serde_json::from_value(serde_json::Value::Object(old)).unwrap();
        assert_eq!(read, s);
        let listed = Submission::new("run".into(), "", texts(&["docs"]));
        let stored = serde_json::to_value(&listed).unwrap();
        assert_eq!(stored["unchecked"], serde_json::json!(["docs"]));
        assert_eq!(
            serde_json::from_value::<Submission>(stored).unwrap(),
            listed
        );
    }
}
