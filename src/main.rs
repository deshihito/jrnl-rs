// Copyright © 2012-2023 jrnl contributors (Rust port)
// License: GPL-3.0-only
//
// jrnl-rs command line interface (v1 core).
//
// Behaviour follows jrnl's `jrnl/args.py` + `jrnl/controller.py`:
//   * `jrnl [journal:] [text...]` appends an entry stamped "now"
//     (a leading `date: ` prefix in the text is honoured).
//   * Text made up only of tags, or any search flag, switches to
//     search/display mode instead of writing.
//   * jrnl's single-dash flags (-on, -from, -to, -contains, ...) and
//     the `-3` shortcut for `-n 3` are accepted via argv preprocessing,
//     exactly like jrnl's own parser does.
//
// Out of scope for v1 (each bails with an explicit "not yet implemented"
// error): encrypted journals, natural-language dates ('last monday'),
// exports other than tags/short/pretty display, --edit, --delete,
// --change-time, --encrypt/--decrypt/--import, templates, and opening
// $EDITOR when no entry text is given.

use std::io::Read;
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime};
use clap::{ArgAction, Parser};

use jrnl_rs::entry::Entry;
use jrnl_rs::journal::Journal;

// The library crate does not (yet) re-export the config module, so the
// binary includes it directly.
mod config;
use crate::config::{Config, JournalConfig};

#[derive(Parser, Debug)]
#[command(
    name = "jrnl",
    version,
    about = "Collect your thoughts and notes without leaving the command line",
    disable_version_flag = true
)]
struct Cli {
    #[arg(long = "version", short = 'v', action = ArgAction::Version, help = "Print version information")]
    version: (),

    #[arg(long, help = "Print information useful for troubleshooting")]
    debug: bool,

    // ----- standalone commands -----
    #[arg(long, visible_alias = "ls", help = "List all configured journals")]
    list: bool,

    #[arg(long, help = "Show diagnostic information")]
    diagnostic: bool,

    #[arg(long, help = "Encrypt selected journal with a password [not yet implemented]")]
    encrypt: bool,

    #[arg(long, help = "Decrypt selected journal [not yet implemented]")]
    decrypt: bool,

    #[arg(long = "import", help = "Import entries from another journal [not yet implemented]")]
    import: bool,

    #[arg(long, value_name = "FILENAME", help = "File to read from / write to, depending on the command")]
    file: Option<PathBuf>,

    // ----- writing -----
    #[arg(long, value_name = "PATH", help = "Path to a template file [not yet implemented]")]
    template: Option<String>,

    // ----- searching -----
    #[arg(long = "on", value_name = "DATE", help = "Show entries on this date")]
    on_date: Option<String>,

    #[arg(long = "today-in-history", help = "Show entries of today over the years")]
    today_in_history: bool,

    #[arg(long, value_name = "DATE", help = "Show entries in this month of any year")]
    month: Option<String>,

    #[arg(long, value_name = "DATE", help = "Show entries on this day of any month")]
    day: Option<String>,

    #[arg(long, value_name = "DATE", help = "Show entries of a specific year")]
    year: Option<String>,

    #[arg(long = "from", value_name = "DATE", help = "Show entries after, or on, this date")]
    start_date: Option<String>,

    #[arg(long = "to", value_name = "DATE", help = "Show entries before, or on, this date")]
    end_date: Option<String>,

    #[arg(long = "contains", value_name = "TEXT", help = "Show entries containing specific text")]
    contains: Vec<String>,

    #[arg(long = "and", help = "Show only entries that match all conditions (default: OR)")]
    strict: bool,

    #[arg(long, help = "Show only starred entries")]
    starred: bool,

    #[arg(long, help = "Show only entries that have at least one tag")]
    tagged: bool,

