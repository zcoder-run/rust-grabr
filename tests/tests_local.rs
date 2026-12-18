use grabr::{ConflictReason, Error, FetchLocalParams, FetchOutcome, FileStatus, ResourceKind, fetch_local};
use simple_fs::{SPath, ensure_dir};
use std::fs;
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::{Builder, Runtime};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_fetch_local_file_copy_and_source_binding() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, root) = fixture("test_fetch_local_file_copy_and_source_binding")?;
	let source = root.join("input.txt");
	let other = root.join("other.txt");
	let dest = root.join("output");
	fs::write(source.as_std_path(), b"first")?;
	fs::write(other.as_std_path(), b"other")?;
	let params = FetchLocalParams::new(source.clone(), dest.clone());

	// -- Exec
	let excluded = runtime.block_on(fetch_local(params.clone().with_include(["*.md"]), None))?;
	let first = runtime.block_on(fetch_local(params.clone(), None))?;
	let repeat = runtime.block_on(fetch_local(params, None))?;
	let shared = runtime.block_on(fetch_local(FetchLocalParams::new(other, dest.clone()), None))?;
	let installed = dest.join("input.txt");
	fs::write(installed.as_std_path(), b"local")?;

	// -- Check
	assert!(excluded.files.is_empty());
	assert_eq!(excluded.stats.bytes_transferred, 0);
	assert_eq!(first.kind, ResourceKind::LocalFile);
	assert_eq!(first.stats.added, 1);
	assert_eq!(first.stats.bytes_transferred, 5);
	assert_eq!(repeat.stats.unchanged, 1);
	assert_eq!(repeat.stats.bytes_transferred, 5);
	assert_eq!(statuses(&shared), [("other.txt", FileStatus::Added)]);
	assert_eq!(fs::read(dest.join("other.txt").as_std_path())?, b"other");
	assert_eq!(fs::read(installed.as_std_path())?, b"local");
	assert_eq!(fs::read(source.as_std_path())?, b"first");
	Ok(())
}

#[test]
fn test_fetch_local_directory_sync_and_prune() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, root) = fixture("test_fetch_local_directory_sync_and_prune")?;
	let source = root.join("source");
	let dest = root.join("output");
	ensure_dir(source.join("nested"))?;
	for path in ["edit.md", "nested/update.md", "old.md", "restore.md", "skip.txt"] {
		fs::write(source.join(path).as_std_path(), b"old")?;
	}
	let params = FetchLocalParams::new(source.clone(), dest.clone());
	let initial = runtime.block_on(fetch_local(params.clone(), None))?;
	assert_eq!(initial.stats.added, 5);
	fs::write(dest.join("edit.md").as_std_path(), b"own")?;
	fs::write(source.join("nested/update.md").as_std_path(), b"new")?;
	fs::write(source.join("add.md").as_std_path(), b"add")?;
	fs::remove_file(dest.join("restore.md").as_std_path())?;
	fs::remove_file(source.join("old.md").as_std_path())?;
	fs::remove_file(source.join("skip.txt").as_std_path())?;

	// -- Exec
	let retained = runtime.block_on(fetch_local(params.clone().with_include(["**/*.md"]), None))?;
	let pruned = runtime.block_on(fetch_local(params.with_include(["**/*.md"]).with_prune(true), None))?;

	// -- Check
	assert_eq!(
		statuses(&retained),
		[
			("add.md", FileStatus::Added),
			("edit.md", FileStatus::Conflict),
			("nested/update.md", FileStatus::Updated),
			("old.md", FileStatus::Retained),
			("restore.md", FileStatus::Added),
		]
	);
	assert_eq!(retained.stats.bytes_transferred, 12);
	assert_eq!(pruned.stats.removed, 1);
	assert_eq!(pruned.stats.conflicts, 1);
	assert_eq!(fs::read(dest.join("edit.md").as_std_path())?, b"own");
	assert_eq!(fs::read(dest.join("nested/update.md").as_std_path())?, b"new");
	assert!(!dest.join("old.md").exists());
	assert!(dest.join("skip.txt").is_file());
	Ok(())
}

#[test]
fn test_fetch_local_adoption_and_reconciliation() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, root) = fixture("test_fetch_local_adoption_and_reconciliation")?;
	let source = root.join("source");
	let dest = root.join("output");
	ensure_dir(&source)?;
	ensure_dir(&dest)?;
	for path in [&source, &dest] {
		fs::write(path.join("guide.md").as_std_path(), b"same")?;
	}
	let params = FetchLocalParams::new(source.clone(), dest.clone());

	// -- Exec
	let conflict = runtime.block_on(fetch_local(params.clone(), None))?;
	let adopted = runtime.block_on(fetch_local(params.clone().with_adopt_existing(true), None))?;
	for path in [&source, &dest] {
		fs::write(path.join("guide.md").as_std_path(), b"reconciled")?;
	}
	let reconciled = runtime.block_on(fetch_local(params.clone(), None))?;
	fs::write(source.join("guide.md").as_std_path(), b"next")?;
	let updated = runtime.block_on(fetch_local(params, None))?;

	// -- Check
	assert_eq!(
		conflict.files.first().ok_or("Should report a conflict")?.conflict,
		Some(ConflictReason::UnmanagedDestination)
	);
	assert_eq!(adopted.stats.adopted, 1);
	assert!(!adopted.has_changes());
	assert_eq!(reconciled.stats.unchanged, 1);
	assert!(!reconciled.has_changes());
	assert_eq!(updated.stats.updated, 1);
	assert_eq!(fs::read(dest.join("guide.md").as_std_path())?, b"next");
	Ok(())
}

