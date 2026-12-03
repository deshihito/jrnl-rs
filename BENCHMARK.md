# Benchmark

Comparison between jrnl v4.6 (Python, installed with pip) and jrnl-rs
(release build), measured on the same machine and the same journal file.

## Method

- Journal: 1,000 entries generated in jrnl plain-text format, spanning
  about 3 years, 8 tags in rotation, Japanese text bodies.
- Each case: 3 warmup runs, then 30 measured runs. Reported values are
  medians of wall-clock time per invocation.
- Memory: peak RSS of the child process (`resource` module, `ru_maxrss`),
  median of 5 runs.
- Environment: Linux (x86_64), Python 3.12.3, Rust stable release build
  (`opt-level = 3`).

## Results

| Case | jrnl v4.6 (Python) | jrnl-rs (Rust) | Ratio |
|---|---|---|---|
| Display `-n 10` | 274.2 ms | 5.5 ms | 49.4x |
| Tag search `@rust` | 324.4 ms | 8.9 ms | 36.3x |
| `--tags` summary | 286.7 ms | 6.9 ms | 41.8x |
| Full-text search `-contains` | 411.4 ms | 8.9 ms | 46.2x |
| Write one entry | 330.4 ms | 5.4 ms | 61.2x |

| Memory (peak RSS) | jrnl v4.6 | jrnl-rs |
|---|---|---|
| Display `-n 10` | 25,328 KiB | 11,416 KiB |
| Tag search `@rust` | 25,732 KiB | 11,396 KiB |

| Size | |
|---|---|
| jrnl-rs release binary | 1.87 MB (single file, no runtime) |
| jrnl v4.6 installed size | 55 MB (site-packages, excluding the Python interpreter) |

## Output equivalence

On an identical read-only journal file, stdout was byte-identical
between jrnl v4.6 and jrnl-rs for: `-n 10`, full display of all 1,000
entries (135,881 bytes), `--short -n 37`, `@rust`, `-contains`, date
range filters, multi-tag search, and `--tags`.

Cross-compatibility was also verified in both directions: jrnl-rs reads
a journal file written by jrnl v4.6 (including `%F %r` timestamps), and
jrnl v4.6 reads a file appended to by jrnl-rs (all 1,034 entries
recognized).
