#![doc = include_str!("../../../docs/rustdoc/engine/sync/publication.md")]

use super::super::destination::{Destination, PUBLICATION_PREFIX, is_redirect, sync_directory, validate_target_names};
use super::super::operation::{Operation, StagedBatch, StagedPayload};
use super::super::selection::ContentPath;
use super::decisions::{Action, Fingerprint, Observation, PlannedFile, fingerprint, observe, plan};
use super::manifest::{
	ManagedFile, Manifest, RetrievalMetadata, SourceBinding, deserialize_path, serialize_path, state_io,
	state_json_error, write_state,
};
use crate::{Error, FetchedFile, Result};
use serde::{Deserialize, Serialize};
use simple_fs::SPath;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use tempfile::Builder;

const JOURNAL: &str = "publication.json";
const VERSION: u32 = 2;
const LEGACY_VERSION: u32 = 1;
const TOKEN_LEN: usize = 24;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
	version: u32,
	destination: String,
	source: SourceBinding,

	#[serde(serialize_with = "serialize_path", deserialize_with = "deserialize_path")]
	path: ContentPath,

	change: Change,
	before: Option<ManagedFile>,
	after: Option<ManagedFile>,
	token: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Change {
	Add,
	Update,
	Prune,
	Adopt,
	Reconcile,
	Retire,
}

/// Resolves pending work before discovery. Recovery never replaces or deletes a target.
pub(crate) fn recover(operation: &Operation, destination: &Destination, source: &SourceBinding) -> Result<Manifest> {
	operation.check_deadline()?;
	let Some(intent) = read_intent(destination)? else {
		return Manifest::load(destination, source);
	};
	let allow_missing = intent.version == LEGACY_VERSION
		&& intent.before.is_none()
		&& matches!(intent.change, Change::Add | Change::Adopt);
	let mut manifest = Manifest::load_for_recovery(destination, &intent.source, allow_missing)?;
	if manifest.reserved_paths().blocks(&intent.path) {
		return Err(uncertain(destination, &intent.path));
	}
	recover_intent(operation, destination, &mut manifest, &intent)?;
	if &intent.source == source {
		Ok(manifest)
	} else {
		Manifest::load(destination, source)
	}
}

fn recover_intent(
	operation: &Operation,
	destination: &Destination,
	manifest: &mut Manifest,
	intent: &Intent,
) -> Result<()> {
	let recorded = baseline(manifest, &intent.path);
	if recorded == intent.after.as_ref() {
		return finish(destination, intent);
	}
	if recorded != intent.before.as_ref() {
		return Err(uncertain(destination, &intent.path));
	}

	// Ownership-only changes either reached the atomic manifest replacement or did not.
	if !matches!(intent.change, Change::Adopt | Change::Reconcile | Change::Retire) {
		let current = observe(operation, destination, &intent.path)?;
		if current != intent.prior_observation() {
			let target = target_path(destination, &intent.path);
			let committed = match intent.change {
				Change::Add | Change::Update => {
					let files = intent.temporary_files(destination)?;
					current == observation(intent.after.as_ref()) && same_regular_file(&target, &files.witness)?
				}
				Change::Prune => current == Observation::Missing,
				_ => false,
			};
			if !committed {
				return Err(uncertain(destination, &intent.path));
			}
			sync_parent(&target)?;
			confirm(destination, manifest, intent)?;
		}
	}
	finish(destination, intent)
}

/// Applies a complete staged batch after recovery. The caller holds the lease and must run
/// this blocking work off the async runtime. Errors do not roll back confirmed files.
pub(crate) fn publish(
	operation: &Operation,
	destination: &Destination,
	source: &SourceBinding,
	batch: &StagedBatch,
	retrieval: RetrievalMetadata,
) -> Result<Vec<FetchedFile>> {
	operation.check_deadline()?;
	let original = Manifest::load(destination, source)?;
	if let Some(intent) = read_intent(destination)? {
		return Err(uncertain(destination, &intent.path));
	}
	let actions = plan(operation, destination, &original, batch)?;
	destination.validate_targets(
		actions
			.iter()
			.filter(|entry| entry.observed != Observation::ForeignOwned)
			.map(|entry| entry.path),
	)?;
	for entry in &actions {
		operation.check_deadline()?;
		if matches!(entry.action, Action::Add | Action::Update) {
			let (payload, expected) = required_payload(entry, destination)?;
			let metadata = fs::symlink_metadata(payload.path.as_std_path())
				.map_err(|error| publication_error(&payload.path, error))?;
			if is_redirect(&metadata)
				|| !metadata.is_file()
				|| payload.size != expected.size
				|| fingerprint(operation, &payload.path)? != expected
			{
				return Err(Error::InconsistentSource(entry.path.as_path().clone()));
			}
		}
	}

	let mut manifest = original.clone();
	// Drop obsolete ownership first so intermediate manifests cannot contain ancestor collisions.
	let first = |entry: &&PlannedFile<'_>| matches!(entry.action, Action::Prune | Action::Retire);
	for entry in actions.iter().filter(first).chain(actions.iter().filter(|entry| !first(entry))) {
		operation.check_deadline()?;
		if let Some(intent) = Intent::from_plan(destination, source, entry)? {
			require_prior(operation, destination, &manifest, &intent)?;
			manifest.register(destination)?;
			begin(destination, &intent)?;
			apply(operation, destination, &manifest, &intent, entry)?;
			confirm(destination, &mut manifest, &intent)?;
			finish(destination, &intent)?;
		} else if !matches!(entry.action, Action::Conflict(_))
			&& observe(operation, destination, entry.path)? != entry.observed
		{
			return Err(destination_changed(&target_path(destination, entry.path)));
		}
	}

	operation.check_deadline()?;
	manifest.retrieval = retrieval;
	manifest.save(destination)?;
	operation.check_deadline()?;
	Ok(actions.iter().filter_map(PlannedFile::report).collect())
}