#[test]
fn test_fetch_local_limits_and_missing_source_do_not_publish() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, root) = fixture("test_fetch_local_limits_and_missing_source_do_not_publish")?;
	let source = root.join("source");
	let dest = root.join("output");
	ensure_dir(&source)?;
	let old = source.join("old");
	fs::write(old.as_std_path(), b"old")?;
	let params = FetchLocalParams::new(source.clone(), dest.clone()).with_prune(true);
	runtime.block_on(fetch_local(params.clone(), None))?;
	fs::remove_file(old.as_std_path())?;
	for path in ["a", "z"] {
		fs::write(source.join(path).as_std_path(), b"new")?;
	}

	// -- Exec & Check
	assert!(matches!(
		runtime.block_on(fetch_local(params.clone().with_max_size(5), None)),
		Err(Error::MaxSizeExceeded { limit: 5, actual: 6 }),
	));
	assert!(matches!(
		runtime.block_on(fetch_local(params.clone().with_timeout(Duration::ZERO), None)),
		Err(Error::Timeout),
	));
	assert_eq!(fs::read(dest.join("old").as_std_path())?, b"old");
	assert!(!dest.join("a").exists());

	let moved = root.join("moved");
	fs::rename(source.as_std_path(), moved.as_std_path())?;
	assert!(matches!(
		runtime.block_on(fetch_local(params.clone(), None)),
		Err(Error::Filesystem { source, .. }) if source.kind() == io::ErrorKind::NotFound
	));
	assert!(dest.join("old").is_file());
	ensure_dir(&source)?;
	let empty = runtime.block_on(fetch_local(params, None))?;
	assert_eq!(statuses(&empty), [("old", FileStatus::Removed)]);
	assert_eq!(empty.stats.bytes_transferred, 0);
	assert!(!dest.join("old").exists());
	Ok(())
}

#[test]
fn test_fetch_local_rejects_overlaps_and_file_aliases() -> Result<()> {
	// -- Setup & Fixtures
	let (runtime, root) = fixture("test_fetch_local_rejects_overlaps_and_file_aliases")?;
	let source = root.join("source");
	let dest = root.join("output");
	ensure_dir(&source)?;
	ensure_dir(&dest)?;
	let file = source.join("file");
	fs::write(file.as_std_path(), b"original")?;
	fs::hard_link(file.as_std_path(), dest.join("file").as_std_path())?;

	// -- Exec & Check
	for path in [root.clone(), source.clone(), source.join("nested")] {
		assert!(matches!(
			runtime.block_on(fetch_local(FetchLocalParams::new(source.clone(), path), None)),
			Err(Error::SourceDestinationOverlap { .. }),
		));
	}
	assert!(matches!(
		runtime.block_on(fetch_local(FetchLocalParams::new(file.clone(), dest), None)),
		Err(Error::SourceDestinationOverlap { .. }),
	));
	assert_eq!(fs::read(file.as_std_path())?, b"original");
	Ok(())
}

#[cfg(unix)]
#[test]
fn test_fetch_local_skips_nested_symlinks_and_rejects_explicit_symlinks() -> Result<()> {
	use std::os::unix::fs::symlink;

	// -- Setup & Fixtures
	let (runtime, root) = fixture("test_fetch_local_skips_nested_symlinks_and_rejects_explicit_symlinks")?;
	let source = root.join("source");
	let dest = root.join("output");
	ensure_dir(&source)?;
	let file = source.join("file");
	fs::write(file.as_std_path(), b"content")?;
	symlink(file.as_std_path(), source.join("link").as_std_path())?;
	symlink(source.as_std_path(), source.join("loop").as_std_path())?;
	let alias = root.join("alias");
	symlink(source.as_std_path(), alias.as_std_path())?;

	// -- Exec & Check
	for link in [source.join("link"), alias.clone()] {
		assert!(matches!(
			runtime.block_on(fetch_local(FetchLocalParams::new(link, dest.clone()), None)),
			Err(Error::UnsafePath(_)),
		));
	}
	let aliased_parent = runtime.block_on(fetch_local(
		FetchLocalParams::new(alias.join("file"), root.join("single")),
		None,
	))?;
	assert_eq!(aliased_parent.kind, ResourceKind::LocalFile);
	let result = runtime.block_on(fetch_local(FetchLocalParams::new(source, dest.clone()), None))?;
	assert_eq!(result.kind, ResourceKind::LocalDir);
	assert_eq!(statuses(&result), [("file", FileStatus::Added)]);
	assert!(!dest.join("link").exists());
	assert!(!dest.join("loop").exists());
	Ok(())
}

// region:    --- Test Support

fn fixture(name: &str) -> Result<(Runtime, SPath)> {
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
	let pid = std::process::id();
	let path = SPath::new("tests/tests-data/.tmp").join(name).join(format!("{pid}-{stamp}"));
	ensure_dir(&path)?;
	Ok((
		Builder::new_current_thread().enable_time().build()?,
		path.canonicalize()?,
	))
}

fn statuses(result: &FetchOutcome) -> Vec<(&str, FileStatus)> {
	result.files.iter().map(|file| (file.path.as_str(), file.status)).collect()
}

// endregion: --- Test Support
