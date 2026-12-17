use super::*;
use crate::engine::{Content, SourceFile};
use crate::{ConflictReason, FetchLocalParams, FetchOptions, FileStatus, fetch_local};
use serde_json::json;
use std::io::Cursor;
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_publication_publish_applies_content_and_ownership_changes() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, source) = fixture("test_publication_publish_applies_content_and_ownership_changes")?;
	let options = FetchOptions::default().with_prune(true).with_adopt_existing(true);
	let operation = Operation::new(options)?;
	let initial = stage(
		&operation,
		&destination,
		&[("update", b"old"), ("prune", b"old"), ("reconcile", b"old")],
	)?;
	publish(&operation, &destination, &source, &initial, RetrievalMetadata::None)?;
	fs::write(destination.root.join("adopt").as_std_path(), b"same")?;
	fs::write(destination.root.join("reconcile").as_std_path(), b"new")?;
	let next = stage(
		&operation,
		&destination,
		&[
			("update", b"new"),
			("adopt", b"same"),
			("nested/add", b"new"),
			("reconcile", b"new"),
		],
	)?;

	// -- Exec
	let reports = publish(&operation, &destination, &source, &next, RetrievalMetadata::None)?;

	// -- Check
	let statuses: Vec<_> = reports.iter().map(|file| (file.path.as_str(), file.status)).collect();
	assert_eq!(
		statuses,
		[
			("adopt", FileStatus::Adopted),
			("nested/add", FileStatus::Added),
			("prune", FileStatus::Removed),
			("reconcile", FileStatus::Unchanged),
			("update", FileStatus::Updated),
		]
	);
	assert_eq!(fs::read(destination.root.join("nested/add").as_std_path())?, b"new");
	assert_eq!(fs::read(destination.root.join("update").as_std_path())?, b"new");
	assert!(!destination.root.join("prune").exists());
	assert_eq!(Manifest::load(&destination, &source)?.files.len(), 4);
	assert!(!destination.state_dir.join(JOURNAL).exists());

	let manifest = destination.state_dir.join("manifest.json");
	let before = manifest.metadata()?.modified()?;
	let file = destination.root.join("update");
	let content_before = file.metadata()?.modified()?;
	let repeat = publish(&operation, &destination, &source, &next, RetrievalMetadata::None)?;
	assert!(repeat.iter().all(|file| file.status == FileStatus::Unchanged));
	assert_eq!(manifest.metadata()?.modified()?, before);
	assert_eq!(file.metadata()?.modified()?, content_before);
	Ok(())
}

#[test]
fn test_publication_publish_validates_all_payloads_before_mutation() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, source) = fixture("test_publication_publish_validates_all_payloads_before_mutation")?;
	let operation = Operation::new(FetchOptions::default().with_prune(true))?;
	let initial = stage(&operation, &destination, &[("old", b"old")])?;
	publish(&operation, &destination, &source, &initial, RetrievalMetadata::None)?;
	let next = stage(&operation, &destination, &[("a", b"one"), ("z", b"two")])?;
	let payload = next
		.files
		.last()
		.and_then(|file| file.payload.as_ref())
		.ok_or("Should have a staged payload")?;
	fs::write(payload.path.as_std_path(), b"bad")?;

	// -- Exec
	let result = publish(&operation, &destination, &source, &next, RetrievalMetadata::None);

	// -- Check
	assert!(matches!(result, Err(Error::InconsistentSource(_))));
	assert!(!destination.root.join("a").exists());
	assert_eq!(fs::read(destination.root.join("old").as_std_path())?, b"old");
	assert_eq!(Manifest::load(&destination, &source)?.files.len(), 1);
	assert!(!destination.state_dir.join(JOURNAL).exists());
	Ok(())
}

#[test]
fn test_publication_recover_cancels_unapplied_intent_and_keeps_earlier_work() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, source) = fixture("test_publication_recover_cancels_unapplied_intent_and_keeps_earlier_work")?;
	let operation = Operation::new(FetchOptions::default())?;
	let first = stage(&operation, &destination, &[("a", b"committed")])?;
	publish(&operation, &destination, &source, &first, RetrievalMetadata::None)?;
	let next = stage(&operation, &destination, &[("z", b"later")])?;
	let manifest = Manifest::load(&destination, &source)?;
	let actions = plan(&operation, &destination, &manifest, &next)?;
	let entry = actions
		.iter()
		.find(|entry| entry.action == Action::Add)
		.ok_or("Should plan an addition")?;
	let intent = Intent::from_plan(&destination, &source, entry)?.ok_or("Should have intent")?;
	begin(&destination, &intent)?;
	let files = intent.temporary_files(&destination)?;
	fs::write(files.witness.as_std_path(), b"partial")?;

	// -- Exec
	recover(&operation, &destination, &source)?;
	recover(&operation, &destination, &source)?;

	// -- Check
	assert_eq!(Manifest::load(&destination, &source)?, manifest);
	assert_eq!(fs::read(destination.root.join("a").as_std_path())?, b"committed");
	assert!(!destination.root.join("z").exists());
	assert!(!files.witness.exists());
	assert!(!destination.state_dir.join(JOURNAL).exists());
	Ok(())
}

