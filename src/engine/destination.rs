use super::selection::ContentPath;
use crate::{Error, FetchOptions, Result};
use simple_fs::{SPath, current_dir};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io;
use unicode_normalization::UnicodeNormalization;

const COORDINATION_DIR: &str = ".grabr-coordination";
const STATE_MARKER: &str = ".grabr-state-root";
const STORAGE_DIR: &str = ".grabr";
pub(crate) const PUBLICATION_PREFIX: &str = ".grabr-publish-";

/// Resolved locations and the lock that must stay alive through publication.
pub(crate) struct Destination {
	pub(crate) root: SPath,
	pub(crate) state_dir: SPath,
	pub(crate) identity: String,
	cache_dir: SPath,
	_lock: DestinationLock,
}

/// The local source is resolved separately from source-relative output names.
pub(crate) enum LocalSource<'a> {
	Directory(&'a SPath),
	File { path: &'a SPath, name: &'a ContentPath },
}

/// A safe target may still be incompatible with publication of a regular file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TargetKind {
	Missing,
	RegularFile,
	Incompatible,
}

/// Resolution and coordination
impl Destination {
	pub(crate) fn acquire(requested: &SPath, options: &FetchOptions, local: Option<LocalSource<'_>>) -> Result<Self> {
		let root = resolve_directory(&absolute(requested)?, false)?;
		let parent = root.parent().filter(|parent| parent.as_str() != root.as_str()).ok_or_else(|| {
			Error::InvalidConfiguration("destination must have a parent outside the published tree".into())
		})?;
		let name = root.file_name().ok_or_else(|| Error::UnsafePath(root.clone()))?;
		check_content_location(&root)?;

		let custom_state = options.state_dir.is_some();
		let state_root = match &options.state_dir {
			Some(path) => resolve_directory(&absolute(path)?, false)?,
			None => root.join(STORAGE_DIR),
		};
		check_reserved(&state_root)?;
		if custom_state && overlaps(&root, &state_root) {
			return Err(Error::UnsafePath(state_root));
		}

		let coordination = parent.join(COORDINATION_DIR);
		if let Some(local) = local {
			check_local_overlap(&root, &state_root, &coordination, local)?;
		}

		check_destination_registration(&root)?;
		if custom_state {
			check_managed_overlap(&state_root, true)?;
		}
		ensure_directory(&coordination)?;
		let locks = coordination.join("locks");
		let records = coordination.join("destinations");
		ensure_directory(&locks)?;
		ensure_directory(&records)?;
		let lock_path = locks.join(blake3::hash(name_key(name).as_bytes()).to_hex().to_string());
		let file = open_lock(&lock_path)?;
		let lock = match file.try_lock() {
			Ok(()) => DestinationLock(file),
			Err(TryLockError::WouldBlock) => return Err(Error::DestinationBusy(root)),
			Err(TryLockError::Error(source)) => return Err(filesystem_error(&lock_path, source)),
		};

		let identity = if custom_state {
			format!("absolute-{}", blake3::hash(root.as_str().as_bytes()).to_hex())
		} else {
			format!("sibling-{}", blake3::hash(name.as_bytes()).to_hex())
		};
		let states = state_root.join("states");
		let state_dir = states.join(&identity);
		let cache = state_root.join(".cache");
		let cache_dir = cache.join(&identity);
		let legacy_root = if custom_state {
			state_root.clone()
		} else {
			parent.join(STORAGE_DIR)
		};
		let marker = records.join(name);
		let new_registration = create_directory(&marker)?;
		let setup = (|| {
			// Register before checking again so concurrent nested operations cannot both pass.
			check_destination_registration(&root)?;
			if custom_state {
				check_managed_overlap(&state_root, true)?;
				create_directory_tree(&state_root)?;
				open_lock(&state_root.join(STATE_MARKER))?;
				check_managed_overlap(&state_root, true)?;
			} else {
				create_directory_tree(&root)?;
				init_private_storage(&state_root)?;
			}
			check_destination_registration(&root)?;
			ensure_directory(&states)?;
			ensure_directory(&cache)?;
			ensure_directory(&cache_dir)?;
			open_state_directory(&legacy_root, &states, &state_dir, &identity)?;
			Ok(())
		})();
		if let Err(error) = setup {
			if new_registration {
				let _ = fs::remove_dir(marker.as_std_path());
			}
			return Err(error);
		}

		Ok(Self {
			root,
			state_dir,
			identity,
			cache_dir,
			_lock: lock,
		})
	}
}

