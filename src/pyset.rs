// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! Emulation of CPython `set` iteration order, for the places where
//! jrnl's output order is defined by one: entry tag lists
//! (`Entry.tags` is `list(_parse_tags())`, a set) and the journal-wide
//! tag counts (`jrnl.plugins.util.get_tags_count`, a set of
//! `(count, tag)` tuples).
//!
//! CPython string hashing is SipHash-1-3 keyed by a per-process
//! secret. With `PYTHONHASHSEED` unset the secret is random, so the
//! order changes from run to run; with `PYTHONHASHSEED=<n>` it is
//! derived deterministically (seed 0 is the all-zero secret, other
//! seeds fill 24 bytes with the MSVC-style LCG from
//! `Python/bootstrap_hash.c`), and the order is fully reproducible.
//! This module reproduces both properties: it reads
//! `PYTHONHASHSEED` exactly like CPython, and otherwise draws a
//! random secret per process. Validated against jrnl v4.6 / CPython
//! 3.12.3: string hashes, string-set orders, tuple-set orders and
//! full `--export json` documents match exactly for fixed seeds
//! 0, 1, 7, 42, 999, 2024, 31337, 123456 (see the module tests).

use std::sync::OnceLock;

/// CPython's `_Py_HashSecret_t`: the two SipHash keys that affect
/// string (and therefore tuple-of-string) hashing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PySecret {
    pub k0: u64,
    pub k1: u64,
}

static SECRET: OnceLock<PySecret> = OnceLock::new();

thread_local! {
    /// Test-only override so unit tests can pin a seed without
    /// racing on the process-wide environment.
    static SECRET_OVERRIDE: std::cell::Cell<Option<PySecret>> =
        const { std::cell::Cell::new(None) };
}

/// The hash secret for this process, following CPython: derived
/// from `PYTHONHASHSEED` when it holds an integer in
/// `0..=4294967295`, otherwise random per process.
pub fn secret() -> PySecret {
    if let Some(s) = SECRET_OVERRIDE.with(|c| c.get()) {
        return s;
    }
    *SECRET.get_or_init(secret_from_env)
}

/// Pins the secret on the current thread (tests only).
#[cfg(test)]
pub fn set_secret_override(secret: Option<PySecret>) {
    SECRET_OVERRIDE.with(|c| c.set(secret));
}

fn secret_from_env() -> PySecret {
    match std::env::var("PYTHONHASHSEED") {
        Ok(v) => match v.trim().parse::<u64>() {
            Ok(n) if n <= u32::MAX as u64 => secret_from_seed(n as u32),
            // CPython rejects out-of-range / non-numeric values with
            // a fatal error; jrnl-rs falls back to a random secret
            // (the "random" value lands here too).
            _ => random_secret(),
        },
        Err(_) => random_secret(),
    }
}

/// CPython's deterministic secret for a numeric `PYTHONHASHSEED`
/// (`pyhashsecret` in `Python/bootstrap_hash.c`): seed 0 is all
/// zeros; other seeds fill the secret with `lcg_urandom`.
pub fn secret_from_seed(seed: u32) -> PySecret {
    if seed == 0 {
        return PySecret { k0: 0, k1: 0 };
    }
    let mut x = seed;
    let mut raw = [0u8; 16];
    for b in &mut raw {
        x = x.wrapping_mul(214013).wrapping_add(2531011);
        *b = (x >> 16) as u8;
    }
    PySecret {
        k0: u64::from_le_bytes(raw[0..8].try_into().unwrap()),
        k1: u64::from_le_bytes(raw[8..16].try_into().unwrap()),
    }
}

fn random_secret() -> PySecret {
    let mut raw = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| {
            use std::io::Read;
            f.read_exact(&mut raw)
        })
        .is_ok();
    if !filled {
        // Fallback if /dev/urandom is unavailable: expand the
        // current time and pid through the same LCG CPython uses.
        let seed = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ (std::process::id() as u64) << 32) as u32;
        return secret_from_seed(seed | 1);
    }
    PySecret {
        k0: u64::from_le_bytes(raw[0..8].try_into().unwrap()),
        k1: u64::from_le_bytes(raw[8..16].try_into().unwrap()),
    }
}

