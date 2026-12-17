use super::*;
use std::io::Cursor;
use std::sync::Barrier;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_operation_select_enforces_limits_after_filtering() -> Result<()> {
	// -- Setup & Fixtures
	let options = FetchOptions::default()
		.with_include(["*.md"])
		.with_max_files(2)
		.with_max_size(6);
	let operation = Operation::new(options.clone())?;
	let listing = || -> Result<_> {
		Ok(vec![
			entry("excluded.txt", Some(99), ())?,
			entry("unchanged.md", Some(2), ())?,
			entry("conflicting.md", Some(4), ())?,
		])
	};

	// -- Exec & Check
	let selected = operation.select(Ok(listing()?))?;
	assert_eq!(selected.known_bytes, 6);
	assert_eq!(selected.files().len(), 2);
	assert_eq!(selected.files()[0].0.as_path().as_str(), "conflicting.md");

	for (max_files, max_size) in [(3, 7), (2, 6)] {
		let operation = Operation::new(options.clone().with_max_files(max_files).with_max_size(max_size))?;
		assert!(operation.select(Ok(listing()?)).is_ok());
	}
	let too_many = Operation::new(options.clone().with_max_files(1))?;
	assert!(matches!(
		too_many.select(Ok(listing()?)),
		Err(Error::MaxFilesExceeded { limit: 1, actual: 2 })
	));
	let too_large = Operation::new(options.with_max_size(5))?;
	assert!(matches!(
		too_large.select(Ok(listing()?)),
		Err(Error::MaxSizeExceeded { limit: 5, actual: 6 })
	));
	Ok(())
}

#[test]
fn test_operation_select_zero_limits_and_overflow() -> Result<()> {
	// -- Setup & Fixtures
	let zero = Operation::new(FetchOptions::default().with_max_files(0).with_max_size(0))?;
	let zero_bytes = Operation::new(FetchOptions::default().with_max_size(0))?;
	let unbounded = Operation::new(FetchOptions::default())?;

	// -- Exec & Check
	assert!(zero.select::<()>(Ok(Vec::new())).is_ok());
	assert!(matches!(
		zero.select(Ok(vec![entry("empty", Some(0), ())?])),
		Err(Error::MaxFilesExceeded { limit: 0, actual: 1 })
	));
	assert!(zero_bytes.select(Ok(vec![entry("empty", Some(0), ())?])).is_ok());
	assert!(matches!(
		unbounded.select(Ok(vec![entry("a", Some(u64::MAX), ())?, entry("b", Some(1), ())?])),
		Err(Error::AccountingOverflow)
	));
	assert!(matches!(
		Operation::new(FetchOptions::default().with_concurrency(0)),
		Err(Error::InvalidConfiguration(_))
	));
	Ok(())
}

