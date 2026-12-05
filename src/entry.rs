// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! A single journal entry, matching jrnl's on-disk format:
//!
//! ```text
//! [2020-08-29 11:11] Entry title. *
//! Body text, which may span multiple lines and contain @tags.
//! ```
//!
//! The semantics here follow `jrnl/journals/Entry.py` in the reference
//! implementation: the title is the first sentence (or first line) of the
//! entry text, a trailing `*` on the title line marks the entry as starred,
//! and tags are `@symbol` words preceded by whitespace (or start of text).

use std::fmt;

use chrono::NaiveDateTime;

/// Timestamp format used by [`Entry`]'s `Display` impl: the jrnl
/// `Journal` class's built-in fallback `timeformat` (`%Y-%m-%d %H:%M`).
/// Note the config-file default is different (`"%F %r"`); serialization
/// for real journals goes through [`Entry::to_string_with_format`] with
/// the configured value.
pub const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";

/// Default tag symbols, jrnl's default `tagsymbols` config value.
pub const DEFAULT_TAG_SYMBOLS: &str = "@";

/// DayOne "Creator" attributes, mirroring the optional `creator_*`
/// attributes on jrnl's DayOne entries (`jrnl/journals/DayOneJournal.py`).
/// A field is `None` when the corresponding plist key was absent, which
/// is how jrnl's `hasattr` checks behave. `generation_date` is a naive
/// UTC datetime, exactly as plistlib returns it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CreatorInfo {
    pub device_agent: Option<String>,
    pub generation_date: Option<NaiveDateTime>,
    pub host_name: Option<String>,
    pub os_agent: Option<String>,
    pub software_agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub date: NaiveDateTime,
    pub title: String,
    pub body: String,
    /// True when the title line ends with `*` (jrnl's "starred" flag).
    pub starred: bool,
    /// DayOne entry UUID (jrnl's `entry.uuid` attribute). `None` for
    /// entries that did not come from a DayOne journal and have not
    /// been written to one yet.
    pub uuid: Option<String>,
    /// Tags stored outside the entry text, as DayOne does: when set,
    /// these are the entry's tags (jrnl sets `entry._tags` directly
    /// from the plist `Tags` array, replacing the text-parsed tags).
    /// Each tag carries its symbol prefix and is lowercased.
    pub tags_override: Option<Vec<String>>,
    /// DayOne Creator attributes; `None` for entries that did not come
    /// from a DayOne journal.
    pub creator: Option<CreatorInfo>,
}

impl Entry {
    /// Creates an unstarred entry from already-split title and body.
    pub fn new(date: NaiveDateTime, title: impl Into<String>, body: impl Into<String>) -> Self {
        Entry {
            date,
            title: title.into(),
            body: body.into(),
            starred: false,
            uuid: None,
            tags_override: None,
            creator: None,
        }
    }

    /// Creates an entry from raw entry text (everything after the
    /// `[date] ` header), splitting title/body and detecting the starred
    /// marker exactly like jrnl's `Entry._parse_text`.
    pub fn from_text(date: NaiveDateTime, text: &str) -> Self {
        let mut starred = false;
        let mut raw = text.to_string();

        // jrnl: if the first line, stripped of surrounding whitespace, ends
        // with "*", the entry is starred and the first line is stripped of
        // any combination of "\n", " " and "*" at both ends.
        if let Some(first_line) = text.lines().next() {
            if first_line.trim().ends_with('*') {
                starred = true;
                let stripped_first = first_line
                    .trim_matches(|c| c == '\n' || c == ' ' || c == '*')
                    .to_string();
                match text.find('\n') {
                    Some(nl) => {
                        raw = format!("{}\n{}", stripped_first, &text[nl + 1..]);
                    }
                    None => {
                        raw = stripped_first;
                    }
                }
            }
        }

        let (title, body) = split_title(&raw);
        Entry {
            date,
            title,
            body,
            starred,
            uuid: None,
            tags_override: None,
            creator: None,
        }
    }

    /// The entry's full text as jrnl defines it: `title + " " + body`.
    pub fn fulltext(&self) -> String {
        format!("{} {}", self.title, self.body)
    }

    /// All tags in title and body, using the default `@` tag symbol.
    /// Tags are lowercased and de-duplicated, sorted for determinism
    /// (jrnl returns them in arbitrary set order).
    pub fn tags(&self) -> Vec<String> {
        self.tags_with_symbols(DEFAULT_TAG_SYMBOLS)
    }

    /// All tags in title and body for the given tag symbols
    /// (jrnl's `tagsymbols` config, `@` by default).
    ///
    /// Mirrors jrnl's tag regex `(?<!\S)([symbols][-+*#/\w]+)`: a tag symbol
    /// only starts a tag at the start of the text or right after whitespace
    /// (so `bob@example.com` yields no tag), and the tag name may contain
    /// word characters plus `- + * # /`.
    pub fn tags_with_symbols(&self, symbols: &str) -> Vec<String> {
        let mut out = self.tags_text_order(symbols);
        out.sort();
        out
    }