#[test]
fn test_publication_recover_confirms_installed_content_before_manifest_confirmation() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, source) =
		fixture("test_publication_recover_confirms_installed_content_before_manifest_confirmation")?;
	let operation = Operation::new(FetchOptions::default())?;
	let initial = stage(&operation, &destination, &[("update", b"old")])?;
	publish(&operation, &destination, &source, &initial, RetrievalMetadata::None)?;
	let next = stage(&operation, &destination, &[("add", b"new"), ("update", b"new")])?;

	// -- Exec & Check
	for expected_action in [Action::Add, Action::Update] {
		let manifest = Manifest::load(&destination, &source)?;
		let actions = plan(&operation, &destination, &manifest, &next)?;
		let entry = actions
			.iter()
			.find(|entry| entry.action == expected_action)
			.ok_or("Should plan a content change")?;
		let intent = Intent::from_plan(&destination, &source, entry)?.ok_or("Should have intent")?;
		begin(&destination, &intent)?;
		apply(&operation, &destination, &manifest, &intent, entry)?;
		assert_eq!(Manifest::load(&destination, &source)?, manifest);
		recover(&operation, &destination, &source)?;
		let recovered = Manifest::load(&destination, &source)?;
		assert_eq!(baseline(&recovered, entry.path), intent.after.as_ref());
		assert_eq!(fs::read(target_path(&destination, entry.path).as_std_path())?, b"new");
		assert!(!intent.temporary_files(&destination)?.witness.exists());
	}
	Ok(())
}

#[test]
fn test_publication_recover_rejects_ambiguous_local_changes() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, source) = fixture("test_publication_recover_rejects_ambiguous_local_changes")?;
	let operation = Operation::new(FetchOptions::default().with_prune(true))?;
	let initial = stage(&operation, &destination, &[("prune", b"old")])?;
	publish(&operation, &destination, &source, &initial, RetrievalMetadata::None)?;
	let manifest = Manifest::load(&destination, &source)?;
	let next = stage(&operation, &destination, &[("add", b"new")])?;
	let actions = plan(&operation, &destination, &manifest, &next)?;

	// -- Exec & Check
	for (action, bytes) in [(Action::Add, &b"new"[..]), (Action::Prune, &b"local"[..])] {
		let entry = actions
			.iter()
			.find(|entry| entry.action == action)
			.ok_or("Should plan the action")?;
		let intent = Intent::from_plan(&destination, &source, entry)?.ok_or("Should have intent")?;
		begin(&destination, &intent)?;
		let target = target_path(&destination, entry.path);
		fs::write(target.as_std_path(), bytes)?;
		assert!(matches!(
			recover(&operation, &destination, &source),
			Err(Error::UncertainPublication(_))
		));
		assert_eq!(fs::read(target.as_std_path())?, bytes);
		assert_eq!(Manifest::load(&destination, &source)?, manifest);
		assert!(destination.state_dir.join(JOURNAL).is_file());
		clear_journal(&destination)?;
	}
	Ok(())
}

#[test]
fn test_publication_begin_preserves_occupied_temporary_name() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, source) = fixture("test_publication_begin_preserves_occupied_temporary_name")?;
	let operation = Operation::new(FetchOptions::default())?;
	let batch = stage(&operation, &destination, &[("add", b"new")])?;
	let manifest = Manifest::load(&destination, &source)?;
	let actions = plan(&operation, &destination, &manifest, &batch)?;
	let entry = actions.first().ok_or("Should plan an addition")?;
	let intent = Intent::from_plan(&destination, &source, entry)?.ok_or("Should have intent")?;
	simple_fs::ensure_dir(&destination.root)?;
	let files = intent.temporary_files(&destination)?;
	fs::write(files.witness.as_std_path(), b"unrelated")?;

	// -- Exec
	let result = begin(&destination, &intent);

	// -- Check
	assert!(matches!(result, Err(Error::PublicationFailed { .. })));
	assert_eq!(fs::read(files.witness.as_std_path())?, b"unrelated");
	assert!(!destination.state_dir.join(JOURNAL).exists());
	Ok(())
}

