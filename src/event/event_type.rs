//! Lifecycle events emitted for Grabr fetch invocations.

// region:    --- Invocationid

/// Identifies one fetch invocation across every event it emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InvocationId(uuid::Uuid);

impl InvocationId {
	/// Generates a fresh invocation identifier backed by a v7 UUID.
	pub(crate) fn new() -> Self {
		Self(uuid::Uuid::now_v7())
	}
}

// endregion: --- Invocationid

/// A reported destination outcome from a successful fetch.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Entry {
	/// The credential-free identity of the fetch source, not a per-file locator.
	pub source: String,

	/// The resolved destination directory.
	pub dest_dir: simple_fs::SPath,

	/// The outcome and destination-relative path, including conflicts and removals.
	pub file: crate::FetchedFile,
}

/// Accessors
impl Entry {
	pub fn source(&self) -> &str {
		&self.source
	}

	/// Returns the full destination path. The path need not exist after synchronization.
	pub fn dest_path(&self) -> simple_fs::SPath {
		self.dest_dir.join(&self.file.path)
	}
}

/// Lifecycle event for one Grabr fetch invocation.
///
/// Marked `#[non_exhaustive]` so additional lifecycle events can be added without a
/// breaking change. Events carry only the lifecycle variant and the invocation ID;
/// the returned fetch result remains authoritative.
///
/// The payload restriction applies to lifecycle markers. [`Self::Entry`] additionally
/// carries one destination report.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum Event {
	/// The fetch invocation started.
	FetchStarted { invocation_id: InvocationId },

	/// One outcome from the successful fetch report, attempted before `FetchCompleted`.
	Entry { invocation_id: InvocationId, entry: Entry },

	/// The fetch invocation completed successfully.
	FetchCompleted { invocation_id: InvocationId },

	/// The fetch invocation returned an error.
	FetchFailed { invocation_id: InvocationId },
}

impl Event {
	/// Returns the identifier correlating every event of one fetch invocation.
	pub fn invocation_id(&self) -> InvocationId {
		match self {
			Self::FetchStarted { invocation_id }
			| Self::Entry { invocation_id, .. }
			| Self::FetchCompleted { invocation_id }
			| Self::FetchFailed { invocation_id } => *invocation_id,
		}
	}
}

// region:    --- Tests

#[cfg(test)]
mod tests {
	type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

	use super::*;

	#[test]
	fn test_event_invocation_id_is_uuid_v7_and_distinct() -> Result<()> {
		// -- Setup & Fixtures
		let first_id = InvocationId::new();
		let second_id = InvocationId::new();
		let event = Event::FetchStarted {
			invocation_id: first_id,
		};

		// -- Exec
		let version = first_id.0.get_version_num();

		// -- Check
		assert_eq!(version, 7);
		assert_ne!(first_id, second_id);
		assert_eq!(event.invocation_id(), first_id);
		Ok(())
	}
}

// endregion: --- Tests