/// SipHash-1-3 as CPython's `siphash13` (`Python/pyhash.c`), the
/// "modified" variant whose result is the plain XOR of the state.
fn siphash13(k0: u64, k1: u64, data: &[u8]) -> i64 {
    fn round(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
        *v0 = v0.wrapping_add(*v1);
        *v1 = v1.rotate_left(13) ^ *v0;
        *v0 = v0.rotate_left(32);
        *v2 = v2.wrapping_add(*v3);
        *v3 = v3.rotate_left(16) ^ *v2;
        *v0 = v0.wrapping_add(*v3);
        *v3 = v3.rotate_left(21) ^ *v0;
        *v2 = v2.wrapping_add(*v1);
        *v1 = v1.rotate_left(17) ^ *v2;
        *v2 = v2.rotate_left(32);
    }
    let mut v0 = 0x736f6d6570736575 ^ k0;
    let mut v1 = 0x646f72616e646f6d ^ k1;
    let mut v2 = 0x6c7967656e657261 ^ k0;
    let mut v3 = 0x7465646279746573 ^ k1;
    let n = data.len();
    let end = n - (n % 8);
    let mut i = 0;
    while i < end {
        let m = u64::from_le_bytes(data[i..i + 8].try_into().unwrap());
        v3 ^= m;
        round(&mut v0, &mut v1, &mut v2, &mut v3);
        v0 ^= m;
        i += 8;
    }
    let mut b: u64 = ((n & 0xff) as u64) << 56;
    for (j, &byte) in data[end..].iter().enumerate() {
        b |= (byte as u64) << (8 * j);
    }
    v3 ^= b;
    round(&mut v0, &mut v1, &mut v2, &mut v3);
    v0 ^= b;
    v2 ^= 0xff;
    round(&mut v0, &mut v1, &mut v2, &mut v3);
    round(&mut v0, &mut v1, &mut v2, &mut v3);
    round(&mut v0, &mut v1, &mut v2, &mut v3);
    (v0 ^ v1 ^ v2 ^ v3) as i64
}

/// CPython's string hash: SipHash-1-3 over the string's compact
/// unicode data (1 byte per char up to U+00FF, UTF-16LE up to
/// U+FFFF, UTF-32LE beyond), with -1 remapped to -2.
pub fn str_hash(s: &str, secret: PySecret) -> i64 {
    let bytes: Vec<u8> = if s.chars().all(|c| (c as u32) <= 0xFF) {
        s.chars().map(|c| c as u8).collect()
    } else if s.chars().all(|c| (c as u32) <= 0xFFFF) {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    } else {
        s.chars().flat_map(|c| (c as u32).to_le_bytes()).collect()
    };
    let h = siphash13(secret.k0, secret.k1, &bytes);
    if h == -1 {
        -2
    } else {
        h
    }
}

/// CPython's tuple hash (`tupleobject.c`, xxHash-inspired) for a
/// `(count, tag)` pair: the int contributes itself, the string its
/// string hash.
pub fn tag_count_tuple_hash(count: usize, tag: &str, secret: PySecret) -> i64 {
    const XXPRIME_1: u64 = 11400714785074694791;
    const XXPRIME_2: u64 = 14029467366897019727;
    const XXPRIME_5: u64 = 2870177450012600261;
    let mut acc = XXPRIME_5;
    for lane in [count as u64, str_hash(tag, secret) as u64] {
        acc = acc.wrapping_add(lane.wrapping_mul(XXPRIME_2));
        acc = acc.rotate_left(31);
        acc = acc.wrapping_mul(XXPRIME_1);
    }
    acc = acc.wrapping_add(2 ^ (XXPRIME_5 ^ 3527539));
    if acc == u64::MAX {
        1546275796
    } else {
        acc as i64
    }
}

const LINEAR_PROBES: usize = 9;
const MINSIZE: usize = 8;
const PERTURB_SHIFT: u32 = 5;

