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
- `--tags`, `--list`, `--diagnostic`, `--config-override`
- Journal file format, including timestamps written with the configured
  `timeformat` (default `"%F %r"`)
- Encrypted journals: jrnl v3 format is read and written; legacy v1 and
  v2 files are read and upgraded to v3 on the next save. `--encrypt`
  and `--decrypt` are supported. Passwords are prompted on the terminal
  and are not stored (jrnl's keyring integration is not implemented)

Not implemented. These exit with a `not yet implemented` message:

- `--import`
- Export formats other than pretty / short / tags
- `--edit`, `--delete`, `--change-time`, `--template`
- Natural-language dates (e.g. `last monday`)
- Opening `$EDITOR` when no entry text is given

## Benchmark

Median wall-clock time per invocation, 1,000-entry journal, same
machine. Full method and results: [BENCHMARK.md](BENCHMARK.md).

| Case | jrnl v4.6 (Python) | jrnl-rs |
|---|---|---|
| Display `-n 10` | 274.2 ms | 5.5 ms |
| Tag search | 324.4 ms | 8.9 ms |
| Write one entry | 330.4 ms | 5.4 ms |

Peak memory (RSS) for display: 25,328 KiB (Python) vs 11,416 KiB
(Rust). Release binary size: 1.87 MB, single file.

Output equivalence with jrnl v4.6 was verified byte-for-byte on the
read commands listed in BENCHMARK.md, and file compatibility was
verified in both directions.

## Tests

```
cargo test
```

38 tests, including round-trip parsing tests that use jrnl's own test
journal files.

## License

GPL-3.0-only, the same license as jrnl.
