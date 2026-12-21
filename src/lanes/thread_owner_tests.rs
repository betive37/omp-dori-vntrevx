//! Compare the real dispatcher against the citation and lifecycle tables, in both orders.
use super::*;
use rusqlite::{Connection, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Lead,
    Thread,
    External,
    Blank,
    Pending,
    Doubt,
    Failed,
    Unknown,
    Omitted,
}

#[derive(Debug, PartialEq, Eq)]
enum Effect {
    Refused,
    Ordinary,
    Park,
    Complete,
    AlreadyStopped,
    WrongState,
    NeedsSession,
    FinishFirst,
}

// The fixture has no live writer or session file. The observable successful authorization
// for reopen is therefore the independent session check, not a newly started process.
fn expected(caller: &Caller, source: Source, same: bool, op: &str, rec: &Record) -> Effect {
    use Effect::*;
    let owner_stop = *caller == Caller::Owner && op == "stop";
    let override_allowed = source == Source::Lead
        || (source == Source::Thread && same && *caller == Caller::Lead && op != "clean");
    if !owner_stop
        && !override_allowed
        && (source != Source::Omitted || op == "stop" || op == "clean")
    {
        return Refused;
    }
    let intent = rec.intent.as_ref().map(|i| i.outcome.as_str());
    match (op, intent, rec.state) {
        ("clean", _, _) => Ordinary,
        ("stop", _, State::Closed) => AlreadyStopped,
        ("stop", Some("completed"), _) | ("reopen", Some("completed"), _) => FinishFirst,
        ("stop", _, _) | ("close", Some("parked"), _) => Park,
        ("close", Some("completed"), _) => Complete,
        ("close", _, State::Starting | State::Closing | State::Closed) => WrongState,
        ("close", _, _) if override_allowed => Complete,
        ("close", _, _) => Ordinary,
        ("reopen", Some("parked"), _) | ("reopen", _, State::Closed) => NeedsSession,
        ("reopen", _, _) if override_allowed => NeedsSession,
        ("reopen", _, _) => WrongState,
        _ => panic!("unexpected operation {op}"),
    }
}

fn observed(result: Result<Value, String>) -> Effect {
    use Effect::*;
    match result {
        Ok(s) if s == "closed parked" => Park,
        Ok(s) if s == "closed completed" => Complete,
        Ok(s) if s == "already stopped" => AlreadyStopped,
        Ok(s) if s.as_str().unwrap().contains("no recorded session ID") => NeedsSession,
        Ok(s) if s.as_str().unwrap().contains("finish the recorded close") => FinishFirst,
        Ok(s)
            if s.as_str()
                .unwrap()
                .contains("only a closed, lost or parked") =>
        {
            WrongState
        }
        Err(e)
            if e.contains("owner message")
                || e.contains("holds no words")
                || e.contains("requires the owner's message") =>
        {
            Refused
        }
        Err(e) if e.contains("cannot be closed") => WrongState,
        Err(e) if e.contains("completion is already in progress") => FinishFirst,
        Err(e)
            if e.starts_with("not closed:")
                || e.contains("kept worktree")
                || e.contains("no worktree") =>
        {
            Ordinary
        }
        other => panic!("unexpected lifecycle result {other:?}"),
    }
}

