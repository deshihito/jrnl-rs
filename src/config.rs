// Copyright © 2012-2023 jrnl contributors (Rust port)
// License: GPL-3.0-only
//
// Configuration loading for jrnl-rs.
//
// Mirrors the behaviour of jrnl's `jrnl/config.py`, `jrnl/path.py` and
// `jrnl/install.py`:
//
// * Config file discovery order:
//     1. an explicit `--config-file PATH` (must exist),
//     2. `$XDG_CONFIG_HOME/jrnl/jrnl.yaml` (default `~/.config/jrnl/jrnl.yaml`),
//     3. the legacy `~/.jrnl_config`,
//     4. otherwise fall back to built-in defaults (jrnl would run its
//        interactive installer here; jrnl-rs just uses the defaults).
// * Default journal file: `$XDG_DATA_HOME/jrnl/journal.txt`
//   (default `~/.local/share/jrnl/journal.txt`).
// * `journals:` maps a name to either a plain path string or a mapping
//   with a `journal:` path plus per-journal overrides (`encrypt`,
//   `editor`, `template`, `display_format`, ...), exactly like
//   `scope_config` in the original.
// * Journal paths get `~` and `$VAR` expansion, like `jrnl.path.expand_path`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde_yaml::Value;

pub const DEFAULT_JOURNAL_KEY: &str = "default";
pub const DEFAULT_CONFIG_NAME: &str = "jrnl.yaml";
pub const LEGACY_CONFIG_NAME: &str = ".jrnl_config";
pub const DEFAULT_JOURNAL_NAME: &str = "journal.txt";

/// The jrnl release this port tracks. A config read from disk whose
/// `version` differs from this (or which is missing any top-level key
/// of jrnl's default config) is upgraded in place on load, like jrnl's
/// `upgrade_config`.
pub const JRNL_VERSION: &str = "4.6";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colors {
    pub body: String,
    pub date: String,
    pub tags: String,
    pub title: String,
}

impl Default for Colors {
    /// Matches `get_default_config()` in jrnl's config.py (all "none").
    fn default() -> Self {
        Colors {
            body: "none".to_string(),
            date: "none".to_string(),
            tags: "none".to_string(),
            title: "none".to_string(),
        }
    }
}

/// One journal from the `journals:` section, with jrnl's per-journal
/// config scoping already applied on top of the global values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalConfig {
    pub name: String,
    pub path: PathBuf,
    pub encrypt: bool,
    /// True when the effective `encrypt` value is the string `"jrnlv1"`,
    /// jrnl's hint that the on-disk file is in the legacy v1 format.
    pub encrypt_jrnlv1: bool,
    pub editor: Option<String>,
    pub template: Option<String>,
    pub display_format: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// All configured journals, in config-file order.
    pub journals: Vec<JournalConfig>,
    pub editor: String,
    pub encrypt: bool,
    /// True when the global `encrypt` value is the string `"jrnlv1"`.
    pub encrypt_jrnlv1: bool,
    pub template: Option<String>,
    pub default_hour: u32,
    pub default_minute: u32,
    /// strftime-style format string, exactly as written in the config
    /// (jrnl default: `"%F %r"`).
    pub timeformat: String,
    pub tagsymbols: String,
    pub highlight: bool,
    /// jrnl allows an integer column count; kept as usize here.
    pub linewrap: usize,
    pub indent_character: String,
    pub colors: Colors,
    pub display_format: Option<String>,
    pub version: Option<String>,
    /// The file this config was loaded from, if any.
    pub source_path: Option<PathBuf>,
    /// Set when loading rewrote the config file (jrnl's automatic
    /// upgrade): the path the upgraded config was written to. The
    /// caller announces it with jrnl's "Configuration updated" panel.
    pub upgraded_config_path: Option<PathBuf>,
    /// The `journals:` values exactly as written in the config file
    /// (a path string, or a mapping of per-journal options), in
    /// config-file order. jrnl's `--list --format json/yaml` dumps
    /// this raw structure, so it is kept alongside the scoped
    /// [`JournalConfig`] view.
    pub journal_raw_values: Vec<(String, serde_yaml::Value)>,
}

