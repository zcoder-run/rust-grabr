use super::*;
use crate::FetchOptions;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_manifest_save_round_trip_and_no_rewrite() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_save_round_trip_and_no_rewrite")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let source = SourceBinding::git("https://example.test/repo.git", GitSelection::Tree("docs"))?;
	let mut manifest = Manifest::load(&destination, &source)?;
	manifest.retrieval = RetrievalMetadata::git(Some("main"), &"a".repeat(40))?;
	manifest.files = vec![managed("z.md")?, managed("a.md")?];
	let path = destination.state_dir.join(FILE_NAME);

	// -- Exec
	assert!(manifest.save(&destination)?);
	let first = fs::read(path.as_std_path())?;
	let mut loaded = Manifest::load(&destination, &source)?;
	loaded.files.reverse();
	let rewrote = loaded.save(&destination)?;

	// -- Check
	assert!(!rewrote);
	assert_eq!(loaded, manifest);
	assert_eq!(loaded.files[0].path.as_path().as_str(), "a.md");
	assert_eq!(fs::read(path.as_std_path())?, first);
	Ok(())
}

#[test]
fn test_manifest_load_rejects_invalid_state() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_load_rejects_invalid_state")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let source = SourceBinding::http("https://example.test/report")?;
	let mut valid = Manifest::load(&destination, &source)?;
	valid.files = vec![managed("docs/report")?, managed("notes")?];
	let path = destination.state_dir.join(FILE_NAME);
	valid.save(&destination)?;
	let raw: Value = serde_json::from_slice(&fs::read(path.as_std_path())?)?;
	fs::write(path.as_std_path(), b"{")?;
	assert!(matches!(
		Manifest::load(&destination, &source),
		Err(Error::InvalidState(_))
	));
	let mut missing = raw.clone();
	missing
		.pointer_mut("/sources/0")
		.ok_or("Should have a source entry")?
		.as_object_mut()
		.ok_or("Should be a source object")?
		.remove("retrieval");
	let duplicate = format!(
		"{{\"version\":1,{}",
		serde_json::to_string(&raw)?.trim_start_matches('{'),
	);
	fs::write(path.as_std_path(), duplicate)?;
	assert!(matches!(
		Manifest::load(&destination, &source),
		Err(Error::InvalidState(_))
	));

	// -- Exec & Check
	for (pointer, replacement) in [
		("/version", json!(3)),
		("/destination", json!("different")),
		("/sources/0/binding/kind", json!("unknown")),
		("/sources/0/binding/digest", json!("bad digest")),
		("/sources/0/files/0/path", json!("../outside")),
		("/sources/0/files/0/path", json!(".GRABR/item")),
		("/sources/0/files/0/hash", json!("A".repeat(64))),
		("/sources/0/files/0/size", json!(-1)),
		("/sources/0/files/1/path", json!("docs/report")),
		("/sources/0/files/1/path", json!("docs")),
		("/sources/0/files/1/path", json!("DOCS/other")),
		("/sources/0/retrieval", json!({"kind": "git", "commit": "not-a-commit"})),
	] {
		let mut invalid = raw.clone();
		*invalid.pointer_mut(pointer).ok_or("Should have a field to replace")? = replacement;
		assert_invalid(&destination, &source, &path, &invalid)?;
	}
	assert_invalid(&destination, &source, &path, &missing)?;
	let entry = raw.pointer("/sources/0").ok_or("Should have a source entry")?;
	assert_invalid(
		&destination,
		&source,
		&path,
		&json!({"version": 2, "destination": destination.identity, "sources": [entry, entry]}),
	)?;
	let mut foreign = entry.clone();
	foreign["binding"] = json!(SourceBinding::http("https://example.test/other")?);
	assert_invalid(
		&destination,
		&source,
		&path,
		&json!({"version": 2, "destination": destination.identity, "sources": [entry, foreign]}),
	)?;
	Ok(())
}

