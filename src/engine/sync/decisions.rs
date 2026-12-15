#![doc = include_str!("../../../docs/rustdoc/engine/sync/decisions.md")]

use super::super::destination::{Destination, TargetKind, validate_target_names};
use super::super::operation::{Operation, StagedBatch, StagedFile};
use super::super::selection::{ContentPath, check_path_collisions};
use super::manifest::{ManagedFile, Manifest};
use crate::types::FileOutcome;
use crate::{ConflictReason, Error, FetchedFile, Result};
use simple_fs::SPath;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};

/// One decision and the evidence publication must revalidate before applying it.
pub(crate) struct PlannedFile<'a> {
	pub(crate) path: &'a ContentPath,
	pub(crate) source: Option<&'a StagedFile>,
	pub(crate) baseline: Option<&'a ManagedFile>,
	pub(crate) observed: Observation,
	pub(crate) action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
	Add,
	Update,
	Unchanged,
	Adopt,
	Reconcile,
	Retain,
	Prune,
	Retire,
	Conflict(ConflictReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Observation {
	Missing,
	Regular(Fingerprint),
	Incompatible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fingerprint {
	pub(crate) size: u64,
	pub(crate) hash: blake3::Hash,
}

/// Plans against a complete staged selection and a manifest loaded for the same binding
/// under the destination lease. Never writes destination content or ownership state.
pub(crate) fn plan<'a>(
	operation: &Operation,
	destination: &Destination,
	manifest: &'a Manifest,
	batch: &'a StagedBatch,
) -> Result<Vec<PlannedFile<'a>>> {
	operation.check_deadline()?;
	let mut candidates = BTreeMap::<_, Candidate<'a>>::new();
	for source in &batch.files {
		operation.check_deadline()?;
		candidates.entry(source.path.as_path().as_str()).or_default().source = Some(source);
	}
	for baseline in &manifest.files {
		operation.check_deadline()?;
		candidates.entry(baseline.path.as_path().as_str()).or_default().baseline = Some(baseline);
	}
	validate_target_names(
		candidates
			.values()
			.filter_map(Candidate::path)
			.filter(|path| operation.selection.matches(path)),
	)?;

	let mut actions = Vec::new();
	let mut next_baseline = Vec::new();
	for candidate in candidates.into_values() {
		operation.check_deadline()?;
		let Some(path) = candidate.path() else {
			continue;
		};
		if !operation.selection.matches(path) {
			next_baseline.extend(candidate.baseline.map(|baseline| &baseline.path));
			continue;
		}

		let observed = observe(operation, destination, path)?;
		let action = decide(
			candidate.source.map(Fingerprint::from),
			candidate.baseline.map(Fingerprint::from),
			observed,
			operation.options.adopt_existing,
			operation.options.prune,
		);
		match action {
			Action::Add | Action::Update | Action::Adopt | Action::Reconcile => next_baseline.push(path),
			Action::Unchanged | Action::Retain | Action::Conflict(_) => {
				next_baseline.extend(candidate.baseline.map(|baseline| &baseline.path));
			}
			Action::Prune | Action::Retire => {}
		}
		actions.push(PlannedFile {
			path,
			source: candidate.source,
			baseline: candidate.baseline,
			observed,
			action,
		});
	}

	// Excluded and conflicting entries still own their names in the projected manifest.
	check_path_collisions(next_baseline.iter().copied())?;
	validate_target_names(next_baseline)?;
	operation.check_deadline()?;
	Ok(actions)
}

/// Reads a regular target to verify its bytes. Call again before applying an action that
/// depends on this observation; the destination lease does not lock out external editors.
pub(crate) fn observe(operation: &Operation, destination: &Destination, path: &ContentPath) -> Result<Observation> {
	operation.check_deadline()?;
	let observed = match destination.inspect(path)? {
		TargetKind::Missing => Observation::Missing,
		TargetKind::Incompatible => Observation::Incompatible,
		TargetKind::RegularFile => {
			Observation::Regular(fingerprint(operation, &destination.root.join(path.as_path().as_str()))?)
		}
	};
	operation.check_deadline()?;
	Ok(observed)
}