// region:    --- Support

struct TemporaryFiles {
	witness: SPath,
	swap: SPath,
}

/// Construction and validation of a single pending ownership transition
impl Intent {
	fn from_plan(destination: &Destination, source: &SourceBinding, entry: &PlannedFile<'_>) -> Result<Option<Self>> {
		let change = match entry.action {
			Action::Add => Change::Add,
			Action::Update => Change::Update,
			Action::Prune => Change::Prune,
			Action::Adopt => Change::Adopt,
			Action::Reconcile => Change::Reconcile,
			Action::Retire => Change::Retire,
			_ => return Ok(None),
		};
		let after = entry.source.map(|file| ManagedFile {
			path: entry.path.clone(),
			size: file.logical_size,
			hash: file.hash,
		});
		let token = if matches!(change, Change::Add | Change::Update) {
			let dir = destination.checked_state_dir()?;
			let random = Builder::new()
				.prefix("")
				.rand_bytes(TOKEN_LEN)
				.tempfile_in(dir.as_std_path())
				.map_err(|error| state_io(&dir, error))?;
			let path = SPath::from_std_path(random.path()).map_err(|_| Error::UnsafePath(dir))?;
			Some(
				path.file_name()
					.filter(|name| valid_token(name))
					.ok_or_else(|| Error::UnsafePath(path.clone()))?
					.into(),
			)
		} else {
			None
		};
		let intent = Self {
			version: VERSION,
			destination: destination.identity.clone(),
			source: source.clone(),
			path: entry.path.clone(),
			change,
			before: entry.baseline.cloned(),
			after,
			token,
		};
		let journal = destination.checked_state_dir()?.join(JOURNAL);
		intent.validate(destination, &journal)?;
		if intent.prior_observation() != entry.observed {
			return Err(Error::InvalidState(journal));
		}
		Ok(Some(intent))
	}

	fn validate(&self, destination: &Destination, journal: &SPath) -> Result<()> {
		let valid_transition = match (self.change, &self.before, &self.after, &self.token) {
			(Change::Add, _, Some(_), Some(token)) => valid_token(token),
			(Change::Update, Some(before), Some(after), Some(token)) => before != after && valid_token(token),
			(Change::Reconcile, Some(before), Some(after), None) => before != after,
			(Change::Prune | Change::Retire, Some(_), None, None) | (Change::Adopt, None, Some(_), None) => true,
			_ => false,
		};
		if !matches!(self.version, VERSION | LEGACY_VERSION)
			|| self.destination != destination.identity
			|| !valid_transition
			|| self.before.iter().chain(self.after.iter()).any(|file| file.path != self.path)
			|| validate_target_names([&self.path]).is_err()
		{
			return Err(Error::InvalidState(journal.clone()));
		}
		Ok(())
	}

	fn prior_observation(&self) -> Observation {
		match self.change {
			Change::Add | Change::Retire => Observation::Missing,
			Change::Update | Change::Prune => observation(self.before.as_ref()),
			Change::Adopt | Change::Reconcile => observation(self.after.as_ref()),
		}
	}

	fn temporary_files(&self, destination: &Destination) -> Result<TemporaryFiles> {
		let target = target_path(destination, &self.path);
		let parent = target.parent().ok_or_else(|| Error::UnsafePath(target.clone()))?;
		let token = self.token.as_ref().ok_or_else(|| uncertain(destination, &self.path))?;
		let witness = parent.join(format!("{PUBLICATION_PREFIX}{token}"));
		Ok(TemporaryFiles {
			swap: witness.append_suffix(".swap"),
			witness,
		})
	}
}

