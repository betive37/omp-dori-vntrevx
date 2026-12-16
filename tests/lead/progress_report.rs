//! Owner-visible progress and final answers through the real relay and lead bridge.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::support::{LeadBridge, TestHub, discord::FakeDiscord};

const OWNER: &str = "400000000000000001";
const CH: &str = "600000000000000001";
const WAIT: Duration = Duration::from_secs(30);

#[test]
#[allow(clippy::too_many_lines)]
fn progress_report_keeps_request_authority_until_final_post() {
    let fake = FakeDiscord::start();
    let mut hub = TestHub::new("");
    let omp = hub.install_fake("omp");
    for fixture in ["rpc", "turns"] {
        hub.fixture("omp", fixture, Some(""));
    }
    let work = hub.root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let token = hub.private_file("token", "fake-token");
    fake.channel(CH, 0, None);
    hub.write_config(&format!(
        "[omp]\npath = \"{}\"\n[lead]\nanswers = \"tool\"\nmodel = \"fake/primary\"\ncwd = \"{}\"\n{}",
        omp.display(), work.display(), fake.config(&token, OWNER, &[CH])
    ));
    hub.start();
    hub.until(WAIT, || {
        let status = hub.json(&["status", "discord", "--json"]);
        let lead = hub.json(&["chat", "status", "--json"]);
        (status["healthy"] == true && lead["phase"] == "live").then_some(())
    });
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let id = (u64::try_from(now).unwrap() - 1_420_070_400_000 - 100) << 22;
    let message = id.to_string();
    let reference = format!("discord:{CH}/{message}");
    fake.say(FakeDiscord::message(CH, id, OWNER, "수퍼킷 꺼 줘."));
    let db = rusqlite::Connection::open(hub.state().join("cataly.db")).unwrap();
    hub.until(WAIT, || {
        db.query_row(
            "SELECT EXISTS (SELECT 1 FROM handoffs h JOIN receipts r \
             ON (r.target, r.request_id) = (h.target, h.request_id) \
             JOIN inbox i ON i.id = r.inbox_id WHERE h.relay = 'discord' \
             AND h.message = ?1 AND i.state = 'delivered')",
            [&message],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
        .then_some(())
    });
    let settled = || -> bool {
        db.query_row(
            "SELECT settled_ms IS NOT NULL FROM owed_replies WHERE relay = 'discord' AND room = ?1 AND message = ?2",
            [CH, &message], |r| r.get(0),
        ).unwrap()
    };
    let (mut lead, _) = LeadBridge::connect(&hub);
    let (result, error) = lead.tool(&json!({
        "op":"hub.restart.result", "message":reference, "text":"Not final", "progress":true
    }));
    assert!(error && result.contains("final"), "{result}");
    let progress = json!({"op":"answer", "message":reference, "text":"I will check the setting.", "progress":true});
    for _ in 0..2 {
        let (result, error) = lead.tool(&progress);
        assert!(!error, "{result}");
    }
    assert_eq!(fake.bot_messages(CH).len(), 1);
    assert_eq!(
        fake.bot_messages(CH)[0]["content"],
        "I will check the setting."
    );
    assert!(!settled(), "a progress post is not a final answer");
    db.execute(
        "UPDATE owed_replies SET admitted_ms = admitted_ms - 1860000 WHERE relay = 'discord' AND room = ?1 AND message = ?2",
        [CH, &message],
    ).unwrap();
    let notice = lead.call("bridge.stop", &json!({"answered": false}));
    assert!(
        notice["context"]
            .as_str()
            .is_some_and(|s| s.contains(&message)),
        "an unfinished request must be reminded: {notice}"
    );
    let setting = json!({"op":"superkit.set", "message":reference, "enabled":false});
    let (result, error) = lead.tool(&setting);
    assert!(!error, "{result}");
    let (result, error) = lead.tool(&setting);
    assert!(error && result.contains("already used"), "{result}");
    assert!(!settled());

    drop(lead);
    assert!(hub.stop().success());
    hub.start();
    hub.until(WAIT, || {
        let status = hub.json(&["status", "discord", "--json"]);
        let lead = hub.json(&["chat", "status", "--json"]);
        (status["healthy"] == true && lead["phase"] == "live").then_some(())
    });
    assert!(!settled(), "the unfinished request survives a restart");
    let (mut lead, _) = LeadBridge::connect(&hub);
    let (result, error) = lead.tool(&progress);
    assert!(!error, "{result}");
    assert_eq!(
        fake.bot_messages(CH).len(),
        1,
        "restart does not duplicate progress"
    );

    let final_answer = json!({"op":"answer", "message":reference, "text":"The setting is off."});
    let prior = fake
        .calls("POST", &format!("/channels/{CH}/messages"))
        .len();
    fake.script_in(CH, &[500; 64]);
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| lead.tool(&final_answer));
        fake.wait(WAIT, |f| {
            (f.calls("POST", &format!("/channels/{CH}/messages")).len() > prior).then_some(())
        });
        assert!(!settled(), "a failed final post cannot settle the request");
        fake.unscript_in(CH);
        let _ = sent.join().unwrap();
    });
    hub.until(WAIT, || settled().then_some(()));
    let posted = fake.bot_messages(CH);
    assert_eq!(posted.len(), 2, "{posted:?}");
    assert_eq!(posted[1]["content"], "The setting is off.");
    hub.until(WAIT, || {
        let status = hub.json(&["chat", "status", "--json"]);
        (status["session"]["status"] == "idle" && status["session"]["input_blocked"] == false)
            .then_some(())
    });
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let blocked_id = (u64::try_from(now).unwrap() - 1_420_070_400_000) << 22;
    let blocked_message = blocked_id.to_string();
    fake.say(FakeDiscord::message(
        CH,
        blocked_id,
        OWNER,
        "Please check another task.",
    ));
    hub.until(WAIT, || {
        db.query_row(
            "SELECT EXISTS (SELECT 1 FROM handoffs h JOIN receipts r \
             ON (r.target, r.request_id) = (h.target, h.request_id) \
             JOIN inbox i ON i.id = r.inbox_id WHERE h.relay = 'discord' \
             AND h.message = ?1 AND i.state = 'delivered')",
            [&blocked_message],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
        .then_some(())
    });
    let blocked_ref = format!("discord:{CH}/{blocked_message}");
    let (result, error) = lead.tool(&json!({
        "op":"answer", "message":blocked_ref,
        "text":"Blocked: the service is unavailable.", "progress":true
    }));
    assert!(!error, "{result}");
    let (result, error) = lead.tool(&json!({
        "op":"answer", "message":blocked_ref,
        "text":"Blocked: the service is unavailable.", "progress":false
    }));
    assert!(!error, "{result}");
    let blocked_settled: bool = db.query_row(
        "SELECT settled_ms IS NOT NULL FROM owed_replies WHERE relay = 'discord' AND room = ?1 AND message = ?2",
        [CH, &blocked_message], |r| r.get(0),
    ).unwrap();
    assert!(blocked_settled);
    assert_eq!(
        fake.bot_messages(CH).last().unwrap()["content"],
        "Blocked: the service is unavailable."
    );
    assert!(hub.stop().success());
}