    /// The entry's tags in text (findall) order, de-duplicated —
    /// the insertion sequence jrnl feeds to the `set` behind
    /// `Entry.tags` (whose slot order the exporters then emit;
    /// see `crate::pyset`). DayOne entries return their stored
    /// tags, as jrnl replaces the parsed tags with them outright.
    pub fn tags_text_order(&self, symbols: &str) -> Vec<String> {
        if let Some(tags) = &self.tags_override {
            return tags.clone();
        }
        let text = self.fulltext();
        let chars: Vec<char> = text.chars().collect();
        let mut out: Vec<String> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let preceded_ok = i == 0 || chars[i - 1].is_whitespace();
            if symbols.contains(c) && preceded_ok {
                let mut tag = String::new();
                tag.push(c);
                let mut j = i + 1;
                while j < chars.len() && is_tag_char(chars[j]) {
                    tag.push(chars[j]);
                    j += 1;
                }
                if j > i + 1 {
                    let lowered = tag.to_lowercase();
                    if !out.contains(&lowered) {
                        out.push(lowered);
                    }
                    i = j;
                    continue;
                }
            }
            i += 1;
        }
        out
    }
}

fn is_tag_char(c: char) -> bool {
    // Python's \w (Unicode word characters) plus the literal set -+*#/
    c.is_alphanumeric() || c == '_' || matches!(c, '-' | '+' | '*' | '#' | '/')
}

impl Entry {
    /// Serializes like jrnl's `Entry.__str__`, but formats the timestamp
    /// with the given strftime-style `timeformat` (jrnl's config value;
    /// `Entry.__str__` uses `journal.config["timeformat"]`, whose
    /// config-file default is `"%F %r"`).
    pub fn to_string_with_format(&self, timeformat: &str) -> String {
        self.serialize(&strftime_to_chrono(timeformat))
    }

    fn serialize(&self, chrono_fmt: &str) -> String {
        let title = self.title.trim_end_matches(['\n', ' ']);
        let mut out = format!("[{}] {}", self.date.format(chrono_fmt), title);
        if self.starred {
            out.push_str(" *");
        }
        let body = self.body.trim_end_matches(['\n', ' ']);
        if !body.is_empty() {
            out.push('\n');
            out.push_str(body);
        }
        out.push('\n');
        out
    }
}

impl fmt::Display for Entry {
    /// Serializes exactly like jrnl's `Entry.__str__` with the journal
    /// class's built-in default timeformat (`%Y-%m-%d %H:%M`): the
    /// bracketed timestamp, the title (right-stripped of newlines/spaces),
    /// a ` *` suffix when starred, then the body on the following line
    /// when it is non-blank, and a single trailing newline.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.serialize(TIME_FORMAT))
    }
}

/// Translates a strftime-style format (as used by jrnl's config) into a
/// chrono format string. Covers the tokens jrnl documents plus the
/// composite ones (%F, %r, %R, %T, %D) that chrono lacks.
pub fn strftime_to_chrono(fmt: &str) -> String {
    let mut out = String::with_capacity(fmt.len() * 2);
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push_str("%%"),
            Some('F') => out.push_str("%Y-%m-%d"),
            Some('r') => out.push_str("%I:%M:%S %p"),
            Some('R') => out.push_str("%H:%M"),
            Some('T') => out.push_str("%H:%M:%S"),
            Some('D') => out.push_str("%m/%d/%y"),
            Some('P') => out.push_str("%p"),
            Some('l') => out.push_str("%I"),
            Some('k') => out.push_str("%H"),
            Some('e') => out.push_str("%d"),
            Some('s') => out.push_str("%s"),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

/// Sentence terminals from jrnl's SENTENCE_SPLITTER (Segtok-based).
const SENTENCE_TERMINALS: &[char] = &[
    '.', '!', '?', '\u{2026}', '\u{203C}', '\u{203D}', '\u{2047}', '\u{2048}', '\u{2049}',
    '\u{22EF}', '\u{FE52}', '\u{FE57}',
];
/// CJK terminals, which end a sentence without requiring following spaces.
const CJK_TERMINALS: &[char] = &['\u{FF01}', '\u{FF0E}', '\u{FF1F}', '\u{FF61}', '\u{3002}'];
const CLOSING_QUOTES: &[char] = &['\'', '\u{2019}', '"', '\u{201D}'];
const CLOSING_BRACKETS: &[char] = &[']', ')'];

/// Returns the byte index just past the first sentence terminator in
/// `text` (including an optional closing quote and closing brackets, but
/// not the whitespace that must follow a non-CJK terminator).
fn sentence_end(text: &str) -> Option<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (idx, &(_, ch)) in chars.iter().enumerate() {
        if CJK_TERMINALS.contains(&ch) {
            return Some(chars[idx].0 + ch.len_utf8());
        }
        if SENTENCE_TERMINALS.contains(&ch) {
            let mut j = idx + 1;
            if j < chars.len() && CLOSING_QUOTES.contains(&chars[j].1) {
                j += 1;
            }
            while j < chars.len() && CLOSING_BRACKETS.contains(&chars[j].1) {
                j += 1;
            }
            // jrnl's regex requires whitespace after the terminator.
            if j < chars.len() && chars[j].1.is_whitespace() {
                return Some(chars[j].0);
            }
        }
    }
    None
}