#[test]
fn test_operation_stage_distinguishes_logical_staged_and_transferred_bytes() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, destination) = fixture("test_operation_stage_distinguishes_logical_staged_and_transferred_bytes")?;
	let state = destination.state_dir.canonicalize()?;
	let staging = destination.staging_root()?;
	let abandoned = staging.join("run-abandoned");
	simple_fs::ensure_dir(&abandoned)?;
	fs::write(abandoned.join("0").as_std_path(), b"old staging content")?;
	let manifest = state.join("manifest.json");
	fs::write(manifest.as_std_path(), b"durable state")?;
	let operation = Operation::new(FetchOptions::default().with_max_size(9))?;
	let selected = operation.select(Ok(vec![
		entry(
			"z.md",
			None,
			Content::Read {
				reader: Cursor::new(&b"new"[..]),
				transferred: true,
			},
		)?,
		entry(
			"a.md",
			Some(4),
			Content::Verified {
				size: 4,
				hash: blake3::hash(b"same"),
			},
		)?,
		entry(
			"b.md",
			Some(2),
			Content::Read {
				reader: Cursor::new(&b"ok"[..]),
				transferred: false,
			},
		)?,
	]))?;

	// -- Exec
	let batch = runtime.block_on(operation.stage(destination, selected, Ok))?;

	// -- Check
	assert_eq!(batch.logical_size, 9);
	assert_eq!(batch.bytes_transferred, 3);
	let [a, b, z] = batch.files.as_slice() else {
		return Err("Should report three files".into());
	};
	assert_eq!(a.path.as_path().as_str(), "a.md");
	assert_eq!(a.logical_size, 4);
	assert!(a.payload.is_none());
	let cached = b.payload.as_ref().ok_or("Cache content should be staged")?;
	assert_eq!(cached.size, 2);
	assert_eq!(b.bytes_transferred, 0);
	let payload = z.payload.as_ref().ok_or("New content should be staged")?;
	assert_eq!(z.path.as_path().as_str(), "z.md");
	assert!(payload.path.starts_with(staging.as_std_path()));
	assert_eq!(payload.size, 3);
	assert_eq!(z.hash, blake3::hash(b"new"));
	assert_eq!(fs::read(payload.path.as_std_path())?, b"new");
	let workspace = batch._workspace.path.clone();
	assert!(!abandoned.exists());
	drop(batch);
	assert!(!workspace.exists());
	assert_eq!(fs::read(manifest.as_std_path())?, b"durable state");
	Ok(())
}

#[test]
fn test_operation_stage_shares_budget_across_workers() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, destination) = fixture("test_operation_stage_shares_budget_across_workers")?;
	let operation = Operation::new(FetchOptions::default().with_concurrency(2).with_max_size(5))?;
	let selected = operation.select(Ok(vec![
		entry("a", None, Cursor::new(b"12"))?,
		entry("b", None, Cursor::new(b"34"))?,
		entry("known", Some(2), Cursor::new(b"56"))?,
	]))?;
	let start = Barrier::new(2);

	// -- Exec
	let result = runtime.block_on(operation.stage(Arc::clone(&destination), selected, move |reader| {
		if *reader.get_ref() != b"56" {
			start.wait();
		}
		Ok(Content::Read {
			reader,
			transferred: true,
		})
	}));

	// -- Check
	assert!(matches!(result, Err(Error::MaxSizeExceeded { limit: 5, actual: 6 })));
	assert_eq!(fs::read_dir(destination.staging_root()?.as_std_path())?.count(), 0);
	Ok(())
}

#[test]
fn test_operation_stage_bounds_active_work_and_preserves_order() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, destination) = fixture("test_operation_stage_bounds_active_work_and_preserves_order")?;
	let operation = Operation::new(FetchOptions::default().with_concurrency(2))?;
	let selected = operation.select(Ok(vec![
		entry("c", Some(1), 2)?,
		entry("b", Some(1), 1)?,
		entry("a", Some(1), 0)?,
	]))?;
	let start = Barrier::new(2);
	let b_finished = AtomicBool::new(false);
	let active = AtomicUsize::new(0);
	let peak = Arc::new(AtomicUsize::new(0));
	let worker_peak = Arc::clone(&peak);

	// -- Exec
	let batch = runtime.block_on(operation.stage(destination, selected, move |index| {
		let count = active.fetch_add(1, Ordering::SeqCst) + 1;
		worker_peak.fetch_max(count, Ordering::SeqCst);
		if index < 2 {
			start.wait();
		}
		if index == 0 {
			while !b_finished.load(Ordering::Acquire) {
				thread::yield_now();
			}
		}
		active.fetch_sub(1, Ordering::SeqCst);
		if index == 2 {
			b_finished.store(true, Ordering::Release);
		}
		Ok(Content::Read {
			reader: Cursor::new([index as u8]),
			transferred: true,
		})
	}))?;

	// -- Check
	assert_eq!(peak.load(Ordering::SeqCst), 2);
	let paths: Vec<_> = batch.files.iter().map(|file| file.path.as_path().as_str()).collect();
	assert_eq!(paths, ["a", "b", "c"]);
	Ok(())
}

