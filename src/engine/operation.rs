#![doc = include_str!("../../docs/rustdoc/engine/operation.md")]

use super::destination::Destination;
use super::selection::{ContentPath, Selection, check_path_collisions};
use crate::{Error, FetchOptions, Result};
use simple_fs::SPath;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use tempfile::{Builder, TempDir};

/// Controls selection, retrieval, and deadline checks throughout one fetch.
pub(crate) struct Operation {
	pub(crate) options: FetchOptions,
	pub(crate) selection: Selection,
	deadline: Option<Instant>,
	cancelled: AtomicBool,
}

/// A discovered entry with an exact size, or no size commitment.
pub(crate) struct SourceFile<T> {
	/// Use `None` for missing or unreliable metadata. The stream then determines the size.
	pub(crate) exact_size: Option<u64>,
	pub(crate) value: T,
}

/// A complete, filtered, ordered listing with its exact sizes already charged.
pub(crate) struct Selected<T> {
	files: Vec<(ContentPath, SourceFile<T>)>,
	known_bytes: u64,
}

/// How to obtain or reuse the source content for one selected path.
pub(crate) enum Content<R> {
	/// Stage a stream. Reads from reusable local cache content do not count as source transfers.
	Read { reader: R, transferred: bool },

	/// Content already verified by the caller and not needed in staging.
	#[allow(dead_code, reason = "Cache reuse is not wired into a production adapter yet")]
	Verified { size: u64, hash: blake3::Hash },
}

/// A complete batch. Dropping it removes its workspace before releasing the destination lease.
pub(crate) struct StagedBatch {
	pub(crate) files: Vec<StagedFile>,
	pub(crate) logical_size: u64,
	pub(crate) bytes_transferred: u64,
	_workspace: Workspace,
}

/// Verified source content for one selected path.
pub(crate) struct StagedFile {
	pub(crate) path: ContentPath,
	pub(crate) logical_size: u64,
	pub(crate) hash: blake3::Hash,
	pub(crate) payload: Option<StagedPayload>,
	pub(crate) bytes_transferred: u64,
}

/// Payload materialized inside the batch workspace.
pub(crate) struct StagedPayload {
	pub(crate) path: SPath,
	pub(crate) size: u64,
}

/// Construction
impl Operation {
	pub(crate) fn new(options: FetchOptions) -> Result<Self> {
		let started = Instant::now();
		let deadline = options
			.timeout
			.map(|timeout| {
				started
					.checked_add(timeout)
					.ok_or_else(|| Error::InvalidConfiguration("operation timeout exceeds the clock range".into()))
			})
			.transpose()?;
		if options.concurrency == 0 {
			return Err(Error::InvalidConfiguration(
				"concurrency must be greater than zero".into(),
			));
		}

		check_deadline(deadline)?;
		let selection = Selection::compile(&options)?;
		check_deadline(deadline)?;
		Ok(Self {
			options,
			selection,
			deadline,
			cancelled: AtomicBool::new(false),
		})
	}
}

/// Operation checks and selection
impl Operation {
	pub(crate) fn deadline(&self) -> Option<Instant> {
		self.deadline
	}

	pub(crate) fn check_deadline(&self) -> Result<()> {
		check_deadline(self.deadline)?;
		if self.cancelled.load(Ordering::Relaxed) {
			return Err(Error::custom("fetch cancelled"));
		}
		Ok(())
	}

	pub(crate) fn cancel(&self) {
		self.cancelled.store(true, Ordering::Relaxed);
	}

	pub(crate) fn output_path(&self, path: &ContentPath) -> Result<ContentPath> {
		if self.options.html_to_md == Some(true)
			&& let Some(stem) = path.html_stem()
		{
			return ContentPath::from_slash_path(&format!("{stem}.md"));
		}
		Ok(path.clone())
	}

	pub(crate) fn matches_source_path(&self, path: &ContentPath) -> Result<bool> {
		if self.options.html_to_md == Some(true) {
			return Ok(self.selection.matches(&self.output_path(path)?));
		}
		Ok(self.selection.matches(path))
	}

