use super::*;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

const LOCK_FIXTURE_ENV: &str = "GRABR_TEST_LOCK_DESTINATION";

#[test]
fn test_destination_acquire_resolves_and_preserves_sibling_identity() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_resolves_and_preserves_sibling_identity")?;
	let original = fixture.join("original");
	let moved = fixture.join("moved");
	let root = original.join("absent/content");
	simple_fs::ensure_dir(root.parent().ok_or("Should have a parent")?)?;
	let options = FetchOptions::default();

	// -- Exec
	assert!(!root.exists());
	let first = Destination::acquire(&root, &options, None)?;
	let identity = first.identity.clone();
	let state = first.state_dir.clone();
	assert!(root.is_dir());
	let cache = first.checked_cache_dir()?;
	drop(first);
	fs::rename(original.as_std_path(), moved.as_std_path())?;
	let next = Destination::acquire(&moved.join("absent/content"), &options, None)?;

	// -- Check
	assert_eq!(next.root, moved.join("absent/content").canonicalize()?);
	assert_eq!(next.identity, identity);
	assert_eq!(state, root.join(".grabr/states").join(&identity));
	assert_eq!(cache, root.join(".grabr/.cache").join(&identity));
	assert_eq!(
		next.staging_root()?,
		next.root.join(".grabr/.cache").join(&identity).join("staging")
	);
	assert!(next.state_dir.is_dir());
	Ok(())
}

#[test]
fn test_destination_acquire_coordinates_across_state_roots() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_coordinates_across_state_roots")?;
	let root = fixture.join("content");
	let first_options = FetchOptions::default().with_state_dir(fixture.join("state-a"));
	let other_options = FetchOptions::default().with_state_dir(fixture.join("state-b"));

	// -- Exec
	let first = Destination::acquire(&root, &first_options, None)?;
	let busy = Destination::acquire(&root, &other_options, None);
	let independent = Destination::acquire(&fixture.join("other"), &other_options, None)?;
	let identity = first.identity.clone();
	drop(first);
	let reopened = Destination::acquire(&root, &other_options, None)?;

	// -- Check
	assert!(matches!(busy, Err(Error::DestinationBusy(_))));
	assert_eq!(reopened.identity, identity);
	assert_ne!(independent.identity, identity);
	assert!(
		reopened
			.state_dir
			.starts_with(fixture.join("state-b").canonicalize()?.as_std_path())
	);
	Ok(())
}

#[test]
fn test_destination_acquire_rejects_nested_destinations_and_overlapping_state() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_rejects_nested_destinations_and_overlapping_state")?;
	let outer = fixture.join("outer");
	simple_fs::ensure_dir(&outer)?;
	let inner = outer.join("inner");
	let options = FetchOptions::default();
	drop(Destination::acquire(&inner, &options, None)?);

	// -- Exec & Check
	assert!(matches!(
		Destination::acquire(&outer, &options, None),
		Err(Error::OverlappingDestinations { .. })
	));
	assert!(matches!(
		Destination::acquire(&inner.join("child"), &options, None),
		Err(Error::OverlappingDestinations { .. })
	));
	let disjoint = fixture.join("disjoint");
	let bad_state = FetchOptions::default().with_state_dir(disjoint.join("state"));
	assert!(matches!(
		Destination::acquire(&disjoint, &bad_state, None),
		Err(Error::UnsafePath(_))
	));
	let bad_state = FetchOptions::default().with_state_dir(inner.join("state"));
	assert!(matches!(
		Destination::acquire(&disjoint, &bad_state, None),
		Err(Error::OverlappingDestinations { .. })
	));
	Ok(())
}

#[test]
fn test_destination_acquire_rejects_local_overlap_and_hard_links() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_rejects_local_overlap_and_hard_links")?;
	let source = fixture.join("source");
	let root = fixture.join("content");
	simple_fs::ensure_dir(&source)?;
	simple_fs::ensure_dir(&root)?;
	let file = source.join("guide.md");
	fs::write(file.as_std_path(), b"source")?;
	fs::hard_link(file.as_std_path(), root.join("guide.md").as_std_path())?;
	let name = ContentPath::from_filename("guide.md")?;
	let options = FetchOptions::default();

	// -- Exec & Check
	for dest in [fixture.clone(), source.clone(), source.join("child")] {
		assert!(matches!(
			Destination::acquire(&dest, &options, Some(LocalSource::Directory(&source))),
			Err(Error::SourceDestinationOverlap { .. })
		));
	}
	let bad_state = options.clone().with_state_dir(source.join("state"));
	assert!(matches!(
		Destination::acquire(&root, &bad_state, Some(LocalSource::Directory(&source))),
		Err(Error::SourceDestinationOverlap { .. })
	));
	assert!(matches!(
		Destination::acquire(
			&root,
			&options,
			Some(LocalSource::File {
				path: &file,
				name: &name
			})
		),
		Err(Error::SourceDestinationOverlap { .. })
	));
	Ok(())
}

