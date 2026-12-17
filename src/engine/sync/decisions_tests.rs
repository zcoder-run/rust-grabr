use super::*;
use crate::engine::{Content, SourceBinding, SourceFile};
use crate::{FetchOptions, FileStatus};
use std::fs::{self, FileTimes};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tempfile::{Builder, TempDir};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_sync_decide_matrix() {
	// -- Setup & Fixtures
	use Action::{Add, Adopt, Conflict, Prune, Reconcile, Retain, Retire, Unchanged, Update};
	use ConflictReason::{IncompatibleDestination, LocallyModified, UnmanagedDestination};
	use Observation::{Incompatible, Missing, Regular};

	let a = content(b"a");
	let b = content(b"b");
	let c = content(b"c");
	let cases = [
		("new", Some(a), None, Missing, false, false, Add),
		("restore", Some(a), Some(b), Missing, false, false, Add),
		(
			"identical unmanaged",
			Some(a),
			None,
			Regular(a),
			false,
			true,
			Conflict(UnmanagedDestination),
		),
		("explicit adoption", Some(a), None, Regular(a), true, false, Adopt),
		(
			"no adoption of differing bytes",
			Some(a),
			None,
			Regular(b),
			true,
			true,
			Conflict(UnmanagedDestination),
		),
		(
			"incompatible selected",
			Some(a),
			None,
			Incompatible,
			true,
			false,
			Conflict(IncompatibleDestination),
		),
		("unchanged", Some(a), Some(a), Regular(a), false, false, Unchanged),
		("reconcile", Some(b), Some(a), Regular(b), false, false, Reconcile),
		("update", Some(b), Some(a), Regular(a), false, false, Update),
		(
			"edited",
			Some(b),
			Some(a),
			Regular(c),
			true,
			true,
			Conflict(LocallyModified),
		),
		("retain", None, Some(a), Regular(a), true, false, Retain),
		("prune", None, Some(a), Regular(a), false, true, Prune),
		(
			"edited upstream removal",
			None,
			Some(a),
			Regular(b),
			true,
			true,
			Conflict(LocallyModified),
		),
		(
			"incompatible upstream removal",
			None,
			Some(a),
			Incompatible,
			false,
			true,
			Conflict(IncompatibleDestination),
		),
		("retire absent", None, Some(a), Missing, false, false, Retire),
	];

	// -- Exec & Check
	for (name, source, baseline, local, adopt, prune, expected) in cases {
		assert_eq!(decide(source, baseline, local, adopt, prune), expected, "{name}");
	}
}

#[test]
fn test_sync_plan_same_size_edit_and_ordered_independent_actions() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, destination, mut manifest) = fixture("test_sync_plan_same_size_edit_and_ordered_independent_actions")?;
	let edited = destination.root.join("edited.txt");
	let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
	fs::write(edited.as_std_path(), b"old")?;
	File::open(edited.as_std_path())?.set_times(FileTimes::new().set_modified(stamp))?;
	let before = fs::metadata(edited.as_std_path())?;
	fs::write(edited.as_std_path(), b"own")?;
	File::open(edited.as_std_path())?.set_times(FileTimes::new().set_modified(stamp))?;
	let after = fs::metadata(edited.as_std_path())?;
	assert_eq!(before.modified()?, after.modified()?);
	assert_eq!(before.len(), after.len());

	fs::write(destination.root.join("update.txt").as_std_path(), b"old")?;
	manifest.files = vec![managed("edited.txt", b"old")?, managed("update.txt", b"old")?];
	manifest.save(&destination)?;
	let operation = Operation::new(FetchOptions::default())?;
	let batch = stage(
		&operation,
		&destination,
		&[("update.txt", b"new"), ("edited.txt", b"old"), ("add.txt", b"add")],
	)?;

	// -- Exec & Check
	for _ in 0..2 {
		let actions = plan(&operation, &destination, &manifest, &batch)?;
		let reports: Vec<_> = actions.iter().filter_map(PlannedFile::report).collect();
		let outcomes: Vec<_> = reports.iter().map(|file| (file.path.as_str(), file.status)).collect();
		assert_eq!(
			outcomes,
			[
				("add.txt", FileStatus::Added),
				("edited.txt", FileStatus::Conflict),
				("update.txt", FileStatus::Updated)
			]
		);
		assert_eq!(reports[1].conflict, Some(ConflictReason::LocallyModified));
		assert_eq!(actions[1].baseline, manifest.files.first());
		assert_eq!(fs::read(edited.as_std_path())?, b"own");
		assert_eq!(fs::read(destination.root.join("update.txt").as_std_path())?, b"old");
		assert!(!destination.root.join("add.txt").as_std_path().exists());
	}
	Ok(())
}