/// Staging location
impl Destination {
	pub(crate) fn staging_root(&self) -> Result<SPath> {
		let staging = self.checked_cache_dir()?.join("staging");
		ensure_directory(&staging)?;
		Ok(staging)
	}
}

/// State location revalidation
impl Destination {
	pub(crate) fn checked_state_dir(&self) -> Result<SPath> {
		checked_directory(&self.state_dir)
	}

	pub(crate) fn checked_cache_dir(&self) -> Result<SPath> {
		checked_directory(&self.cache_dir)
	}
}

/// Target inspection
impl Destination {
	/// Call again before mutation. This check does not pin directories against external renames.
	pub(crate) fn inspect(&self, path: &ContentPath) -> Result<TargetKind> {
		check_content_location(path.as_path())?;
		let resolved = resolve_directory(&self.root, false)?;
		if resolved.as_str() != self.root.as_str() {
			return Err(Error::UnsafePath(self.root.clone()));
		}
		inspect_target(&self.root, path)
	}

	/// Checks every component before publication, including aliases of directory prefixes.
	pub(crate) fn validate_targets<'a>(&self, paths: impl IntoIterator<Item = &'a ContentPath>) -> Result<()> {
		let mut components = BTreeMap::new();
		for path in paths {
			self.inspect(path)?;
			register_target_components(&mut components, path)?;
		}
		Ok(())
	}

	/// Creates only the missing directories needed to publish this file.
	pub(crate) fn ensure_target_parent(&self, path: &ContentPath) -> Result<SPath> {
		if self.inspect(path)? == TargetKind::Incompatible {
			return Err(Error::UnsafePath(self.root.join(path.as_path().as_str())));
		}
		let parent = self
			.root
			.join(path.as_path().as_str())
			.parent()
			.ok_or_else(|| Error::UnsafePath(self.root.clone()))?;
		create_directory_tree(&parent)?;
		Ok(parent)
	}
}

/// Validates durable names without inspecting potentially excluded destination entries.
pub(crate) fn validate_target_names<'a>(paths: impl IntoIterator<Item = &'a ContentPath>) -> Result<()> {
	let mut components = BTreeMap::new();
	for path in paths {
		check_content_location(path.as_path())?;
		register_target_components(&mut components, path)?;
	}
	Ok(())
}

// region:    --- Support

struct DestinationLock(File);

/// Releases the lease even if a forked child still holds the descriptor before exec.
impl Drop for DestinationLock {
	fn drop(&mut self) {
		let _ = self.0.unlock();
	}
}

fn checked_directory(path: &SPath) -> Result<SPath> {
	let resolved = resolve_directory(path, false)?;
	if resolved.as_str() != path.as_str() {
		return Err(Error::UnsafePath(path.clone()));
	}
	require_directory(&resolved)?;
	Ok(resolved)
}

fn init_private_storage(path: &SPath) -> Result<()> {
	ensure_directory(path)?;
	if !has_state_marker(path)?
		&& fs::read_dir(path.as_std_path())
			.map_err(|error| filesystem_error(path, error))?
			.next()
			.is_some()
	{
		return Err(Error::UnsafePath(path.clone()));
	}
	open_lock(&path.join(STATE_MARKER))?;
	let parent = path.parent().ok_or_else(|| Error::UnsafePath(path.clone()))?;
	for dir in [path, &parent] {
		sync_directory(dir).map_err(|error| filesystem_error(dir, error))?;
	}
	Ok(())
}

fn has_state_marker(path: &SPath) -> Result<bool> {
	Ok(metadata(&path.join(STATE_MARKER))?.is_some_and(|meta| meta.is_file() && !is_redirect(&meta)))
}

