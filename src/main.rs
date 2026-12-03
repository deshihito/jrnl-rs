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
// error): natural-language dates ('last monday'), exports other than
// tags/short/pretty display, --edit, --delete, --change-time, --import,
// templates, and opening $EDITOR when no entry text is given.
//
// Encrypted journals are supported: jrnl v3 files are read and written,
// legacy v1/v2 files are read and upgraded to v3 on the next save,
// mirroring jrnl's `jrnl/encryption/` and `Journal._decrypt`/`_encrypt`.
// Passwords are prompted on the terminal (never echoed); jrnl's keyring
// integration is not implemented, so the password is asked every time.

use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime};
use clap::{ArgAction, Parser};

use jrnl_rs::encryption::{self, EncryptSetting, Format};
use jrnl_rs::entry::{strftime_to_chrono, Entry};
use jrnl_rs::journal::Journal;

// The library crate does not (yet) re-export the config module, so the
// binary includes it directly.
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

    #[arg(long, help = "Show diagnostic information")]
    diagnostic: bool,

    #[arg(long, help = "Encrypt selected journal with a password")]
    encrypt: bool,

    #[arg(long, help = "Decrypt selected journal")]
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
    // --encrypt/--decrypt never take entry text from stdin (jrnl treats
    // them as standalone commands; stdin stays free for password entry).
    if text.is_empty() && !has_search_args(&cli) && !cli.encrypt && !cli.decrypt {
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

    if cli.encrypt {
        return cmd_encrypt(&cli, &config, journal_cfg);
    }
    if cli.decrypt {
        return cmd_decrypt(&cli, &config, journal_cfg);
    }

    let path = journal_cfg.path.clone();
    let mut loaded = load_journal(&path, journal_cfg, &config)?;

    if wants_write(&cli, &text, &config) {
        write_entry(&cli, &config, journal_cfg, &mut loaded, &path, &text)
    } else if text.is_empty() && journal_prefix_given && !has_search_args(&cli) {
        // `jrnl work:` with nothing else opens the editor in jrnl.
        bail!(
            "no entry text given; opening an editor is not yet implemented in jrnl-rs v1 \
             (pass the entry text on the command line)"
        );
    } else {
        display_entries(&cli, &config, &loaded.journal, &text)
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

/// Reads and (if needed) decrypts a journal file, prompting for the
/// password like jrnl's `BasePasswordEncryption.decrypt`.
fn load_journal(path: &Path, journal_cfg: &JournalConfig, config: &Config) -> Result<LoadedJournal> {
    if !path.exists() {
        return Ok(LoadedJournal {
            journal: Journal::new(),
            encrypted: journal_cfg.encrypt,
            upgrade_from: None,
            password: None,
        });
    }
    let data = std::fs::read(path)
        .with_context(|| format!("failed to read journal file {}", path.display()))?;
    let format = encryption::detect(&data, encrypt_setting(journal_cfg));
    if format == Format::Plain {
        let text = String::from_utf8(data)
            .with_context(|| format!("journal file {} is not valid UTF-8", path.display()))?;
        let mut journal = Journal::parse(&text);
        journal.sort();
        return Ok(LoadedJournal {
            journal,
            encrypted: false,
            upgrade_from: None,
            password: None,
        });
    }

    let (text, password) = decrypt_with_prompts(format, &data)?;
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
    Ok(LoadedJournal {
        journal,
        encrypted: true,
        upgrade_from,
        password: Some(password),
    })
}

/// Saves the journal, encrypting as v3 when the journal is encrypted —
/// jrnl's `Journal.write`. A pending legacy upgrade is applied (and
/// persisted to the config) here, as in jrnl's `_encrypt`.
fn save_loaded(
    loaded: &mut LoadedJournal,
    config: &Config,
    journal_cfg: &JournalConfig,
    path: &Path,
) -> Result<()> {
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
            let p = create_password(&journal_cfg.name)?;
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

/// jrnl's `BasePasswordEncryption.decrypt` + `prompt_password`: prompt,
/// retry on failure with "Wrong password, try again", and give up
/// after 3 attempts with "Too many attempts with wrong password".
fn decrypt_with_prompts(format: Format, data: &[u8]) -> Result<(String, String)> {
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
/// mismatches, repeat until confirmed. (jrnl additionally offers to
/// store the password in the OS keychain; jrnl-rs does not implement
/// keyring storage, so nothing is stored.)
fn create_password(journal_name: &str) -> Result<String> {
    loop {
        let pw = prompt_hidden(&format!("Enter password for journal '{journal_name}': "))?;
        if pw.is_empty() {
            eprintln!("Password can't be empty!");
            continue;
        }
        let confirm = prompt_hidden("Enter password again: ")?;
        if pw == confirm {
            return Ok(pw);
        }
        eprintln!("Passwords did not match, please try again");
    }
}

// ---------- --encrypt / --decrypt (jrnl/commands.py postconfig_*) ----------

fn cmd_encrypt(cli: &Cli, config: &Config, journal_cfg: &JournalConfig) -> Result<()> {
    let path = journal_cfg.path.clone();
    let loaded = load_journal(&path, journal_cfg, config)?;

    // If the journal is already encrypted, jrnl decrypts it on open
    // (above) and re-encrypts under a new password.
    if journal_cfg.encrypt {
        println!(
            "Journal {} is already encrypted. Create a new password.",
            journal_cfg.name
        );
    }
    let password = create_password(&journal_cfg.name)?;
    let text = loaded.journal.to_text_with_format(&config.timeformat);
    let out = cli.file.clone().unwrap_or_else(|| path.clone());
    write_bytes(&out, &encryption::encrypt_v3(&text, &password))?;
    // MsgText.JournalEncryptedTo
    eprintln!("Journal encrypted to {}", out.display());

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
    let loaded = load_journal(&path, journal_cfg, config)?;
    let text = loaded.journal.to_text_with_format(&config.timeformat);
    let out = cli.file.clone().unwrap_or_else(|| path.clone());
    write_bytes(&out, text.as_bytes())?;
    // MsgText.JournalDecryptedTo
    eprintln!("Journal decrypted to {}", out.display());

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

// ---------- writing ----------

fn write_entry(
    cli: &Cli,
    config: &Config,
    journal_cfg: &JournalConfig,
    loaded: &mut LoadedJournal,
    path: &PathBuf,
    text: &[String],
) -> Result<()> {
    let _ = cli;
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
    loaded.journal.add(entry);
    save_loaded(loaded, config, journal_cfg, path)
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

    // jrnl's controller prints nothing at all when no entries match.
    if entries.is_empty() {
        return Ok(());
    }

    if want_tags {
        print_tags(&entries, config);
        return Ok(());
    }

    // Journal.pprint: entry strings joined by "\n", then print() adds
    // the final newline.
    let out: Vec<String> = entries
        .iter()
        .map(|e| pprint_entry(e, config, want_short))
        .collect();
    println!("{}", out.join("\n"));
    Ok(())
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
                if value == "jrnlv1" {
                    config.encrypt = true;
                    config.encrypt_jrnlv1 = true;
                } else if let Ok(b) = value.parse() {
                    config.encrypt = b;
                    config.encrypt_jrnlv1 = false;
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
                                    if value == "jrnlv1" {
                                        j.encrypt = true;
                                        j.encrypt_jrnlv1 = true;
                                    } else if let Ok(b) = value.parse() {
                                        j.encrypt = b;
                                        j.encrypt_jrnlv1 = false;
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
