#![doc = include_str!("../docs/rustdoc/lib.md")]

// region:    --- Modules

mod engine;
mod fetch;
mod support;
mod types;

pub use fetch::{fetch_local, fetch_s3, fetch_web};
pub use types::{
	ConflictReason, Error, FetchLocalParams, FetchOptions, FetchResult, FetchS3Params, FetchStats, FetchWebParams,
	FetchedFile, FileStatus, ResourceKind, Result, WebStrategy,
};

// endregion: --- Modules