    #[arg(
        long = "not",
        value_name = "TAG/TEXT",
        help = "Exclude entries with this tag (or containing this text)"
    )]
    excluded: Vec<String>,

    #[arg(short = 'n', value_name = "NUMBER", help = "Show a maximum of NUMBER entries")]
    limit: Option<usize>,

    // ----- actions on search results -----
    #[arg(long, help = "Open the selected entries in your editor [not yet implemented]")]
    edit: bool,

    #[arg(long, help = "Interactively delete selected entries [not yet implemented]")]
    delete: bool,

    #[arg(
        long = "change-time",
        value_name = "DATE",
        num_args = 0..=1,
        default_missing_value = "now",
        help = "Change timestamp for selected entries [not yet implemented]"
    )]
    change_time: Option<String>,

    #[arg(
        long,
        visible_alias = "export",
        value_name = "TYPE",
        help = "Display entries in an alternate format (v1: pretty, short, tags)"
    )]
    format: Option<String>,

    #[arg(long, help = "List all tags and their counts (alias for '--format tags')")]
    tags: bool,

    #[arg(long, short = 's', help = "Show only entry titles")]
    short: bool,

    // ----- config -----
    #[arg(
        long = "config-override",
        value_names = ["KEY", "VALUE"],
        num_args = 2,
        help = "Override a config key for this invocation only"
    )]
    config_override: Vec<String>,

    #[arg(long = "config-file", value_name = "PATH", help = "Use an alternate config file")]
    config_file: Option<PathBuf>,

    /// Entry text, search terms, or a leading `journal:` name.
    #[arg(value_name = "TEXT")]
    text: Vec<String>,
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let cli = Cli::parse_from(preprocess_args(argv));
    if let Err(err) = run(cli) {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
}

/// jrnl accepts single-dash long flags (`-on`, `-from`, ...) and the
/// `-3` shortcut for `-n 3`; rewrite those to the forms clap expects.
/// Rewriting stops at a literal `--`.
fn preprocess_args(argv: Vec<String>) -> Vec<String> {
    const SINGLE_DASH: &[(&str, &str)] = &[
        ("-on", "--on"),
        ("-from", "--from"),
        ("-to", "--to"),
        ("-until", "--to"),
        ("-contains", "--contains"),
        ("-and", "--and"),
        ("-starred", "--starred"),
        ("-tagged", "--tagged"),
        ("-not", "--not"),
        ("-today-in-history", "--today-in-history"),
        ("-month", "--month"),
        ("-day", "--day"),
        ("-year", "--year"),
        ("-ls", "--list"),
        ("-i", "--file"),
        ("-o", "--file"),
        ("-cf", "--config-file"),
        ("-co", "--config-override"),
    ];
    let mut out = Vec::with_capacity(argv.len() + 2);
    let mut after_ddash = false;
    for (i, arg) in argv.into_iter().enumerate() {
        if i == 0 || after_ddash {
            out.push(arg);
            continue;
        }
        if arg == "--" {
            after_ddash = true;
            out.push(arg);
            continue;
        }
        if let Some((_, long)) = SINGLE_DASH.iter().find(|(short, _)| *short == arg) {
            out.push(long.to_string());
            continue;
        }
        // `-123` -> `-n 123`
        if arg.len() > 1 && arg.starts_with('-') && arg[1..].chars().all(|c| c.is_ascii_digit()) {
            out.push("-n".to_string());
            out.push(arg[1..].to_string());
            continue;
        }
        out.push(arg);
    }
    out
}

