// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! Export formats, following jrnl's `jrnl/plugins/` exporters.
//!
//! Format names are jrnl's `EXPORT_FORMATS`: `boxed`, `calendar`,
//! `dates`, `fancy`, `heatmap`, `json`, `markdown`, `md`, `pretty`,
//! `short`, `tags`, `text`, `txt`, `xml`, `yaml`. `pretty` and `short`
//! are display modes handled by the caller, not exporters; everything
//! else is implemented here.
//!
//! Two places where the original is not byte-stable, by construction:
//!
//! * JSON: jrnl builds tag collections from Python `set`s, so the key
//!   order of the top-level `tags` object and the order of each
//!   entry's `tags` array change from run to run (verified with
//!   jrnl v4.6: three runs gave three orders). jrnl-rs emits a
//!   deterministic order instead: entry tags sorted (as elsewhere in
//!   jrnl-rs), and the `tags` object ordered by (count, tag)
//!   descending, the canonical order of jrnl's own TagExporter.
//! * XML: jrnl v4.6 crashes on an XML journal export as soon as
//!   one entry is starred (`AttributeError: 'bool' object has no
//!   attribute 'replace'`, exit 1 with jrnl's exception panel —
//!   `entry_to_xml` passes a Python bool to `setAttribute`, and
//!   minidom calls `.replace` on truthy attribute values when
//!   serializing). With no starred entries the export succeeds
//!   and minidom renders the falsy bool as `starred=""`. jrnl-rs
//!   does not reproduce the crash: it emits `starred=""` for
//!   unstarred entries (matching jrnl) and `starred="True"` for
//!   starred ones.

use std::fmt;

use chrono::Datelike;

use crate::entry::{strftime_to_chrono, Entry};

/// Options an exporter needs from the journal's configuration.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// jrnl's `timeformat` config value (strftime-style).
    pub timeformat: String,
    /// jrnl's `tagsymbols` config value.
    pub tagsymbols: String,
    /// jrnl's `linewrap` config value; 0 means "use the default".
    pub linewrap: usize,
    /// Width of jrnl's rich console (the terminal width of stdout,
    /// or 80 when piped); only the calendar exporter uses it.
    pub console_width: usize,
    /// How jrnl's rich console styles its output (full colour,
    /// bold-only under `NO_COLOR`, or plain); only the calendar
    /// exporter uses it.
    pub console_color: crate::calendar::CalColor,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            timeformat: "%F %r".to_string(),
            tagsymbols: "#@".to_string(),
            linewrap: 79,
            console_width: 80,
            console_color: crate::calendar::CalColor::Plain,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// YAML export requires a directory target (jrnl raises
    /// `YamlMustBeDirectory`).
    YamlMustBeDirectory,
    /// The format has no single-entry export in jrnl either
    /// (`dates` and `calendar`/`heatmap` raise NotImplementedError).
    SingleEntryNotImplemented(&'static str),
    /// Any other exporter failure, with jrnl's message text.
    Message(String),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::YamlMustBeDirectory => {
                write!(f, "YAML export must be to a directory, not a single file")
            }
            ExportError::SingleEntryNotImplemented(name) => {
                write!(f, "exporting a single entry as {name} is not implemented")
            }
            ExportError::Message(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for ExportError {}

pub type ExportResult<T> = Result<T, ExportError>;

/// All format names jrnl accepts for `--format` (its EXPORT_FORMATS).
pub const EXPORT_FORMATS: &[&str] = &[
    "boxed", "calendar", "dates", "fancy", "heatmap", "json", "markdown", "md", "pretty",
    "short", "tags", "text", "txt", "xml", "yaml",
];

pub fn is_export_format(name: &str) -> bool {
    EXPORT_FORMATS.iter().any(|f| f.eq_ignore_ascii_case(name))
}

/// The file extension jrnl's exporters use for split-file output.
pub fn extension(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "text" | "txt" | "fancy" | "boxed" => "txt",
        "json" => "json",
        "md" | "markdown" => "md",
        "xml" => "xml",
        "yaml" => "md",
        "tags" => "tags",
        "dates" => "dates",
        "calendar" | "heatmap" => "cal",
        _ => return None,
    })
}