fn open_state_directory(legacy_root: &SPath, states: &SPath, state_dir: &SPath, identity: &str) -> Result<()> {
	if metadata(state_dir)?.is_none()
		&& metadata(legacy_root)?.is_some_and(|meta| meta.is_dir() && !is_redirect(&meta))
		&& has_state_marker(legacy_root)?
	{
		let legacy = legacy_root.join(identity);
		if metadata(&legacy)?.is_some() {
			require_directory(&legacy)?;
			// Move the journal and manifest together so recovery always sees a single baseline.
			fs::rename(legacy.as_std_path(), state_dir.as_std_path())
				.map_err(|error| filesystem_error(&legacy, error))?;
			for dir in [states, legacy_root] {
				sync_directory(dir).map_err(|error| filesystem_error(dir, error))?;
			}
		}
	}
	ensure_directory(state_dir)
}

fn register_target_components<'a>(
	components: &mut BTreeMap<(&'a str, String), &'a str>,
	path: &'a ContentPath,
) -> Result<()> {
	let raw = path.as_path().as_str();
	let mut offset = 0usize;
	for name in raw.split('/') {
		let parent = &raw[..offset.saturating_sub(1)];
		let key = (parent, name_key(name));
		if let Some(previous) = components.insert(key, name)
			&& previous != name
		{
			return Err(Error::PathCollision(path.as_path().clone()));
		}
		offset += name.len() + 1;
	}
	Ok(())
}

fn absolute(path: &SPath) -> Result<SPath> {
	if path.is_absolute() {
		Ok(path.clone())
	} else {
		let cwd = current_dir().map_err(Error::custom_from_err)?;
		Ok(cwd.join(path.as_str()))
	}
}

fn resolve_directory(path: &SPath, allow_leaf_link: bool) -> Result<SPath> {
	match metadata(path)? {
		Some(meta) => {
			if is_redirect(&meta) && !allow_leaf_link {
				return Err(Error::UnsafePath(path.clone()));
			}
			let resolved = canonicalize(path)?;
			require_directory(&resolved)?;
			Ok(resolved)
		}
		None => {
			let name = path.file_name().ok_or_else(|| Error::UnsafePath(path.clone()))?;
			let parent = path.parent().ok_or_else(|| Error::UnsafePath(path.clone()))?;
			let resolved = resolve_directory(&parent, true)?.join(name);
			if let Some(meta) = metadata(&resolved)?
				&& (is_redirect(&meta) || !meta.is_dir())
			{
				return Err(Error::UnsafePath(resolved));
			}
			Ok(resolved)
		}
	}
}

fn inspect_target(root: &SPath, relative: &ContentPath) -> Result<TargetKind> {
	let mut names = relative.as_path().as_str().split('/').peekable();
	let mut path = root.clone();
	while let Some(name) = names.next() {
		path = path.join(name);
		let Some(meta) = metadata(&path)? else {
			return Ok(TargetKind::Missing);
		};
		if is_redirect(&meta) {
			return Err(Error::UnsafePath(path));
		}
		if names.peek().is_none() {
			return Ok(if meta.is_file() {
				TargetKind::RegularFile
			} else {
				TargetKind::Incompatible
			});
		}
		if !meta.is_dir() {
			return Ok(TargetKind::Incompatible);
		}
	}
	Ok(TargetKind::Missing)
}

fn check_local_overlap(root: &SPath, state: &SPath, coordination: &SPath, local: LocalSource<'_>) -> Result<()> {
	let (requested, file_name) = match local {
		LocalSource::Directory(path) => (path, None),
		LocalSource::File { path, name } => (path, Some(name)),
	};
	let requested = absolute(requested)?;
	let meta =
		metadata(&requested)?.ok_or_else(|| filesystem_error(&requested, io::Error::from(io::ErrorKind::NotFound)))?;
	if is_redirect(&meta)
		|| (if file_name.is_some() {
			!meta.is_file()
		} else {
			!meta.is_dir()
		}) {
		return Err(Error::UnsafePath(requested));
	}
	let source = canonicalize(&requested)?;
	for location in [state, coordination] {
		if overlaps(&source, location) {
			return Err(Error::SourceDestinationOverlap {
				source,
				destination: location.clone(),
			});
		}
	}
	let destination = if let Some(name) = file_name {
		check_content_location(name.as_path())?;
		let target = root.join(name.as_path().as_str());
		let same_file = match inspect_target(root, name)? {
			TargetKind::RegularFile => same_file::is_same_file(source.as_std_path(), target.as_std_path())
				.map_err(|error| filesystem_error(&target, error))?,
			_ => false,
		};
		(overlaps(&source, root) && path_prefix(&source, root) || overlaps(&source, &target) || same_file)
			.then_some(target)
	} else {
		overlaps(&source, root).then(|| root.clone())
	};
	if let Some(destination) = destination {
		return Err(Error::SourceDestinationOverlap { source, destination });
	}
	Ok(())
}

