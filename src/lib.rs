//! jrnl-rs: a Rust reimplementation of jrnl, the command-line journaling
//! app. Drop-in compatible with jrnl's plain-text journal format.
//!
//! The core types are [`Entry`] (one timestamped journal entry) and
//! [`Journal`] (a whole journal file, with loading, saving and filtering).

pub mod encryption;
pub mod entry;
pub mod journal;

pub use entry::{split_title, Entry, DEFAULT_TAG_SYMBOLS, TIME_FORMAT};
pub use journal::{parse_date_blob, Filter, Journal};