impl Default for Config {
    /// Matches `get_default_config()` in jrnl's config.py.
    fn default() -> Self {
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_default();
        Config {
            journals: vec![JournalConfig {
                name: DEFAULT_JOURNAL_KEY.to_string(),
                path: default_journal_path(),
                encrypt: false,
                encrypt_jrnlv1: false,
                editor: None,
                template: None,
                display_format: None,
            }],
            editor,
            encrypt: false,
            encrypt_jrnlv1: false,
            template: None,
            default_hour: 9,
            default_minute: 0,
            timeformat: "%F %r".to_string(),
            tagsymbols: "#@".to_string(),
            highlight: true,
            linewrap: 79,
            indent_character: "|".to_string(),
            colors: Colors::default(),
            display_format: None,
            version: None,
            source_path: None,
            upgraded_config_path: None,
            journal_raw_values: vec![(
                DEFAULT_JOURNAL_KEY.to_string(),
                serde_yaml::Value::String(default_journal_path().to_string_lossy().into_owned()),
            )],
        }
    }
}

impl Config {
    pub fn default_config() -> Config {
        Config::default()
    }

    /// Load the config using jrnl's discovery order. `alt_path` is the
    /// value of `--config-file`; when given it must exist.
    ///
    /// Like jrnl, a config file that is missing default keys (or whose
    /// `version` is not the current one) is upgraded: the missing keys
    /// are filled from the defaults and the file is rewritten (see
    /// [`upgrade_config_text`]). The rewrite goes to `alt_path` itself
    /// for `--config-file`, otherwise always to jrnl's XDG config
    /// path — even when the config was read from the legacy
    /// `~/.jrnl_config`, which is left untouched.
    pub fn load(alt_path: Option<&std::path::Path>) -> Result<Config> {
        // jrnl resolves its config and journal paths through
        // pyxdg's save_config_path / save_data_path, which create
        // the XDG config and data directories as a side effect; by
        // the time a journal is opened, its default directory
        // therefore already exists (and jrnl does not announce it).
        for path in [default_config_path(), default_journal_path()] {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        Self::load_impl(alt_path, true)
    }

    /// [`Config::load`] without the automatic upgrade rewrite. jrnl
    /// runs `--diagnostic` before the config is loaded, so it never
    /// triggers an upgrade.
    pub fn load_no_upgrade(alt_path: Option<&std::path::Path>) -> Result<Config> {
        Self::load_impl(alt_path, false)
    }

    fn load_impl(alt_path: Option<&std::path::Path>, upgrade: bool) -> Result<Config> {
        if let Some(path) = alt_path {
            if !path.exists() {
                bail!("config file not found: {}", path.display());
            }
            return Config::load_file_inner(path, upgrade.then(|| path.to_path_buf()));
        }
        let xdg = default_config_path();
        if xdg.exists() {
            return Config::load_file_inner(&xdg, upgrade.then(default_config_path));
        }
        let legacy = home_dir().join(LEGACY_CONFIG_NAME);
        if legacy.exists() {
            return Config::load_file_inner(&legacy, upgrade.then(default_config_path));
        }
        Ok(Config::default())
    }

    /// Load and parse one config file. jrnl's YAML loader also accepts
    /// JSON (JSON is valid YAML), which covers legacy JSON configs.
    pub fn load_file(path: &std::path::Path) -> Result<Config> {
        Config::load_file_inner(path, None)
    }

    fn load_file_inner(
        path: &std::path::Path,
        upgrade_target: Option<PathBuf>,
    ) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        if let Some(target) = upgrade_target {
            if let Some(new_text) = upgrade_config_text(&text) {
                if let Some(parent) = target.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).with_context(|| {
                            format!("failed to create directory {}", parent.display())
                        })?;
                    }
                }
                std::fs::write(&target, &new_text).with_context(|| {
                    format!("failed to write config file {}", target.display())
                })?;
                // Parse the ORIGINAL text, not the rewritten one:
                // jrnl keeps its in-memory config dict (whose key
                // order is the file's order — visible in `--list`
                // output), while the file on disk gets the sorted
                // rewrite. from_yaml_str layers the same defaults
                // the upgrade would add.
                let mut config = Config::from_yaml_str(&text)
                    .with_context(|| format!("failed to parse config file {}", path.display()))?;
                // After an upgrade jrnl's config lives at the write
                // target (relevant when upgrading a legacy config).
                config.source_path = Some(target.clone());
                config.upgraded_config_path = Some(target);
                return Ok(config);
            }
        }
        let mut config = Config::from_yaml_str(&text)
            .with_context(|| format!("failed to parse config file {}", path.display()))?;
        config.source_path = Some(path.to_path_buf());
        Ok(config)
    }

    /// Parse config YAML text on top of the built-in defaults, so a
    /// config that only sets a few keys still behaves like jrnl's
    /// `upgrade_config` (missing keys filled from defaults).
    pub fn from_yaml_str(text: &str) -> Result<Config> {
        let mut config = Config::default();
        if text.trim().is_empty() {
            return Ok(config);
        }
        let value: Value = serde_yaml::from_str(text).context("invalid YAML")?;
        let root = match &value {
            Value::Mapping(m) => m,
            Value::Null => return Ok(config),
            _ => bail!("config root must be a mapping"),
        };

        if let Some(v) = get(root, "version") {
            config.version = value_to_string(v);
        }
        if let Some(s) = get(root, "editor").and_then(value_to_string) {
            config.editor = s;
        }
        if let Some(v) = get(root, "encrypt") {
            let (b, hint) = parse_encrypt_value(v, config.encrypt, config.encrypt_jrnlv1);
            config.encrypt = b;
            config.encrypt_jrnlv1 = hint;
        }
        if let Some(v) = get(root, "template") {
            config.template = match v {
                Value::Bool(false) | Value::Null => None,
                _ => value_to_string(v),
            };
        }
        if let Some(n) = get(root, "default_hour").and_then(value_to_u64) {
            config.default_hour = n as u32;
        }
        if let Some(n) = get(root, "default_minute").and_then(value_to_u64) {
            config.default_minute = n as u32;
        }
        if let Some(s) = get(root, "timeformat").and_then(value_to_string) {
            config.timeformat = s;
        }
        if let Some(s) = get(root, "tagsymbols").and_then(value_to_string) {
            config.tagsymbols = s;
        }
        if let Some(b) = get(root, "highlight").and_then(value_to_bool) {
            config.highlight = b;
        }
        if let Some(n) = get(root, "linewrap").and_then(value_to_u64) {
            config.linewrap = n as usize;
        }
        if let Some(s) = get(root, "indent_character").and_then(value_to_string) {
            config.indent_character = s;
        }
        if let Some(s) = get(root, "display_format").and_then(value_to_string) {
            config.display_format = Some(s);
        }
        if let Some(colors) = get(root, "colors") {
            if let Value::Mapping(m) = colors {
                if let Some(s) = get(m, "body").and_then(value_to_string) {
                    config.colors.body = s;
                }
                if let Some(s) = get(m, "date").and_then(value_to_string) {
                    config.colors.date = s;
                }
                if let Some(s) = get(m, "tags").and_then(value_to_string) {
                    config.colors.tags = s;
                }
                if let Some(s) = get(m, "title").and_then(value_to_string) {
                    config.colors.title = s;
                }
            }
        }

        if let Some(journals) = get(root, "journals") {
            if let Value::Mapping(m) = journals {
                config.journal_raw_values = m
                    .iter()
                    .filter_map(|(k, v)| {
                        k.as_str().map(|name| (name.to_string(), v.clone()))
                    })
                    .collect();
            }
            config.journals = parse_journals(journals, &config)?;
        }
        Ok(config)
    }

    /// Look up a journal by name.
    pub fn journal(&self, name: &str) -> Option<&JournalConfig> {
        self.journals.iter().find(|j| j.name == name)
    }

    /// The journal jrnl would use when none is named: the one called
    /// "default", or the first configured journal.
    pub fn default_journal(&self) -> Option<&JournalConfig> {
        self.journal(DEFAULT_JOURNAL_KEY).or_else(|| self.journals.first())
    }

    pub fn journal_names(&self) -> Vec<&str> {
        self.journals.iter().map(|j| j.name.as_str()).collect()
    }

    /// Effective editor for a journal: per-journal override, then the
    /// global `editor`, then $VISUAL/$EDITOR (jrnl's precedence).
    pub fn editor_for(&self, journal: &JournalConfig) -> String {
        if let Some(e) = &journal.editor {
            if !e.is_empty() {
                return e.clone();
            }
        }
        if !self.editor.is_empty() {
            return self.editor.clone();
        }
        std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_default()
    }
}

