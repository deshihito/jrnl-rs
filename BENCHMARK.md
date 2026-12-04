# Benchmark

Comparison between jrnl v4.6 (Python, installed with pip) and jrnl-rs
(release build), measured on the same machine and the same journal file.

## Method

- Journal: 1,000 entries generated in jrnl plain-text format, spanning
  about 3 years, 8 tags in rotation, Japanese text bodies.
- Each case: 3 warmup runs, then 30 measured runs. The Python and Rust
  invocations were interleaved (alternating within each case) so that
  machine drift affects both equally. Reported values are medians of
  wall-clock time per invocation.
- Memory: peak RSS of the child process (`resource` module, `ru_maxrss`),
  median of 5 runs.
- Environment: Linux (x86_64), Python 3.12.3, Rust stable release build
  (`opt-level = 3`), jrnl-rs at commit `2cec32f`.

## Results

| Case | jrnl v4.6 (Python) | jrnl-rs (Rust) | Ratio |
|---|---|---|---|
| Display `-n 10` | 286.6 ms | 6.1 ms | 47.3x |
| Tag search `@rust` | 314.0 ms | 9.8 ms | 32.1x |
| `--tags` summary | 295.2 ms | 8.0 ms | 37.1x |
| Full-text search `-contains` | 393.3 ms | 10.5 ms | 37.6x |
| Write one entry | 328.9 ms | 5.8 ms | 56.6x |

| Memory (peak RSS) | jrnl v4.6 | jrnl-rs |
|---|---|---|
| Display `-n 10` / tag search `@rust` | 25,308–25,608 KiB | 11,424–11,472 KiB |

| Size | |
|---|---|
| jrnl-rs release binary | 9.24 MB (9,245,056 bytes, single file, no runtime) |
| jrnl v4.6 installed size | 37.0 MB (jrnl and its dependencies in site-packages, excluding pip and the Python interpreter) |

## Output equivalence

On an identical read-only journal file, stdout was byte-identical
between jrnl v4.6 and jrnl-rs for: `-n 10`, full display of all 1,000
entries (135,881 bytes), `--short -n 37`, `@rust`, `-contains`, date
range filters, multi-tag search, and `--tags`.

Cross-compatibility was also verified in both directions: jrnl-rs reads
a journal file written by jrnl v4.6 (including `%F %r` timestamps), and
jrnl v4.6 reads a file appended to by jrnl-rs (all 1,034 entries
recognized).