fn canonical(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Tag counts for a set of entries: each entry counts once per tag,
/// returned as (count, tag) pairs sorted descending — the canonical
/// order jrnl's TagExporter prints (jrnl's `get_tags_count` builds an
/// unordered set; its consumers that print, sort it this way).
pub fn tag_counts(entries: &[Entry], tagsymbols: &str) -> Vec<(usize, String)> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for e in entries {
        for t in e.tags_with_symbols(tagsymbols) {
            *counts.entry(t.to_lowercase()).or_default() += 1;
        }
    }
    let mut rows: Vec<(usize, String)> = counts.into_iter().map(|(t, n)| (n, t)).collect();
    rows.sort_by(|a, b| b.cmp(a));
    rows
}

/// Exports a whole (already filtered) journal in the given format.
/// The returned string has no trailing newline beyond what the format
/// itself produces; jrnl's controller prints it with `print()`.
pub fn export_journal(
    format: &str,
    entries: &[Entry],
    opts: &ExportOptions,
) -> ExportResult<String> {
    match canonical(format).as_str() {
        "text" | "txt" => Ok(entries
            .iter()
            .map(|e| e.to_string_with_format(&opts.timeformat))
            .collect::<Vec<_>>()
            .join("\n")),
        "json" => Ok(json_journal(entries, opts)),
        "md" | "markdown" => Ok(markdown_journal(entries, opts)),
        "xml" => Ok(xml_journal(entries, opts)),
        "yaml" => Err(ExportError::YamlMustBeDirectory),
        "tags" => Ok(tags_journal(entries, opts)),
        "dates" => Ok(dates_journal(entries)),
        "fancy" | "boxed" => Ok(entries
            .iter()
            .map(|e| fancy_entry(e, opts))
            .collect::<ExportResult<Vec<_>>>()?
            .join("\n")),
        "calendar" | "heatmap" => Ok(crate::calendar::calendar_render(
            entries,
            opts.console_width,
            opts.console_color,
        )),
        other => Err(ExportError::Message(format!(
            "no exporter for format '{other}'"
        ))),
    }
}

/// Exports a single entry, as jrnl does when writing split files
/// (`--file <directory>`). `multifile` is always true in that flow.
pub fn export_entry(
    format: &str,
    entry: &Entry,
    opts: &ExportOptions,
) -> ExportResult<String> {
    match canonical(format).as_str() {
        "text" | "txt" => Ok(entry.to_string_with_format(&opts.timeformat)),
        "json" => Ok(json_entry(entry, opts)),
        "md" | "markdown" => Ok(markdown_entry(entry, opts, true)),
        "xml" => Ok(xml_single_entry(entry, opts)),
        "yaml" => yaml_entry(entry, opts),
        "tags" => Ok(entry
            .tags_with_symbols(&opts.tagsymbols)
            .join(", ")),
        "dates" => Err(ExportError::SingleEntryNotImplemented("dates")),
        "calendar" | "heatmap" => Err(ExportError::SingleEntryNotImplemented("calendar")),
        "fancy" | "boxed" => fancy_entry(entry, opts),
        other => Err(ExportError::Message(format!(
            "no exporter for format '{other}'"
        ))),
    }
}

/// jrnl's split-file name: `<YYYY-MM-DD>_<slugified title>.<ext>`.
pub fn make_filename(format: &str, entry: &Entry) -> String {
    format!(
        "{}_{}.{}",
        entry.date.format("%Y-%m-%d"),
        slugify(&entry.title),
        extension(format).unwrap_or("txt")
    )
}

