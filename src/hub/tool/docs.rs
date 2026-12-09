//! Cataly's own documentation, embedded in the binary so that Cataly, a work session and the owner
//! read the pages of the version that runs, not the repository's latest: `docs.list`, `docs.read`
//! and `docs.search` on both tools, and `cataly docs`. Read-only; every answer is bounded.
//!
//! The pages are an explicit list (DESIGN 10.1: no build script for this). A test checks every
//! page against its file and every Markdown file under `docs/` against this list or its
//! exclusions, so a new page is a decision rather than an omission.

use std::fmt::Write as _;

use serde_json::Value;

use crate::params as p;

/// One embedded page.
pub(crate) struct Page {
    /// The name the ops and `cataly docs` take.
    pub(crate) name: &'static str,
    /// The file it was embedded from, relative to the repository.
    pub(crate) source: &'static str,
    /// What it answers, for the list.
    about: &'static str,
    /// The file's text as it was built.
    pub(crate) text: &'static str,
}

/// A page with its text embedded from `source`.
macro_rules! page {
    ($name:literal, $source:literal, $about:literal) => {
        Page {
            name: $name,
            source: $source,
            about: $about,
            text: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $source)),
        }
    };
}

/// The embedded pages, in the order the list shows them.
pub(crate) const PAGES: &[Page] = &[
    page!(
        "config",
        "docs/config.md",
        "every config.toml setting with its default and range, the files and folders, setup, \
         service, jobs and workers"
    ),
    page!(
        "readme",
        "README.md",
        "what Cataly does and does not do, install, first setup, everyday commands, several PCs"
    ),
    page!(
        "decisions",
        "docs/decisions.md",
        "the owner's product decisions that shape what Cataly does"
    ),
    page!(
        "principles",
        "docs/principles.md",
        "the design principles every change is judged by"
    ),
];

/// Lines `docs.read` shows when the call names no count, and the most it shows.
const READ_LINES: usize = 200;
const READ_LINES_MAX: usize = 500;
/// The most bytes one `docs.read` answer has, header and continue hint included; the rest is a
/// `from` away. A single line longer than that is cut, marked with [`CUT`].
const READ_BYTES_MAX: usize = 32 * 1024;
/// What ends a line cut to fit.
const CUT: char = '…';
/// Matching lines `docs.search` shows when the call names no count, and the most it shows.
const HITS: usize = 20;
pub(crate) const HITS_MAX: usize = 100;
/// Characters of one matching line shown, and of the heading it sits under; `docs.read` shows
/// the line whole.
const HIT_CHARS: usize = 240;
const HEADING_CHARS: usize = 80;
/// The longest page name and query, in characters, and the most words of a query that count.
const PAGE_MAX: usize = 64;
const QUERY_MAX: usize = 200;
const TERMS_MAX: usize = 8;

/// Runs one `docs.*` op of either tool.
pub(crate) fn call(op: &str, input: &Value) -> Result<String, String> {
    match op {
        "list" => Ok(list()),
        "read" => {
            let page = page(input)?.ok_or_else(|| format!("page is required; {}", page_names()))?;
            let total = page.text.lines().count();
            let from = whole(&p::FROM, input, 1, total)?.unwrap_or(1);
            let count = whole(&p::COUNT, input, 1, READ_LINES_MAX)?.unwrap_or(READ_LINES);
            read(page, from, count)
        }
        "search" => {
            let page = page(input)?;
            let query = p::QUERY.text(input).ok_or("query is required")?;
            let count = whole(&p::COUNT, input, 1, HITS_MAX)?.unwrap_or(HITS);
            search(query, page, count)
        }
        other => Err(format!(
            "unknown op docs.{other}; the docs ops are docs.list, docs.read and docs.search"
        )),
    }
}

/// A whole number from `min` to `max`, `None` when the field is not given; anything else given
/// is refused rather than bent into range.
fn whole(param: &p::Param, input: &Value, min: usize, max: usize) -> Result<Option<usize>, String> {
    if param.raw(input).is_none_or(Value::is_null) {
        return Ok(None);
    }
    param
        .int(input)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (min..=max).contains(n))
        .map(Some)
        .ok_or_else(|| {
            format!(
                "{} must be a whole number from {min} to {max}",
                param.name()
            )
        })
}

