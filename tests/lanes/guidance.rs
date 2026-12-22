//! `guidance.review` and `guidance.apply`: the owner's guidance files change only on his word, only
//! as reviewed, and never lose their original.

use super::*;

const MINE: &str = "Answer in Korean.\nUse the old script until May.\nNever spend money.\n";
const MORE: &str = "Answer in Korean.\nKeep reports short.\n";
/// Words of the files and edits, which no refusal, result or stored event may repeat.
const TEXT: [&str; 4] = ["Korean", "old script", "spend money", "reports short"];

fn private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    mode(path, 0o600);
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The digest `guidance.review` lists for `path`.
fn digest(review: &str, path: &Path) -> String {
    let line = format!("- {}: ", path.display());
    let line = review.lines().find(|l| l.starts_with(&line)).unwrap();
    line.rsplit_once("digest ").expect(line).1.to_string()
}

/// The copies of the originals beside `path`.
fn copies(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().unwrap().to_str().unwrap();
    std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let found = p.file_name().unwrap().to_str().unwrap();
            found != name && found.starts_with(name)
        })
        .collect()
}

fn hub() -> (FakeDiscord, TestHub, PathBuf, PathBuf) {
    let (fake, hub, _work) = discord_lane_hub_with(|hub| {
        let (mine, more) = (hub.root.join("mine.md"), hub.root.join("more.md"));
        private(&mine, MINE);
        private(&more, MORE);
        format!(
            "instructions = \"{}\"\nguidance_files = [\"{}\"]\n",
            mine.display(),
            more.display()
        )
    });
    let (mine, more) = (hub.root.join("mine.md"), hub.root.join("more.md"));
    (fake, hub, mine, more)
}