// ---------- automatic config upgrade (jrnl's upgrade_config) ----------

/// jrnl's `get_default_config()` as a YAML mapping: the key set an
/// on-disk config is upgraded against.
fn default_config_mapping() -> serde_yaml::Mapping {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_default();
    let mut journals = serde_yaml::Mapping::new();
    let mut default_journal = serde_yaml::Mapping::new();
    default_journal.insert(
        Value::String("journal".to_string()),
        Value::String(default_journal_path().to_string_lossy().into_owned()),
    );
    journals.insert(
        Value::String(DEFAULT_JOURNAL_KEY.to_string()),
        Value::Mapping(default_journal),
    );
    let mut colors = serde_yaml::Mapping::new();
    for key in ["body", "date", "tags", "title"] {
        colors.insert(
            Value::String(key.to_string()),
            Value::String("none".to_string()),
        );
    }
    let mut m = serde_yaml::Mapping::new();
    let mut put = |k: &str, v: Value| {
        m.insert(Value::String(k.to_string()), v);
    };
    put("version", Value::String(JRNL_VERSION.to_string()));
    put("journals", Value::Mapping(journals));
    put("editor", Value::String(editor));
    put("encrypt", Value::Bool(false));
    put("template", Value::Bool(false));
    put("default_hour", Value::Number(9.into()));
    put("default_minute", Value::Number(0.into()));
    put("timeformat", Value::String("%F %r".to_string()));
    put("tagsymbols", Value::String("#@".to_string()));
    put("highlight", Value::Bool(true));
    put("linewrap", Value::Number(79.into()));
    put("indent_character", Value::String("|".to_string()));
    put("colors", Value::Mapping(colors));
    m
}