	pub(crate) fn select<T>(&self, discovery: Result<Vec<(ContentPath, SourceFile<T>)>>) -> Result<Selected<T>> {
		self.check_deadline()?;
		let files = if self.options.html_to_md == Some(true) {
			let discovered = discovery?;
			check_path_collisions(discovered.iter().map(|(path, _)| path))?;
			let mapped = discovered
				.into_iter()
				.map(|(path, file)| {
					self.check_deadline()?;
					Ok((self.output_path(&path)?, (path, file)))
				})
				.collect::<Result<Vec<_>>>()?;
			self.selection
				.select_discovered(Ok(mapped))?
				.into_iter()
				.map(|(_, source)| source)
				.collect()
		} else {
			self.selection.select_discovered(discovery)?
		};
		if let Some(limit) = self.options.max_files
			&& files.len() > limit
		{
			return Err(Error::MaxFilesExceeded {
				limit,
				actual: files.len(),
			});
		}

		let mut known_bytes = 0;
		for (_, file) in &files {
			self.check_deadline()?;
			if let Some(size) = file.exact_size {
				known_bytes = add_bytes(known_bytes, size, self.options.max_size)?;
			}
		}
		self.check_deadline()?;
		Ok(Selected { files, known_bytes })
	}
}

/// Staged retrieval
impl Operation {
	/// Use a selection from this operation. `open` must use bounded I/O waits for remote readers.
	/// A timeout or dropped future stops workers at their next checkpoint. An in-flight blocking
	/// call can finish later, with the workspace and destination lease still held by the worker.
	pub(crate) async fn stage<T, R, F>(
		&self,
		destination: Arc<Destination>,
		selected: Selected<T>,
		open: F,
	) -> Result<StagedBatch>
	where
		T: Send + 'static,
		R: Read,
		F: Fn(T) -> Result<Content<R>> + Send + Sync + 'static,
	{
		self.check_deadline()?;
		let stop = Arc::new(AtomicBool::new(false));
		let _cancel_on_drop = CancelOnDrop(Arc::clone(&stop));
		let retrieval = Retrieval {
			deadline: self.deadline,
			max_size: self.options.max_size,
			bytes: Mutex::new(selected.known_bytes),
			stop,
		};
		let concurrency = self.options.concurrency;
		let task = tokio::task::spawn_blocking(move || retrieval.run(destination, selected.files, concurrency, open));
		let finished = match self.deadline {
			Some(deadline) => tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), task)
				.await
				.map_err(|_| Error::Timeout)?,
			None => task.await,
		};
		self.check_deadline()?;
		finished.map_err(|_| Error::custom("staging coordinator did not finish normally"))?
	}
}

/// Selected paths and metadata
impl<T> Selected<T> {
	pub(crate) fn files(&self) -> &[(ContentPath, SourceFile<T>)] {
		&self.files
	}
}

/// Output preparation
impl StagedBatch {
	/// Keeps source payloads intact for the HTTP validator cache and stages transformed bytes separately.
	pub(crate) fn transform_html(&mut self, operation: &Operation) -> Result<()> {
		let to_md = operation.options.html_to_md == Some(true);
		let slim = operation.options.html_slim.unwrap_or(to_md);
		if !slim && !to_md {
			return Ok(());
		}

		let mut logical_size = 0;
		for (index, file) in self.files.iter_mut().enumerate() {
			operation.check_deadline()?;
			if file.path.html_stem().is_some() {
				let payload = file
					.payload
					.as_ref()
					.ok_or_else(|| Error::custom("HTML transformation needs a staged source payload"))?;
				let html = fs::read_to_string(payload.path.as_std_path())
					.map_err(|error| staging_error(&payload.path, error))?;
				operation.check_deadline()?;
				let html = if slim {
					htmlr::slim(&html, None).map_err(Error::custom_from_err)?
				} else {
					html
				};
				operation.check_deadline()?;
				let transformed = if to_md {
					htmlr::to_md(&html, None).map_err(Error::custom_from_err)?
				} else {
					html
				};
				operation.check_deadline()?;

				let output = self._workspace.path.join(format!("output-{index}"));
				let mut writer = OpenOptions::new()
					.write(true)
					.create_new(true)
					.open(output.as_std_path())
					.map_err(|error| staging_error(&output, error))?;
				writer
					.write_all(transformed.as_bytes())
					.map_err(|error| staging_error(&output, error))?;
				writer.flush().map_err(|error| staging_error(&output, error))?;

				let size = u64::try_from(transformed.len()).map_err(|_| Error::AccountingOverflow)?;
				file.path = operation.output_path(&file.path)?;
				file.logical_size = size;
				file.hash = blake3::hash(transformed.as_bytes());
				file.payload = Some(StagedPayload { path: output, size });
			}
			logical_size = add_bytes(logical_size, file.logical_size, None)?;
		}
		self.logical_size = logical_size;
		operation.check_deadline()
	}
}