#[test]
fn test_manifest_load_distinguishes_missing_state_and_cache_removal() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_load_distinguishes_missing_state_and_cache_removal")?;
	simple_fs::ensure_dir(&root)?;
	let existing = root.join("existing.md");
	fs::write(existing.as_std_path(), b"existing")?;
	let source = SourceBinding::http("https://example.test/report")?;
	let options = FetchOptions::default();
	let destination = Destination::acquire(&root, &options, None)?;
	let cache = destination.checked_cache_dir()?;
	let payload = cache.join("payload");
	fs::write(payload.as_std_path(), b"cached")?;

	// -- Exec
	let mut manifest = Manifest::load(&destination, &source)?;
	assert!(manifest.files.is_empty());
	manifest.files.push(managed("managed.md")?);
	manifest.save(&destination)?;
	fs::remove_file(payload.as_std_path())?;
	fs::remove_dir(cache.as_std_path())?;
	drop(destination);
	let changed_options = options.with_include(["**/*.md"]).with_max_files(7);
	let reopened = Destination::acquire(&root, &changed_options, None)?;
	let after_cache_removal = Manifest::load(&reopened, &source)?;
	drop(reopened);
	let new_state = root.new_sibling("alternative-state");
	let isolated = Destination::acquire(&root, &changed_options.with_state_dir(new_state), None)?;

	// -- Check
	assert_eq!(after_cache_removal, manifest);
	assert!(Manifest::load(&isolated, &source)?.files.is_empty());
	assert_eq!(fs::read(existing.as_std_path())?, b"existing");
	Ok(())
}

#[test]
fn test_manifest_load_preserves_legacy_sibling_state() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_load_preserves_legacy_sibling_state")?;
	let source = SourceBinding::http("https://example.test/report")?;
	let options = FetchOptions::default();
	let destination = Destination::acquire(&root, &options, None)?;
	let mut manifest = Manifest::load(&destination, &source)?;
	manifest.files.push(managed("report")?);
	manifest.save(&destination)?;
	let legacy_root = root.new_sibling(".grabr");
	simple_fs::ensure_dir(&legacy_root)?;
	fs::write(legacy_root.join(".grabr-state-root").as_std_path(), [])?;
	let legacy_state = legacy_root.join(&destination.identity);
	fs::rename(destination.state_dir.as_std_path(), legacy_state.as_std_path())?;
	drop(destination);

	// -- Exec
	let reopened = Destination::acquire(&root, &options, None)?;
	let loaded = Manifest::load(&reopened, &source)?;

	// -- Check
	assert_eq!(loaded, manifest);
	assert!(!legacy_state.exists());
	assert!(reopened.state_dir.join(FILE_NAME).is_file());
	Ok(())
}

#[test]
fn test_manifest_load_preserves_binding_across_git_revisions() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_load_preserves_binding_across_git_revisions")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let repo = "https://example.test/repo.git";
	let source = SourceBinding::git(repo, GitSelection::Tree("docs"))?;
	let mut manifest = Manifest::load(&destination, &source)?;
	manifest.retrieval = RetrievalMetadata::git(Some("main"), &"a".repeat(40))?;
	manifest.files.push(managed("intro.md")?);
	manifest.save(&destination)?;
	let path = destination.state_dir.join(FILE_NAME);

	// -- Exec
	let mut next = Manifest::load(&destination, &source)?;
	next.retrieval = RetrievalMetadata::git(Some("release/v1"), &"b".repeat(64))?;
	assert!(next.save(&destination)?);
	let updated = fs::read(path.as_std_path())?;

	// -- Check
	assert_eq!(Manifest::load(&destination, &source)?.files, manifest.files);
	for other in [
		SourceBinding::git("https://example.test/other.git", GitSelection::Tree("docs"))?,
		SourceBinding::git(repo, GitSelection::Tree("guides"))?,
		SourceBinding::git(repo, GitSelection::File("docs"))?,
		SourceBinding::git(repo, GitSelection::Repository)?,
	] {
		let other = Manifest::load(&destination, &other)?;
		assert!(other.files.is_empty());
		assert_eq!(other.retrieval, RetrievalMetadata::None);
		assert!(other.reserved_paths().blocks(&ContentPath::from_filename("intro.md")?));
	}
	assert_eq!(fs::read(path.as_std_path())?, updated);
	Ok(())
}

#[test]
fn test_manifest_source_binding_resource_distinctions() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_source_binding_resource_distinctions")?;
	let endpoint = "https://objects.example.test/";
	let local = SourceBinding::local(&root.new_sibling("source"), false)?;
	let http = SourceBinding::http("https://example.test/report?id=1")?;
	let s3 = SourceBinding::s3(endpoint, "bucket", S3Selection::Prefix("docs"))?;

	// -- Exec & Check
	for (binding, variant) in [
		(&local, SourceBinding::local(&root.new_sibling("other"), false)?),
		(&local, SourceBinding::local(&root.new_sibling("source"), true)?),
		(&http, SourceBinding::http("https://example.test/report?id=2")?),
		(
			&s3,
			SourceBinding::s3("https://another.example.test/", "bucket", S3Selection::Prefix("docs"))?,
		),
		(&s3, SourceBinding::s3(endpoint, "other", S3Selection::Prefix("docs"))?),
		(&s3, SourceBinding::s3(endpoint, "bucket", S3Selection::Key("docs/"))?),
		(&s3, SourceBinding::s3(endpoint, "bucket", S3Selection::Bucket)?),
	] {
		assert_ne!(binding, &variant);
	}
	assert_eq!(
		http,
		SourceBinding::http("https://EXAMPLE.test:443/report?id=1#section")?
	);
	assert_eq!(s3, SourceBinding::s3(endpoint, "bucket", S3Selection::Prefix("docs/"))?);
	Ok(())
}