fn valid_token(token: &str) -> bool {
	token.len() == TOKEN_LEN && token.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn read_intent(destination: &Destination) -> Result<Option<Intent>> {
	let path = destination.checked_state_dir()?.join(JOURNAL);
	match fs::symlink_metadata(path.as_std_path()) {
		Ok(metadata) if metadata.is_file() && !is_redirect(&metadata) => {}
		Ok(_) => return Err(Error::InvalidState(path)),
		Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
		Err(error) => return Err(state_io(&path, error)),
	}
	let file = File::open(path.as_std_path()).map_err(|error| state_io(&path, error))?;
	let intent: Intent =
		serde_json::from_reader(BufReader::new(file)).map_err(|error| state_json_error(&path, error))?;
	intent.validate(destination, &path)?;
	Ok(Some(intent))
}

fn begin(destination: &Destination, intent: &Intent) -> Result<()> {
	if intent.token.is_some() {
		let files = intent.temporary_files(destination)?;
		for path in [files.witness, files.swap] {
			match fs::symlink_metadata(path.as_std_path()) {
				Ok(_) => return Err(publication_error(&path, io::Error::from(io::ErrorKind::AlreadyExists))),
				Err(error) if error.kind() == io::ErrorKind::NotFound => {}
				Err(error) => return Err(publication_error(&path, error)),
			}
		}
	}
	write_state(destination, JOURNAL, intent, Destination::checked_state_dir)
}

fn apply(
	operation: &Operation,
	destination: &Destination,
	manifest: &Manifest,
	intent: &Intent,
	entry: &PlannedFile<'_>,
) -> Result<()> {
	let target = target_path(destination, &intent.path);
	match intent.change {
		Change::Add | Change::Update => {
			let (payload, expected) = required_payload(entry, destination)?;
			let parent = destination.ensure_target_parent(&intent.path)?;
			let files = intent.temporary_files(destination)?;
			let mut output = match OpenOptions::new()
				.write(true)
				.create_new(true)
				.open(files.witness.as_std_path())
			{
				Ok(file) => file,
				Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
					// This file was not created by this operation. Never clean it up as our witness.
					clear_journal(destination)?;
					return Err(publication_error(&files.witness, error));
				}
				Err(error) => return Err(publication_error(&files.witness, error)),
			};
			copy_verified(operation, payload, expected, &mut output, &files.witness, &intent.path)?;
			drop(output);
			if intent.change == Change::Update {
				fs::hard_link(files.witness.as_std_path(), files.swap.as_std_path())
					.map_err(|error| publication_error(&files.swap, error))?;
			}
			sync_directory(&parent).map_err(|error| publication_error(&parent, error))?;
			require_prior(operation, destination, manifest, intent)?;
			// Keep a hard-link witness across replacement. Matching bytes alone do not prove
			// that a newly appeared unmanaged file was published by this operation.
			if intent.change == Change::Add {
				fs::hard_link(files.witness.as_std_path(), target.as_std_path())
			} else {
				fs::rename(files.swap.as_std_path(), target.as_std_path())
			}
			.map_err(|error| publication_error(&target, error))?;
			sync_parent(&target)?;
		}
		Change::Prune => {
			require_prior(operation, destination, manifest, intent)?;
			fs::remove_file(target.as_std_path()).map_err(|error| publication_error(&target, error))?;
			sync_parent(&target)?;
		}
		Change::Adopt | Change::Reconcile | Change::Retire => {
			require_prior(operation, destination, manifest, intent)?;
		}
	}
	Ok(())
}

fn required_payload<'a>(
	entry: &PlannedFile<'a>,
	destination: &Destination,
) -> Result<(&'a StagedPayload, Fingerprint)> {
	let source = entry.source.ok_or_else(|| uncertain(destination, entry.path))?;
	let payload = source
		.payload
		.as_ref()
		.ok_or_else(|| Error::InconsistentSource(entry.path.as_path().clone()))?;
	Ok((payload, Fingerprint::from(source)))
}

fn copy_verified(
	operation: &Operation,
	payload: &StagedPayload,
	expected: Fingerprint,
	output: &mut File,
	witness: &SPath,
	path: &ContentPath,
) -> Result<()> {
	let mut input = File::open(payload.path.as_std_path()).map_err(|error| publication_error(&payload.path, error))?;
	let mut hash = blake3::Hasher::new();
	let mut size = 0u64;
	let mut buffer = [0; 32 * 1024];
	let inconsistent = || Error::InconsistentSource(path.as_path().clone());
	loop {
		operation.check_deadline()?;
		let count = match input.read(&mut buffer) {
			Ok(0) => break,
			Ok(count) => count,
			Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
			Err(error) => return Err(publication_error(&payload.path, error)),
		};
		size = size
			.checked_add(u64::try_from(count).map_err(|_| Error::AccountingOverflow)?)
			.ok_or(Error::AccountingOverflow)?;
		if size > expected.size {
			return Err(inconsistent());
		}
		let bytes = &buffer[..count];
		hash.update(bytes);
		output.write_all(bytes).map_err(|error| publication_error(witness, error))?;
	}
	if size != expected.size || hash.finalize() != expected.hash {
		return Err(inconsistent());
	}
	output.sync_all().map_err(|error| publication_error(witness, error))
}

