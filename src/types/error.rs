use derive_more::{Display, From};
use simple_fs::SPath;
use std::io;

/// The result type for `grabr` operations.
pub type Result<T> = core::result::Result<T, Error>;

/// A configuration or operational failure, rather than a per-file synchronization conflict.
#[derive(Debug, Display, From)]
#[display("{self:?}")]
#[non_exhaustive]
pub enum Error {
	/// A caller-provided diagnostic. The message must not contain secrets.
	#[from(String, &String, &str)]
	Custom(String),

	// -- Configuration
	InvalidConfiguration(String),
	InvalidPattern(String),

	// -- Path Safety
	UnsafePath(SPath),
	PathCollision(SPath),
	SourceDestinationOverlap {
		source: SPath,
		destination: SPath,
	},

	// -- Synchronization
	InvalidState(SPath),
	UncertainPublication(SPath),
	SourceMismatch(SPath),
	OverlappingDestinations {
		destination: SPath,
		managed: SPath,
	},
	DestinationBusy(SPath),

	// -- Resource Limits
	MaxFilesExceeded {
		limit: usize,
		actual: usize,
	},
	MaxSizeExceeded {
		limit: u64,
		actual: u64,
	},
	AccountingOverflow,
	Timeout,

	// -- Retrieval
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
	HttpTransport {
		timeout: bool,
	},
	InvalidHttpResponse,

	// -- Filesystem
	Filesystem {
		path: SPath,
		source: io::Error,
	},
	StagingFailed {
		path: SPath,
		source: io::Error,
	},
	PublicationFailed {
		path: SPath,
		source: io::Error,
	},

	// -- Externals
	#[from]
	Io(io::Error),
}

// region:    --- Custom

/// Custom diagnostics
impl Error {
	/// Creates a custom error from a message that is safe to display.
	pub fn custom(val: impl Into<String>) -> Self {
		Self::Custom(val.into())
	}

	/// Captures the display text of an error known not to contain sensitive data.
	pub fn custom_from_err(err: impl std::error::Error) -> Self {
		Self::Custom(err.to_string())
	}
}

// endregion: --- Custom

// region:    --- Error Boilerplate

/// Access to underlying filesystem errors
impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::Filesystem { source, .. }
			| Self::StagingFailed { source, .. }
			| Self::PublicationFailed { source, .. }
			| Self::Io(source) => Some(source),
			_ => None,
		}
	}
}

// endregion: --- Error Boilerplate