/// jrnl's slugify (from zacharyvoase/slugify, public domain): NFKD
/// normalize, drop punctuation, lowercase, collapse whitespace and
/// hyphen runs to single hyphens.
pub fn slugify(s: &str) -> String {
    let normalized = nfkd(s);
    let no_punct: String = normalized
        .chars()
        .filter(|&c| c.is_alphanumeric() || c == '_' || c.is_whitespace() || c == '-')
        .collect();
    let lowered = no_punct.trim().to_lowercase();
    // Collapse runs of whitespace/hyphens into one hyphen.
    let mut out = String::with_capacity(lowered.len());
    let mut in_run = false;
    for c in lowered.chars() {
        if c.is_whitespace() || c == '-' {
            if !in_run {
                out.push('-');
                in_run = true;
            }
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// Minimal NFKD decomposition for slugify: strips accents from Latin
/// letters via the common combining-mark decomposition and drops the
/// combining marks. (Python's unicodedata covers all of Unicode;
/// jrnl titles needing more than this are vanishingly rare, and any
/// residual non-ASCII letters are kept as-is, like `\w` keeps them.)
fn nfkd(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'À'..='Å' => out.push('A'),
            'à'..='å' => out.push('a'),
            'Æ' => out.push_str("AE"),
            'æ' => out.push_str("ae"),
            'Ç' => out.push('C'),
            'ç' => out.push('c'),
            'È'..='Ë' => out.push('E'),
            'è'..='ë' => out.push('e'),
            'Ì'..='Ï' => out.push('I'),
            'ì'..='ï' => out.push('i'),
            'Ð' => out.push('D'),
            'ð' => out.push('d'),
            'Ñ' => out.push('N'),
            'ñ' => out.push('n'),
            'Ò'..='Ö' => out.push('O'),
            'ò'..='ö' => out.push('o'),
            'Ø' => out.push('O'),
            'ø' => out.push('o'),
            'Ù'..='Ü' => out.push('U'),
            'ù'..='ü' => out.push('u'),
            'Ý' => out.push('Y'),
            'ý' | 'ÿ' => out.push('y'),
            'Þ' => out.push_str("TH"),
            'þ' => out.push_str("th"),
            'ß' => out.push_str("ss"),
            '\u{300}'..='\u{36f}' => {} // combining marks: dropped
            _ => out.push(c),
        }
    }
    out
}

// ---------------- JSON ----------------

enum Json {
    Str(String),
    Bool(bool),
    Int(i64),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

/// Python's `json.dumps(..., indent=2)`: 2-space indents, `": "` after
/// keys, items separated by ",\n", empty containers as `{}` / `[]`.
fn dump_json(v: &Json, level: usize) -> String {
    let pad = "  ".repeat(level);
    let pad1 = "  ".repeat(level + 1);
    match v {
        Json::Str(s) => json_escape(s),
        Json::Bool(b) => b.to_string(),
        Json::Int(n) => n.to_string(),
        Json::List(items) => {
            if items.is_empty() {
                "[]".to_string()
            } else {
                let inner: Vec<String> = items
                    .iter()
                    .map(|i| format!("{pad1}{}", dump_json(i, level + 1)))
                    .collect();
                format!("[\n{}\n{pad}]", inner.join(",\n"))
            }
        }
        Json::Object(pairs) => {
            if pairs.is_empty() {
                "{}".to_string()
            } else {
                let inner: Vec<String> = pairs
                    .iter()
                    .map(|(k, val)| format!("{pad1}{}: {}", json_escape(k), dump_json(val, level + 1)))
                    .collect();
                format!("{{\n{}\n{pad}}}", inner.join(",\n"))
            }
        }
    }
}

/// Python's `ensure_ascii` JSON string escaping: short escapes for
/// the usual control characters, `\uXXXX` (with surrogate pairs) for
/// everything non-ASCII.
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x7f => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
        }
    }
    out.push('"');
    out
}

fn entry_to_json(entry: &Entry, opts: &ExportOptions) -> Json {
    let mut fields = vec![
        ("title".into(), Json::Str(entry.title.clone())),
        ("body".into(), Json::Str(entry.body.clone())),
        (
            "date".into(),
            Json::Str(entry.date.format("%Y-%m-%d").to_string()),
        ),
        (
            "time".into(),
            Json::Str(entry.date.format("%H:%M").to_string()),
        ),
        (
            "tags".into(),
            Json::List(
                entry
                    .tags_with_symbols(&opts.tagsymbols)
                    .into_iter()
                    .map(Json::Str)
                    .collect(),
            ),
        ),
        ("starred".into(), Json::Bool(entry.starred)),
    ];
    // jrnl's JSON exporter adds the DayOne attributes when the entry
    // carries them (hasattr checks in json_exporter.py).
    if let Some(uuid) = &entry.uuid {
        fields.push(("uuid".into(), Json::Str(uuid.clone())));
    }
    if let Some(creator) = &entry.creator {
        let mut creator_fields: Vec<(String, Json)> = Vec::new();
        if let Some(v) = &creator.device_agent {
            creator_fields.push(("device_agent".into(), Json::Str(v.clone())));
        }
        if let Some(v) = &creator.generation_date {
            creator_fields.push((
                "generation_date".into(),
                Json::Str(v.format("%Y-%m-%d %H:%M:%S").to_string()),
            ));
        }
        if let Some(v) = &creator.host_name {
            creator_fields.push(("host_name".into(), Json::Str(v.clone())));
        }
        if let Some(v) = &creator.os_agent {
            creator_fields.push(("os_agent".into(), Json::Str(v.clone())));
        }
        if let Some(v) = &creator.software_agent {
            creator_fields.push(("software_agent".into(), Json::Str(v.clone())));
        }
        if !creator_fields.is_empty() {
            fields.push(("creator".into(), Json::Object(creator_fields)));
        }
    }
    Json::Object(fields)
}

