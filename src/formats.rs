// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! Folder and DayOne journal storage, mirroring
//! `jrnl/journals/FolderJournal.py` and `jrnl/journals/DayOneJournal.py`.
//!
//! Which storage a journal path uses is decided by shape alone, exactly
//! like jrnl's `open_journal`: an existing directory is a DayOne journal
//! when its name ends in `.dayone` or it contains an `entries` entry,
//! and a folder journal otherwise; a non-existent path whose name ends
//! in a path separator is a folder journal; anything else is the plain
//! single-file journal. Neither format can be encrypted.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;

use crate::entry::{CreatorInfo, Entry};
use crate::journal::Journal;

/// The storage format of a journal, mirroring the classes in
/// `jrnl/journals/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalKind {
    Single,
    Folder,
    DayOne,
}

impl JournalKind {
    /// The Python class name, used in jrnl's error messages.
    pub fn class_name(&self) -> &'static str {
        match self {
            JournalKind::Single => "Journal",
            JournalKind::Folder => "Folder",
            JournalKind::DayOne => "DayOne",
        }
    }
}

/// Decides the storage format for a journal path, following
/// `open_journal` in `jrnl/journals/Journal.py`. `encrypt` is the
/// journal's effective config value: the trailing-separator rule only
/// applies to unencrypted journals.
pub fn detect_kind(path: &Path, encrypt: bool) -> JournalKind {
    if path.is_dir() {
        let stripped = path.to_string_lossy().trim_matches('/').to_string();
        if stripped.ends_with(".dayone") || path.join("entries").exists() {
            return JournalKind::DayOne;
        }
        return JournalKind::Folder;
    }
    if !encrypt && path.to_string_lossy().ends_with('/') {
        return JournalKind::Folder;
    }
    JournalKind::Single
}

// ---------------------------------------------------------------------
// Folder journals: <journal>/YYYY/MM/DD.txt
// ---------------------------------------------------------------------

fn is_year_name(name: &str) -> bool {
    name.len() == 4 && name.bytes().all(|b| b.is_ascii_digit())
}

fn month_number(name: &str) -> Option<u32> {
    let bytes = name.as_bytes();
    if bytes.len() != 2 || bytes[0] > b'1' || !bytes[1].is_ascii_digit() {
        return None;
    }
    match name.parse::<u32>() {
        Ok(m) if (1..=12).contains(&m) => Some(m),
        _ => None,
    }
}

/// The day-file date for a file name like `29.txt`, following the glob
/// patterns and validity checks in `Folder._get_day_files`.
fn day_file_date(year: i32, month: u32, name: &str) -> Option<NaiveDate> {
    let stem = name.strip_suffix(".txt")?;
    let bytes = stem.as_bytes();
    if bytes.len() != 2 || bytes[0] > b'3' || !bytes[1].is_ascii_digit() {
        return None;
    }
    let day: u32 = stem.parse().ok()?;
    if day == 0 || day > 31 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

/// All day files of a folder journal, in sorted order. (jrnl globs in
/// filesystem order and sorts entries by date afterwards; sorting the
/// paths only makes the scan deterministic.)
pub fn folder_day_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(years) = fs::read_dir(root) else {
        return out;
    };
    let mut year_dirs: Vec<(i32, PathBuf)> = years
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if is_year_name(&name) {
                name.parse::<i32>().ok().map(|y| (y, e.path()))
            } else {
                None
            }
        })
        .collect();
    year_dirs.sort();
    for (year, year_dir) in year_dirs {
        let Ok(months) = fs::read_dir(&year_dir) else {
            continue;
        };
        let mut month_dirs: Vec<(u32, PathBuf)> = months
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                month_number(&name).map(|m| (m, e.path()))
            })
            .collect();
        month_dirs.sort();
        for (month, month_dir) in month_dirs {
            let Ok(days) = fs::read_dir(&month_dir) else {
                continue;
            };
            let mut files: Vec<(NaiveDate, PathBuf)> = days
                .flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    day_file_date(year, month, &name).map(|d| (d, e.path()))
                })
                .collect();
            files.sort();
            out.extend(files.into_iter().map(|(_, p)| p));
        }
    }
    out
}

