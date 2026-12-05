<p align="center">
<img src="assets/wordmark.svg" width="320" alt="jrnl-rs" />
</p>

<p align="center">
<a href="https://github.com/deshihito/jrnl-rs/actions/workflows/ci.yml"><img src="https://github.com/deshihito/jrnl-rs/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI" /></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-green.svg" alt="License: GPL-3.0-only" /></a>
</p>

<p align="center">
<strong>English</strong>
| <a href="README.ja.md">日本語</a>
</p>

jrnl-rs is a reimplementation of [jrnl](https://github.com/jrnl-org/jrnl) in Rust.

jrnl is a command-line journaling application that stores entries in a
plain-text file. jrnl-rs reads and writes the same file format, reads
the same YAML configuration, and accepts the same command-line flags
for the features listed below. Existing jrnl journals can be used
without conversion.

## In a Nutshell

To make a new entry, enter:

```sh
jrnl 2026-12-01 09:00: Called in sick. Used the time to clean the house and write my book.
```

`2026-12-01 09:00:` is interpreted by jrnl-rs as a timestamp.
Everything until the first sentence ending (either `.`, `?`, or `!`)
is interpreted as the title, and the rest as the body. In the journal
file, the result looks like this (with the default `timeformat`,
`"%F %r"`):

```
[2026-12-01 09:00:00 AM] Called in sick.
Used the time to clean the house and write my book.
```

Calling `jrnl` with no arguments at all composes a new entry: it
opens the configured editor, or reads the entry from the terminal
(or from standard input when piped) when no editor is set.

## Documentation

The upstream jrnl documentation at https://jrnl.sh describes the
journal format, configuration and command-line interface that jrnl-rs
shares. The compatibility scope of this reimplementation is listed
under [Compatibility](#compatibility) below; implementation notes are
in `docs/SPEC.md`.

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

- Writing entries (arguments, `date:` prefix, stdin), multiple journals.
  A bare `jrnl` invocation behaves exactly like jrnl: it composes a
  new entry in the configured editor, at the terminal prompt when no
  editor is set, or from piped stdin, and an empty pipe is jrnl's
  "No entry to save, because no text was received" error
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
- Argument parsing matches jrnl's argparse across its surface:
  unknown flags, missing option values, `--config-override` arity,
  invalid `-n` / `--format` values, ambiguous and abbreviated long
  options, clustered and attached short options (`-sn 3`, `-oFILE`),
  negative numbers, and `--` handling all produce jrnl's error
  messages with the same exit code 2; `--help` and `--version`
  print jrnl's texts. Verified against jrnl v4.6 with a 120-case
  differential probe (plus the `--list` formats), and by unit tests
  per case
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
  exists; otherwise the password is prompted on the terminal.
  Interoperability against a live Secret Service backend
  (gnome-keyring) was verified in both directions with jrnl v4.6:
  a password stored by jrnl is retrieved by jrnl-rs, and a password
  stored by jrnl-rs is retrieved by jrnl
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

Behaviour in the places where jrnl itself is nondeterministic or
crashes is reproduced as well:

- Tag order in the `json`, `xml` and `yaml` exports follows the
  iteration order of jrnl's Python `set`s, which changes between
  runs under hash randomization. jrnl-rs emulates the CPython set
  order (SipHash-1-3 and the set table algorithm), honouring
  `PYTHONHASHSEED` the way CPython does: with a fixed seed the
  export matches jrnl v4.6 byte-for-byte (verified for seeds 0, 1,
  7, 42, 999, 2024, 31337 and 123456); without one, the order
  varies per process, as jrnl's does. One sub-difference remains:
  a non-numeric or out-of-range `PYTHONHASHSEED` is a fatal error
  in CPython, while jrnl-rs falls back to a random secret
- In the `xml` export, jrnl crashes when any entry in the journal
  is starred: `AttributeError: 'bool' object has no attribute
  'replace'`, exit code 1 with jrnl's exception panel, and no
  output file. jrnl-rs reproduces the crash exactly, including
  the panel text. A split-file (`--file <directory>`) `xml`
  export crashes in jrnl for every entry (`TypeError: node
  contents must be a string`) after creating the first entry's
  file empty; jrnl-rs reproduces that too
- Date parsing matches jrnl's pipeline (dateutil, then
  parsedatetime, then jrnl's 4-week heuristic) on a 100-case
  differential probe, including dotted dates: `-3.5` (as in
  `jrnl -on -3.5`) is read as March 5, with the year chosen by
  the same next-occurrence-plus-heuristic rule jrnl applies.
  An `-on` / `-from` / `-to` value that does not parse is
  silently ignored as a filter bound, as in jrnl

## Benchmark

Median wall-clock time per invocation, 1,000-entry journal, same
machine. Full method and results: [BENCHMARK.md](BENCHMARK.md).

| Case | jrnl v4.6 (Python) | jrnl-rs |
|---|---|---|
| Display `-n 10` | 286.6 ms | 6.1 ms |
| Tag search | 314.0 ms | 9.8 ms |
| Write one entry | 328.9 ms | 5.8 ms |

Peak memory (RSS): 25,308–25,608 KiB (Python) vs 11,424–11,472 KiB
(Rust). Release binary size: 9.24 MB, single file.

Output equivalence with jrnl v4.6 was verified byte-for-byte on the
read commands listed in BENCHMARK.md, and file compatibility was
verified in both directions.

## Tests

```
cargo test
```

89 tests, including round-trip parsing tests that use jrnl's own test
journal files.

## Contributing

Issues and pull requests are accepted at
https://github.com/deshihito/jrnl-rs. Run the test suite (`cargo test`)
before submitting a change.

jrnl-rs is an independent reimplementation. The original jrnl is
developed by the jrnl contributors at
https://github.com/jrnl-org/jrnl.

## License

GPL-3.0-only, the same license as jrnl.