/// Splits the first sentence (the title) off from a text, following jrnl's
/// `split_title`: the first newline wins; otherwise the first sentence
/// terminator; otherwise the whole text is the title and the body is empty.
pub fn split_title(text: &str) -> (String, String) {
    // jrnl searches for the first newline in the left-stripped text,
    // but then slices the *original* text at that offset (an offset
    // quirk in jrnl that shifts the split when the text starts with
    // whitespace; reproduced faithfully).
    let lstripped = text.trim_start();
    if let Some(nl) = lstripped.find('\n') {
        let end = lstripped[..=nl].chars().count();
        let title: String = text.chars().take(end).collect();
        let body: String = text.chars().skip(end).collect();
        return (title.trim().to_string(), body.trim().to_string());
    }
    if let Some(end) = sentence_end(text) {
        return (
            text[..end].trim().to_string(),
            text[end..].trim().to_string(),
        );
    }
    // No separator at all: jrnl returns the text unstripped.
    (text.to_string(), String::new())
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

    #[test]
    fn split_title_by_newline() {
        let (title, body) = split_title("My first entry.\nEverything is alright");
        assert_eq!(title, "My first entry.");
        assert_eq!(body, "Everything is alright");
    }

    #[test]
    fn split_title_by_sentence() {
        let (title, body) = split_title("Life is good. But I'm better.");
        assert_eq!(title, "Life is good.");
        assert_eq!(body, "But I'm better.");
    }

    #[test]
    fn split_title_cjk_terminal_needs_no_space() {
        let (title, body) = split_title("今日は晴れ。明日も晴れ");
        assert_eq!(title, "今日は晴れ。");
        assert_eq!(body, "明日も晴れ");
    }

    #[test]
    fn split_title_no_separator() {
        let (title, body) = split_title("Just a title");
        assert_eq!(title, "Just a title");
        assert_eq!(body, "");
    }

    #[test]
    fn split_title_no_separator_keeps_whitespace() {
        // jrnl returns the raw text as the title when no separator
        // exists (e.g. an editor draft of " plus editor addition").
        let (title, body) = split_title(" plus editor addition");
        assert_eq!(title, " plus editor addition");
        assert_eq!(body, "");
    }

    #[test]
    fn from_text_detects_starred() {
        let e = Entry::from_text(
            dt(2020, 8, 31, 14, 32),
            "A second entry in what I hope to be a long series. *\n\nSed sit amet metus.",
        );
        assert!(e.starred);
        assert_eq!(
            e.title,
            "A second entry in what I hope to be a long series."
        );
        assert_eq!(e.body, "Sed sit amet metus.");
    }

    #[test]
    fn display_reproduces_jrnl_format() {
        let e = Entry::new(
            dt(2013, 6, 9, 15, 39),
            "My first entry.",
            "Everything is alright",
        );
        assert_eq!(
            e.to_string(),
            "[2013-06-09 15:39] My first entry.\nEverything is alright\n"
        );
    }

    #[test]
    fn display_starred_and_title_only() {
        let mut e = Entry::new(dt(2020, 8, 31, 14, 32), "Starred title.", "");
        e.starred = true;
        assert_eq!(e.to_string(), "[2020-08-31 14:32] Starred title. *\n");
    }

    #[test]
    fn serialize_with_config_timeformat() {
        // jrnl's config-file default timeformat is "%F %r"; Entry.__str__
        // uses it, producing e.g. [2026-12-04 02:57:19 AM].
        let date = NaiveDate::from_ymd_opt(2026, 12, 4)
            .unwrap()
            .and_hms_opt(2, 57, 19)
            .unwrap();
        let e = Entry::new(date, "ベンチ書き込みエントリ @bench", "");
        assert_eq!(
            e.to_string_with_format("%F %r"),
            "[2026-12-04 02:57:19 AM] ベンチ書き込みエントリ @bench\n"
        );
    }

    #[test]
    fn strftime_translation() {
        assert_eq!(strftime_to_chrono("%F %r"), "%Y-%m-%d %I:%M:%S %p");
        assert_eq!(strftime_to_chrono("%Y-%m-%d %H:%M"), "%Y-%m-%d %H:%M");
    }

    #[test]
    fn tags_extracted_from_title_and_body() {
        let e = Entry::new(
            dt(2013, 4, 9, 15, 39),
            "I have an @idea:",
            "(1) write a command line @journal software",
        );
        assert_eq!(e.tags(), vec!["@idea".to_string(), "@journal".to_string()]);
    }

    #[test]
    fn tags_ignore_email_and_lowercase() {
        let e = Entry::new(
            dt(2013, 6, 10, 15, 40),
            "I met with @Dan.",
            "Mail bob@example.com about the @IDEA",
        );
        assert_eq!(e.tags(), vec!["@dan".to_string(), "@idea".to_string()]);
    }
}
