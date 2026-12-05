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
// Folder and DayOne-format journals are supported, mirroring
// `jrnl/journals/FolderJournal.py` and `DayOneJournal.py`; the format
// is detected from the journal path's shape, as in jrnl's
// `open_journal`. Neither format can be encrypted. `--import` is
// supported, mirroring jrnl's importer.
//
// Encrypted journals are supported: jrnl v3 files are read and written,
// legacy v1/v2 files are read and upgraded to v3 on the next save,
// mirroring jrnl's `jrnl/encryption/` and `Journal._decrypt`/`_encrypt`.
// Passwords are prompted on the terminal (never echoed). Like jrnl, a
// password stored in the OS keyring (service "jrnl", username = the
// journal name) is used when available, and a newly created password
// is offered for keyring storage.

use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Datelike, Local, NaiveDateTime};
use clap::{ArgAction, Parser};

use jrnl_rs::encryption::{self, EncryptSetting, Format};
use jrnl_rs::entry::{strftime_to_chrono, Entry};
use jrnl_rs::formats::{self, DayOneMeta, JournalKind};
use jrnl_rs::export::{
    export_entry, export_journal, is_export_format, make_filename, ExportError, ExportOptions,
};
use jrnl_rs::journal::Journal;
use jrnl_rs::timeparse::parse_date;

// The library crate does not (yet) re-export the config module, so the
// binary includes it directly.
mod argparse_text;
mod config;
use crate::config::{Config, EncryptPersistMode, JournalConfig};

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

    /// `-ls`: jrnl's deprecated spelling of `--list`; it prints a
    /// deprecation panel before the listing (set by argv
    /// preprocessing, which maps the exact token `-ls` here).
    #[arg(long = "list-deprecated", hide = true)]
    list_deprecated: bool,

    #[arg(long, help = "Show diagnostic information")]
    diagnostic: bool,

    #[arg(long, help = "Encrypt selected journal with a password")]
    encrypt: bool,

    #[arg(long, help = "Decrypt selected journal")]
    decrypt: bool,

    #[arg(long = "import", help = "Import entries from another journal")]
    import: bool,

    // String, not PathBuf: clap rejects an empty `--file=` value
    // for PathBuf fields, while jrnl (argparse) accepts it.
    #[arg(long, value_name = "FILENAME", help = "File to read from / write to, depending on the command")]
    file: Option<String>,

    // ----- writing -----
    #[arg(long, value_name = "PATH", help = "Path to a template file. Can be a local path, absolute path, or a path relative to $XDG_DATA_HOME/jrnl/templates/")]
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

    /// `-not -starred`: set by argv preprocessing (jrnl's parse_not_arg).
    #[arg(long = "exclude-starred", hide = true)]
    exclude_starred: bool,

    /// `-not -tagged`: set by argv preprocessing (jrnl's parse_not_arg).
    #[arg(long = "exclude-tagged", hide = true)]
    exclude_tagged: bool,

    /// `-not` with no value and no -starred/-tagged partner: jrnl's
    /// parser rejects this with "argument -not: expected 1 argument".
    #[arg(long = "not-missing", hide = true)]
    not_missing: bool,

    /// `-not-starred` as one token: jrnl's argparse reads it as
    /// `-n <value>` and rejects the value as an invalid int.
    #[arg(long = "argparse-not-value-error", hide = true, value_name = "VALUE")]
    argparse_not_value_error: Option<String>,

    /// jrnl's `-n` is argparse `nargs="?"`: the flag may appear with
    /// no value at all, which jrnl treats exactly like its absence.
    #[arg(short = 'n', value_name = "NUMBER", num_args = 0..=1, help = "Show a maximum of NUMBER entries")]
    limit: Option<Option<usize>>,

    // ----- actions on search results -----
    #[arg(long, help = "Opens the selected entries in your configured editor")]
    edit: bool,

    #[arg(long, help = "Interactively deletes selected entries")]
    delete: bool,

    #[arg(
        long = "change-time",
        value_name = "DATE",
        num_args = 0..=1,
        default_missing_value = "now",
        help = "Change timestamp for selected entries (default: now)"
    )]
    change_time: Option<String>,

    #[arg(
        long,
        visible_alias = "export",
        value_name = "TYPE",
        help = "Display entries in an alternate format (see jrnl's EXPORT_FORMATS)"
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
    config_file: Option<String>,

    /// Entry text, search terms, or a leading `journal:` name.
    #[arg(value_name = "TEXT")]
    text: Vec<String>,
}

/// The usage block jrnl's argparse prints ahead of parser errors
/// (jrnl v4.6, captured from the reference implementation).
const ARGPARSE_USAGE: &str = "\
usage: jrnl [--debug] [--help] [--version] [--list] [--encrypt] [--decrypt]
            [--import] [--template TEMPLATE] [-on DATE] [-today-in-history]
            [-month DATE] [-day DATE] [-year DATE] [-from DATE] [-to DATE]
            [-contains TEXT] [-and] [-starred] [-tagged] [-n [NUMBER]]
            [-not [TAG/FLAG]] [--edit] [--delete] [--change-time [DATE]]
            [--format TYPE] [--tags] [--short]
            [--config-override CONFIG_KV_PAIR CONFIG_KV_PAIR]
            [--config-file CONFIG_FILE_PATH]
            [...]";