#[test]
fn test_publication_recover_after_process_exit() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, _) = fixture("test_publication_recover_after_process_exit")?;
	let root = destination.root.clone();
	let source = root.new_sibling("source");
	let journal = destination.state_dir.join(JOURNAL);
	drop(destination);
	simple_fs::ensure_dir(&source)?;
	fs::write(source.join("item").as_std_path(), b"old")?;
	let runtime = tokio::runtime::Builder::new_current_thread().build()?;
	let params = FetchLocalParams::new(source.clone(), root.clone());
	runtime.block_on(fetch_local(params.clone(), None))?;
	fs::write(source.join("item").as_std_path(), b"new")?;
	fs::write(source.join("later").as_std_path(), b"later")?;

	// -- Exec
	let child = Command::new(std::env::current_exe()?)
		.args(["test_publication_recover_process_child"])
		.env("GRABR_TEST_PUBLICATION_DESTINATION", root.as_str())
		.status()?;
	assert_eq!(
		child.code(),
		Some(73),
		"Child should exit after replacement and before confirmation"
	);
	assert!(journal.is_file());
	assert_eq!(fs::read(root.join("item").as_std_path())?, b"new");
	assert!(!root.join("later").exists());
	fs::write(source.join("item").as_std_path(), b"final")?;
	let recovered = runtime.block_on(fetch_local(params.clone(), None))?;
	let repeated = runtime.block_on(fetch_local(params, None))?;

	// -- Check
	assert_eq!(recovered.stats.updated, 1);
	assert_eq!(recovered.stats.added, 1);
	assert!(!recovered.has_conflicts());
	assert_eq!(fs::read(root.join("item").as_std_path())?, b"final");
	assert_eq!(fs::read(root.join("later").as_std_path())?, b"later");
	assert_eq!(repeated.stats.unchanged, 2);
	assert!(!journal.exists());
	Ok(())
}

#[test]
fn test_publication_recover_process_child() -> Result<()> {
	// -- Setup & Fixtures
	let Ok(root) = std::env::var("GRABR_TEST_PUBLICATION_DESTINATION") else {
		return Ok(());
	};
	let root = SPath::from(root);
	let source = SourceBinding::local(&root.new_sibling("source").canonicalize()?, true)?;
	let operation = Operation::new(FetchOptions::default())?;
	let destination = Arc::new(Destination::acquire(&root, &operation.options, None)?);
	let manifest = Manifest::load(&destination, &source)?;
	let batch = stage(&operation, &destination, &[("item", b"new"), ("later", b"later")])?;
	let actions = plan(&operation, &destination, &manifest, &batch)?;
	let entry = actions
		.iter()
		.find(|entry| entry.action == Action::Update)
		.ok_or("Should plan an update")?;
	let intent = Intent::from_plan(&destination, &source, entry)?.ok_or("Should have an intent")?;

	// -- Exec
	begin(&destination, &intent)?;
	apply(&operation, &destination, &manifest, &intent, entry)?;

	// -- Check
	assert!(destination.state_dir.join(JOURNAL).is_file());
	std::process::exit(73);
}

#[test]
fn test_publication_publish_isolates_owners_and_reports_reserved_paths() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, first) = fixture("test_publication_publish_isolates_owners_and_reports_reserved_paths")?;
	let second = SourceBinding::http("https://example.test/second")?;
	let options = FetchOptions::default().with_prune(true).with_adopt_existing(true);
	let operation = Operation::new(options.clone())?;
	let initial = stage(
		&operation,
		&destination,
		&[
			("blocked", b"one"),
			("docs/café.md", b"same"),
			("missing.md", b"same"),
			("old.md", b"old"),
		],
	)?;
	publish(&operation, &destination, &first, &initial, RetrievalMetadata::None)?;
	fs::remove_file(destination.root.join("missing.md").as_std_path())?;
	let convert = Operation::new(options.with_html_to_md(true))?;
	let mut incoming = stage(
		&convert,
		&destination,
		&[
			("blocked/child", b"one"),
			("DOCS/alias.md", b"one"),
			("docs/cafe\u{301}.md", b"same"),
			("docs/café.html", b"<p>same</p>"),
			("docs/independent.md", b"second"),
			("missing.md", b"same"),
		],
	)?;
	incoming.transform_html(&convert)?;

	// -- Exec
	let reports = publish(&convert, &destination, &second, &incoming, RetrievalMetadata::None)?;
	let ancestor = stage(&operation, &destination, &[("docs", b"one")])?;
	let ancestor_reports = publish(&operation, &destination, &second, &ancestor, RetrievalMetadata::None)?;
	let next = stage(
		&operation,
		&destination,
		&[("blocked", b"two"), ("docs/café.md", b"same"), ("missing.md", b"same")],
	)?;
	let next_reports = publish(&operation, &destination, &first, &next, RetrievalMetadata::None)?;

	// -- Check
	assert_eq!(reports.len(), 6);
	assert_eq!(
		reports
			.iter()
			.filter(|file| file.conflict == Some(ConflictReason::OwnedByAnotherSource))
			.count(),
		5
	);
	assert_eq!(
		reports
			.iter()
			.find(|file| file.status == FileStatus::Added)
			.ok_or("Should add one file")?
			.path
			.as_str(),
		"docs/independent.md"
	);
	assert!(
		ancestor_reports.iter().any(|file| {
			file.path.as_str() == "docs" && file.conflict == Some(ConflictReason::OwnedByAnotherSource)
		})
	);
	assert!(
		next_reports
			.iter()
			.any(|file| file.path.as_str() == "old.md" && file.status == FileStatus::Removed)
	);
	assert_eq!(fs::read(destination.root.join("blocked").as_std_path())?, b"two");
	assert_eq!(fs::read(destination.root.join("docs/café.md").as_std_path())?, b"same");
	assert_eq!(fs::read(destination.root.join("missing.md").as_std_path())?, b"same");
	Ok(())
}