#[test]
fn test_destination_validate_targets_rejects_equivalent_prefixes() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_validate_targets_rejects_equivalent_prefixes")?;
	let root = fixture.join("content");
	simple_fs::ensure_dir(&root)?;
	fs::write(root.join("file").as_std_path(), b"unrelated")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let paths = [
		ContentPath::from_slash_path("Docs/first.md")?,
		ContentPath::from_slash_path("docs/second.md")?,
	];
	let blocked = ContentPath::from_slash_path("file/child.md")?;
	let missing = ContentPath::from_slash_path("new/child.md")?;
	let storage = ContentPath::from_slash_path(".GRABR/states/item")?;

	// -- Exec & Check
	assert!(matches!(
		destination.validate_targets(&paths),
		Err(Error::PathCollision(_))
	));
	assert_eq!(destination.inspect(&blocked)?, TargetKind::Incompatible);
	assert_eq!(destination.inspect(&missing)?, TargetKind::Missing);
	assert!(matches!(destination.inspect(&storage), Err(Error::UnsafePath(_))));
	Ok(())
}

#[cfg(unix)]
#[test]
fn test_destination_inspect_rejects_symlinks_but_resolves_parent_aliases() -> Result<()> {
	use std::os::unix::fs::symlink;

	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_inspect_rejects_symlinks_but_resolves_parent_aliases")?;
	let actual = fixture.join("actual");
	let alias = fixture.join("alias");
	let root = actual.join("content");
	simple_fs::ensure_dir(&root)?;
	symlink(actual.as_std_path(), alias.as_std_path())?;
	symlink(
		fixture.join("missing").as_std_path(),
		root.join("redirect").as_std_path(),
	)?;
	let options = FetchOptions::default();
	let destination = Destination::acquire(&root, &options, None)?;

	// -- Exec & Check
	assert!(matches!(
		Destination::acquire(&alias.join("content"), &options, None),
		Err(Error::DestinationBusy(_))
	));
	assert!(matches!(
		Destination::acquire(&alias, &options, None),
		Err(Error::UnsafePath(_))
	));
	let linked = ContentPath::from_slash_path("redirect/child")?;
	assert!(matches!(destination.inspect(&linked), Err(Error::UnsafePath(_))));
	Ok(())
}

#[cfg(unix)]
#[test]
fn test_destination_acquire_releases_lock_with_duplicate_descriptor() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_releases_lock_with_duplicate_descriptor")?;
	let root = fixture.join("content");
	let options = FetchOptions::default();
	let first = Destination::acquire(&root, &options, None)?;
	let inherited = first._lock.0.try_clone()?;
	assert!(matches!(
		Destination::acquire(&root, &options, None),
		Err(Error::DestinationBusy(_))
	));

	// -- Exec
	drop(first);
	let reopened = Destination::acquire(&root, &options, None)?;

	// -- Check
	assert!(reopened.state_dir.is_dir());
	drop(inherited);
	Ok(())
}

#[test]
fn test_destination_acquire_releases_lock_after_process_exit() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_releases_lock_after_process_exit")?;
	let root = fixture.join("content");
	let options = FetchOptions::default().with_state_dir(fixture.join("parent-state"));
	let mut child = Command::new(std::env::current_exe()?)
		.args(["test_destination_acquire_lock_child"])
		.env(LOCK_FIXTURE_ENV, root.as_str())
		.stdin(Stdio::piped())
		.spawn()?;

	// -- Exec
	let while_running = (|| -> Result<bool> {
		let deadline = Instant::now() + Duration::from_secs(10);
		while !fixture.join("ready").is_file() {
			if child.try_wait()?.is_some() || Instant::now() >= deadline {
				return Err("Child did not acquire the destination lock".into());
			}
			thread::sleep(Duration::from_millis(10));
		}
		Ok(matches!(
			Destination::acquire(&root, &options, None),
			Err(Error::DestinationBusy(_))
		))
	})();
	let killed = child.kill();
	let exited = child.wait();
	let was_busy = while_running?;
	killed?;
	exited?;
	let reopened = Destination::acquire(&root, &options, None)?;

	// -- Check
	assert!(was_busy);
	assert!(reopened.state_dir.is_dir());
	Ok(())
}

#[test]
fn test_destination_acquire_lock_child() -> Result<()> {
	// -- Setup & Fixtures
	let Ok(root) = std::env::var(LOCK_FIXTURE_ENV) else {
		return Ok(());
	};
	let root = SPath::from(root);
	let fixture = root.parent().ok_or("Child destination should have a parent")?;

	// -- Exec
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let ready = fixture.join("ready");
	fs::write(ready.as_std_path(), [])?;
	io::copy(&mut io::stdin().lock(), &mut io::sink())?;

	// -- Check
	assert!(destination.state_dir.is_dir());
	Ok(())
}

// region:    --- Test Support

fn fixture_dir(name: &str) -> Result<SPath> {
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
	let pid = std::process::id();
	let path = SPath::new("tests-data/.tmp").join(name).join(format!("{pid}-{stamp}"));
	simple_fs::ensure_dir(&path)?;
	Ok(path.canonicalize()?)
}

// endregion: --- Test Support