// region:    --- Support

const RUN_PREFIX: &str = "run-";

struct Workspace {
	_dir: TempDir,
	path: SPath,
	_destination: Arc<Destination>,
}

struct Retrieval {
	deadline: Option<Instant>,
	max_size: Option<u64>,
	bytes: Mutex<u64>,
	stop: Arc<AtomicBool>,
}

struct CancelOnDrop(Arc<AtomicBool>);

/// Cancellation when the caller stops waiting
impl Drop for CancelOnDrop {
	fn drop(&mut self) {
		self.0.store(true, Ordering::Relaxed);
	}
}

/// Workspace setup and abandoned batch cleanup
impl Workspace {
	fn new(destination: Arc<Destination>, retrieval: &Retrieval) -> Result<Self> {
		let root = destination.staging_root()?;
		for entry in fs::read_dir(root.as_std_path()).map_err(|error| staging_error(&root, error))? {
			if !retrieval.should_continue()? {
				return Err(Error::custom("staging cancelled"));
			}
			let entry = entry.map_err(|error| staging_error(&root, error))?;
			let name = entry.file_name();
			if !name.to_str().is_some_and(|name| name.starts_with(RUN_PREFIX)) {
				continue;
			}

			let path = SPath::from_std_path_buf(entry.path()).map_err(|_| Error::UnsafePath(root.clone()))?;
			let kind = entry.file_type().map_err(|error| staging_error(&path, error))?;
			if !kind.is_dir() || kind.is_symlink() {
				return Err(Error::UnsafePath(path));
			}
			fs::remove_dir_all(path.as_std_path()).map_err(|error| staging_error(&path, error))?;
		}

		let dir = Builder::new()
			.prefix(RUN_PREFIX)
			.tempdir_in(root.as_std_path())
			.map_err(|error| staging_error(&root, error))?;
		let path = SPath::from_std_path(dir.path()).map_err(|_| Error::UnsafePath(root))?;
		Ok(Self {
			_dir: dir,
			path,
			_destination: destination,
		})
	}
}

/// Bounded workers and ordered batch assembly
impl Retrieval {
	fn run<T, R, F>(
		&self,
		destination: Arc<Destination>,
		files: Vec<(ContentPath, SourceFile<T>)>,
		concurrency: usize,
		open: F,
	) -> Result<StagedBatch>
	where
		T: Send,
		R: Read,
		F: Fn(T) -> Result<Content<R>> + Sync,
	{
		if !self.should_continue()? {
			return Err(Error::custom("staging cancelled"));
		}
		let count = files.len();
		let workspace = Workspace::new(destination, self)?;
		let jobs = Mutex::new(files.into_iter().enumerate());
		let mut completed = thread::scope(|scope| {
			let mut workers = Vec::new();
			let mut failure = None;
			for _ in 0..count.min(concurrency) {
				let jobs = &jobs;
				let path = &workspace.path;
				let open = &open;
				match thread::Builder::new().spawn_scoped(scope, move || {
					let work = || {
						let mut completed = Vec::new();
						while self.should_continue()? {
							let job = jobs.lock().map_err(|_| Error::custom("staging queue unavailable"))?.next();
							let Some((index, (relative, file))) = job else {
								break;
							};
							if !self.should_continue()? {
								break;
							}
							let content = open(file.value)?;
							if let Some(staged) = self.stage_file(path, index, relative, file.exact_size, content)? {
								completed.push((index, staged));
							}
						}
						Ok::<_, Error>(completed)
					};
					work().inspect_err(|_| self.stop.store(true, Ordering::Relaxed))
				}) {
					Ok(worker) => workers.push(worker),
					Err(error) => {
						self.stop.store(true, Ordering::Relaxed);
						failure = Some(staging_error(path, error));
						break;
					}
				}
			}

			let mut completed = Vec::new();
			for worker in workers {
				match worker.join() {
					Ok(Ok(files)) => completed.extend(files),
					Ok(Err(error)) => {
						failure.get_or_insert(error);
					}
					Err(_) => {
						self.stop.store(true, Ordering::Relaxed);
						failure.get_or_insert_with(|| Error::custom("staging worker panicked"));
					}
				}
			}
			failure.map_or(Ok(completed), Err)
		})?;

		if !self.should_continue()? || completed.len() != count {
			return Err(Error::custom("staging did not complete"));
		}
		completed.sort_unstable_by_key(|(index, _)| *index);
		let mut logical_size = 0;
		let mut bytes_transferred = 0;
		let mut files = Vec::with_capacity(count);
		for (_, file) in completed {
			check_deadline(self.deadline)?;
			logical_size = add_bytes(logical_size, file.logical_size, self.max_size)?;
			bytes_transferred = add_bytes(bytes_transferred, file.bytes_transferred, None)?;
			files.push(file);
		}
		Ok(StagedBatch {
			files,
			logical_size,
			bytes_transferred,
			_workspace: workspace,
		})
	}
}

