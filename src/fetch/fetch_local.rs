#![doc = include_str!("../../docs/rustdoc/fetch/local.md")]

use crate::engine::ContentPath;
use crate::engine::{Content, Operation, SourceFile};
use crate::engine::{Destination, LocalSource, is_redirect};
use crate::engine::{Discovery, FetchTarget, execute};
use crate::engine::{RetrievalMetadata, SourceBinding};
use crate::{Error, FetchLocalParams, FetchOutcome, GrabrTx, ResourceKind, Result};
use simple_fs::{SPath, current_dir};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;

/// Copies a local file or synchronizes a local directory into the requested destination.
///
/// An explicitly requested symbolic link is rejected. Symbolic links encountered while
/// walking a directory are skipped. Run this future on Tokio with time enabled if a
/// timeout is configured.
#[doc = include_str!("../../docs/rustdoc/fetch/local/fetch_local.md")]
pub async fn fetch_local(params: FetchLocalParams, tx: impl Into<Option<GrabrTx>>) -> Result<FetchOutcome> {
	let FetchLocalParams {
		path,
		dest_dir,
		options,
	} = params;
	execute(
		options,
		tx.into(),
		move |operation| prepare(operation, &path, &dest_dir),
		|operation, _, input| discover(operation, input),
		open,
	)
	.await
}

// region:    --- Support

struct LocalInput {
	root: SourceEntry,
	name: Option<ContentPath>,
}

struct SourceEntry {
	path: SPath,
	metadata: Metadata,
}

struct LocalReader {
	entry: SourceEntry,
	file: File,
}

fn prepare(operation: &Operation, requested: &SPath, dest_dir: &SPath) -> Result<(FetchTarget, LocalInput)> {
	let requested = if requested.is_absolute() {
		requested.clone()
	} else {
		current_dir().map_err(Error::custom_from_err)?.join(requested.as_str())
	};
	let metadata = fs::symlink_metadata(requested.as_std_path()).map_err(|error| filesystem(&requested, error))?;
	if is_redirect(&metadata) {
		return Err(Error::UnsafePath(requested));
	}
	let name = if metadata.is_dir() {
		None
	} else if metadata.is_file() {
		let name = requested.file_name().ok_or_else(|| Error::UnsafePath(requested.clone()))?;
		Some(ContentPath::from_filename(name)?)
	} else {
		return Err(Error::UnsupportedSource(requested));
	};

	let root = SourceEntry {
		path: canonical(&requested)?,
		metadata,
	};
	root.verify_path()?;
	let (local, kind) = match &name {
		Some(name) => (LocalSource::File { path: &root.path, name }, ResourceKind::LocalFile),
		None => (LocalSource::Directory(&root.path), ResourceKind::LocalDir),
	};
	let binding = SourceBinding::local(&root.path, name.is_none())?;
	let destination = Destination::acquire(dest_dir, &operation.options, Some(local))?;
	let source = root.path.as_str().to_owned();
	Ok((
		FetchTarget {
			destination,
			binding,
			source,
			kind,
		},
		LocalInput { root, name },
	))
}

fn discover(operation: &Operation, input: LocalInput) -> Result<Discovery<SourceEntry>> {
	operation.check_deadline()?;
	let LocalInput { root, name } = input;
	root.verify_path()?;
	let mut files = Vec::new();
	if let Some(name) = name {
		files.push(discovered_file(name, root));
	} else {
		let root_path = root.path.clone();
		let mut pending = vec![root];
		while let Some(directory) = pending.pop() {
			operation.check_deadline()?;
			directory.verify_path()?;
			let entries =
				fs::read_dir(directory.path.as_std_path()).map_err(|error| filesystem(&directory.path, error))?;
			for entry in entries {
				operation.check_deadline()?;
				let entry = entry.map_err(|error| filesystem(&directory.path, error))?;
				let native = entry.path();
				let metadata = fs::symlink_metadata(&native).map_err(|error| filesystem(&directory.path, error))?;
				if is_redirect(&metadata) {
					continue;
				}
				let relative = native
					.strip_prefix(root_path.as_std_path())
					.map_err(|_| Error::UnsafePath(directory.path.clone()))?;
				let relative = ContentPath::from_native(relative)?;
				let path = root_path.join(relative.as_path().as_str());
				if metadata.is_dir() {
					pending.push(SourceEntry { path, metadata });
				} else if metadata.is_file() {
					files.push(discovered_file(relative, SourceEntry { path, metadata }));
				} else {
					return Err(Error::UnsupportedSource(path));
				}
			}
			directory.verify_path()?;
		}
	}
	Ok(Discovery {
		files,
		retrieval: RetrievalMetadata::None,
		unselected_bytes_transferred: 0,
		cache_staged: None,
	})
}

