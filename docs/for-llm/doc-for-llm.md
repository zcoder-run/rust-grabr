# grabr

## Entry points

```rust
pub async fn fetch_local(params: FetchLocalParams, tx: impl Into<Option<GrabrTx>>) -> Result<FetchOutcome>;
pub async fn fetch_web(params: FetchWebParams, tx: impl Into<Option<GrabrTx>>) -> Result<FetchOutcome>;
pub async fn fetch_s3(params: FetchS3Params, tx: impl Into<Option<GrabrTx>>) -> Result<FetchOutcome>;
```

`fetch_s3` is reserved and panics when awaited without emitting events. Run fetch futures on Tokio. HTTP requires runtime I/O and time; a configured timeout also requires Tokio time. Git requires `git` on `PATH`.

## Lifecycle events

Root exports: `Entry`, `Event`, `InvocationId`, `EventError`, `EventResult`, `GrabrTx`, `GrabrRx`, `GrabrSyncTx`, `GrabrSyncRx`, and `new_channel() -> EventResult<(GrabrTx, GrabrRx)>`. The queue is bounded, and its capacity is private. Construction errors are reported as `EventError::ChannelUnavailable`. Both endpoints support consuming `into_sync` conversions without changing the queue.

Pass `None` to opt out, or pass `tx` directly or as `Some(tx)` to observe local, HTTP, and Git fetches. Clone the sender to share the channel. Fetches attempt `FetchStarted` before validation and `FetchCompleted` on `Ok` (including conflicts) or `FetchFailed` on `Err`. `Event::invocation_id()` returns the same opaque UUID v7-backed ID for events from one invocation. Unobserved fetches do not generate an ID.

On success, fetches attempt `Event::Entry { invocation_id, entry }` once per `FetchOutcome.files` item, in result order before `FetchCompleted`. `Entry` contains `source: String` (the redacted fetch identity, not a per-file URL), `dest_dir: SPath` (the resolved destination root), and `file: FetchedFile` (the outcome, including unchanged paths, conflicts, and removals). `Entry::dest_path()` joins the destination root and reported relative path. Failed fetches emit no entry reports; `FetchOutcome.files` remains authoritative on success.

Fetches use `try_send` and discard the new event if the queue is full. Disconnection does not change the result, and cancellation does not guarantee a terminal event. Drain with `GrabrRx::recv` until `EventError::ChannelClosed`, which means all senders are dropped and the queue is empty, not merely that a fetch finished.

## Public types

### Parameters

```rust
use simple_fs::SPath;
use std::time::Duration;

#[non_exhaustive]
pub struct FetchLocalParams {
    pub path: SPath,
    pub dest_dir: SPath,
    pub options: FetchOptions,
}

#[non_exhaustive]
pub struct FetchWebParams {
    pub url: String,
    pub dest_dir: SPath,
    pub options: FetchOptions,
    pub strategy: WebStrategy,
    pub max_link_depth: usize,
    pub throttle_ms: Option<i32>,
}

#[non_exhaustive]
pub struct FetchS3Params {
    pub bucket: String,
    pub prefix: Option<String>,
    pub key: Option<String>,
    pub dest_dir: SPath,
    pub options: FetchOptions,
    pub region: Option<String>,
    pub endpoint: Option<String>,
}

#[non_exhaustive]
pub struct FetchOptions {
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub max_files: Option<usize>,
    pub max_size: Option<u64>,
    pub timeout: Option<Duration>,
    pub concurrency: usize,
    pub prune: bool,
    pub adopt_existing: bool,
    pub state_dir: Option<SPath>,
    pub html_slim: Option<bool>,
    pub html_to_md: Option<bool>,
}
```

Constructors: `FetchLocalParams::new(path, dest_dir)`, `FetchWebParams::new(url, dest_dir)`, `FetchS3Params::new(bucket, dest_dir)`.

Defaults: `FetchOptions` has concurrency `8`; patterns, limits, timeout, and state directory are unset; pruning and adoption are false; HTML options are unset. Web params default to `WebStrategy::Auto`, link depth `100`, and `throttle_ms: None` (an effective HTTP delay of 100 ms). S3 params default to no prefix, key, region, or endpoint.

Shared builders on `FetchOptions` and all three parameter types: `with_include`, `append_include`, `append_includes`, `with_exclude`, `append_exclude`, `append_excludes`, `with_max_files`, `with_max_size`, `with_timeout`, `with_concurrency`, `with_prune`, `with_adopt_existing`, `with_state_dir`, `with_html_slim`, `with_html_to_md`. Parameter types also provide `with_options`.

Web builders: `with_strategy`, `with_max_link_depth`, `with_throttle_ms`. S3 builders: `with_prefix`, `with_key`, `with_region`, `with_endpoint`.

### Strategy and results

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WebStrategy {
    #[default]
    Auto,
    Http,
    Git,
}

#[non_exhaustive]
pub struct FetchOutcome {
    pub source: String,
    pub kind: ResourceKind,
    pub dest_dir: SPath,
    pub files: Vec<FetchedFile>,
    pub stats: FetchStats,
}

#[non_exhaustive]
pub struct FetchedFile {
    pub path: SPath,
    pub size: u64,
    pub status: FileStatus,
    pub conflict: Option<ConflictReason>,
}