fn json_journal(entries: &[Entry], opts: &ExportOptions) -> String {
    let tags = Json::Object(
        tag_counts(entries, &opts.tagsymbols)
            .into_iter()
            .map(|(n, t)| (t, Json::Int(n as i64)))
            .collect(),
    );
    let root = Json::Object(vec![
        ("tags".into(), tags),
        (
            "entries".into(),
            Json::List(entries.iter().map(|e| entry_to_json(e, opts)).collect()),
        ),
    ]);
    dump_json(&root, 0)
}

fn json_entry(entry: &Entry, opts: &ExportOptions) -> String {
    dump_json(&entry_to_json(entry, opts), 0) + "\n"
}

// ---------------- Markdown / YAML shared body transform ----------------

pub const MONTH_NAMES: &[&str] = &[
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

/// Splits into lines keeping the line endings, like Python's
/// `str.splitlines(True)` for `\n` / `\r\n` text.
fn splitlines_keep(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            out.push(s[start..=i].to_string());
            start = i + 1;
        }
        i += 1;
    }
    if start < s.len() {
        out.push(s[start..].to_string());
    }
    out
}

fn is_atx_heading(line: &str) -> bool {
    let hashes = line.chars().take_while(|&c| c == '#').count();
    hashes >= 1 && line[hashes..].starts_with(' ')
}

fn is_setext(line: &str, ch: char) -> bool {
    let t = line.trim_end();
    !t.is_empty() && t.chars().all(|c| c == ch)
}

/// jrnl's heading-level shifting loop, shared by the Markdown and
/// YAML exporters: ATX headings gain one level (the `heading`
/// prefix), setext headings are rewritten as ATX, and (for YAML)
/// tag-only lines are dropped. Returns the transformed body and
/// whether any heading was pushed past H6.
fn shift_headings(
    body: &str,
    heading: &str,
    drop_tag_lines: bool,
    tagsymbols: &str,
) -> (String, bool) {
    let mut newbody = String::new();
    let mut previous_line = String::new();
    let mut warn = false;
    for line in splitlines_keep(body) {
        if is_atx_heading(&line) {
            newbody.push_str(&previous_line);
            newbody.push_str(heading);
            newbody.push_str(&line);
            let combined = format!("{heading}{line}");
            let hashes = combined.chars().take_while(|&c| c == '#').count();
            if hashes >= 7 && combined[hashes..].starts_with(' ') {
                warn = true;
            }
        } else if is_setext(&line, '=') && !previous_line.trim().is_empty() {
            newbody.push_str(heading);
            newbody.push_str("# ");
            newbody.push_str(&previous_line);
        } else if is_setext(&line, '-') && !previous_line.trim().is_empty() {
            newbody.push_str(heading);
            newbody.push_str("## ");
            newbody.push_str(&previous_line);
        } else if drop_tag_lines && is_tag_only_line(&line, tagsymbols) {
            // The line is dropped: previous_line becomes empty below.
        } else {
            newbody.push_str(&previous_line);
        }
        if is_atx_heading(&line)
            || (is_setext(&line, '=') && !previous_line.trim().is_empty())
            || (is_setext(&line, '-') && !previous_line.trim().is_empty())
            || (drop_tag_lines && is_tag_only_line(&line, tagsymbols))
        {
            previous_line = String::new();
        } else {
            previous_line = line;
        }
    }
    newbody.push_str(&previous_line);
    if !["\r", "\n", "\r\n", "\n\r"].contains(&previous_line.as_str()) {
        newbody.push('\n');
    }
    (newbody, warn)
}

/// A line made only of tags (jrnl's YAML exporter's
/// `multi_tag_regex`): whitespace-separated tokens that all start
/// with a tag symbol.
fn is_tag_only_line(line: &str, tagsymbols: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.split_whitespace().all(|tok| {
        let mut chars = tok.chars();
        match chars.next() {
            Some(first) if tagsymbols.contains(first) => {
                let rest: String = chars.collect();
                !rest.is_empty()
                    && rest
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || matches!(c, '-' | '+' | '*' | '#' | '/'))
            }
            _ => false,
        }
    })
}