/// What jrnl's argparse would do with the raw command line, as
/// determined by [`argparse_scan`].
enum ArgParseVerdict {
    /// No parser-level outcome: continue with this (abbreviation-
    /// expanded) argv.
    Ok(Vec<String>),
    /// A help flag was reached: print jrnl's help and exit 0, like
    /// argparse's help action (it fires even when unknown arguments
    /// precede it, as long as no hard error did).
    Help,
    /// A version flag was given and parsing otherwise succeeded:
    /// jrnl checks it after the parse (its preconfig command) and
    /// prints its version text, exit 0.
    Version,
    /// A parser error: print the usage block and this message after
    /// `jrnl: error: `, and exit 2, like argparse.
    Error(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptKind {
    Flag,
    /// Exactly one value (`--format`, `-on`, ...).
    One,
    /// Exactly two values (`--config-override`).
    Two,
    /// Zero or one value; only `-n` (the value is validated as int).
    OptOne,
    /// Zero or one value; only `-not` (pair forms handled downstream).
    NotOpt,
    /// Zero or one value; only `--change-time`.
    ChangeTime,
}

#[derive(Clone, Copy)]
struct OptSpec {
    /// The option string as registered in jrnl's args.py; used in
    /// error messages.
    display: &'static str,
    /// The token handed on to [`preprocess_args`]/clap.
    out: &'static str,
    kind: OptKind,
    /// The value must be one of jrnl's EXPORT_FORMATS (`--format`,
    /// `--export`).
    format_choice: bool,
    is_help: bool,
}

const fn spec(display: &'static str, out: &'static str, kind: OptKind) -> OptSpec {
    OptSpec {
        display,
        out,
        kind,
        format_choice: false,
        is_help: false,
    }
}

/// jrnl's long options, in args.py registration order (the order
/// matters for "ambiguous option" messages).
const LONG_OPTS: &[OptSpec] = &[
    spec("--debug", "--debug", OptKind::Flag),
    OptSpec {
        display: "--help",
        out: "--help",
        kind: OptKind::Flag,
        format_choice: false,
        is_help: true,
    },
    spec("--version", "--version", OptKind::Flag),
    spec("--diagnostic", "--diagnostic", OptKind::Flag),
    spec("--list", "--list", OptKind::Flag),
    spec("--ls", "--ls", OptKind::Flag),
    spec("--encrypt", "--encrypt", OptKind::Flag),
    spec("--decrypt", "--decrypt", OptKind::Flag),
    spec("--import", "--import", OptKind::Flag),
    spec("--file", "--file", OptKind::One),
    spec("--template", "--template", OptKind::One),
    spec("--edit", "--edit", OptKind::Flag),
    spec("--delete", "--delete", OptKind::Flag),
    spec("--change-time", "--change-time", OptKind::ChangeTime),
    OptSpec {
        display: "--format",
        out: "--format",
        kind: OptKind::One,
        format_choice: true,
        is_help: false,
    },
    OptSpec {
        display: "--export",
        out: "--export",
        kind: OptKind::One,
        format_choice: true,
        is_help: false,
    },
    spec("--tags", "--tags", OptKind::Flag),
    spec("--short", "--short", OptKind::Flag),
    spec("--config-override", "--config-override", OptKind::Two),
    spec("--co", "--config-override", OptKind::Two),
    spec("--config-file", "--config-file", OptKind::One),
    spec("--cf", "--config-file", OptKind::One),
];

/// jrnl's single-dash options, in args.py registration order.
const SHORT_OPTS: &[OptSpec] = &[
    OptSpec {
        display: "-h",
        out: "-h",
        kind: OptKind::Flag,
        format_choice: false,
        is_help: true,
    },
    spec("-v", "-v", OptKind::Flag),
    spec("-ls", "-ls", OptKind::Flag),
    spec("-i", "-i", OptKind::One),
    spec("-o", "-o", OptKind::One),
    spec("-s", "-s", OptKind::Flag),
    spec("-on", "-on", OptKind::One),
    spec("-today-in-history", "-today-in-history", OptKind::Flag),
    spec("-month", "-month", OptKind::One),
    spec("-day", "-day", OptKind::One),
    spec("-year", "-year", OptKind::One),
    spec("-from", "-from", OptKind::One),
    spec("-to", "-to", OptKind::One),
    spec("-until", "-until", OptKind::One),
    spec("-contains", "-contains", OptKind::One),
    spec("-and", "-and", OptKind::Flag),
    spec("-starred", "-starred", OptKind::Flag),
    spec("-tagged", "-tagged", OptKind::Flag),
    spec("-n", "-n", OptKind::OptOne),
    spec("-not", "-not", OptKind::NotOpt),
];

/// Single-dash options in jrnl's args.py registration order — the
/// order CPython's argparse lists ambiguous matches in (its option
/// map is insertion-ordered).
const SHORT_OPTS_REGISTRATION: &[&str] = &[
    "-h",
    "-v",
    "-ls",
    "-i",
    "-on",
    "-today-in-history",
    "-month",
    "-day",
    "-year",
    "-from",
    "-to",
    "-until",
    "-contains",
    "-and",
    "-starred",
    "-tagged",
    "-n",
    "-not",
    "-s",
    "-o",
];

fn short_spec(display: &str) -> Option<OptSpec> {
    SHORT_OPTS.iter().find(|s| s.display == display).copied()
}

/// The option a cluster expansion can continue into: CPython only
/// re-parses the tail of a single-dash token as further options
/// whose string is exactly one dash plus one character.
fn single_char_spec(tok: &str) -> Option<OptSpec> {
    if tok.len() == 2 {
        short_spec(tok)
    } else {
        None
    }
}

enum ClusterOutcome {
    /// Done with this token; `consumed` extra argv tokens were used
    /// as a trailing option value.
    Continue { consumed: usize },
    Help,
    Error(String),
}

/// CPython argparse's handling of a single-dash token whose first
/// two characters are a registered option (`-oFILE`, `-sh`,
/// `-sn 3`, ...): the first option consumes the tail as its
/// explicit argument; a no-argument option instead re-parses the
/// tail as more single-character options (`-sh` = `-s` + `-h`),
/// and a tail that does not start a known option becomes an
/// "unrecognized" remainder (`-starredx` leaves `-tarredx`).
#[allow(clippy::too_many_arguments)]
fn cluster_expand(
    first: OptSpec,
    rest: &str,
    argv: &[String],
    i: usize,
    out: &mut Vec<String>,
    unknowns: &mut Vec<String>,
    version_seen: &mut bool,
) -> ClusterOutcome {
    let mut cur = first;
    let mut rest = rest.to_string();
    let mut consumed = 0usize;
    loop {
        match cur.kind {
            OptKind::Flag => {
                if cur.is_help {
                    return ClusterOutcome::Help;
                }
                if cur.display == "-v" {
                    *version_seen = true;
                }
                out.push(cur.out.to_string());
                if rest.is_empty() {
                    break;
                }
                if rest.starts_with('-') {
                    return ClusterOutcome::Error(format!(
                        "argument {}: ignored explicit argument '{rest}'",
                        cur.display
                    ));
                }
                let next_tok = format!("-{}", rest.chars().next().unwrap());
                match single_char_spec(&next_tok) {
                    Some(spec) => {
                        cur = spec;
                        rest = rest.chars().skip(1).collect();
                    }
                    None => {
                        unknowns.push(format!("-{rest}"));
                        break;
                    }
                }
            }
            OptKind::One => {
                out.push(cur.out.to_string());
                if !rest.is_empty() {
                    out.push(encode_value(&rest));
                } else {
                    match argv.get(i + 1 + consumed).filter(|t| is_value_token(t)) {
                        Some(v) => {
                            out.push(encode_value(v));
                            consumed += 1;
                        }
                        None => {
                            return ClusterOutcome::Error(format!(
                                "argument {}: expected one argument",
                                cur.display
                            ));
                        }
                    }
                }
                break;
            }
            OptKind::OptOne => {
                out.push(cur.out.to_string());
                if !rest.is_empty() {
                    if let Err(e) = check_int_value(&cur, &rest) {
                        return ClusterOutcome::Error(e);
                    }
                    out.push(normalize_limit_value(&rest));
                } else if let Some(v) = argv.get(i + 1 + consumed).filter(|t| is_value_like(t)) {
                    if let Err(e) = check_int_value(&cur, v) {
                        return ClusterOutcome::Error(e);
                    }
                    out.push(normalize_limit_value(v));
                    consumed += 1;
                }
                break;
            }
            _ => {
                out.push(cur.out.to_string());
                break;
            }
        }
    }
    ClusterOutcome::Continue { consumed }
}

enum Resolve {
    Found(OptSpec),
    Ambiguous(Vec<&'static str>),
    Unknown,
}

/// argparse option resolution: an exact match wins; otherwise a
/// unique prefix match (abbreviations like `--conf`, `-cont`);
/// several prefix matches are ambiguous.
fn resolve_opt(typed: &str, table: &[OptSpec]) -> Resolve {
    if let Some(s) = table.iter().find(|s| s.display == typed) {
        return Resolve::Found(*s);
    }
    let matches: Vec<&OptSpec> = table
        .iter()
        .filter(|s| s.display.starts_with(typed))
        .collect();
    match matches.len() {
        0 => Resolve::Unknown,
        1 => Resolve::Found(*matches[0]),
        _ => Resolve::Ambiguous(matches.iter().map(|s| s.display).collect()),
    }
}

/// Whether argparse would take this token as an option's value
/// (anything not option-like; a leading-dash token only when it
/// looks like a negative number, since jrnl registers no
/// negative-number-like options).
fn is_value_like(tok: &str) -> bool {
    tok == "-" || !tok.starts_with('-') || is_negative_number(tok)
}

/// Sentinel prefix that carries negative-number text tokens
/// (`-3.5`, `-.5`) through the clap pass, which would otherwise
/// reject them as unknown flags. jrnl's argparse treats them as
/// positional text (its negative-number matcher); the sentinel is
/// stripped again right after clap parses (see
/// [`decode_negnum_fields`]).
const NEGNUM_SENTINEL: &str = "\u{1}negnum\u{1}";

/// Encodes a token that is about to be pushed as a *separate* argv
/// token (entry text or an option value) if it is a negative float.
fn encode_value(tok: &str) -> String {
    if tok.contains('.') && is_negative_number(tok) {
        format!("{NEGNUM_SENTINEL}{tok}")
    } else {
        tok.to_string()
    }
}

fn decode_value(s: &mut String) {
    if let Some(rest) = s.strip_prefix(NEGNUM_SENTINEL) {
        *s = rest.to_string();
    }
}

/// Strips the negative-number sentinel from every free-text field
/// clap may have received it in.
fn decode_negnum_fields(cli: &mut Cli) {
    for s in cli.text.iter_mut() {
        decode_value(s);
    }
    for opt in [
        &mut cli.on_date,
        &mut cli.month,
        &mut cli.day,
        &mut cli.year,
        &mut cli.start_date,
        &mut cli.end_date,
        &mut cli.template,
        &mut cli.format,
        &mut cli.change_time,
    ] {
        if let Some(s) = opt.as_mut() {
            decode_value(s);
        }
    }
    for s in cli
        .contains
        .iter_mut()
        .chain(cli.excluded.iter_mut())
        .chain(cli.config_override.iter_mut())
    {
        decode_value(s);
    }
    for f in [&mut cli.file, &mut cli.config_file] {
        if let Some(s) = f.as_mut() {
            decode_value(s);
        }
    }
}

/// A token of the form `-\d+`. jrnl rewrites these to `-n \d+`
/// before argparse runs, so they are always option tokens, never
/// option values or plain text.
fn is_pure_digit_negative(tok: &str) -> bool {
    tok.len() > 1
        && tok.starts_with('-')
        && !tok[1..].is_empty()
        && tok[1..].chars().all(|c| c.is_ascii_digit())
}

/// Whether argparse would consume this token as an option's value:
/// value-like, and not a pure-digit negative (see above).
fn is_value_token(tok: &str) -> bool {
    is_value_like(tok) && !is_pure_digit_negative(tok)
}

fn is_negative_number(tok: &str) -> bool {
    let Some(rest) = tok.strip_prefix('-') else {
        return false;
    };
    if rest.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty() {
        return true;
    }
    // argparse's pattern also accepts -3.5 and -.5
    let unsigned = rest.strip_prefix('.').unwrap_or(rest);
    !unsigned.is_empty()
        && unsigned.chars().all(|c| c.is_ascii_digit() || c == '.')
        && unsigned.matches('.').count() <= 1
        && unsigned.chars().any(|c| c.is_ascii_digit())
}

fn check_format_choice(spec: &OptSpec, value: &str) -> Result<(), String> {
    if spec.format_choice && !jrnl_rs::export::EXPORT_FORMATS.contains(&value) {
        return Err(format!(
            "argument {}: invalid choice: '{value}' (choose from 'boxed', 'calendar', \
             'dates', 'fancy', 'heatmap', 'json', 'markdown', 'md', 'pretty', 'short', \
             'tags', 'text', 'txt', 'xml', 'yaml')",
            spec.display
        ));
    }
    Ok(())
}

fn check_int_value(spec: &OptSpec, value: &str) -> Result<(), String> {
    if value.parse::<i64>().is_err() {
        return Err(format!(
            "argument {}: invalid int value: '{value}'",
            spec.display
        ));
    }
    Ok(())
}

/// jrnl applies a negative `-n` value as its absolute value
/// (`jrnl -n -2` shows the last 2 entries, like `-n 2`); normalize
/// it here so the value can flow on as a plain unsigned limit.
fn normalize_limit_value(value: &str) -> String {
    match value.parse::<i64>() {
        Ok(n) if n < 0 => n.unsigned_abs().to_string(),
        _ => value.to_string(),
    }
}

/// Walks the raw argv the way jrnl's argparse does, so the frequent
/// parser outcomes match the original's wording and exit codes
/// (usage errors exit 2) instead of clap's: unknown arguments are
/// collected and reported together at the end, a missing option
/// value / invalid int / invalid `--format` choice / ambiguous
/// abbreviation errors out at the point it occurs, and a help flag
/// reached along the way prints jrnl's help. Unambiguous
/// abbreviations (`--conf`, `-cont`, `--ver`, ...) are expanded to
/// the canonical option for the clap pass.
///
/// Single-dash clusters and attached values are modelled the way
/// CPython's `_get_option_tuples` resolves them (see
/// [`cluster_expand`]): `-sh` is `-s` + `-h`, `-on2020-01-01` is
/// `-o` with the value `n2020-01-01`, and a token that matches both
/// a short split and a longer prefix (`-st`) is ambiguous.
fn argparse_scan(argv: &[String]) -> ArgParseVerdict {
    let mut out: Vec<String> = Vec::with_capacity(argv.len());
    if argv.is_empty() {
        return ArgParseVerdict::Ok(out);
    }
    out.push(argv[0].clone());
    let mut unknowns: Vec<String> = Vec::new();
    let mut version_seen = false;
    let mut bare_not_seen = false;
    // jrnl's `parse_intermixed_args` gives `--` a meaning unlike the
    // usual one (verified against jrnl v4.6): a `--` that appears
    // before any entry-text token is silently dropped and parsing
    // continues as if it were not there (`jrnl -- -n 2` sets the
    // limit); only a `--` after a text token — or a second `--` —
    // starts the protected region in which everything is text.
    let mut text_seen = false;
    let mut ddash_dropped = false;
    let mut protecting = false;
    let mut i = 1;
    while i < argv.len() {
        let tok = argv[i].clone();
        if protecting {
            // jrnl's `-123` rewrite runs before argparse, so it
            // applies here too: the token becomes the literal text
            // "-n 123".
            if is_pure_digit_negative(&tok) {
                out.push(format!("-n {}", &tok[1..]));
            } else {
                out.push(tok);
            }
            i += 1;
            continue;
        }
        if tok == "--" {
            if text_seen || ddash_dropped {
                protecting = true;
                out.push(tok);
            } else {
                ddash_dropped = true;
            }
            i += 1;
            continue;
        }
        // jrnl's own `-123` shortcut for `-n 123` (a negative-number-
        // looking token is jrnl's limit shortcut in option position).
        if tok.len() > 1
            && tok.starts_with('-')
            && tok[1..].chars().all(|c| c.is_ascii_digit())
        {
            out.push(tok);
            i += 1;
            continue;
        }
        // A negative float (`-3.5`) is not an option to argparse; it
        // is entry text (carried through clap under a sentinel).
        if is_value_like(&tok) {
            text_seen = true;
            out.push(encode_value(&tok));
            i += 1;
            continue;
        }
        let is_long = tok.starts_with("--");
        if is_long || (tok.starts_with('-') && tok.len() > 1) {
            let body = if is_long { &tok[2..] } else { &tok[1..] };
            let (name_part, attached) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            let typed = if is_long {
                format!("--{name_part}")
            } else {
                format!("-{name_part}")
            };
            let table = if is_long { LONG_OPTS } else { SHORT_OPTS };
            // CPython's `_get_option_tuples` for a single-dash token
            // with no `=`: an exact match has already won above all
            // (handled by the resolve below); otherwise the token is
            // interpreted both as <short option><tail> and as a
            // prefix of longer options, and more than one
            // interpretation is an ambiguity error.
            if !is_long
                && attached.is_none()
                && tok.len() > 2
                && tok.is_ascii()
                && !SHORT_OPTS.iter().any(|s| s.display == tok)
            {
                let short_prefix = &tok[..2];
                let mut tuples: Vec<(OptSpec, Option<String>)> = Vec::new();
                for disp in SHORT_OPTS_REGISTRATION {
                    let s = short_spec(disp).expect("registration list matches SHORT_OPTS");
                    if *disp == short_prefix {
                        tuples.push((s, Some(tok[2..].to_string())));
                    } else if disp.starts_with(tok.as_str()) {
                        tuples.push((s, None));
                    }
                }
                if tuples.len() > 1 {
                    return ArgParseVerdict::Error(format!(
                        "ambiguous option: {tok} could match {}",
                        tuples
                            .iter()
                            .map(|(s, _)| s.display)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if let Some((s, Some(rest))) = tuples.into_iter().next() {
                    match cluster_expand(
                        s,
                        &rest,
                        argv,
                        i,
                        &mut out,
                        &mut unknowns,
                        &mut version_seen,
                    ) {
                        ClusterOutcome::Continue { consumed } => {
                            i += 1 + consumed;
                            continue;
                        }
                        ClusterOutcome::Help => return ArgParseVerdict::Help,
                        ClusterOutcome::Error(e) => return ArgParseVerdict::Error(e),
                    }
                }
                // Zero tuples, or a single prefix tuple: fall through
                // to the ordinary resolve (unique prefix / unknown).
            }
            match resolve_opt(&typed, table) {
                Resolve::Ambiguous(candidates) => {
                    return ArgParseVerdict::Error(format!(
                        "ambiguous option: {typed} could match {}",
                        candidates.join(", ")
                    ));
                }
                Resolve::Unknown => {
                    // Attached values on the short options that take
                    // one: `-n3`, `-oFILE`, `-iFILE` (argparse splits
                    // the first short option off the token).
                    if !is_long && attached.is_none() {
                        if let Some(rest) = tok.strip_prefix("-n") {
                            if !rest.is_empty() {
                                let value = rest.strip_prefix('=').unwrap_or(rest);
                                if value.parse::<i64>().is_err() {
                                    return ArgParseVerdict::Error(format!(
                                        "argument -n: invalid int value: '{value}'"
                                    ));
                                }
                                if value.starts_with('-') {
                                    out.push("-n".to_string());
                                    out.push(normalize_limit_value(value));
                                } else {
                                    out.push(tok.clone());
                                }
                                i += 1;
                                continue;
                            }
                        }
                        if (tok.starts_with("-o") || tok.starts_with("-i")) && tok.len() > 2 {
                            out.push(tok.clone());
                            i += 1;
                            continue;
                        }
                    }
                    unknowns.push(tok.clone());
                    out.push(tok);
                    i += 1;
                    continue;
                }
                Resolve::Found(found) => {
                    if found.is_help && attached.is_none() {
                        return ArgParseVerdict::Help;
                    }
                    if found.display == "--version" || found.display == "-v" {
                        version_seen = true;
                    }
                    match found.kind {
                        OptKind::Flag => {
                            if let Some(v) = &attached {
                                return ArgParseVerdict::Error(format!(
                                    "argument {}: ignored explicit argument '{v}'",
                                    found.display
                                ));
                            }
                            out.push(found.out.to_string());
                        }
                        OptKind::One => {
                            if let Some(v) = &attached {
                                if let Err(e) = check_format_choice(&found, v) {
                                    return ArgParseVerdict::Error(e);
                                }
                                if v.is_empty() {
                                    // argparse `--file=`: the empty
                                    // string is the value.
                                    out.push(found.out.to_string());
                                    out.push(String::new());
                                } else if is_long {
                                    out.push(format!("{}={}", found.out, v));
                                } else {
                                    out.push(found.out.to_string());
                                    out.push(encode_value(v));
                                }
                            } else {
                                out.push(found.out.to_string());
                                match argv.get(i + 1).filter(|t| is_value_token(t)) {
                                    Some(v) => {
                                        if let Err(e) = check_format_choice(&found, v) {
                                            return ArgParseVerdict::Error(e);
                                        }
                                        out.push(encode_value(v));
                                        i += 1;
                                    }
                                    None => {
                                        return ArgParseVerdict::Error(format!(
                                            "argument {}: expected one argument",
                                            found.display
                                        ));
                                    }
                                }
                            }
                        }
                        OptKind::Two => {
                            // An `=`-attached value never satisfies a
                            // two-argument option in argparse: the
                            // explicit argument counts as one pattern
                            // slot, the action still expects 2, and
                            // parsing fails on the spot — no matter
                            // what follows on the command line.
                            if attached.is_some() {
                                return ArgParseVerdict::Error(format!(
                                    "argument {}: expected 2 arguments",
                                    found.display
                                ));
                            }
                            let mut have = 0;
                            out.push(found.out.to_string());
                            while have < 2 {
                                match argv.get(i + 1).filter(|t| is_value_token(t)) {
                                    Some(v) => {
                                        out.push(encode_value(v));
                                        i += 1;
                                        have += 1;
                                    }
                                    None => {
                                        return ArgParseVerdict::Error(format!(
                                            "argument {}: expected 2 arguments",
                                            found.display
                                        ));
                                    }
                                }
                            }
                        }
                        OptKind::OptOne => {
                            // -n: an attached or following value is
                            // validated as int, like argparse type=int.
                            if let Some(v) = &attached {
                                if let Err(e) = check_int_value(&found, v) {
                                    return ArgParseVerdict::Error(e);
                                }
                                out.push(found.out.to_string());
                                out.push(normalize_limit_value(v));
                            } else {
                                out.push(found.out.to_string());
                                if let Some(v) =
                                    argv.get(i + 1).filter(|t| is_value_like(t))
                                {
                                    if let Err(e) = check_int_value(&found, v) {
                                        return ArgParseVerdict::Error(e);
                                    }
                                    out.push(normalize_limit_value(v));
                                    i += 1;
                                }
                            }
                        }
                        OptKind::NotOpt => {
                            // -not: pass the token (and a following
                            // value / -starred / -tagged partner)
                            // through; preprocess_args applies jrnl's
                            // parse_not_arg rules to them.
                            out.push(found.out.to_string());
                            if let Some(v) = &attached {
                                out.push(encode_value(v));
                            } else if let Some(next) = argv.get(i + 1) {
                                if is_value_token(next)
                                    || matches!(
                                        next.as_str(),
                                        "-starred" | "--starred" | "-tagged" | "--tagged"
                                    )
                                {
                                    out.push(encode_value(next));
                                    i += 1;
                                } else {
                                    bare_not_seen = true;
                                }
                            } else {
                                bare_not_seen = true;
                            }
                        }
                        OptKind::ChangeTime => {
                            if let Some(v) = &attached {
                                out.push(format!("{}={}", found.out, v));
                            } else {
                                out.push(found.out.to_string());
                                if let Some(v) =
                                    argv.get(i + 1).filter(|t| is_value_token(t))
                                {
                                    out.push(encode_value(v));
                                    i += 1;
                                }
                            }
                        }
                    }
                    i += 1;
                    continue;
                }
            }
        }
        // Plain text (entry text / search terms).
        text_seen = true;
        out.push(tok);
        i += 1;
    }
    if !unknowns.is_empty() {
        return ArgParseVerdict::Error(format!(
            "unrecognized arguments: {}",
            unknowns.join(" ")
        ));
    }
    // jrnl's parse_not_arg rejects a bare -not inside parse_args,
    // before the post-parse version check, so it wins over --version
    // (the sentinel in the expanded argv reports it downstream).
    if version_seen && !bare_not_seen {
        return ArgParseVerdict::Version;
    }
    ArgParseVerdict::Ok(out)
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let argv = match argparse_scan(&argv) {
        ArgParseVerdict::Help => {
            print!("{}", argparse_text::ARGPARSE_HELP);
            return;
        }
        ArgParseVerdict::Version => {
            print!("{}", argparse_text::ARGPARSE_VERSION);
            return;
        }
        ArgParseVerdict::Error(msg) => {
            eprintln!("{ARGPARSE_USAGE}");
            eprintln!("jrnl: error: {msg}");
            std::process::exit(2);
        }
        ArgParseVerdict::Ok(expanded) => expanded,
    };
    let mut cli = Cli::parse_from(preprocess_args(argv));
    decode_negnum_fields(&mut cli);
    if cli.not_missing {
        // jrnl's argparse reports this as a usage error (exit code 2).
        eprintln!("{ARGPARSE_USAGE}");
        eprintln!("jrnl: error: argument -not: expected 1 argument");
        std::process::exit(2);
    }
    if let Some(value) = &cli.argparse_not_value_error {
        eprintln!("{ARGPARSE_USAGE}");
        eprintln!("jrnl: error: argument -n: invalid int value: '{value}'");
        std::process::exit(2);
    }
    if let Err(err) = run(cli) {
        // An empty error message means the failure was already reported
        // (jrnl prints its JrnlException messages as rich panels at the
        // point of failure); just exit with jrnl's status code.
        let msg = format!("{err:#}");
        if !msg.trim().is_empty() {
            eprintln!("Error: {msg}");
        }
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
        ("-ls", "--list-deprecated"),
        ("-i", "--file"),
        ("-o", "--file"),
    ];
    let mut out = Vec::with_capacity(argv.len() + 2);
    let mut after_ddash = false;
    let argv: Vec<String> = argv.into_iter().collect();
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if i == 0 || after_ddash {
            out.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            after_ddash = true;
            out.push(arg.clone());
            i += 1;
            continue;
        }
        // jrnl's parse_not_arg handles the *pair* forms
        // `-not -starred` / `-not -tagged`. The joined single token
        // `-not-starred` is NOT one of them: jrnl's argparse reads it
        // as `-n ot-starred` and errors out, which we reproduce with
        // a sentinel (handled in main).
        if arg == "-not-starred" || arg == "--not-starred" {
            out.push("--argparse-not-value-error".to_string());
            out.push("ot-starred".to_string());
            i += 1;
            continue;
        }
        if arg == "-not-tagged" || arg == "--not-tagged" {
            out.push("--argparse-not-value-error".to_string());
            out.push("ot-tagged".to_string());
            i += 1;
            continue;
        }
        if arg == "-not" || arg == "--not" {
            match argv.get(i + 1).map(|s| s.as_str()) {
                Some("-starred") | Some("--starred") => {
                    out.push("--exclude-starred".to_string());
                    i += 2;
                    continue;
                }
                Some("-tagged") | Some("--tagged") => {
                    out.push("--exclude-tagged".to_string());
                    i += 2;
                    continue;
                }
                Some(next) if !next.starts_with('-') => {
                    out.push("--not".to_string());
                    i += 1;
                    continue;
                }
                // No usable value: jrnl errors out (handled in main).
                _ => {
                    out.push("--not-missing".to_string());
                    i += 1;
                    continue;
                }
            }
        }
        if let Some((_, long)) = SINGLE_DASH.iter().find(|(short, _)| *short == arg.as_str()) {
            out.push(long.to_string());
            i += 1;
            continue;
        }
        // `-123` -> `-n 123`
        if arg.len() > 1 && arg.starts_with('-') && arg[1..].chars().all(|c| c.is_ascii_digit()) {
            out.push("-n".to_string());
            out.push(arg[1..].to_string());
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}

fn run(cli: Cli) -> Result<()> {
    // jrnl runs --diagnostic as a pre-config command: it never loads
    // (and therefore never upgrades) the config.
    if cli.diagnostic {
        let config =
            Config::load_no_upgrade(cli.config_file.as_deref().map(Path::new))?;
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

    // jrnl reports a missing --config-file with an ERROR panel
    // (MsgText.AltConfigNotFound), not a bare error.
    if let Some(path) = &cli.config_file {
        if !Path::new(path).exists() {
            print_boxed_msg(
                &format!(
                    "Alternate configuration file not found at the given path:\n    {}",
                    path
                ),
                Some("Error"),
            );
            bail!("");
        }
    }

    let mut config = Config::load(cli.config_file.as_deref().map(Path::new))?;
    // jrnl announces an automatic config upgrade with a panel
    // (MsgText.ConfigUpdated) as the config is loaded.
    if let Some(path) = &config.upgraded_config_path {
        print_boxed_msg(
            &format!(
                "Configuration updated to newest version at {}",
                path.display()
            ),
            None,
        );
    }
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

    if cli.list || cli.list_deprecated {
        if cli.list_deprecated {
            // jrnl's deprecated_cmd: the warning panel is printed
            // first, then the listing runs as usual.
            print_boxed_msg(
                "The command -ls is deprecated and will be removed from jrnl soon.\n\
                 Please use --list or --ls instead.",
                None,
            );
        }
        print_journals(&config, cli.format.as_deref())?;
        return Ok(());
    }

    // First text token may name a journal ("work:" or just "work"),
    // mirroring get_journal_name in jrnl's config.py.
    let (journal_name, _journal_prefix_given, mut text) = split_journal_name(&config, &cli.text);

    // Piped stdin (with no CLI text and no search/action/display flags)
    // is entry text, like jrnl's append mode. An empty pipe falls
    // through to display mode. When an action flag is present, stdin
    // stays free for the action prompts instead.
    use std::io::IsTerminal;
    let stdin_is_tty = std::io::stdin().is_terminal();
    // --encrypt/--decrypt never take entry text from stdin (jrnl treats
    // them as standalone commands; stdin stays free for password entry).
    // --import reads stdin itself when no --file is given.
    if text.is_empty()
        && !has_search_args(&cli)
        && !has_action_args(&cli)
        && !has_display_args(&cli)
        && !cli.encrypt
        && !cli.decrypt
        && !cli.import
    {
        if !stdin_is_tty {
            let mut buf = String::new();
            if std::io::stdin().read_to_string(&mut buf).is_ok() && !buf.trim().is_empty() {
                text = vec![buf.trim().to_string()];
            }
        }
    }
    let mut journal_cfg = config
        .journal(&journal_name)
        .ok_or_else(|| {
            anyhow!(
                "journal '{journal_name}' not found in config. Configured journals: {}",
                config.journal_names().join(", ")
            )
        })?
        .clone();
    // jrnl applies --config-override before scoping the config to the
    // journal, so a global display_format override lands here too.
    if journal_cfg.display_format.is_none() {
        journal_cfg.display_format = config.display_format.clone();
    }
    if cli.debug {
        eprintln!("[debug] journal '{journal_name}': {}", journal_cfg.path.display());
    }
    if cli.encrypt {
        return cmd_encrypt(&cli, &config, &journal_cfg);
    }
    if cli.decrypt {
        return cmd_decrypt(&cli, &config, &journal_cfg);
    }
    if cli.import {
        return cmd_import(&cli, &config, &journal_cfg);
    }

    let path = journal_cfg.path.clone();
    let mut loaded = load_journal(&path, &journal_cfg, &config)?;

    // Mode selection, mirroring controller._is_append_mode: append
    // unless a search, action, or display flag is present; `--edit`
    // with text still appends (the text becomes an editor draft); text
    // made up entirely of tags searches instead of writing.
    let mut append =
        !has_search_args(&cli) && !has_action_args(&cli) && !has_display_args(&cli);
    if cli.edit && !text.is_empty() {
        append = true;
    }
    if append
        && !text.is_empty()
        && text.iter().all(|t| is_tag_token(t, &config.tagsymbols))
    {
        append = false;
    }

    if append {
        if text.is_empty() && !stdin_is_tty {
            // jrnl's append mode loads the template before looking
            // at stdin, so a missing template file errors first.
            let _ = load_template(&cli, &config, &journal_cfg)?;
            // It then reads piped stdin as the entry text; the pipe
            // was empty here (non-empty input was folded into `text`
            // above), which is jrnl's NoTextReceived error — bare
            // `jrnl` never displays entries.
            print_boxed_msg(MSG_NO_TEXT_RECEIVED, None);
            bail!("");
        }
        // With a terminal on stdin, bare `jrnl` composes a new entry:
        // write_entry opens the configured editor (prepopulated with
        // the template), or the stdin prompt when no editor is set,
        // exactly like jrnl's append mode.
        write_entry(&cli, &config, &journal_cfg, &mut loaded, &path, &text, &journal_name)
    } else {
        search_mode(&cli, &config, &journal_cfg, &mut loaded, &path, &text)
    }
}

// ---------- encrypted journals (jrnl/encryption + Journal._decrypt/_encrypt) ----------

/// A journal loaded from disk, with its encryption state.
struct LoadedJournal {
    journal: Journal,
    /// The journal is stored encrypted (or configured encrypted, so the
    /// next save encrypts). Saves use jrnl v3 format.
    encrypted: bool,
    /// Legacy format the file was read in ("v1" / "v2") when an upgrade
    /// to v3 is pending on the next save, like jrnl's
    /// `_upgrade_encryption_from_version`.
    upgrade_from: Option<&'static str>,
    /// The password the journal was decrypted with, or that will be
    /// used to encrypt it. `None` until first needed.
    password: Option<String>,
    /// The storage format detected from the journal path's shape
    /// (jrnl's `open_journal`).
    kind: JournalKind,
    /// Folder journals: load-time (datetime, content fingerprint)
    /// pairs, diffed on save to find the dates jrnl would rewrite.
    folder_snapshot: Vec<(NaiveDateTime, String)>,
    /// DayOne journals: per-UUID fingerprints from load time, used to
    /// tell modified entries from untouched ones on save.
    dayone_snapshot: std::collections::HashMap<String, String>,
    /// DayOne journals: per-UUID extended attributes (Location /
    /// Weather / source file).
    dayone_meta: std::collections::HashMap<String, DayOneMeta>,
}

impl LoadedJournal {
    fn empty(kind: JournalKind, encrypted: bool) -> Self {
        LoadedJournal {
            journal: Journal::new(),
            encrypted,
            upgrade_from: None,
            password: None,
            kind,
            folder_snapshot: Default::default(),
            dayone_snapshot: Default::default(),
            dayone_meta: Default::default(),
        }
    }
}

fn encrypt_setting(journal_cfg: &JournalConfig) -> EncryptSetting {
    if !journal_cfg.encrypt {
        EncryptSetting::Off
    } else if journal_cfg.encrypt_jrnlv1 {
        EncryptSetting::JrnlV1
    } else {
        EncryptSetting::On
    }
}

/// MsgText.ConfigEncryptedForUnencryptableJournalType: jrnl warns when
/// a Folder/DayOne journal is configured with `encrypt: true`, then
/// opens it unencrypted anyway.
fn warn_encrypt_on_unencryptable(journal_cfg: &JournalConfig) {
    print_boxed_msg(
        &format!(
            "The config for journal \"{}\" has 'encrypt' set to true, but this type\n\
             of journal can't be encrypted. Please fix your config file.",
            journal_cfg.name
        ),
        None,
    );
}

/// Reads and (if needed) decrypts a journal, prompting for the
/// password like jrnl's `BasePasswordEncryption.decrypt`. The storage
/// format is detected from the path's shape first, as in jrnl's
/// `open_journal`.
fn load_journal(path: &Path, journal_cfg: &JournalConfig, config: &Config) -> Result<LoadedJournal> {
    let kind = formats::detect_kind(path, journal_cfg.encrypt);
    match kind {
        JournalKind::Folder => {
            if journal_cfg.encrypt {
                warn_encrypt_on_unencryptable(journal_cfg);
            }
            let mut loaded = LoadedJournal::empty(kind, false);
            if path.is_dir() {
                let (journal, snapshot) = formats::load_folder(path)?;
                loaded.journal = journal;
                loaded.folder_snapshot = snapshot;
            }
            return Ok(loaded);
        }
        JournalKind::DayOne => {
            if journal_cfg.encrypt {
                warn_encrypt_on_unencryptable(journal_cfg);
            }
            let mut loaded = LoadedJournal::empty(kind, false);
            let tag_symbol = config.tagsymbols.chars().next().unwrap_or('@');
            let dayone = formats::load_dayone(path, tag_symbol)?;
            loaded.journal = dayone.journal;
            loaded.dayone_snapshot = dayone.snapshot;
            loaded.dayone_meta = dayone.meta;
            return Ok(loaded);
        }
        JournalKind::Single => {}
    }
    if !path.exists() {
        // jrnl's Journal.open creates a missing (plain) journal
        // file, announcing it — and its directory, when that had to
        // be created too (MsgText.JournalCreated / DirectoryCreated).
        if !journal_cfg.encrypt {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.is_dir() {
                    std::fs::create_dir_all(parent).with_context(|| {
                        format!("failed to create directory {}", parent.display())
                    })?;
                    print_boxed_msg(
                        &format!("Directory {} created", parent.display()),
                        None,
                    );
                }
            }
            std::fs::write(path, "")
                .with_context(|| format!("failed to create journal file {}", path.display()))?;
            print_boxed_msg(
                &format!(
                    "Journal '{}' created at {}",
                    journal_cfg.name,
                    path.display()
                ),
                None,
            );
        }
        return Ok(LoadedJournal::empty(kind, journal_cfg.encrypt));
    }
    let data = std::fs::read(path)
        .with_context(|| format!("failed to read journal file {}", path.display()))?;
    let format = encryption::detect(&data, encrypt_setting(journal_cfg));
    if format == Format::Plain {
        let text = String::from_utf8(data)
            .with_context(|| format!("journal file {} is not valid UTF-8", path.display()))?;
        let mut journal = Journal::parse(&text);
        journal.sort();
        let mut loaded = LoadedJournal::empty(kind, false);
        loaded.journal = journal;
        return Ok(loaded);
    }

    let (text, password) = decrypt_with_prompts(format, &data, &journal_cfg.name)?;
    let mut journal = if format == Format::V1 {
        // jrnl 1.x plaintext has unbracketed timestamps; only the
        // legacy parser reads it correctly (Journal.open in jrnl).
        Journal::parse_legacy(&text, &config.timeformat)
    } else {
        let mut journal = Journal::parse(&text);
        journal.sort();
        journal
    };
    journal.sort();
    let upgrade_from = if format == Format::V3 {
        None
    } else {
        format.version()
    };
    if let Some(version) = upgrade_from {
        // MsgText.LegacyEncryptionJournalOpened (messages go to stderr
        // in jrnl).
        eprintln!(
            "The journal \"{}\" uses the legacy {} encryption format. Save a\n\
             change to the journal to upgrade to more secure encryption.",
            journal_cfg.name, version
        );
    }
    let mut loaded = LoadedJournal::empty(kind, true);
    loaded.journal = journal;
    loaded.upgrade_from = upgrade_from;
    loaded.password = Some(password);
    Ok(loaded)
}

/// Saves the journal, encrypting as v3 when the journal is encrypted —
/// jrnl's `Journal.write`. A pending legacy upgrade is applied (and
/// persisted to the config) here, as in jrnl's `_encrypt`. Folder and
/// DayOne journals save through their own writers and are never
/// encrypted.
fn save_loaded(
    loaded: &mut LoadedJournal,
    config: &Config,
    journal_cfg: &JournalConfig,
    path: &Path,
) -> Result<()> {
    match loaded.kind {
        JournalKind::Folder => {
            return formats::save_folder(
                &loaded.journal,
                path,
                &config.timeformat,
                &loaded.folder_snapshot,
            );
        }
        JournalKind::DayOne => {
            let outcome = formats::save_dayone(
                &mut loaded.journal,
                path,
                &config.tagsymbols,
                &loaded.dayone_snapshot,
                &loaded.dayone_meta,
            )?;
            loaded.dayone_snapshot = outcome.snapshot;
            loaded.dayone_meta = outcome.meta;
            return Ok(());
        }
        JournalKind::Single => {}
    }
    // jrnl's Entry.__str__ stamps entries with the config's timeformat,
    // so saving re-stamps the whole file in that format.
    let text = loaded.journal.to_text_with_format(&config.timeformat);
    if !loaded.encrypted && !journal_cfg.encrypt {
        return write_bytes(path, text.as_bytes());
    }

    if let Some(version) = loaded.upgrade_from {
        // MsgText.EncryptionUpgrading
        eprintln!(
            "Upgrading \"{}\" from {} to v3 encryption.",
            journal_cfg.name, version
        );
    }
    let password = match &loaded.password {
        Some(p) => p.clone(),
        None => {
            // jrnl's BasePasswordEncryption.encrypt: a keyring-stored
            // password is used before asking for a new one.
            let p = match keyring_get(&journal_cfg.name) {
                Some(p) => p,
                None => create_password(&journal_cfg.name)?,
            };
            loaded.password = Some(p.clone());
            p
        }
    };
    write_bytes(path, &encryption::encrypt_v3(&text, &password))?;

    if let Some(version) = loaded.upgrade_from.take() {
        // MsgText.EncryptionUpgraded, then jrnl persists
        // `encrypt: true` (flush_pending_config_updates).
        eprintln!(
            "Successfully upgraded \"{}\" from {} to v3 encryption.",
            journal_cfg.name, version
        );
        config::persist_encrypt(
            config.source_path.as_deref(),
            &journal_cfg.name,
            true,
            EncryptPersistMode::InPlace,
        )?;
    }
    loaded.encrypted = true;
    Ok(())
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
    }
    std::fs::write(path, bytes)
        .with_context(|| format!("failed to write journal file {}", path.display()))
}

// ---------- password prompts (jrnl/prompt.py) ----------

/// Prompts for a password without echo, like jrnl's getpass-based
/// prompts: the prompt goes to stderr, input is read from the terminal
/// when one is usable, otherwise from stdin. (Python's getpass falls
/// back to stdin when /dev/tty can't be opened; rpassword alone does
/// not, so the fallback is explicit here.)
fn prompt_hidden(prompt: &str) -> Result<String> {
    use std::io::IsTerminal;
    eprint!("{prompt}");
    let tty_usable = std::io::stdin().is_terminal()
        || std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .is_ok();
    if tty_usable {
        match rpassword::read_password() {
            Ok(pw) => {
                eprintln!();
                return Ok(pw);
            }
            Err(e) => {
                if std::io::stdin().is_terminal() {
                    return Err(e).context("failed to read password");
                }
                // Fall through to the stdin path, like getpass.
            }
        }
    }
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("failed to read password")?;
    Ok(line
        .trim_end_matches(|c| c == '\n' || c == '\r')
        .to_string())
}

// ---------- keyring (jrnl/keyring.py) ----------

/// jrnl's `get_keyring_password` wrapper: the stored password for a
/// journal, or `None`. A missing backend is silent; any other failure
/// prints jrnl's "Failed to retrieve keyring" error message.
fn keyring_get(journal_name: &str) -> Option<String> {
    use jrnl_rs::keyring::KeyringError;
    match jrnl_rs::keyring::get_password(journal_name) {
        Ok(password) => password,
        Err(KeyringError::NoBackend) => None,
        Err(KeyringError::Other(_)) => {
            print_boxed_msg("Failed to retrieve keyring", Some("Error"));
            None
        }
    }
}

/// jrnl's `set_keyring_password` wrapper: store a journal's password,
/// reporting failures the way jrnl does (a backend-less environment
/// gets the "Keyring backend not found" warning panel; other failures
/// the "Failed to retrieve keyring" error panel).
fn keyring_set(journal_name: &str, password: &str) {
    use jrnl_rs::keyring::KeyringError;
    match jrnl_rs::keyring::set_password(journal_name, password) {
        Ok(()) => {}
        Err(KeyringError::NoBackend) => print_boxed_msg(
            "Keyring backend not found.\n\n\
             Please install one of the supported backends by visiting:\n  \
             https://pypi.org/project/keyring/",
            None,
        ),
        Err(KeyringError::Other(_)) => {
            print_boxed_msg("Failed to retrieve keyring", Some("Error"))
        }
    }
}

/// jrnl's `BasePasswordEncryption.decrypt` + `prompt_password`: a
/// keyring-stored password is tried first; prompting starts only when
/// there is none (or it does not decrypt). Prompts retry on failure
/// with "Wrong password, try again", and give up after 3 attempts
/// with "Too many attempts with wrong password".
fn decrypt_with_prompts(
    format: Format,
    data: &[u8],
    journal_name: &str,
) -> Result<(String, String)> {
    if let Some(password) = keyring_get(journal_name) {
        if let Some(text) = encryption::decrypt(format, data, &password) {
            return Ok((text, password));
        }
    }
    let mut attempts = 0;
    let mut password = prompt_hidden("Password: ")?;
    attempts += 1;
    loop {
        if let Some(text) = encryption::decrypt(format, data, &password) {
            return Ok((text, password));
        }
        if attempts >= 3 {
            bail!("Too many attempts with wrong password");
        }
        eprintln!("Wrong password, try again");
        password = prompt_hidden("Password: ")?;
        attempts += 1;
    }
}

/// jrnl's `create_password`: ask twice, reject empty passwords and
/// mismatches, repeat until confirmed, then offer to store the
/// password in the OS keychain (jrnl's `prompt.create_password`,
/// defaulting to yes).
fn create_password(journal_name: &str) -> Result<String> {
    loop {
        let pw = prompt_hidden(&format!("Enter password for journal '{journal_name}': "))?;
        if pw.is_empty() {
            eprintln!("Password can't be empty!");
            continue;
        }
        let confirm = prompt_hidden("Enter password again: ")?;
        if pw == confirm {
            if prompt_yesno("Do you want to store the password in your keychain?", true) {
                keyring_set(journal_name, &pw);
            }
            return Ok(pw);
        }
        eprintln!("Passwords did not match, please try again");
    }
}

// ---------- --encrypt / --decrypt (jrnl/commands.py postconfig_*) ----------

fn cmd_encrypt(cli: &Cli, config: &Config, journal_cfg: &JournalConfig) -> Result<()> {
    let path = journal_cfg.path.clone();
    // MsgText.CannotEncryptJournalType: Folder and DayOne journals
    // can't be encrypted (jrnl's postconfig_encrypt raises on
    // can_be_encrypted == False).
    let kind = formats::detect_kind(&path, journal_cfg.encrypt);
    if kind != JournalKind::Single {
        bail!(
            "The journal {} can't be encrypted because it is a\n\
             {} journal.\n\n\
             To encrypt it, create a new journal referencing a file, export\n\
             this journal to the new journal, then encrypt the new journal.",
            journal_cfg.name,
            kind.class_name()
        );
    }
    let loaded = load_journal(&path, journal_cfg, config)?;

    // If the journal is already encrypted, jrnl decrypts it on open
    // (above) and re-encrypts under a new password. Otherwise the
    // write path is jrnl's `BasePasswordEncryption.encrypt`: a
    // keyring-stored password is used before creating a new one.
    let password = if journal_cfg.encrypt {
        println!(
            "Journal {} is already encrypted. Create a new password.",
            journal_cfg.name
        );
        create_password(&journal_cfg.name)?
    } else if let Some(p) = keyring_get(&journal_cfg.name) {
        p
    } else {
        create_password(&journal_cfg.name)?
    };
    let text = loaded.journal.to_text_with_format(&config.timeformat);
    let out = cli
        .file
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| path.clone());
    write_bytes(&out, &encryption::encrypt_v3(&text, &password))?;
    // MsgText.JournalEncryptedTo
    print_boxed_msg(&format!("Journal encrypted to {}", out.display()), None);

    // Update the config only when encrypting in place.
    if cli.file.is_none() {
        config::persist_encrypt(
            config.source_path.as_deref(),
            &journal_cfg.name,
            true,
            EncryptPersistMode::ForceLocal,
        )?;
    }
    Ok(())
}

fn cmd_decrypt(cli: &Cli, config: &Config, journal_cfg: &JournalConfig) -> Result<()> {
    if !journal_cfg.encrypt {
        // MsgText.JournalNotEncrypted
        bail!("Journal \"{}\" is not encrypted", journal_cfg.name);
    }
    let path = journal_cfg.path.clone();
    // Folder/DayOne journals are never encrypted; with `encrypt: true`
    // in the config, jrnl's postconfig_decrypt just rewrites the
    // journal in place (its own writer ignores the encryption flag)
    // and clears the config value.
    if formats::detect_kind(&path, journal_cfg.encrypt) != JournalKind::Single {
        let mut loaded = load_journal(&path, journal_cfg, config)?;
        save_loaded(&mut loaded, config, journal_cfg, &path)?;
        print_boxed_msg(&format!("Journal decrypted to {}", path.display()), None);
        if cli.file.is_none() {
            config::persist_encrypt(
                config.source_path.as_deref(),
                &journal_cfg.name,
                false,
                EncryptPersistMode::ForceLocal,
            )?;
        }
        return Ok(());
    }
    let loaded = load_journal(&path, journal_cfg, config)?;
    let text = loaded.journal.to_text_with_format(&config.timeformat);
    let out = cli
        .file
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| path.clone());
    write_bytes(&out, text.as_bytes())?;
    // MsgText.JournalDecryptedTo
    print_boxed_msg(&format!("Journal decrypted to {}", out.display()), None);

    // Update the config only when decrypting in place.
    if cli.file.is_none() {
        config::persist_encrypt(
            config.source_path.as_deref(),
            &journal_cfg.name,
            false,
            EncryptPersistMode::ForceLocal,
        )?;
    }
    Ok(())
}

// ---------- --import (jrnl/commands.py postconfig_import) ----------

/// jrnl's `--import`: merge entries from another jrnl file (`--file`,
/// or stdin when omitted) into the selected journal, dropping
/// duplicates, and report how many entries were imported. The only
/// import format is `jrnl` (jrnl's `IMPORT_FORMATS`); anything else is
/// jrnl's ImporterNotFound error.
fn cmd_import(cli: &Cli, config: &Config, journal_cfg: &JournalConfig) -> Result<()> {
    let format = cli.format.as_deref().unwrap_or("jrnl");
    if format != "jrnl" {
        print_boxed_msg(
            &format!(
                "No importer found for file type '{format}'.\n\
                 '{format}' is likely to be an export-only format."
            ),
            Some("Error"),
        );
        bail!("");
    }

    let path = journal_cfg.path.clone();
    let mut loaded = load_journal(&path, journal_cfg, config)?;

    let other_text = match &cli.file {
        Some(file) => std::fs::read_to_string(file)
            .with_context(|| format!("failed to read import file {}", file))?,
        None => {
            let mut buf = String::new();
            std::io::stdin()
                .lock()
                .read_to_string(&mut buf)
                .context("failed to read import input from stdin")?;
            buf
        }
    };

    let imported = Journal::parse(&other_text);
    let count = loaded.journal.import_entries(imported.entries);
    save_loaded(&mut loaded, config, journal_cfg, &path)?;

    // MsgText.ImportSummary
    print_boxed_msg(
        &format!("{count} imported to {} journal", journal_cfg.name),
        None,
    );
    Ok(())
}

// ---------- mode selection (jrnl/controller.py) ----------

/// jrnl's effective `-n` value: jrnl checks the limit for
/// truthiness, so a missing *or zero* limit behaves exactly like no
/// limit at all (it does not even switch jrnl to search mode).
fn limit_n(cli: &Cli) -> Option<usize> {
    cli.limit.flatten().filter(|&n| n > 0)
}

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
        || cli.exclude_starred
        || cli.exclude_tagged
        || limit_n(cli).is_some()
        || cli.strict
}

/// jrnl's `_has_action_args`: --change-time / --delete / --edit.
fn has_action_args(cli: &Cli) -> bool {
    cli.change_time.is_some() || cli.delete || cli.edit
}

/// jrnl's `_has_display_args`: --tags / --short / --format.
fn has_display_args(cli: &Cli) -> bool {
    cli.tags || cli.short || cli.format.is_some()
}

fn is_tag_token(token: &str, tagsymbols: &str) -> bool {
    token
        .chars()
        .next()
        .map(|c| tagsymbols.contains(c))
        .unwrap_or(false)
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
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    text: &[String],
    journal_name: &str,
) -> Result<()> {
    // jrnl's append_mode loads the template (if any) before deciding
    // where the entry text comes from.
    let template_text = load_template(cli, config, journal_cfg)?;

    let raw = if !text.is_empty() {
        let raw = text.join(" ");
        if cli.edit {
            // `jrnl some draft --edit`: the text prepopulates the editor.
            write_in_editor(config, journal_cfg, &raw)?
        } else {
            raw
        }
    } else {
        // No CLI text: compose in the editor (prepopulated with the
        // template), or at the stdin prompt when no editor is set.
        let initial = template_text.clone().unwrap_or_default();
        write_in_editor(config, journal_cfg, &initial)?
    };

    if let Some(template) = &template_text {
        if raw == *template {
            print_boxed_msg(MSG_NO_CHANGES_TO_TEMPLATE, None);
            bail!("");
        }
    }
    if raw.trim().is_empty() {
        print_boxed_msg(MSG_NO_TEXT_RECEIVED, None);
        bail!("");
    }

    // jrnl's Journal.new_entry turns literal "\n" sequences into
    // newlines before parsing the entry.
    let raw = raw.replace("\\n ", "\n").replace("\\n", "\n");
    let (date, body_text) = extract_date_prefix(&raw, config);
    // Entry::from_text performs jrnl's title/body split and starred
    // detection on the raw entry text.
    let entry = Entry::from_text(date, &body_text);
    loaded.journal.add(entry);
    // jrnl's Entry.__str__ stamps entries with the config's timeformat,
    // so saving re-stamps the whole file in that format. Encrypted
    // journals are re-encrypted (jrnl v3) here.
    save_loaded(loaded, config, journal_cfg, path)?;
    if journal_name != crate::config::DEFAULT_JOURNAL_KEY {
        print_boxed_msg(&format!("Entry added to {journal_name} journal"), None);
    }
    Ok(())
}

// ---------- templates (jrnl/editor.py) ----------

/// The template jrnl would use for a new entry: `--template` wins over
/// the journal's `template`, which wins over the global config value.
fn effective_template_path(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
) -> Option<String> {
    cli.template
        .clone()
        .or_else(|| journal_cfg.template.clone())
        .or_else(|| config.template.clone())
}

/// Reads the effective template file, following jrnl's
/// `read_template_file`: `$XDG_DATA_HOME/jrnl/templates/<path>` first,
/// then the path itself (relative or absolute). jrnl's entry templates
/// are plain text, inserted into the editor verbatim — jrnl performs
/// no variable expansion on them (the Jinja-style sample.template in
/// jrnl's tree belongs to the export-template format, not to entry
/// templates).
fn load_template(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
) -> Result<Option<String>> {
    let Some(template_path) = effective_template_path(cli, config, journal_cfg) else {
        return Ok(None);
    };
    let templates_dir = crate::config::data_home().join("jrnl").join("templates");
    // jrnl creates the templates directory on lookup.
    let _ = std::fs::create_dir_all(&templates_dir);
    let in_dir = templates_dir.join(&template_path);
    if in_dir.exists() {
        return Ok(Some(std::fs::read_to_string(&in_dir).with_context(
            || format!("failed to read template {}", in_dir.display()),
        )?));
    }
    // jrnl's fallback is absolute_path(): expanded, then made absolute
    // against the working directory.
    let expanded = crate::config::expand_path(&template_path);
    let actual = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(expanded)
    };
    match std::fs::read_to_string(&actual) {
        Ok(text) => Ok(Some(text)),
        Err(_) => {
            print_boxed_msg(
                &format!(
                    "Unable to find a template file {template_path}.\n\n\
                     The following paths were checked:\n \
                     * {}/{template_path}\n \
                     * {}",
                    templates_dir.display(),
                    actual.display()
                ),
                Some("Error"),
            );
            bail!("");
        }
    }
}

// ---------- editor & stdin composition (jrnl/editor.py) ----------

/// Marker error returned by [`get_text_from_editor`] when the editor
/// produced no text at all. Callers translate it into the message
/// jrnl uses in their context (NoTextReceived when writing, the
/// "journal not deleted" warning when editing search results).
const NO_TEXT_MARKER: &str = "\u{1}no-text-received";

/// jrnl's `_write_in_editor`: use the configured editor when there is
/// one, otherwise fall back to reading the entry from stdin.
fn write_in_editor(config: &Config, journal_cfg: &JournalConfig, initial: &str) -> Result<String> {
    let editor = config.editor_for(journal_cfg);
    if !editor.is_empty() {
        // The temp file suffix follows the *config* template (jrnl's
        // get_text_from_editor looks at config["template"], not at
        // the --template argument).
        let cfg_template = journal_cfg
            .template
            .clone()
            .or_else(|| config.template.clone());
        match get_text_from_editor(&editor, initial, cfg_template.as_deref()) {
            Ok(text) => Ok(text),
            Err(e) if e.to_string() == NO_TEXT_MARKER => {
                print_boxed_msg(MSG_NO_TEXT_RECEIVED, None);
                bail!("");
            }
            Err(e) => Err(e),
        }
    } else {
        get_text_from_stdin()
    }
}

/// jrnl's `get_text_from_editor`: write `initial` to a temp file, run
/// the editor on it, and return the edited contents. An empty result
/// is jrnl's NoTextReceived error; a missing editor binary is its
/// EditorMisconfigured error.
fn get_text_from_editor(
    editor: &str,
    initial: &str,
    config_template: Option<&str>,
) -> Result<String> {
    let suffix = match config_template {
        Some(t) => format!(
            "-{}",
            std::path::Path::new(t)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| t.to_string())
        ),
        None => ".jrnl".to_string(),
    };
    let unique = format!(
        "{}{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmpfile = std::env::temp_dir().join(format!("jrnl{unique}{suffix}"));
    std::fs::write(&tmpfile, initial)
        .with_context(|| format!("failed to create temp file {}", tmpfile.display()))?;

    let result = run_editor(editor, &tmpfile);
    let raw = match result {
        Ok(()) => std::fs::read_to_string(&tmpfile).unwrap_or_default(),
        Err(e) => {
            let _ = std::fs::remove_file(&tmpfile);
            return Err(e);
        }
    };
    let _ = std::fs::remove_file(&tmpfile);

    if raw.is_empty() {
        bail!("{NO_TEXT_MARKER}");
    }
    Ok(raw)
}

fn run_editor(editor: &str, tmpfile: &std::path::Path) -> Result<()> {
    let args = split_args(editor);
    if args.is_empty() {
        bail!("editor command is empty");
    }
    // jrnl uses subprocess.call: the editor's exit status is ignored,
    // but a missing binary raises EditorMisconfigured.
    match std::process::Command::new(&args[0])
        .args(&args[1..])
        .arg(tmpfile)
        .status()
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            print_boxed_msg(
                &format!(
                    "No such file or directory: '{editor}'\n\n\
                     Please check the 'editor' key in your config file for errors:\n\
                    \x20   editor: '{editor}'"
                ),
                Some("Error"),
            );
            bail!("");
        }
        Err(e) => Err(e).with_context(|| format!("failed to run editor '{editor}'")),
    }
}