/// The page the input names, `None` when it names none.
fn page(input: &Value) -> Result<Option<&'static Page>, String> {
    let Some(given) = p::PAGE.raw(input).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    find(given.as_str().unwrap_or_default()).map(Some)
}

/// "the pages are …", for refusals.
fn page_names() -> String {
    let names: Vec<&str> = PAGES.iter().map(|p| p.name).collect();
    format!("the pages are {}", names.join(", "))
}

/// The pages, with their sizes and what each answers.
pub(crate) fn list() -> String {
    let mut out = format!(
        "Cataly {} documentation, as built into this version:\n",
        env!("CARGO_PKG_VERSION")
    );
    for page in PAGES {
        let _ = writeln!(
            out,
            "- {} ({}, {} lines): {}",
            page.name,
            page.source,
            page.text.lines().count(),
            page.about
        );
    }
    out.trim_end().to_string()
}

/// The page `name` names: its list name or its file (`config`, `config.md`, `docs/config.md`),
/// in any case. A name that is empty, longer than [`PAGE_MAX`] or on several lines, or names no
/// page, is refused with the list of names.
pub(crate) fn find(name: &str) -> Result<&'static Page, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > PAGE_MAX || name.contains(char::is_control) {
        return Err(format!(
            "page must be one page name of 1 to {PAGE_MAX} characters; {}",
            page_names()
        ));
    }
    let wanted = name.to_lowercase();
    let wanted = wanted.strip_prefix("docs/").unwrap_or(&wanted);
    let wanted = wanted.strip_suffix(".md").unwrap_or(wanted);
    PAGES
        .iter()
        .find(|p| p.name == wanted)
        .ok_or_else(|| format!("no page {name}; {}", page_names()))
}

/// Lines `from` (1-based) on of `page`, at most `count` of them, each after its number, and where
/// to continue when the page goes on; the whole answer at most [`READ_BYTES_MAX`] bytes.
pub(crate) fn read(page: &Page, from: usize, count: usize) -> Result<String, String> {
    let total = page.text.lines().count();
    if from == 0 || from > total {
        return Err(format!("from must be a whole number from 1 to {total}"));
    }
    let header = |last: usize| {
        format!(
            "{} ({}), lines {from}-{last} of {total}:\n",
            page.name, page.source
        )
    };
    let hint = |last: usize| {
        format!(
            "[{} more lines: docs.read page {} from {}]",
            total - last,
            page.name,
            last + 1
        )
    };
    // Room for the header and the hint at their longest, whatever the read ends at.
    let hint_max = format!(
        "[{total} more lines: docs.read page {} from {total}]",
        page.name
    );
    let mut room = READ_BYTES_MAX.saturating_sub(header(total).len() + hint_max.len());
    let mut body = String::new();
    let mut last = from - 1;
    for (n, line) in page.text.lines().enumerate().skip(from - 1).take(count) {
        let number = n + 1;
        let numbered = format!("{number}: {line}\n");
        if numbered.len() <= room {
            room -= numbered.len();
            body.push_str(&numbered);
        } else if number == from {
            // One line longer than the whole answer: as much of it as fits, marked cut.
            let keep = room.saturating_sub(CUT.len_utf8() + 1);
            let mut end = keep.min(numbered.len());
            while !numbered.is_char_boundary(end) {
                end -= 1;
            }
            body.push_str(&numbered[..end]);
            body.push(CUT);
            body.push('\n');
            room = 0;
        } else {
            break;
        }
        last = number;
    }
    let mut out = header(last);
    out.push_str(&body);
    if last < total {
        out.push_str(&hint(last));
    }
    Ok(out.trim_end().to_string())
}