fn date_str(entry: &Entry, opts: &ExportOptions) -> String {
    entry
        .date
        .format(&strftime_to_chrono(&opts.timeformat))
        .to_string()
}

/// Warns on stderr like jrnl's HeadingsPastH6 message.
fn warn_headings(entry: &Entry, opts: &ExportOptions, warn: bool) {
    if warn {
        eprintln!(
            "Headings increased past H6 on export - {} {}",
            date_str(entry, opts),
            entry.title
        );
    }
}

fn markdown_entry(entry: &Entry, opts: &ExportOptions, to_multifile: bool) -> String {
    let heading = if to_multifile { "#" } else { "###" };
    let body = if entry.body.is_empty() {
        String::new()
    } else {
        format!("\n{}", entry.body)
    };
    let (newbody, warn) = shift_headings(&body, heading, false, &opts.tagsymbols);
    warn_headings(entry, opts, warn);
    format!(
        "{} {} {}\n{} ",
        heading,
        date_str(entry, opts),
        entry.title,
        newbody
    )
}

fn markdown_journal(entries: &[Entry], opts: &ExportOptions) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut year = -1;
    let mut month = -1i32;
    for e in entries {
        if e.date.year() != year {
            year = e.date.year();
            out.push(format!("# {year}"));
            out.push(String::new());
        }
        if e.date.month() as i32 != month {
            month = e.date.month() as i32;
            out.push(format!("## {}", MONTH_NAMES[(month - 1) as usize]));
            out.push(String::new());
        }
        out.push(markdown_entry(e, opts, false));
    }
    out.join("\n")
}

// ---------------- YAML ----------------

fn yaml_entry(entry: &Entry, opts: &ExportOptions) -> ExportResult<String> {
    let body = if entry.body.is_empty() {
        String::new()
    } else {
        format!("\n{}", entry.body)
    };
    let (newbody, warn) = shift_headings(&body, "#", true, &opts.tagsymbols);
    warn_headings(entry, opts, warn);
    // Indent the body as a YAML block scalar: a leading tab, then a
    // tab before every line.
    let mut spacebody = String::from("\t");
    for line in splitlines_keep(&newbody) {
        spacebody.push('\t');
        spacebody.push_str(&line);
    }
    let tags: Vec<String> = entry
        .tags_with_symbols(&opts.tagsymbols)
        .iter()
        .map(|t| t.chars().skip(1).collect())
        .collect();
    Ok(format!(
        "---\ntitle: {}\ndate: {}\nstarred: {}\ntags: {}\nbody: |{}...",
        entry.title,
        date_str(entry, opts),
        if entry.starred { "True" } else { "False" },
        tags.join(", "),
        spacebody
    ))
}

// ---------------- Tags / Dates ----------------