#[test]
fn test_manifest_source_binding_redacts_url_and_errors() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_source_binding_redacts_url_and_errors")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let url = "https://private-user:private-password@example.test/report?token=private-token";

	// -- Exec
	let source = SourceBinding::http(url)?;
	let mut manifest = Manifest::load(&destination, &source)?;
	manifest.save(&destination)?;
	let serialized = simple_fs::read_to_string(destination.state_dir.join(FILE_NAME))?;
	let rejected = SourceBinding::http("file://private-token")
		.err()
		.ok_or("Should reject non-HTTP URL")?;
	let diagnostic = format!("{source:?} {rejected}");

	// -- Check
	for secret in ["private-user", "private-password", "private-token", "token="] {
		assert!(!serialized.contains(secret));
		assert!(!diagnostic.contains(secret));
	}
	Ok(())
}

#[cfg(unix)]
#[test]
fn test_manifest_load_rejects_symlink() -> Result<()> {
	use std::os::unix::fs::symlink;

	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_load_rejects_symlink")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let source = SourceBinding::http("https://example.test/report")?;
	let mut manifest = Manifest::load(&destination, &source)?;
	let path = destination.state_dir.join(FILE_NAME);
	let other = root.new_sibling("unrelated");
	fs::write(other.as_std_path(), b"unrelated")?;
	symlink(other.as_std_path(), path.as_std_path())?;

	// -- Exec & Check
	assert!(matches!(
		Manifest::load(&destination, &source),
		Err(Error::InvalidState(_))
	));
	assert!(matches!(manifest.save(&destination), Err(Error::InvalidState(_))));
	assert_eq!(fs::read(other.as_std_path())?, b"unrelated");
	Ok(())
}

#[test]
fn test_manifest_save_upgrades_legacy_ownership_and_retrieval() -> Result<()> {
	// -- Setup & Fixtures
	let root = fixture_root("test_manifest_save_upgrades_legacy_ownership_and_retrieval")?;
	let destination = Destination::acquire(&root, &FetchOptions::default(), None)?;
	let original = SourceBinding::git("https://example.test/repo.git", GitSelection::Repository)?;
	let other = SourceBinding::http("https://example.test/page")?;
	let retrieval = RetrievalMetadata::git(Some("main"), &"a".repeat(40))?;
	let files = vec![managed("original.md")?];
	let path = destination.state_dir.join(FILE_NAME);
	let legacy = serde_json::to_vec(&json!({
		"version": 1,
		"destination": destination.identity,
		"source": original,
		"retrieval": retrieval,
		"files": files,
	}))?;
	fs::write(path.as_std_path(), &legacy)?;

	// -- Exec
	let mut manifest = Manifest::load(&destination, &other)?;
	assert_eq!(fs::read(path.as_std_path())?, legacy);
	assert!(manifest.files.is_empty());
	manifest.files.push(managed("other.md")?);
	assert!(manifest.save(&destination)?);

	// -- Check
	let upgraded: Value = serde_json::from_slice(&fs::read(path.as_std_path())?)?;
	assert_eq!(upgraded["version"], json!(2));
	let reopened = Manifest::load(&destination, &original)?;
	assert_eq!(reopened.files, files);
	assert_eq!(reopened.retrieval, retrieval);
	assert_eq!(Manifest::load(&destination, &other)?.files, manifest.files);
	Ok(())
}

// region:    --- Test Support

fn fixture_root(name: &str) -> Result<SPath> {
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
	let pid = std::process::id();
	let parent = SPath::new("tests/.tests-data/.tmp").join(name).join(format!("{pid}-{stamp}"));
	simple_fs::ensure_dir(&parent)?;
	Ok(parent.canonicalize()?.join("content"))
}

fn managed(path: &str) -> Result<ManagedFile> {
	Ok(ManagedFile {
		path: ContentPath::from_slash_path(path)?,
		size: 3,
		hash: blake3::hash(b"abc"),
	})
}

fn assert_invalid(destination: &Destination, source: &SourceBinding, path: &SPath, raw: &Value) -> Result<()> {
	fs::write(path.as_std_path(), serde_json::to_vec(raw)?)?;
	assert!(matches!(
		Manifest::load(destination, source),
		Err(Error::InvalidState(_))
	));
	Ok(())
}

// endregion: --- Test Support
