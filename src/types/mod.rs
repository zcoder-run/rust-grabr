//! Caller-facing types: configuration, errors, and fetch results.

// region:    --- Modules

mod error;
mod fetch_outcome;
mod fetch_params;

pub use error::{Error, Result};
pub(crate) use fetch_outcome::FileOutcome;
pub use fetch_outcome::{ConflictReason, FetchOutcome, FetchStats, FetchedFile, FileStatus, ResourceKind};
pub use fetch_params::{FetchLocalParams, FetchOptions, FetchS3Params, FetchWebParams, WebStrategy};

// endregion: --- Modules