fn run(cli: Cli) -> Result<()> {
    // Standalone commands that are out of scope for v1.
    for (flag, on) in [
        ("--encrypt", cli.encrypt),
        ("--decrypt", cli.decrypt),
        ("--import", cli.import),
        ("--edit", cli.edit),
        ("--delete", cli.delete),
    ] {
        if on {
            bail!("{flag} is not yet implemented in jrnl-rs v1");
        }
    }
    if cli.change_time.is_some() {
        bail!("--change-time is not yet implemented in jrnl-rs v1");
    }
    if cli.template.is_some() {
        bail!("--template is not yet implemented in jrnl-rs v1");
    }

    let mut config = Config::load(cli.config_file.as_deref())?;
    apply_config_overrides(&mut config, &cli.config_override);

    if cli.debug {
        eprintln!(
            "[debug] config source: {}",
            config
                .source_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(built-in defaults)".to_string())
        );
    }

    if cli.diagnostic {
        println!("jrnl-rs {}", env!("CARGO_PKG_VERSION"));
        println!(
            "config: {}",
            config
                .source_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(built-in defaults)".to_string())
        );
        for j in &config.journals {
            println!("journal {}: {}", j.name, j.path.display());
        }
        return Ok(());
    }

    if cli.list {
        print_journals(&config, cli.format.as_deref())?;
        return Ok(());
    }

    // First text token may name a journal ("work:" or just "work"),
    // mirroring get_journal_name in jrnl's config.py.
    let (journal_name, journal_prefix_given, mut text) = split_journal_name(&config, &cli.text);

    // Piped stdin (with no CLI text and no search flags) is entry text,
    // like jrnl. An empty pipe falls through to display mode.
    if text.is_empty() && !has_search_args(&cli) {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            let mut buf = String::new();
            if std::io::stdin().read_to_string(&mut buf).is_ok() && !buf.trim().is_empty() {
                text = vec![buf.trim().to_string()];
            }
        }
    }
    let journal_cfg = config.journal(&journal_name).ok_or_else(|| {
        anyhow!(
            "journal '{journal_name}' not found in config. Configured journals: {}",
            config.journal_names().join(", ")
        )
    })?;
    if cli.debug {
        eprintln!("[debug] journal '{journal_name}': {}", journal_cfg.path.display());
    }
    if journal_cfg.encrypt {
        bail!(
            "journal '{journal_name}' is encrypted; encrypted journals are not yet implemented in jrnl-rs v1"
        );
    }

    let path = journal_cfg.path.clone();
    let mut journal = Journal::load(&path)
        .with_context(|| format!("failed to load journal {}", path.display()))?;

    if wants_write(&cli, &text, &config) {
        write_entry(&cli, &config, journal_cfg, &mut journal, &path, &text)
    } else if text.is_empty() && journal_prefix_given && !has_search_args(&cli) {
        // `jrnl work:` with nothing else opens the editor in jrnl.
        bail!(
            "no entry text given; opening an editor is not yet implemented in jrnl-rs v1 \
             (pass the entry text on the command line)"
        );
    } else {
        display_entries(&cli, &config, &journal, &text)
    }
}

// ---------- mode selection (jrnl/controller.py) ----------

fn has_search_args(cli: &Cli) -> bool {
    cli.on_date.is_some()
        || cli.today_in_history
        || cli.month.is_some()
        || cli.day.is_some()
        || cli.year.is_some()
        || cli.start_date.is_some()
        || cli.end_date.is_some()
        || !cli.contains.is_empty()
        || cli.starred
        || cli.tagged
        || !cli.excluded.is_empty()
        || cli.limit.is_some()
        || cli.tags
        || cli.short
        || cli.format.is_some()
}

fn is_tag_token(token: &str, tagsymbols: &str) -> bool {
    token
        .chars()
        .next()
        .map(|c| tagsymbols.contains(c))
        .unwrap_or(false)
}

/// jrnl writes unless a search/display flag is present or the text is
/// made up entirely of tags. (Piped stdin has already been folded into
/// `text` by the caller.)
fn wants_write(cli: &Cli, text: &[String], config: &Config) -> bool {
    if has_search_args(cli) || text.is_empty() {
        return false;
    }
    !text.iter().all(|t| is_tag_token(t, &config.tagsymbols))
}

fn split_journal_name(config: &Config, text: &[String]) -> (String, bool, Vec<String>) {
    if let Some(first) = text.first() {
        let candidate = first.strip_suffix(':').unwrap_or(first);
        if config.journal(candidate).is_some() {
            return (candidate.to_string(), true, text[1..].to_vec());
        }
    }
    (
        crate::config::DEFAULT_JOURNAL_KEY.to_string(),
        false,
        text.to_vec(),
    )
}

// ---------- writing ----------