/// Decides whether the config in `text` needs jrnl's automatic
/// upgrade, and if so returns the full rewritten file contents.
///
/// The upgrade fires when any top-level key of the default config is
/// missing, or when `version` is present but not the current version
/// (jrnl's `upgrade_config`). Missing keys are filled from the
/// defaults (top level only — jrnl does not deep-merge), an outdated
/// `version` is reset, and the result is serialized the way jrnl's
/// `save_config` writes it (ruamel.yaml safe dump: keys sorted, block
/// style, two-space indent). Returns `None` when no upgrade is due —
/// including for legacy JSON configs, whose interactive migration
/// jrnl-rs does not perform.
pub fn upgrade_config_text(text: &str) -> Option<String> {
    if text.trim_start().starts_with('{') {
        return None; // legacy JSON config: jrnl migrates it interactively
    }
    let value: Value = serde_yaml::from_str(text).ok()?;
    let Value::Mapping(root) = &value else {
        return None;
    };
    let defaults = default_config_mapping();
    let mut upgraded = root.clone();
    let mut changed = false;
    for (key, default_value) in &defaults {
        if !upgraded.contains_key(key) {
            upgraded.insert(key.clone(), default_value.clone());
            changed = true;
        }
    }
    let version_key = Value::String("version".to_string());
    let version_ok = matches!(upgraded.get(&version_key), Some(Value::String(s)) if s == JRNL_VERSION);
    if !version_ok {
        upgraded.insert(version_key, Value::String(JRNL_VERSION.to_string()));
        changed = true;
    }
    if !changed {
        return None;
    }
    Some(dump_config_yaml(&Value::Mapping(upgraded)))
}

// ---------- ruamel-style YAML dump (jrnl's save_config output) ----------

/// Serializes a config value the way jrnl's `save_config` does
/// (ruamel.yaml safe dump): mapping keys sorted alphabetically at
/// every level, block style, two-space indent, one trailing newline.
/// Strings are emitted plain unless YAML would read them back as
/// another type or they start with an indicator character, in which
/// case they are single-quoted — matching the observed output for the
/// values a jrnl config can hold. (ruamel additionally folds plain
/// scalars longer than its 80-column width; config values that long
/// are not folded here.)
pub fn dump_config_yaml(value: &Value) -> String {
    let mut out = String::new();
    dump_value(value, 0, &mut out);
    out
}

