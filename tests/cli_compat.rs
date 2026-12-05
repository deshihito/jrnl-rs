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
