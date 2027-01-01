//! Runs external programs. Depends on nothing else here, so `quicktex` can be used without the rest.
//!
//! - [`process`]: starting, waiting and cancelling;
//! - [`urgency`]: how urgent the programs used for building are.

pub mod process;
pub mod urgency;