fn citation(db: &Connection, id: i64, source: Source, same: bool, input: &mut Value) {
    if source == Source::Omitted {
        return;
    }
    input["message"] = json!(format!("discord:room/{id}"));
    if source == Source::Unknown {
        return;
    }
    let now = now_ms();
    let target = match source {
        Source::Lead => inbox::LEAD,
        _ if same => "registration",
        _ => "other",
    };
    let words = match source {
        Source::External | Source::Lead => None,
        Source::Blank => Some(" "),
        _ => Some("the owner's message"),
    };
    let state = match source {
        Source::Doubt => "in_doubt",
        Source::Failed => "failed",
        Source::Pending => "handed",
        _ => "delivered",
    };
    db.execute(
        "INSERT INTO handoffs (relay,room,message,seq,target,request_id,digest,state,answer,created_ms,updated_ms,thread_owner_text)
         VALUES ('discord','room',?1,?1,?2,?1,'d',?3,'waiting',?4,?4,?5)",
        params![id, target, state, now, words],
    ).unwrap();
    if source == Source::Lead {
        db.execute("INSERT INTO owed_replies (relay,room,message,admitted_ms,text) VALUES ('discord','room',?1,?2,'yes')", params![id,now]).unwrap();
    } else {
        let delivered = if source == Source::Pending {
            "sent"
        } else {
            "delivered"
        };
        db.execute("INSERT INTO inbox (target,sender,text,urgent,owner,state,created_ms,updated_ms) VALUES (?1,'owner','body',1,1,?2,?3,?3)", params![target,delivered,now]).unwrap();
        db.execute("INSERT INTO receipts (target,request_id,digest,inbox_id,created_ms) VALUES (?1,?2,?3,last_insert_rowid(),?4)", params![target,id,inbox::prompt_digest("owner", "body"),now]).unwrap();
    }
}

#[tokio::test]
async fn thread_owner_dispatch_table() {
    use Source::*;
    use State::*;
    let (store, _writer, dir) = crate::store::tests::open_temp("thread-owner-table");
    let (mut lanes, mut rec) = tests::registration_lane(store, &dir).await;
    Arc::get_mut(&mut lanes).unwrap().env.events =
        Arc::new(|event| assert_eq!(event.kind, EventKind::WorkEnded));
    rec.checks = vec![checks::Signal::Owner {
        text: "confirm".into(),
    }];
    let db = Connection::open(dir.join("cataly.db")).unwrap();
    let mut cases = Vec::new();
    for caller in [Caller::Lead, Caller::Owner] {
        for source in [
            Lead, Thread, External, Blank, Pending, Doubt, Failed, Unknown, Omitted,
        ] {
            for same in [true, false] {
                for op in ["stop", "close", "reopen", "clean"] {
                    for (state, intent) in [
                        (Starting, None),
                        (Running, None),
                        (Held, None),
                        (Claimed, None),
                        (Rejected, None),
                        (Closing, None),
                        (Closed, None),
                        (Held, Some("parked")),
                        (Closing, Some("completed")),
                    ] {
                        cases.push((caller.clone(), source, same, op, state, intent));
                    }
                }
            }
        }
    }
    for (n, case) in cases.iter().chain(cases.iter().rev()).enumerate() {
        let (caller, source, same, op, state, intent) = case.clone();
        rec.state = state;
        rec.intent = intent.map(|outcome| record::Intent {
            outcome: outcome.into(),
            note: "prior".into(),
            condition: None,
            checks: vec![],
            step: "cleaned".into(),
            receipt: vec![],
            lesson: None,
            quiescence: Default::default(),
        });
        db.execute("UPDATE lanes SET state=?1, record=?2, outcome=NULL, closed_ms=NULL WHERE key='registration'", params![state.name(), serde_json::to_string(&rec).unwrap()]).unwrap();
        let mut input = json!({"op":op,"key":rec.key});
        citation(&db, i64::try_from(n).unwrap(), source, same, &mut input);
        let want = expected(&caller, source, same, op, &rec);
        let result = lanes.call(caller, &input).await;
        assert_eq!(observed(result), want, "{case:?}");
        let after = lanes.load(&rec.key).await.unwrap().0;
        match want {
            Effect::Park => assert_eq!(
                (after.state, after.outcome.as_deref()),
                (Closed, Some("parked"))
            ),
            Effect::Complete => assert_eq!(
                (after.state, after.outcome.as_deref()),
                (Closed, Some("completed"))
            ),
            _ => assert_eq!(after, rec, "{case:?}"),
        }
    }
}
