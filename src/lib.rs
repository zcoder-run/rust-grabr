#![doc = include_str!("../docs/rustdoc/lib.md")]

// region:    --- Modules

mod engine;
mod event;
mod fetch;
mod support;
mod types;

pub use event::{
	Entry, Event, EventError, EventResult, GrabrRx, GrabrSyncRx, GrabrSyncTx, GrabrTx, InvocationId, new_channel,
};
pub use fetch::{fetch_local, fetch_s3, fetch_web};
pub use types::{
	ConflictReason, Error, FetchLocalParams, FetchOptions, FetchOutcome, FetchS3Params, FetchStats, FetchWebParams,
	FetchedFile, FileStatus, ResourceKind, Result, WebStrategy,
};

// endregion: --- Modules
