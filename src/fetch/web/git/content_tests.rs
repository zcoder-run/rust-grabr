use super::*;
use crate::engine::{Content, GitSelection, SourceBinding, execute};
use crate::{FetchOptions, FetchOutcome, FileStatus};
use std::fs;
use tempfile::{Builder, TempDir};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};
use url::Url;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_git_content_discover_repository_tree_and_file() -> Result<()> {
	// -- Setup & Fixtures
	let Some(fixture) = Fixture::create("test_git_content_discover_repository_tree_and_file")? else {
		return Ok(());
	};
	let commit = fixture.commit(
		"first",
		&[
			("100644", "readme.md", "root"),
			("100755", "docs/nested/tool", "tool"),
			("100644", "docs/guide.md", "guide"),
			("120000", "docs/link", "../readme.md"),
		],
	)?;

	// -- Exec & Check
	for (kind, root, dest, expected, bytes) in [
		(
			ResourceKind::GitRepo,
			None,
			"repo",
			&["docs/guide.md", "docs/nested/tool", "readme.md"][..],
			13,
		),
		(ResourceKind::GitTree, Some("docs"), "tree", &["guide.md"][..], 5),
		(
			ResourceKind::GitFile,
			Some("docs/nested/tool"),
			"file",
			&["tool"][..],
			4,
		),
	] {
		let options = if kind == ResourceKind::GitTree {
			FetchOptions::default().with_include(["*.md"])
		} else {
			FetchOptions::default()
		};
		let result = fixture.fetch(&commit, "main", root, kind, dest, options)?;
		assert_eq!(result.kind, kind);
		let paths: Vec<_> = result.files.iter().map(|file| file.path.as_str()).collect();
		assert_eq!(paths, expected);
		assert_eq!(result.stats.bytes_transferred, bytes);
		assert!(!result.dest_dir.join(".git").exists());
		assert!(!result.dest_dir.join("docs/link").exists());
	}
	assert_eq!(fs::read(fixture.root.join("file/tool").as_std_path())?, b"tool");
	Ok(())
}

#[test]
fn test_git_content_discover_revisions_preserve_conflicts_and_prune_only_on_success() -> Result<()> {
	// -- Setup & Fixtures
	let Some(fixture) =
		Fixture::create("test_git_content_discover_revisions_preserve_conflicts_and_prune_only_on_success")?
	else {
		return Ok(());
	};
	let first = fixture.commit(
		"first",
		&[("100644", "docs/edit.md", "old"), ("100644", "docs/remove.md", "gone")],
	)?;
	let second = fixture.commit("second", &[("100644", "docs/edit.md", "new")])?;
	let missing = fixture.commit("missing", &[("100644", "other.md", "other")])?;
	let fetch =
		|rev, selector, options| fixture.fetch(rev, selector, Some("docs"), ResourceKind::GitTree, "dest", options);
	let edit = fixture.root.join("dest/edit.md");
	let remove = fixture.root.join("dest/remove.md");
	let prune = FetchOptions::default().with_prune(true);
	fs::create_dir(fixture.root.join("dest").as_std_path())?;
	fs::write(edit.as_std_path(), b"old")?;

	// -- Exec & Check
	let initial = fetch(&first, "main", FetchOptions::default().with_adopt_existing(true))?;
	assert_eq!(initial.stats.adopted, 1);
	let repeated = fetch(&first, "release", FetchOptions::default())?;
	assert_eq!(repeated.stats.unchanged, 2);
	fs::write(edit.as_std_path(), b"own")?;
	let limited = fetch(&second, "release", prune.clone().with_max_size(2));
	assert!(
		matches!(limited, Err(error) if matches!(error.downcast_ref::<Error>(), Some(Error::MaxSizeExceeded { limit: 2, actual: 3 })))
	);
	assert!(fetch(&missing, "release", prune.clone()).is_err());
	assert_eq!(fs::read(remove.as_std_path())?, b"gone");

	let result = fetch(&second, &second, prune)?;
	assert_eq!(result.files[0].status, FileStatus::Conflict);
	assert_eq!(result.files[1].status, FileStatus::Removed);
	assert_eq!(fs::read(edit.as_std_path())?, b"own");
	assert!(!remove.exists());
	Ok(())
}