fn check_destination_registration(root: &SPath) -> Result<()> {
	check_managed_overlap(root, false)?;
	let mut ancestor = Some(root.clone());
	while let Some(path) = ancestor {
		let marker = path.join(STATE_MARKER);
		if metadata(&marker)?.is_some() {
			return Err(Error::UnsafePath(path));
		}
		ancestor = path.parent();
	}
	Ok(())
}

fn check_managed_overlap(root: &SPath, include_self: bool) -> Result<()> {
	let mut candidate = Some(root.clone());
	while let Some(path) = candidate {
		candidate = path.parent();
		if (!include_self && path.as_str() == root.as_str()) || candidate.is_none() {
			continue;
		}
		let (Some(parent), Some(name)) = (&candidate, path.file_name()) else {
			continue;
		};
		if let Some(managed) = registered_destination(parent, Some(name))? {
			return Err(Error::OverlappingDestinations {
				destination: root.clone(),
				managed,
			});
		}
	}

	let mut pending = vec![root.clone()];
	while let Some(path) = pending.pop() {
		let Some(meta) = metadata(&path)? else {
			continue;
		};
		if is_redirect(&meta) || !meta.is_dir() {
			return Err(Error::UnsafePath(path));
		}
		if let Some(managed) = registered_destination(&path, None)? {
			return Err(Error::OverlappingDestinations {
				destination: root.clone(),
				managed,
			});
		}
		for entry in fs::read_dir(path.as_std_path()).map_err(|error| filesystem_error(&path, error))? {
			let entry = entry.map_err(|error| filesystem_error(&path, error))?;
			let kind = entry.file_type().map_err(|error| filesystem_error(&path, error))?;
			if kind.is_dir() {
				let child = native_entry(entry, &path)?;
				if name_key(child.name()) == name_key(COORDINATION_DIR) {
					continue;
				}
				let Some(meta) = metadata(&child)? else {
					return Err(Error::UnsafePath(child));
				};
				if !is_redirect(&meta) && meta.is_dir() {
					if !include_self
						&& path.as_str() == root.as_str()
						&& child.name() == STORAGE_DIR
						&& has_state_marker(&child)?
					{
						continue;
					}
					pending.push(child);
				}
			} else if !include_self && entry.file_name().to_str().is_some_and(|name| name_key(name) == STATE_MARKER) {
				return Err(Error::UnsafePath(path));
			}
		}
	}
	Ok(())
}

fn registered_destination(parent: &SPath, name: Option<&str>) -> Result<Option<SPath>> {
	let coordination = parent.join(COORDINATION_DIR);
	let records = coordination.join("destinations");
	for path in [&coordination, &records] {
		match metadata(path)? {
			None => return Ok(None),
			Some(meta) if !is_redirect(&meta) && meta.is_dir() => {}
			Some(_) => return Err(Error::UnsafePath(path.clone())),
		}
	}
	let key = name.map(name_key);
	for entry in fs::read_dir(records.as_std_path()).map_err(|error| filesystem_error(&records, error))? {
		let entry = entry.map_err(|error| filesystem_error(&records, error))?;
		let marker = native_entry(entry, &records)?;
		require_directory(&marker)?;
		let marker_name = marker.file_name().ok_or_else(|| Error::UnsafePath(marker.clone()))?;
		if key.as_ref().is_none_or(|key| *key == name_key(marker_name)) {
			return Ok(Some(parent.join(marker_name)));
		}
	}
	Ok(None)
}

fn check_content_location(path: &SPath) -> Result<()> {
	check_reserved(path)?;
	if path.as_str().split('/').any(|name| name_key(name) == STORAGE_DIR) {
		return Err(Error::UnsafePath(path.clone()));
	}
	Ok(())
}

fn check_reserved(path: &SPath) -> Result<()> {
	if path.as_str().split('/').any(|name| {
		let key = name_key(name);
		matches!(key.as_str(), COORDINATION_DIR | STATE_MARKER)
			|| key.starts_with(PUBLICATION_PREFIX)
			|| (cfg!(windows) && name.contains('~'))
	}) {
		return Err(Error::UnsafePath(path.clone()));
	}
	Ok(())
}