fn tags_journal(entries: &[Entry], opts: &ExportOptions) -> String {
    let counts = tag_counts(entries, &opts.tagsymbols);
    if counts.is_empty() {
        return "[No tags found in journal.]".to_string();
    }
    counts
        .iter()
        .map(|(n, tag)| format!("{tag:20} : {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn dates_journal(entries: &[Entry]) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut counts: std::collections::HashMap<String, usize> = Default::default();
    for e in entries {
        let d = e.date.format("%Y-%m-%d").to_string();
        if !counts.contains_key(&d) {
            order.push(d.clone());
        }
        *counts.entry(d).or_default() += 1;
    }
    order
        .iter()
        .map(|d| format!("{d}, {}", counts[d]))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------- XML ----------------

fn xml_escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn xml_escape_attr(s: &str) -> String {
    xml_escape_text(s)
        .replace('"', "&quot;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;")
}

/// One `<entry>` element as jrnl's `entry_to_xml` builds it,
/// pretty-printed by minidom at the given indent level.
fn xml_entry_element(entry: &Entry, opts: &ExportOptions, level: usize) -> String {
    let pad = "\t".repeat(level);
    let pad1 = "\t".repeat(level + 1);
    let date = entry.date.format("%Y-%m-%dT%H:%M:%S").to_string();
    // minidom renders jrnl's bool attribute as "" when falsy;
    // a starred entry crashes jrnl before it can emit "True"
    // (see the module note), which jrnl-rs does not reproduce.
    let starred = if entry.starred { "True" } else { "" };
    let open = format!(
        "{pad}<entry date=\"{}\" starred=\"{starred}\">",
        xml_escape_attr(&date)
    );
    let tags = entry.tags_with_symbols(&opts.tagsymbols);
    let fulltext = xml_escape_text(&entry.fulltext());
    if tags.is_empty() {
        // Text-only element: minidom keeps it on one line.
        return format!("{open}{fulltext}</entry>");
    }
    let mut out = open;
    for t in &tags {
        out.push_str(&format!(
            "\n{pad1}<tag name=\"{}\"/>",
            xml_escape_attr(t)
        ));
    }
    out.push_str(&format!("\n{pad1}{fulltext}"));
    out.push_str(&format!("\n{pad}</entry>"));
    out
}

fn xml_journal(entries: &[Entry], opts: &ExportOptions) -> String {
    let mut out = String::from("<?xml version=\"1.0\" ?>\n<journal>\n\t<entries>");
    for e in entries {
        out.push('\n');
        out.push_str(&xml_entry_element(e, opts, 2));
    }
    out.push_str("\n\t</entries>\n\t<tags>");
    for (n, tag) in tag_counts(entries, &opts.tagsymbols) {
        out.push_str(&format!(
            "\n\t\t<tag name=\"{}\">{n}</tag>",
            xml_escape_attr(&tag)
        ));
    }
    out.push_str("\n\t</tags>\n</journal>\n");
    out
}

fn xml_single_entry(entry: &Entry, opts: &ExportOptions) -> String {
    format!(
        "<?xml version=\"1.0\" ?>\n{}\n",
        xml_entry_element(entry, opts, 0)
    )
}

// ---------------- Fancy ----------------

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn ljust(s: &str, width: usize) -> String {
    let n = char_len(s);
    if n >= width {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(width - n))
    }
}

/// Python `textwrap` chunking, as used by jrnl's FancyExporter:
/// whitespace runs are their own chunks, words may split after a
/// hyphen, and punctuation starts a new chunk when it follows a word
/// character.
fn textwrap_chunks(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut chunks: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            let start = i;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            chunks.push(chars[start..i].iter().collect());
            continue;
        }
        // A word chunk: consume until whitespace, but end the chunk
        // after a hyphen that sits between word characters, and
        // before punctuation that follows a word character.
        let start = i;
        let mut j = i;
        while j < chars.len() && !chars[j].is_whitespace() {
            let c = chars[j];
            if c == '-'
                && j > start
                && is_word_char(chars[j - 1])
                && j + 1 < chars.len()
                && is_word_char(chars[j + 1])
            {
                j += 1; // include the hyphen, then end the chunk
                break;
            }
            if j > start && !is_word_char(c) && is_word_char(chars[j - 1]) {
                break; // punctuation starts a new chunk
            }
            if j > start && is_word_char(c) && !is_word_char(chars[j - 1]) && chars[j - 1] != '\'' && chars[j - 1] != '\u{2019}' {
                // word char after punctuation (other than an
                // apostrophe inside a word) starts a new chunk
                // only when the punctuation chunk is "standalone";
                // Python attaches trailing punctuation to the word,
                // e.g. "entry." is chunks ["entry", "."] and ". "
                // continues; a following word then starts fresh.
                break;
            }
            j += 1;
        }
        if j == start {
            j += 1;
        }
        chunks.push(chars[start..j].iter().collect());
        i = j;
    }
    chunks.into_iter().filter(|c| !c.is_empty()).collect()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Python `textwrap.TextWrapper.wrap` with the defaults jrnl relies
/// on (drop_whitespace, break_long_words, break_on_hyphens), where
/// both indents are the same string. Widths and lengths are in
/// characters, like Python's `len`.
fn textwrap_wrap(text: &str, width: usize, indent: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    // expand_tabs + replace_whitespace: tabs become spaces (tabsize
    // 8), other whitespace characters become plain spaces.
    let mut expanded = String::new();
    let mut col = 0usize;
    for c in text.chars() {
        match c {
            '\t' => {
                let pad = 8 - (col % 8);
                expanded.push_str(&" ".repeat(pad));
                col += pad;
            }
            c if c.is_whitespace() => {
                expanded.push(' ');
                col += 1;
            }
            c => {
                expanded.push(c);
                col += 1;
            }
        }
    }
    let mut chunks = textwrap_chunks(&expanded);
    chunks.reverse(); // stack: pop() takes the next chunk
    let indent_len = char_len(indent);
    let mut lines: Vec<String> = Vec::new();
    while !chunks.is_empty() {
        // Drop whitespace chunks at the start of a line.
        while chunks.last().map(|c| c.trim().is_empty()) == Some(true) {
            chunks.pop();
        }
        if chunks.is_empty() {
            break;
        }
        let avail = width.saturating_sub(indent_len).max(1);
        let mut cur: Vec<String> = Vec::new();
        let mut cur_len = 0usize;
        while let Some(chunk) = chunks.last() {
            let l = char_len(chunk);
            if cur_len + l <= avail {
                cur_len += l;
                cur.push(chunks.pop().unwrap());
            } else if l > avail {
                // Long word: fill the rest of this line with a
                // piece of it and continue on the next line.
                let space_left = avail.saturating_sub(cur_len).max(1);
                let chunk = chunks.pop().unwrap();
                let chars: Vec<char> = chunk.chars().collect();
                let piece: String = chars[..space_left.min(chars.len())].iter().collect();
                let rest: String = chars[space_left.min(chars.len())..].iter().collect();
                cur.push(piece);
                if !rest.is_empty() {
                    chunks.push(rest);
                }
                break;
            } else {
                break;
            }
        }
        // Drop a trailing whitespace chunk on the line.
        if cur.last().map(|c| c.trim().is_empty()) == Some(true) {
            cur.pop();
        }
        if !cur.is_empty() {
            lines.push(format!("{}{}", indent, cur.concat()));
        }
    }
    lines
}

fn fancy_entry(entry: &Entry, opts: &ExportOptions) -> ExportResult<String> {
    let linewrap = if opts.linewrap == 0 { 79 } else { opts.linewrap };
    let date = date_str(entry, opts);
    let date_len = char_len(&date);
    let initial_linewrap = (linewrap as i64 - date_len as i64 - 2).max(1) as usize;
    let body_linewrap = linewrap.saturating_sub(2);
    if body_linewrap == 0 {
        return Err(ExportError::Message(format!(
            "linewrap {linewrap} is too small for the date format"
        )));
    }
    let mut card: Vec<String> = Vec::new();
    card.push(format!(
        "┎{}╮{}",
        "─".repeat(initial_linewrap),
        date
    ));
    if char_len(&card[0]) > linewrap {
        return Err(ExportError::Message(format!(
            "linewrap {linewrap} is too small for the date format (needs {} more columns)",
            char_len(&card[0]) - linewrap
        )));
    }
    let mut title_lines = textwrap_wrap(&entry.title, initial_linewrap, "┃ ");
    if title_lines.is_empty() {
        title_lines.push(String::new());
    }
    card.push(format!(
        "{}╘{}╕",
        ljust(&title_lines[0], initial_linewrap + 1),
        "═".repeat(date_len.saturating_sub(1))
    ));
    if title_lines.len() > 1 {
        let rest = title_lines[1..]
            .iter()
            .map(|l| l.strip_prefix("┃ ").unwrap_or(l).to_string())
            .collect::<Vec<_>>()
            .join(" ");
        for line in textwrap_wrap(&rest, body_linewrap, "┃ ") {
            card.push(format!("{}│", ljust(&line, body_linewrap + 1)));
        }
    }
    if !entry.body.is_empty() {
        card.push(format!("┠{}┤", "╌".repeat(body_linewrap)));
        for line in split_body_lines(&entry.body) {
            let wrapped = textwrap_wrap(&line, body_linewrap, "┃ ");
            if wrapped.is_empty() {
                card.push(format!("{}│", ljust("┃", body_linewrap + 1)));
            } else {
                for bl in wrapped {
                    card.push(format!("{}│", ljust(&bl, body_linewrap + 1)));
                }
            }
        }
    }
    card.push(format!("┖{}┘", "─".repeat(body_linewrap)));
    Ok(card.join("\n"))
}

/// Python `str.splitlines()` for journal text: splits on \n, \r\n,
/// \r (and the unicode line boundaries, which do not occur in
/// practice in journal files).
fn split_body_lines(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in body.split('\n') {
        out.push(part.strip_suffix('\r').unwrap_or(part).to_string());
    }
    if body.ends_with('\n') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn entry(y: i32, mo: u32, d: u32, h: u32, mi: u32, title: &str, body: &str) -> Entry {
        Entry::new(
            NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap()
                .and_hms_opt(h, mi, 0)
                .unwrap(),
            title,
            body,
        )
    }

    fn opts() -> ExportOptions {
        ExportOptions {
            timeformat: "%Y-%m-%d %H:%M".to_string(),
            tagsymbols: "#@".to_string(),
            linewrap: 79,
            ..Default::default()
        }
    }

    #[test]
    fn json_matches_python_dumps() {
        let e = entry(
            2020,
            6,
            28,
            18,
            22,
            "This is the first sample entry",
            "This is the sample body text of the first sample entry. @tag",
        );
        let out = json_journal(&[e], &opts());
        let expected = r#"{
  "tags": {
    "@tag": 1
  },
  "entries": [
    {
      "title": "This is the first sample entry",
      "body": "This is the sample body text of the first sample entry. @tag",
      "date": "2020-06-28",
      "time": "18:22",
      "tags": [
        "@tag"
      ],
      "starred": false
    }
  ]
}"#;
        assert_eq!(out, expected);
    }

    #[test]
    fn json_escapes_like_python() {
        assert_eq!(json_escape("日本"), "\"\\u65e5\\u672c\"");
        assert_eq!(json_escape("a\nb\"c"), "\"a\\nb\\\"c\"");
        assert_eq!(json_escape(""), "\"\"");
    }

    #[test]
    fn slugify_cases() {
        assert_eq!(slugify("This is the first sample entry"), "this-is-the-first-sample-entry");
        assert_eq!(slugify("Café Über!"), "cafe-uber");
        assert_eq!(slugify("hello   world--again"), "hello-world-again");
    }

    #[test]
    fn markdown_journal_structure() {
        let e1 = entry(2020, 6, 28, 18, 22, "First", "Body text.");
        let e2 = entry(2020, 6, 29, 9, 15, "Second", "# Heading\nMore.");
        let out = markdown_journal(&[e1, e2], &opts());
        assert!(out.starts_with("# 2020\n\n## June\n\n### 2020-06-28 18:22 First\n\nBody text.\n "));
        assert!(out.contains("#### Heading"));
    }

    #[test]
    fn yaml_requires_directory_for_journal() {
        let e = entry(2020, 6, 28, 18, 22, "First", "Body.");
        assert_eq!(
            export_journal("yaml", &[e], &opts()),
            Err(ExportError::YamlMustBeDirectory)
        );
    }

    #[test]
    fn yaml_entry_format() {
        let e = entry(2021, 2, 14, 8, 30, "Tag line entry", "@onlytag @rust\nSome body after tags.");
        let out = yaml_entry(&e, &opts()).unwrap();
        assert!(out.starts_with("---\ntitle: Tag line entry\ndate: 2021-02-14 08:30\nstarred: False\ntags: onlytag, rust\nbody: |\t"));
        assert!(out.ends_with("..."));
        // The tag-only line is dropped from the body.
        assert!(!out.contains("@onlytag @rust"));
        assert!(out.contains("Some body after tags."));
    }

    #[test]
    fn dates_counts() {
        let e1 = entry(2021, 1, 3, 10, 0, "A", "");
        let e2 = entry(2021, 1, 3, 11, 0, "B", "");
        assert_eq!(dates_journal(&[e1, e2]), "2021-01-03, 2");
    }

    #[test]
    fn xml_structure() {
        let e = entry(2020, 6, 28, 18, 22, "First entry", "Body @tag");
        let out = xml_journal(&[e], &opts());
        assert!(out.starts_with("<?xml version=\"1.0\" ?>\n<journal>\n\t<entries>\n"));
        assert!(out.contains("<entry date=\"2020-06-28T18:22:00\" starred=\"\">"));
        assert!(out.contains("<tag name=\"@tag\"/>"));
        assert!(out.contains("<tag name=\"@tag\">1</tag>"));
        assert!(out.ends_with("</journal>\n"));
    }

    #[test]
    fn fancy_card_shape() {
        let e = entry(2020, 6, 28, 18, 22, "This is the first sample entry", "This is the sample body text of the first sample entry. @tag");
        let out = fancy_entry(&e, &opts()).unwrap();
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[0].starts_with('┎'));
        assert!(lines[0].ends_with("2020-06-28 18:22"));
        assert!(lines[1].contains('╘'));
        assert!(lines[2].starts_with('┠'));
        assert!(lines[4].starts_with('┖'));
        for l in &lines {
            assert_eq!(l.chars().count(), 79, "line: {l}");
        }
    }

    #[test]
    fn textwrap_wraps_words() {
        let lines = textwrap_wrap("This is the sample body text of the first sample entry.", 20, "┃ ");
        assert!(lines.iter().all(|l| l.chars().count() <= 20));
        assert_eq!(lines[0], "┃ This is the sample");
    }
}
