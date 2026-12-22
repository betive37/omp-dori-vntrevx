//! The review of the owner's standing guidance: `[cataly] instructions` and `guidance_files`.
//!
//! `guidance.review` changes nothing: it hands Cataly the fixed procedure and each file's digest.
//! `guidance.apply` makes the edits the owner picked, on his word, once per message and file, only
//! while the file is as it was reviewed, and keeps a copy of the original beside it. Which edits
//! his words pick is Cataly's reading, as for any owner-bound op: this is the safe way to make the
//! change, not a barrier against another one. A weekly review is one of Cataly's own timers.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

use super::Hub;
use super::owner::{self, Word};
use super::persona;
use crate::config::file::{self, Snapshot};
use crate::params as p;

const PROCEDURE: &str = include_str!("../../assets/guidance-review.md");
/// One change at a time, `persona.set` included, so a second one sees the first.
pub(super) static WRITING: Mutex<()> = Mutex::const_new(());

/// One replacement: `old` is in the reviewed file exactly once.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    old: String,
    new: String,
}

/// The files under review, as configured.
fn files(hub: &Hub) -> Result<Vec<PathBuf>, String> {
    let config = hub.config();
    let lead = config.lead.as_ref().ok_or("Cataly is not configured")?;
    let own = lead.instructions.iter();
    Ok(own.chain(&lead.guidance_files).cloned().collect())
}

/// The file as it is now, with its text; the same checks as for the config file.
fn read(path: &Path) -> Result<(Snapshot, String), String> {
    let now = file::snapshot(path)?;
    let bytes = now
        .bytes
        .clone()
        .ok_or_else(|| format!("{} does not exist", path.display()))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8", path.display()))?;
    Ok((now, text))
}

/// `guidance.review`: the procedure and the files, never their text.
pub(crate) fn review(hub: &Hub) -> Result<String, String> {
    let files = files(hub)?;
    if files.is_empty() {
        return Err(
            "no guidance to review: neither [cataly] instructions nor guidance_files is set".into(),
        );
    }
    let mut out = format!("{}\n\nFiles under review:\n", PROCEDURE.trim_end());
    for path in files {
        let _ = match read(&path) {
            Ok((now, text)) => writeln!(
                out,
                "- {}: {} bytes, {} lines, digest {}",
                path.display(),
                text.len(),
                text.lines().count(),
                now.digest()
            ),
            Err(why) => writeln!(out, "- {}: cannot be changed: {why}", path.display()),
        };
    }
    Ok(out)
}

/// `old` with every edit made, each found in `old` itself, or why none is.
fn edited(old: &str, edits: &[Edit]) -> Result<String, String> {
    let mut spots = Vec::new();
    for (n, edit) in (1..).zip(edits) {
        match (old.find(&edit.old), old.rfind(&edit.old)) {
            _ if edit.old.is_empty() => return Err(format!("edit {n}: old is empty")),
            (Some(first), Some(last)) if first == last => {
                spots.push((first, first + edit.old.len(), edit.new.as_str(), n));
            }
            (None, _) => return Err(format!("edit {n}: old is not in the file")),
            _ => return Err(format!("edit {n}: old is in the file more than once")),
        }
    }
    spots.sort_unstable();
    let (mut new, mut done, mut before) = (String::with_capacity(old.len()), 0, 0);
    for (start, end, text, n) in spots {
        if start < done {
            return Err(format!("edits {before} and {n} overlap"));
        }
        new.push_str(old.get(done..start).unwrap_or_default());
        new.push_str(text);
        (done, before) = (end, n);
    }
    new.push_str(old.get(done..).unwrap_or_default());
    if new == old {
        return Err("the edits change nothing".into());
    }
    if new.trim().is_empty() {
        return Err("the edits would leave the file empty".into());
    }
    if block(old) != block(&new) {
        return Err("the edits touch the persona block; persona.set changes that".into());
    }
    Ok(new)
}

/// The persona block with its marker lines.
fn block(text: &str) -> Option<&str> {
    persona::find(text).and_then(|(at, ..)| text.get(at))
}

/// Keeps the original beside the file, named by its digest; one already kept is left as it is.
fn keep(path: &Path, now: &Snapshot, text: &str) -> Result<PathBuf, String> {
    let digest = now.digest();
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.bak", digest.get(..12).unwrap_or(&digest)));
    let copy = path.with_file_name(name);
    let kept = file::snapshot(&copy)?;
    if kept.bytes.is_none() {
        file::publish_in_place(&copy, &kept, text.as_bytes())?;
    } else if kept.bytes != now.bytes {
        return Err(format!("{} holds something else", copy.display()));
    }
    Ok(copy)
}