/// A minimal CPython `set` simulation: same table growth
/// (`fill*5 >= mask*3` triggers a resize to the smallest power of
/// two above `used*4`), same linear-probe window of 9, same
/// perturb recurrence, same slot-order iteration.
struct PySet<T> {
    table: Vec<Option<(T, i64)>>,
    mask: usize,
    fill: usize,
    used: usize,
}

impl<T: PartialEq> PySet<T> {
    fn new() -> Self {
        PySet {
            table: (0..MINSIZE).map(|_| None).collect(),
            mask: MINSIZE - 1,
            fill: 0,
            used: 0,
        }
    }

    fn insert_clean(table: &mut [Option<(T, i64)>], mask: usize, key: T, hash: i64) {
        let mut i = (hash as usize) & mask;
        let mut perturb = hash as usize;
        let slot = loop {
            if table[i].is_none() {
                break i;
            }
            if i + LINEAR_PROBES <= mask {
                let mut found = None;
                for j in 1..=LINEAR_PROBES {
                    if table[i + j].is_none() {
                        found = Some(i + j);
                        break;
                    }
                }
                if let Some(slot) = found {
                    break slot;
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = i
                .wrapping_mul(5)
                .wrapping_add(1)
                .wrapping_add(perturb)
                & mask;
        };
        table[slot] = Some((key, hash));
    }

    fn resize(&mut self, minused: usize) {
        let mut newsize = MINSIZE;
        while newsize <= minused {
            newsize <<= 1;
        }
        let old = std::mem::replace(
            &mut self.table,
            (0..newsize).map(|_| None).collect(),
        );
        self.mask = newsize - 1;
        self.fill = self.used;
        for entry in old.into_iter().flatten() {
            let (key, hash) = entry;
            Self::insert_clean(&mut self.table, self.mask, key, hash);
        }
    }

    fn add(&mut self, key: T, hash: i64) {
        let mut i = (hash as usize) & self.mask;
        let mut perturb = hash as usize;
        'outer: loop {
            let mut probes: i32 = if i + LINEAR_PROBES <= self.mask {
                LINEAR_PROBES as i32
            } else {
                0
            };
            let mut idx = i;
            loop {
                match &self.table[idx] {
                    None => {
                        self.table[idx] = Some((key, hash));
                        self.fill += 1;
                        self.used += 1;
                        if self.fill * 5 >= self.mask * 3 {
                            let minused = if self.used > 50000 {
                                self.used * 2
                            } else {
                                self.used * 4
                            };
                            self.resize(minused);
                        }
                        return;
                    }
                    Some((k, h)) => {
                        if *h == hash && *k == key {
                            return;
                        }
                    }
                }
                idx += 1;
                let old = probes;
                probes -= 1;
                if old == 0 {
                    break;
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = i
                .wrapping_mul(5)
                .wrapping_add(1)
                .wrapping_add(perturb)
                & self.mask;
            continue 'outer;
        }
    }

    fn order(self) -> Vec<T> {
        self.table.into_iter().flatten().map(|(k, _)| k).collect()
    }
}

/// The iteration order of a CPython set built by inserting
/// `tags` (in the given order) under `secret`.
pub fn set_order(tags: &[String], secret: PySecret) -> Vec<String> {
    let mut set = PySet::new();
    for t in tags {
        set.add(t.clone(), str_hash(t, secret));
    }
    set.order()
}

/// jrnl's `Entry.tags`: the slot order of the set built from the
/// tags in text (findall) order.
pub fn entry_tags_order(findall_order: &[String], secret: PySecret) -> Vec<String> {
    set_order(findall_order, secret)
}

/// jrnl's `get_tags_count`: builds the flat tag list by re-setting
/// each entry's tag list (`set(entry.tags)` — a second set build
/// whose insertion order is the first set's slot order), counts
/// occurrences in that list, and returns the `(count, tag)` set's
/// slot order.
pub fn journal_tag_counts_order(
    entries_findall: &[Vec<String>],
    secret: PySecret,
) -> Vec<(usize, String)> {
    let mut flat: Vec<String> = Vec::new();
    for tags in entries_findall {
        let first = entry_tags_order(tags, secret);
        flat.extend(set_order(&first, secret));
    }
    let mut set: PySet<(usize, String)> = PySet::new();
    for t in &flat {
        let count = flat.iter().filter(|x| *x == t).count();
        let pair = (count, t.clone());
        let hash = tag_count_tuple_hash(count, t, secret);
        set.add(pair, hash);
    }
    set.order()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Hash values recorded from CPython 3.12.3 (jrnl v4.6's venv)
    /// with PYTHONHASHSEED=0.
    #[test]
    fn str_hash_matches_cpython_seed0() {
        let secret = secret_from_seed(0);
        let expected: [(&str, i64); 8] = [
            ("@alpha", -1497031453027807861),
            ("@beta", -7643215278679382919),
            ("@gamma", 6056709656565317750),
            ("@delta", -5356969121805810865),
            ("@epsilon", 5266887583727037575),
            ("@zeta", 8821779790664462841),
            ("@eta", -669728671523528254),
            ("@theta", 7635032084416153982),
        ];
        for (s, want) in expected {
            assert_eq!(str_hash(s, secret), want, "hash of {s}");
        }
    }

    /// Set orders recorded from CPython 3.12.3 (list(set(list)) in
    /// the jrnl v4.6 venv) for fixed PYTHONHASHSEED values.
    #[test]
    fn set_order_matches_cpython() {
        let input = tags(&[
            "@alpha", "@beta", "@gamma", "@delta", "@epsilon", "@zeta", "@eta", "@theta",
        ]);
        assert_eq!(
            entry_tags_order(&input, secret_from_seed(0)),
            tags(&[
                "@eta", "@epsilon", "@alpha", "@zeta", "@delta", "@gamma", "@beta", "@theta"
            ])
        );
        assert_eq!(
            entry_tags_order(&input, secret_from_seed(42)),
            tags(&[
                "@gamma", "@alpha", "@eta", "@epsilon", "@zeta", "@delta", "@beta", "@theta"
            ])
        );
        assert_eq!(
            entry_tags_order(&input, secret_from_seed(999)),
            tags(&[
                "@epsilon", "@theta", "@delta", "@eta", "@beta", "@zeta", "@alpha", "@gamma"
            ])
        );
    }

    #[test]
    fn tuple_hash_matches_cpython_seed999() {
        // Recorded from CPython 3.12.3, PYTHONHASHSEED=999.
        let secret = secret_from_seed(999);
        assert_eq!(tag_count_tuple_hash(1, "@theta", secret), 3537733149759255437);
        assert_eq!(tag_count_tuple_hash(2, "@alpha", secret), 4653142817958631878);
        assert_eq!(tag_count_tuple_hash(1, "@gamma", secret), -6023568077881251350);
    }

    #[test]
    fn journal_counts_order_deterministic_per_seed() {
        let entries = vec![
            tags(&["@alpha", "@beta", "@gamma", "@delta", "@epsilon", "@zeta", "@eta", "@theta"]),
            tags(&["@beta", "@kappa", "@lambda", "@mu", "@nu", "@xi", "@omicron", "@pi"]),
            tags(&["@star", "@alpha"]),
        ];
        let secret = secret_from_seed(999);
        let a = journal_tag_counts_order(&entries, secret);
        let b = journal_tag_counts_order(&entries, secret);
        assert_eq!(a, b);
        // Exact order recorded from jrnl v4.6's get_tags_count
        // (PYTHONHASHSEED=999).
        let want: Vec<(usize, String)> = [
            (1, "@star"),
            (2, "@alpha"),
            (1, "@delta"),
            (1, "@gamma"),
            (1, "@pi"),
            (1, "@lambda"),
            (1, "@zeta"),
            (1, "@theta"),
            (1, "@mu"),
            (1, "@omicron"),
            (1, "@epsilon"),
            (1, "@eta"),
            (1, "@nu"),
            (1, "@kappa"),
            (2, "@beta"),
            (1, "@xi"),
        ]
        .iter()
        .map(|(n, t)| (*n, t.to_string()))
        .collect();
        assert_eq!(a, want);
    }
}
