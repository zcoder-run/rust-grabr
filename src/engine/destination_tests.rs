use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_destination_acquire_resolves_and_preserves_sibling_identity() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_resolves_and_preserves_sibling_identity")?;
	let original = fixture.join("original");
	let moved = fixture.join("moved");
	let root = original.join("absent/content");
	simple_fs::ensure_dir(root.parent().ok_or("Should have a parent")?)?;
	let options = FetchOptions::default();
	let hash = blake3::hash(b"content");
	let storage_name = format!("sibling-{}", bs58::encode(hash.as_bytes()).into_string());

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
	assert_eq!(identity, format!("sibling-{}", hash.to_hex()));
	assert_eq!(next.identity, identity);
	assert_eq!(state, root.join(".grabr/states").join(&storage_name));
	assert_eq!(cache, root.join(".grabr/.cache").join(&storage_name));
	assert_eq!(
		next.staging_root()?,
		next.root.join(".grabr/.cache").join(&storage_name).join("staging")
	);
	assert!(next.state_dir.is_dir());
	assert!(
		!next
			.root
			.parent()
			.ok_or("Should have a parent")?
			.join(".grabr-coordination")
			.exists()
	);
	Ok(())
}

#[test]
fn test_destination_acquire_ignores_legacy_coordination_with_custom_state() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_ignores_legacy_coordination_with_custom_state")?;
	let root = fixture.join("content");
	let legacy_coordination = fixture.join(".grabr-coordination/destinations/content");
	simple_fs::ensure_dir(&legacy_coordination)?;
	let first_options = FetchOptions::default().with_state_dir(fixture.join("state-a"));
	let other_options = FetchOptions::default().with_state_dir(fixture.join("state-b"));

	// -- Exec
	let first = Destination::acquire(&root, &first_options, None)?;
	let identity = first.identity.clone();
	let first_state = first.state_dir.clone();
	drop(first);
	let reopened = Destination::acquire(&root, &other_options, None)?;

	// -- Check
	assert_eq!(reopened.identity, identity);
	assert_ne!(reopened.state_dir, first_state);
	assert!(legacy_coordination.is_dir());
	assert!(!fixture.join(".grabr-coordination/locks").exists());
	assert!(
		reopened
			.state_dir
			.starts_with(fixture.join("state-b").canonicalize()?.as_std_path())
	);
	Ok(())
}

#[test]
fn test_destination_acquire_rejects_overlap_with_its_state_root() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_rejects_overlap_with_its_state_root")?;
	let root = fixture.join("content");
	let options = FetchOptions::default();

	// -- Exec & Check
	for state in [root.clone(), root.join("state"), fixture] {
		let bad_state = options.clone().with_state_dir(state);
		assert!(matches!(
			Destination::acquire(&root, &bad_state, None),
			Err(Error::UnsafePath(_))
		));
	}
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
	let identity = destination.identity.clone();
	drop(destination);

	// -- Exec & Check
	let destination = Destination::acquire(&alias.join("content"), &options, None)?;
	assert_eq!(destination.root, root.canonicalize()?);
	assert_eq!(destination.identity, identity);
	assert!(matches!(
		Destination::acquire(&alias, &options, None),
		Err(Error::UnsafePath(_))
	));
	let linked = ContentPath::from_slash_path("redirect/child")?;
	assert!(matches!(destination.inspect(&linked), Err(Error::UnsafePath(_))));
	Ok(())
}

#[test]
fn test_destination_acquire_migrates_legacy_sibling_state() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_migrates_legacy_sibling_state")?;
	let root = fixture.join("content");
	let options = FetchOptions::default();
	let legacy_root = fixture.join(STORAGE_DIR);
	let identity = format!("sibling-{}", blake3::hash(b"content").to_hex());
	let legacy_state = legacy_root.join(&identity);
	simple_fs::ensure_dir(&legacy_state)?;
	fs::write(legacy_root.join(STATE_MARKER).as_std_path(), b"")?;
	fs::write(legacy_state.join("fixture").as_std_path(), b"saved state")?;

	// -- Exec
	let destination = Destination::acquire(&root, &options, None)?;

	// -- Check
	let hash = blake3::hash(b"content");
	let storage_name = format!("sibling-{}", bs58::encode(hash.as_bytes()).into_string());
	assert_eq!(destination.state_dir, root.join(".grabr/states").join(&storage_name));
	assert_eq!(
		fs::read(destination.state_dir.join("fixture").as_std_path())?.as_slice(),
		b"saved state"
	);
	assert!(!legacy_state.exists());
	Ok(())
}

#[test]
fn test_destination_acquire_migrates_hex_sibling_storage() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_migrates_hex_sibling_storage")?;
	let root = fixture.join("content");
	let storage = root.join(STORAGE_DIR);
	let hash = blake3::hash(b"content");
	let identity = format!("sibling-{}", hash.to_hex());
	let storage_name = format!("sibling-{}", bs58::encode(hash.as_bytes()).into_string());
	let old_state = storage.join("states").join(&identity);
	let old_cache = storage.join(".cache").join(&identity);
	simple_fs::ensure_dir(&old_state)?;
	simple_fs::ensure_dir(&old_cache)?;
	fs::write(storage.join(STATE_MARKER).as_std_path(), b"")?;
	fs::write(old_state.join("manifest.json").as_std_path(), b"saved state")?;
	fs::write(old_cache.join("http-cache.json").as_std_path(), b"saved cache")?;

	// -- Exec
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let state = destination.checked_state_dir()?;
	let cache = destination.checked_cache_dir()?;

	// -- Check
	assert_eq!(destination.identity, identity);
	assert_eq!(state, storage.join("states").join(&storage_name));
	assert_eq!(cache, storage.join(".cache").join(&storage_name));
	assert_eq!(
		fs::read(state.join("manifest.json").as_std_path())?.as_slice(),
		b"saved state"
	);
	assert_eq!(
		fs::read(cache.join("http-cache.json").as_std_path())?.as_slice(),
		b"saved cache"
	);
	assert!(!old_state.exists());
	assert!(!old_cache.exists());
	Ok(())
}

#[test]
fn test_destination_acquire_rejects_nonempty_unmarked_storage() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = fixture_dir("test_destination_acquire_rejects_nonempty_unmarked_storage")?;
	let root = fixture.join("content");
	let storage = root.join(STORAGE_DIR);
	simple_fs::ensure_dir(&storage)?;
	let existing = storage.join("existing");
	fs::write(existing.as_std_path(), b"unrelated data")?;

	// -- Exec
	let result = Destination::acquire(&root, &FetchOptions::default(), None);

	// -- Check
	assert!(matches!(result, Err(Error::UnsafePath(path)) if path == storage));
	assert_eq!(fs::read(existing.as_std_path())?.as_slice(), b"unrelated data");
	assert!(!storage.join(STATE_MARKER).exists());
	Ok(())
}

// region:    --- Test Support

fn fixture_dir(name: &str) -> Result<SPath> {
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
	let pid = std::process::id();
	let path = SPath::new("tests/.tests-data/.tmp").join(name).join(format!("{pid}-{stamp}"));
	simple_fs::ensure_dir(&path)?;
	Ok(path.canonicalize()?)
}

// endregion: --- Test Support
