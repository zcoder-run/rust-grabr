//! Caller-facing types: configuration, errors, and fetch results.

// region:    --- Modules

mod error;
mod params;
mod result;

pub use error::{Error, Result};
pub use params::{FetchLocalParams, FetchOptions, FetchS3Params, FetchWebParams, WebStrategy};
pub(crate) use result::FileOutcome;
pub use result::{ConflictReason, FetchResult, FetchStats, FetchedFile, FileStatus, ResourceKind};

// endregion: --- Modules