fn dump_value(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Mapping(map) => {
            if map.is_empty() {
                out.push_str("{}\n");
                return;
            }
            let mut entries: Vec<(&Value, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| scalar_sort_key(a.0).cmp(&scalar_sort_key(b.0)));
            for (key, val) in entries {
                out.push_str(&"  ".repeat(indent));
                out.push_str(&dump_scalar(key));
                match val {
                    Value::Mapping(m) if !m.is_empty() => {
                        out.push_str(":\n");
                        dump_value(val, indent + 1, out);
                    }
                    Value::Sequence(seq) if !seq.is_empty() => {
                        out.push_str(":\n");
                        dump_value(val, indent + 1, out);
                    }
                    _ => {
                        out.push_str(": ");
                        out.push_str(&dump_scalar(val));
                        out.push('\n');
                    }
                }
            }
        }
        Value::Sequence(seq) => {
            for item in seq {
                out.push_str(&"  ".repeat(indent));
                match item {
                    Value::Mapping(m) if !m.is_empty() => {
                        out.push_str("-\n");
                        dump_value(item, indent + 1, out);
                    }
                    _ => {
                        out.push_str("- ");
                        out.push_str(&dump_scalar(item));
                        out.push('\n');
                    }
                }
            }
        }
        _ => {
            out.push_str(&dump_scalar(value));
            out.push('\n');
        }
    }
}

fn scalar_sort_key(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        _ => String::new(),
    }
}

fn dump_scalar(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => dump_string(s),
        Value::Mapping(_) => "{}".to_string(),
        Value::Sequence(_) => "[]".to_string(),
        Value::Tagged(t) => dump_scalar(&t.value),
    }
}

fn dump_string(s: &str) -> String {
    if needs_single_quotes(s) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        s.to_string()
    }
}

/// Whether ruamel/PyYAML would have to quote this string to keep it a
/// string (or readable at all) in plain style.
fn needs_single_quotes(s: &str) -> bool {
    if s.is_empty() || s != s.trim() {
        return true;
    }
    // Would resolve as a non-string scalar.
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "true" | "false" | "null" | "~" | "yes" | "no" | "on" | "off" | ".inf" | "-.inf"
            | ".nan"
    ) {
        return true;
    }
    if s.parse::<i64>().is_ok() || s.parse::<f64>().is_ok() {
        return true;
    }
    // Indicator characters that may not start a plain scalar.
    if let Some(first) = s.chars().next() {
        if "%#|!&*?<>@`\"',[]{}".contains(first) {
            return true;
        }
        if first == '-' && (s.len() == 1 || s[1..].starts_with(' ')) {
            return true;
        }
        if first == ':' || first == '?' {
            return true;
        }
    }
    // ": " and " #" would end the plain scalar mid-string; a trailing
    // ':' is not allowed either. Control characters never are.
    s.contains(": ")
        || s.ends_with(':')
        || s.contains(" #")
        || s.chars().any(|c| c.is_control())
}