/// Reports outcomes after publication confirms any required changes
impl PlannedFile<'_> {
	pub(crate) fn report(&self) -> Option<FetchedFile> {
		let outcome = match self.action {
			Action::Add => FileOutcome::Added,
			Action::Update => FileOutcome::Updated,
			Action::Unchanged | Action::Reconcile => FileOutcome::Unchanged,
			Action::Adopt => FileOutcome::Adopted,
			Action::Retain => FileOutcome::Retained,
			Action::Prune => FileOutcome::Removed,
			Action::Retire => return None,
			Action::Conflict(reason) => FileOutcome::Conflict(reason),
		};
		let size = self
			.source
			.map(|source| source.logical_size)
			.or_else(|| self.baseline.map(|baseline| baseline.size))?;
		Some(FetchedFile::from_outcome(self.path.as_path().clone(), size, outcome))
	}
}

// region:    --- Froms

/// Verified source content
impl From<&StagedFile> for Fingerprint {
	fn from(file: &StagedFile) -> Self {
		Self {
			size: file.logical_size,
			hash: file.hash,
		}
	}
}

/// Installed baseline content
impl From<&ManagedFile> for Fingerprint {
	fn from(file: &ManagedFile) -> Self {
		Self {
			size: file.size,
			hash: file.hash,
		}
	}
}

// endregion: --- Froms

// region:    --- Support

#[derive(Default)]
struct Candidate<'a> {
	source: Option<&'a StagedFile>,
	baseline: Option<&'a ManagedFile>,
}

/// Relative path shared by the candidate's source and baseline
impl<'a> Candidate<'a> {
	fn path(&self) -> Option<&'a ContentPath> {
		self.source
			.map(|source| &source.path)
			.or_else(|| self.baseline.map(|baseline| &baseline.path))
	}
}

/// The caller only considers paths present in the selection or in-scope ownership state.
fn decide(
	source: Option<Fingerprint>,
	baseline: Option<Fingerprint>,
	observed: Observation,
	adopt: bool,
	prune: bool,
) -> Action {
	use ConflictReason::{IncompatibleDestination, LocallyModified, UnmanagedDestination};

	let current = match observed {
		Observation::Missing => return if source.is_some() { Action::Add } else { Action::Retire },
		Observation::Incompatible => return Action::Conflict(IncompatibleDestination),
		Observation::Regular(current) => current,
	};

	match (source, baseline) {
		(Some(source), None) if adopt && source == current => Action::Adopt,
		(Some(_), None) | (None, None) => Action::Conflict(UnmanagedDestination),
		(Some(source), Some(baseline)) if source == current => {
			if baseline == current {
				Action::Unchanged
			} else {
				Action::Reconcile
			}
		}
		(Some(_), Some(baseline)) if baseline == current => Action::Update,
		(None, Some(baseline)) if baseline == current => {
			if prune {
				Action::Prune
			} else {
				Action::Retain
			}
		}
		(_, Some(_)) => Action::Conflict(LocallyModified),
	}
}

pub(crate) fn fingerprint(operation: &Operation, path: &SPath) -> Result<Fingerprint> {
	let filesystem = |source| Error::Filesystem {
		path: path.clone(),
		source,
	};
	let changed = || filesystem(io::Error::other("destination changed during content verification"));
	let mut file = File::open(path.as_std_path()).map_err(filesystem)?;
	let before = file.metadata().map_err(filesystem)?;
	if !before.is_file() {
		return Err(changed());
	}

	let mut hash = blake3::Hasher::new();
	let mut size = 0u64;
	let mut buffer = [0; 32 * 1024];
	loop {
		operation.check_deadline()?;
		let n = match file.read(&mut buffer) {
			Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
			result => result.map_err(filesystem)?,
		};
		if n == 0 {
			break;
		}
		let count = u64::try_from(n).map_err(|_| Error::AccountingOverflow)?;
		size = size.checked_add(count).ok_or(Error::AccountingOverflow)?;
		if size > before.len() {
			return Err(changed());
		}
		hash.update(&buffer[..n]);
	}

	let after = file.metadata().map_err(filesystem)?;
	if size != before.len() || size != after.len() || before.modified().ok() != after.modified().ok() {
		return Err(changed());
	}
	Ok(Fingerprint {
		size,
		hash: hash.finalize(),
	})
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "decisions-tests.rs"]
mod tests;

// endregion: --- Tests
