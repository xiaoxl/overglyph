//! Services of the local machine, independent of the UI library:
//!
//! - [`dirs`]: where settings, data and caches go;
//! - [`files`]: writing files so that a power failure midway does no damage;
//! - [`state`]: state the app records itself (window size, recently opened files);
//! - [`journal`]: the diagnostic log and crash records.
//! - [`tools`]: where external tools are, so that the same one is always started, from the crate `consoles`;
//! - [`process`] and [`urgency`]: running external programs, from the crate `runner`;
//! - [`update`]: replacing the program with a newer version.
//!
//! Adapted from `bg_host` in bg-kit (xiaoxl/bg-kit 2d7a6c8); only the parts we need are kept.

pub mod dirs;
pub mod files;
pub mod journal;
pub mod state;
pub mod update;

pub use consoles::tools;
pub use runner::{process, urgency};