fn parse_journals(value: &Value, config: &Config) -> Result<Vec<JournalConfig>> {
    let map = match value {
        Value::Mapping(m) => m,
        _ => bail!("'journals' must be a mapping of name to path or options"),
    };
    let mut journals = Vec::new();
    for (key, jv) in map {
        let name = match key {
            Value::String(s) => s.clone(),
            _ => bail!("journal names must be strings"),
        };
        let journal = match jv {
            // journals: { work: ~/work.txt }
            Value::String(path) => JournalConfig {
                name: name.clone(),
                path: expand_path(path),
                encrypt: config.encrypt,
                encrypt_jrnlv1: config.encrypt_jrnlv1,
                editor: None,
                template: None,
                display_format: config.display_format.clone(),
            },
            // journals: { work: { journal: ~/work.txt, encrypt: true } }
            Value::Mapping(m) => {
                let raw_path = get(m, "journal")
                    .and_then(value_to_string)
                    .with_context(|| format!("journal '{name}' has no 'journal' path"))?;
                let (encrypt, encrypt_jrnlv1) = match get(m, "encrypt") {
                    Some(v) => parse_encrypt_value(v, config.encrypt, config.encrypt_jrnlv1),
                    None => (config.encrypt, config.encrypt_jrnlv1),
                };
                JournalConfig {
                    name: name.clone(),
                    path: expand_path(&raw_path),
                    encrypt,
                    encrypt_jrnlv1,
                    editor: get(m, "editor").and_then(value_to_string),
                    template: match get(m, "template") {
                        Some(Value::Bool(false)) | None => config.template.clone(),
                        Some(v) => value_to_string(v).or_else(|| config.template.clone()),
                    },
                    display_format: get(m, "display_format")
                        .and_then(value_to_string)
                        .or_else(|| config.display_format.clone()),
                }
            }
            // Any other scalar (a number, a bool, null): jrnl does
            // not validate journal values at load time — `--list`
            // prints them and only opening the journal fails — so
            // keep the value's text form as the path instead of
            // rejecting the whole config.
            Value::Number(n) => JournalConfig {
                name: name.clone(),
                path: PathBuf::from(n.to_string()),
                encrypt: config.encrypt,
                encrypt_jrnlv1: config.encrypt_jrnlv1,
                editor: None,
                template: None,
                display_format: config.display_format.clone(),
            },
            Value::Bool(b) => JournalConfig {
                name: name.clone(),
                path: PathBuf::from(if *b { "True" } else { "False" }),
                encrypt: config.encrypt,
                encrypt_jrnlv1: config.encrypt_jrnlv1,
                editor: None,
                template: None,
                display_format: config.display_format.clone(),
            },
            Value::Null => JournalConfig {
                name: name.clone(),
                path: PathBuf::from("None"),
                encrypt: config.encrypt,
                encrypt_jrnlv1: config.encrypt_jrnlv1,
                editor: None,
                template: None,
                display_format: config.display_format.clone(),
            },
            _ => bail!("journal '{name}' must be a path string or a mapping"),
        };
        journals.push(journal);
    }
    if journals.is_empty() {
        bail!("'journals' section is empty");
    }
    Ok(journals)
}

/// Interprets an `encrypt` config value: a boolean, or the string
/// `"jrnlv1"` (jrnl's legacy-format hint, which is truthy). Returns
/// `(encrypt, jrnlv1_hint)`, falling back to the given defaults when the
/// value can't be interpreted.
fn parse_encrypt_value(v: &Value, default: bool, default_hint: bool) -> (bool, bool) {
    if let Value::String(s) = v {
        if s == "jrnlv1" {
            return (true, true);
        }
    }
    match value_to_bool(v) {
        Some(b) => (b, false),
        None => (default, default_hint),
    }
}

// ---------- config persistence (jrnl's update_config + save_config) ----------

/// How [`persist_encrypt`] chooses where to write the `encrypt` key,
/// mirroring jrnl's two update paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptPersistMode {
    /// `update_config(..., force_local=True)`: the key lands on the
    /// journal itself; a plain-string journal entry is converted to a
    /// mapping first. Used by --encrypt / --decrypt.
    ForceLocal,
    /// `apply_config_updates_in_place`: the key is updated at whichever
    /// level it already lives (journal-level if present there, else
    /// top-level). Used when a legacy journal is upgraded to v3.
    InPlace,
}