fn require_prior(operation: &Operation, destination: &Destination, manifest: &Manifest, intent: &Intent) -> Result<()> {
	if baseline(manifest, &intent.path) != intent.before.as_ref() {
		return Err(uncertain(destination, &intent.path));
	}
	if observe(operation, destination, &intent.path)? != intent.prior_observation() {
		return Err(destination_changed(&target_path(destination, &intent.path)));
	}
	Ok(())
}

fn confirm(destination: &Destination, manifest: &mut Manifest, intent: &Intent) -> Result<()> {
	let index = manifest
		.files
		.binary_search_by(|file| file.path.as_path().as_str().cmp(intent.path.as_path().as_str()));
	match (index, &intent.after) {
		(Ok(index), Some(file)) => manifest.files[index] = file.clone(),
		(Err(index), Some(file)) => manifest.files.insert(index, file.clone()),
		(Ok(index), None) => {
			manifest.files.remove(index);
		}
		(Err(_), None) => {}
	}
	manifest.save(destination)?;
	Ok(())
}

fn finish(destination: &Destination, intent: &Intent) -> Result<()> {
	if intent.token.is_some() {
		destination.inspect(&intent.path)?;
		let files = intent.temporary_files(destination)?;
		// Only the names reserved by the journal are considered. Never scan or recursively
		// remove destination entries, and do not remove an unrecognized replacement link.
		let swap_exists = regular_exists(&files.swap)?;
		let witness_exists = regular_exists(&files.witness)?;
		if swap_exists {
			if !witness_exists || !same_regular_file(&files.swap, &files.witness)? {
				return Err(uncertain(destination, &intent.path));
			}
			remove_temporary(&files.swap)?;
		}
		if witness_exists {
			remove_temporary(&files.witness)?;
		}
		if swap_exists || witness_exists {
			sync_parent(&files.witness)?;
		}
	}
	clear_journal(destination)
}

fn remove_temporary(path: &SPath) -> Result<()> {
	fs::remove_file(path.as_std_path()).map_err(|error| publication_error(path, error))
}

fn clear_journal(destination: &Destination) -> Result<()> {
	let dir = destination.checked_state_dir()?;
	let journal = dir.join(JOURNAL);
	fs::remove_file(journal.as_std_path()).map_err(|error| state_io(&journal, error))?;
	sync_directory(&dir).map_err(|error| state_io(&dir, error))
}

fn baseline<'a>(manifest: &'a Manifest, path: &ContentPath) -> Option<&'a ManagedFile> {
	let index = manifest
		.files
		.binary_search_by(|file| file.path.as_path().as_str().cmp(path.as_path().as_str()))
		.ok()?;
	manifest.files.get(index)
}

fn observation(file: Option<&ManagedFile>) -> Observation {
	file.map_or(Observation::Missing, |file| {
		Observation::Regular(Fingerprint::from(file))
	})
}

fn regular_exists(path: &SPath) -> Result<bool> {
	match fs::symlink_metadata(path.as_std_path()) {
		Ok(metadata) if metadata.is_file() && !is_redirect(&metadata) => Ok(true),
		Ok(_) => Err(Error::UnsafePath(path.clone())),
		Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
		Err(error) => Err(publication_error(path, error)),
	}
}

fn same_regular_file(left: &SPath, right: &SPath) -> Result<bool> {
	Ok(regular_exists(left)?
		&& regular_exists(right)?
		&& same_file::is_same_file(left.as_std_path(), right.as_std_path())
			.map_err(|error| publication_error(left, error))?)
}

fn target_path(destination: &Destination, path: &ContentPath) -> SPath {
	destination.root.join(path.as_path().as_str())
}

fn sync_parent(path: &SPath) -> Result<()> {
	let parent = path.parent().ok_or_else(|| Error::UnsafePath(path.clone()))?;
	sync_directory(&parent).map_err(|error| publication_error(&parent, error))
}

fn uncertain(destination: &Destination, path: &ContentPath) -> Error {
	Error::UncertainPublication(target_path(destination, path))
}

fn destination_changed(path: &SPath) -> Error {
	publication_error(
		path,
		io::Error::other("destination changed after synchronization planning"),
	)
}

fn publication_error(path: &SPath, source: io::Error) -> Error {
	Error::PublicationFailed {
		path: path.clone(),
		source,
	}
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "publication_tests.rs"]
mod publication_tests;

// endregion: --- Tests
