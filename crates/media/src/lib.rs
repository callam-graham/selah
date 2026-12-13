//! Reads a media library from disk.
//!
//! The layout is Jellyfin's: names and folders identify what a file is, so a
//! library is usable without a database or a network. `docs/library-layout.md`
//! describes it for people. Nothing here writes to the library.

pub mod art;
mod chapters;
pub mod names;
pub mod probe;
pub mod scan;

pub use scan::{FileRecord, Known, Scan, ScannedItem, scan};