#[test]
fn test_sync_plan_authoritative_empty_and_filtered() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, destination, mut manifest) = fixture("test_sync_plan_authoritative_empty_and_filtered")?;
	let old = destination.root.join("old.txt");
	fs::write(old.as_std_path(), b"old")?;
	manifest.files = vec![managed("absent.txt", b"gone")?, managed("old.txt", b"old")?];
	manifest.save(&destination)?;
	let prune = FetchOptions::default().with_prune(true);
	let all = Operation::new(prune.clone())?;
	let filtered = Operation::new(prune.with_exclude(["*.txt"]))?;

	// -- Exec
	let empty_batch = stage(&all, &destination, &[])?;
	let actions = plan(&all, &destination, &manifest, &empty_batch)?;
	let filtered_batch = stage(&filtered, &destination, &[("other.txt", b"other")])?;
	let excluded = plan(&filtered, &destination, &manifest, &filtered_batch)?;

	// -- Check
	assert_eq!(actions.len(), 2);
	assert_eq!(actions[0].action, Action::Retire);
	assert!(actions[0].report().is_none());
	let removed = actions[1].report().ok_or("Should report the planned prune")?;
	assert_eq!(removed.status, FileStatus::Removed);
	assert_eq!(removed.size, 3);
	assert!(excluded.is_empty());
	assert_eq!(manifest.files.len(), 2);
	assert_eq!(fs::read(old.as_std_path())?, b"old");
	Ok(())
}

#[test]
fn test_sync_plan_discovery_and_staging_failures() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, destination, mut manifest) = fixture("test_sync_plan_discovery_and_staging_failures")?;
	let old = destination.root.join("old.txt");
	fs::write(old.as_std_path(), b"old")?;
	manifest.files = vec![managed("old.txt", b"old")?];
	manifest.save(&destination)?;
	let operation = Operation::new(FetchOptions::default().with_prune(true))?;
	let failed_discovery = Err(Error::custom("incomplete discovery"));
	let selected = operation.select(Ok(vec![(
		ContentPath::from_filename("new.txt")?,
		SourceFile {
			exact_size: Some(1),
			value: (),
		},
	)]))?;
	let runtime = tokio::runtime::Builder::new_current_thread().build()?;

	// -- Exec
	let discovery = operation.select::<()>(failed_discovery);
	let retrieval = runtime.block_on(operation.stage(Arc::clone(&destination), selected, |()| {
		Err::<Content<Cursor<&[u8]>>, _>(Error::custom("source read failed"))
	}));

	// -- Check
	assert!(matches!(discovery, Err(Error::Custom(message)) if message == "incomplete discovery"));
	assert!(matches!(retrieval, Err(Error::Custom(message)) if message == "source read failed"));
	assert_eq!(fs::read(old.as_std_path())?, b"old");
	Ok(())
}

#[test]
fn test_sync_plan_preserves_excluded_baseline_names() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, destination, mut manifest) = fixture("test_sync_plan_preserves_excluded_baseline_names")?;
	manifest.files = vec![managed("old.txt", b"old")?];
	manifest.save(&destination)?;
	let operation = Operation::new(FetchOptions::default().with_exclude(["old.txt"]).with_prune(true))?;
	let batch = stage(&operation, &destination, &[("old.txt/nested.txt", b"new")])?;

	// -- Exec
	let actions = plan(&operation, &destination, &manifest, &batch);

	// -- Check
	assert!(matches!(actions, Err(Error::PathCollision(path)) if path.as_str() == "old.txt"));
	assert_eq!(manifest.files.len(), 1);
	assert!(!destination.root.join("old.txt").as_std_path().exists());
	Ok(())
}

// region:    --- Test Support

fn fixture(name: &str) -> Result<(TempDir, Arc<Destination>, Manifest)> {
	let base = SPath::from("tests/.tests-data/.tmp").join(name);
	fs::create_dir_all(base.as_std_path())?;
	let temp = Builder::new().tempdir_in(base.as_std_path())?;
	let root = SPath::from_std_path(temp.path())?;
	let destination = Arc::new(Destination::acquire(
		&root.join("dest"),
		&FetchOptions::default(),
		None,
	)?);
	let source = SourceBinding::local(
		&destination.root.parent().ok_or("Should have a parent")?.join("source"),
		true,
	)?;
	let manifest = Manifest::load(&destination, &source)?;
	Ok((temp, destination, manifest))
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
	let runtime = tokio::runtime::Builder::new_current_thread().build()?;
	Ok(
		runtime.block_on(operation.stage(Arc::clone(destination), selected, |bytes| {
			Ok(Content::Read {
				reader: Cursor::new(bytes),
				transferred: true,
			})
		}))?,
	)
}

fn managed(name: &str, bytes: &[u8]) -> Result<ManagedFile> {
	let Fingerprint { size, hash } = content(bytes);
	Ok(ManagedFile {
		path: ContentPath::from_slash_path(name)?,
		size,
		hash,
	})
}

fn content(bytes: &[u8]) -> Fingerprint {
	Fingerprint {
		size: bytes.len() as u64,
		hash: blake3::hash(bytes),
	}
}

// endregion: --- Test Support