fn write_entry(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    journal: &mut Journal,
    path: &PathBuf,
    text: &[String],
) -> Result<()> {
    let _ = cli;
    let _ = journal_cfg;
    let raw = text.join(" ");
    if raw.trim().is_empty() {
        bail!(
            "no entry text given; opening an editor is not yet implemented in jrnl-rs v1 \
             (pass the entry text on the command line)"
        );
    }

    let (date, body_text) = extract_date_prefix(&raw, config);
    // Entry::from_text performs jrnl's title/body split and starred
    // detection on the raw entry text.
    let entry = Entry::from_text(date, &body_text);
    journal.add(entry);
    journal
        .save(path)
        .with_context(|| format!("failed to save journal {}", path.display()))?;
    Ok(())
}

/// jrnl honours a leading `date: ` prefix in the first line
/// (Journal.new_entry). Supported here: ISO-style dates/times plus
/// today/yesterday/tomorrow/now. Natural-language dates such as
/// 'last monday' are out of scope for v1 and stay part of the text.
fn extract_date_prefix(raw: &str, config: &Config) -> (NaiveDateTime, String) {
    let now = Local::now().naive_local();
    let first_line_end = raw.find('\n').unwrap_or(raw.len());
    let first_line = &raw[..first_line_end];
    if let Some(colon) = first_line.find(": ") {
        if colon > 0 {
            if let Some(date) = parse_datetime_loose(
                first_line[..colon].trim(),
                config.default_hour,
                config.default_minute,
                now,
            ) {
                let rest = raw[colon + 2..].trim_start().to_string();
                return (date, rest);
            }
        }
    }
    (now, raw.to_string())
}

// ---------- searching / display ----------

struct Filters {
    start: Option<NaiveDateTime>,
    end: Option<NaiveDateTime>,
    month: Option<u32>,
    day: Option<u32>,
    year: Option<i32>,
    tags: Vec<String>,
    contains: Vec<String>,
    excluded_tags: Vec<String>,
    excluded_text: Vec<String>,
}

fn build_filters(cli: &Cli, config: &Config, text: &[String]) -> Result<Filters> {
    let now = Local::now().naive_local();
    let (dh, dm) = (config.default_hour, config.default_minute);
    let mut f = Filters {
        start: None,
        end: None,
        month: None,
        day: None,
        year: None,
        tags: Vec::new(),
        contains: cli
            .contains
            .iter()
            .map(|s| s.to_lowercase())
            .collect(),
        excluded_tags: Vec::new(),
        excluded_text: Vec::new(),
    };

    if let Some(on) = &cli.on_date {
        let d = parse_filter_date(on, dh, dm, now)
            .ok_or_else(|| anyhow!("could not parse date: {on}"))?;
        f.start = Some(day_start(d.date()));
        f.end = Some(day_end(d.date()));
    }
    if let Some(from) = &cli.start_date {
        let d = parse_filter_date(from, dh, dm, now)
            .ok_or_else(|| anyhow!("could not parse date: {from}"))?;
        f.start = Some(d);
    }
    if let Some(to) = &cli.end_date {
        let d = parse_filter_date(to, dh, dm, now)
            .ok_or_else(|| anyhow!("could not parse date: {to}"))?;
        // jrnl treats -to as inclusive: a bare date means end of day.
        f.end = Some(if has_time_component(to) { d } else { day_end(d.date()) });
    }
    if cli.today_in_history {
        f.month = Some(now.month());
        f.day = Some(now.day());
    }
    if let Some(m) = &cli.month {
        f.month = Some(
            m.trim()
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=12).contains(n))
                .or_else(|| parse_filter_date(m, dh, dm, now).map(|d| d.month()))
                .ok_or_else(|| anyhow!("could not parse month: {m}"))?,
        );
    }
    if let Some(d) = &cli.day {
        f.day = Some(
            d.trim()
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=31).contains(n))
                .or_else(|| parse_filter_date(d, dh, dm, now).map(|x| x.day()))
                .ok_or_else(|| anyhow!("could not parse day: {d}"))?,
        );
    }
    if let Some(y) = &cli.year {
        f.year = Some(
            y.trim()
                .parse::<i32>()
                .ok()
                .or_else(|| parse_filter_date(y, dh, dm, now).map(|d| d.year()))
                .ok_or_else(|| anyhow!("could not parse year: {y}"))?,
        );
    }

    // Positional text in search mode: @tag / #tag tokens filter by tag,
    // anything else is a text search term (jrnl passes the text to its
    // tag filter; jrnl-rs also treats bare words as -contains terms).
    for token in text {
        if is_tag_token(token, &config.tagsymbols) {
            f.tags.push(token.to_lowercase());
        } else {
            f.contains.push(token.to_lowercase());
        }
    }
    for ex in &cli.excluded {
        if is_tag_token(ex, &config.tagsymbols) {
            f.excluded_tags.push(ex.to_lowercase());
        } else {
            f.excluded_text.push(ex.to_lowercase());
        }
    }
    Ok(f)
}

