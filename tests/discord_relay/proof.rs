use std::path::Path;

use serde_json::{Value, json};

use super::{
    BOT, CH, FakeDiscord, OTHER, OWNER, TestHub, WAIT, button, callback, lane_hub, now_id, ready,
};

fn open(hub: &TestHub, fake: &FakeDiscord, work: &Path, key: &str, checks: &Value) -> String {
    let source = now_id();
    let thread = source.to_string();
    fake.put(FakeDiscord::message(CH, source, OWNER, "start work"));
    fake.start_thread(CH, &thread, BOT);
    let params = json!({
        "op": "open", "key": key, "title": key, "brief": "Do the work.", "checks": checks,
        "thread": format!("discord:{thread}"), "cwd": work,
    });
    hub.call("lane", params).unwrap();
    thread
}

fn submit(hub: &TestHub, key: &str, evidence: &str) {
    hub.call(
        "lane",
        json!({ "op": "submit", "key": key, "evidence": evidence }),
    )
    .unwrap();
}

fn contains(message: &Value, needle: &str) -> bool {
    message["content"]
        .as_str()
        .is_some_and(|s| s.contains(needle))
}

fn card(fake: &FakeDiscord, thread: &str, needle: &str) -> Value {
    fake.wait(WAIT, |f| {
        f.bot_messages(thread)
            .into_iter()
            .find(|m| contains(m, needle))
    })
}

fn creates(fake: &FakeDiscord, thread: &str, needle: &str) -> usize {
    let path = format!("/channels/{thread}/messages");
    fake.creates()
        .iter()
        .filter(|r| r.path == path && contains(&r.body, needle))
        .count()
}

#[test]
fn command_proof_results_are_posted_in_the_threads_without_owner_actions() {
    let fake = FakeDiscord::start();
    let (mut hub, work) = lane_hub(&fake, &[], "fake/primary");
    let good = open(
        &hub,
        &fake,
        &work,
        "good",
        &json!([{
            "kind": "command", "argv": ["printf", "verified-output"], "pattern": "verified-output"
        }]),
    );
    let bad = open(
        &hub,
        &fake,
        &work,
        "bad",
        &json!([{
            "kind": "command", "argv": ["printf", "mismatched-output"], "pattern": "not matched"
        }]),
    );
    submit(&hub, "good", "");
    submit(&hub, "bad", "");

    for (thread, output, status) in [
        (&good, "verified-output", "끝남"),
        (&bad, "mismatched-output", "진행"),
    ] {
        let posted = fake.wait(WAIT, |f| {
            f.bot_messages(thread)
                .into_iter()
                .find(|m| contains(m, output) && contains(m, status))
        });
        assert!(contains(&posted, status), "{posted}");
        assert_eq!(posted["components"], json!([]), "{posted}");
        assert_eq!(creates(&fake, thread, output), 1);
    }
    assert!(hub.stop().success());
}

#[test]
fn the_proof_card_lists_what_the_session_did_not_check() {
    let fake = FakeDiscord::start();
    let (mut hub, work) = lane_hub(&fake, &[], "fake/primary");
    let review = "check the export";
    let thread = open(
        &hub,
        &fake,
        &work,
        "unchecked",
        &json!([{ "kind": "owner", "text": review }]),
    );
    hub.call(
        "lane",
        json!({
            "op": "submit", "key": "unchecked", "evidence": "exported once",
            "unchecked": ["the macOS build", "large files"],
        }),
    )
    .unwrap();
    let posted = card(&fake, &thread, review);
    assert!(
        contains(&posted, "확인하지 않은 것: the macOS build; large files"),
        "{posted}"
    );
    assert!(hub.stop().success());
}