fn overlaps(left: &SPath, right: &SPath) -> bool {
	path_prefix(left, right) || path_prefix(right, left)
}

fn path_prefix(prefix: &SPath, path: &SPath) -> bool {
	path.as_std_path().starts_with(prefix.as_std_path())
		|| path
			.as_str()
			.split('/')
			.map(name_key)
			.zip(prefix.as_str().split('/').map(name_key))
			.all(|(right, left)| right == left)
			&& path.as_str().split('/').count() >= prefix.as_str().split('/').count()
}

/// Reserve case and Unicode aliases conservatively, including on case-sensitive volumes.
fn name_key(name: &str) -> String {
	name.nfkc().flat_map(char::to_uppercase).flat_map(char::to_lowercase).collect()
}

fn create_directory_tree(path: &SPath) -> Result<()> {
	if metadata(path)?.is_some() {
		return require_directory(path);
	}
	let parent = path.parent().ok_or_else(|| Error::UnsafePath(path.clone()))?;
	create_directory_tree(&parent)?;
	if create_directory(path)? {
		sync_directory(&parent).map_err(|error| filesystem_error(&parent, error))?;
	}
	Ok(())
}

/// Flushes directory entries on platforms where the standard library supports it.
pub(crate) fn sync_directory(path: &SPath) -> io::Result<()> {
	#[cfg(unix)]
	{
		File::open(path.as_std_path())?.sync_all()
	}
	#[cfg(not(unix))]
	{
		let _ = path;
		Ok(())
	}
}

fn ensure_directory(path: &SPath) -> Result<()> {
	create_directory(path).map(|_| ())
}

fn create_directory(path: &SPath) -> Result<bool> {
	match fs::create_dir(path.as_std_path()) {
		Ok(()) => Ok(true),
		Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
			require_directory(path)?;
			Ok(false)
		}
		Err(error) => Err(filesystem_error(path, error)),
	}
}

fn require_directory(path: &SPath) -> Result<()> {
	match metadata(path)? {
		Some(meta) if meta.is_dir() && !is_redirect(&meta) => Ok(()),
		_ => Err(Error::UnsafePath(path.clone())),
	}
}

fn open_lock(path: &SPath) -> Result<File> {
	let mut options = OpenOptions::new();
	options.read(true).write(true);
	match options.clone().create_new(true).open(path.as_std_path()) {
		Ok(file) => Ok(file),
		Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
			match metadata(path)? {
				Some(meta) if meta.is_file() && !is_redirect(&meta) => {}
				_ => return Err(Error::UnsafePath(path.clone())),
			}
			options.open(path.as_std_path()).map_err(|error| filesystem_error(path, error))
		}
		Err(error) => Err(filesystem_error(path, error)),
	}
}

fn canonicalize(path: &SPath) -> Result<SPath> {
	let native = fs::canonicalize(path.as_std_path()).map_err(|error| filesystem_error(path, error))?;
	SPath::from_std_path_buf(native).map_err(|_| Error::UnsafePath(path.clone()))
}

fn native_entry(entry: fs::DirEntry, parent: &SPath) -> Result<SPath> {
	SPath::from_std_path_buf(entry.path()).map_err(|_| Error::UnsafePath(parent.clone()))
}

fn metadata(path: &SPath) -> Result<Option<Metadata>> {
	match fs::symlink_metadata(path.as_std_path()) {
		Ok(meta) => Ok(Some(meta)),
		Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
		Err(error) => Err(filesystem_error(path, error)),
	}
}

pub(crate) fn is_redirect(meta: &Metadata) -> bool {
	#[cfg(windows)]
	{
		use std::os::windows::fs::MetadataExt;
		const REPARSE_POINT: u32 = 0x400;
		meta.file_attributes() & REPARSE_POINT != 0
	}
	#[cfg(not(windows))]
	{
		meta.file_type().is_symlink()
	}
}

fn filesystem_error(path: &SPath, source: io::Error) -> Error {
	Error::Filesystem {
		path: path.clone(),
		source,
	}
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "destination-tests.rs"]
mod tests;

// endregion: --- Tests