/// `guidance.apply` on the owner's word `word`. His message is spent last, just before the write.
pub(crate) async fn apply(hub: &Hub, word: &Word, input: &Value) -> Result<String, String> {
    let path = PathBuf::from(p::PATH.need(input, 4096, true)?);
    let digest = p::DIGEST.need(input, 64, true)?;
    let edits = p::EDITS.raw(input).cloned().unwrap_or_default();
    let edits: Vec<Edit> = serde_json::from_value(edits)
        .map_err(|_| "edits: a list of {old, new}, both strings".to_string())?;
    // As configured, so another spelling of the path is not another use of the message.
    let path = files(hub)?
        .into_iter()
        .find(|f| *f == path)
        .ok_or("path: not a file guidance.review lists; nothing was written")?;
    let what = format!("guidance.apply:{}", path.display());
    let _one = WRITING.lock().await;
    let nothing = |why: String| format!("{why}; nothing was written");
    let (now, old) = read(&path).map_err(nothing)?;
    if now.digest() != digest {
        let why = format!(
            "{} changed since that review: review it again",
            path.display()
        );
        return Err(nothing(why));
    }
    let new = edited(&old, &edits).map_err(nothing)?;
    file::check_fits(&path, &now, new.as_bytes()).map_err(nothing)?;
    owner::preflight(&hub.store, word, &what).await?;
    let copy = keep(&path, &now, &old).map_err(nothing)?;
    file::check_unchanged(&path, &now)?;
    owner::once(&hub.store, word, &what).await?;
    file::publish_in_place(&path, &now, new.as_bytes()).map_err(|e| {
        let copy = copy.display();
        format!(
            "{e}. Check the file against its original in {copy}; this message is used up for it"
        )
    })?;
    Ok(format!(
        "{} edit(s) made in {}: {} -> {} bytes, {} -> {} lines, digest now {}. The original is kept in {}. Your \
         instructions file is read when your session next starts (chat.restart on the owner's word); tell him so.",
        edits.len(),
        path.display(),
        old.len(),
        new.len(),
        old.lines().count(),
        new.lines().count(),
        crate::config::sha256_hex(new.as_bytes()),
        copy.display(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rules restated without sorting: mark each byte an edit owns, then rebuild.
    fn reference(old: &str, edits: &[Edit]) -> Option<String> {
        let mut owner = vec![None; old.len()];
        let mut starts = vec![None; old.len()];
        for (n, e) in edits.iter().enumerate() {
            let at: Vec<usize> = (0..old.len())
                .filter(|&i| !e.old.is_empty() && old.as_bytes()[i..].starts_with(e.old.as_bytes()))
                .collect();
            let [at] = at[..] else { return None };
            for slot in &mut owner[at..at + e.old.len()] {
                if slot.replace(n).is_some() {
                    return None;
                }
            }
            starts[at] = Some(n);
        }
        let mut new = Vec::new();
        for (i, byte) in old.bytes().enumerate() {
            if let Some(n) = starts[i] {
                new.extend_from_slice(edits[n].new.as_bytes());
            }
            if owner[i].is_none() {
                new.push(byte);
            }
        }
        let new = String::from_utf8(new).unwrap();
        (new != old && !new.trim().is_empty()).then_some(new)
    }

    /// Every text of up to `max` letters.
    fn texts(letters: &[&str], max: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut last = all.clone();
        for _ in 0..max {
            last = last
                .iter()
                .flat_map(|t| letters.iter().map(move |l| format!("{t}{l}")))
                .collect();
            all.extend(last.iter().cloned());
        }
        all
    }

    /// All files of up to four letters, with no, one or two edits in both orders.
    #[test]
    fn edits_agree_with_the_plain_rules_over_every_small_case() {
        let letters = ["a", "가", "\n"];
        let mut edits = Vec::new();
        for old in texts(&letters, 2) {
            for new in ["", "a", "나a"] {
                edits.push(Edit {
                    old: old.clone(),
                    new: new.into(),
                });
            }
        }
        let (mut made, mut refused) = (0, 0);
        let mut check = |old: &str, edits: &[Edit]| {
            let got = edited(old, edits).ok();
            assert_eq!(got, reference(old, edits), "{old:?} {edits:?}");
            *(if got.is_some() {
                &mut made
            } else {
                &mut refused
            }) += 1;
        };
        for old in texts(&letters, 4) {
            check(&old, &[]);
            for a in &edits {
                check(&old, std::slice::from_ref(a));
                for b in &edits {
                    check(&old, &[a.clone(), b.clone()]);
                }
            }
        }
        assert!(made > 1000 && refused > 1000, "{made} {refused}");
    }

    #[test]
    fn the_persona_block_stays_as_it_is() {
        let persona = "<!-- cataly persona: set on x -->\nBe kind.\n<!-- /cataly persona -->\n";
        let old = format!("one\n{persona}two\n");
        let run = |from: &str, to: &str| {
            edited(
                &old,
                &[Edit {
                    old: from.into(),
                    new: to.into(),
                }],
            )
        };
        assert_eq!(run("one\n", "").unwrap(), format!("{persona}two\n"));
        assert_eq!(run("two", "2").unwrap(), format!("one\n{persona}2\n"));
        for (from, to) in [
            ("Be kind.", "Be rude."),
            (persona, ""),
            ("one\n<!--", "<!--x"),
            ("-->\ntwo", "-->two"),
            (
                "one",
                "<!-- cataly persona -->\nx\n<!-- /cataly persona -->",
            ),
        ] {
            assert!(run(from, to).unwrap_err().contains("persona"), "{from}");
        }
    }
}
