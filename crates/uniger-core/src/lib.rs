//! Everything Uniger does, without the window.
//!
//! The game folder is only ever changed by [`deploy`], which adds files, and
//! [`holding`], which moves them out. Saves are only changed by [`saves`]. Those
//! modules hold the safety rules.

pub mod archive;
pub mod deploy;
pub mod fsutil;
pub mod games;
pub mod gist;
pub mod holding;
pub mod installed;
pub mod launch;
pub mod manager;
pub mod me3;
pub mod nexus;
pub mod r2modman;
pub mod ror2;
pub mod saves;
pub mod settings;
pub mod souls;
pub mod steam;
pub mod sync;
pub mod thunderstore;
pub mod vanilla;

/// Reports progress of a long operation: a message, then done/total steps.
pub type Progress<'a> = &'a (dyn Fn(&str, usize, usize) + Sync);
