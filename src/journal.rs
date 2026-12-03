// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! A plain-text journal file: a sequence of entries in jrnl's format,
//! parsed and serialized compatibly with `jrnl/journals/Journal.py`.
//!
//! Parsing mirrors jrnl's `Journal._parse`: an entry starts at a line
//! beginning with `[<date>] ` (the bracket must be at the start of the file
//! or right after a newline) whose date parses; bracketed text that does
//! not parse as a date (e.g. a `[1]` markdown footnote) stays part of the
//! preceding entry. Serialization mirrors `Journal._to_text`: entries
//! joined by a blank line.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{NaiveDate, NaiveDateTime};

use crate::entry::Entry;

/// Timestamp formats tried for the bracketed date, in order. The first is
/// jrnl's default `timeformat`; the others cover files jrnl accepts through
/// its fuzzy date fallback (`jrnl/time.py` via dateutil), including the
/// little-endian `dd.mm.yyyy` style.
const DATETIME_FORMATS: &[&str] = &[
    "%Y-%m-%d %H:%M",
    "%d.%m.%Y %H:%M",
    "%Y-%m-%d %H:%M:%S",
    "%d.%m.%Y %H:%M:%S",
    // jrnl's config-file default timeformat "%F %r" (with seconds), and
    // the same without seconds.
    "%Y-%m-%d %I:%M:%S %p",
    "%Y-%m-%d %I:%M %p",
];
const DATE_ONLY_FORMATS: &[&str] = &["%Y-%m-%d", "%d.%m.%Y"];

/// Parses the text inside a `[...]` header into a datetime, or returns
/// `None` when it is not a date. Like jrnl's `time.parse(..., bracketed=
/// True)`, blobs of 6 or fewer characters never parse (they are assumed to
/// be markdown footnotes such as `[1]`).
pub fn parse_date_blob(blob: &str) -> Option<NaiveDateTime> {
    if blob.chars().count() <= 6 {
        return None;
    }
    for fmt in DATETIME_FORMATS {
        if let Ok(dt) = NaiveDateTime::parse_from_str(blob, fmt) {
            return Some(dt);
        }
    }
    for fmt in DATE_ONLY_FORMATS {
        if let Ok(d) = NaiveDate::parse_from_str(blob, fmt) {
            return d.and_hms_opt(0, 0, 0);
        }
    }
    None
}

/// One regex-style match of `(?:^|\n)\[([^\]]+)\] ` in the journal text.
struct HeaderCandidate {
    /// Byte index where the match starts (the preceding `\n`, or 0).
    match_start: usize,
    /// Byte index just past the trailing space of `"] "`.
    match_end: usize,
    /// Byte range of the date blob inside the brackets.
    blob_range: (usize, usize),
}

