# jrnl-rs

A reimplementation of [jrnl](https://github.com/jrnl-org/jrnl) in Rust.

jrnl is a command-line journaling application that stores entries in a
plain-text file. jrnl-rs reads and writes the same file format, reads
the same YAML configuration, and accepts the same command-line flags
for the features listed below. Existing jrnl journals can be used
without conversion.

## Install

Requires a Rust toolchain.

```
cargo build --release
# binary: target/release/jrnl
```

Or:

```
cargo install --path .
```

## Usage

```
jrnl Wrote an entry today. @tag
jrnl -n 10
jrnl @tag
jrnl -from 2026-01-01 -to 2026-01-31
jrnl --tags
```

Configuration is read from the same locations as jrnl:
`$XDG_CONFIG_HOME/jrnl/jrnl.yaml`, falling back to `~/.jrnl_config`.
Multiple journals (`journals:` in the config) and per-journal overrides
are supported.

## Compatibility

Implemented:

- Writing entries (arguments, `date:` prefix, stdin), multiple journals
- Display: `-n`, `--short`, pretty format identical to jrnl's output
- Filters: `-on`, `-from` / `-to`, `-month` / `-day` / `-year`,
  `-today-in-history`, tag search, `-contains`, `-and`, `-not`,
  `-starred`, `-tagged`
- Editing: `--edit`, `--delete`, `--change-time`, `--template`, and
  opening the configured editor when no entry text is given
- Export formats (`--format`, also via the config's `display_format`):
  boxed, calendar, dates, fancy, heatmap, json, markdown, md, pretty,
  short, tags, text, txt, xml, yaml. `--file` writes to a single file
  or, given a directory, one file per entry
- Dates: natural-language input such as `last monday`, `3 days ago`,
  or `jan 12` is parsed the way jrnl parses it
- `--tags`, `--list`, `--diagnostic`, `--config-override`
- Automatic config-file upgrade: a config missing default keys (or
  with an older `version`) is completed and rewritten on load, with
  jrnl's "Configuration updated" notice
- Argument errors match jrnl's argparse for the common cases
  (unknown flags, missing option values, `--config-override` arity,
  invalid `-n` / `--format` values, ambiguous abbreviations), with
  the same exit code 2; `--help` and `--version` print jrnl's texts
- The `calendar` / `heatmap` export follows the width and colour
  support of the terminal, like jrnl's rich console (80 columns and
  no colour when piped)
- Journal file format, including timestamps written with the configured
  `timeformat` (default `"%F %r"`)
- Encrypted journals: jrnl v3 format is read and written; legacy v1 and
  v2 files are read and upgraded to v3 on the next save. `--encrypt`
  and `--decrypt` are supported. Passwords are taken from the OS
  keyring when one is available (service `jrnl`, username = the journal
  name), storing a new password is offered the way jrnl offers it, and
  jrnl's "Keyring backend not found" panel is shown when no backend
  exists; otherwise the password is prompted on the terminal
- `--import` merges entries from another jrnl file (`--file`, or stdin),
  skipping duplicates, as in jrnl
- Folder-format journals: a directory of `YYYY/MM/DD.txt` files is
  read and written as one journal. The folder layout determines each
  entry's date, and on save only the dates of changed entries are
  rewritten, as in jrnl
- DayOne-format journals: `.dayone` packages (XML plist `.doentry`
  files) are read and written, including UUIDs, time zones, tags,
  starred flags and Creator attributes. On save only changed entries'
  files are rewritten, and deleted entries' files are removed.
  The format is detected from the journal path the same way jrnl
  detects it. Folder and DayOne journals cannot be encrypted

Not implemented, or intentionally different:

- Keyring interoperability with a real keyring backend is unverified:
  the implementation and the service/username coordinates match
  jrnl's, and the no-backend behaviour (the warning panel above) was
  verified against jrnl, but this environment has no Secret Service
  daemon, so an actual store/retrieve round trip against a live
  backend has not been tested
- A few places where jrnl v4.6 itself errors are not reproduced:
  for example `--delete` on a DayOne journal and the `xml` export
  (jrnl crashes on the latter; jrnl-rs writes the intended output)
- In the `json` export, jrnl emits tags in an order that changes
  between runs; jrnl-rs uses a fixed order. The content is the same
- Running `jrnl` with no arguments at all shows recent entries;
  jrnl opens the editor in that case
- Argument parse errors are matched for the common cases listed
  above; cases outside that coverage (for example clustered short
  flags) can still differ in wording

## Benchmark

Median wall-clock time per invocation, 1,000-entry journal, same
machine. Full method and results: [BENCHMARK.md](BENCHMARK.md).

| Case | jrnl v4.6 (Python) | jrnl-rs |
|---|---|---|
| Display `-n 10` | 274.2 ms | 5.5 ms |
| Tag search | 324.4 ms | 8.9 ms |
| Write one entry | 330.4 ms | 5.4 ms |

Peak memory (RSS) for display: 25,328 KiB (Python) vs 11,416 KiB
(Rust). Release binary size: 9.24 MB, single file.

Output equivalence with jrnl v4.6 was verified byte-for-byte on the
read commands listed in BENCHMARK.md, and file compatibility was
verified in both directions.

## Tests

```
cargo test
```

82 tests, including round-trip parsing tests that use jrnl's own test
journal files.

## License

GPL-3.0-only, the same license as jrnl.