fn folder_file_path(root: &Path, date: NaiveDate) -> PathBuf {
    root.join(format!("{:04}", date.year()))
        .join(format!("{:02}", date.month()))
        .join(format!("{:02}.txt", date.day()))
}

/// A folder entry's content fingerprint, used to mirror jrnl's
/// per-entry `modified` tracking: jrnl flags an entry as modified when
/// it is created, when a setter changes it, or when edit parsing finds
/// no equal entry in the old journal — all of which are exactly
/// "content differs from, or is absent from, the load-time state".
fn folder_fingerprint(entry: &Entry) -> String {
    format!("{:?}", (&entry.title, &entry.body, entry.starred))
}

/// Loads a folder journal. The folder layout is authoritative for each
/// entry's date: the entry header supplies only the time of day, as in
/// `Folder.open`. Returns the journal and a load-time snapshot of
/// (datetime, content fingerprint) pairs, which the save path diffs
/// against to find the dates jrnl would consider modified.
pub fn load_folder(root: &Path) -> Result<(Journal, Vec<(NaiveDateTime, String)>)> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut snapshot: Vec<(NaiveDateTime, String)> = Vec::new();
    for file in folder_day_files(root) {
        // The path components are the date; they were validated by
        // folder_day_files.
        let day = file
            .parent()
            .and_then(|m| m.file_name())
            .and_then(|m| m.to_str())
            .and_then(|m| m.parse::<u32>().ok())
            .zip(
                file.parent()
                    .and_then(|m| m.parent())
                    .and_then(|y| y.file_name())
                    .and_then(|y| y.to_str())
                    .and_then(|y| y.parse::<i32>().ok()),
            )
            .zip(
                file.file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.parse::<u32>().ok()),
            )
            .and_then(|((month, year), d)| NaiveDate::from_ymd_opt(year, month, d));
        let Some(date) = day else { continue };
        let text = fs::read_to_string(&file)
            .with_context(|| format!("failed to read journal file {}", file.display()))?;
        let parsed = Journal::parse(&text);
        for mut entry in parsed.entries {
            entry.date = date.and_time(entry.date.time());
            snapshot.push((entry.date, folder_fingerprint(&entry)));
            entries.push(entry);
        }
    }
    let mut journal = Journal { entries };
    journal.sort();
    Ok((journal, snapshot))
}