/// POSIX shell-style splitting, mirroring jrnl's `split_args`
/// (shlex.split on POSIX platforms).
fn split_args(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut has_cur = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if has_cur {
                    out.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
            }
            '\\' => {
                has_cur = true;
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            '\'' => {
                has_cur = true;
                for next in chars.by_ref() {
                    if next == '\'' {
                        break;
                    }
                    cur.push(next);
                }
            }
            '"' => {
                has_cur = true;
                while let Some(next) = chars.next() {
                    match next {
                        '"' => break,
                        '\\' => {
                            if let Some(esc) = chars.next() {
                                cur.push(esc);
                            }
                        }
                        other => cur.push(other),
                    }
                }
            }
            other => {
                has_cur = true;
                cur.push(other);
            }
        }
    }
    if has_cur {
        out.push(cur);
    }
    out
}

/// jrnl's `get_text_from_stdin`: banner, then read stdin to EOF.
fn get_text_from_stdin() -> Result<String> {
    print_boxed_msg(
        "Writing Entry\nTo finish writing, press Ctrl+d on a blank line.",
        None,
    );
    use std::io::Read;
    let mut buf = Vec::new();
    std::io::stdin()
        .read_to_end(&mut buf)
        .context("failed to read entry from stdin")?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

// ---------- jrnl message texts (jrnl/messages/MsgText.py) ----------

const MSG_NO_TEXT_RECEIVED: &str = "No entry to save, because no text was received";
const MSG_NO_CHANGES_TO_TEMPLATE: &str =
    "No entry to save, because the template was not changed";
const MSG_NO_EDITS_NOTHING_CHANGED: &str = "No edits to save, because nothing was changed";
const MSG_NO_EDITS_JOURNAL_NOT_DELETED: &str = "No text received from editor. \
    Were you trying to delete all the entries?\n\n\
    This seems a bit drastic, so the operation was cancelled.\n\n\
    To delete all entries, use the --delete option.";

/// Prints a jrnl message the way jrnl's `print_msg` does on a
/// non-color terminal: a rich Panel (HEAVY box, padding (0, 2),
/// shrink-to-fit) on stderr, with the message text word-wrapped at
/// the console width of 80 columns (74 usable). ERROR-style messages
/// carry an "Error" title on the top border.
fn print_boxed_msg(text: &str, title: Option<&str>) {
    const CONSOLE_WIDTH: usize = 80;
    // rich measures the panel from the *unwrapped* text: the text
    // area is the longest raw line, capped at the console's usable
    // width (80 - 2 borders - 4 padding = 74), and lines are wrapped
    // at that width. (Wrapping first and shrinking to the longest
    // wrapped segment would make long one-line messages — e.g. the
    // config-upgrade notice — come out narrower than jrnl's.)
    let content_width = text
        .split('\n')
        .map(|l| cell_len(&l.chars().collect::<Vec<_>>()) as usize)
        .max()
        .unwrap_or(0)
        .min(CONSOLE_WIDTH - 6);
    let mut lines: Vec<String> = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            lines.push(String::new());
        } else {
            lines.extend(wrap_line(raw_line, content_width));
        }
    }
    let text_width = content_width;
    let inner = text_width + 4;
    let top = match title {
        Some(t) => {
            // rich renders a left-aligned panel title as
            // "┏━ {title} {fill}┓" filling the rest with heavy lines.
            let used = 2 + cell_len(&t.chars().collect::<Vec<_>>()) as usize + 1;
            format!("┏━ {t} {}┓", "━".repeat(inner.saturating_sub(used)))
        }
        None => format!("┏{}┓", "━".repeat(inner)),
    };
    eprintln!("{top}");
    for line in &lines {
        let w = cell_len(&line.chars().collect::<Vec<_>>()) as usize;
        eprintln!("┃  {line}{}  ┃", " ".repeat(text_width - w));
    }
    eprintln!("┗{}┛", "━".repeat(inner));
}