/// Every combination of the conditions: the first one unmet names the refusal, the file keeps its
/// bytes and the owner's message is not spent, so the last call, with all met, still runs on it.
#[test]
fn every_unmet_condition_refuses_and_leaves_the_owners_message_unspent() {
    let (fake, mut hub, mine, more) = hub();
    let (mut b, meta) = lead_bridge(&hub);
    let s = meta["session"].clone();
    let said = owner_says(&fake, &hub, 800_000_000_000_000_701, "1222-1 please");
    let (review, err) = lead_tool(&mut b, &s, "review", json!({ "op": "guidance.review" }));
    assert!(!err, "{review}");
    let now = digest(&review, &mine);
    let copy = mine.with_file_name(format!("mine.md.{}.bak", &now[..12]));
    // Refusals of the edits themselves: none repeats the text, spends the message or keeps a copy.
    let edit = |old: &str, new: &str| json!({ "old": old, "new": new });
    for (n, (edits, why)) in [
        (json!([]), "change nothing"),
        (json!([edit("", "Korean")]), "old is empty"),
        (json!([edit(".\n", "Korean")]), "more than once"),
        (
            json!([edit("in Korean", ""), edit("Korean.", "")]),
            "overlap",
        ),
        (json!([edit("Korean", "Korean")]), "change nothing"),
        (json!([edit(MINE, "")]), "file empty"),
        (json!([{ "old": "Korean" }]), "a list of {old, new}"),
    ]
    .into_iter()
    .enumerate()
    {
        let input = json!({ "op": "guidance.apply", "message": said.own, "path": mine,
                            "digest": now, "edits": edits });
        let (answer, err) = lead_tool(&mut b, &s, &format!("edits{n}"), input);
        assert!(err && answer.contains(why), "{why}: {answer}");
        assert!(!TEXT.iter().any(|t| answer.contains(t)), "{why}: {answer}");
        assert_eq!(
            (read(&mine).as_str(), copy.exists()),
            (MINE, false),
            "{why}"
        );
    }
    private(
        &more,
        &format!("{MORE}{}", "x".repeat((1 << 20) - MORE.len())),
    );
    let (full, _) = lead_tool(&mut b, &s, "full", json!({ "op": "guidance.review" }));
    let input = json!({ "op": "guidance.apply", "message": said.own, "path": more,
                        "digest": digest(&full, &more), "edits": [edit("Korean", "Korean!")] });
    let (answer, err) = lead_tool(&mut b, &s, "grow", input);
    assert!(err && answer.contains("larger than 1 MiB"), "{answer}");
    assert_eq!(copies(&more), Vec::<PathBuf>::new());
    for met in 0_u8..64 {
        let is = |bit: u8| met & (1 << bit) != 0;
        mode(&mine, if is(2) { 0o600 } else { 0o644 });
        if is(5) {
            let _ = std::fs::remove_file(&copy);
        } else {
            private(&copy, "someone else's");
        }
        let old = if is(4) {
            "Use the old script until May.\n"
        } else {
            "Answer in English."
        };
        let input = json!({
            "op": "guidance.apply",
            "message": if is(0) { &said.own } else { &said.stranger },
            "path": if is(1) { mine.clone() } else { hub.root.join("other.md") },
            "digest": if is(3) { now.clone() } else { "0".repeat(64) },
            "edits": [{ "old": old, "new": "" }],
        });
        let (answer, err) = lead_tool(&mut b, &s, &format!("apply{met}"), input);
        for text in TEXT {
            assert!(
                !answer.contains(text),
                "{met:06b} repeats {text:?}: {answer}"
            );
        }
        let expected = match (0..6).find(|bit| !is(*bit)) {
            Some(0) => "not an owner message",
            Some(1) => "not a file guidance.review lists",
            Some(2) => "chmod go",
            Some(3) => "review it again",
            Some(4) => "edit 1: old is not in the file",
            Some(_) => "holds something else",
            None => "1 edit(s) made",
        };
        assert!(answer.contains(expected), "{met:06b}: {answer}");
        assert_eq!(err, met != 63, "{met:06b}: {answer}");
        let kept = if err {
            MINE
        } else {
            "Answer in Korean.\nNever spend money.\n"
        };
        assert_eq!(read(&mine), kept, "{met:06b}");
    }
    assert_eq!(read(&copy), MINE);
    assert_eq!(
        std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(b);
    hub.stop();
}

/// One answer changes each file once, also over a hub restart; a forward or a quoted message is no
/// answer, a file edited since the review and a symlink are left alone, and no event keeps the text.
#[test]
fn one_answer_changes_each_reviewed_file_once() {
    let (fake, mut hub, mine, more) = hub();
    let (mut b, meta) = lead_bridge(&hub);
    let mut s = meta["session"].clone();
    let said = owner_says(&fake, &hub, 800_000_000_000_000_711, "1222-1 and 1222-2");
    let mut n = 0;
    let mut call = |b: &mut Bridge, s: &Value, input: Value| {
        n += 1;
        lead_tool(b, s, &format!("guidance{n}"), input)
    };
    let review = json!({ "op": "guidance.review" });
    let apply = |path: &Path, digest: &str, old: &str, message: &str| {
        json!({ "op": "guidance.apply", "message": message, "path": path, "digest": digest,
                "edits": [{ "old": old, "new": "" }] })
    };

    let (first, err) = call(&mut b, &s, review.clone());
    assert!(!err, "{first}");
    for text in TEXT {
        assert!(!first.contains(text), "{first}");
    }
    let (at_mine, at_more) = (digest(&first, &mine), digest(&first, &more));
    let line = "Answer in Korean.\n";
    for message in [&said.forward, &said.quoted] {
        let (why, err) = call(&mut b, &s, apply(&more, &at_more, line, message));
        assert!(err, "{why}");
    }
    let (done, err) = call(&mut b, &s, apply(&more, &at_more, line, &said.own));
    assert!(!err && done.contains("chat.restart"), "{done}");
    assert_eq!(read(&more), "Keep reports short.\n");
    let (after, _) = call(&mut b, &s, review.clone());
    let now = format!("digest now {}.", digest(&after, &more));
    assert!(done.contains(&now), "{done}");

    // The owner edits the other file after the review: his edit stays, his message is not spent.
    private(&mine, &format!("{MINE}Mine.\n"));
    let (why, err) = call(&mut b, &s, apply(&mine, &at_mine, line, &said.own));
    assert!(err && why.contains("review it again"), "{why}");
    assert_eq!(read(&mine), format!("{MINE}Mine.\n"));
    let (again, _) = call(&mut b, &s, review.clone());
    let (done, err) = call(
        &mut b,
        &s,
        apply(&mine, &digest(&again, &mine), line, &said.own),
    );
    assert!(!err, "{done}");
    assert_eq!(copies(&mine).len(), 1);

    // Restarted: the message stays spent for this file, and a repeated call changes nothing.
    drop(b);
    hub.stop();
    start(&mut hub);
    let (mut b, meta) = lead_bridge(&hub);
    s = meta["session"].clone();
    let (why, err) = call(&mut b, &s, apply(&more, &at_more, line, &said.own));
    assert!(err && why.contains("review it again"), "{why}");
    let (again, _) = call(&mut b, &s, review.clone());
    let kept = copies(&more);
    // Another spelling of the path is the same file.
    let dotted = more.parent().unwrap().join(".").join("more.md");
    for path in [&more, &dotted] {
        let spent = apply(path, &digest(&again, &more), "Keep", &said.own);
        let (why, err) = call(&mut b, &s, spent);
        assert!(err && why.contains("once per owner message"), "{why}");
    }
    assert_eq!(copies(&more), kept);
    assert_eq!(read(&more), "Keep reports short.\n");

    let target = hub.root.join("target.md");
    std::fs::rename(&more, &target).unwrap();
    std::os::unix::fs::symlink(&target, &more).unwrap();
    let (again, err) = call(&mut b, &s, review);
    assert!(
        !err && again.contains("cannot be changed") && again.contains("symlink"),
        "{again}"
    );
    let events = serde_json::to_string(&hub.events()).unwrap();
    assert!(events.contains("guidance.apply"), "the change is on record");
    for text in TEXT {
        assert!(!events.contains(text), "{text:?} is in the events");
    }
    drop(b);
    hub.stop();
}
