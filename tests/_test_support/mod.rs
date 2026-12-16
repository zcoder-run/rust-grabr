//! Shared filesystem fixtures for integration tests.

// region:    --- Modules

use simple_fs::{SPath, ensure_dir};
use std::fs;
use tempfile::{Builder, TempDir};

type TestResult<T> = core::result::Result<T, Box<dyn std::error::Error>>;

// endregion: --- Modules

/// Creates an isolated temporary directory whose lifetime is controlled by the returned guard.
pub fn temp_dir(name: &str) -> TestResult<(TempDir, SPath)> {
	let base = SPath::new("tests/.tests-data/.tmp").join(name);
	ensure_dir(&base)?;
	let temp = Builder::new().tempdir_in(base.as_std_path())?;
	let root = SPath::from_std_path(temp.path())?.canonicalize()?;
	Ok((temp, root))
}

/// Resolves the durable state and disposable cache for a single destination fixture.
pub fn storage_dirs(root: &SPath) -> TestResult<(SPath, SPath)> {
	let state_dir = only_child_dir(&root.join("states"))?;
	let cache_dir = only_child_dir(&root.join(".cache"))?;
	if state_dir.file_name() != cache_dir.file_name() {
		return Err(format!("Mismatched state and cache identities: {state_dir} and {cache_dir}").into());
	}
	Ok((state_dir, cache_dir))
}

/// Resolves the single HTTP cache record and body, both named by the requested URL digest.
pub fn http_cache_entry(cache_dir: &SPath) -> TestResult<(SPath, SPath)> {
	let names = file_names(cache_dir)?;
	let records = cache_digests(&names, ".json");
	let bodies = cache_digests(&names, ".body");
	match (records.as_slice(), bodies.as_slice()) {
		([record], [body]) if record == body => Ok((
			cache_dir.join(format!("http-{record}.json")),
			cache_dir.join(format!("http-{body}.body")),
		)),
		_ => Err(
			format!("Should have one matching HTTP cache record and body under {cache_dir}, found {names:?}").into(),
		),
	}
}

// region:    --- Support

fn file_names(dir: &SPath) -> TestResult<Vec<String>> {
	let mut names = Vec::new();
	for entry in
		fs::read_dir(dir.as_std_path()).map_err(|error| format!("Could not read fixture directory {dir}: {error}"))?
	{
		let entry = entry?;
		if entry.file_type()?.is_file() {
			let name = entry
				.file_name()
				.into_string()
				.map_err(|name| format!("Non UTF-8 file name under {dir}: {name:?}"))?;
			names.push(name);
		}
	}
	names.sort();
	Ok(names)
}

fn cache_digests<'a>(names: &'a [String], suffix: &str) -> Vec<&'a str> {
	names
		.iter()
		.filter_map(|name| name.strip_prefix("http-")?.strip_suffix(suffix))
		.collect()
}

fn only_child_dir(parent: &SPath) -> TestResult<SPath> {
	let mut dirs = Vec::new();
	for entry in fs::read_dir(parent.as_std_path())
		.map_err(|error| format!("Could not read fixture directory {parent}: {error}"))?
	{
		let entry = entry?;
		if entry.file_type()?.is_dir() {
			dirs.push(SPath::from_std_path_buf(entry.path())?);
		}
	}
	if dirs.len() != 1 {
		return Err(format!("Should have exactly one directory under {parent}, found {}", dirs.len()).into());
	}
	Ok(dirs.pop().ok_or("Should have one directory")?)
}

// endregion: --- Support