fn entry_matches(entry: &Entry, f: &Filters, cli: &Cli, config: &Config) -> bool {
    let d = entry.date;
    if let Some(start) = f.start {
        if d < start {
            return false;
        }
    }
    if let Some(end) = f.end {
        if d > end {
            return false;
        }
    }
    if let Some(m) = f.month {
        if d.month() != m {
            return false;
        }
    }
    if let Some(day) = f.day {
        if d.day() != day {
            return false;
        }
    }
    if let Some(y) = f.year {
        if d.year() != y {
            return false;
        }
    }

    let entry_tags: Vec<String> = entry
        .tags_with_symbols(&config.tagsymbols)
        .iter()
        .map(|t| t.to_string().to_lowercase())
        .collect();
    let haystack = format!("{} {}", entry.title, entry.body).to_lowercase();

    if cli.starred && !entry.starred {
        return false;
    }
    if cli.tagged && entry_tags.is_empty() {
        return false;
    }
    for t in &f.excluded_tags {
        if entry_tags.iter().any(|et| et == t) {
            return false;
        }
    }
    for t in &f.excluded_text {
        if haystack.contains(t.as_str()) {
            return false;
        }
    }

    // Tag / text conditions: OR by default, AND with -and (jrnl's
    // default is OR across search terms, strict with -and).
    let mut conditions: Vec<bool> = Vec::new();
    for t in &f.tags {
        conditions.push(entry_tags.iter().any(|et| et == t));
    }
    for c in &f.contains {
        conditions.push(haystack.contains(c.as_str()));
    }
    if !conditions.is_empty() {
        if cli.strict {
            if !conditions.iter().all(|c| *c) {
                return false;
            }
        } else if !conditions.iter().any(|c| *c) {
            return false;
        }
    }
    true
}

fn display_entries(cli: &Cli, config: &Config, journal: &Journal, text: &[String]) -> Result<()> {
    let format = cli.format.as_deref().unwrap_or("");
    let want_tags = cli.tags || format.eq_ignore_ascii_case("tags");
    let want_short = cli.short || format.eq_ignore_ascii_case("short");
    if !format.is_empty()
        && !want_tags
        && !want_short
        && !format.eq_ignore_ascii_case("pretty")
        && !format.eq_ignore_ascii_case("jrnl")
        && !format.eq_ignore_ascii_case("text")
    {
        bail!("--format {format} is not yet implemented in jrnl-rs v1 (supported: pretty, short, tags)");
    }

    let filters = build_filters(cli, config, text)?;
    let mut entries: Vec<&Entry> = journal
        .entries
        .iter()
        .filter(|e| entry_matches(e, &filters, cli, config))
        .collect();
    entries.sort_by_key(|e| e.date);
    if let Some(n) = cli.limit {
        if entries.len() > n {
            entries = entries.split_off(entries.len() - n);
        }
    }

    if want_tags {
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for e in &entries {
            for t in e.tags_with_symbols(&config.tagsymbols) {
                *counts.entry(t.to_string().to_lowercase()).or_default() += 1;
            }
        }
        let mut rows: Vec<(String, usize)> = counts.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (tag, count) in rows {
            println!("{tag}: {count}");
        }
        return Ok(());
    }

    let mut out: Vec<String> = Vec::new();
    for e in &entries {
        out.push(format_entry(e, config, want_short));
    }
    if !out.is_empty() {
        println!("{}", out.join("\n\n"));
    }
    Ok(())
}