fn header_candidates(text: &str) -> Vec<HeaderCandidate> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        // A header's "[" must be at offset 0 or immediately after a newline.
        if bytes[i] == b'[' && (i == 0 || bytes[i - 1] == b'\n') {
            if let Some(close_rel) = text[i + 1..].find(']') {
                let close = i + 1 + close_rel;
                // The blob must be non-empty and "]" followed by a space.
                if close > i + 1 && bytes.get(close + 1) == Some(&b' ') {
                    let match_start = if i == 0 { 0 } else { i - 1 };
                    out.push(HeaderCandidate {
                        match_start,
                        match_end: close + 2,
                        blob_range: (i + 1, close),
                    });
                    // Like re.finditer, scanning resumes past this match
                    // whether or not the blob turns out to be a date.
                    i = close + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Criteria for [`Journal::filter`] / [`Journal::filtered`], mirroring the
/// semantics of jrnl's `Journal.filter`.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Keep entries at or after this datetime.
    pub start_date: Option<NaiveDateTime>,
    /// Keep entries at or before this datetime.
    pub end_date: Option<NaiveDateTime>,
    /// Tags to match, including the symbol, e.g. `"@idea"`. Compared
    /// case-insensitively against the entry's (lowercased) tags.
    pub tags: Vec<String>,
    /// When true, an entry must carry *all* of `tags` (and all of
    /// `contains`); otherwise matching any one is enough.
    pub strict: bool,
    /// Case-insensitive substrings matched against title and body.
    pub contains: Vec<String>,
    /// Entries carrying any of these tags are dropped.
    pub exclude_tags: Vec<String>,
    /// When set, only entries whose starred flag equals this are kept.
    pub starred: Option<bool>,
}

impl Filter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(mut self, start: NaiveDateTime) -> Self {
        self.start_date = Some(start);
        self
    }

    pub fn end(mut self, end: NaiveDateTime) -> Self {
        self.end_date = Some(end);
        self
    }

    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    pub fn contains(mut self, needle: impl Into<String>) -> Self {
        self.contains.push(needle.into());
        self
    }

    pub fn starred(mut self, starred: bool) -> Self {
        self.starred = Some(starred);
        self
    }

    /// Whether one entry passes this filter (jrnl's per-entry conditions).
    pub fn matches(&self, entry: &Entry) -> bool {
        let entry_tags = entry.tags();

        if !self.tags.is_empty() {
            let wanted: Vec<String> = self.tags.iter().map(|t| t.to_lowercase()).collect();
            let hit = if self.strict {
                wanted.iter().all(|t| entry_tags.contains(t))
            } else {
                wanted.iter().any(|t| entry_tags.contains(t))
            };
            if !hit {
                return false;
            }
        }

        if !self.exclude_tags.is_empty() {
            let excluded: Vec<String> =
                self.exclude_tags.iter().map(|t| t.to_lowercase()).collect();
            if entry_tags.iter().any(|t| excluded.contains(t)) {
                return false;
            }
        }

        if let Some(starred) = self.starred {
            if entry.starred != starred {
                return false;
            }
        }

        if let Some(start) = self.start_date {
            if entry.date < start {
                return false;
            }
        }
        if let Some(end) = self.end_date {
            if entry.date > end {
                return false;
            }
        }

        if !self.contains.is_empty() {
            let title = entry.title.to_lowercase();
            let body = entry.body.to_lowercase();
            let needles: Vec<String> = self.contains.iter().map(|s| s.to_lowercase()).collect();
            let hit = |n: &String| title.contains(n.as_str()) || body.contains(n.as_str());
            let ok = if self.strict {
                needles.iter().all(hit)
            } else {
                needles.iter().any(hit)
            };
            if !ok {
                return false;
            }
        }

        true
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Journal {
    pub entries: Vec<Entry>,
}

impl Journal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads a journal file. A missing file yields an empty journal
    /// (jrnl creates a new journal in that situation); other I/O or
    /// decoding errors are reported.
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Journal> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Journal::new());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read journal file {}", path.display()))?;
        let mut journal = Journal::parse(&text);
        journal.sort();
        Ok(journal)
    }

    /// Parses journal text into entries, following jrnl's `Journal._parse`.
    /// Text before the first valid header is discarded; text with no valid
    /// header at all becomes a single entry dated now, as in jrnl.
    pub fn parse(text: &str) -> Journal {
        if text.is_empty() {
            return Journal::new();
        }

        let mut entries: Vec<Entry> = Vec::new();
        let mut current_date: Option<NaiveDateTime> = None;
        let mut last_pos = 0usize;

        for cand in header_candidates(text) {
            let blob = &text[cand.blob_range.0..cand.blob_range.1];
            if let Some(date) = parse_date_blob(blob) {
                if let Some(prev_date) = current_date.take() {
                    let entry_text = &text[last_pos..cand.match_start];
                    entries.push(Entry::from_text(prev_date, entry_text));
                }
                current_date = Some(date);
                last_pos = cand.match_end;
            }
        }

        match current_date {
            Some(date) => {
                entries.push(Entry::from_text(date, &text[last_pos..]));
            }
            None => {
                // jrnl: no entries found, treat all the text as an entry
                // made now.
                let now = chrono::Local::now().naive_local();
                entries.push(Entry::from_text(now, text));
            }
        }

        Journal { entries }
    }

    /// Parses a jrnl 1.x ("legacy") journal text, following
    /// `LegacyJournal._parse`: entry headers are bare timestamps in the
    /// configured `timeformat` at the start of a line, with no square
    /// brackets. jrnl uses this parser for the plaintext recovered from
    /// v1-encrypted journals, whose entries predate the bracketed
    /// format. Lines that look like new-format headers are escaped with
    /// a leading space so they stay part of the entry body.
    pub fn parse_legacy(text: &str, timeformat: &str) -> Journal {
        let chrono_fmt = crate::entry::strftime_to_chrono(timeformat);
        // jrnl measures the header width from today's date rendered in
        // the configured format.
        let date_length = chrono::Local::now()
            .format(&chrono_fmt)
            .to_string()
            .chars()
            .count();

        let mut raw_entries: Vec<(NaiveDateTime, String, bool)> = Vec::new();
        let mut current: Option<(NaiveDateTime, String, bool)> = None;

        for line in text.lines() {
            let line = line.trim_end();
            let candidate: String = line.chars().take(date_length).collect();
            let parsed = if candidate.chars().count() == date_length {
                NaiveDateTime::parse_from_str(&candidate, &chrono_fmt).ok()
            } else {
                None
            };
            match parsed {
                Some(date) => {
                    if let Some(prev) = current.take() {
                        raw_entries.push(prev);
                    }
                    let starred = line.ends_with('*');
                    let work = if starred {
                        &line[..line.len() - '*'.len_utf8()]
                    } else {
                        line
                    };
                    let piece: String = work.chars().skip(date_length + 1).collect();
                    current = Some((date, format!("{piece}\n"), starred));
                }
                None => {
                    if let Some((_, body, _)) = &mut current {
                        // Escape lines that look like bracketed headers.
                        if line.starts_with('[') && line.contains(']') {
                            body.push(' ');
                        }
                        body.push_str(line);
                        body.push('\n');
                    }
                }
            }
        }
        if let Some(prev) = current.take() {
            raw_entries.push(prev);
        }

        let mut journal = Journal {
            entries: raw_entries
                .into_iter()
                .map(|(date, text, starred)| {
                    let mut entry = Entry::from_text(date, &text);
                    entry.starred |= starred;
                    entry
                })
                .collect(),
        };
        journal.sort();
        journal
    }

    /// Serializes like jrnl's `Journal._to_text`: entries joined by "\n"
    /// (each entry string already ends with a newline, so entries are
    /// separated by one blank line). Uses the `Journal` class's built-in
    /// default timeformat; see [`Journal::to_text_with_format`].
    pub fn to_text(&self) -> String {
        self.entries
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Like [`Journal::to_text`], but each entry's timestamp is written
    /// with the given strftime-style `timeformat` — what jrnl does on
    /// save, since `Entry.__str__` uses `journal.config["timeformat"]`
    /// (config-file default `"%F %r"`). Saving therefore re-stamps every
    /// entry in the configured format, exactly like jrnl.
    pub fn to_text_with_format(&self, timeformat: &str) -> String {
        self.entries
            .iter()
            .map(|e| e.to_string_with_format(timeformat))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Writes the journal to `path`, creating parent directories if
    /// needed.
    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        self.save_text(path, self.to_text())
    }

    /// Like [`Journal::save`], but serializes with the given
    /// strftime-style `timeformat` (jrnl's config value).
    pub fn save_with_format<P: AsRef<Path>>(&self, path: P, timeformat: &str) -> Result<()> {
        self.save_text(path, self.to_text_with_format(timeformat))
    }

    fn save_text<P: AsRef<Path>>(&self, path: P, text: String) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create directory {}", parent.display()))?;
            }
        }
        fs::write(path, text)
            .with_context(|| format!("failed to write journal file {}", path.display()))?;
        Ok(())
    }

    /// Adds an entry and keeps the journal sorted by date, as jrnl does
    /// in `new_entry`.
    pub fn add(&mut self, entry: Entry) {
        self.entries.push(entry);
        self.sort();
    }

    pub fn sort(&mut self) {
        self.entries.sort_by(|a, b| a.date.cmp(&b.date));
    }

    /// Merges `imported` entries into this journal — jrnl's
    /// `Journal.import_`. Duplicates are dropped by jrnl's entry
    /// equality (stripped title, right-stripped body, date, starred),
    /// applied to the existing entries as well as the imported ones
    /// (the original takes a set union of both), and the journal is
    /// sorted afterwards. Returns the change in entry count, which is
    /// what jrnl's importer reports (it can be negative when the
    /// journal itself held duplicates that the union dropped).
    pub fn import_entries(&mut self, imported: Vec<Entry>) -> i64 {
        use std::collections::HashSet;
        fn key(e: &Entry) -> (String, String, NaiveDateTime, bool) {
            (
                e.title.trim().to_string(),
                e.body.trim_end().to_string(),
                e.date,
                e.starred,
            )
        }
        let before = self.entries.len() as i64;
        let mut seen: HashSet<(String, String, NaiveDateTime, bool)> = HashSet::new();
        self.entries.retain(|e| seen.insert(key(e)));
        for entry in imported {
            if seen.insert(key(&entry)) {
                self.entries.push(entry);
            }
        }
        self.sort();
        self.entries.len() as i64 - before
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns clones of the entries matching `filter`, leaving this
    /// journal unchanged.
    pub fn filtered(&self, filter: &Filter) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|e| filter.matches(e))
            .cloned()
            .collect()
    }

    /// Removes all entries that don't match `filter`, in place — the
    /// semantics of jrnl's `Journal.filter`.
    pub fn filter(&mut self, filter: &Filter) {
        self.entries.retain(|e| filter.matches(e));
    }

    /// All tags in the journal with their entry counts, sorted by count
    /// then name, like jrnl's `Journal.tags`.
    pub fn tags(&self) -> Vec<(String, usize)> {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for entry in &self.entries {
            for tag in entry.tags() {
                match counts.iter_mut().find(|(name, _)| *name == tag) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((tag, 1)),
                }
            }
        }
        counts.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn dt(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
    }

    // Verbatim copy of ref-jrnl/tests/data/journals/simple.journal
    const SIMPLE: &str = "[2013-06-09 15:39] My first entry.\nEverything is alright\n\n[2013-06-10 15:40] Life is good.\nBut I'm better.\n";

    // Verbatim copy of ref-jrnl/tests/data/journals/multiline.journal
    const MULTILINE: &str = "[2013-06-09 15:39] Multiple line entry.\nThis is the first line.\nThis line doesn't have any ending punctuation\n\nThere is a blank line above this.\n";

    // Verbatim copy of ref-jrnl/tests/data/journals/brackets.journal
    const BRACKETS: &str = "[2019-07-08 05:42] Entry subject\n[1] line starting with 1\n";

    // Verbatim copy of ref-jrnl/tests/data/journals/tags.journal
    const TAGS: &str = "[2013-04-09 15:39] I have an @idea:\n(1) write a command line @journal software\n(2) ???\n(3) PROFIT!\n\n[2013-06-10 15:40] I met with @dan.\nAs alway's he shared his latest @idea on how to rule the world with me.\ninst\n";

    // First two entries of ref-jrnl/tests/data/journals/basic_onefile.journal
    const ONEFILE_EXCERPT: &str = "[2020-08-29 11:11] Entry the first.\n\nLorem @ipsum dolor sit amet.\nIn commodo nulla nec tellus. @tagone and maybe also @tagtwo.\n\n[2020-08-31 14:32] A second entry in what I hope to be a long series. *\n\nSed sit amet metus et sapien. @tagtwo all by its lonesome.\n";

    #[test]
    fn parse_simple_journal() {
        let j = Journal::parse(SIMPLE);
        assert_eq!(j.len(), 2);
        assert_eq!(j.entries[0].date, dt(2013, 6, 9, 15, 39));
        assert_eq!(j.entries[0].title, "My first entry.");
        assert_eq!(j.entries[0].body, "Everything is alright");
        assert_eq!(j.entries[1].date, dt(2013, 6, 10, 15, 40));
        assert_eq!(j.entries[1].title, "Life is good.");
        assert_eq!(j.entries[1].body, "But I'm better.");
    }

    #[test]
    fn roundtrip_simple_is_byte_identical() {
        assert_eq!(Journal::parse(SIMPLE).to_text(), SIMPLE);
    }

    #[test]
    fn roundtrip_multiline_is_byte_identical() {
        let j = Journal::parse(MULTILINE);
        assert_eq!(j.len(), 1);
        assert_eq!(
            j.entries[0].body,
            "This is the first line.\nThis line doesn't have any ending punctuation\n\nThere is a blank line above this."
        );
        assert_eq!(j.to_text(), MULTILINE);
    }

    #[test]
    fn roundtrip_brackets_footnote_is_not_an_entry() {
        let j = Journal::parse(BRACKETS);
        assert_eq!(j.len(), 1);
        assert_eq!(j.entries[0].title, "Entry subject");
        assert_eq!(j.entries[0].body, "[1] line starting with 1");
        assert_eq!(j.to_text(), BRACKETS);
    }

    #[test]
    fn roundtrip_tags_journal_is_byte_identical() {
        let j = Journal::parse(TAGS);
        assert_eq!(j.len(), 2);
        assert_eq!(
            j.entries[0].tags(),
            vec!["@idea".to_string(), "@journal".to_string()]
        );
        assert_eq!(
            j.entries[1].tags(),
            vec!["@dan".to_string(), "@idea".to_string()]
        );
        assert_eq!(j.to_text(), TAGS);
    }

    #[test]
    fn onefile_excerpt_starred_and_reparse_equal() {
        // jrnl itself does not preserve the blank line between a title and
        // its body, so for this sample the guarantee is jrnl's own
        // validate_parsing criterion: parse -> serialize -> parse yields
        // equal entries.
        let j = Journal::parse(ONEFILE_EXCERPT);
        assert_eq!(j.len(), 2);
        assert!(!j.entries[0].starred);
        assert!(j.entries[1].starred);
        assert_eq!(
            j.entries[1].title,
            "A second entry in what I hope to be a long series."
        );
        assert_eq!(
            j.entries[0].tags(),
            vec![
                "@ipsum".to_string(),
                "@tagone".to_string(),
                "@tagtwo".to_string()
            ]
        );
        let reparsed = Journal::parse(&j.to_text());
        assert_eq!(reparsed.entries, j.entries);
    }

    #[test]
    fn parse_config_timeformat_stamps() {
        // Files written by jrnl with the config-file default timeformat
        // ("%F %r") carry stamps like [2026-12-04 02:57:19 AM].
        let j = Journal::parse("[2026-12-04 02:57:19 AM] ベンチ書き込みエントリ @bench\n");
        assert_eq!(j.len(), 1);
        let date = NaiveDate::from_ymd_opt(2026, 12, 4)
            .unwrap()
            .and_hms_opt(2, 57, 19)
            .unwrap();
        assert_eq!(j.entries[0].date, date);
        assert_eq!(j.entries[0].title, "ベンチ書き込みエントリ @bench");
    }

    #[test]
    fn roundtrip_config_timeformat_is_byte_identical() {
        const TEXT: &str = "[2023-01-01 07:07:00 PM] 今日は作業を進めた 読書した。\nテストを書いた @rust メモ。\n\n[2023-01-02 01:07:00 PM] 買った 会議があった。\n";
        let j = Journal::parse(TEXT);
        assert_eq!(j.len(), 2);
        assert_eq!(j.to_text_with_format("%F %r"), TEXT);
    }

    #[test]
    fn parse_little_endian_dates() {
        // ref-jrnl/tests/data/journals/little_endian_dates.journal format
        let j = Journal::parse("[09.06.2013 15:39] My first entry.\nEverything is alright\n");
        assert_eq!(j.len(), 1);
        assert_eq!(j.entries[0].date, dt(2013, 6, 9, 15, 39));
    }

    #[test]
    fn parse_empty_text_is_empty_journal() {
        assert!(Journal::parse("").is_empty());
    }

    #[test]
    fn load_missing_file_is_empty_journal() {
        let path = std::env::temp_dir().join(format!(
            "jrnl-rs-test-missing-{}.journal",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let j = Journal::load(&path).unwrap();
        assert!(j.is_empty());
    }

    #[test]
    fn save_then_load_roundtrip() {
        let path =
            std::env::temp_dir().join(format!("jrnl-rs-test-save-{}.journal", std::process::id()));
        let j = Journal::parse(SIMPLE);
        j.save(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), SIMPLE);
        let loaded = Journal::load(&path).unwrap();
        assert_eq!(loaded.entries, j.entries);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn add_sorts_by_date() {
        let mut j = Journal::new();
        j.add(Entry::new(dt(2021, 1, 2, 9, 0), "Later.", ""));
        j.add(Entry::new(dt(2021, 1, 1, 9, 0), "Earlier.", ""));
        assert_eq!(j.entries[0].title, "Earlier.");
        assert_eq!(j.entries[1].title, "Later.");
    }

    #[test]
    fn filter_by_tag() {
        let j = Journal::parse(TAGS);
        let both = j.filtered(&Filter::new().tag("@idea"));
        assert_eq!(both.len(), 2);
        let one = j.filtered(&Filter::new().tag("@dan"));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].date, dt(2013, 6, 10, 15, 40));
    }

    #[test]
    fn filter_by_date_range_and_contains() {
        let j = Journal::parse(TAGS);
        let ranged = j.filtered(
            &Filter::new()
                .start(dt(2013, 6, 1, 0, 0))
                .end(dt(2013, 6, 30, 23, 59)),
        );
        assert_eq!(ranged.len(), 1);
        let found = j.filtered(&Filter::new().contains("profit"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].date, dt(2013, 4, 9, 15, 39));
    }

    #[test]
    fn filter_mutates_in_place() {
        let mut j = Journal::parse(ONEFILE_EXCERPT);
        j.filter(&Filter::new().starred(true));
        assert_eq!(j.len(), 1);
        assert!(j.entries[0].starred);
    }

    #[test]
    fn journal_tags_counts() {
        let j = Journal::parse(TAGS);
        assert_eq!(
            j.tags(),
            vec![
                ("@dan".to_string(), 1),
                ("@journal".to_string(), 1),
                ("@idea".to_string(), 2),
            ]
        );
    }

    #[test]
    fn import_entries_merges_and_dedups() {
        let mut j = Journal::parse(
            "[2013-06-03 11:07] First\nBody one\n\n[2013-06-04 11:07] Second\nBody two\n",
        );
        let imported = Journal::parse(
            "[2013-06-04 11:07] Second\nBody two\n\n[2013-06-05 11:07] Third\nBody three\n\n[2013-06-05 11:07] Third\nBody three\n",
        );
        // One exact duplicate of an existing entry and one duplicate
        // inside the imported set itself: only "Third" is new.
        let added = j.import_entries(imported.entries);
        assert_eq!(added, 1);
        assert_eq!(j.len(), 3);
        assert_eq!(j.entries[2].title, "Third");
    }

    #[test]
    fn import_entries_equality_ignores_surrounding_whitespace() {
        // jrnl's Entry.__eq__ compares the stripped title and the
        // right-stripped body, so an entry that differs only in
        // trailing whitespace is a duplicate.
        let mut j = Journal::parse("[2013-06-03 11:07] First\nBody one\n");
        let imported = vec![Entry::new(
            dt(2013, 6, 3, 11, 7),
            "  First  ",
            "Body one  \n\n",
        )];
        assert_eq!(j.import_entries(imported), 0);
        assert_eq!(j.len(), 1);
    }

    #[test]
    fn import_entries_starred_is_part_of_equality() {
        let mut j = Journal::parse("[2013-06-03 11:07] First\nBody one\n");
        let mut starred = Entry::new(dt(2013, 6, 3, 11, 7), "First", "Body one");
        starred.starred = true;
        assert_eq!(j.import_entries(vec![starred]), 1);
        assert_eq!(j.len(), 2);
    }
}
