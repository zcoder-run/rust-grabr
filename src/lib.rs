#![doc = include_str!("../docs/rustdoc/lib.md")]

 // region:    --- Modules

mod config;
mod destination;
mod error;
mod execution;
#[path = "fetch-local.rs"]
mod fetch_local;
mod fetch_result;
#[path = "fetch-s3.rs"]
mod fetch_s3;
#[path = "fetch-web.rs"]
mod fetch_web;
#[path = "git-command.rs"]
mod git_command;
#[path = "git-content.rs"]
mod git_content;
#[path = "git-source.rs"]
mod git_source;
#[path = "http-cache.rs"]
mod http_cache;
#[path = "http-response.rs"]
mod http_response;
#[allow(dead_code, reason = "Durable state is wired into synchronization in later steps")]
mod manifest;
mod operation;
mod publication;
mod selection;
mod sync;

pub use config::{FetchLocalParams, FetchOptions, FetchS3Params, FetchWebParams, WebStrategy};
pub use error::{Error, Result};
pub use fetch_local::fetch_local;
pub use fetch_result::{ConflictReason, FetchResult, FetchStats, FetchedFile, FileStatus, ResourceKind};
pub use fetch_s3::fetch_s3;
pub use fetch_web::fetch_web;

// endregion: --- Modules