fn format_entry(entry: &Entry, config: &Config, short: bool) -> String {
    let chrono_fmt = strftime_to_chrono(&config.timeformat);
    let date_str = entry.date.format(&chrono_fmt).to_string();
    let indent = if config.indent_character.is_empty() {
        String::new()
    } else {
        format!("{} ", config.indent_character.trim_end())
    };
    let mut lines = vec![format!("[{date_str}] {}", entry.title.trim_end())];
    if !short {
        for line in entry.body.lines() {
            lines.push(format!("{indent}{line}"));
        }
    }
    lines.join("\n")
}

fn print_journals(config: &Config, format: Option<&str>) -> Result<()> {
    match format {
        Some("json") => {
            let items: Vec<String> = config
                .journals
                .iter()
                .map(|j| {
                    format!(
                        "{{\"{}\": {}}}",
                        json_escape(&j.name),
                        json_escape(&j.path.to_string_lossy())
                    )
                })
                .collect();
            println!("{{ {} }}", items.join(", "));
        }
        Some(f) if !f.eq_ignore_ascii_case("yaml") && !f.eq_ignore_ascii_case("pretty") => {
            bail!("--list --format {f} is not yet implemented in jrnl-rs v1 (supported: yaml, json)");
        }
        _ => {
            for j in &config.journals {
                println!("{}: {}", j.name, j.path.display());
            }
        }
    }
    Ok(())
}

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
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------- config overrides ----------