/// Writes the `encrypt` setting for one journal back to the config
/// file (`source_path`, or jrnl's default config path when the config
/// came from built-in defaults), like jrnl's `save_config`.
///
/// The file is rewritten with [`dump_config_yaml`] (the ruamel-style
/// dump jrnl's `save_config` produces, which also stamps the current
/// `version`), so comments are not preserved.
pub fn persist_encrypt(
    source_path: Option<&std::path::Path>,
    journal_name: &str,
    value: bool,
    mode: EncryptPersistMode,
) -> Result<()> {
    let target = source_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_config_path);

    let mut root: serde_yaml::Mapping = if target.exists() {
        let text = std::fs::read_to_string(&target)
            .with_context(|| format!("failed to read config file {}", target.display()))?;
        if text.trim().is_empty() {
            serde_yaml::Mapping::new()
        } else {
            match serde_yaml::from_str::<Value>(&text)
                .with_context(|| format!("failed to parse config file {}", target.display()))?
            {
                Value::Mapping(m) => m,
                Value::Null => serde_yaml::Mapping::new(),
                _ => bail!("config root must be a mapping"),
            }
        }
    } else {
        serde_yaml::Mapping::new()
    };

    let encrypt_key = Value::String("encrypt".to_string());
    let encrypt_val = Value::Bool(value);
    let journals_key = Value::String("journals".to_string());
    let name_key = Value::String(journal_name.to_string());

    let mut set_top_level = false;
    match root.get_mut(&journals_key) {
        Some(Value::Mapping(journals)) => match journals.get_mut(&name_key) {
            Some(Value::Mapping(jm)) => {
                let local = match mode {
                    EncryptPersistMode::ForceLocal => true,
                    EncryptPersistMode::InPlace => jm.contains_key(&encrypt_key),
                };
                if local {
                    jm.insert(encrypt_key.clone(), encrypt_val.clone());
                } else {
                    set_top_level = true;
                }
            }
            Some(slot @ Value::String(_)) => {
                if mode == EncryptPersistMode::ForceLocal {
                    let path = slot.clone();
                    let mut jm = serde_yaml::Mapping::new();
                    jm.insert(Value::String("journal".to_string()), path);
                    jm.insert(encrypt_key.clone(), encrypt_val.clone());
                    *slot = Value::Mapping(jm);
                } else {
                    set_top_level = true;
                }
            }
            _ => set_top_level = true,
        },
        _ => set_top_level = true,
    }
    if set_top_level {
        root.insert(encrypt_key, encrypt_val);
    }
    // jrnl's save_config always stamps the current version.
    root.insert(
        Value::String("version".to_string()),
        Value::String(JRNL_VERSION.to_string()),
    );

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
    }
    let text = dump_config_yaml(&Value::Mapping(root));
    std::fs::write(&target, text)
        .with_context(|| format!("failed to write config file {}", target.display()))?;
    Ok(())
}

// ---------- path helpers (jrnl/path.py equivalents) ----------

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("~"))
}

fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    match std::env::var(var) {
        Ok(v) if v.starts_with('/') => PathBuf::from(v),
        _ => home_dir().join(fallback),
    }
}

pub fn config_home() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

