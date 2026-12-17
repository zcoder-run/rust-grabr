use super::*;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";
const TAG: &str = "3333333333333333333333333333333333333333";

#[test]
fn test_git_source_detect_provider_shapes() -> Result<()> {
	// -- Setup & Fixtures
	let cases = [
		("https://github.com/org/repo", "https://github.com/org/repo.git", None),
		(
			"https://github.com/org/repo/tree/main/docs",
			"https://github.com/org/repo.git",
			Some(PathKind::Tree),
		),
		(
			"https://github.com/org/repo/blob/main/docs/a",
			"https://github.com/org/repo.git",
			Some(PathKind::File),
		),
		("https://gitlab.com/a/b/repo", "https://gitlab.com/a/b/repo.git", None),
		(
			"https://gitlab.com/a/b/repo/-/tree/main/docs",
			"https://gitlab.com/a/b/repo.git",
			Some(PathKind::Tree),
		),
		(
			"https://gitlab.com/a/b/repo/-/blob/main/docs/a",
			"https://gitlab.com/a/b/repo.git",
			Some(PathKind::File),
		),
		(
			"http://example.test/team/repo.git",
			"http://example.test/team/repo.git",
			None,
		),
	];

	// -- Exec & Check
	for (url, repository, kind) in cases {
		let source = detect(&Url::parse(url)?, WebStrategy::Auto)?.ok_or("Should be a Git source")?;
		assert_eq!(source.repository.as_str(), repository);
		assert_eq!(
			match source.request {
				GitRequest::Default => None,
				GitRequest::Path { kind, .. } => Some(kind),
			},
			kind
		);
	}
	Ok(())
}

#[test]
fn test_git_source_detect_overrides_and_ordinary_urls() -> Result<()> {
	// -- Setup & Fixtures
	let plain = Url::parse("https://example.test/team/repo")?;
	let repository = Url::parse("https://github.com/org/repo")?;

	// -- Exec & Check
	assert!(detect(&plain, WebStrategy::Auto)?.is_none());
	assert!(detect(&plain, WebStrategy::Git)?.is_some());
	assert!(detect(&repository, WebStrategy::Http)?.is_none());
	for url in [
		"https://github.com/org/repo/issues",
		"https://github.com/topics/rust",
		"https://gitlab.com/a/b/repo/-/issues",
		"https://gitlab.com/users/sign_in",
	] {
		let url = Url::parse(url)?;
		assert!(detect(&url, WebStrategy::Auto)?.is_none());
		assert!(detect(&url, WebStrategy::Git).is_err());
	}
	Ok(())
}

#[test]
fn test_git_source_resolve_default_tag_and_commit() -> Result<()> {
	// -- Setup & Fixtures
	let listing = format!(
		"ref: refs/heads/main\tHEAD\n{FIRST}\tHEAD\n{FIRST}\trefs/heads/main\n{TAG}\trefs/tags/release/v1\n{SECOND}\trefs/tags/release/v1^{{}}\n"
	);
	let refs = Advertisement::parse(listing.as_bytes())?;

	// -- Exec
	let default = refs.candidates(&GitRequest::Default)?;
	let tag_request = request("https://github.com/org/repo/tree/release%2Fv1/docs")?;
	let tag = refs.candidates(&tag_request)?;
	let direct_request = request(&format!("https://github.com/org/repo/blob/{SECOND}/docs/a"))?;
	let direct = refs.candidates(&direct_request)?;

	// -- Check
	assert_eq!(default[0].commit, FIRST);
	assert!(default[0].selector.is_none());
	assert_eq!(tag[0].selector.as_deref(), Some("release/v1"));
	assert_eq!(tag[0].object, TAG);
	assert_eq!(tag[0].commit, SECOND);
	assert_eq!(direct[0].commit, SECOND);
	assert_eq!(
		direct[0].root.as_ref().ok_or("Should have a file path")?.as_path().as_str(),
		"docs/a"
	);
	Ok(())
}

#[test]
fn test_git_source_resolve_slash_ref_ambiguity_and_errors() -> Result<()> {
	// -- Setup & Fixtures
	let listing = format!("{FIRST}\trefs/heads/feature\n{SECOND}\trefs/heads/feature/new\n");
	let refs = Advertisement::parse(listing.as_bytes())?;
	let request = request("https://github.com/org/repo/tree/feature/new/docs")?;
	let candidates = refs.candidates(&request)?;

	// -- Exec
	let unique = resolve_candidates(&request, &candidates, |candidate| {
		Ok(if candidate.commit == SECOND {
			Probe::Tree
		} else {
			Probe::MissingPath
		})
	})?;
	let ambiguous = resolve_candidates(&request, &candidates, |_| Ok(Probe::Tree));
	let missing = resolve_candidates(&request, &candidates, |_| Ok(Probe::MissingPath));
	let incompatible = resolve_candidates(&request, &candidates, |_| Ok(Probe::File));
	let unavailable = resolve_candidates(&request, &[], |_| Ok(Probe::Tree));

	// -- Check
	assert_eq!(unique.selector.as_deref(), Some("feature/new"));
	assert!(matches!(ambiguous, Err(Error::AmbiguousGitReference)));
	assert!(matches!(missing, Err(Error::GitPathUnavailable)));
	assert!(matches!(incompatible, Err(Error::GitResourceKindMismatch)));
	assert!(matches!(unavailable, Err(Error::GitRevisionUnavailable)));
	Ok(())
}

#[test]
fn test_git_source_resolve_binding_is_independent_of_revision() -> Result<()> {
	// -- Setup & Fixtures
	let repository = "https://github.com/org/repo.git";

	// -- Exec
	let binding = SourceBinding::git(repository, GitSelection::Tree("docs"))?;
	let first = RetrievalMetadata::git(Some("main"), FIRST)?;
	let second = RetrievalMetadata::git(Some("release/v1"), SECOND)?;

	// -- Check
	assert_ne!(first, second);
	assert_eq!(binding, SourceBinding::git(repository, GitSelection::Tree("docs"))?);
	assert_ne!(binding, SourceBinding::git(repository, GitSelection::Tree("src"))?);
	assert_ne!(
		binding,
		SourceBinding::git("https://github.com/org/other.git", GitSelection::Tree("docs"))?
	);
	Ok(())
}

#[test]
fn test_git_source_path_kind_local_repository() -> Result<()> {
	// -- Setup & Fixtures
	let workspace = GitWorkspace::temporary(None)?;
	match workspace.initialize(40) {
		Err(Error::GitExecutableUnavailable) => return Ok(()),
		result => result?,
	}
	let empty_tree = workspace.output(&["hash-object", "-t", "tree", "-w", "--stdin"])?;
	let empty_tree = std::str::from_utf8(&empty_tree)?.trim();
	let commit = workspace.output(&[
		"-c",
		"user.name=Fixture",
		"-c",
		"user.email=fixture@example.test",
		"commit-tree",
		empty_tree,
		"-m",
		"fixture",
	])?;
	let commit = std::str::from_utf8(&commit)?.trim();
	let path = ContentPath::from_slash_path("docs")?;

	// -- Exec
	let observed = path_kind(&workspace, commit, &path)?;

	// -- Check
	assert!(matches!(observed, Probe::MissingPath));
	Ok(())
}

// region:    --- Test Support

fn request(raw: &str) -> Result<GitRequest> {
	Ok(detect(&Url::parse(raw)?, WebStrategy::Auto)?
		.ok_or("Should be a Git request")?
		.request)
}

// endregion: --- Test Support
