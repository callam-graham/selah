//! The apps' audio engine.
//!
//! The original file is fetched from the server, decoded in Rust, and handed to
//! the device at its own rate and depth. Between the file and the device:
//!
//! - [`source`] reads the file over HTTP, with range requests for seeking;
//! - [`decode`] turns it into samples (symphonia, and [`opus`] for Opus);
//! - [`process`] changes them only where it must, and says what it did;
//! - [`output`] chooses the device's format and feeds it from a lock-free ring;
//! - [`engine`] is the queue: gapless playback, seeking, pausing.
//!
//! Samples travel as `f64` in -1..1. Every 8 to 32-bit integer sample and every
//! `f32` is exact in an `f64`, so a file that needs no processing arrives at the
//! device with the bits it left the file with. The tests check that.

pub mod decode;
pub mod engine;
pub mod opus;
pub mod output;
pub mod process;
pub mod source;

pub use engine::Engine;
pub use output::devices;
