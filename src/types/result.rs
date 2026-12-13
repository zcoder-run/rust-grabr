use simple_fs::SPath;

// region:    --- Types

/// The reported outcome of a successful fetch, including any destination conflicts.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FetchResult {
    /// Stable, human-readable source identity without credentials or sensitive URL parameters.
    pub source: String,

    pub kind: ResourceKind,
    pub dest_dir: SPath,

    /// One entry per reported path, ordered by destination-relative path.
    pub files: Vec<FetchedFile>,

    pub stats: FetchStats,
}

/// The outcome for one destination-relative file path.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FetchedFile {
    pub path: SPath,

    /// Selected source size in bytes, or the last installed size for an upstream removal.
    pub size: u64,

    pub status: FileStatus,

    /// Present exactly when the reported status is [`FileStatus::Conflict`].
    pub conflict: Option<ConflictReason>,
}

/// Counts of reported outcomes and source payload bytes retrieved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FetchStats {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub adopted: usize,
    pub retained: usize,
    pub removed: usize,
    pub conflicts: usize,

    /// Newly retrieved source payload bytes, including local reads for materialization.
    /// Excludes protocol overhead, metadata, destination verification, and reused content.
    pub bytes_transferred: u64,
}

/// The synchronization outcome for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileStatus {
    /// Created a destination file, including restoration after local deletion.
    Added,

    /// Replaced a managed destination file with new source content.
    Updated,

    /// The managed destination already matched the current source.
    Unchanged,

    /// Established ownership of verified existing content without rewriting it.
    Adopted,

    /// Preserved a managed file removed upstream because pruning was disabled.
    Retained,

    /// Deleted a managed file after confirming its upstream removal.
    Removed,

    /// Preserved the destination because synchronization could not safely change it.
    Conflict,
}

/// Why a destination entry was preserved rather than synchronized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConflictReason {
    /// The managed destination content differs from the accepted content.
    LocallyModified,

    /// The existing destination file is not owned by this synchronization.
    UnmanagedDestination,

    /// A directory or other incompatible entry occupies the destination path.
    IncompatibleDestination,
}

/// The kind of source resource actually retrieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

// endregion: --- Types

/// Result inspection
impl FetchResult {
    /// Returns whether this operation added, updated, or removed destination content.
    pub fn has_changes(&self) -> bool {
        self.stats.added > 0 || self.stats.updated > 0 || self.stats.removed > 0
    }

    /// Returns whether this operation recorded any destination conflicts.
    pub fn has_conflicts(&self) -> bool {
        self.stats.conflicts > 0
    }
}

// region:    --- Support

// These reporting helpers are shared by the upcoming synchronization and fetch implementations.
#[allow(dead_code)]
pub(crate) enum FileOutcome {
    Added,
    Updated,
    Unchanged,
    Adopted,
    Retained,
    Removed,
    Conflict(ConflictReason),
}

/// Result assembly
#[allow(dead_code)]
impl FetchResult {
    /// Assembles entries for distinct validated paths and a credential-free source identity.
    /// The caller supplies aggregate retrieved payload bytes, not a sum of reported file sizes.
    pub(crate) fn from_report(
        source: String,
        kind: ResourceKind,
        dest_dir: SPath,
        mut files: Vec<FetchedFile>,
        bytes_transferred: u64,
    ) -> Self {
        files.sort_unstable_by(|left, right| left.path.as_str().cmp(right.path.as_str()));

        let mut stats = FetchStats {
            bytes_transferred,
            ..FetchStats::default()
        };
        for file in &files {
            match file.status {
                FileStatus::Added => stats.added += 1,
                FileStatus::Updated => stats.updated += 1,
                FileStatus::Unchanged => stats.unchanged += 1,
                FileStatus::Adopted => stats.adopted += 1,
                FileStatus::Retained => stats.retained += 1,
                FileStatus::Removed => stats.removed += 1,
                FileStatus::Conflict => stats.conflicts += 1,
            }
        }

        Self {
            source,
            kind,
            dest_dir,
            files,
            stats,
        }
    }
}

/// File report construction
#[allow(dead_code)]
impl FetchedFile {
    /// Uses the source size when present, otherwise the last recorded installed size.
    pub(crate) fn from_outcome(path: SPath, size: u64, outcome: FileOutcome) -> Self {
        let (status, conflict) = match outcome {
            FileOutcome::Added => (FileStatus::Added, None),
            FileOutcome::Updated => (FileStatus::Updated, None),
            FileOutcome::Unchanged => (FileStatus::Unchanged, None),
            FileOutcome::Adopted => (FileStatus::Adopted, None),
            FileOutcome::Retained => (FileStatus::Retained, None),
            FileOutcome::Removed => (FileStatus::Removed, None),
            FileOutcome::Conflict(reason) => (FileStatus::Conflict, Some(reason)),
        };
        Self {
            path,
            size,
            status,
            conflict,
        }
    }
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "fetch_result_tests.rs"]
mod tests;

// endregion: --- Tests
