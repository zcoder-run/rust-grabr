type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use super::*;

#[test]
fn test_selection_content_path_accepts_native_and_source_text() -> Result<()> {
	// -- Exec & Check
	for raw in [
		"lib.rs",
		"src/deeply/nested/mod.rs",
		".config/café.md",
		"reports/100% complete.txt",
	] {
		let source = ContentPath::from_slash_path(raw)?;
		let native = ContentPath::from_native(Path::new(raw))?;

		assert_eq!(source, native);
		assert_eq!(source.as_path().as_str(), raw);
	}

	#[cfg(windows)]
	assert_eq!(
		ContentPath::from_native(Path::new(r"src\nested\mod.rs"))?,
		ContentPath::from_slash_path("src/nested/mod.rs")?,
	);

	Ok(())
}

#[test]
fn test_selection_content_path_rejects_unsafe_names() -> Result<()> {
	// -- Exec & Check
	for raw in [
		"",
		".",
		"..",
		"./lib.rs",
		"/lib.rs",
		"a/../lib.rs",
		"a/./lib.rs",
		"a//lib.rs",
		"a/",
		r"a\b.rs",
		r"\\host\share\file",
		"C:/lib.rs",
		"C:lib.rs",
		"file:stream",
		"file\0name",
		"directory./file",
		"file ",
		"nul.txt",
		"nested/COM¹.log",
		"nested/Lpt9",
	] {
		assert!(ContentPath::from_slash_path(raw).is_err(), "accepted {raw:?}");
	}

	assert!(ContentPath::from_filename("dir/report.pdf").is_err());
	assert!(ContentPath::from_filename(r"dir\report.pdf").is_err());

	#[cfg(unix)]
	{
		use std::ffi::OsStr;
		use std::os::unix::ffi::OsStrExt;

		let invalid = OsStr::from_bytes(b"name-\xff.txt");
		assert!(ContentPath::from_native(Path::new(invalid)).is_err());
		assert!(ContentPath::from_native(Path::new(r"dir\file")).is_err());
	}

	Ok(())
}

#[test]
fn test_selection_matches_root_nested_and_single_resource_paths() -> Result<()> {
	// -- Setup & Fixtures
	let root_only = Selection::compile(&FetchOptions::default().with_include(["*.rs"]))?;
	let recursive = Selection::compile(&FetchOptions::default().with_include(["**/*.rs", "docs/**"]))?;

	// -- Exec & Check
	for (raw, root_match, recursive_match) in [
		("lib.rs", true, true),
		("src/deep/nested/mod.rs", false, true),
		("docs/readme.md", false, true),
		("docs/guide/setup.md", false, true),
		("docs-old/readme.md", false, false),
	] {
		for path in [ContentPath::from_native(Path::new(raw))?, ContentPath::from_slash_path(raw)?] {
			assert_eq!(root_only.matches(&path), root_match, "{raw}");
			assert_eq!(recursive.matches(&path), recursive_match, "{raw}");
		}
	}

	let filename = ContentPath::from_filename("lib.rs")?;
	assert!(root_only.matches(&filename));
	assert!(!root_only.matches(&ContentPath::from_slash_path("repository/src/lib.rs")?));

	Ok(())
}

#[test]
fn test_selection_matches_exclusion_precedence_and_managed_scope() -> Result<()> {
	// -- Setup & Fixtures
	let options = FetchOptions::default()
		.with_include(["**/*.rs", "tests/fixture.rs", "!**/tests/**"])
		.with_exclude(["**/generated/**"]);
	let mixed = Selection::compile(&options)?;
	let negative_only = Selection::compile(&FetchOptions::default().with_include(["!**/tests/**"]))?;
	let explicit_only = Selection::compile(
		&FetchOptions::default()
			.with_include(core::iter::empty::<&str>())
			.with_exclude(["**/tests/**"]),
	)?;
	let unrestricted = Selection::compile(&FetchOptions::default())?;
	let keep = ContentPath::from_slash_path("src/lib.rs")?;
	let excluded = ContentPath::from_slash_path("tests/fixture.rs")?;
	let generated = ContentPath::from_slash_path("src/generated/model.rs")?;

	// -- Exec & Check
	assert!(mixed.matches(&keep));
	assert!(!mixed.matches(&excluded));
	assert!(!mixed.matches(&generated));
	assert!(unrestricted.matches(&excluded));
	for selection in [negative_only, explicit_only] {
		assert!(selection.matches(&ContentPath::from_slash_path("README.md")?));
		assert!(!selection.matches(&excluded));
	}

	// -- Exec
	let previously_managed = [excluded, keep.clone(), generated];
	let in_removal_scope: Vec<_> = previously_managed.iter().filter(|path| mixed.matches(path)).collect();

	// -- Check
	assert_eq!(in_removal_scope, vec![&keep]);

	Ok(())
}

#[test]
fn test_selection_compile_rejects_malformed_patterns() -> Result<()> {
	// -- Exec & Check
	for invalid in [
		"",
		"/src/*",
		"src//*.rs",
		"../*.rs",
		"src/**x",
		"src/***",
		"[broken",
		r"src\*.rs",
	] {
		for options in [
			FetchOptions::default().with_include([invalid]),
			FetchOptions::default().with_exclude([invalid]),
		] {
			assert!(
				matches!(Selection::compile(&options), Err(Error::InvalidPattern(_))),
				"{invalid:?}"
			);
		}
	}
	assert!(matches!(
		Selection::compile(&FetchOptions::default().with_include(["!"])),
		Err(Error::InvalidPattern(_))
	));

	Ok(())
}

#[test]
fn test_selection_select_discovered_validates_order_and_completeness() -> Result<()> {
	// -- Setup & Fixtures
	let selection = Selection::compile(&FetchOptions::default().with_include(["**/*.rs"]))?;
	let a = ContentPath::from_slash_path("a.rs")?;
	let z = ContentPath::from_slash_path("z/deep/mod.rs")?;
	let excluded = ContentPath::from_slash_path("docs")?;
	let child = ContentPath::from_slash_path("docs/readme.md")?;

	// -- Exec & Check
	assert_eq!(
		selection.select_discovered(Ok(vec![(z.clone(), 2), (excluded.clone(), 0), (a.clone(), 1)]))?,
		vec![(a, 1), (z, 2)],
	);
	assert!(selection.select_discovered(Ok(vec![(child.clone(), ())]))?.is_empty());
	assert!(selection.select_discovered::<()>(Ok(Vec::new()))?.is_empty());
	assert!(matches!(
		selection.select_discovered::<()>(Err(Error::Timeout)),
		Err(Error::Timeout)
	));

	for listing in [
		vec![(excluded.clone(), ()), (excluded.clone(), ())],
		vec![(child.clone(), ()), (excluded.clone(), ())],
		vec![(excluded, ()), (child, ())],
	] {
		assert!(matches!(
			selection.select_discovered(Ok(listing)),
			Err(Error::PathCollision(_))
		));
	}

	Ok(())
}
