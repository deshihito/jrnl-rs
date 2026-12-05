// Copyright © 2012-2023 jrnl contributors (Rust port)
// License: GPL-3.0-only
//
// End-to-end checks for the bare-`jrnl` invocation, against the
// behaviour of jrnl v4.6 (verified with the reference
// implementation): with no text and no flags, jrnl is in append
// mode — it never displays entries. Piped (non-terminal) stdin is
// read as the entry text, and an empty pipe is its
// NoTextReceived error.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn jrnl_bin() -> &'static str {
    env!("CARGO_BIN_EXE_jrnl")
}

struct Sandbox {
    home: PathBuf,
    journal: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let home = std::env::temp_dir().join(format!(
            "jrnl-rs-compat-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config").join("jrnl")).unwrap();
        let journal = home.join("journal.txt");
        std::fs::write(&journal, "[2020-01-01 09:00] An existing entry.\n").unwrap();
        let config = format!(
            "editor: \"\"\nencrypt: false\njournals:\n  default: {}\ntemplate: false\ntimeformat: \"%Y-%m-%d %H:%M\"\nversion: v4.6\n",
            journal.display()
        );
        std::fs::write(home.join(".config").join("jrnl").join("jrnl.yaml"), config).unwrap();
        Sandbox { home, journal }
    }

    fn run(&self, args: &[&str], stdin_data: &str) -> (i32, String, String) {
        let mut child = Command::new(jrnl_bin())
            .args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("TERM", "dumb")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(stdin_data.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn journal_contents(&self) -> String {
        std::fs::read_to_string(&self.journal).unwrap()
    }

    fn set_journal(&self, contents: &str) {
        std::fs::write(&self.journal, contents).unwrap();
    }

    fn run_env(
        &self,
        args: &[&str],
        stdin_data: &str,
        envs: &[(&str, &str)],
    ) -> (i32, String, String) {
        let mut cmd = Command::new(jrnl_bin());
        cmd.args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("TERM", "dumb")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(stdin_data.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn bare_jrnl_with_empty_pipe_is_no_text_received() {
    let sb = Sandbox::new("bare-empty");
    let (code, _stdout, stderr) = sb.run(&[], "");
    assert_eq!(code, 1);
    assert!(
        stderr.contains("No entry to save, because no text was received"),
        "stderr was: {stderr}"
    );
    // And the existing entry was not displayed anywhere.
    assert!(!stderr.contains("An existing entry"));
    assert_eq!(
        sb.journal_contents(),
        "[2020-01-01 09:00] An existing entry.\n"
    );
}

#[test]
fn bare_jrnl_with_piped_text_writes_an_entry() {
    let sb = Sandbox::new("bare-pipe");
    let (code, _stdout, _stderr) = sb.run(&[], "A piped entry. With a body.");
    assert_eq!(code, 0);
    let contents = sb.journal_contents();
    assert!(contents.contains("An existing entry."));
    // The entry's title/body split puts the body on its own line.
    assert!(contents.contains("A piped entry."));
    assert!(contents.contains("With a body."));
}

#[test]
fn list_output_matches_jrnl_format() {
    let sb = Sandbox::new("list");
    let (code, stdout, _stderr) = sb.run(&["--list"], "");
    assert_eq!(code, 0);
    let expected = format!(
        "Journals defined in config ({})\n * default -> {}\n\n",
        sb.home
            .join(".config")
            .join("jrnl")
            .join("jrnl.yaml")
            .display(),
        sb.journal.display()
    );
    assert_eq!(stdout, expected);
    let (code, stdout, _stderr) = sb.run(&["--list", "--format", "json"], "");
    assert_eq!(code, 0);
    let expected = format!(
        "{{\"config_path\": \"{}\", \"journals\": {{\"default\": \"{}\"}}}}\n",
        sb.home
            .join(".config")
            .join("jrnl")
            .join("jrnl.yaml")
            .display(),
        sb.journal.display()
    );
    assert_eq!(stdout, expected);
    let _ = Path::new(jrnl_bin());
}

/// jrnl v4.6's generic exception panel for the XML crash, as
/// recorded from the reference implementation (the box is 56
/// columns wide at the default piped console).
fn jrnl_error_panel(exc: &str, message: &str) -> String {
    format!(
        "┏━ Error ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓\n\
         ┃  {exc:<50}  ┃\n\
         ┃  {message:<50}  ┃\n\
         ┃                                                      ┃\n\
         ┃  This is probably a bug. Please file an issue at:    ┃\n\
         ┃  https://github.com/jrnl-org/jrnl/issues/new/choose  ┃\n\
         ┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛"
    )
}

#[test]
fn xml_journal_with_starred_entry_crashes_like_jrnl() {
    let sb = Sandbox::new("xml-starred");
    sb.set_journal("[2020-01-01 09:00] Plain entry @alpha.\n[2020-01-03 09:00] Starred entry *\n");
    let (code, stdout, stderr) = sb.run(&["--export", "xml"], "");
    // jrnl dies on the starred entry: exit 1, nothing on stdout,
    // the exception panel on stderr after the entries-found panel.
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert!(
        stderr.contains(&jrnl_error_panel(
            "AttributeError",
            "'bool' object has no attribute 'replace'"
        )),
        "stderr was: {stderr}"
    );
}

#[test]
fn xml_split_export_crashes_like_jrnl_leaving_one_empty_file() {
    let sb = Sandbox::new("xml-split");
    let dir = sb.home.join("out");
    std::fs::create_dir_all(&dir).unwrap();
    let (code, _stdout, stderr) = sb.run(&["--export", "xml", "--file", dir.to_str().unwrap()], "");
    // jrnl's per-entry XML export always crashes (TypeError), but
    // only after opening the first entry's file.
    assert_eq!(code, 1);
    assert!(
        stderr.contains(&jrnl_error_panel("TypeError", "node contents must be a string")),
        "stderr was: {stderr}"
    );
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "files: {files:?}");
    assert_eq!(std::fs::metadata(&files[0]).unwrap().len(), 0);
    assert!(files[0].to_str().unwrap().ends_with(".xml"));
}

#[test]
fn json_export_tag_order_matches_jrnl_with_fixed_hash_seed() {
    let sb = Sandbox::new("json-seed");
    sb.set_journal(
        "[2020-01-01 09:00] First entry @alpha @beta @gamma @delta @epsilon @zeta @eta @theta.\n| Body one.\n",
    );
    let (code, stdout, _stderr) = sb.run_env(
        &["--export", "json"],
        "",
        &[("PYTHONHASHSEED", "999")],
    );
    assert_eq!(code, 0);
    // Entry tags: CPython set order at seed 999, as jrnl v4.6 emits.
    let entry_pos: Vec<usize> = [
        "@epsilon", "@theta", "@delta", "@eta", "@beta", "@zeta", "@alpha", "@gamma",
    ]
    .iter()
    .map(|t| stdout.rfind(&format!("\"{t}\"")).unwrap())
    .collect();
    let mut sorted = entry_pos.clone();
    sorted.sort_unstable();
    assert_eq!(entry_pos, sorted, "entry tag order wrong: {stdout}");
    // Top-level tags object: get_tags_count set order at seed 999.
    let top_pos: Vec<usize> = [
        "@delta", "@beta", "@gamma", "@zeta", "@theta", "@alpha", "@epsilon", "@eta",
    ]
    .iter()
    .map(|t| stdout.find(&format!("\"{t}\"")).unwrap())
    .collect();
    let mut sorted = top_pos.clone();
    sorted.sort_unstable();
    assert_eq!(top_pos, sorted, "top-level tag order wrong: {stdout}");
}

#[test]
fn on_dotted_date_and_unparseable_date_match_jrnl() {
    let sb = Sandbox::new("on-dotted");
    sb.set_journal(
        "[2026-03-05 09:00] Past march entry @future.\n[2027-03-05 09:00] Future entry @future.\n",
    );
    // "-3.5" is jrnl's March 5 (parsedatetime reads the dotted
    // form, the 4-week heuristic picks the year): exactly one of
    // the two March entries is shown, with no parse error.
    let (code, stdout, _stderr) = sb.run(&["-on", "-3.5"], "");
    assert_eq!(code, 0);
    assert!(stdout.contains("march entry") || stdout.contains("Future entry"));
    assert!(
        !(stdout.contains("Past march entry") && stdout.contains("Future entry")),
        "expected exactly one entry: {stdout}"
    );
    // An unparseable -on value is silently ignored by jrnl's
    // filter (both entries shown), not an error.
    let (code, stdout, _stderr) = sb.run(&["-on", "garbage"], "");
    assert_eq!(code, 0);
    assert!(stdout.contains("Past march entry"));
    assert!(stdout.contains("Future entry"));
}