fn apply_config_overrides(config: &mut Config, pairs: &[String]) {
    // clap collects KEY VALUE pairs flattened; jrnl supports dotted keys.
    for pair in pairs.chunks(2) {
        if pair.len() < 2 {
            break;
        }
        let (key, value) = (&pair[0], &pair[1]);
        match key.as_str() {
            "editor" => config.editor = value.clone(),
            "timeformat" => config.timeformat = value.clone(),
            "tagsymbols" => config.tagsymbols = value.clone(),
            "indent_character" => config.indent_character = value.clone(),
            "linewrap" => {
                if let Ok(n) = value.parse() {
                    config.linewrap = n;
                }
            }
            "default_hour" => {
                if let Ok(n) = value.parse() {
                    config.default_hour = n;
                }
            }
            "default_minute" => {
                if let Ok(n) = value.parse() {
                    config.default_minute = n;
                }
            }
            "highlight" => {
                if let Ok(b) = value.parse() {
                    config.highlight = b;
                }
            }
            "encrypt" => {
                if let Ok(b) = value.parse() {
                    config.encrypt = b;
                }
            }
            _ => {
                // Dotted journal overrides: journals.<name>.journal / .encrypt
                if let Some(rest) = key.strip_prefix("journals.") {
                    if let Some((name, field)) = rest.split_once('.') {
                        if let Some(j) = config.journals.iter_mut().find(|j| j.name == name) {
                            match field {
                                "journal" => {
                                    j.path = crate::config::expand_path(value);
                                }
                                "encrypt" => {
                                    if let Ok(b) = value.parse() {
                                        j.encrypt = b;
                                    }
                                }
                                "editor" => j.editor = Some(value.clone()),
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------- date parsing ----------

fn day_start(d: NaiveDate) -> NaiveDateTime {
    d.and_time(NaiveTime::default())
}

fn day_end(d: NaiveDate) -> NaiveDateTime {
    d.and_time(NaiveTime::from_hms_opt(23, 59, 59).unwrap())
}

fn has_time_component(s: &str) -> bool {
    let s = s.trim();
    s.contains('T') || s.matches(':').count() >= 1 && s.chars().any(|c| c.is_ascii_digit()) && s.len() > 10
}

/// Parse the date strings jrnl-rs v1 supports for filters and entry
/// prefixes: ISO dates/datetimes and today/yesterday/tomorrow/now.
/// When no time is present, `default_hour:default_minute` is used
/// (jrnl's behaviour for entry dates).
fn parse_filter_date(
    s: &str,
    default_hour: u32,
    default_minute: u32,
    now: NaiveDateTime,
) -> Option<NaiveDateTime> {
    parse_datetime_loose(s, default_hour, default_minute, now)
}

fn parse_datetime_loose(
    s: &str,
    default_hour: u32,
    default_minute: u32,
    now: NaiveDateTime,
) -> Option<NaiveDateTime> {
    let lower = s.trim().to_lowercase();
    match lower.as_str() {
        "now" => return Some(now),
        "today" => {
            return NaiveDateTime::new(
                now.date(),
                NaiveTime::from_hms_opt(default_hour, default_minute, 0)?,
            )
            .into();
        }
        "yesterday" => {
            return NaiveDateTime::new(
                now.date() - chrono::Duration::days(1),
                NaiveTime::from_hms_opt(default_hour, default_minute, 0)?,
            )
            .into();
        }
        "tomorrow" => {
            return NaiveDateTime::new(
                now.date() + chrono::Duration::days(1),
                NaiveTime::from_hms_opt(default_hour, default_minute, 0)?,
            )
            .into();
        }
        _ => {}
    }

    const DT_FORMATS: &[&str] = &[
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
        "%m/%d/%Y %H:%M",
        "%Y-%m-%d %I:%M %p",
        "%Y-%m-%d %I:%M:%S %p",
    ];
    for fmt in DT_FORMATS {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s.trim(), fmt) {
            return Some(dt);
        }
    }
    const D_FORMATS: &[&str] = &[
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%m/%d/%Y",
        "%m-%d-%Y",
        "%B %d %Y",
        "%b %d %Y",
        "%B %d, %Y",
        "%b %d, %Y",
        "%Y",
    ];
    for fmt in D_FORMATS {
        if let Ok(d) = NaiveDate::parse_from_str(s.trim(), fmt) {
            let date = if *fmt == "%Y" {
                NaiveDate::from_ymd_opt(d.year(), 1, 1)?
            } else {
                d
            };
            return NaiveDateTime::new(
                date,
                NaiveTime::from_hms_opt(default_hour, default_minute, 0)?,
            )
            .into();
        }
    }
    // Time-only, e.g. "2pm" / "14:30" (jrnl accepts these for entries).
    const T_FORMATS: &[&str] = &["%H:%M", "%H:%M:%S", "%I:%M %p", "%I %p", "%I:%M%p"];
    for fmt in T_FORMATS {
        if let Ok(t) = NaiveTime::parse_from_str(s.trim(), fmt) {
            return Some(NaiveDateTime::new(now.date(), t));
        }
    }
    None
}

/// Translate the strftime-style `timeformat` from jrnl's config into a
/// chrono format string. Covers the tokens jrnl documents plus the
/// composite ones (%F, %r, %R, %T, %D) that chrono lacks.
fn strftime_to_chrono(fmt: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocess_rewrites_jrnl_flags() {
        let argv: Vec<String> = ["jrnl", "-on", "2020-01-01", "-3", "hello"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            preprocess_args(argv),
            vec!["jrnl", "--on", "2020-01-01", "-n", "3", "hello"]
        );
    }

    #[test]
    fn preprocess_stops_after_double_dash() {
        let argv: Vec<String> = ["jrnl", "--", "-on"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(preprocess_args(argv), vec!["jrnl", "--", "-on"]);
    }

    #[test]
    fn date_prefix_extraction() {
        let config = Config::default();
        let (date, rest) = extract_date_prefix("2020-01-02 03:04: My title. Body", &config);
        assert_eq!(rest, "My title. Body");
        assert_eq!(date.date().to_string(), "2020-01-02");
        let (_, rest2) = extract_date_prefix("Note: not a date", &config);
        assert_eq!(rest2, "Note: not a date");
    }

    #[test]
    fn timeformat_translation() {
        assert_eq!(strftime_to_chrono("%F %r"), "%Y-%m-%d %I:%M:%S %p");
    }
}