/// jrnl's `yesno` prompt: the question and `[y/N]` (or `[Y/n]`) are
/// printed to stderr as one prompt (rich-wrapped at 80 columns, no
/// trailing newline), and a line is read from stdin. Only an exact
/// "y"/"n" (case-insensitive) counts; anything else — including EOF —
/// takes the default.
fn prompt_yesno(question: &str, default_yes: bool) -> bool {
    use std::io::Write;
    let suffix = if default_yes { "[Y/n]" } else { "[y/N]" };
    let prompt = format!("{question} {suffix} ");
    let wrapped = wrap_text(&prompt, 80);
    eprint!("{wrapped}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(_) => match line.trim().to_lowercase().as_str() {
            "y" => true,
            "n" => false,
            _ => default_yes,
        },
        Err(_) => default_yes,
    }
}

/// jrnl honours a leading `date: ` prefix in the first line
/// (Journal.new_entry). The candidate before the first ": " goes
/// through the same date parser as the search filters (jrnl's
/// `time.parse`), so natural-language dates like 'last monday' work
/// here too; when it does not parse, the text is left alone.
fn extract_date_prefix(raw: &str, config: &Config) -> (NaiveDateTime, String) {
    let now = Local::now().naive_local();
    let first_line_end = raw.find('\n').unwrap_or(raw.len());
    let first_line = &raw[..first_line_end];
    if let Some(colon) = first_line.find(": ") {
        if colon > 0 {
            if let Some(date) = parse_date(
                first_line[..colon].trim(),
                now,
                config.default_hour,
                config.default_minute,
                false,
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

    // jrnl's Journal.filter parses the -on/-from/-to values with
    // time.parse and silently drops a bound that does not parse
    // (`not start_date` skips the comparison), so an unparseable
    // value leaves that side unconstrained rather than erroring.
    if let Some(on) = &cli.on_date {
        // jrnl parses -on as both a start (default time) and an end
        // (inclusive), so a bare date covers that whole day.
        f.start = parse_date(on, now, dh, dm, false);
        f.end = parse_date(on, now, dh, dm, true);
    }
    if let Some(from) = &cli.start_date {
        f.start = parse_filter_date(from, dh, dm, now);
    }
    if let Some(to) = &cli.end_date {
        // jrnl parses -to with inclusive=True: a bare date means
        // 23:59:59 of that day, a date with a time is used as-is.
        f.end = parse_date(to, now, dh, dm, true);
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
    if cli.exclude_starred && entry.starred {
        return false;
    }
    if cli.tagged && entry_tags.is_empty() {
        return false;
    }
    if cli.exclude_tagged && !entry_tags.is_empty() {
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

fn display_entries(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    journal: &Journal,
    text: &[String],
) -> Result<()> {
    let filters = build_filters(cli, config, text)?;
    let mut entries: Vec<&Entry> = journal
        .entries
        .iter()
        .filter(|e| entry_matches(e, &filters, cli, config))
        .collect();
    entries.sort_by_key(|e| e.date);
    if let Some(n) = limit_n(cli) {
        if entries.len() > n {
            entries = entries.split_off(entries.len() - n);
        }
    }
    render_entry_list(cli, config, journal_cfg, &entries)
}

/// Renders a prepared entry list the way jrnl's
/// `_display_search_results` does (tags exporter, short or pretty
/// pprint). An empty list prints nothing at all.
fn render_entry_list(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    entries: &[&Entry],
) -> Result<()> {
    // jrnl: args.export falls back to the (journal-scoped) config's
    // display_format when --format was not given, then to the global
    // config's (controller._display_search_results).
    let format = cli
        .format
        .as_deref()
        .filter(|f| !f.is_empty())
        .or(journal_cfg.display_format.as_deref())
        .or(config.display_format.as_deref())
        .unwrap_or("");
    if !format.is_empty() && !is_export_format(format) {
        bail!("unknown export format: {format}");
    }
    let want_tags = cli.tags || format.eq_ignore_ascii_case("tags");
    let want_short = cli.short || format.eq_ignore_ascii_case("short");
    let want_pretty = format.eq_ignore_ascii_case("pretty");
    if entries.is_empty() {
        return Ok(());
    }

    if want_tags {
        print_tags(entries, config);
        return Ok(());
    }

    if want_short || want_pretty || format.is_empty() {
        // Journal.pprint: entry strings joined by "\n", then print()
        // adds the final newline.
        let out: Vec<String> = entries
            .iter()
            .map(|e| pprint_entry(e, config, want_short))
            .collect();
        println!("{}", out.join("\n"));
        return Ok(());
    }

    // The generic exporter path (jrnl: exporter.export(journal,
    // args.filename), printed with print()).
    let owned: Vec<Entry> = entries.iter().map(|e| (*e).clone()).collect();
    let opts = ExportOptions {
        timeformat: config.timeformat.clone(),
        tagsymbols: config.tagsymbols.clone(),
        linewrap: config.linewrap,
        console_width: console_width(),
        console_color: console_color(),
    };
    let file_path = cli.file.as_ref().map(PathBuf::from);
    match &file_path {
        None => {
            let out = export_or_crash(export_journal(format, &owned, &opts))?;
            println!("{out}");
        }
        Some(path) if path.is_dir() => {
            // Split files: one file per entry, named by date + slug.
            for e in &owned {
                let mut entry = e.clone();
                // jrnl truncates the title and retries when the file
                // name is too long for the filesystem.
                loop {
                    let target = path.join(make_filename(format, &entry));
                    if format.eq_ignore_ascii_case("xml") {
                        // jrnl's exporter opens the target file
                        // before building the entry's XML, so the
                        // file exists (empty) when the build crashes
                        // — which it always does for XML.
                        let _ = std::fs::write(&target, "");
                    }
                    let content = export_or_crash(export_entry(format, &entry, &opts))?;
                    match std::fs::write(&target, &content) {
                        Ok(()) => break,
                        Err(err) => {
                            // jrnl retries with a halved title on
                            // ENAMETOOLONG (36), ENOENT (2) and
                            // EINVAL (22).
                            let too_long = matches!(err.raw_os_error(), Some(36 | 2 | 22));
                            let title_len = entry.title.chars().count();
                            if too_long && title_len > 1 {
                                let half: String =
                                    entry.title.chars().take(title_len / 2).collect();
                                entry.title = half;
                            } else {
                                return Err(err).with_context(|| {
                                    format!("failed to write {}", target.display())
                                });
                            }
                        }
                    }
                }
            }
            eprintln!("Journal exported to {}", path.display());
            println!();
        }
        Some(path) => {
            let out = export_or_crash(export_journal(format, &owned, &opts))?;
            std::fs::write(path, &out)
                .with_context(|| format!("failed to write {}", path.display()))?;
            eprintln!("Journal exported to {}", path.display());
            println!();
        }
    }
    Ok(())
}

/// Maps an exporter failure to the process behaviour jrnl shows.
/// An `XmlCrash` is jrnl dying on an unhandled Python exception:
/// jrnl prints its generic exception panel (the exception name and
/// message, then the bug-report text) on stderr and exits 1 with
/// nothing on stdout. The empty error message tells `main` the
/// failure was already reported.
fn export_or_crash<T>(result: Result<T, ExportError>) -> Result<T> {
    match result {
        Ok(v) => Ok(v),
        Err(ExportError::XmlCrash { exc, message }) => {
            print_boxed_msg(
                &format!(
                    "{exc}\n{message}\n\n\
                     This is probably a bug. Please file an issue at:\n\
                     https://github.com/jrnl-org/jrnl/issues/new/choose"
                ),
                Some("Error"),
            );
            Err(anyhow!(""))
        }
        Err(e) => Err(anyhow!(e)),
    }
}

/// Whether the terminal is "dumb" in rich's sense (`TERM` is
/// `dumb` or `unknown`); rich then pins the console to 80 columns
/// and no colour.
fn is_dumb_term() -> bool {
    std::env::var("TERM")
        .map(|t| {
            let t = t.to_lowercase();
            t == "dumb" || t == "unknown"
        })
        .unwrap_or(false)
}

/// The width of jrnl's rich console, following rich's own rules:
/// the `COLUMNS` environment variable when it is all digits, else
/// 80 on a dumb terminal, else the size of the first terminal among
/// stdin/stdout/stderr, else 80. Only the calendar exporter renders
/// to the console width.
fn console_width() -> usize {
    if let Ok(v) = std::env::var("COLUMNS") {
        if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(n) = v.parse::<usize>() {
                if n > 0 {
                    return n;
                }
            }
        }
    }
    use std::io::IsTerminal;
    if std::io::stdout().is_terminal() && is_dumb_term() {
        return 80;
    }
    // rich probes stdin, stdout, stderr (in that order) for a
    // terminal size.
    for size in [
        terminal_size::terminal_size_of(&std::io::stdin()),
        terminal_size::terminal_size_of(&std::io::stdout()),
        terminal_size::terminal_size_of(&std::io::stderr()),
    ] {
        if let Some((w, _)) = size {
            if w.0 > 0 {
                return w.0 as usize;
            }
        }
    }
    80
}

/// How jrnl's rich console styles output on stdout, following
/// rich's colour detection: no styling when stdout is not a
/// terminal or the terminal is dumb, bold-only when `NO_COLOR`
/// is set (rich strips colours but keeps bold), full colour
/// otherwise.
fn console_color() -> jrnl_rs::calendar::CalColor {
    use jrnl_rs::calendar::CalColor;
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() || is_dumb_term() {
        return CalColor::Plain;
    }
    match std::env::var("NO_COLOR") {
        Ok(v) if !v.is_empty() => CalColor::BoldOnly,
        _ => CalColor::Full,
    }
}

/// jrnl's TagExporter: counts are per-entry (an entry carrying a tag
/// twice still counts once), sorted by (count, tag) descending, each
/// line `"{tag:20} : {count}"` (the tag padded to 20 characters).
fn print_tags(entries: &[&Entry], config: &Config) {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for e in entries {
        for t in e.tags_with_symbols(&config.tagsymbols) {
            *counts.entry(t.to_lowercase()).or_default() += 1;
        }
    }
    if counts.is_empty() {
        println!("[No tags found in journal.]");
        return;
    }
    let mut rows: Vec<(usize, String)> = counts
        .into_iter()
        .map(|(tag, n)| (n, tag))
        .collect();
    rows.sort_by(|a, b| b.cmp(a));
    let lines: Vec<String> = rows
        .iter()
        .map(|(n, tag)| format!("{tag:20} : {n}"))
        .collect();
    println!("{}", lines.join("\n"));
}

/// A faithful port of jrnl's `Entry.pprint` (with the default "none"
/// colors, where colorize/highlight are the identity): the timestamp is
/// formatted with the config timeformat and printed *without* brackets,
/// title and body are word-wrapped at `linewrap` columns the way rich
/// wraps them, and body lines get the indent character prefix.
fn pprint_entry(entry: &Entry, config: &Config, short: bool) -> String {
    let chrono_fmt = strftime_to_chrono(&config.timeformat);
    let date_str = entry.date.format(&chrono_fmt).to_string();

    if short {
        // pprint(short=True) takes the unwrapped branch and returns
        // just "date title" (title rstripped of newlines), no trailing
        // newline of its own.
        return format!("{} {}", date_str, entry.title.trim_end_matches('\n'));
    }

    let indent = if config.indent_character.is_empty() {
        String::new()
    } else {
        format!("{} ", config.indent_character.trim_end())
    };

    let body = &entry.body;
    // jrnl: has_body = len(body) > 20 or body is not all blanks/newlines.
    let has_body = body.chars().count() > 20 || !body.chars().all(|c| c == ' ' || c == '\n');

    let (title_part, body_part);
    if config.linewrap > 0 {
        let columns = config.linewrap;
        title_part = wrap_text(&format!("{} {}", date_str, entry.title), columns);
        let body_trimmed = body.trim_end_matches([' ', '\n']);
        let body_width = columns.saturating_sub(indent.chars().count());
        let wrapped = wrap_text(body_trimmed, body_width);
        body_part = if indent.is_empty() || wrapped.is_empty() {
            wrapped
        } else {
            wrapped
                .split('\n')
                .map(|line| format!("{indent}{line}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
    } else {
        title_part = format!("{} {}", date_str, entry.title.trim_end_matches('\n'));
        body_part = body.trim_end_matches(['\n', ' ']).to_string();
    }

    if has_body {
        format!("{title_part}\n{body_part}\n")
    } else {
        format!("{title_part}\n")
    }
}

// ---------- search mode: actions and display (jrnl/controller.py) ----------

/// Accumulated change counters, mirroring jrnl's journal counters
/// behind `get_change_counts`.
#[derive(Default)]
struct ChangeCounts {
    added: usize,
    deleted: usize,
    modified: usize,
}

/// jrnl's Entry.__eq__: title compared stripped, body compared
/// right-stripped, plus date and starred.
fn entry_eq_jrnl(a: &Entry, b: &Entry) -> bool {
    a.title.trim() == b.title.trim()
        && a.body.trim_end() == b.body.trim_end()
        && a.date == b.date
        && a.starred == b.starred
}

fn search_mode(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    text: &[String],
) -> Result<()> {
    let filters = build_filters(cli, config, text)?;
    let mut indices = filtered_indices(&loaded.journal, &filters, cli, config);
    if let Some(n) = limit_n(cli) {
        if indices.len() > n {
            indices = indices.split_off(indices.len() - n);
        }
    }
    let found = indices.len();

    // jrnl prints the found count (or the appropriate "nothing"
    // message) before any action or display.
    print_found_count(cli, found);

    if !has_action_args(cli) {
        if found == 0 {
            return Ok(());
        }
        return display_entries(cli, config, journal_cfg, &loaded.journal, text);
    }

    let mut counts = ChangeCounts::default();

    // The entry list jrnl would display afterwards: its journal object
    // holds the *filtered* entries, but the delete action restores the
    // unfiltered list before removing the chosen entries, the edit
    // action replaces it with the merged result, and change-time only
    // restores it when something was actually changed.
    let mut display_state: Vec<Entry> =
        indices.iter().map(|&i| loaded.journal.entries[i].clone()).collect();

    if cli.change_time.is_some() {
        let changed = action_change_time(cli, config, journal_cfg, loaded, path, &indices, &mut counts)?;
        if changed {
            display_state = loaded.journal.entries.clone();
        }
        // Later actions see the journal as it now stands.
        indices = filtered_indices(&loaded.journal, &filters, cli, config);
        if let Some(n) = limit_n(cli) {
            if indices.len() > n {
                indices = indices.split_off(indices.len() - n);
            }
        }
    }
    if cli.delete {
        action_delete(config, journal_cfg, loaded, path, &indices, &mut counts)?;
        display_state = loaded.journal.entries.clone();
        indices = filtered_indices(&loaded.journal, &filters, cli, config);
        if let Some(n) = limit_n(cli) {
            if indices.len() > n {
                indices = indices.split_off(indices.len() - n);
            }
        }
    }
    if cli.edit {
        action_edit(cli, config, journal_cfg, loaded, path, &indices, &mut counts)?;
        display_state = loaded.journal.entries.clone();
    }

    // jrnl prints the changed counts only when the search found
    // something; otherwise it falls back to displaying the results.
    if found > 0 {
        print_changed_counts(&counts);
    } else {
        let mut refs: Vec<&Entry> = display_state.iter().collect();
        refs.sort_by_key(|e| e.date);
        render_entry_list(cli, config, journal_cfg, &refs)?;
    }
    Ok(())
}

/// Indices of the entries matching the current filters, in journal
/// order (jrnl keeps search results in journal order).
fn filtered_indices(
    journal: &Journal,
    filters: &Filters,
    cli: &Cli,
    config: &Config,
) -> Vec<usize> {
    journal
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| entry_matches(e, filters, cli, config))
        .map(|(i, _)| i)
        .collect()
}

/// jrnl's `_print_entries_found_count`.
fn print_found_count(cli: &Cli, found: usize) {
    if found == 0 {
        if cli.edit || cli.change_time.is_some() {
            print_boxed_msg(
                "No entries to modify, because the search returned no results",
                None,
            );
        } else if cli.delete {
            print_boxed_msg(
                "No entries to delete, because the search returned no results",
                None,
            );
        } else {
            print_boxed_msg("no entries found", None);
        }
        return;
    }
    if limit_n(cli) == Some(found) {
        return;
    }
    let msg = if found == 1 {
        "1 entry found".to_string()
    } else {
        format!("{found} entries found")
    };
    print_boxed_msg(&msg, None);
}

/// jrnl's `_print_changed_counts`: one panel with a line per nonzero
/// counter, or the "nothing was changed" line when all are zero.
fn print_changed_counts(counts: &ChangeCounts) {
    let mut lines: Vec<String> = Vec::new();
    if counts.added > 0 {
        lines.push(format!(
            "{} {} added",
            counts.added,
            if counts.added == 1 { "entry" } else { "entries" }
        ));
    }
    if counts.deleted > 0 {
        lines.push(format!(
            "{} {} deleted",
            counts.deleted,
            if counts.deleted == 1 { "entry" } else { "entries" }
        ));
    }
    if counts.modified > 0 {
        lines.push(format!(
            "{} {} modified",
            counts.modified,
            if counts.modified == 1 { "entry" } else { "entries" }
        ));
    }
    if lines.is_empty() {
        lines.push(MSG_NO_EDITS_NOTHING_CHANGED.to_string());
    }
    print_boxed_msg(&lines.join("\n"), None);
}

/// jrnl's `prompt_action_entries` for one action verb: ask about each
/// selected entry in turn and return the indices confirmed with "y".
fn prompt_action_indices(
    journal: &Journal,
    indices: &[usize],
    config: &Config,
    verb_question: &dyn Fn(&str) -> String,
) -> Vec<usize> {
    let mut chosen = Vec::new();
    for &i in indices {
        let short = pprint_entry(&journal.entries[i], config, true);
        if prompt_yesno(&verb_question(&short), false) {
            chosen.push(i);
        }
    }
    chosen
}

fn action_change_time(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    indices: &[usize],
    counts: &mut ChangeCounts,
) -> Result<bool> {
    let chosen = prompt_action_indices(&loaded.journal, indices, config, &|short| {
        format!("Change time for '{short}'?")
    });
    if chosen.is_empty() {
        return Ok(false);
    }
    let now = Local::now().naive_local();
    let date_str = cli.change_time.as_deref().unwrap_or("now");
    // jrnl parses the target date with time.parse and no default
    // hour/minute, so a bare date means midnight.
    let date = parse_date(date_str, now, 0, 0, false)
        .ok_or_else(|| anyhow!("could not parse date: {date_str}"))?;
    for &i in &chosen {
        loaded.journal.entries[i].date = date;
    }
    counts.modified += chosen.len();
    save_loaded(loaded, config, journal_cfg, path)?;
    Ok(true)
}

fn action_delete(
    config: &Config,
    journal_cfg: &JournalConfig,
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    indices: &[usize],
    counts: &mut ChangeCounts,
) -> Result<()> {
    let chosen = prompt_action_indices(&loaded.journal, indices, config, &|short| {
        format!("Delete entry '{short}'?")
    });
    if chosen.is_empty() {
        return Ok(());
    }
    let mut chosen_sorted = chosen.clone();
    chosen_sorted.sort_unstable_by(|a, b| b.cmp(a));
    for i in chosen_sorted {
        loaded.journal.entries.remove(i);
    }
    counts.deleted += chosen.len();
    save_loaded(loaded, config, journal_cfg, path)?;
    Ok(())
}

fn action_edit(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    indices: &[usize],
    counts: &mut ChangeCounts,
) -> Result<()> {
    let _ = cli;
    let editor = config.editor_for(journal_cfg);
    if editor.is_empty() {
        // jrnl's message names get_config_path(): the default config
        // location, regardless of any --config-file override.
        let config_path = crate::config::default_config_path();
        print_boxed_msg(
            &format!(
                "There is no editor configured\n\n\
                 To use the --edit option, please specify an editor your config file:\n\
                \x20   {}\n\n\
                 For examples of how to configure an external editor, see:\n\
                \x20   https://jrnl.sh/en/stable/external-editors/",
                config_path.display()
            ),
            Some("Error"),
        );
        bail!("");
    }

    // Entries not selected stay untouched (jrnl's _other_entries).
    let selected: Vec<Entry> = indices.iter().map(|&i| loaded.journal.entries[i].clone()).collect();
    let mut others: Vec<Entry> = loaded
        .journal
        .entries
        .iter()
        .enumerate()
        .filter(|(i, _)| !indices.contains(i))
        .map(|(_, e)| e.clone())
        .collect();

    if loaded.kind == JournalKind::DayOne {
        return action_edit_dayone(
            config,
            journal_cfg,
            loaded,
            path,
            &editor,
            &selected,
            others,
            counts,
        );
    }

    let editable = Journal {
        entries: selected.clone(),
    }
    .to_text_with_format(&config.timeformat);

    let cfg_template = journal_cfg
        .template
        .clone()
        .or_else(|| config.template.clone());
    let edited = match get_text_from_editor(&editor, &editable, cfg_template.as_deref()) {
        Ok(text) => text,
        Err(e) if e.to_string() == NO_TEXT_MARKER => {
            // jrnl converts an empty editor result here into the
            // "journal not deleted" warning instead of NoTextReceived,
            // and leaves the journal untouched.
            print_boxed_msg(MSG_NO_EDITS_JOURNAL_NOT_DELETED, None);
            bail!("");
        }
        Err(e) => return Err(e),
    };

    let parsed = Journal::parse(&edited);
    // Change counting, jrnl's parse_editable_str: entries that don't
    // match a pre-edit entry count as modified; a length difference
    // counts as added or deleted (net, as jrnl does).
    counts.modified += parsed
        .entries
        .iter()
        .filter(|e| !selected.iter().any(|old| entry_eq_jrnl(e, old)))
        .count();
    if parsed.entries.len() > selected.len() {
        counts.added += parsed.entries.len() - selected.len();
    } else {
        counts.deleted += selected.len() - parsed.entries.len();
    }

    let mut merged = parsed.entries;
    merged.append(&mut others);
    loaded.journal.entries = merged;
    loaded.journal.sort();
    save_loaded(loaded, config, journal_cfg, path)?;
    Ok(())
}

/// jrnl's DayOne edit flow (`DayOne.editable_str` /
/// `DayOne.parse_editable_str`): the editable text carries each
/// entry's UUID on a `# <uuid>` line, and edited entries are matched
/// back to stored ones by UUID. Selected entries whose UUID line
/// disappears are deleted; edited text without a UUID line does not
/// create new entries. (jrnl's DayOne `parse_editable_str` never
/// increments its change counters; the counts here follow the generic
/// journal's behaviour instead.)
fn action_edit_dayone(
    config: &Config,
    journal_cfg: &JournalConfig,
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    editor: &str,
    selected: &[Entry],
    others: Vec<Entry>,
    counts: &mut ChangeCounts,
) -> Result<()> {
    let editable = selected
        .iter()
        .map(|e| {
            format!(
                "{}\n# {}\n",
                e.to_string_with_format(&config.timeformat),
                e.uuid.clone().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let cfg_template = journal_cfg
        .template
        .clone()
        .or_else(|| config.template.clone());
    let edited = match get_text_from_editor(editor, &editable, cfg_template.as_deref()) {
        Ok(text) => text,
        Err(e) if e.to_string() == NO_TEXT_MARKER => {
            print_boxed_msg(MSG_NO_EDITS_JOURNAL_NOT_DELETED, None);
            bail!("");
        }
        Err(e) => return Err(e),
    };

    let parsed = Journal::parse(&edited);
    let mut by_uuid: std::collections::HashMap<String, Entry> = Default::default();
    for mut e in parsed.entries {
        if let Some(uuid) = extract_dayone_uuid(&mut e) {
            by_uuid.insert(uuid, e);
        }
    }

    let mut kept: Vec<Entry> = Vec::new();
    for old in selected {
        let Some(uuid) = old.uuid.clone() else {
            kept.push(old.clone());
            continue;
        };
        match by_uuid.remove(&uuid) {
            None => counts.deleted += 1,
            Some(new) => {
                let mut updated = old.clone();
                let text_tags = new.tags_with_symbols(&config.tagsymbols);
                let tags_changed = match &old.tags_override {
                    Some(old_tags) => *old_tags != text_tags,
                    None => !text_tags.is_empty(),
                };
                if !entry_eq_jrnl(&new, old) || tags_changed {
                    counts.modified += 1;
                }
                updated.title = new.title;
                updated.body = new.body;
                updated.date = new.date;
                updated.starred = new.starred;
                // DayOne tags live outside the text; jrnl tries to
                // keep stored tags that no longer appear in the body
                // (its implementation raises TypeError in that case —
                // the union here is the intended behaviour).
                if old.tags_override.is_some() || !text_tags.is_empty() {
                    let mut merged_tags = old.tags_override.clone().unwrap_or_default();
                    for t in text_tags {
                        if !merged_tags.contains(&t) {
                            merged_tags.push(t);
                        }
                    }
                    merged_tags.sort();
                    updated.tags_override = Some(merged_tags);
                }
                kept.push(updated);
            }
        }
    }

    let mut merged = others;
    merged.extend(kept);
    loaded.journal.entries = merged;
    loaded.journal.sort();
    save_loaded(loaded, config, journal_cfg, path)?;
    Ok(())
}

/// Extracts the `# <uuid>` marker line from an edited DayOne entry's
/// body (jrnl's `_get_and_remove_uuid_from_entry`): the first line
/// matching `^ *?# ([a-zA-Z0-9]+) *?$` is removed and the body
/// right-stripped.
fn extract_dayone_uuid(entry: &mut Entry) -> Option<String> {
    let lines: Vec<&str> = entry.body.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()) {
                let uuid = rest.to_string();
                let mut kept = lines.clone();
                kept.remove(i);
                entry.body = kept.join("\n").trim_end().to_string();
                return Some(uuid);
            }
        }
    }
    None
}

// ---------- rich-style word wrapping (jrnl's wrap_with_ansi_colors) ----------
//
// jrnl pretty-prints through rich's Console(width=..., force_terminal=
// True).print, whose wrapping is rich.text.Text.wrap: split on "\n",
// expand tabs, break each line with rich._wrap.divide_line, rstrip_end
// each resulting line, then truncate to the width in cells. Cell widths
// follow rich's cell table (East Asian Wide/Fullwidth = 2, combining
// marks and control characters = 0, everything else = 1).

fn char_cell_width(c: char) -> usize {
    let cp = c as u32;
    if cp < 32 || (0x7f..0xa0).contains(&cp) {
        return 0;
    }
    if is_zero_width(cp) {
        return 0;
    }
    if is_wide(cp) {
        return 2;
    }
    1
}

fn is_zero_width(cp: u32) -> bool {
    matches!(cp,
        0x0300..=0x036f | 0x0483..=0x0489 | 0x0591..=0x05bd | 0x05bf
        | 0x05c1..=0x05c2 | 0x05c4..=0x05c7 | 0x0610..=0x061a
        | 0x064b..=0x065f | 0x0670 | 0x06d6..=0x06dc | 0x06df..=0x06e4
        | 0x06e7..=0x06e8 | 0x06ea..=0x06ed | 0x0e31 | 0x0e34..=0x0e3a
        | 0x0e47..=0x0e4e | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff
        | 0x20d0..=0x20ff | 0xfe00..=0xfe0f | 0xfe20..=0xfe2f)
}

fn is_wide(cp: u32) -> bool {
    matches!(cp,
        0x1100..=0x115f | 0x2329..=0x232a | 0x2e80..=0x303e | 0x3041..=0x33ff
        | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xa000..=0xa4cf
        | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe10..=0xfe19
        | 0xfe30..=0xfe52 | 0xfe54..=0xfe66 | 0xfe68..=0xfe6b
        | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x16fe0..=0x16fe4
        | 0x16ff0..=0x16ff1 | 0x17000..=0x187f7 | 0x18800..=0x18cd5
        | 0x1b000..=0x1b152 | 0x1b164..=0x1b167 | 0x1b170..=0x1b2fb
        | 0x1f004 | 0x1f04c | 0x1f18e | 0x1f191..=0x1f19a
        | 0x1f200..=0x1f202 | 0x1f210..=0x1f23b | 0x1f240..=0x1f248
        | 0x1f250..=0x1f251 | 0x1f260..=0x1f265 | 0x1f300..=0x1f320
        | 0x1f32d..=0x1f335 | 0x1f337..=0x1f37c | 0x1f37e..=0x1f393
        | 0x1f3a0..=0x1f3ca | 0x1f3cf..=0x1f3d3 | 0x1f3e0..=0x1f3f0
        | 0x1f3f4 | 0x1f3f8..=0x1f43e | 0x1f440 | 0x1f442..=0x1f4fc
        | 0x1f4ff..=0x1f53d | 0x1f54b..=0x1f54e | 0x1f550..=0x1f567
        | 0x1f57a | 0x1f595..=0x1f596 | 0x1f5a4 | 0x1f5fb..=0x1f64f
        | 0x1f680..=0x1f6c5 | 0x1f6cc | 0x1f6d0..=0x1f6d2
        | 0x1f6d5..=0x1f6d7 | 0x1f6dc..=0x1f6df | 0x1f6eb..=0x1f6ec
        | 0x1f6f4..=0x1f6fc | 0x1f7e0..=0x1f7eb | 0x1f7f0
        | 0x1f90c..=0x1f93a | 0x1f93c..=0x1f945 | 0x1f947..=0x1f978
        | 0x1f97a | 0x1f981..=0x1f9cb | 0x1f9cd..=0x1f9ff
        | 0x1fa70..=0x1fa74 | 0x1fa78..=0x1fa7c | 0x1fa80..=0x1fa86
        | 0x1fa90..=0x1faac | 0x1fab0..=0x1faba | 0x1fac0..=0x1fac5
        | 0x1fad0..=0x1fad9 | 0x1fae0..=0x1fae7 | 0x1faf0..=0x1faf6
        | 0x20000..=0x2fffd | 0x30000..=0x3fffd)
}

fn cell_len(s: &[char]) -> i64 {
    s.iter().map(|&c| char_cell_width(c) as i64).sum()
}

/// rich's `cells.chop_cells`: split into chunks whose cell width fits
/// `width`, cutting before the character that would overflow.
fn chop_cells(chars: &[char], width: i64) -> Vec<Vec<char>> {
    let mut lines: Vec<Vec<char>> = Vec::new();
    let mut current: Vec<char> = Vec::new();
    let mut line_size: i64 = 0;
    for &c in chars {
        let size = char_cell_width(c) as i64;
        if line_size + size > width {
            lines.push(std::mem::take(&mut current));
            line_size = 0;
        }
        current.push(c);
        line_size += size;
    }
    if line_size > 0 {
        lines.push(current);
    }
    lines
}

/// rich's `_wrap.divide_line` with fold=True: returns the character
/// offsets at which to break `chars` so each line fits `width` cells.
/// Words are `\s*\S+\s*` chunks (whitespace attaches to its word);
/// a word's fit is judged by its length without trailing whitespace,
/// but a placed word advances the offset by its full length.
fn divide_line(chars: &[char], width: i64) -> Vec<usize> {
    // Tokenize into words: (start, end) char ranges.
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0;
    while pos < chars.len() {
        let start = pos;
        let mut i = pos;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break; // only whitespace left: regex match fails, no word
        }
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        words.push((start, i));
        pos = i;
    }

    let mut breaks: Vec<usize> = Vec::new();
    let mut cell_offset: i64 = 0;
    for (start, end) in words {
        let word = &chars[start..end];
        let mut trimmed_len = word.len();
        while trimmed_len > 0 && word[trimmed_len - 1].is_whitespace() {
            trimmed_len -= 1;
        }
        let word_length = cell_len(&word[..trimmed_len]);
        let remaining_space = width - cell_offset;
        if remaining_space >= word_length {
            cell_offset += cell_len(word);
        } else if word_length > width {
            // Fold the word across lines at full width.
            let folded = chop_cells(word, width);
            let mut chunk_start = start;
            let n = folded.len();
            for (idx, line) in folded.iter().enumerate() {
                let last = idx + 1 == n;
                if chunk_start != 0 {
                    breaks.push(chunk_start);
                }
                if last {
                    cell_offset = cell_len(line);
                } else {
                    chunk_start += line.len();
                }
            }
        } else if cell_offset != 0 && start != 0 {
            breaks.push(start);
            cell_offset = cell_len(word);
        }
    }
    breaks
}

/// rich's `Text.rstrip_end`: if the line is longer (in characters)
/// than `width`, crop trailing whitespace, at most the excess.
fn rstrip_end(chars: &mut Vec<char>, width: i64) {
    let text_length = chars.len() as i64;
    if text_length > width {
        let excess = text_length - width;
        let mut ws_count: i64 = 0;
        for &c in chars.iter().rev() {
            if c.is_whitespace() {
                ws_count += 1;
            } else {
                break;
            }
        }
        // _re_whitespace searches for whitespace anywhere? rich uses
        // re.search(r"\s+$") semantics via _re_whitespace on the plain
        // text; only a trailing run counts.
        let crop = ws_count.min(excess);
        if crop > 0 {
            chars.truncate(chars.len() - crop as usize);
        }
    }
}

/// rich's `set_cell_size` crop: cut the line to exactly `width` cells
/// (a wide character straddling the boundary is dropped and the gap
/// padded with one space, matching rich's cell sizing).
fn truncate_cells(chars: &mut Vec<char>, width: i64) {
    if cell_len(chars) <= width {
        return;
    }
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut size: i64 = 0;
    for &c in chars.iter() {
        let w = char_cell_width(c) as i64;
        if size + w > width {
            if size < width {
                out.push(' ');
            }
            break;
        }
        out.push(c);
        size += w;
    }
    *chars = out;
}

fn expand_tabs(chars: &[char]) -> Vec<char> {
    if !chars.contains(&'\t') {
        return chars.to_vec();
    }
    let mut out: Vec<char> = Vec::new();
    let mut offset: i64 = 0;
    for &c in chars {
        if c == '\t' {
            let pad = 8 - (offset % 8);
            for _ in 0..pad {
                out.push(' ');
            }
            offset += pad;
        } else {
            out.push(c);
            offset += char_cell_width(c) as i64;
        }
    }
    out
}

/// Wrap one logical line (no `\n`) to `width` cells, rich-style.
fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let width = width as i64;
    let chars: Vec<char> = line.chars().collect();
    let chars = expand_tabs(&chars);
    let breaks = divide_line(&chars, width);
    let mut segments: Vec<Vec<char>> = Vec::new();
    let mut prev = 0;
    for b in breaks {
        segments.push(chars[prev..b].to_vec());
        prev = b;
    }
    segments.push(chars[prev..].to_vec());
    segments
        .into_iter()
        .map(|mut seg| {
            rstrip_end(&mut seg, width);
            truncate_cells(&mut seg, width);
            seg.into_iter().collect()
        })
        .collect()
}

/// Wrap text (possibly multi-line) to `width` cells, rich-style:
/// each `\n`-separated line is wrapped independently.
fn wrap_text(text: &str, width: usize) -> String {
    if width == 0 {
        return text.to_string();
    }
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        out.extend(wrap_line(line, width));
    }
    out.join("\n")
}

/// jrnl's `list_journals` (jrnl/output.py), used by `--list`:
/// the plain listing names the config file and pads journal names
/// to the longest name (capped at 20); `json` and `yaml` dump the
/// `{config_path, journals}` structure with the journal values as
/// written in the config file. Any other `--format` value falls
/// back to the plain listing, as in jrnl.
fn print_journals(config: &Config, format: Option<&str>) -> Result<()> {
    let config_path = config
        .source_path
        .clone()
        .unwrap_or_else(crate::config::default_config_path);
    match format {
        Some("json") => {
            let items: Vec<String> = config
                .journal_raw_values
                .iter()
                .map(|(name, raw)| {
                    format!(
                        "{}: {}",
                        py_json_string(name),
                        yaml_to_py_json(raw)
                    )
                })
                .collect();
            println!(
                "{{\"config_path\": {}, \"journals\": {{{}}}}}",
                py_json_string(&config_path.to_string_lossy()),
                items.join(", ")
            );
        }
        Some("yaml") => {
            let mut out = format!(
                "config_path: {}\n",
                yaml_plain_scalar(&config_path.to_string_lossy())
            );
            out.push_str("journals:\n");
            for (name, raw) in &config.journal_raw_values {
                write_yaml_block(&mut out, name, raw, 1);
            }
            // jrnl prints the exporter's string with print(): the
            // YAML dump already ends in a newline, so the output
            // ends with a blank line.
            println!("{out}");
        }
        _ => {
            let ml = config
                .journals
                .iter()
                .map(|j| j.name.chars().count())
                .max()
                .unwrap_or(0)
                .min(20);
            let mut out = format!(
                "Journals defined in config ({})\n",
                config_path.display()
            );
            for j in &config.journals {
                out.push_str(&format!(
                    " * {:<ml$} -> {}\n",
                    j.name,
                    j.path.display(),
                    ml = ml
                ));
            }
            println!("{out}");
        }
    }
    Ok(())
}

/// A string as Python's `json.dumps` renders it (the default
/// `ensure_ascii=True`: non-ASCII is escaped, astral characters as
/// surrogate pairs).
fn py_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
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

/// A YAML config value as Python's `json.dumps` would render the
/// equivalent Python object (dict keys in file order).
fn yaml_to_py_json(v: &serde_yaml::Value) -> String {
    use serde_yaml::Value;
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => py_json_string(s),
        Value::Sequence(items) => format!(
            "[{}]",
            items
                .iter()
                .map(yaml_to_py_json)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Mapping(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        py_json_string(&format!("{}", scalar_to_string(k))),
                        yaml_to_py_json(v)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Tagged(t) => yaml_to_py_json(&t.value),
    }
}

fn scalar_to_string(v: &serde_yaml::Value) -> String {
    use serde_yaml::Value;
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => "null".to_string(),
        _ => String::new(),
    }
}

/// A scalar as ruamel.yaml (jrnl's `--list --format yaml`) emits it:
/// plain unless the string would be misread (empty, bool/number/
/// null lookalike, leading indicator, embedded `: ` or ` #`).
fn yaml_plain_scalar(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s != s.trim()
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
        )
        || s.parse::<f64>().is_ok()
        || s.starts_with(|c: char| "!&*?|>%@`\"'#,:[]{}- ".contains(c) && c != '-')
        || s.starts_with("- ")
        || s.contains(": ")
        || s.contains(" #")
        || s.ends_with(':')
        || s.contains(['\n', '\t', '"', '\'']);
    if !needs_quote {
        return s.to_string();
    }
    if !s.contains('"') && !s.contains('\\') {
        format!("\"{s}\"")
    } else {
        py_json_string(s)
    }
}

/// One `key: value` block of the ruamel-style YAML dump, indenting
/// nested mappings/sequences by two spaces per level.
fn write_yaml_block(out: &mut String, key: &str, v: &serde_yaml::Value, indent: usize) {
    use serde_yaml::Value;
    let pad = "  ".repeat(indent);
    match v {
        Value::Mapping(m) => {
            out.push_str(&format!("{pad}{}:\n", yaml_plain_scalar(key)));
            for (k, val) in m.iter() {
                write_yaml_block(out, &scalar_to_string(k), val, indent + 1);
            }
        }
        Value::Sequence(items) => {
            out.push_str(&format!("{pad}{}:\n", yaml_plain_scalar(key)));
            for item in items {
                out.push_str(&format!(
                    "{}- {}\n",
                    "  ".repeat(indent + 1),
                    yaml_plain_scalar(&scalar_to_string(item))
                ));
            }
        }
        Value::Bool(b) => {
            out.push_str(&format!("{pad}{}: {}\n", yaml_plain_scalar(key), b));
        }
        Value::Number(n) => {
            out.push_str(&format!("{pad}{}: {}\n", yaml_plain_scalar(key), n));
        }
        Value::Null => {
            out.push_str(&format!("{pad}{}:\n", yaml_plain_scalar(key)));
        }
        Value::String(s) => {
            out.push_str(&format!(
                "{pad}{}: {}\n",
                yaml_plain_scalar(key),
                yaml_plain_scalar(s)
            ));
        }
        Value::Tagged(t) => write_yaml_block(out, key, &t.value, indent),
    }
}



// ---------- config overrides ----------

/// Interprets an override value the way jrnl does: the pair is
/// loaded as YAML (`key: value`), so `false` is a bool, `23` an int,
/// `''` an empty string, and anything else a string.
enum OverrideValue {
    Str(String),
    Bool(bool),
    Int(i64),
}

fn parse_override_value(raw: &str) -> OverrideValue {
    if let Ok(v) = serde_yaml::from_str::<serde_yaml::Value>(raw) {
        match v {
            serde_yaml::Value::Bool(b) => return OverrideValue::Bool(b),
            serde_yaml::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    return OverrideValue::Int(i);
                }
            }
            serde_yaml::Value::String(s) => return OverrideValue::Str(s),
            serde_yaml::Value::Null => return OverrideValue::Str(String::new()),
            _ => {}
        }
    }
    OverrideValue::Str(raw.to_string())
}

fn apply_config_overrides(config: &mut Config, pairs: &[String]) {
    // clap collects KEY VALUE pairs flattened; jrnl supports dotted keys.
    for pair in pairs.chunks(2) {
        if pair.len() < 2 {
            break;
        }
        let (key, value) = (&pair[0], &pair[1]);
        let parsed = parse_override_value(value);
        let as_str = match &parsed {
            OverrideValue::Str(s) => s.clone(),
            OverrideValue::Bool(b) => b.to_string(),
            OverrideValue::Int(i) => i.to_string(),
        };
        let as_bool = match &parsed {
            OverrideValue::Bool(b) => Some(*b),
            _ => as_str.parse().ok(),
        };
        let as_usize = match &parsed {
            OverrideValue::Int(i) => Some(*i as usize),
            _ => as_str.parse().ok(),
        };
        match key.as_str() {
            "editor" => config.editor = as_str,
            "timeformat" => config.timeformat = as_str,
            "tagsymbols" => config.tagsymbols = as_str,
            "indent_character" => config.indent_character = as_str,
            "template" => {
                config.template = if as_str.is_empty() || as_str == "false" {
                    None
                } else {
                    Some(as_str)
                };
            }
            "display_format" => config.display_format = Some(as_str),
            "linewrap" => {
                // jrnl also accepts `false` (no wrapping) here.
                if matches!(&parsed, OverrideValue::Bool(false)) {
                    config.linewrap = 0;
                } else if let Some(n) = as_usize {
                    config.linewrap = n;
                }
            }
            "default_hour" => {
                if let Some(n) = as_usize {
                    config.default_hour = n as u32;
                }
            }
            "default_minute" => {
                if let Some(n) = as_usize {
                    config.default_minute = n as u32;
                }
            }
            "highlight" => {
                if let Some(b) = as_bool {
                    config.highlight = b;
                }
            }
            "encrypt" => {
                if value == "jrnlv1" {
                    config.encrypt = true;
                    config.encrypt_jrnlv1 = true;
                } else if let Some(b) = as_bool {
                    config.encrypt = b;
                    config.encrypt_jrnlv1 = false;
                }
            }
            "colors.body" => config.colors.body = as_str,
            "colors.date" => config.colors.date = as_str,
            "colors.tags" => config.colors.tags = as_str,
            "colors.title" => config.colors.title = as_str,
            _ => {
                // Dotted journal overrides. `journals.<name>` with no
                // further field sets that journal's path (creating the
                // journal if needed), as a string journal definition
                // does in the config file; `journals.<name>.<field>`
                // overrides one scoped key for that journal.
                if let Some(rest) = key.strip_prefix("journals.") {
                    let (name, field) = match rest.split_once('.') {
                        Some((n, f)) => (n, Some(f)),
                        None => (rest, None),
                    };
                    let idx = match config.journals.iter().position(|j| j.name == name) {
                        Some(i) => i,
                        None => {
                            config.journals.push(JournalConfig {
                                name: name.to_string(),
                                path: crate::config::expand_path(&as_str),
                                encrypt: false,
                                encrypt_jrnlv1: false,
                                editor: None,
                                template: None,
                                display_format: None,
                            });
                            config.journals.len() - 1
                        }
                    };
                    let j = &mut config.journals[idx];
                    match field {
                        None | Some("journal") => {
                            j.path = crate::config::expand_path(&as_str);
                        }
                        Some("encrypt") => {
                            if value == "jrnlv1" {
                                j.encrypt = true;
                                j.encrypt_jrnlv1 = true;
                            } else if let Some(b) = as_bool {
                                j.encrypt = b;
                                j.encrypt_jrnlv1 = false;
                            }
                        }
                        Some("editor") => j.editor = Some(as_str),
                        Some("template") => {
                            j.template = if as_str.is_empty() || as_str == "false" {
                                None
                            } else {
                                Some(as_str)
                            };
                        }
                        Some("display_format") => j.display_format = Some(as_str),
                        _ => {}
                    }
                }
            }
        }
    }
}

// ---------- date parsing ----------

/// Filter dates go through jrnl's `time.parse` semantics, as
/// reimplemented in `jrnl_rs::timeparse` (the non-inclusive form;
/// `-to` and `-on`'s end use the inclusive form directly).
fn parse_filter_date(
    s: &str,
    default_hour: u32,
    default_minute: u32,
    now: NaiveDateTime,
) -> Option<NaiveDateTime> {
    parse_date(s, now, default_hour, default_minute, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders an [`argparse_scan`] verdict for assertions.
    fn scan(args: &[&str]) -> String {
        let argv: Vec<String> = std::iter::once("jrnl")
            .chain(args.iter().copied())
            .map(|s| s.to_string())
            .collect();
        match argparse_scan(&argv) {
            ArgParseVerdict::Ok(out) => format!("ok:{}", out.join(" ")),
            ArgParseVerdict::Help => "help".to_string(),
            ArgParseVerdict::Version => "version".to_string(),
            ArgParseVerdict::Error(m) => format!("error:{m}"),
        }
    }

    #[test]
    fn scan_cluster_and_attached_short_options() {
        // CPython `_get_option_tuples`: a token matching both a
        // short split and a longer prefix is ambiguous, listed in
        // registration order.
        assert_eq!(
            scan(&["-st"]),
            "error:ambiguous option: -st could match -starred, -s"
        );
        assert_eq!(
            scan(&["-star"]),
            "error:ambiguous option: -star could match -starred, -s"
        );
        // Clusters of one-character flags.
        assert_eq!(scan(&["-sh"]), "help");
        assert_eq!(scan(&["-hs"]), "help");
        assert_eq!(scan(&["-hfoo"]), "help");
        assert_eq!(scan(&["-vs"]), "version");
        assert_eq!(scan(&["-sv"]), "version");
        assert_eq!(scan(&["-sn", "3"]), "ok:jrnl -s -n 3");
        // Attached values go to the first option: `-o`, also when
        // the token spells a longer option name.
        assert_eq!(scan(&["-oFILE"]), "ok:jrnl -o FILE");
        assert_eq!(scan(&["-iFILE"]), "ok:jrnl -i FILE");
        assert_eq!(scan(&["-on2020-01-01"]), "ok:jrnl -o n2020-01-01");
        // A flag cluster tail that is not an option is reported as
        // the remainder, like argparse's extras.
        assert_eq!(
            scan(&["-starredx"]),
            "error:unrecognized arguments: -tarredx"
        );
        assert_eq!(scan(&["-vfoo"]), "error:unrecognized arguments: -foo");
        assert_eq!(
            scan(&["-s-foo"]),
            "error:argument -s: ignored explicit argument '-foo'"
        );
        // `-n` consuming the tail as its value.
        assert_eq!(
            scan(&["-ns3"]),
            "error:argument -n: invalid int value: 's3'"
        );
        assert_eq!(
            scan(&["-not@tag"]),
            "error:argument -n: invalid int value: 'ot@tag'"
        );
    }

    #[test]
    fn scan_attached_values_and_two_arg_options() {
        // `--config-override=x` never parses in argparse.
        assert_eq!(
            scan(&["--config-override=k"]),
            "error:argument --config-override: expected 2 arguments"
        );
        assert_eq!(
            scan(&["--config-override=k", "v", "w"]),
            "error:argument --config-override: expected 2 arguments"
        );
        // An empty `=` value is a real (empty) value.
        assert_eq!(scan(&["--file="]), "ok:jrnl --file ");
        // `-3` is jrnl's `-n 3` rewrite, never an option value.
        assert_eq!(
            scan(&["-on", "-3"]),
            "error:argument -on: expected one argument"
        );
        assert_eq!(scan(&["--change-time", "-3"]), "ok:jrnl --change-time -3");
        // Negative floats are entry text, carried under the sentinel.
        assert_eq!(
            scan(&["-3.5"]),
            format!("ok:jrnl {NEGNUM_SENTINEL}-3.5")
        );
    }

    #[test]
    fn scan_double_dash_intermixed_semantics() {
        // A `--` before any text token is dropped by jrnl's
        // parse_intermixed_args; options after it still parse.
        assert_eq!(scan(&["--", "-n"]), "ok:jrnl -n");
        assert_eq!(scan(&["--", "-n", "2"]), "ok:jrnl -n 2");
        assert_eq!(scan(&["--", "-starred"]), "ok:jrnl -starred");
        // After a text token, `--` protects the rest.
        assert_eq!(scan(&["hello", "--", "-n"]), "ok:jrnl hello -- -n");
        // A second `--` protects even without preceding text.
        assert_eq!(scan(&["--", "--", "-n"]), "ok:jrnl -- -n");
        // jrnl's `-123` rewrite applies in the protected region too.
        assert_eq!(scan(&["hello", "--", "-3"]), "ok:jrnl hello -- -n 3");
    }

    #[test]
    fn list_formats_render_like_python() {
        assert_eq!(py_json_string("aé"), "\"a\\u00e9\"");
        assert_eq!(py_json_string("plain"), "\"plain\"");
        let v: serde_yaml::Value =
            serde_yaml::from_str("default: /tmp/j.txt").unwrap();
        assert_eq!(
            yaml_to_py_json(&v),
            "{\"default\": \"/tmp/j.txt\"}"
        );
        assert_eq!(yaml_plain_scalar("/tmp/j.txt"), "/tmp/j.txt");
        assert_eq!(yaml_plain_scalar("true"), "\"true\"");
    }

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
    fn preprocess_not_starred_forms() {
        // jrnl's parse_not_arg: the pair form `-not -starred` becomes
        // an exclude-starred condition.
        let argv: Vec<String> = ["jrnl", "-not", "-starred"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(preprocess_args(argv), vec!["jrnl", "--exclude-starred"]);
        let argv: Vec<String> = ["jrnl", "-not", "-tagged"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(preprocess_args(argv), vec!["jrnl", "--exclude-tagged"]);
        // The joined single token `-not-tagged` is read by jrnl's
        // argparse as `-n ot-tagged` and rejected (sentinel + value).
        let argv: Vec<String> = ["jrnl", "-not-tagged"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            preprocess_args(argv),
            vec!["jrnl", "--argparse-not-value-error", "ot-tagged"]
        );
        // A plain `-not @tag` keeps its value.
        let argv: Vec<String> = ["jrnl", "-not", "@tag"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(preprocess_args(argv), vec!["jrnl", "--not", "@tag"]);
        // A bare `-not` is marked as a parser error.
        let argv: Vec<String> = ["jrnl", "-not"].iter().map(|s| s.to_string()).collect();
        assert_eq!(preprocess_args(argv), vec!["jrnl", "--not-missing"]);
    }

    #[test]
    fn split_args_like_shlex() {
        assert_eq!(split_args("vim"), vec!["vim"]);
        assert_eq!(split_args("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            split_args("emacsclient -c -a ''"),
            vec!["emacsclient", "-c", "-a", ""]
        );
        assert_eq!(split_args("my\\ editor -x"), vec!["my editor", "-x"]);
    }

    #[test]
    fn override_values_parse_as_yaml() {
        assert!(matches!(
            parse_override_value("false"),
            OverrideValue::Bool(false)
        ));
        assert!(matches!(parse_override_value("23"), OverrideValue::Int(23)));
        match parse_override_value("''") {
            OverrideValue::Str(s) => assert_eq!(s, ""),
            _ => panic!("expected empty string"),
        }
        match parse_override_value("nano") {
            OverrideValue::Str(s) => assert_eq!(s, "nano"),
            _ => panic!("expected string"),
        }
    }

    #[test]
    fn boxed_msg_renders_heavy_panel() {
        // Rendering is exercised via print in real runs; here we only
        // check the wrap width logic used for prompts: the second
        // entry's delete prompt from jrnl's test journal wraps at 80.
        let prompt = "Delete entry '2020-08-31 14:32 A second entry in what I hope to be a long series.'? [y/N] ";
        let wrapped = wrap_text(prompt, 80);
        assert_eq!(
            wrapped,
            "Delete entry '2020-08-31 14:32 A second entry in what I hope to be a long \nseries.'? [y/N] "
        );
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

    #[test]
    fn wrap_matches_rich_on_japanese_body() {
        // The one wrapping body in the 1000-entry benchmark journal
        // (entry 744), as produced by rich at width 79 - len("| ") = 77:
        // the first line keeps its trailing space, the last word moves
        // to the next line (59 + 19 cells > 77).
        let body = "今日は作業を進めた テストを書いた 今日は作業を進めた @rust 追加のメモ744行目。";
        assert_eq!(
            wrap_text(body, 77),
            "今日は作業を進めた テストを書いた 今日は作業を進めた @rust \n追加のメモ744行目。"
        );
    }

    #[test]
    fn wrap_short_text_is_unchanged() {
        assert_eq!(wrap_text("短い 本文です", 77), "短い 本文です");
        assert_eq!(wrap_text("", 77), "");
    }

    #[test]
    fn pprint_has_no_brackets_and_uses_config_timeformat() {
        let config = Config::default();
        let date = chrono::NaiveDate::from_ymd_opt(2023, 1, 1)
            .unwrap()
            .and_hms_opt(19, 7, 0)
            .unwrap();
        let e = Entry::new(
            date,
            "今日は作業を進めた 読書した。",
            "テストを書いた @rust メモ。",
        );
        assert_eq!(
            pprint_entry(&e, &config, false),
            "2023-01-01 07:07:00 PM 今日は作業を進めた 読書した。\n| テストを書いた @rust メモ。\n"
        );
        assert_eq!(
            pprint_entry(&e, &config, true),
            "2023-01-01 07:07:00 PM 今日は作業を進めた 読書した。"
        );
    }
}
