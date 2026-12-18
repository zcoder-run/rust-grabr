#![doc = include_str!("../../docs/rustdoc/engine/execute.md")]

use super::destination::Destination;
use super::operation::{Content, Operation, SourceFile, StagedBatch};
use super::selection::ContentPath;
use super::sync::publication;
use super::sync::{RetrievalMetadata, SourceBinding};
use crate::{Entry, Error, Event, FetchOptions, FetchOutcome, GrabrTx, InvocationId, ResourceKind, Result};
use std::io::Read;
use std::sync::Arc;

/// Resolved source identity and the destination lease for the entire fetch.
pub(crate) struct FetchTarget {
	pub(crate) destination: Destination,
	pub(crate) binding: SourceBinding,
	pub(crate) source: String,
	pub(crate) kind: ResourceKind,
}

/// An authoritative listing and the retrieval metadata to persist on success.
pub(crate) struct Discovery<T> {
	pub(crate) files: Vec<(ContentPath, SourceFile<T>)>,
	pub(crate) retrieval: RetrievalMetadata,
	pub(crate) unselected_bytes_transferred: u64,
	pub(crate) cache_staged: Option<CacheStaged>,
}

/// An optional cache write under the destination lease after complete staging.
pub(crate) type CacheStaged = Box<dyn FnOnce(&Destination, &StagedBatch) + Send>;

/// Adapts source entries without changing metadata or accounting.
impl<T> Discovery<T> {
	pub(crate) fn map<U>(self, mut map: impl FnMut(T) -> U) -> Discovery<U> {
		Discovery {
			files: self
				.files
				.into_iter()
				.map(|(path, file)| {
					(
						path,
						SourceFile {
							exact_size: file.exact_size,
							value: map(file.value),
						},
					)
				})
				.collect(),
			retrieval: self.retrieval,
			unselected_bytes_transferred: self.unselected_bytes_transferred,
			cache_staged: self.cache_staged,
		}
	}
}

/// Runs the shared synchronization pipeline for a blocking discovery and reader adapter.
pub(crate) async fn execute<S, T, R>(
	options: FetchOptions,
	tx: Option<GrabrTx>,
	prepare: impl FnOnce(&Operation) -> Result<(FetchTarget, S)> + Send + 'static,
	discover: impl FnOnce(&Operation, &mut FetchTarget, S) -> Result<Discovery<T>> + Send + 'static,
	open: impl Fn(T) -> Result<Content<R>> + Send + Sync + 'static,
) -> Result<FetchOutcome>
where
	T: Send + 'static,
	R: Read,
{
	let Some(tx) = tx else {
		return execute_inner(options, prepare, discover, open).await;
	};

	let invocation_id = InvocationId::new();
	let _ = tx.try_send(Event::FetchStarted { invocation_id });
	let result = execute_inner(options, prepare, discover, open).await;
	let terminal = if let Ok(report) = &result {
		for file in &report.files {
			let _ = tx.try_send(Event::Entry {
				invocation_id,
				entry: Entry {
					source: report.source.clone(),
					dest_dir: report.dest_dir.clone(),
					file: file.clone(),
				},
			});
		}
		Event::FetchCompleted { invocation_id }
	} else {
		Event::FetchFailed { invocation_id }
	};
	let _ = tx.try_send(terminal);
	result
}

// region:    --- Support

async fn execute_inner<S, T, R>(
	options: FetchOptions,
	prepare: impl FnOnce(&Operation) -> Result<(FetchTarget, S)> + Send + 'static,
	discover: impl FnOnce(&Operation, &mut FetchTarget, S) -> Result<Discovery<T>> + Send + 'static,
	open: impl Fn(T) -> Result<Content<R>> + Send + Sync + 'static,
) -> Result<FetchOutcome>
where
	T: Send + 'static,
	R: Read,
{
	let operation = Arc::new(Operation::new(options)?);
	let _cancel = CancelOnDrop(Arc::clone(&operation));
	let setup = Arc::clone(&operation);
	let (target, selected, retrieval, unselected_bytes, cache_staged) = blocking(move || {
		setup.check_deadline()?;
		let (mut target, source) = prepare(&setup)?;
		let manifest = publication::recover(&setup, &target.destination, &target.binding)?;
		let discovery = discover(&setup, &mut target, source)?;
		let selected = setup.select(Ok(discovery.files))?;
		let reserved = manifest.reserved_paths();
		if setup.options.html_to_md == Some(true) {
			let paths = selected
				.files()
				.iter()
				.map(|(path, _)| setup.output_path(path))
				.collect::<Result<Vec<_>>>()?;
			target
				.destination
				.validate_targets(paths.iter().filter(|path| !reserved.blocks(path)))?;
		} else {
			target.destination.validate_targets(
				selected
					.files()
					.iter()
					.map(|(path, _)| path)
					.filter(|path| !reserved.blocks(path)),
			)?;
		}
		Ok((
			target,
			selected,
			discovery.retrieval,
			discovery.unselected_bytes_transferred,
			discovery.cache_staged,
		))
	})
	.await?;

	let FetchTarget {
		destination,
		binding,
		source,
		kind,
	} = target;
	let destination = Arc::new(destination);
	let mut batch = operation.stage(Arc::clone(&destination), selected, open).await?;
	blocking(move || {
		operation.check_deadline()?;
		debug_assert!(batch.bytes_transferred <= batch.logical_size);
		let bytes_transferred = batch
			.bytes_transferred
			.checked_add(unselected_bytes)
			.ok_or(Error::AccountingOverflow)?;
		if let Some(cache_staged) = cache_staged {
			cache_staged(&destination, &batch);
		}
		batch.transform_html(&operation)?;
		let files = publication::publish(&operation, &destination, &binding, &batch, retrieval)?;
		Ok(FetchOutcome::from_report(
			source,
			kind,
			destination.root.clone(),
			files,
			bytes_transferred,
		))
	})
	.await
}

struct CancelOnDrop(Arc<Operation>);

/// Stops detached blocking work at its next operation checkpoint.
impl Drop for CancelOnDrop {
	fn drop(&mut self) {
		self.0.cancel();
	}
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
	tokio::task::spawn_blocking(work)
		.await
		.map_err(|_| Error::custom("fetch worker did not finish normally"))?
}

// endregion: --- Support