#[test]
fn test_git_content_parse_listing_rejects_incomplete_or_unsafe_records() -> Result<()> {
	// -- Setup & Fixtures
	let operation = Operation::new(FetchOptions::default())?;
	let workspace = Arc::new(GitWorkspace::temporary(None)?);
	let oid = "1".repeat(40);
	let prefix = format!("100644 blob {oid} 1\t");

	// -- Exec & Check
	for name in [
		"valid-but-unterminated",
		"../escape\0",
		".GIT/config\0",
		"nested/．git/config\0",
	] {
		let listing = format!("{prefix}{name}");
		assert!(
			parse_listing(&operation, Arc::clone(&workspace), listing.as_bytes(), 40, None).is_err(),
			"{name:?}"
		);
	}
	let gitlink = format!("160000 commit {oid} -\tvendor\0");
	assert!(parse_listing(&operation, workspace, gitlink.as_bytes(), 40, None)?.is_empty());
	Ok(())
}

// region:    --- Test Support

struct Fixture {
	_temp: TempDir,
	root: SPath,
	repository: Arc<GitWorkspace>,
	runtime: Runtime,
}

/// Creates commits in an isolated object database without checking files out.
impl Fixture {
	fn create(name: &str) -> Result<Option<Self>> {
		let repository = GitWorkspace::temporary(None)?;
		match repository.initialize(40) {
			Err(Error::GitExecutableUnavailable) => return Ok(None),
			result => result?,
		}
		let base = SPath::from("tests/.tests-data/.tmp").join(name);
		fs::create_dir_all(base.as_std_path())?;
		let temp = Builder::new().tempdir_in(base.as_std_path())?;
		let root = SPath::from_std_path(temp.path())?;
		let runtime = RuntimeBuilder::new_current_thread().build()?;
		Ok(Some(Self {
			_temp: temp,
			root,
			repository: Arc::new(repository),
			runtime,
		}))
	}

	fn commit(&self, message: &str, files: &[(&str, &str, &str)]) -> Result<String> {
		self.repository.output(&["read-tree", "--empty"])?;
		let input = self.root.canonicalize()?.join("blob-input");
		for &(mode, name, text) in files {
			fs::write(input.as_std_path(), text)?;
			let oid = self
				.repository
				.output(&["hash-object", "-w", "--no-filters", "--", input.as_str()])?;
			let oid = std::str::from_utf8(&oid)?.trim();
			let entry = format!("{mode},{oid},{name}");
			self.repository.output(&["update-index", "--add", "--cacheinfo", &entry])?;
		}
		let tree = self.repository.output(&["write-tree"])?;
		let tree = std::str::from_utf8(&tree)?.trim();
		let commit = self.repository.output(&[
			"-c",
			"user.name=Fixture",
			"-c",
			"user.email=fixture@example.test",
			"commit-tree",
			tree,
			"-m",
			message,
		])?;
		Ok(std::str::from_utf8(&commit)?.trim().to_owned())
	}
}

/// Runs the Git adapter through the production execution pipeline using local fixture objects.
impl Fixture {
	fn fetch(
		&self,
		commit: &str,
		selector: &str,
		root: Option<&str>,
		kind: ResourceKind,
		dest: &str,
		options: FetchOptions,
	) -> Result<FetchOutcome> {
		let repository = Url::parse("https://example.test/project.git")?;
		let selection = match (root, kind) {
			(Some(root), ResourceKind::GitFile) => GitSelection::File(root),
			(Some(root), _) => GitSelection::Tree(root),
			(None, _) => GitSelection::Repository,
		};
		let binding = SourceBinding::git(repository.as_str(), selection)?;
		let retrieval = RetrievalMetadata::git(Some(selector), commit)?;
		let root = root.map(ContentPath::from_slash_path).transpose()?;
		let dest = self.root.join(dest);
		let objects = Arc::clone(&self.repository);
		Ok(self.runtime.block_on(execute(
			options,
			None,
			move |operation| {
				let git = ResolvedGit {
					workspace: objects,
					repository,
					root,
					kind,
					binding,
					retrieval,
				};
				Ok((target(operation, &dest, &git)?, git))
			},
			|operation, _, git| discover(operation, git),
			|blob| {
				Ok(Content::Read {
					reader: blob.open()?,
					transferred: true,
				})
			},
		))?)
	}
}

// endregion: --- Test Support