/// Saves a folder journal, following `Folder.write`: only the dates of
/// modified entries (plus the dates entries were removed from or moved
/// away from — jrnl's `_diff_entry_dates`) are rewritten, and empty
/// day files are removed afterwards. Unmodified dates keep their
/// files byte-for-byte, including header formats that differ from the
/// config timeformat.
pub fn save_folder(
    journal: &Journal,
    root: &Path,
    timeformat: &str,
    load_snapshot: &[(NaiveDateTime, String)],
) -> Result<()> {
    // Multiset diff between load-time and current (datetime,
    // fingerprint) pairs: unmatched current entries are new or
    // modified; unmatched load pairs are deleted or moved away.
    let mut unmatched_load: HashMap<(NaiveDateTime, String), usize> = HashMap::new();
    for pair in load_snapshot {
        *unmatched_load.entry(pair.clone()).or_default() += 1;
    }
    let mut affected: BTreeSet<NaiveDate> = BTreeSet::new();
    for entry in &journal.entries {
        let key = (entry.date, folder_fingerprint(entry));
        match unmatched_load.get_mut(&key) {
            Some(count) if *count > 0 => *count -= 1,
            _ => {
                affected.insert(entry.date.date());
            }
        }
    }
    for ((date, _), count) in &unmatched_load {
        if *count > 0 {
            affected.insert(date.date());
        }
    }
    for date in affected {
        let file = folder_file_path(root, date);
        let subset: Vec<Entry> = journal
            .entries
            .iter()
            .filter(|e| e.date.date() == date)
            .cloned()
            .collect();
        if subset.is_empty() {
            // jrnl writes an empty file and its cleanup pass then
            // deletes it; the net effect is removal.
            if file.exists() {
                fs::remove_file(&file)
                    .with_context(|| format!("failed to remove {}", file.display()))?;
            }
            continue;
        }
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
        let day_journal = Journal { entries: subset };
        fs::write(&file, day_journal.to_text_with_format(timeformat))
            .with_context(|| format!("failed to write journal file {}", file.display()))?;
    }
    // jrnl deletes any zero-size day files left in the tree.
    for file in folder_day_files(root) {
        if fs::metadata(&file).map(|m| m.len() == 0).unwrap_or(false) {
            let _ = fs::remove_file(&file);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// DayOne journals: <journal>/entries/*.doentry (XML plists)
// ---------------------------------------------------------------------

/// DayOne data that has no place on the plain-text side of an entry:
/// the `Location` and `Weather` plist values (preserved verbatim so an
/// unmodified entry round-trips), and the file an entry was read from
/// (jrnl finds `.doentry` files by recursive walk, at any depth).
#[derive(Debug, Clone)]
pub struct DayOneMeta {
    pub location: Option<plist::Value>,
    pub weather: Option<plist::Value>,
    pub source_path: Option<PathBuf>,
}

/// The result of loading a DayOne journal: the entries, the per-UUID
/// extended attributes, and a fingerprint per UUID that the save path
/// uses to tell modified entries from untouched ones (jrnl tracks this
/// with `Entry.modified` flags).
pub struct DayOneLoad {
    pub journal: Journal,
    pub meta: HashMap<String, DayOneMeta>,
    pub snapshot: HashMap<String, String>,
}

/// Fingerprint of everything about an entry that ends up in its
/// `.doentry` file. Keyed by uppercased UUID in the snapshot map.
fn dayone_fingerprint(entry: &Entry) -> String {
    format!(
        "{:?}",
        (
            entry.date,
            &entry.title,
            &entry.body,
            entry.starred,
            &entry.tags_override,
            &entry.creator,
        )
    )
}

fn collect_doentry_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_doentry_files(&path, out);
        } else if path
            .file_name()
            .map(|n| n.to_string_lossy().ends_with(".doentry"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
}

fn local_zone() -> Tz {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| name.parse::<Tz>().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn local_zone_name() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

/// jrnl's DayOne date conversion: the plist `Creation Date` is a UTC
/// instant; jrnl turns it into local wall time as
/// `date.replace(fold=1) + timezone.utcoffset(date)` — the offset of
/// the naive datetime read as wall time in the zone, with fold=1
/// (the second occurrence for ambiguous times).
fn dayone_to_local(utc_naive: NaiveDateTime, tz: Tz) -> NaiveDateTime {
    use chrono::LocalResult;
    let offset = match tz.from_local_datetime(&utc_naive) {
        LocalResult::Single(dt) => *dt.offset(),
        LocalResult::Ambiguous(_, late) => *late.offset(),
        // Imaginary (skipped) wall time: zoneinfo with fold=1 uses the
        // offset in effect after the transition; the offset at the
        // instant itself is the closest available equivalent.
        LocalResult::None => *tz.from_utc_datetime(&utc_naive).offset(),
    };
    utc_naive + chrono::Duration::seconds(offset.fix().local_minus_utc() as i64)
}

/// The inverse of [`dayone_to_local`] as jrnl performs it on write:
/// `datetime.utcfromtimestamp(time.mktime(entry.date.timetuple()))` —
/// the naive date read as wall time in the machine's local zone,
/// converted back to a UTC instant.
fn local_to_utc(naive: NaiveDateTime) -> NaiveDateTime {
    use chrono::LocalResult;
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) | LocalResult::Ambiguous(dt, _) => {
            dt.with_timezone(&Utc).naive_utc()
        }
        LocalResult::None => naive,
    }
}

fn plist_date_to_naive(value: &plist::Value) -> Option<NaiveDateTime> {
    let date = value.as_date()?;
    let system: SystemTime = date.into();
    let dt: DateTime<Utc> = system.into();
    Some(dt.naive_utc())
}

fn naive_to_plist_date(naive: NaiveDateTime) -> plist::Value {
    // Truncated to whole seconds: Python's plistlib date regex does
    // not accept fractional seconds, so a sub-second part would make
    // the file unreadable for jrnl itself. (jrnl's datetimes are
    // whole-second anyway.)
    let dt = Utc.from_utc_datetime(&naive);
    let secs = dt.timestamp();
    let system = if secs >= 0 {
        UNIX_EPOCH + std::time::Duration::from_secs(secs as u64)
    } else {
        UNIX_EPOCH - std::time::Duration::from_secs(secs.unsigned_abs())
    };
    plist::Value::Date(system.into())
}

/// Loads a DayOne journal, following `DayOne.open`: recursive walk for
/// `*.doentry`, XML plist parsing (unparseable files are skipped, as
/// in jrnl), `Time Zone` applied to `Creation Date`, tags taken from
/// the plist `Tags` array with the first tag symbol prepended and
/// lowercased.
///
/// Where jrnl raises on a structurally broken entry (a missing
/// `Creation Date`, `Entry Text` or `UUID` key), the entry is skipped
/// here instead of aborting the whole load.
pub fn load_dayone(root: &Path, tag_symbol: char) -> Result<DayOneLoad> {
    let mut files = Vec::new();
    collect_doentry_files(root, &mut files);

    let mut entries: Vec<Entry> = Vec::new();
    let mut meta: HashMap<String, DayOneMeta> = HashMap::new();
    let mut snapshot: HashMap<String, String> = HashMap::new();

    for file in files {
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        let Ok(value) = plist::Value::from_reader(std::io::Cursor::new(bytes)) else {
            continue;
        };
        let Some(dict) = value.as_dictionary() else {
            continue;
        };
        let (Some(utc_date), Some(text), Some(uuid)) = (
            dict.get("Creation Date").and_then(plist_date_to_naive),
            dict.get("Entry Text")
                .and_then(|v| v.as_string())
                .map(|s| s.to_string()),
            dict.get("UUID")
                .and_then(|v| v.as_string())
                .map(|s| s.to_string()),
        ) else {
            continue;
        };
        let starred = dict
            .get("Starred")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        let tz = dict
            .get("Time Zone")
            .and_then(|v| v.as_string())
            .and_then(|name| name.parse::<Tz>().ok())
            .unwrap_or_else(local_zone);
        let date = dayone_to_local(utc_date, tz);

        let mut entry = Entry::from_text(date, &text);
        // jrnl passes the plist Starred flag to the Entry constructor
        // and _parse_text can only add to it.
        entry.starred = entry.starred || starred;
        entry.uuid = Some(uuid.clone());

        if let Some(tags) = dict.get("Tags").and_then(|v| v.as_array()) {
            let mut stored: Vec<String> = tags
                .iter()
                .filter_map(|t| t.as_string())
                .map(|t| format!("{}{}", tag_symbol, t.to_lowercase()))
                .collect();
            stored.sort();
            entry.tags_override = Some(stored);
        }

        // Creator attributes: jrnl reads them inside one
        // suppress(KeyError) block, in this order, so a missing key
        // leaves the later attributes unset as well.
        let creator_dict = dict
            .get("Creator")
            .and_then(|v| v.as_dictionary())
            .cloned();
        let mut creator = CreatorInfo {
            generation_date: Some(
                creator_dict
                    .as_ref()
                    .and_then(|c| c.get("Generation Date"))
                    .and_then(plist_date_to_naive)
                    .unwrap_or(date),
            ),
            ..CreatorInfo::default()
        };
        let mut entry_meta = DayOneMeta {
            location: None,
            weather: None,
            source_path: Some(file.clone()),
        };
        if let Some(c) = &creator_dict {
            let get = |k: &str| c.get(k).and_then(|v| v.as_string()).map(|s| s.to_string());
            if let (Some(device), Some(host), Some(os), Some(software)) = (
                get("Device Agent"),
                get("Host Name"),
                get("OS Agent"),
                get("Software Agent"),
            ) {
                creator.device_agent = Some(device);
                creator.host_name = Some(host);
                creator.os_agent = Some(os);
                creator.software_agent = Some(software);
                entry_meta.location = dict.get("Location").cloned();
                if entry_meta.location.is_some() {
                    entry_meta.weather = dict.get("Weather").cloned();
                }
            }
        }
        entry.creator = Some(creator);

        let key = uuid.to_uppercase();
        snapshot.insert(key.clone(), dayone_fingerprint(&entry));
        meta.insert(key, entry_meta);
        entries.push(entry);
    }

    let mut journal = Journal { entries };
    journal.sort();
    Ok(DayOneLoad {
        journal,
        meta,
        snapshot,
    })
}

/// A version-1 UUID in jrnl's form: `uuid.uuid1().hex` — 32 lowercase
/// hex characters, no dashes.
pub fn new_uuid1_hex() -> String {
    // 100ns intervals since the Gregorian epoch (1582-10-15), which is
    // 12,219,292,800 seconds before the Unix epoch.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let timestamp = (now.as_secs() + 12_219_292_800) * 10_000_000 + (now.subsec_nanos() / 100) as u64;
    let time_low = timestamp as u32;
    let time_mid = (timestamp >> 32) as u16;
    let time_hi = ((timestamp >> 48) as u16 & 0x0fff) | 0x1000;
    let clock_seq = (rand::random::<u16>() & 0x3fff) | 0x8000;
    let mut node = rand::random::<[u8; 6]>();
    node[0] |= 0x01; // multicast bit, as in uuid1's random node id
    format!(
        "{:08x}{:04x}{:04x}{:04x}{}",
        time_low,
        time_mid,
        time_hi,
        clock_seq,
        node.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}

fn machine_hostname() -> String {
    // Python's socket.gethostname().
    for file in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(name) = fs::read_to_string(file) {
            let name = name.trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    std::env::var("HOSTNAME").unwrap_or_default()
}

fn machine_os_agent() -> String {
    // Python's platform.system() / platform.release().
    let system = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "Darwin",
        "windows" => "Windows",
        other => other,
    };
    let release = fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    format!("{system}/{release}")
}

/// The result of saving a DayOne journal: refreshed fingerprints and
/// metadata, so a second save in the same process sees every entry as
/// unmodified, as jrnl's flags end up after `DayOne.write`.
pub struct DayOneSave {
    pub snapshot: HashMap<String, String>,
    pub meta: HashMap<String, DayOneMeta>,
}

/// Saves a DayOne journal, following `DayOne.write`: entries that
/// differ from their load-time fingerprint are (re)written to
/// `entries/<UUID>.doentry` as XML plists (key order and defaults as in
/// jrnl), and files whose entries have been deleted are removed.
/// Unlike jrnl — whose generic `delete_entries` never records DayOne
/// deletions, so a `--delete`d entry's file survives and the entry
/// reappears on the next open — deletions detected here do remove the
/// file.
pub fn save_dayone(
    journal: &mut Journal,
    root: &Path,
    tagsymbols: &str,
    snapshot: &HashMap<String, String>,
    meta: &HashMap<String, DayOneMeta>,
) -> Result<DayOneSave> {
    let entries_dir = root.join("entries");
    let mut new_snapshot: HashMap<String, String> = HashMap::new();
    let mut new_meta: HashMap<String, DayOneMeta> = meta.clone();
    let mut current_keys: BTreeSet<String> = BTreeSet::new();

    for entry in &mut journal.entries {
        if entry.uuid.is_none() {
            entry.uuid = Some(new_uuid1_hex());
        }
        let uuid = entry.uuid.clone().unwrap();
        let key = uuid.to_uppercase();
        current_keys.insert(key.clone());
        let fingerprint = dayone_fingerprint(entry);

        let target = entries_dir.join(format!("{key}.doentry"));
        if snapshot.get(&key) == Some(&fingerprint) && target.exists() {
            new_snapshot.insert(key, fingerprint);
            continue;
        }

        let utc_time = local_to_utc(entry.date);
        // The effective Creator attributes, with jrnl's defaults for
        // the ones the entry doesn't carry. jrnl's write assigns these
        // onto the entry itself (its hasattr defaults), and the tags
        // come back from the plist in stored form, so both are written
        // back onto the entry below to keep it identical to what a
        // reload will produce.
        let creator = entry.creator.clone().unwrap_or_default();
        let effective_creator = CreatorInfo {
            device_agent: Some(creator.device_agent.clone().unwrap_or_default()),
            generation_date: Some(creator.generation_date.unwrap_or(utc_time)),
            host_name: Some(
                creator
                    .host_name
                    .clone()
                    .unwrap_or_else(machine_hostname),
            ),
            os_agent: Some(creator.os_agent.clone().unwrap_or_else(machine_os_agent)),
            software_agent: Some(
                creator
                    .software_agent
                    .clone()
                    .unwrap_or_else(|| "jrnl/4.6".to_string()),
            ),
        };
        let mut creator_dict = plist::Dictionary::new();
        creator_dict.insert(
            "Device Agent".into(),
            plist::Value::String(effective_creator.device_agent.clone().unwrap()),
        );
        creator_dict.insert(
            "Generation Date".into(),
            naive_to_plist_date(effective_creator.generation_date.unwrap()),
        );
        creator_dict.insert(
            "Host Name".into(),
            plist::Value::String(effective_creator.host_name.clone().unwrap()),
        );
        creator_dict.insert(
            "OS Agent".into(),
            plist::Value::String(effective_creator.os_agent.clone().unwrap()),
        );
        creator_dict.insert(
            "Software Agent".into(),
            plist::Value::String(effective_creator.software_agent.clone().unwrap()),
        );

        let written_tags: Vec<String> = entry
            .tags_with_symbols(tagsymbols)
            .iter()
            .map(|tag| {
                tag.trim_matches(|c| tagsymbols.contains(c))
                    .replace('_', " ")
            })
            .collect();
        let tags: Vec<plist::Value> = written_tags
            .iter()
            .map(|t| plist::Value::String(t.clone()))
            .collect();

        let mut dict = plist::Dictionary::new();
        dict.insert("Creation Date".into(), naive_to_plist_date(utc_time));
        dict.insert("Starred".into(), plist::Value::Boolean(entry.starred));
        dict.insert(
            "Entry Text".into(),
            plist::Value::String(format!("{}\n{}", entry.title, entry.body)),
        );
        dict.insert(
            "Time Zone".into(),
            plist::Value::String(local_zone_name()),
        );
        dict.insert("UUID".into(), plist::Value::String(key.clone()));
        dict.insert("Tags".into(), plist::Value::Array(tags));
        dict.insert("Creator".into(), plist::Value::Dictionary(creator_dict));
        if let Some(m) = new_meta.get(&key) {
            if let Some(location) = &m.location {
                dict.insert("Location".into(), location.clone());
            }
            if let Some(weather) = &m.weather {
                dict.insert("Weather".into(), weather.clone());
            }
        }

        fs::create_dir_all(&entries_dir).with_context(|| {
            format!("failed to create directory {}", entries_dir.display())
        })?;
        let mut buf: Vec<u8> = Vec::new();
        plist::Value::Dictionary(dict)
            .to_writer_xml(&mut buf)
            .context("failed to serialize DayOne entry")?;
        fs::write(&target, buf)
            .with_context(|| format!("failed to write {}", target.display()))?;

        // Reflect what was written back onto the entry, so it matches
        // what a reload will read (Creator defaults assigned, tags in
        // their stored form) and the fingerprint below is stable.
        entry.creator = Some(effective_creator);
        let symbol = tagsymbols.chars().next().unwrap_or('@');
        let mut readback_tags: Vec<String> = written_tags
            .iter()
            .map(|t| format!("{}{}", symbol, t.to_lowercase()))
            .collect();
        readback_tags.sort();
        entry.tags_override = Some(readback_tags);
        new_snapshot.insert(key.clone(), dayone_fingerprint(entry));

        new_meta.insert(
            key.clone(),
            DayOneMeta {
                location: new_meta.get(&key).and_then(|m| m.location.clone()),
                weather: new_meta.get(&key).and_then(|m| m.weather.clone()),
                source_path: Some(target),
            },
        );
    }

    // Entries present at load time but gone now: remove their files.
    for key in snapshot.keys() {
        if current_keys.contains(key) {
            continue;
        }
        let file = meta
            .get(key)
            .and_then(|m| m.source_path.clone())
            .unwrap_or_else(|| entries_dir.join(format!("{key}.doentry")));
        if file.exists() {
            fs::remove_file(&file)
                .with_context(|| format!("failed to remove {}", file.display()))?;
        }
        new_meta.remove(key);
    }

    Ok(DayOneSave {
        snapshot: new_snapshot,
        meta: new_meta,
    })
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

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jrnl-rs-formats-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detect_kind_by_shape() {
        let dir = temp_dir("detect");
        let folder = dir.join("plain");
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(detect_kind(&folder, false), JournalKind::Folder);
        let dayone = dir.join("x.dayone");
        fs::create_dir_all(&dayone).unwrap();
        assert_eq!(detect_kind(&dayone, false), JournalKind::DayOne);
        let with_entries = dir.join("other");
        fs::create_dir_all(with_entries.join("entries")).unwrap();
        assert_eq!(detect_kind(&with_entries, false), JournalKind::DayOne);
        let file = dir.join("journal.txt");
        assert_eq!(detect_kind(&file, false), JournalKind::Single);
        let trailing = PathBuf::from(format!("{}/newfolder/", dir.display()));
        assert_eq!(detect_kind(&trailing, false), JournalKind::Folder);
        assert_eq!(detect_kind(&trailing, true), JournalKind::Single);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_load_overrides_header_date() {
        let root = temp_dir("folder-load");
        let month_dir = root.join("2020").join("08");
        fs::create_dir_all(&month_dir).unwrap();
        // Header claims the 30th; the folder layout (29th) wins, the
        // header's time of day is kept.
        fs::write(
            month_dir.join("29.txt"),
            "[2020-08-30 11:11] Entry the first.\nEverything is alright\n",
        )
        .unwrap();
        // Files that don't match the layout are ignored.
        fs::write(root.join("should-be-ignored.txt"), "[2020-01-01 09:00] Nope.\n").unwrap();
        fs::write(month_dir.join("notes.txt"), "[2020-08-29 09:00] Nope.\n").unwrap();
        let (journal, snapshot) = load_folder(&root).unwrap();
        assert_eq!(journal.len(), 1);
        assert_eq!(journal.entries[0].date, dt(2020, 8, 29, 11, 11));
        assert_eq!(journal.entries[0].title, "Entry the first.");
        assert_eq!(snapshot.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_save_rewrites_only_affected_dates() {
        let root = temp_dir("folder-save");
        let month_dir = root.join("2020").join("08");
        fs::create_dir_all(&month_dir).unwrap();
        fs::write(month_dir.join("29.txt"), "[2020-08-29 11:11] First.\nBody one\n").unwrap();
        // A header format that differs from the config timeformat:
        // jrnl leaves unmodified dates' files byte-for-byte intact.
        let untouched = "[2020-08-31 02:32:00 PM] Second.\nBody two\n";
        fs::write(month_dir.join("31.txt"), untouched).unwrap();

        let (mut journal, snapshot) = load_folder(&root).unwrap();
        // A save with no changes rewrites nothing.
        save_folder(&journal, &root, "%Y-%m-%d %H:%M", &snapshot).unwrap();
        assert_eq!(fs::read_to_string(month_dir.join("31.txt")).unwrap(), untouched);
        // Delete the first entry, add one on a new date.
        journal.entries.retain(|e| e.title != "First.");
        journal.add(Entry::new(dt(2020, 9, 1, 9, 0), "Third.", "Body three"));
        save_folder(&journal, &root, "%Y-%m-%d %H:%M", &snapshot).unwrap();

        assert!(!month_dir.join("29.txt").exists(), "emptied day file removed");
        assert_eq!(
            fs::read_to_string(month_dir.join("31.txt")).unwrap(),
            untouched,
            "untouched date file is not rewritten"
        );
        let new_file = root.join("2020").join("09").join("01.txt");
        assert_eq!(
            fs::read_to_string(&new_file).unwrap(),
            "[2020-09-01 09:00] Third.\nBody three\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    // One entry of ref-jrnl/tests/data/journals/basic_dayone.dayone,
    // shortened body, otherwise verbatim.
    const DOENTRY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Creation Date</key>
	<date>2020-08-29T18:11:00Z</date>
	<key>Starred</key>
	<false/>
	<key>Entry Text</key>
	<string>Entry the first.
Lorem @ipsum dolor sit amet. @tagone and maybe also @tagtwo.</string>
	<key>Time Zone</key>
	<string>America/Los_Angeles</string>
	<key>UUID</key>
	<string>D04D335AFED711EABA18FAFFC2100C3D</string>
	<key>Tags</key>
	<array>
		<string>ipsum</string>
		<string>tagone</string>
		<string>tagtwo</string>
	</array>
	<key>Creator</key>
	<dict>
		<key>Device Agent</key>
		<string></string>
		<key>Generation Date</key>
		<date>2020-09-25T02:35:45Z</date>
		<key>Host Name</key>
		<string>iris.lan</string>
		<key>OS Agent</key>
		<string>Darwin/19.3.0</string>
		<key>Software Agent</key>
		<string>jrnl/v2.4.5</string>
	</dict>
</dict>
</plist>
"#;

    #[test]
    fn dayone_load_fixture() {
        let root = temp_dir("dayone-load");
        let entries = root.join("entries");
        fs::create_dir_all(&entries).unwrap();
        fs::write(
            entries.join("D04D335AFED711EABA18FAFFC2100C3D.doentry"),
            DOENTRY,
        )
        .unwrap();
        let loaded = load_dayone(&root, '@').unwrap();
        assert_eq!(loaded.journal.len(), 1);
        let e = &loaded.journal.entries[0];
        // 18:11 UTC in America/Los_Angeles (UTC-7 in August) is 11:11.
        assert_eq!(e.date, dt(2020, 8, 29, 11, 11));
        assert_eq!(e.title, "Entry the first.");
        assert!(!e.starred);
        assert_eq!(
            e.tags(),
            vec![
                "@ipsum".to_string(),
                "@tagone".to_string(),
                "@tagtwo".to_string()
            ]
        );
        assert_eq!(e.uuid.as_deref(), Some("D04D335AFED711EABA18FAFFC2100C3D"));
        let creator = e.creator.as_ref().unwrap();
        assert_eq!(creator.host_name.as_deref(), Some("iris.lan"));
        assert_eq!(creator.software_agent.as_deref(), Some("jrnl/v2.4.5"));
        assert_eq!(
            creator.generation_date,
            Some(
                NaiveDate::from_ymd_opt(2020, 9, 25)
                    .unwrap()
                    .and_hms_opt(2, 35, 45)
                    .unwrap()
            )
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dayone_save_and_reload() {
        let root = temp_dir("dayone-save");
        let mut journal = Journal::new();
        journal.add(Entry::new(dt(2021, 3, 4, 12, 30), "A new entry.", "Body @tag"));
        let outcome = save_dayone(&mut journal, &root, "@", &HashMap::new(), &HashMap::new()).unwrap();
        let uuid = journal.entries[0].uuid.clone().unwrap();
        let file = root
            .join("entries")
            .join(format!("{}.doentry", uuid.to_uppercase()));
        assert!(file.exists());
        // A second save with no changes writes nothing new.
        let outcome2 = save_dayone(
            &mut journal,
            &root,
            "@",
            &outcome.snapshot,
            &outcome.meta,
        )
        .unwrap();
        let loaded = load_dayone(&root, '@').unwrap();
        assert_eq!(loaded.journal.len(), 1);
        assert_eq!(loaded.journal.entries[0].title, "A new entry.");
        assert_eq!(loaded.journal.entries[0].date, dt(2021, 3, 4, 12, 30));
        assert_eq!(loaded.snapshot, outcome2.snapshot);
        // Deleting the entry removes its file on save.
        journal.entries.clear();
        save_dayone(&mut journal, &root, "@", &outcome2.snapshot, &outcome2.meta).unwrap();
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn uuid1_hex_shape() {
        let u = new_uuid1_hex();
        assert_eq!(u.len(), 32);
        assert!(u.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(&u[12..13], "1", "version nibble");
        assert!("89ab".contains(&u[16..17]), "variant bits");
    }
}
