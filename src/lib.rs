//! jrnl-rs: a Rust reimplementation of jrnl, the command-line journaling
//! app. Drop-in compatible with jrnl's plain-text journal format.
//!
//! The core types are [`Entry`] (one timestamped journal entry) and
//! [`Journal`] (a whole journal file, with loading, saving and filtering).

pub mod calendar;
pub mod encryption;
pub mod keyring;
pub mod entry;
pub mod export;
pub mod formats;
pub mod journal;
pub mod pyset;
pub mod timeparse;

pub use entry::{split_title, CreatorInfo, Entry, DEFAULT_TAG_SYMBOLS, TIME_FORMAT};
pub use formats::JournalKind;
pub use journal::{parse_date_blob, Filter, Journal};