/// Per-file staging and shared byte accounting
impl Retrieval {
	fn stage_file<R: Read>(
		&self,
		workspace: &SPath,
		index: usize,
		path: ContentPath,
		exact_size: Option<u64>,
		content: Content<R>,
	) -> Result<Option<StagedFile>> {
		if !self.should_continue()? {
			return Ok(None);
		}
		let (size, hash, payload, bytes_transferred) = match content {
			Content::Verified { size, hash } => {
				if exact_size.is_some_and(|expected| size != expected) {
					return Err(Error::InconsistentSource(path.as_path().clone()));
				}
				if exact_size.is_none() {
					self.charge(size)?;
				}
				(size, hash, None, 0)
			}
			Content::Read {
				mut reader,
				transferred,
			} => {
				let target = workspace.join(index.to_string());
				let mut output = OpenOptions::new()
					.write(true)
					.create_new(true)
					.open(target.as_std_path())
					.map_err(|error| staging_error(&target, error))?;
				let mut size = 0;
				let mut hash = blake3::Hasher::new();
				let mut buf = [0; 32 * 1024];
				loop {
					if !self.should_continue()? {
						return Ok(None);
					}
					let n = match reader.read(&mut buf) {
						Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
						result => result.map_err(read_error)?,
					};
					if !self.should_continue()? {
						return Ok(None);
					}
					if n == 0 {
						break;
					}
					let chunk = buf.get(..n).ok_or_else(|| Error::InconsistentSource(path.as_path().clone()))?;
					let read_size = u64::try_from(n).map_err(|_| Error::AccountingOverflow)?;
					size = add_bytes(size, read_size, None)?;
					match exact_size {
						Some(expected) if size > expected => {
							return Err(Error::InconsistentSource(path.as_path().clone()));
						}
						None => self.charge(read_size)?,
						_ => {}
					}
					output.write_all(chunk).map_err(|error| staging_error(&target, error))?;
					hash.update(chunk);
				}
				if exact_size.is_some_and(|expected| size != expected) {
					return Err(Error::InconsistentSource(path.as_path().clone()));
				}
				output.flush().map_err(|error| staging_error(&target, error))?;
				(
					size,
					hash.finalize(),
					Some(StagedPayload { path: target, size }),
					if transferred { size } else { 0 },
				)
			}
		};
		Ok(Some(StagedFile {
			path,
			logical_size: size,
			hash,
			payload,
			bytes_transferred,
		}))
	}

	fn charge(&self, added: u64) -> Result<()> {
		let mut bytes = self
			.bytes
			.lock()
			.map_err(|_| Error::custom("staging byte budget unavailable"))?;
		*bytes = add_bytes(*bytes, added, self.max_size)?;
		Ok(())
	}

	fn should_continue(&self) -> Result<bool> {
		check_deadline(self.deadline)?;
		Ok(!self.stop.load(Ordering::Relaxed))
	}
}

fn check_deadline(deadline: Option<Instant>) -> Result<()> {
	if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
		Err(Error::Timeout)
	} else {
		Ok(())
	}
}

fn add_bytes(current: u64, added: u64, limit: Option<u64>) -> Result<u64> {
	let actual = current.checked_add(added).ok_or(Error::AccountingOverflow)?;
	if let Some(limit) = limit
		&& actual > limit
	{
		return Err(Error::MaxSizeExceeded { limit, actual });
	}
	Ok(actual)
}

fn staging_error(path: &SPath, source: io::Error) -> Error {
	Error::StagingFailed {
		path: path.clone(),
		source,
	}
}

pub(crate) fn read_error(error: io::Error) -> Error {
	match error.get_ref().and_then(|source| source.downcast_ref::<Error>()) {
		Some(Error::InconsistentSource(path)) => Error::InconsistentSource(path.clone()),
		Some(Error::HttpTransport { timeout }) => Error::HttpTransport { timeout: *timeout },
		Some(Error::Timeout) => Error::Timeout,
		_ => Error::Io(error),
	}
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "operation-tests.rs"]
mod tests;

// endregion: --- Tests