fn discovered_file(path: ContentPath, entry: SourceEntry) -> (ContentPath, SourceFile<SourceEntry>) {
	let exact_size = Some(entry.metadata.len());
	(
		path,
		SourceFile {
			exact_size,
			value: entry,
		},
	)
}

fn open(entry: SourceEntry) -> Result<Content<LocalReader>> {
	entry.verify_path()?;
	let file = File::open(entry.path.as_std_path()).map_err(|error| filesystem(&entry.path, error))?;
	entry.verify_metadata(&file.metadata().map_err(|error| filesystem(&entry.path, error))?)?;
	entry.verify_path()?;
	Ok(Content::Read {
		reader: LocalReader { entry, file },
		transferred: true,
	})
}

/// Rechecks observations without claiming a filesystem snapshot or pinning parent directories.
impl SourceEntry {
	fn verify_path(&self) -> Result<()> {
		let metadata = fs::symlink_metadata(self.path.as_std_path()).map_err(|error| filesystem(&self.path, error))?;
		self.verify_metadata(&metadata)?;
		if canonical(&self.path)? != self.path {
			return Err(Error::InconsistentSource(self.path.clone()));
		}
		Ok(())
	}

	fn verify_metadata(&self, current: &Metadata) -> Result<()> {
		let initial = &self.metadata;
		if is_redirect(current)
			|| initial.is_file() != current.is_file()
			|| initial.is_dir() != current.is_dir()
			|| initial.len() != current.len()
			|| initial.modified().map_err(|error| filesystem(&self.path, error))?
				!= current.modified().map_err(|error| filesystem(&self.path, error))?
			|| !same_observation(initial, current)
		{
			return Err(Error::InconsistentSource(self.path.clone()));
		}
		Ok(())
	}
}

/// Verifies the open file and its current path when staging reaches EOF.
impl Read for LocalReader {
	fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
		let count = self.file.read(buffer)?;
		if count == 0 && !buffer.is_empty() {
			self.entry.verify_metadata(&self.file.metadata()?).map_err(io::Error::other)?;
			self.entry.verify_path().map_err(io::Error::other)?;
		}
		Ok(count)
	}
}

#[cfg(unix)]
fn same_observation(initial: &Metadata, current: &Metadata) -> bool {
	use std::os::unix::fs::MetadataExt;

	(initial.dev(), initial.ino(), initial.ctime(), initial.ctime_nsec())
		== (current.dev(), current.ino(), current.ctime(), current.ctime_nsec())
}

#[cfg(not(unix))]
fn same_observation(initial: &Metadata, current: &Metadata) -> bool {
	initial.created().ok() == current.created().ok()
}

fn canonical(path: &SPath) -> Result<SPath> {
	let native = fs::canonicalize(path.as_std_path()).map_err(|error| filesystem(path, error))?;
	let resolved = SPath::from_std_path(&native).map_err(|_| Error::UnsafePath(path.clone()))?;
	#[cfg(unix)]
	if resolved.as_std_path() != Path::new(&native) {
		return Err(Error::UnsafePath(path.clone()));
	}
	Ok(resolved)
}

fn filesystem(path: &SPath, source: io::Error) -> Error {
	Error::Filesystem {
		path: path.clone(),
		source,
	}
}

// endregion: --- Support