/// A query that is one line of 1 to [`QUERY_MAX`] characters, trimmed.
fn query(text: &str) -> Result<&str, String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > QUERY_MAX || text.contains(char::is_control) {
        return Err(format!(
            "query must be one line of 1 to {QUERY_MAX} characters"
        ));
    }
    Ok(text)
}

/// `text` on one line, blanks folded, cut to `max` characters and marked when it is longer.
fn cut(text: &str, max: usize) -> String {
    let mut shown = crate::relay::text::one_line(text, max + 1);
    if shown.chars().count() > max {
        shown = shown
            .chars()
            .take(max)
            .collect::<String>()
            .trim_end()
            .to_string();
        shown.push(CUT);
    }
    shown
}

/// One line that holds words of the query.
struct Hit {
    page: &'static Page,
    number: usize,
    heading: &'static str,
    line: &'static str,
    /// How many of the query's words the line holds.
    terms: usize,
}

/// The lines of every page (or of `only`) that hold words of `query`, in any case: those holding
/// more of its words first, then in page and line order; at most `limit`, each with the heading
/// it sits under.
pub(crate) fn search(
    query: &str,
    only: Option<&'static Page>,
    limit: usize,
) -> Result<String, String> {
    let query = self::query(query)?;
    match only {
        Some(page) => Ok(search_in(
            std::slice::from_ref(page),
            page.name,
            query,
            limit,
        )),
        None => Ok(search_in(PAGES, "the documentation", query, limit)),
    }
}