pub fn data_home() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_CONFIG_HOME/jrnl/jrnl.yaml`
pub fn default_config_path() -> PathBuf {
    config_home().join("jrnl").join(DEFAULT_CONFIG_NAME)
}

/// Candidate config paths in jrnl's search order (XDG first, then the
/// legacy `~/.jrnl_config`).
pub fn config_path_candidates() -> Vec<PathBuf> {
    vec![default_config_path(), home_dir().join(LEGACY_CONFIG_NAME)]
}

/// `$XDG_DATA_HOME/jrnl/journal.txt`
pub fn default_journal_path() -> PathBuf {
    data_home().join("jrnl").join(DEFAULT_JOURNAL_NAME)
}

/// Expand a leading `~` and `$VAR` / `${VAR}` references, like
/// `os.path.expanduser(os.path.expandvars(...))` in jrnl.
pub fn expand_path(raw: &str) -> PathBuf {
    let mut s = raw.to_string();
    if s == "~" {
        s = home_dir().to_string_lossy().into_owned();
    } else if let Some(rest) = s.strip_prefix("~/") {
        s = home_dir().join(rest).to_string_lossy().into_owned();
    }
    PathBuf::from(expand_vars(&s))
}

fn expand_vars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '$' && i + 1 < bytes.len() {
            if bytes[i + 1] == '{' {
                if let Some(end) = bytes[i + 2..].iter().position(|&c| c == '}') {
                    let name: String = bytes[i + 2..i + 2 + end].iter().collect();
                    out.push_str(&std::env::var(&name).unwrap_or_default());
                    i += 2 + end + 1;
                    continue;
                }
            } else if bytes[i + 1].is_ascii_alphanumeric() || bytes[i + 1] == '_' {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == '_') {
                    j += 1;
                }
                let name: String = bytes[i + 1..j].iter().collect();
                out.push_str(&std::env::var(&name).unwrap_or_default());
                i = j;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

// ---------- loose YAML value helpers ----------

fn get<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a Value> {
    map.get(Value::String(key.to_string()))
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn value_to_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" => Some(true),
            "false" | "no" | "off" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_i64().map(|i| i != 0),
        _ => None,
    }
}

fn value_to_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_i64().and_then(|i| u64::try_from(i).ok())),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_jrnl() {
        let c = Config::default();
        assert_eq!(c.default_hour, 9);
        assert_eq!(c.default_minute, 0);
        assert_eq!(c.timeformat, "%F %r");
        assert_eq!(c.tagsymbols, "#@");
        assert_eq!(c.linewrap, 79);
        assert_eq!(c.journals.len(), 1);
        assert_eq!(c.journals[0].name, "default");
    }

    #[test]
    fn parses_string_and_mapping_journals() {
        let yaml = r#"
editor: vim
default_hour: 8
journals:
  default: ~/journal.txt
  work:
    journal: /tmp/work.txt
    encrypt: true
"#;
        let c = Config::from_yaml_str(yaml).unwrap();
        assert_eq!(c.editor, "vim");
        assert_eq!(c.default_hour, 8);
        assert_eq!(c.journals.len(), 2);
        assert_eq!(
            c.journal("default").unwrap().path,
            home_dir().join("journal.txt")
        );
        let work = c.journal("work").unwrap();
        assert_eq!(work.path, PathBuf::from("/tmp/work.txt"));
        assert!(work.encrypt);
    }

    #[test]
    fn empty_config_uses_defaults() {
        let c = Config::from_yaml_str("").unwrap();
        assert_eq!(c.journals.len(), 1);
    }

    #[test]
    fn upgrade_fires_on_missing_keys_and_matches_ruamel_dump() {
        // A config with only journals + editor, as produced by an old
        // jrnl: every other default key is filled and the file is
        // rewritten in ruamel's sorted, single-quote-where-needed
        // style (captured from jrnl v4.6).
        let text = "journals:\n  default: /tmp/x/journal.txt\neditor: vim\n";
        let upgraded = upgrade_config_text(text).expect("upgrade should fire");
        let journal_path = default_journal_path().to_string_lossy().into_owned();
        let _ = &journal_path; // (default journal path unused: journals key present)
        let expected = "\
colors:
  body: none
  date: none
  tags: none
  title: none
default_hour: 9
default_minute: 0
editor: vim
encrypt: false
highlight: true
indent_character: '|'
journals:
  default: /tmp/x/journal.txt
linewrap: 79
tagsymbols: '#@'
template: false
timeformat: '%F %r'
version: '4.6'
";
        assert_eq!(upgraded, expected);
    }

    #[test]
    fn upgrade_fires_on_old_version_only() {
        let mut full = String::new();
        for (k, v) in [
            ("version", "'4.0'"),
            ("editor", "vim"),
            ("encrypt", "false"),
            ("template", "false"),
            ("default_hour", "9"),
            ("default_minute", "0"),
            ("timeformat", "'%F %r'"),
            ("tagsymbols", "'#@'"),
            ("highlight", "true"),
            ("linewrap", "79"),
            ("indent_character", "'|'"),
        ] {
            full.push_str(&format!("{k}: {v}\n"));
        }
        full.push_str("journals:\n  default: /tmp/x/journal.txt\n");
        full.push_str("colors:\n  body: none\n  date: none\n  tags: none\n  title: none\n");
        let upgraded = upgrade_config_text(&full).expect("version bump should fire");
        assert!(upgraded.contains("version: '4.6'\n"));
    }

    #[test]
    fn upgrade_skips_complete_current_and_json_configs() {
        let complete = "\
version: '4.6'
journals:
  default: /tmp/x/journal.txt
editor: vim
encrypt: false
template: false
default_hour: 9
default_minute: 0
timeformat: '%F %r'
tagsymbols: '#@'
highlight: true
linewrap: 79
indent_character: '|'
colors:
  body: none
  date: none
  tags: none
  title: none
";
        assert_eq!(upgrade_config_text(complete), None);
        assert_eq!(upgrade_config_text("{\"version\": \"3.0\"}"), None);
        assert_eq!(upgrade_config_text(""), None);
    }
}