#[test]
fn test_publication_recover_legacy_owner_when_another_source_fetches() -> Result<()> {
	// -- Setup & Fixtures
	let (destination, first) = fixture("test_publication_recover_legacy_owner_when_another_source_fetches")?;
	let second = SourceBinding::http("https://example.test/second")?;
	let operation = Operation::new(FetchOptions::default())?;
	let initial = stage(&operation, &destination, &[("item", b"old")])?;
	publish(&operation, &destination, &first, &initial, RetrievalMetadata::None)?;
	let manifest = Manifest::load(&destination, &first)?;
	write_state(
		&destination,
		"manifest.json",
		&json!({
			"version": 1,
			"destination": destination.identity,
			"source": first,
			"retrieval": manifest.retrieval,
			"files": manifest.files,
		}),
		Destination::checked_state_dir,
	)?;
	let update = stage(&operation, &destination, &[("item", b"new")])?;
	let actions = plan(&operation, &destination, &manifest, &update)?;
	let entry = actions.first().ok_or("Should plan an update")?;
	let mut intent = Intent::from_plan(&destination, &first, entry)?.ok_or("Should have an intent")?;
	intent.version = LEGACY_VERSION;
	begin(&destination, &intent)?;
	apply(&operation, &destination, &manifest, &intent, entry)?;

	// -- Exec
	let other = recover(&operation, &destination, &second)?;
	let batch = stage(&operation, &destination, &[("other", b"second")])?;
	publish(&operation, &destination, &second, &batch, RetrievalMetadata::None)?;

	// -- Check
	assert!(other.files.is_empty());
	let recovered = Manifest::load(&destination, &first)?;
	assert_eq!(baseline(&recovered, entry.path), intent.after.as_ref());
	assert_eq!(fs::read(destination.root.join("item").as_std_path())?, b"new");
	assert_eq!(fs::read(destination.root.join("other").as_std_path())?, b"second");
	assert!(!destination.state_dir.join(JOURNAL).exists());
	Ok(())
}

// region:    --- Test Support

fn fixture(name: &str) -> Result<(Arc<Destination>, SourceBinding)> {
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
	let pid = std::process::id();
	let parent = SPath::new("tests/.tests-data/.tmp").join(name).join(format!("{pid}-{stamp}"));
	simple_fs::ensure_dir(&parent)?;
	let parent = parent.canonicalize()?;
	let destination = Destination::acquire(&parent.join("content"), &FetchOptions::default(), None)?;
	let source = SourceBinding::local(&parent.join("source"), true)?;
	Ok((Arc::new(destination), source))
}

fn stage(
	operation: &Operation,
	destination: &Arc<Destination>,
	files: &[(&str, &'static [u8])],
) -> Result<StagedBatch> {
	let discovered = files
		.iter()
		.map(|&(name, bytes)| -> crate::Result<_> {
			Ok((
				ContentPath::from_slash_path(name)?,
				SourceFile {
					exact_size: None,
					value: bytes,
				},
			))
		})
		.collect();
	let selected = operation.select(discovered)?;
	let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
	Ok(
		runtime.block_on(operation.stage(Arc::clone(destination), selected, |bytes| {
			Ok(Content::Read {
				reader: Cursor::new(bytes),
				transferred: true,
			})
		}))?,
	)
}

// endregion: --- Test Support