#[test]
fn test_operation_stage_rejects_bad_sizes_without_touching_destination() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, destination) = fixture("test_operation_stage_rejects_bad_sizes_without_touching_destination")?;
	simple_fs::ensure_dir(&destination.root)?;
	let published = destination.root.join("a");
	fs::write(published.as_std_path(), b"installed")?;
	let operation = Operation::new(FetchOptions::default())?;

	// -- Exec & Check
	for size in [0, 2] {
		let selected = operation.select(Ok(vec![entry("a", Some(size), ())?]))?;
		let result = runtime.block_on(operation.stage(Arc::clone(&destination), selected, |_| {
			Ok(Content::Read {
				reader: Cursor::new(b"x"),
				transferred: true,
			})
		}));
		assert!(matches!(result, Err(Error::InconsistentSource(_))));
		assert_eq!(fs::read(published.as_std_path())?, b"installed");
		assert_eq!(fs::read_dir(destination.staging_root()?.as_std_path())?.count(), 0);
	}

	let zero = Operation::new(FetchOptions::default().with_max_size(0))?;
	let selected = zero.select(Ok(vec![entry("a", None, ())?]))?;
	let result = runtime.block_on(zero.stage(Arc::clone(&destination), selected, |_| {
		Ok(Content::Read {
			reader: Cursor::new(b"x"),
			transferred: true,
		})
	}));
	assert!(matches!(result, Err(Error::MaxSizeExceeded { limit: 0, actual: 1 })));

	let selected = operation.select(Ok(vec![entry("a", None, ())?]))?;
	let result = runtime.block_on(operation.stage(Arc::clone(&destination), selected, |_| {
		Ok(Content::Read {
			reader: BrokenReader,
			transferred: true,
		})
	}));
	assert!(matches!(result, Err(Error::Io(_))));
	assert_eq!(fs::read(published.as_std_path())?, b"installed");
	assert_eq!(fs::read_dir(destination.staging_root()?.as_std_path())?.count(), 0);
	Ok(())
}

#[test]
fn test_operation_deadline_stops_work() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, destination) = fixture("test_operation_deadline_stops_work")?;
	let mut operation = Operation::new(FetchOptions::default())?;
	let selected = operation.select(Ok(vec![entry("a", None, ())?]))?;
	operation.deadline = Some(Instant::now());
	let opened = Arc::new(AtomicBool::new(false));
	let worker_opened = Arc::clone(&opened);

	// -- Exec
	let result = runtime.block_on(operation.stage(destination, selected, move |_| {
		worker_opened.store(true, Ordering::Relaxed);
		Ok(Content::Read {
			reader: Cursor::new(b"x"),
			transferred: true,
		})
	}));

	// -- Check
	assert!(matches!(result, Err(Error::Timeout)));
	assert!(!opened.load(Ordering::Relaxed));
	assert!(matches!(
		Operation::new(FetchOptions::default().with_timeout(Duration::ZERO)),
		Err(Error::Timeout)
	));
	Ok(())
}

// region:    --- Test Support

struct BrokenReader;

/// Controlled retrieval failure
impl Read for BrokenReader {
	fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
		Err(io::Error::other("fixture read failure"))
	}
}

fn entry<T>(path: &str, exact_size: Option<u64>, value: T) -> Result<(ContentPath, SourceFile<T>)> {
	Ok((ContentPath::from_slash_path(path)?, SourceFile { exact_size, value }))
}

fn fixture(name: &str) -> Result<(Runtime, Arc<Destination>)> {
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
	let pid = std::process::id();
	let path = SPath::new("tests/.tests-data/.tmp").join(name).join(format!("{pid}-{stamp}"));
	simple_fs::ensure_dir(&path)?;
	let runtime = RuntimeBuilder::new_current_thread().enable_time().build()?;
	let destination = Destination::acquire(&path.join("content"), &FetchOptions::default(), None)?;
	Ok((runtime, Arc::new(destination)))
}

// endregion: --- Test Support