fn search_in(pages: &'static [Page], scope: &str, query: &str, limit: usize) -> String {
    let mut terms: Vec<String> = Vec::new();
    for word in query.split_whitespace().map(str::to_lowercase) {
        if !terms.contains(&word) && terms.len() < TERMS_MAX {
            terms.push(word);
        }
    }
    let mut hits = Vec::new();
    for page in pages {
        let lower = page.text.to_lowercase();
        let mut heading = "";
        let mut fenced = false;
        for (n, (line, folded)) in page.text.lines().zip(lower.lines()).enumerate() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
            } else if !fenced && line.starts_with('#') {
                heading = line.trim_start_matches('#').trim();
            }
            let held = terms.iter().filter(|t| folded.contains(t.as_str())).count();
            if held > 0 {
                hits.push(Hit {
                    page,
                    number: n + 1,
                    heading,
                    line,
                    terms: held,
                });
            }
        }
    }
    if hits.is_empty() {
        return format!("no line of {scope} holds any of: {}", terms.join(" "));
    }
    // A stable sort keeps page and line order among lines that hold as many words.
    hits.sort_by_key(|h| std::cmp::Reverse(h.terms));
    let mut out = format!(
        "{} matching lines, the {} best first:\n",
        hits.len(),
        hits.len().min(limit)
    );
    for h in hits.iter().take(limit) {
        let under = if h.heading.is_empty() {
            String::new()
        } else {
            format!(" ({})", cut(h.heading, HEADING_CHARS))
        };
        let shown = cut(h.line, HIT_CHARS);
        let _ = writeln!(out, "{}:{}{under}: {shown}", h.page.name, h.number);
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    /// Markdown files under `docs/` that are not embedded, each for a reason: records of how
    /// Cataly was built and measured, contributor and design notes, and older release notes.
    const NOT_EMBEDDED: &[&str] = &[
        // Provenance records and the third-party licence list: for contributors and auditors.
        "docs/cleanroom-log.md",
        "docs/provenance.md",
        "docs/third-party.md",
        // Benchmark history; large and of no use to answer the owner.
        "docs/measurements.md",
        // A manual test plan for maintainers, in Korean.
        "docs/workers-checklist.md",
        // Design notes for contributors; the settings they led to are in config.md.
        "docs/design/hosted-tools.md",
        "docs/design/lead-resume.md",
        "docs/design/workers.md",
        // Release notes of older versions.
        "docs/changelog/0.1.md",
        "docs/changelog/0.2.0-0.2.10.md",
        // A maintainer's review helper, not part of Cataly.
        "docs/gemini/README.md",
        "docs/gemini/reviewer-gemini.md",
        "docs/gemini/gemini-task/SKILL.md",
    ];

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    fn markdown_under(dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                markdown_under(&path, out);
            } else if path.extension().is_some_and(|e| e == "md") {
                let relative = path.strip_prefix(root()).unwrap();
                out.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }

    /// Each page is its file as it is on disk, so a page whose source moved or changed after a
    /// stale build is caught.
    #[test]
    fn every_page_is_its_file() {
        for page in PAGES {
            let on_disk = std::fs::read_to_string(root().join(page.source)).unwrap();
            assert!(
                page.text == on_disk,
                "{} differs from {}",
                page.name,
                page.source
            );
            assert_eq!(find(page.name).unwrap().source, page.source);
        }
    }

    /// Every Markdown file under `docs/` is embedded or excluded on purpose, and every exclusion
    /// still names a file.
    #[test]
    fn every_docs_page_is_embedded_or_excluded() {
        let mut found = Vec::new();
        markdown_under(&root().join("docs"), &mut found);
        for file in &found {
            let embedded = PAGES.iter().any(|p| p.source == file);
            let excluded = NOT_EMBEDDED.contains(&file.as_str());
            assert!(
                embedded ^ excluded,
                "{file}: embed it in PAGES or list it in NOT_EMBEDDED (exactly one)"
            );
        }
        for file in NOT_EMBEDDED {
            assert!(found.iter().any(|f| f == file), "{file} no longer exists");
        }
    }

    /// The list names every page with its file and line count.
    #[test]
    fn the_list_names_every_page() {
        let list = call("list", &json!({})).unwrap();
        for page in PAGES {
            let lines = page.text.lines().count();
            assert!(
                list.contains(&format!("- {} ({}, {lines} lines)", page.name, page.source)),
                "{list}"
            );
        }
    }

    /// A read shows numbered lines from `from`, at most `count`, and where to go on.
    #[test]
    fn read_pages_through_a_page() {
        let page = find("config").unwrap();
        let total = page.text.lines().count();
        let lines: Vec<&str> = page.text.lines().collect();
        let first = call("read", &json!({ "page": "config", "count": 3 })).unwrap();
        assert!(first.starts_with(&format!(
            "config (docs/config.md), lines 1-3 of {total}:\n1: {}\n2: {}\n3: {}\n",
            lines[0], lines[1], lines[2]
        )));
        assert!(
            first.ends_with(&format!(
                "[{} more lines: docs.read page config from 4]",
                total - 3
            )),
            "{first}"
        );
        let next = call(
            "read",
            &json!({ "page": "docs/config.md", "from": 4, "count": 2 }),
        )
        .unwrap();
        assert!(
            next.contains(&format!("\n4: {}\n5: {}\n", lines[3], lines[4])),
            "{next}"
        );
        let tail = call("read", &json!({ "page": "config", "from": total })).unwrap();
        assert!(tail.ends_with(&format!("{total}: {}", lines[total - 1].trim_end())));
        assert!(!tail.contains("more lines"), "{tail}");
        let past = call("read", &json!({ "page": "config", "from": total + 1 })).unwrap_err();
        assert_eq!(
            past,
            format!("from must be a whole number from 1 to {total}")
        );
    }

    /// No whole answer is longer than the byte cap, from any line of the largest page, and a
    /// read the cap cut says where to continue.
    #[test]
    fn a_read_is_bounded() {
        let page = find("config").unwrap();
        let total = page.text.lines().count();
        let mut cut = 0;
        for from in 1..=total {
            let out = read(page, from, READ_LINES_MAX).unwrap();
            assert!(
                out.len() <= READ_BYTES_MAX,
                "from {from}: {} bytes",
                out.len()
            );
            let shown = out.lines().count() - 1 - usize::from(out.ends_with(']'));
            if shown < READ_LINES_MAX && from + shown <= total {
                cut += 1;
                assert!(
                    out.ends_with(&format!("from {}]", from + shown)),
                    "from {from}"
                );
            }
        }
        assert!(cut > 0, "the byte cap never cut a read");
        let asked = call("read", &json!({ "page": "config", "count": 500 })).unwrap();
        assert_eq!(asked, read(page, 1, READ_LINES_MAX).unwrap());
    }

    /// A line longer than the cap alone is cut on a character boundary and marked, and the read
    /// goes on from the next line.
    #[test]
    fn a_line_longer_than_the_cap_is_cut() {
        static LONG: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("short\n{}\nend\n", "é".repeat(40_000)));
        let page = Page {
            name: "long",
            source: "long.md",
            about: "",
            text: LONG.as_str(),
        };
        let first = read(&page, 1, READ_LINES_MAX).unwrap();
        assert_eq!(
            first,
            "long (long.md), lines 1-1 of 3:\n1: short\n[2 more lines: docs.read page long from 2]"
        );
        let out = read(&page, 2, READ_LINES_MAX).unwrap();
        assert!(out.len() <= READ_BYTES_MAX, "{} bytes", out.len());
        assert!(out.len() > READ_BYTES_MAX - 100, "{} bytes", out.len());
        let line = out.lines().find(|l| l.starts_with("2: ")).unwrap();
        assert!(line.ends_with("é…"), "{}", &line[line.len() - 20..]);
        assert!(out.ends_with("…\n[1 more lines: docs.read page long from 3]"));
    }

    /// A field given out of its range is refused, never bent into it; a missing one takes its
    /// default. A page name is checked the same way by both ops and never echoed long or on
    /// several lines.
    #[test]
    fn inputs_out_of_range_are_refused() {
        let total = find("config").unwrap().text.lines().count();
        for count in [json!(0), json!(-1), json!(501), json!("x"), json!(1.5)] {
            let err = call("read", &json!({ "page": "config", "count": count })).unwrap_err();
            assert_eq!(err, "count must be a whole number from 1 to 500", "{count}");
        }
        let err = call("search", &json!({ "query": "idle", "count": 101 })).unwrap_err();
        assert_eq!(err, "count must be a whole number from 1 to 100");
        for from in [json!(0), json!(-3), json!(total + 1)] {
            let err = call("read", &json!({ "page": "config", "from": from })).unwrap_err();
            assert_eq!(
                err,
                format!("from must be a whole number from 1 to {total}"),
                "{from}"
            );
        }
        let names = "the pages are config, readme, decisions, principles";
        let long = "x".repeat(1000);
        for op in ["read", "search"] {
            for page in [json!(""), json!(" "), json!(7), json!(long), json!("a\nb")] {
                let err = call(op, &json!({ "page": page, "query": "idle" })).unwrap_err();
                assert_eq!(
                    err,
                    format!("page must be one page name of 1 to 64 characters; {names}"),
                    "{op} {page}"
                );
            }
        }
        // As every op reads its input: a number written as text counts, and null is not given.
        let read = |input: Value| call("read", &input).unwrap();
        assert_eq!(
            read(json!({ "page": "config", "count": "2", "from": "3" })),
            read(json!({ "page": "config", "count": 2, "from": 3 }))
        );
        assert_eq!(
            read(json!({ "page": "config", "count": null, "from": null })),
            read(json!({ "page": "config" }))
        );
        assert_eq!(
            call("search", &json!({ "query": "idle_sleep", "page": null })),
            call("search", &json!({ "query": "idle_sleep" }))
        );
        let unknown = call("read", &json!({ "page": "x".repeat(64) })).unwrap_err();
        assert_eq!(unknown, format!("no page {}; {names}", "x".repeat(64)));
        for query in ["a\nb".to_string(), "q".repeat(201)] {
            let err = call("search", &json!({ "query": query })).unwrap_err();
            assert_eq!(
                err, "query must be one line of 1 to 200 characters",
                "{query:.20}"
            );
        }
        let direct = search(&"q".repeat(201), None, 1).unwrap_err();
        assert_eq!(direct, "query must be one line of 1 to 200 characters");
    }

    /// An unknown page is refused with the names of the pages.
    #[test]
    fn an_unknown_page_is_refused_with_the_list() {
        let err = call("read", &json!({ "page": "DESIGN.md" })).unwrap_err();
        assert_eq!(
            err,
            "no page DESIGN.md; the pages are config, readme, decisions, principles"
        );
        let err = call("search", &json!({ "page": "nope", "query": "idle" })).unwrap_err();
        assert!(
            err.starts_with("no page nope; the pages are config"),
            "{err}"
        );
        assert!(find("README.md").is_ok() && find("Config").is_ok());
    }

    /// A page made for the search tests.
    const SAMPLE: &[Page] = &[Page {
        name: "sample",
        source: "sample.md",
        about: "",
        text: "# Top\nAlpha only\n```toml\n# alpha beta inside a block\n```\n## `[part]`\nbeta and ALPHA\n",
    }];

    /// A search finds the lines that hold the words, in any case, with page, line number and the
    /// heading they sit under (a comment in a code block is no heading); lines holding more of
    /// the words come first, then in line order, and the limit cuts.
    #[test]
    fn search_ranks_and_names_page_line_and_heading() {
        let out = search_in(SAMPLE, "sample", "alpha BETA", 10);
        assert_eq!(
            out,
            "3 matching lines, the 3 best first:\n\
             sample:4 (Top): # alpha beta inside a block\n\
             sample:7 (`[part]`): beta and ALPHA\n\
             sample:2 (Top): Alpha only"
        );
        let cut = search_in(SAMPLE, "sample", "alpha", 1);
        assert_eq!(
            cut,
            "3 matching lines, the 1 best first:\n\
             sample:2 (Top): Alpha only"
        );
        assert_eq!(
            search_in(SAMPLE, "sample", "zzqxv", 5),
            "no line of sample holds any of: zzqxv"
        );
    }

    /// The real pages answer a search for a setting with the line and section it is in.
    #[test]
    fn search_finds_a_setting_in_config() {
        let page = find("config").unwrap();
        let (n, line) = page
            .text
            .lines()
            .enumerate()
            .find(|(_, l)| l.starts_with("| `idle_sleep`"))
            .unwrap();
        let out = call(
            "search",
            &json!({ "query": "idle_sleep", "page": "config" }),
        )
        .unwrap();
        let expected = format!("config:{} (`[cataly]`): ", n + 1);
        let hit = out
            .lines()
            .find(|l| l.starts_with(&expected))
            .unwrap_or_else(|| panic!("{expected} not in:\n{out}"));
        let shown = hit[expected.len()..].trim_end_matches('…');
        assert!(crate::relay::text::one_line(line, usize::MAX).starts_with(shown));
        assert!(hit.chars().count() <= expected.chars().count() + HIT_CHARS + 1);
    }

    /// A matching line is marked cut only when its text, blanks folded, is longer than shown.
    #[test]
    fn only_a_cut_line_is_marked() {
        static TEXT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let fits = format!("fits {}{}", " ".repeat(300), "w".repeat(200));
            let long = format!("long {}", "w ".repeat(200));
            format!("{fits}\n{long}\n")
        });
        let pages = Box::leak(Box::new([Page {
            name: "cut",
            source: "cut.md",
            about: "",
            text: TEXT.as_str(),
        }]));
        let fits = search_in(pages, "cut", "fits", 1);
        assert!(!fits.ends_with('…'), "{fits}");
        let long = search_in(pages, "cut", "long", 1);
        let shown = long.lines().nth(1).unwrap().trim_start_matches("cut:2: ");
        assert!(
            shown.ends_with('…') && shown.chars().count() <= HIT_CHARS + 1,
            "{shown}"
        );
    }

    /// Search and read refuse calls without what they need.
    #[test]
    fn calls_need_their_inputs() {
        assert_eq!(
            call("read", &json!({})).unwrap_err(),
            "page is required; the pages are config, readme, decisions, principles"
        );
        assert_eq!(call("search", &json!({})).unwrap_err(), "query is required");
        assert!(
            call("write", &json!({}))
                .unwrap_err()
                .starts_with("unknown op docs.write")
        );
    }
}