#[test]
fn the_same_review_buttons_work_only_for_the_owner_after_restart() {
    let fake = FakeDiscord::start();
    let (mut hub, work) = lane_hub(&fake, &[], "fake/primary");
    let review = "check the added summary";
    let thread = open(
        &hub,
        &fake,
        &work,
        "review",
        &json!([{ "kind": "owner", "text": review }]),
    );
    let note = format!("{}end of submitted evidence", "owner note ".repeat(230));
    submit(&hub, "review", &note);
    let first = card(&fake, &thread, review);
    let id = first["id"].as_str().unwrap();
    let finish = button(&first, 0);
    assert_eq!(first["components"][0]["components"][0]["label"], "정리");
    assert_eq!(first["components"][0]["components"][1]["label"], "계속");
    let stop = &first["components"][1]["components"][0];
    assert_eq!(stop["label"], "중지");
    assert!(stop["custom_id"].as_str().unwrap().starts_with("ops:stop:"));
    let sent = fake
        .creates()
        .into_iter()
        .find(|r| contains(&r.body, review))
        .unwrap();
    assert!(
        sent.files
            .iter()
            .any(|(name, size)| name == "proof.txt" && *size >= note.len())
    );

    assert!(hub.stop().success());
    hub.start();
    ready(&hub);
    fake.press(OTHER, &thread, id, &finish);
    let refused = callback(&fake, 0);
    assert_eq!(refused.body["type"], 4);
    assert_eq!(refused.body["data"]["flags"], 64);
    assert_eq!(
        card(&fake, &thread, review)["components"],
        first["components"]
    );
    fake.press(OWNER, &thread, id, &finish);
    assert_eq!(callback(&fake, 1).body["type"], 6);
    let settled = fake.wait(WAIT, |f| {
        f.bot_messages(&thread)
            .into_iter()
            .find(|m| m["id"] == id && m["components"] == json!([]) && contains(m, "끝남"))
    });
    assert!(contains(&settled, "끝남"), "{settled}");
    assert!(
        fake.calls("PATCH", &format!("/channels/{thread}/messages/{id}"))
            .iter()
            .any(|r| contains(&r.body, "끝남")
                && r.files
                    .iter()
                    .any(|(name, size)| name == "proof.txt" && *size >= note.len()))
    );
    assert_eq!(creates(&fake, &thread, review), 1);
    fake.press(OWNER, &thread, id, &finish);
    assert_eq!(callback(&fake, 2).body["type"], 4);
    assert!(hub.stop().success());
}

#[test]
fn a_review_posted_before_its_ack_is_recovered_without_a_second_create() {
    let fake = FakeDiscord::start();
    let (mut hub, work) = lane_hub(&fake, &[], "fake/primary");
    let review = "inspect the feature brief";
    let thread = open(
        &hub,
        &fake,
        &work,
        "review",
        &json!([{ "kind": "owner", "text": review }]),
    );
    let hold = fake.hold_create(&thread);
    submit(&hub, "review", review);
    let first = card(&fake, &thread, review);
    let id = first["id"].as_str().unwrap();
    let again = button(&first, 1);
    hub.crash();
    drop(hold);

    hub.start();
    ready(&hub);
    let edit_path = format!("/channels/{thread}/messages/{id}");
    fake.wait(WAIT, |f| {
        f.calls("PATCH", &edit_path)
            .into_iter()
            .find(|r| contains(&r.body, review))
    });
    let db = rusqlite::Connection::open_with_flags(
        hub.state().join("cataly.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    hub.until(WAIT, || {
        let receipt: Option<String> = db.query_row(
            "SELECT json_extract(record, '$.submissions[#-1].receipt.message') FROM lanes WHERE key = 'review'",
            [], |r| r.get(0),
        ).unwrap();
        (receipt.as_deref() == Some(id)).then_some(())
    });
    assert_eq!(creates(&fake, &thread, review), 1);
    fake.press(OWNER, &thread, id, &again);
    assert_eq!(callback(&fake, 0).body["type"], 6);
    let continued = fake.wait(WAIT, |f| {
        f.bot_messages(&thread)
            .into_iter()
            .find(|m| m["id"] == id && m["components"] == json!([]))
    });
    assert!(contains(&continued, "진행"), "{continued}");
    assert_eq!(creates(&fake, &thread, review), 1);
    assert!(hub.stop().success());
}