#[non_exhaustive]
pub struct FetchStats {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub adopted: usize,
    pub retained: usize,
    pub removed: usize,
    pub conflicts: usize,
    pub bytes_transferred: u64,
}

#[non_exhaustive]
pub enum FileStatus {
    Added,
    Updated,
    Unchanged,
    Adopted,
    Retained,
    Removed,
    Conflict,
}

#[non_exhaustive]
pub enum ConflictReason {
    LocallyModified,
    UnmanagedDestination,
    IncompatibleDestination,
}

#[non_exhaustive]
pub enum ResourceKind {
    WebPage,
    WebFile,
    GitRepo,
    GitTree,
    GitFile,
    S3Object,
    S3Prefix,
    LocalFile,
    LocalDir,
}
```

`WebStrategy::Auto` detects supported Git URLs; `Http` forces HTTP; `Git` requires Git retrieval. `FetchOutcome.source` is a stable identity without credentials or sensitive URL parameters. Files are ordered by destination-relative path. `FetchedFile.conflict` is set exactly for `FileStatus::Conflict`. `bytes_transferred` counts newly retrieved payload bytes, including local reads for materialization, but excludes protocol overhead, metadata, destination verification, and reused content. `has_changes()` checks added, updated, or removed files; `has_conflicts()` checks conflicts.

### Errors

```rust
pub type Result<T> = core::result::Result<T, Error>;

#[non_exhaustive]
pub enum Error {
    Custom(String),
    InvalidConfiguration(String),
    InvalidPattern(String),
    UnsafePath(SPath),
    PathCollision(SPath),
    SourceDestinationOverlap { source: SPath, destination: SPath },
    InvalidState(SPath),
    UncertainPublication(SPath),
    SourceMismatch(SPath),
    OverlappingDestinations { destination: SPath, managed: SPath },
    DestinationBusy(SPath),
    MaxFilesExceeded { limit: usize, actual: usize },
    MaxSizeExceeded { limit: u64, actual: u64 },
    AccountingOverflow,
    Timeout,
    UnsupportedSource(SPath),
    InconsistentSource(SPath),
    GitRetrievalUnavailable,
    GitExecutableUnavailable,
    GitRetrievalFailed,
    GitCommandTimedOut,
    AmbiguousGitReference,
    GitRevisionUnavailable,
    GitPathUnavailable,
    GitResourceKindMismatch,
    HttpStatus(u16),
    HttpRedirect,
    HttpTransport { timeout: bool },
    InvalidHttpResponse,
    Filesystem { path: SPath, source: std::io::Error },
    StagingFailed { path: SPath, source: std::io::Error },
    PublicationFailed { path: SPath, source: std::io::Error },
    Io(std::io::Error),
}
```

`Error::custom(message)` creates a caller diagnostic. `Error::custom_from_err(error)` captures an error's display text; use only for errors known not to contain sensitive data.

## Selection and synchronization

Include and exclude patterns match slash-separated relative paths. `*` matches within one path segment; `**` is valid only as a whole segment. A leading `!` in an include pattern excludes paths. Exclusions take precedence over positive includes. Paths must be portable and relative to the content root. Duplicate paths and file-versus-directory prefix collisions fail before filtering.

`max_files` limits selected files; `max_size` limits aggregate selected source bytes. Concurrency zero is invalid. HTML-to-Markdown conversion changes `.html` and `.htm` paths to `.md` before selection. HTML slimming is enabled by `html_slim`, or when converting to Markdown if that option is unset.

Repeated fetches track source binding and managed file path, size, and BLAKE3 hash. Locally modified, unmanaged, or incompatible destinations are preserved as conflicts. Adoption and pruning are opt-in. Excluded paths are not changed by pruning.

Default state and cache paths are under destination `.grabr/`. `.grabr/states/` contains ownership state and publication journals; `.grabr/.cache/` contains disposable temporary data. A custom state directory holds both and must be outside destination trees. Fetches are not locked: callers serialize operations to the same resolved destination and avoid overlapping destination directories.

## Source behavior

Local file fetches use the source filename. Directory traversal skips symbolic links; explicitly requested symbolic links are rejected. Source checks detect changes during retrieval but do not provide a filesystem snapshot.

HTTP follows eligible HTML links to depth `100` by default; depth `0` retrieves only the starting resource. Links must remain on the effective origin and within the base directory. Fragments are deduplicated, query links are skipped, and inspected HTML is limited to 8 MiB. Linked `404` and `410` responses are skipped; a missing starting resource or another crawl failure fails the operation. Redirects are handled explicitly, HTTPS is not downgraded, and credentials are sent only to the original origin.

HTTP throttling is per fetch. The first request is not delayed. Each later request, including redirect hops, cache retries, and discovered links, waits the configured interval before sending. Zero disables throttling, negative values return `Error::InvalidConfiguration`, and the operation timeout includes the wait. Git ignores the setting.

Git reads regular blobs from an immutable commit without checking out a working tree. S3 retrieval is not implemented.

## Code map

`src/fetch/` contains source adapters. `src/engine/` contains shared execution and synchronization. `src/types/` contains public parameters, errors, and results.
